//! One bounded connection loop under every HTTP edge (ADR 0111, #1199).
//!
//! axum serves any [`Listener`]: [`TcpEdge`] (and the TLS edge beside it) is
//! the one every edge serves on. It takes a connection permit before the TCP
//! accept, so a full edge stops accepting and the kernel's backlog queues the
//! rest. The cap is `min(10,000, soft limit - 256)` after
//! `lgwks_std::process::raise_open_files`. Each connection keeps three clocks
//! on the declared [`Clock`]:
//!
//! - head: 20 s from a request's first byte to its parsed head;
//! - idle: 90 s with no byte either way between requests, above an ALB's 60 s;
//! - body stall: 30 s with no progress on a request-body read the handler waits on.
//!
//! The IO keeps the first two; [`mark`], a layer on every edge's router, keeps
//! the third and tells the IO when a head was parsed and its answer was ready.
//! A connection past a clock is closed and counted in [`Counters`] by reason.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use lgwks_deps::axum::body::{Body, Bytes};
use lgwks_deps::axum::extract::connect_info::Connected;
use lgwks_deps::axum::extract::{ConnectInfo, Request};
use lgwks_deps::axum::middleware::Next;
use lgwks_deps::axum::response::Response;
use lgwks_deps::axum::serve::{IncomingStream, Listener};
use lgwks_deps::http_body::{Body as HttpBody, Frame, SizeHint};
use lgwks_deps::tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use lgwks_deps::tokio::net::TcpStream;
use lgwks_deps::tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::clock::Clock;
use crate::rt::sync::CancellationToken;

/// The most connections one edge holds, whatever the descriptor limit allows.
pub(crate) const MAX_CONNECTIONS: usize = 10_000;
/// Descriptors kept back for files, logs and the store beside the connections.
pub(crate) const RESERVED_DESCRIPTORS: u64 = 256;
/// The cap when the descriptor limit cannot be read: 1,024 less the reserve.
const CAP_UNREAD: usize = 768;

/// The three per-connection clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Clocks {
    /// From a request's first byte to its parsed head.
    pub(crate) head: Duration,
    /// With no byte either way between requests.
    pub(crate) idle: Duration,
    /// With no progress on a request-body read the handler waits on.
    pub(crate) body_stall: Duration,
}

impl Clocks {
    /// ADR 0111's values: 20 s, 90 s and 30 s.
    pub(crate) const EDGE: Self = Self {
        head: Duration::from_secs(20),
        idle: Duration::from_secs(90),
        body_stall: Duration::from_secs(30),
    };
}

/// Why connections closed, and how many are open, for one edge.
#[derive(Debug, Default)]
pub(crate) struct Counters {
    /// Open now.
    pub(crate) open: AtomicU64,
    /// Accepted since the edge started.
    pub(crate) accepted: AtomicU64,
    /// Closed because a head took longer than its clock.
    pub(crate) closed_head: AtomicU64,
    /// Closed idle between requests.
    pub(crate) closed_idle: AtomicU64,
    /// Closed because a request body stalled.
    pub(crate) closed_body: AtomicU64,
    /// Closed by the edge's drain at its stop.
    pub(crate) closed_drain: AtomicU64,
    /// The connection cap in force.
    pub(crate) cap: AtomicUsize,
}

impl Counters {
    /// Log the counters once, at the edge's end.
    pub(crate) fn report(&self) {
        lgwks_std::trace::info!(
            accepted = self.accepted.load(Ordering::SeqCst),
            open = self.open.load(Ordering::SeqCst),
            closed_head = self.closed_head.load(Ordering::SeqCst),
            closed_idle = self.closed_idle.load(Ordering::SeqCst),
            closed_body = self.closed_body.load(Ordering::SeqCst),
            closed_drain = self.closed_drain.load(Ordering::SeqCst),
            cap = self.cap.load(Ordering::SeqCst),
            "edge: connections"
        );
    }
}

/// No request is in flight; the idle clock runs.
const IDLE: u8 = 0;
/// A request's first byte arrived; its head is not parsed yet.
const HEAD: u8 = 1;
/// A head was parsed and its handler has not answered yet.
const REQUEST: u8 = 2;

/// Why a clock closed a connection.
#[derive(Debug, Clone, Copy)]
enum Expiry {
    /// The head clock.
    Head,
    /// The idle clock.
    Idle,
    /// The body-stall clock.
    Body,
}

/// `duration` in nanoseconds, saturating at `u64::MAX` (584 years).
fn nanos(duration: Duration) -> u64 {
    duration
        .as_secs()
        .saturating_mul(1_000_000_000)
        .saturating_add(u64::from(duration.subsec_nanos()))
}

/// One connection's state, shared by its IO and its requests.
#[derive(Debug)]
pub(crate) struct Conn {
    /// The declared clock every deadline reads.
    clock: Clock,
    /// The clocks' lengths.
    clocks: Clocks,
    /// [`IDLE`], [`HEAD`] or [`REQUEST`].
    phase: AtomicU8,
    /// When the phase's clock started, as nanoseconds on `clock`.
    since: AtomicU64,
    /// A clock ran out: every later read and write fails.
    doomed: AtomicBool,
    /// The edge's counters.
    counters: Arc<Counters>,
    /// The edge's stop, so a close after it counts as drained.
    stop: CancellationToken,
}

impl Conn {
    /// Now on the declared clock, as nanoseconds.
    fn now(&self) -> u64 {
        nanos(self.clock.now())
    }

    /// Start `phase`'s clock now.
    fn enter(&self, phase: u8) {
        self.since.store(self.now(), Ordering::SeqCst);
        self.phase.store(phase, Ordering::SeqCst);
    }

    /// Bytes arrived: an idle connection starts a head.
    fn on_read(&self) {
        if self.phase.load(Ordering::SeqCst) == IDLE {
            self.enter(HEAD);
        }
    }

    /// Bytes left: an idle connection's clock restarts, so a streamed answer
    /// is never idle while it writes.
    fn on_write(&self) {
        if self.phase.load(Ordering::SeqCst) == IDLE {
            self.since.store(self.now(), Ordering::SeqCst);
        }
    }

    /// The deadline a pending read waits under, when its phase has one.
    fn deadline(&self) -> Option<(u64, Expiry)> {
        let (length, expiry) = match self.phase.load(Ordering::SeqCst) {
            IDLE => (self.clocks.idle, Expiry::Idle),
            HEAD => (self.clocks.head, Expiry::Head),
            _ => return None,
        };
        Some((
            self.since
                .load(Ordering::SeqCst)
                .saturating_add(nanos(length)),
            expiry,
        ))
    }

    /// A clock ran out: doom the connection and count why.
    fn expire(&self, expiry: Expiry) {
        if self.doomed.swap(true, Ordering::SeqCst) {
            return;
        }
        let counter = match expiry {
            Expiry::Head => &self.counters.closed_head,
            Expiry::Idle => &self.counters.closed_idle,
            Expiry::Body => &self.counters.closed_body,
        };
        counter.fetch_add(1, Ordering::SeqCst);
        lgwks_std::trace::debug!(?expiry, "edge: a connection's clock ran out; closing it");
    }

    /// A sleep on the declared clock until `deadline`, owned so a poll can
    /// hold it across wakes.
    fn sleep_until(&self, deadline: u64) -> Timer {
        let clock = self.clock.clone();
        let left = Duration::from_nanos(deadline.saturating_sub(self.now()));
        (deadline, Box::pin(async move { clock.sleep(left).await }))
    }
}

/// An armed sleep and the deadline it is for.
type Timer = (u64, Pin<Box<dyn Future<Output = ()> + Send>>);

/// Poll `timer` against `deadline`; `true` once the deadline itself has passed.
///
/// Lazy, so a busy connection arms no timer per request: a timer armed at or
/// before the deadline is kept, and when it fires early it is re-armed at the
/// real deadline. A deadline earlier than the armed timer re-arms at once, at
/// most `lead` from now. Two passes are enough: after an early fire the timer is
/// re-armed at most `lead` ahead, so it is pending or it is the deadline's own.
fn ran_out(
    conn: &Conn,
    timer: &mut Option<Timer>,
    deadline: u64,
    lead: u64,
    cx: &mut Context<'_>,
) -> bool {
    for _pass in 0..2 {
        let slot = match timer.take() {
            Some(kept) if kept.0 <= deadline => timer.insert(kept),
            _ => {
                let arm_at = deadline.min(conn.now().saturating_add(lead.max(1)));
                timer.insert(conn.sleep_until(arm_at))
            }
        };
        if slot.1.as_mut().poll(cx).is_pending() {
            return false;
        }
        if slot.0 >= deadline {
            return true;
        }
        // Fired at an earlier deadline the connection has since moved past.
        *timer = None;
    }
    false
}

/// The connection cap and clocks one edge serves under.
#[derive(Debug, Clone)]
pub(crate) struct Gate {
    /// One permit per open connection.
    permits: Arc<Semaphore>,
    /// The edge's counters.
    counters: Arc<Counters>,
    /// The declared clock.
    clock: Clock,
    /// The clocks' lengths.
    clocks: Clocks,
    /// The edge's stop.
    stop: CancellationToken,
}

impl Gate {
    /// The gate for an edge in this process: the descriptor limit raised, the
    /// cap sized from it, the wall clock and ADR 0111's clocks.
    pub(crate) fn for_this_process(stop: CancellationToken) -> Self {
        Self::new(cap_for_this_process(), Clocks::EDGE, Clock::wall(), stop)
    }

    /// A gate of `cap` connections under `clocks` on `clock`.
    pub(crate) fn new(cap: usize, clocks: Clocks, clock: Clock, stop: CancellationToken) -> Self {
        let counters = Arc::new(Counters::default());
        counters.cap.store(cap, Ordering::SeqCst);
        Self {
            permits: Arc::new(Semaphore::new(cap)),
            counters,
            clock,
            clocks,
            stop,
        }
    }

    /// The edge's counters.
    pub(crate) fn counters(&self) -> &Arc<Counters> {
        &self.counters
    }

    /// A connection permit, held from before the accept to the close. The
    /// semaphore is never closed, so this waits for room and never fails.
    pub(crate) async fn permit(&self) -> OwnedSemaphorePermit {
        loop {
            match Arc::clone(&self.permits).acquire_owned().await {
                Ok(permit) => return permit,
                Err(closed) => {
                    lgwks_std::trace::error!(%closed, "edge: the connection semaphore closed; accepting nothing");
                    std::future::pending::<()>().await;
                }
            }
        }
    }

    /// Watch `io`, which holds `permit`.
    pub(crate) fn watch<Io>(&self, io: Io, permit: OwnedSemaphorePermit) -> Watched<Io> {
        self.counters.accepted.fetch_add(1, Ordering::SeqCst);
        self.counters.open.fetch_add(1, Ordering::SeqCst);
        let conn = Arc::new(Conn {
            clock: self.clock.clone(),
            clocks: self.clocks,
            phase: AtomicU8::new(IDLE),
            since: AtomicU64::new(0),
            doomed: AtomicBool::new(false),
            counters: Arc::clone(&self.counters),
            stop: self.stop.clone(),
        });
        conn.enter(IDLE);
        Watched {
            io,
            conn,
            timer: None,
            _permit: permit,
        }
    }
}

/// The cap after raising the descriptor limit: `min(10,000, soft - 256)`, at
/// least 1. Windows has no socket limit to raise.
fn cap_for_this_process() -> usize {
    #[cfg(unix)]
    {
        match lgwks_std::process::raise_open_files() {
            Ok(soft) => {
                let room = soft.saturating_sub(RESERVED_DESCRIPTORS).max(1);
                let cap = match usize::try_from(room) {
                    Ok(room) => room.min(MAX_CONNECTIONS),
                    Err(_past_usize) => MAX_CONNECTIONS,
                };
                lgwks_std::trace::info!(
                    soft,
                    cap,
                    "edge: connection cap sized from the descriptor limit"
                );
                cap
            }
            Err(error) => {
                lgwks_std::trace::warn!(%error, cap = CAP_UNREAD, "edge: the descriptor limit could not be raised");
                CAP_UNREAD
            }
        }
    }
    #[cfg(not(unix))]
    {
        MAX_CONNECTIONS
    }
}

/// One watched connection: its IO, its shared state, its armed clock and the
/// permit it holds until it closes.
pub(crate) struct Watched<Io> {
    /// The stream.
    io: Io,
    /// The state its requests share.
    conn: Arc<Conn>,
    /// The armed sleep.
    timer: Option<Timer>,
    /// Released when the connection closes.
    _permit: OwnedSemaphorePermit,
}

impl<Io> Watched<Io> {
    /// The state this connection's requests share.
    pub(crate) fn conn(&self) -> &Arc<Conn> {
        &self.conn
    }

    /// Wait on the phase's clock; past it, the read fails and the connection closes.
    fn wait(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // In a request no clock of the IO runs; its armed timer is kept for
        // the idle clock after, so a request costs no timer of its own.
        let Some((deadline, expiry)) = self.conn.deadline() else {
            return Poll::Pending;
        };
        let clocks = self.conn.clocks;
        let lead = nanos(clocks.head.min(clocks.idle));
        if ran_out(&self.conn, &mut self.timer, deadline, lead, cx) {
            self.conn.expire(expiry);
            return Poll::Ready(Err(timed_out()));
        }
        Poll::Pending
    }
}

/// The error a closed clock answers.
fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "a connection clock ran out")
}

impl<Io> Drop for Watched<Io> {
    fn drop(&mut self) {
        let counters = &self.conn.counters;
        counters.open.fetch_sub(1, Ordering::SeqCst);
        if self.conn.stop.is_cancelled() && !self.conn.doomed.load(Ordering::SeqCst) {
            counters.closed_drain.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl<Io: AsyncRead + Unpin> AsyncRead for Watched<Io> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.conn.doomed.load(Ordering::SeqCst) {
            return Poll::Ready(Err(timed_out()));
        }
        let before = buf.filled().len();
        match Pin::new(&mut this.io).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() > before {
                    this.conn.on_read();
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => this.wait(cx),
        }
    }
}

impl<Io: AsyncWrite + Unpin> AsyncWrite for Watched<Io> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.conn.doomed.load(Ordering::SeqCst) {
            return Poll::Ready(Err(timed_out()));
        }
        let written = Pin::new(&mut this.io).poll_write(cx, buf);
        if let Poll::Ready(Ok(count)) = written
            && count > 0
        {
            this.conn.on_write();
        }
        written
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

/// Plain TCP under a [`Gate`]: the permit is taken before the accept.
pub(crate) struct TcpEdge {
    /// The bound listener.
    listener: lgwks_deps::tokio::net::TcpListener,
    /// The cap and clocks.
    gate: Gate,
}

impl TcpEdge {
    /// Serve `listener` under `gate`.
    pub(crate) fn new(listener: lgwks_deps::tokio::net::TcpListener, gate: Gate) -> Self {
        Self { listener, gate }
    }
}

impl Listener for TcpEdge {
    type Io = Watched<TcpStream>;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let permit = self.gate.permit().await;
            match self.listener.accept().await {
                Ok((stream, peer)) => {
                    if let Err(error) = stream.set_nodelay(true) {
                        lgwks_std::trace::debug!(%error, %peer, "edge: TCP_NODELAY was refused");
                    }
                    return (self.gate.watch(stream, permit), peer);
                }
                Err(error) => accept_failed(&error).await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// Log an accept failure; pause a second unless it was one connection's own,
/// so a full descriptor table does not spin the loop.
pub(crate) async fn accept_failed(error: &io::Error) {
    let own = matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    );
    if own {
        lgwks_std::trace::debug!(%error, "edge: a connection ended before accept");
    } else {
        lgwks_std::trace::warn!(%error, "edge: accept failed; pausing");
        crate::rt::time::sleep(Duration::from_secs(1)).await;
    }
}

/// A request's view of its connection, put on every request by
/// `into_make_service_with_connect_info::<Handle>()`.
#[derive(Debug, Clone)]
pub(crate) struct Handle(Arc<Conn>);

impl Connected<IncomingStream<'_, TcpEdge>> for Handle {
    fn connect_info(stream: IncomingStream<'_, TcpEdge>) -> Self {
        Self::of(stream.io().conn())
    }
}

impl Handle {
    /// The handle over `conn`: the plain listener's and the TLS listener's one
    /// way to make it, so a build without `tls` still reaches it.
    pub(crate) fn of(conn: &Arc<Conn>) -> Self {
        Self(Arc::clone(conn))
    }
}

/// `router` as every edge serves it: under [`mark`], with each request's
/// [`Handle`] put on it by the listener.
pub(crate) fn served(
    router: lgwks_deps::axum::Router,
) -> lgwks_deps::axum::extract::connect_info::IntoMakeServiceWithConnectInfo<
    lgwks_deps::axum::Router,
    Handle,
> {
    router
        .layer(lgwks_deps::axum::middleware::from_fn(mark))
        .into_make_service_with_connect_info::<Handle>()
}

/// Plain TCP on `listener` under `gate`, for `axum::serve`.
pub(crate) fn tcp(listener: std::net::TcpListener, gate: Gate) -> io::Result<TcpEdge> {
    Ok(TcpEdge::new(
        lgwks_deps::tokio::net::TcpListener::from_std(listener)?,
        gate,
    ))
}

/// The layer on every edge's router: the head was parsed, so its clock stops;
/// the body is read under the body-stall clock; the answer is ready, so the
/// idle clock starts.
pub(crate) async fn mark(request: Request, next: Next) -> Response {
    let Some(ConnectInfo(Handle(conn))) =
        request.extensions().get::<ConnectInfo<Handle>>().cloned()
    else {
        return next.run(request).await;
    };
    conn.enter(REQUEST);
    // A body already at its end has nothing to stall on, so a GET or an
    // empty POST keeps its body as it came, with no second box.
    let response = if request.body().is_end_stream() {
        next.run(request).await
    } else {
        let (parts, body) = request.into_parts();
        let body = Body::new(Stalled::new(body, Arc::clone(&conn)));
        next.run(Request::from_parts(parts, body)).await
    };
    conn.enter(IDLE);
    response
}

/// A request body read under the body-stall clock.
struct Stalled {
    /// The body.
    inner: Body,
    /// Its connection.
    conn: Arc<Conn>,
    /// The armed sleep.
    timer: Option<Timer>,
    /// When the last frame arrived, as nanoseconds on the clock.
    progressed: u64,
}

impl Stalled {
    /// `inner`, read under `conn`'s body-stall clock from now.
    fn new(inner: Body, conn: Arc<Conn>) -> Self {
        let progressed = conn.now();
        Self {
            inner,
            conn,
            timer: None,
            progressed,
        }
    }
}

impl HttpBody for Stalled {
    type Data = Bytes;
    type Error = lgwks_deps::axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(frame) => {
                // The deadline moves later; the armed timer is kept (see `ran_out`).
                this.progressed = this.conn.now();
                Poll::Ready(frame)
            }
            Poll::Pending => {
                let stall = nanos(this.conn.clocks.body_stall);
                let deadline = this.progressed.saturating_add(stall);
                if ran_out(&this.conn, &mut this.timer, deadline, stall, cx) {
                    this.conn.expire(Expiry::Body);
                    return Poll::Ready(Some(Err(lgwks_deps::axum::Error::new(timed_out()))));
                }
                Poll::Pending
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

#[cfg(test)]
#[path = "conn/sim_conn.rs"]
mod sim_conn;
