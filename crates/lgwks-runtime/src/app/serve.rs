//! Serving an [`App`](super::App) over HTTP: the world edge's framing, tenant
//! prefix and refusals, with the app's cell host behind it.

use std::future::IntoFuture as _;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use lgwks_deps::axum::Router;
use lgwks_deps::axum::body::Body;
use lgwks_deps::axum::extract::{Request as HttpRequest, State};
use lgwks_deps::axum::http::request::Parts;
use lgwks_deps::axum::http::{HeaderMap, HeaderValue, header};
use lgwks_deps::axum::response::Response as HttpResponse;

use super::auth::{Authenticate, RequestHeaders};
use super::limits::{EdgeLimits, Gate};
use super::observe::{Arrival, Observing, Recorder};
use super::routes::{Found, Routes};
use super::transition::{AppCell, AppMessage};
use super::{AppError, Principal, normalise_path, refused};
use crate::cell::{CellHost, DynHost, PendingReply, ReplySlot, SubmitRefused};
use crate::rt::edge::{
    EdgeStop, answer, answer_pending, liveness, read_body_within, refused_answer, tenant_of,
};
use crate::rt::sync::CancellationToken;

/// What every request of one serve reads.
pub(super) struct Edge<S: Clone + Default + PartialEq + Send + 'static> {
    /// The tenants.
    host: Arc<CellHost<AppCell<S>>>,
    /// The app's routes, asked before a body is read or a tenant woken.
    routes: Arc<Routes>,
    /// Who decides who a request is, when the app names one.
    authenticator: Option<Authenticate>,
    /// Whether the edge still accepts, for a liveness probe.
    stop: CancellationToken,
    /// How long a request may be held, when the app runs commands.
    held_for: Option<Duration>,
    /// Where each answer is queued for the app's observer, when it has one.
    recorder: Option<Arc<Recorder>>,
    /// Each tenant's rate, in-flight and body limits (#1042).
    gate: Gate,
}

/// What an edge listens on: plain TCP, or TLS sessions over it.
pub(super) enum Wire {
    /// Plain HTTP over the listener.
    Plain(TcpListener),
    /// TLS sessions over the listener, under the given certificate and key.
    #[cfg(feature = "tls")]
    Tls(TcpListener, super::tls::Tls),
}

impl Wire {
    /// The TCP listener under either wire.
    fn tcp(&self) -> &TcpListener {
        match *self {
            Self::Plain(ref listener) => listener,
            #[cfg(feature = "tls")]
            Self::Tls(ref listener, _) => listener,
        }
    }
}

impl<S> Edge<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    /// The edge over `host`, which serves `routes`.
    pub(super) fn new(
        host: &Arc<CellHost<AppCell<S>>>,
        routes: Arc<Routes>,
        authenticator: Option<Authenticate>,
        held_for: Option<Duration>,
        stop: CancellationToken,
        recorder: Option<Arc<Recorder>>,
    ) -> Self {
        Self {
            host: Arc::clone(host),
            routes,
            authenticator,
            stop,
            held_for,
            recorder,
            gate: Gate::new(EdgeLimits::new(), None, crate::clock::Clock::wall()),
        }
    }

    /// This edge, holding each tenant to `gate`.
    pub(super) fn gated(mut self, gate: Gate) -> Self {
        self.gate = gate;
        self
    }
}

/// Serve `edge` on `listener` until `stop`, then close its host and let the
/// observer, when there is one, hear what is still queued.
pub(super) fn serve_host<S>(
    edge: Edge<S>,
    observing: Option<Observing>,
    wire: Wire,
    stop: &EdgeStop,
) -> Result<(), AppError>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    let host = Arc::clone(&edge.host);
    let served = serve_http(edge, wire, stop);
    host.close();
    let effects = host.counts().effects;
    lgwks_std::trace::debug!(
        dispatched = effects.dispatched,
        answered = effects.answered,
        refused = effects.refused,
        "app: the host closed"
    );
    drop(observing);
    served
}

/// axum on the process driver until `stop` is given and every connection
/// has drained.
fn serve_http<S>(edge: Edge<S>, wire: Wire, stop: &EdgeStop) -> Result<(), AppError>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    // Blocking a thread a runtime already drives panics in the driver and
    // stalls every task parked on it; refuse before the driver is taken.
    if crate::rt::runtime::inside_runtime() {
        return refused(AppError::ServeIo {
            cause: std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "serve was called on a thread a runtime already drives",
            ),
        });
    }
    let ready = wire
        .tcp()
        .set_nonblocking(true)
        .and_then(|()| crate::rt::runtime::driver());
    let handle = match ready {
        Ok(handle) => handle,
        Err(cause) => return refused(AppError::ServeIo { cause }),
    };
    let router = Router::new()
        .fallback(ingress::<S>)
        .with_state(Arc::new(edge));
    let token = stop.token().clone();
    let served = handle.block_on(async move {
        let shutdown = token.clone().cancelled_owned();
        // One bounded connection loop under the edge (ADR 0111): the cap, the
        // head, idle and body-stall clocks, and the counters it reports.
        let gate = crate::rt::conn::Gate::for_this_process(token.clone());
        let counters = Arc::clone(gate.counters());
        let app = crate::rt::conn::served(router);
        let served = match wire {
            Wire::Plain(listener) => {
                lgwks_deps::axum::serve(crate::rt::conn::tcp(listener, gate)?, app)
                    .with_graceful_shutdown(shutdown)
                    .into_future()
                    .await
            }
            #[cfg(feature = "tls")]
            Wire::Tls(listener, tls) => {
                let listener = lgwks_deps::tokio::net::TcpListener::from_std(listener)?;
                let sessions = super::tls::TlsListener::start(listener, &tls, gate, token)?;
                lgwks_deps::axum::serve(sessions, app)
                    .with_graceful_shutdown(shutdown)
                    .into_future()
                    .await
            }
        };
        counters.report();
        served
    });
    match served {
        Ok(()) => Ok(()),
        Err(cause) => refused(AppError::ServeIo { cause }),
    }
}

/// Who `headers` say this request is, or the answer that refuses it.
fn admit(
    authenticator: &Authenticate,
    tenant: &str,
    headers: &HeaderMap,
) -> Result<Principal, Box<HttpResponse>> {
    let Some(view) = RequestHeaders::bounded(headers) else {
        lgwks_std::trace::debug!(tenant, "app: a request head was over the ceiling");
        return Err(Box::new(answer(
            431,
            b"the request head is over the edge's ceiling".to_vec(),
        )));
    };
    match authenticator(tenant, &view) {
        Some(who) => Ok(who),
        None => {
            lgwks_std::trace::debug!(tenant, "app: a request was not authenticated");
            let mut unknown = answer(401, b"name yourself".to_vec());
            unknown
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            Err(Box::new(unknown))
        }
    }
}

/// Whether `headers` declare a JSON body, `application/json` or a `+json` type
/// (RFC 6839 section 3.1). A web page can send the other types to another site
/// with no preflight, so they never reach a handler (CWE-352).
fn declares_json(headers: &HeaderMap) -> bool {
    let Some(Ok(declared)) = headers.get(header::CONTENT_TYPE).map(HeaderValue::to_str) else {
        return false;
    };
    let essence = match declared.split_once(';') {
        Some((essence, _)) => essence,
        None => declared,
    };
    let Some((kind, subtype)) = essence.trim().split_once('/') else {
        return false;
    };
    let subtype = subtype.to_ascii_lowercase();
    kind.eq_ignore_ascii_case("application")
        && (subtype == "json"
            || subtype
                .strip_suffix("+json")
                .is_some_and(|name| !name.is_empty()))
}

/// The one exit of the edge: every answer it writes leaves through here, where
/// the app's observer, when it has one, is told of it.
pub(super) async fn ingress<S>(
    State(edge): State<Arc<Edge<S>>>,
    request: HttpRequest,
) -> HttpResponse
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    let (parts, body) = request.into_parts();
    let Some(recorder) = edge.recorder.as_deref() else {
        return respond(&edge, &parts, body, None).await;
    };
    let mut arrival = recorder.arrived(parts.method.as_str(), parts.uri.path());
    let response = respond(&edge, &parts, body, Some(&mut arrival)).await;
    recorder.answered(arrival, &response);
    response
}

/// Queue one request on its tenant's cell and await the answer, telling
/// `arrival`, when the app is observed, what the edge learnt on the way.
async fn respond<S>(
    edge: &Edge<S>,
    parts: &Parts,
    body: Body,
    arrival: Option<&mut Arrival>,
) -> HttpResponse
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    if let Some(probe) = liveness(parts.method.as_str(), parts.uri.path(), &edge.stop) {
        if let Some(arrival) = arrival {
            arrival.probed(parts.uri.path());
        }
        return probe;
    }
    let Some((tenant, rest)) = tenant_of(parts.uri.path()) else {
        return answer(400, b"name a tenant: /t/{tenant}/...".to_vec());
    };
    if !crate::ecs::valid_tenant(tenant) {
        return refused_answer(SubmitRefused::Tenant);
    }
    let principal = match edge.authenticator {
        Some(ref authenticator) => match admit(authenticator, tenant, &parts.headers) {
            Ok(who) => Some(who),
            Err(refusal) => return *refusal,
        },
        None => None,
    };
    if let Some(arrival) = arrival {
        arrival.admitted(tenant, principal.as_ref());
    }
    // Held until this answer is written or the caller leaves (#1042).
    let (_permit, ceiling) = match edge.gate.admit(tenant) {
        Ok(admitted) => admitted,
        Err(refusal) => return *refusal,
    };
    let path = normalise_path(rest);
    let method = match edge.routes.find(parts.method.as_str(), &path) {
        Found::Route(method, _) => method,
        Found::OtherVerb(allow) => {
            let mut refusal = answer(405, b"this route does not take this method".to_vec());
            refusal
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static(allow));
            return refusal;
        }
        Found::Nowhere => return answer(404, b"no such route".to_vec()),
    };
    let body = match read_body_within(body, ceiling).await {
        Ok(body) => body,
        Err(over) => return *over,
    };
    if !body.is_empty() && !declares_json(&parts.headers) {
        lgwks_std::trace::debug!(tenant, "app: a body was not declared JSON");
        return answer(415, b"send this body as application/json".to_vec());
    }
    let message = AppMessage::Route {
        tenant: tenant.into(),
        method,
        path,
        body: body.as_ref().into(),
        principal,
    };
    let reply = Arc::new(ReplySlot::new());
    if let Err(refusal) = edge.host.try_submit(tenant, message, Arc::clone(&reply)) {
        return refused_answer(refusal);
    }
    let pending = answer_pending(PendingReply::new(reply));
    let Some(held_for) = edge.held_for else {
        return pending.await;
    };
    match crate::rt::time::timeout(held_for, pending).await {
        Ok(answered) => answered,
        Err(elapsed) => {
            lgwks_std::trace::debug!(%elapsed, tenant, "app: a held request ran out of time");
            answer(
                504,
                b"no answer in time; the command may have landed, so retry it with its key"
                    .to_vec(),
            )
        }
    }
}
