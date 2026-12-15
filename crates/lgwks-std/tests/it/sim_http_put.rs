//! Seeded simulations of `http::put_with` over a loopback server.
//!
//! One seed draws the body, its content type and the server's status. The model,
//! written from the contract: a 2xx, 4xx or 5xx comes back as a response with
//! the server's body, and the server received exactly the bytes sent, under the
//! PUT verb; a 3xx fails at `FailureStage::Redirect` after one request.
#![cfg(feature = "http")]
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use lgwks_std::http::{self, Error, FailureStage, Options};

use crate::rng::Rng;

/// Seeds exercised.
const SEEDS: u64 = 32;

/// The statuses a seed draws from.
const STATUSES: [&str; 8] = [
    "200 OK",
    "201 Created",
    "400 Bad Request",
    "404 Not Found",
    "500 Internal Server Error",
    "302 Found",
    "303 See Other",
    "308 Permanent Redirect",
];

/// The content types a seed draws from.
const TYPES: [&str; 3] = ["application/json", "application/octet-stream", "text/plain"];

/// What the server saw: the request head, lowercased, and the body bytes.
type Seen = (String, Vec<u8>);

/// The first `read` bytes of `buffer`, which a read never exceeds.
fn filled(buffer: &[u8], read: usize) -> std::io::Result<&[u8]> {
    buffer
        .get(..read)
        .ok_or_else(|| std::io::Error::other("a read is never longer than its buffer"))
}

/// The `Content-Length` a lowercased head declares, or 0 when it declares none.
fn declared_length(head: &str) -> std::io::Result<usize> {
    match head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
    {
        Some(value) => value.trim().parse::<usize>().map_err(std::io::Error::other),
        None => Ok(0),
    }
}

/// Read one request from `stream`: its lowercased head and its body.
fn read_request(stream: &mut TcpStream) -> std::io::Result<Seen> {
    let mut received = Vec::new();
    let mut buffer = [0_u8; 4096];
    let split = loop {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            lgwks_std::trace::debug!("sim_http_put: the client closed before its head ended");
            return Err(std::io::Error::other(
                "the client closed before its head ended",
            ));
        }
        received.extend_from_slice(filled(&buffer, read)?);
        if let Some(at) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            break at.saturating_add(4);
        }
    };
    let (head, rest) = received.split_at(split);
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    let length = declared_length(&head)?;
    let mut body = rest.to_vec();
    while body.len() < length {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            lgwks_std::trace::debug!("sim_http_put: the client closed before its body ended");
            return Err(std::io::Error::other(
                "the client closed before its body ended",
            ));
        }
        body.extend_from_slice(filled(&buffer, read)?);
    }
    Ok((head, body))
}

/// Accept one request on `listener`, record it, and answer `reply`.
fn serve_one(
    listener: TcpListener,
    reply: Vec<u8>,
) -> std::io::Result<thread::JoinHandle<std::io::Result<Seen>>> {
    thread::Builder::new()
        .name("lgwks-http-put-fixture".to_owned())
        .spawn(move || -> std::io::Result<Seen> {
            let (mut stream, _) = listener.accept()?;
            let seen = read_request(&mut stream)?;
            stream.write_all(&reply)?;
            Ok(seen)
        })
}

/// The raw reply for `status`: a redirect to `/again`, or `body`.
fn reply_for(status: &str, body: &str) -> String {
    if status.starts_with('3') {
        format!(
            "HTTP/1.1 {status}\r\nLocation: /again\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }
}

/// Every seed's PUT meets the model: the verb, the bytes, the status and the
/// redirect refusal.
#[test]
fn sim_http_put_matches_the_model() -> Result<(), Box<dyn std::error::Error>> {
    for seed in 0..SEEDS {
        let mut rng = Rng::new(seed);
        let status = STATUSES.get(rng.below(STATUSES.len())).ok_or("status")?;
        let content_type = TYPES.get(rng.below(TYPES.len())).ok_or("type")?;
        let body: Vec<u8> = (0..rng.below(4096))
            .map(|_| rng.next().to_le_bytes()[0])
            .collect();
        let reply_body = format!("seed-{seed}");
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let server = serve_one(listener, reply_for(status, &reply_body).into_bytes())?;
        let result = http::put_with(
            &format!("http://127.0.0.1:{port}/collections/c{seed}"),
            content_type,
            &body,
            &Options::default(),
        );
        let (head, received) = match server.join() {
            Ok(seen) => seen?,
            Err(payload) => {
                let cause = payload
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .ok_or_else(|| format!("seed {seed}: the fixture panicked"))?;
                return Err(format!("seed {seed}: the fixture panicked: {cause}").into());
            }
        };
        assert!(
            head.starts_with(&format!("put /collections/c{seed} ")),
            "seed {seed}: {head}"
        );
        assert!(
            head.contains(&format!("content-type: {content_type}")),
            "seed {seed}: {head}"
        );
        assert_eq!(received, body, "seed {seed}: the server got the exact body");
        if status.starts_with('3') {
            assert!(
                matches!(
                    result,
                    Err(Error::Failure {
                        stage: FailureStage::Redirect,
                        ..
                    })
                ),
                "seed {seed} {status}: {result:?}"
            );
        } else {
            let response = result?;
            let code: u16 = status.get(..3).ok_or("code")?.parse()?;
            assert_eq!(response.status(), code, "seed {seed}");
            assert_eq!(response.text()?, reply_body, "seed {seed}");
        }
    }
    Ok(())
}
