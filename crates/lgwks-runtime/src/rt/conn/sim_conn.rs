//! ADR 0111's clocks against a model written from the ADR (#1199): seeded
//! runs of advances, client bytes, server writes, parsed heads and answers,
//! polled by hand on a virtual clock over an in-memory stream.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use lgwks_deps::axum::body::Body;
use lgwks_deps::http_body::{Body as HttpBody, Frame};
use lgwks_deps::tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, duplex};

use super::{Clocks, Gate, HEAD, IDLE, REQUEST, Stalled, Watched};
use crate::clock::Clock;
use crate::rt::sync::CancellationToken;
use lgwks_std::seeded::Seeded;

/// Short clocks, so a seeded run crosses each many times.
const CLOCKS: Clocks = Clocks {
    head: Duration::from_secs(20),
    idle: Duration::from_secs(90),
    body_stall: Duration::from_secs(30),
};

/// A sim failure, named.
type SimResult<T> = Result<T, String>;

/// One poll of `watched`'s read: the bytes it gave, pending, or its error kind.
fn read(watched: &mut Watched<DuplexStream>) -> Poll<Result<usize, io::ErrorKind>> {
    let mut cx = Context::from_waker(Waker::noop());
    let mut storage = [0_u8; 256];
    let mut buf = ReadBuf::new(&mut storage);
    match Pin::new(watched).poll_read(&mut cx, &mut buf) {
        Poll::Ready(Ok(())) => Poll::Ready(Ok(buf.filled().len())),
        Poll::Ready(Err(error)) => Poll::Ready(Err(error.kind())),
        Poll::Pending => Poll::Pending,
    }
}

/// Write `bytes` on `stream` at once, as a client or the server would.
fn write(stream: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> SimResult<()> {
    let mut cx = Context::from_waker(Waker::noop());
    match Pin::new(stream).poll_write(&mut cx, bytes) {
        Poll::Ready(Ok(count)) if count == bytes.len() => Ok(()),
        other @ Poll::Ready(_) | other @ Poll::Pending => {
            Err(format!("a {}-byte write answered {other:?}", bytes.len()))
        }
    }
}

/// A gate of `cap` on a virtual clock at zero, and its stop.
fn gate(cap: usize) -> (Gate, Clock, CancellationToken) {
    let clock = Clock::virtual_at(Duration::ZERO);
    let stop = CancellationToken::new();
    (
        Gate::new(cap, CLOCKS, clock.clone(), stop.clone()),
        clock,
        stop,
    )
}

/// A watched server end and its client end, under `gate`.
fn connect(gate: &Gate) -> SimResult<(Watched<DuplexStream>, DuplexStream)> {
    let permit = Arc::clone(&gate.permits)
        .try_acquire_owned()
        .map_err(|full| format!("no permit: {full}"))?;
    let (client, server) = duplex(64 * 1024);
    Ok((gate.watch(server, permit), client))
}

/// What the model says a connection is doing.
#[derive(Debug, Clone, Copy)]
struct Model {
    /// The phase.
    phase: u8,
    /// When its clock started.
    since: Duration,
    /// Closed by a clock.
    doomed: bool,
    /// Client bytes not yet read.
    unread: usize,
}

impl Model {
    /// The deadline a pending read waits under.
    fn deadline(&self) -> Option<Duration> {
        match self.phase {
            IDLE => Some(self.since.saturating_add(CLOCKS.idle)),
            HEAD => Some(self.since.saturating_add(CLOCKS.head)),
            _ => None,
        }
    }
}

#[test]
/// 2,048 seeded runs of 64 events: every read answers what the model says,
/// and the counters name each close by its clock.
fn sim_conn_clocks_match_the_model() -> SimResult<()> {
    for seed in 0..2_048_u64 {
        let mut state = Seeded::from_seed(seed);
        let (gate, clock, _stop) = gate(4);
        let (mut watched, mut client) = connect(&gate)?;
        let mut model = Model {
            phase: IDLE,
            since: Duration::ZERO,
            doomed: false,
            unread: 0,
        };
        let mut expired = [0_u64; 2];
        for step in 0..64 {
            let event = state.below(6).map_err(|error| error.to_string())?;
            let now = clock.now();
            match event {
                0 | 1 => {
                    let by =
                        Duration::from_secs(state.below(40).map_err(|error| error.to_string())?);
                    clock.advance(by).map_err(|error| error.to_string())?;
                }
                2 if !model.doomed => {
                    write(&mut client, b"GET")?;
                    model.unread = model.unread.saturating_add(3);
                }
                3 if !model.doomed => {
                    write(&mut watched, b"HTTP/1.1 200 OK\r\n")?;
                    if model.phase == IDLE {
                        model.since = now;
                    }
                }
                4 if !model.doomed && model.phase == HEAD => {
                    watched.conn().enter(REQUEST);
                    model.phase = REQUEST;
                    model.since = now;
                }
                5 if !model.doomed && model.phase == REQUEST => {
                    watched.conn().enter(IDLE);
                    model.phase = IDLE;
                    model.since = now;
                }
                _ => {}
            }
            let now = clock.now();
            let expected = if model.doomed {
                Poll::Ready(Err(io::ErrorKind::TimedOut))
            } else if model.unread > 0 {
                let given = model.unread;
                model.unread = 0;
                if model.phase == IDLE {
                    model.phase = HEAD;
                    model.since = now;
                }
                Poll::Ready(Ok(given))
            } else {
                match model.deadline() {
                    Some(deadline) if now >= deadline => {
                        model.doomed = true;
                        let slot = usize::from(model.phase == IDLE);
                        if let Some(count) = expired.get_mut(slot) {
                            *count = count.saturating_add(1);
                        }
                        Poll::Ready(Err(io::ErrorKind::TimedOut))
                    }
                    _ => Poll::Pending,
                }
            };
            let got = read(&mut watched);
            if got != expected {
                return Err(format!(
                    "seed {seed} step {step} at {now:?}: read {got:?}, the model {expected:?}"
                ));
            }
        }
        let counters = gate.counters();
        let seen = [
            counters.closed_head.load(Ordering::SeqCst),
            counters.closed_idle.load(Ordering::SeqCst),
        ];
        if seen != expired {
            return Err(format!(
                "seed {seed}: closes [head, idle] {seen:?}, the model {expired:?}"
            ));
        }
    }
    Ok(())
}

#[test]
/// A slowloris: a byte every 10 s never resets the head clock, so the head
/// ends 20 s after its first byte whatever trickles in.
fn sim_conn_a_trickled_head_ends_at_its_clock() -> SimResult<()> {
    let (gate, clock, _stop) = gate(1);
    let (mut watched, mut client) = connect(&gate)?;
    for _ in 0..2 {
        write(&mut client, b"G")?;
        if read(&mut watched) != Poll::Ready(Ok(1)) {
            return Err("a trickled byte was not read".to_owned());
        }
        if read(&mut watched).is_ready() {
            return Err("the head ended before its clock".to_owned());
        }
        clock
            .advance(Duration::from_secs(10))
            .map_err(|error| error.to_string())?;
    }
    write(&mut client, b"E")?;
    if read(&mut watched) != Poll::Ready(Ok(1)) {
        return Err("the last trickled byte was not read".to_owned());
    }
    match read(&mut watched) {
        Poll::Ready(Err(io::ErrorKind::TimedOut)) => {}
        other @ Poll::Ready(_) | other @ Poll::Pending => {
            return Err(format!("20 s into a head, a read answered {other:?}"));
        }
    }
    if gate.counters().closed_head.load(Ordering::SeqCst) != 1 {
        return Err("the head close was not counted".to_owned());
    }
    Ok(())
}

#[test]
/// The cap: with every permit held, no more is given; a close returns one.
fn sim_conn_the_cap_holds_and_a_close_frees_a_slot() -> SimResult<()> {
    let (gate, _clock, _stop) = gate(2);
    let first = connect(&gate)?;
    let second = connect(&gate)?;
    if connect(&gate).is_ok() {
        return Err("a third connection was admitted under a cap of 2".to_owned());
    }
    if gate.counters().open.load(Ordering::SeqCst) != 2 {
        return Err("open is not 2".to_owned());
    }
    drop(first);
    let _third = connect(&gate)?;
    drop(second);
    if gate.counters().accepted.load(Ordering::SeqCst) != 3 {
        return Err("accepted is not 3".to_owned());
    }
    Ok(())
}

#[test]
/// A close before the stop, or by a clock, is never counted as drained.
fn sim_conn_only_a_close_after_the_stop_counts_as_drained() -> SimResult<()> {
    let (gate, clock, stop) = gate(2);
    let (early, _early_client) = connect(&gate)?;
    drop(early);
    let (mut doomed, _doomed_client) = connect(&gate)?;
    clock
        .advance(CLOCKS.idle)
        .map_err(|error| error.to_string())?;
    if read(&mut doomed) != Poll::Ready(Err(io::ErrorKind::TimedOut)) {
        return Err("an idle connection outlived its clock".to_owned());
    }
    stop.cancel();
    drop(doomed);
    let counters = gate.counters();
    let drained = counters.closed_drain.load(Ordering::SeqCst);
    if drained != 0 || counters.closed_idle.load(Ordering::SeqCst) != 1 {
        return Err(format!(
            "drained {drained}: a close before the stop or by a clock was counted as drained"
        ));
    }
    Ok(())
}

#[test]
/// The client's end of stream is no byte: an idle connection stays idle.
fn sim_conn_an_end_of_stream_starts_no_head() -> SimResult<()> {
    let (gate, _clock, _stop) = gate(1);
    let (mut watched, client) = connect(&gate)?;
    drop(client);
    if read(&mut watched) != Poll::Ready(Ok(0)) {
        return Err("a closed client did not read as the end of stream".to_owned());
    }
    if watched.conn().phase.load(Ordering::SeqCst) != IDLE {
        return Err("an end of stream started a head".to_owned());
    }
    Ok(())
}

#[test]
/// Only a write that moved bytes restarts the idle clock.
fn sim_conn_an_empty_write_leaves_the_idle_clock() -> SimResult<()> {
    let (gate, clock, _stop) = gate(1);
    let (mut watched, _client) = connect(&gate)?;
    let before = watched.conn().since.load(Ordering::SeqCst);
    clock
        .advance(Duration::from_secs(5))
        .map_err(|error| error.to_string())?;
    write(&mut watched, b"")?;
    if watched.conn().since.load(Ordering::SeqCst) != before {
        return Err("a write of no bytes restarted the idle clock".to_owned());
    }
    write(&mut watched, b"x")?;
    if watched.conn().since.load(Ordering::SeqCst) == before {
        return Err("a write of a byte left the idle clock".to_owned());
    }
    Ok(())
}

#[test]
/// A real accept through the edge: the permit is held and Nagle is off.
fn sim_conn_a_tcp_accept_holds_a_permit_and_turns_nagle_off() -> SimResult<()> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    let _client = std::net::TcpStream::connect(addr).map_err(|error| error.to_string())?;
    let (gate, _clock, _stop) = gate(1);
    let counters = std::sync::Arc::clone(gate.counters());
    let nodelay = crate::rt::runtime::block_on(async move {
        let mut edge = super::tcp(listener, gate)?;
        let (watched, _peer) = lgwks_deps::axum::serve::Listener::accept(&mut edge).await;
        watched.io.nodelay()
    })
    .map_err(|error| error.to_string())?;
    if !nodelay {
        return Err("an accepted stream kept Nagle on".to_owned());
    }
    if counters.accepted.load(Ordering::SeqCst) != 1 {
        return Err("the accept was not counted".to_owned());
    }
    Ok(())
}

#[test]
/// A connection closed after the stop counts as drained, not as a clock's.
fn sim_conn_a_close_after_the_stop_counts_as_drained() -> SimResult<()> {
    let (gate, _clock, stop) = gate(1);
    let (watched, _client) = connect(&gate)?;
    stop.cancel();
    drop(watched);
    let counters = gate.counters();
    if counters.closed_drain.load(Ordering::SeqCst) != 1
        || counters.open.load(Ordering::SeqCst) != 0
    {
        return Err("the drained close was not counted".to_owned());
    }
    Ok(())
}

/// A request body that never sends a frame.
struct Silent;

impl HttpBody for Silent {
    type Data = lgwks_deps::axum::body::Bytes;
    type Error = lgwks_deps::axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Poll::Pending
    }
}

#[test]
/// A body with no progress for 30 s fails its read and dooms the connection.
fn sim_conn_a_stalled_body_ends_at_its_clock() -> SimResult<()> {
    let (gate, clock, _stop) = gate(1);
    let (mut watched, _client) = connect(&gate)?;
    let mut body = Stalled::new(Body::new(Silent), Arc::clone(watched.conn()));
    let mut cx = Context::from_waker(Waker::noop());
    if Pin::new(&mut body).poll_frame(&mut cx).is_ready() {
        return Err("a silent body gave a frame".to_owned());
    }
    clock
        .advance(Duration::from_secs(29))
        .map_err(|error| error.to_string())?;
    if Pin::new(&mut body).poll_frame(&mut cx).is_ready() {
        return Err("the body stalled out before its clock".to_owned());
    }
    clock
        .advance(Duration::from_secs(1))
        .map_err(|error| error.to_string())?;
    match Pin::new(&mut body).poll_frame(&mut cx) {
        Poll::Ready(Some(Err(_stalled))) => {}
        other @ Poll::Ready(_) | other @ Poll::Pending => {
            return Err(format!("30 s of silence answered {:?}", other.is_ready()));
        }
    }
    if read(&mut watched) != Poll::Ready(Err(io::ErrorKind::TimedOut)) {
        return Err("a stalled body left its connection open".to_owned());
    }
    if gate.counters().closed_body.load(Ordering::SeqCst) != 1 {
        return Err("the body close was not counted".to_owned());
    }
    Ok(())
}
