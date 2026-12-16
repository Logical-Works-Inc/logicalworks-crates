//! The exchange behind [`super::get_with`] and [`super::post_with`]: URL
//! validation, the agent for one call or one [`Client`](super::Client), the
//! bounded body read, and the mapping of ureq's errors into [`super::Error`].
//! The redirect walk lives in [`super::walk`]: this module builds the agent
//! an exchange walks on and drains (or streams) the final response.

use std::io::Read;

use iri_string::types::UriAbsoluteStr;
use ureq::ResponseExt;

use super::address::Unresolved;
use super::{
    BodyPolicy, Error, FailureCause, FailureKind, FailureStage, Options, READ_CHUNK_BYTES,
    Response, Truncation,
};

// ── Exchange ────────────────────────────────────────────────────────────────

/// Reject anything that is not an absolute http(s) URI before dialing.
///
/// Four shapes are refused, and all four return the same [`Error::InvalidUrl`]:
/// a string that is not an absolute URI at all, a missing or non-http(s)
/// scheme, a URL with no authority, and a URL whose host is empty. The
/// rejection is silent (nothing is written to stderr), and the diagnostic
/// names the failure class, never the raw URL: a caller-supplied URL can carry
/// credentials or tokens in its userinfo or its query string. The caller already
/// holds the URL it passed in, so the class is the whole of what it does not
/// have.
///
/// A URL that fails here never reaches a socket.
pub fn validate_url(url: &str) -> Result<(), Error> {
    // Class-only, for the reason `resolve_location` states: ureq's message
    // embeds the raw URI.
    if UriAbsoluteStr::new(url).is_err() {
        let refusal = Err(Error::InvalidUrl);
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "validate_url: returning an error to the caller");
        return refusal;
    }
    let Some(scheme) = url.split_once(':').map(|(scheme, _)| scheme) else {
        let refusal = Err(Error::InvalidUrl);
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "validate_url: returning an error to the caller");
        return refusal;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        let refusal = Err(Error::InvalidUrl);
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "validate_url: returning an error to the caller");
        return refusal;
    }
    // An absolute URI may be authority-less (`http:user:SECRET@host` parses),
    // but it is not a valid request target. ureq refuses such a URL with a
    // message that embeds the raw text, so reject it here, class-only, rather
    // than let a lower layer echo it.
    //
    // `scheme` is a slice of `url`, so its length is already bounded by
    // `url.len()`; the offset past the `:` therefore cannot overflow, and
    // `checked_add` states that bound rather than relying on it. `get` rather
    // than an index: the offset is `url`'s only ASCII byte by construction, but
    // a `Some` here proves the bound instead of asserting it.
    let Some(rest) = scheme
        .len()
        .checked_add(1)
        .and_then(|after| url.get(after..))
    else {
        let refusal = Err(Error::InvalidUrl);
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "validate_url: returning an error to the caller");
        return refusal;
    };
    let Some(authority) = rest.strip_prefix("//") else {
        let refusal = Err(Error::InvalidUrl);
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "validate_url: returning an error to the caller");
        return refusal;
    };
    // With no `/`, `?` or `#` after it, the authority is the whole remainder: a
    // URL may end at its authority, and refusing that would refuse a valid one.
    let (host, _) = split_before(authority, &['/', '?', '#']);
    if host.is_empty() {
        let refusal = Err(Error::InvalidUrl);
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "validate_url: returning an error to the caller");
        return refusal;
    }
    Ok(())
}

/// Split `text` at the first of `delimiters`, keeping the delimiter at the
/// front of the tail; with none present the head is the whole text.
fn split_before<'text>(text: &'text str, delimiters: &[char]) -> (&'text str, &'text str) {
    match text
        .find(delimiters)
        .and_then(|end| text.split_at_checked(end))
    {
        Some(parts) => parts,
        None => (text, ""),
    }
}

/// Build the agent for `options`, pooling idle connections per `pool`.
///
/// A fresh agent per call is the documented cost model for a single shot: no
/// shared state between requests, and a burst pays a fresh handshake per
/// request. A [`Client`](super::Client) builds one agent and keeps it across
/// exchanges, so a second request to a reached origin reuses the idle
/// keep-alive connection instead of opening another one. Either way the TLS
/// material is validated here, before any socket opens, so a bad file is a
/// construction-time refusal rather than a first-request surprise.
///
/// The agent never follows a redirect itself: the walk follows them, so it
/// decides which caller headers each hop carries. ureq strips only
/// `Authorization` and `Cookie` on a redirect and forwards every other
/// header, so an `X-Api-Key` sent to one origin used to reach any origin it
/// redirected to.
///
/// `http_status_as_error(false)` is what makes a 4xx/5xx a [`Response`]
/// rather than an [`Error`]; the timeout is applied for each transport phase,
/// so the error identifies the phase whose bound elapsed. Body reads use the
/// same bound directly in the body reader.
///
/// A literal hop's resolve bound is left to the walk: [`super::walk`] sets
/// no resolve bound for an IP literal, whose lookup is a parse that cannot
/// block, and the caller's bound for a name. Request-level timeouts do not
/// affect pool sharing, so literals keep the fast path on a shared agent too.
///
/// `proxy` is set on every agent, `None` included, so ureq never reads a proxy
/// from the environment itself (ADR 0110): [`super::proxy::Routes`] decides
/// which agent, direct or proxied, each hop goes out on.
pub(super) fn agent_for(
    options: &Options,
    pool: &super::PoolConfig,
    proxy: Option<ureq::Proxy>,
) -> Result<ureq::Agent, Error> {
    let tls = options.tls.tls_config()?;
    let builder = ureq::Agent::config_builder()
        // Do not also set ureq's global timeout: when it equals the phase
        // limits, its earlier absolute deadline masks the typed phase timeout.
        .timeout_global(None)
        .timeout_resolve(Some(options.timeout))
        .timeout_connect(Some(options.timeout))
        .timeout_send_request(Some(options.timeout))
        .timeout_send_body(Some(options.timeout))
        .timeout_recv_response(Some(options.timeout))
        .timeout_recv_body(Some(options.timeout))
        // Zero: every 3xx comes back as a response, never an error, and the
        // walk owns the hop.
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(&options.user_agent)
        .max_idle_connections(pool.max_idle_connections)
        .max_idle_connections_per_host(pool.max_idle_connections_per_host)
        .max_idle_age(pool.max_idle_age)
        .tls_config(tls)
        // Always explicit: ureq takes a proxy from the environment unless
        // told otherwise. A proxy beside an address rule never gets here:
        // `Routes` refuses that pairing first, since a proxy resolves the
        // target itself and the rule would never see it.
        .proxy(proxy);
    Ok(options.addressing.agent(builder.build()))
}

/// Whether per-call `options` change an agent-level setting of `base`.
///
/// Agent-level settings (phase timeouts, TLS identity, pool sizes, address
/// rule and lookup, proxy) are baked into the agent when it is built, so a per-call
/// value that differs runs that call on a one-shot agent instead of the pool,
/// whose connections another rule may have admitted: still correct, just
/// unpooled for that call. Request-level settings (headers, the user agent,
/// body ceiling and policy, redirect policy, deadline remainder) override per
/// hop in [`super::walk`] and never affect pooling.
pub(super) fn agent_settings_differ(base: &Options, options: &Options) -> bool {
    base.timeout != options.timeout
        || base.tls != options.tls
        || base.pool != options.pool
        || !base
            .addressing
            .same(&options.addressing.or(&base.addressing))
        || proxy_of(options.proxy.or(base.proxy)) != proxy_of(base.proxy)
}

/// The proxy an unset choice means: [`Proxy::Off`](super::Proxy::Off).
fn proxy_of(choice: Option<super::Proxy>) -> super::Proxy {
    match choice {
        Some(proxy) => proxy,
        None => super::Proxy::Off,
    }
}

/// Run one call on a fresh one-shot agent, following redirects under the
/// caller's policy.
///
/// The routes are built from `options` for this call only and dropped with
/// it. The walk in [`super::walk`] owns the hop loop; this entry owns the
/// agents it walks on.
pub(super) fn exchange(
    url: &str,
    method: super::walk::Method<'_>,
    options: &Options,
) -> Result<Response, Error> {
    let routes = super::proxy::Routes::build(options, &options.pool)?;
    super::walk::exchange_on(&routes, url, method, options)
}

/// Remove userinfo, query and fragment from an absolute target for receipts.
pub(super) fn sanitized_target(uri: &str) -> String {
    let Some((scheme, remainder)) = uri.split_once("://") else {
        return String::from("<invalid-target>");
    };
    let (span, suffix) = split_before(remainder, &['/', '?', '#']);
    // Everything before the last `@` of the authority is userinfo and is dropped;
    // an authority with no `@` is kept whole.
    let authority = match span.rsplit_once('@') {
        Some((_userinfo, host)) => host,
        None => span,
    };
    // The query and the fragment are dropped as well, so the path is the span
    // before the first of either, or the whole suffix when it has neither.
    let (path, _) = split_before(suffix, &['?', '#']);
    let path = if path.is_empty() { "/" } else { path };
    format!("{scheme}://{authority}{path}")
}

/// Read a completed ureq response into the owned [`Response`].
///
/// Header bytes are retained alongside their lossy String compatibility view.
/// The body, by
/// contrast, is read strictly: only the I/O read can fail here, and a partial
/// read is reported as an [`Error::Failure`] at the body stage rather than returned as a short
/// body. Non-UTF-8 *bodies* are not an error at this layer: [`Response::text`]
/// is where that is decided.
///
/// The body is read under `options.max_body_bytes`; see [`read_bounded`] for
/// how the ceiling is enforced on the way in rather than checked on the way
/// out.
pub(super) fn response_of(
    mut response: ureq::http::Response<ureq::Body>,
    options: &Options,
    redirect_chain: Vec<String>,
) -> Result<Response, Error> {
    let (status, headers, header_bytes, final_target) = head_of(&response);
    let (body, truncation) = read_bounded(&mut response.body_mut().as_reader(), options)?;
    Ok(Response {
        status,
        headers,
        final_target,
        redirect_chain,
        header_bytes,
        body,
        truncation,
    })
}

/// A response's head as both shapes read it: status, lossy headers, exact
/// header bytes, and the sanitized final target.
type HeadParts = (u16, Vec<(String, String)>, Vec<(String, Vec<u8>)>, String);

/// Read the head of a completed ureq response, leaving its body untouched.
fn head_of(response: &ureq::http::Response<ureq::Body>) -> HeadParts {
    let status = response.status().as_u16();
    let header_bytes: Vec<(String, Vec<u8>)> = response
        .headers()
        .iter()
        .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
        .collect();
    let headers = header_bytes
        .iter()
        .map(|header| {
            (
                header.0.clone(),
                String::from_utf8_lossy(&header.1).into_owned(),
            )
        })
        .collect();
    let final_target = sanitized_target(&response.get_uri().to_string());
    (status, headers, header_bytes, final_target)
}

/// Refuse, from its head alone, a response that declares a body longer than
/// `options.max_body_bytes` under [`BodyPolicy::Whole`] (#1152).
///
/// The body is never read: a server that declares more than the ceiling is
/// refused with [`Error::BodyTooLarge`] whether it then sends the whole body,
/// a short one, or nothing, and the buffered and streamed shapes answer alike.
/// A preview keeps its prefix, so it is never refused here.
pub(super) fn refuse_declared_over(
    response: &ureq::http::Response<ureq::Body>,
    options: &Options,
) -> Result<(), Error> {
    if options.body_policy != BodyPolicy::Whole {
        return Ok(());
    }
    let headers: Vec<(&str, &[u8])> = response
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_bytes()))
        .collect();
    if declared_over(response.status().as_u16(), &headers, options.max_body_bytes) {
        let refusal = Err(Error::BodyTooLarge {
            limit: options.max_body_bytes,
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "refuse_declared_over: returning an error to the caller");
        return refusal;
    }
    Ok(())
}

/// Whether a head declares a body longer than `ceiling`.
///
/// RFC 9110 section 8.6 and RFC 9112 section 6.3 decide what the head means:
/// a 1xx, 204 or 304 sends no body whatever length it states (a 304 states the
/// representation's), a `Transfer-Encoding` overrides every `Content-Length`,
/// and a `Content-Length` is a decimal count, repeated or comma-listed only as
/// the same count. A head that frames its body any other way declares nothing
/// here: the bounded read still holds it to the ceiling. A count too long for
/// any integer is past every ceiling.
fn declared_over(status: u16, headers: &[(&str, &[u8])], ceiling: usize) -> bool {
    if status < 200 || status == 204 || status == 304 {
        return false;
    }
    if headers
        .iter()
        .any(|&(name, _)| name.eq_ignore_ascii_case("transfer-encoding"))
    {
        return false;
    }
    let mut declared: Option<&[u8]> = None;
    for &(name, value) in headers {
        if !name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        for item in value.split(|byte| *byte == b',') {
            let Some(count) = significant_digits(item) else {
                return false;
            };
            match declared {
                Some(seen) if seen != count => return false,
                _ => declared = Some(count),
            }
        }
    }
    match (declared, significant_digits(ceiling.to_string().as_bytes())) {
        // Decimal counts with no leading zero order by length, then by digit.
        (Some(count), Some(limit)) => count.len().cmp(&limit.len()).then(count.cmp(limit)).is_gt(),
        _ => false,
    }
}

/// The digits of one `Content-Length` item past its leading zeros (empty for
/// zero), or `None` when the item is not a decimal count.
fn significant_digits(item: &[u8]) -> Option<&[u8]> {
    let digits = item.trim_ascii();
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    match digits.iter().position(|digit| *digit != b'0') {
        Some(first) => digits.get(first..),
        None => Some(&[]),
    }
}
/// leaving the final body on the wire.
///
/// Status, headers, and provenance are read exactly like [`response_of`];
/// only the body differs: it stays on the wire as a
/// [`StreamedBody`](super::StreamedBody) under the exchange's ceiling
/// instead of being drained under it. Dropping that body half-read closes
/// the connection without returning it to the pool.
pub(super) fn stream_of(
    response: ureq::http::Response<ureq::Body>,
    options: &Options,
    redirect_chain: Vec<String>,
) -> super::StreamResponse {
    let (status, headers, header_bytes, final_target) = head_of(&response);
    let reader = response.into_body().into_reader();
    super::StreamResponse::new(
        status,
        headers,
        header_bytes,
        final_target,
        redirect_chain,
        options,
        reader,
    )
}

/// Read at most `options.max_body_bytes` from `reader`.
///
/// The ceiling is enforced *while* reading, not checked after: each `read` is
/// handed a window clamped to the bytes that remain, so the buffer never holds
/// more than the ceiling even momentarily, and a server that declares one
/// length and sends another cannot make this process allocate the difference.
/// The read never asks for more than [`READ_CHUNK_BYTES`], so a single
/// oversized frame is bounded too.
///
/// A body that fills the ceiling is not assumed to have ended there. One
/// further byte is read to tell a body that stopped exactly at the ceiling from
/// one that continues, and that byte is dropped rather than kept: it lies past
/// the ceiling, which is the one thing the ceiling exists to prevent. Keeping
/// it is also unnecessary, because the two cases are already distinguished by
/// the [`Truncation`] the response reports.
///
/// Under [`BodyPolicy::Whole`] a body that reached the ceiling is refused
/// outright: a prefix returned as a body is a short read the caller cannot see,
/// and the caller asked for a body. Under [`BodyPolicy::Preview`] the prefix is
/// the declared result.
pub(super) fn read_bounded(
    reader: &mut impl Read,
    options: &Options,
) -> Result<(Vec<u8>, Truncation), Error> {
    let ceiling = options.max_body_bytes;
    let mut body = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK_BYTES];
    let truncation = loop {
        let remaining = ceiling.saturating_sub(body.len());
        if remaining == 0 {
            break probe_for_more(reader)?;
        }
        // `wanted` is clamped to the chunk length, so the window is what
        // remains, or one chunk, whichever is smaller.
        let wanted = remaining.min(READ_CHUNK_BYTES);
        let window = chunk.get_mut(..wanted).ok_or_else(window_error)?;
        let read = reader
            .read(window)
            .map_err(|read_error| map_read_error(&read_error, FailureStage::Body))?;
        if read == 0 {
            break Truncation::Complete;
        }
        // A reader that reports more bytes than its window held is refused
        // rather than trusted: a count past `wanted` would carry the body past
        // its ceiling, whatever the chunk could hold.
        if read > wanted {
            #[cfg(feature = "trace")]
            crate::trace::debug!("read_bounded: returning an error to the caller");
            return Err(window_error());
        }
        reserve_for(&mut body, read, ceiling)?;
        body.extend_from_slice(chunk.get(..read).ok_or_else(window_error)?);
    };
    if options.body_policy == BodyPolicy::Whole && truncation == Truncation::Cut {
        let refusal = Err(Error::BodyTooLarge { limit: ceiling });
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "read_bounded: returning an error to the caller");
        return refusal;
    }
    Ok((body, truncation))
}

/// The refusal for a read window the chunk buffer cannot supply: a reader
/// that reports more bytes than it was given.
pub(super) fn window_error() -> Error {
    failure(
        FailureStage::Body,
        FailureKind::Transport,
        Some("a body read reported more bytes than its window".to_owned()),
    )
}

/// Make room for `incoming` more bytes, growing geometrically up to `ceiling`.
///
/// Doubling beats reserving exactly each chunk, which copies a large body's
/// growing buffer once per 8 KiB read. Clamping at the ceiling keeps the
/// capacity, like the length, within the bound the caller set. `incoming` never takes the length past `ceiling`,
/// because the read window was already clamped to what remains.
pub(super) fn reserve_for(
    body: &mut Vec<u8>,
    incoming: usize,
    ceiling: usize,
) -> Result<(), Error> {
    let needed = body.len().saturating_add(incoming);
    if needed <= body.capacity() {
        return Ok(());
    }
    let target = body
        .len()
        .saturating_mul(2)
        .max(READ_CHUNK_BYTES)
        .min(ceiling)
        .max(needed);
    body.try_reserve_exact(target.saturating_sub(body.len()))
        .map_err(|reserve_error| {
            failure(
                FailureStage::Body,
                FailureKind::Resource,
                Some(reserve_error.to_string()),
            )
        })
}

/// Whether `reader` has more to give, without keeping the byte.
///
/// Reading one byte is what makes [`Truncation::Cut`] a fact rather than a
/// guess for a body that ends exactly at the ceiling; discarding it is what
/// keeps the ceiling a bound on memory. A byte that is read and dropped is
/// still a byte consumed from the socket, which is correct here: the exchange
/// ends at this point, and the transport is about to stop reading the body
/// either way.
fn probe_for_more(reader: &mut impl Read) -> Result<Truncation, Error> {
    let mut scratch = [0_u8; 1];
    let read = reader
        .read(&mut scratch)
        .map_err(|read_error| map_read_error(&read_error, FailureStage::EofProbe))?;
    Ok(if read == 0 {
        Truncation::Complete
    } else {
        Truncation::Cut
    })
}

/// Fold a ureq failure into this crate's [`Error`].
///
/// A timeout keeps its own [`FailureKind::Timeout`] and the phase ureq names,
/// because it is the one transport failure a caller can act on by widening
/// [`Options::timeout`]. `BadUri` is
/// collapsed to [`Error::InvalidUrl`] for the same reason `validate_url` is
/// class-only: ureq's message embeds the raw URI, so the string is dropped
/// rather than carried into a caller's logs. Everything else keeps the
/// underlying detail, which names DNS, TCP, TLS, or protocol failure.
fn timeout_stage(timeout: ureq::Timeout) -> FailureStage {
    match timeout {
        ureq::Timeout::Resolve => FailureStage::Resolve,
        ureq::Timeout::Connect => FailureStage::Connect,
        ureq::Timeout::SendRequest | ureq::Timeout::SendBody | ureq::Timeout::Await100 => {
            FailureStage::Send
        }
        ureq::Timeout::RecvResponse => FailureStage::Headers,
        ureq::Timeout::RecvBody => FailureStage::Body,
        ureq::Timeout::Global
        | ureq::Timeout::PerCall
        | ureq::Timeout::PerRead
        | ureq::Timeout::PerWrite
        | _ => FailureStage::Deadline,
    }
}

/// Build the canonical, text-safe failure without including a raw URL.
pub(super) fn failure(stage: FailureStage, kind: FailureKind, cause: Option<String>) -> Error {
    Error::Failure {
        stage,
        kind,
        cause: cause.map(FailureCause::sanitized),
    }
}

/// Classify a body-reader error by its typed source and I/O kind.
pub(super) fn map_read_error(error: &std::io::Error, stage: FailureStage) -> Error {
    let ureq_timeout = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<ureq::Error>())
        .and_then(|source| {
            if let &ureq::Error::Timeout(timeout) = source {
                Some(timeout)
            } else {
                None
            }
        });
    // The whole-call deadline can expire during a body read; it is reported as
    // the deadline, not as the body phase's own bound.
    let stage = match ureq_timeout {
        Some(timeout) if timeout_stage(timeout) == FailureStage::Deadline => FailureStage::Deadline,
        _ => stage,
    };
    let timed_out = ureq_timeout.is_some() || error.kind() == std::io::ErrorKind::TimedOut;
    // `EINTR` is its own class at every stage: a signal landing in a socket
    // read is not a severed connection, and reporting it as one is what made a
    // signal look like an outage. The stage says how far the exchange got,
    // which is what decides whether a retry could repeat an effect.
    let kind = if timed_out {
        FailureKind::Timeout
    } else if error.kind() == std::io::ErrorKind::Interrupted {
        FailureKind::Interrupted
    } else {
        FailureKind::Transport
    };
    failure(stage, kind, Some(error.to_string()))
}

/// Fold ureq's typed error variants without interpreting display strings.
pub(super) fn map_error(error: ureq::Error, is_tls: bool) -> Error {
    match error {
        ureq::Error::Timeout(timeout) => {
            failure(timeout_stage(timeout), FailureKind::Timeout, None)
        }
        // ureq's `BadUri` message embeds the raw URI. `validate_url` rejects the
        // shapes that reach it, but collapse it to the class-only variant
        // anyway: a caller that logs the returned error must not receive the
        // userinfo or query string back.
        ureq::Error::BadUri(_) => Error::InvalidUrl,
        ureq::Error::HostNotFound => failure(FailureStage::Resolve, FailureKind::Transport, None),
        ureq::Error::Tls(cause) => failure(
            FailureStage::Tls,
            FailureKind::Transport,
            Some(cause.to_owned()),
        ),
        ureq::Error::Rustls(cause) => failure(
            FailureStage::Tls,
            FailureKind::Transport,
            Some(cause.to_string()),
        ),
        ureq::Error::TooManyRedirects => {
            failure(FailureStage::Redirect, FailureKind::RedirectLimit, None)
        }
        ureq::Error::RedirectFailed => {
            failure(FailureStage::Redirect, FailureKind::Transport, None)
        }
        ureq::Error::Io(cause) => {
            let kind = cause.kind();
            let stage = if matches!(
                kind,
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::AddrNotAvailable
                    | std::io::ErrorKind::NetworkUnreachable
            ) {
                FailureStage::Connect
            } else if is_tls
                && matches!(
                    kind,
                    std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof
                )
            {
                FailureStage::Tls
            } else {
                FailureStage::Request
            };
            map_read_error(&cause, stage)
        }
        ureq::Error::Protocol(cause) => failure(
            FailureStage::Headers,
            FailureKind::Transport,
            Some(cause.to_string()),
        ),
        ureq::Error::ConnectionFailed => {
            failure(FailureStage::Connect, FailureKind::Transport, None)
        }
        ureq::Error::Http(_) => failure(FailureStage::Request, FailureKind::InvalidRequest, None),
        ureq::Error::BodyExceedsLimit(_) => {
            failure(FailureStage::Body, FailureKind::Transport, None)
        }
        // The address resolver's own refusals travel as `Other`.
        ureq::Error::Other(other) => match other.downcast_ref::<Unresolved>() {
            Some(unresolved) => unresolved.error(),
            None => failure(FailureStage::Request, FailureKind::Transport, None),
        },
        ureq::Error::StatusCode(_)
        | ureq::Error::InvalidProxyUrl
        | ureq::Error::Pem(_)
        | ureq::Error::RequireHttpsOnly(_)
        | ureq::Error::LargeResponseHeader(..)
        | ureq::Error::ConnectProxyFailed(_)
        | ureq::Error::TlsRequired
        | _ => failure(FailureStage::Request, FailureKind::Transport, None),
    }
}

/// Whether `url` names the `https` scheme. Schemes are case-insensitive
/// (RFC 3986 §3.1) and [`validate_url`] admits `HTTPS://`, so a byte-exact
/// prefix check would file that spelling's TLS failures under the wrong stage.
pub(super) fn is_https(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// The declared-length rules of RFC 9110 section 8.6 and RFC 9112 section 6.3
/// (#1152), one head at a time.
#[cfg(test)]
mod declared_length_tests {
    use super::declared_over;

    /// One head of `status` carrying `headers`, judged at a 64-byte ceiling.
    fn over(status: u16, headers: &[(&str, &str)]) -> bool {
        let bytes: Vec<(&str, &[u8])> = headers
            .iter()
            .map(|&(name, value)| (name, value.as_bytes()))
            .collect();
        declared_over(status, &bytes, 64)
    }

    #[test]
    fn a_count_past_the_ceiling_is_over_and_one_at_it_is_not() {
        assert!(over(200, &[("Content-Length", "65")]));
        assert!(over(200, &[("content-length", "0065")]));
        assert!(over(200, &[("CONTENT-LENGTH", " 100 ")]));
        assert!(over(
            200,
            &[("Content-Length", "99999999999999999999999999999")]
        ));
        assert!(over(
            200,
            &[("Content-Length", "65, 65"), ("Content-Length", "65")]
        ));
        assert!(!over(200, &[("Content-Length", "64")]));
        assert!(!over(200, &[("Content-Length", "0064")]));
        assert!(!over(200, &[("Content-Length", "63")]));
        assert!(!over(200, &[("Content-Length", "0")]));
        assert!(!over(200, &[("Content-Type", "text/plain")]));
        assert!(!declared_over(200, &[("Content-Length", b"0")], 0));
        assert!(declared_over(200, &[("Content-Length", b"1")], 0));
    }

    #[test]
    fn a_head_that_frames_no_counted_body_declares_nothing() {
        for status in [100, 101, 199, 204, 304] {
            assert!(!over(status, &[("Content-Length", "65")]), "{status}");
        }
        for status in [200, 201, 205, 299, 300, 303, 305, 404, 500] {
            assert!(over(status, &[("Content-Length", "65")]), "{status}");
        }
        assert!(!over(
            200,
            &[("Transfer-Encoding", "chunked"), ("Content-Length", "65")]
        ));
        assert!(!over(
            200,
            &[("Content-Length", "65"), ("transfer-encoding", "chunked")]
        ));
        for odd in ["65, 66", "+65", "6 5", "", ",", "65,", "0x41", "-1"] {
            assert!(!over(200, &[("Content-Length", odd)]), "{odd:?}");
        }
        assert!(!over(
            200,
            &[("Content-Length", "65"), ("Content-Length", "66")]
        ));
    }
}
