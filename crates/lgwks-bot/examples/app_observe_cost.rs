//! What an app observer costs the serve path (#1177).
//!
//! One app with an authenticator and one route is served on loopback. One client
//! sends 10,000 requests, one after the other, on one kept connection, and the
//! harness prints p50, p95 and p99 of each exchange.
//!
//! ```text
//! cargo run --locked -p lgwks_bot --features edge --release --example app_observe_cost
//! cargo run --locked -p lgwks_bot --features edge --release --example app_observe_cost -- observed
//! ```
//!
//! The second form sets an observer and also prints how many answers it heard.
//!
//! This is a measurement harness, not a pass/fail gate: wall time varies with the
//! machine.

use std::error::Error;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use lgwks_bot::app::{Answered, App, Effect, Method, Principal, RequestHeaders};
use lgwks_bot::rt::edge::EdgeStop;

#[path = "support/measure.rs"]
mod measure;

/// Requests per measurement.
const REQUESTS: usize = 10_000;

/// A harness failure.
type Failure = Box<dyn Error + Send + Sync>;

/// An app with one key and one route that answers its tenant's count.
fn counting() -> App<u64> {
    App::new("cost")
        .state::<u64>()
        .authenticate(|tenant: &str, headers: &RequestHeaders<'_>| {
            (headers.bearer()? == "key")
                .then(|| Principal::new(tenant))
                .flatten()
        })
        .route_as(
            Method::GET,
            "/count",
            |count: &mut u64, _: &Principal, (): ()| {
                *count = count.saturating_add(1);
                vec![Effect::reply(200, count.to_string().into_bytes())]
            },
        )
}

/// Send `request` on the kept connection and read its whole answer, which must be `200`.
fn exchange(wire: &mut BufReader<TcpStream>, request: &[u8]) -> Result<(), Failure> {
    wire.get_mut().write_all(request)?;
    let mut line = String::new();
    let mut length = 0_usize;
    let mut first = true;
    loop {
        line.clear();
        if wire.read_line(&mut line)? == 0 {
            lgwks_std::trace::error!("app_observe_cost: the connection closed mid-answer");
            return Err("the connection closed mid-answer".into());
        }
        if first {
            if !line.starts_with("HTTP/1.1 200") {
                lgwks_std::trace::error!(status = %line.trim_end(), "app_observe_cost: not a 200");
                return Err(format!("not a 200: {line:?}").into());
            }
            first = false;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0_u8; length];
    wire.read_exact(&mut body)?;
    Ok(())
}

/// Time `REQUESTS` exchanges on one kept connection to `address`, in microseconds.
fn timed(address: std::net::SocketAddr) -> Result<Vec<u128>, Failure> {
    let stream = TcpStream::connect(address)?;
    stream.set_nodelay(true)?;
    let mut wire = BufReader::new(stream);
    let request = b"GET /t/acme/count HTTP/1.1\r\nhost: cost\r\nauthorization: Bearer key\r\n\r\n";
    let mut samples = Vec::with_capacity(REQUESTS);
    for _ in 0..REQUESTS {
        let started = Instant::now();
        exchange(&mut wire, request)?;
        samples.push(started.elapsed().as_micros());
    }
    Ok(samples)
}

/// Serve `app`, time its answers and print the summary under `label`.
fn measure_app(app: App<u64>, label: &str) -> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let stop = EdgeStop::new();
    let mut samples = std::thread::scope(|threads| -> Result<Vec<u128>, Box<dyn Error>> {
        let client = threads.spawn(|| {
            let samples = timed(address);
            stop.stop();
            samples
        });
        app.serve(listener, &stop)?;
        match client.join() {
            Ok(samples) => samples.map_err(|cause| -> Box<dyn Error> { cause }),
            Err(_panicked) => Err("the client thread panicked".into()),
        }
    })?;
    let summary = measure::Summary::of(&mut samples);
    writeln!(std::io::stdout().lock(), "{}", summary.line(label))?;
    Ok(())
}

/// The process peak resident set, where `/proc` names it.
fn peak_rss() -> Result<String, Box<dyn Error>> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    match status.lines().find(|line| line.starts_with("VmHWM:")) {
        Some(line) => Ok(line.trim_start_matches("VmHWM:").trim().to_owned()),
        None => {
            lgwks_std::trace::debug!("peak_rss: returns an error");
            Err("/proc/self/status names no VmHWM".into())
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    // One variant a process, so each peak RSS is that variant's own.
    if std::env::args().nth(1).as_deref() == Some("observed") {
        let heard = Arc::new(AtomicU64::new(0));
        let missed = Arc::new(AtomicU64::new(0));
        let (calls, lost) = (Arc::clone(&heard), Arc::clone(&missed));
        let app = counting().observe(move |answered: &Answered<'_>| {
            calls.fetch_add(1, Ordering::Relaxed);
            lost.fetch_add(answered.missed(), Ordering::Relaxed);
        });
        measure_app(app, "observer, 10000 requests")?;
        writeln!(
            std::io::stdout().lock(),
            "heard {} missed {}",
            heard.load(Ordering::Relaxed),
            missed.load(Ordering::Relaxed)
        )?;
    } else {
        measure_app(counting(), "no observer, 10000 requests")?;
    }
    writeln!(std::io::stdout().lock(), "peak rss: {}", peak_rss()?)?;
    Ok(())
}
