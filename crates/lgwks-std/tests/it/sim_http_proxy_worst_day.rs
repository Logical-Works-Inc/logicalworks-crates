//! A mistyped proxy port, a logging proxy and a patient eavesdropper. The
//! children of `sim_http_proxy_routes` read the proxy variables.

#![cfg(feature = "http")]

use std::io::{BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use crate::sim_http_proxy_routes::{child, head, served};

type Outcome = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "hunter2secret";

#[test]
/// A finger slips and `:3128` becomes `:99999`. The password must not be posted
/// to whoever holds the default port: the value is refused by its variable.
fn sim_a_proxy_port_past_the_last_port_is_refused_never_redirected() -> Outcome {
    let mut broken = Vec::new();
    for variable in ["HTTP_PROXY", "ALL_PROXY"] {
        for port in [
            "65536",
            "99999",
            "4294967377",
            "3128x",
            "-1",
            "3128/path",
            "3128?x",
        ] {
            let proxy = format!("http://me:{SECRET}@127.0.0.1:{port}");
            let said = child(&[(variable, &proxy)], &["http://service.example.test/"])?;
            let refused = matches!(
                said.as_slice(),
                [line] if line.starts_with("err ") && line.contains(variable)
            );
            if !refused || said.iter().any(|line| line.contains(SECRET)) {
                broken.push(format!("{variable} port {port}: {said:?}"));
            }
        }
    }
    // No port, or an empty one, still means the default port: the variable is not at fault.
    for written in ["", ":", "/", ":/"] {
        let proxy = format!("http://me:{SECRET}@127.0.0.1{written}");
        let said = child(&[("HTTP_PROXY", &proxy)], &["http://service.example.test/"])?;
        if said.len() != 1 || said.iter().any(|line| line.contains("HTTP_PROXY")) {
            broken.push(format!("{written:?}: {said:?}"));
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
    Ok(())
}

#[test]
/// A logging proxy sees two requests that differ only in their secrets: a reset
/// token in the path and an API key in the query. The tunnel request it logs is
/// the same bytes for both.
fn sim_the_proxy_cannot_tell_two_secrets_of_an_http_target_apart() -> Outcome {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let proxy = format!("http://{}", listener.local_addr()?);
    let long = "z".repeat(900);
    let mut logged = Vec::new();
    for token in ["AAAA1111", long.as_str()] {
        let target = format!("http://service.example.test/reset/{token}?key={token}");
        let (said, carried) = served(&listener, || child(&[("HTTP_PROXY", &proxy)], &[&target]))?;
        assert!(
            said.iter().all(|line| !line.contains(token)),
            "the verdict repeats the secret: {said:?}"
        );
        let connects: Vec<String> = carried
            .iter()
            .filter_map(|heads| heads.first().cloned())
            .collect();
        assert_eq!(connects.len(), 1, "{said:?} {carried:?}");
        logged.push(connects);
    }
    assert_eq!(
        logged.first(),
        logged.last(),
        "the tunnel request varies with the secret"
    );
    Ok(())
}

/// Grant one tunnel and keep the body of the first TLS record sent down it.
fn first_record(listener: &TcpListener) -> std::io::Result<Vec<u8>> {
    let (stream, _) = listener.accept()?;
    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    head(&mut reader)?;
    writer.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
    // Record type and version, then the body's length.
    reader.read_exact(&mut [0_u8; 3])?;
    let mut length = [0_u8; 2];
    reader.read_exact(&mut length)?;
    let mut body = vec![0; usize::from(u16::from_be_bytes(length))];
    reader.read_exact(&mut body)?;
    Ok(body)
}

/// The next `count` bytes of `from`.
fn cut<'a>(from: &mut &'a [u8], count: usize) -> std::io::Result<&'a [u8]> {
    let (taken, rest) = from
        .split_at_checked(count)
        .ok_or_else(|| std::io::Error::other("the hello ends early"))?;
    *from = rest;
    Ok(taken)
}

/// A big-endian number of `width` bytes off `from`.
fn number(from: &mut &[u8], width: usize) -> std::io::Result<usize> {
    Ok(cut(from, width)?
        .iter()
        .fold(0, |sum, &byte| (sum << 8) | usize::from(byte)))
}

/// A field behind a length of `width` bytes.
fn field<'a>(from: &mut &'a [u8], width: usize) -> std::io::Result<&'a [u8]> {
    let length = number(from, width)?;
    cut(from, length)
}

#[test]
/// Someone records today's traffic to decrypt it with tomorrow's computer. The
/// hello an https request sends down its tunnel offers the post-quantum exchange
/// X25519MLKEM768 first, with its key already in it (ADR 0136).
fn sim_an_https_hello_through_a_proxy_offers_the_post_quantum_key_first() -> Outcome {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let proxy = format!("http://{address}");
    let (said, record) = std::thread::scope(|scope| {
        let server = scope.spawn(|| first_record(&listener));
        let said = child(
            &[("HTTPS_PROXY", &proxy)],
            &["https://service.example.test/"],
        );
        // Releases the accept of a child that never dialled.
        let released = TcpStream::connect(address);
        let record = server.join();
        released.map(|_| (said, record))
    })?;
    let record = record.map_err(|panic| format!("the proxy panicked: {panic:?}"))??;
    let said = said?;
    let mut hello = record.as_slice();
    // Handshake header, legacy version and random; session id, suites, compression.
    cut(&mut hello, 4 + 2 + 32)?;
    for width in [1, 2, 1] {
        field(&mut hello, width)?;
    }
    let mut extensions = field(&mut hello, 2)?;
    let (mut groups, mut shares) = (Vec::new(), Vec::new());
    while !extensions.is_empty() {
        let kind = number(&mut extensions, 2)?;
        let mut body = field(&mut extensions, 2)?;
        if kind == 10 {
            let mut list = field(&mut body, 2)?;
            while !list.is_empty() {
                groups.push(number(&mut list, 2)?);
            }
        } else if kind == 51 {
            let mut list = field(&mut body, 2)?;
            while !list.is_empty() {
                shares.push(number(&mut list, 2)?);
                field(&mut list, 2)?;
            }
        }
    }
    assert_eq!(groups.first(), Some(&0x11ec), "{said:?} {groups:04x?}");
    assert_eq!(shares.first(), Some(&0x11ec), "{said:?} {shares:04x?}");
    Ok(())
}
