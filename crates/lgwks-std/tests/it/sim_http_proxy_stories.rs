//! Strange proxies a developer really runs, against the routes `Proxy::Environment` builds.
//! The client side is the `sim_http_proxy_routes` child; this process sets no variable.

#![cfg(feature = "http")]

use std::io::{BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use crate::sim_http_proxy_routes::{child, head, served};

type Outcome = Result<(), Box<dyn std::error::Error>>;

const OUTSIDE: &str = "http://service.example.test/ledger";
const SECRET: &str = "hunter2secret";

/// Serve one connection on `listener`: read a head, send the next reply, for each reply.
fn play(listener: &TcpListener, replies: &[&str]) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    for reply in replies {
        if head(&mut reader)?.is_none() {
            break;
        }
        writer.write_all(reply.as_bytes())?;
    }
    Ok(())
}

/// What `act` said while `listener` played `replies`.
fn scripted(
    listener: &TcpListener,
    replies: &[&str],
    act: impl FnOnce() -> std::io::Result<Vec<String>>,
) -> std::io::Result<Vec<String>> {
    let address = listener.local_addr()?;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // A client that hung up early ends the script; its verdict is what is judged.
            if let Err(hung_up) = play(listener, replies) {
                tracing::debug!(%hung_up, "the client left before the script ended");
            }
        });
        let said = act();
        // Releases the accept of a child that never dialled.
        TcpStream::connect(address)?;
        said
    })
}

#[test]
/// Tor and `ssh -D` users write `socks5h://`, `socks4a://` or shout `SOCKS5://`, with or
/// without a password. None of them may take down the routes that never touch SOCKS.
fn sim_every_socks_spelling_spares_the_routes_that_never_use_it() -> Outcome {
    let mut broken = Vec::new();
    for scheme in [
        "socks", "socks4", "socks4a", "socks5", "socks5h", "SOCKS5", "SOCKS4a", "Socks5h",
    ] {
        for userinfo in [String::new(), format!("me:{SECRET}%40@")] {
            let socks_port = TcpListener::bind("127.0.0.1:0")?;
            socks_port.set_nonblocking(true)?;
            let socks = format!("{scheme}://{userinfo}{}", socks_port.local_addr()?);
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let port = listener.local_addr()?.port();
            let http = format!("http://127.0.0.1:{port}");
            let local = format!("{http}/health");
            let (said, carried) = served(&listener, || {
                child(
                    &[("ALL_PROXY", &socks), ("HTTPS_PROXY", &http)],
                    &[&local, OUTSIDE, "https://service.example.test/x"],
                )
            })?;
            let tunnelled = carried
                .iter()
                .flatten()
                .any(|seen| seen.starts_with("CONNECT service.example.test:443 "));
            let refused = said.get(1).is_some_and(|line| {
                line.starts_with("err ") && line.contains("ALL_PROXY") && !line.contains(SECRET)
            });
            let dialled = socks_port.accept().is_ok();
            let local_ok = said.first().is_some_and(|line| line == "ok 407");
            if !(local_ok && refused && tunnelled && !dialled) {
                broken.push(format!(
                    "{scheme} {userinfo:?}: {said:?} tunnelled={tunnelled} socks-dialled={dialled}"
                ));
            }
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
    Ok(())
}

#[test]
/// A service on this machine answers `302` to the internet while `ALL_PROXY` is SOCKS.
/// The next hop must be refused by the variable's name, never quietly dialled direct.
fn sim_a_local_redirect_outward_never_slips_past_a_socks_proxy() -> Outcome {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let local = format!("http://{}/login", listener.local_addr()?);
    let moved = format!(
        "HTTP/1.1 302 Found\r\nLocation: {OUTSIDE}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let socks = format!("socks5h://me:{SECRET}@127.0.0.1:9");
    let said = scripted(&listener, &[&moved], || {
        child(&[("ALL_PROXY", &socks)], &[&local])
    })?;
    let [ref line] = *said.as_slice() else {
        return Err(format!("one verdict: {said:?}").into());
    };
    assert!(
        line.starts_with("err ") && line.contains("ALL_PROXY names a proxy"),
        "{line}"
    );
    assert!(!line.contains(SECRET), "{line}");
    Ok(())
}

#[test]
/// A corporate proxy stamps its grant with `Via`, cache and policy headers. ureq reads
/// at most 20 of them (`try_parse_response::<20>`, ureq 3.5.2 and 3.6.1): up to there the
/// tunnel opens, and past it the error gives the reason.
fn sim_a_chatty_proxy_grant_opens_the_tunnel_or_says_why() -> Outcome {
    let mut broken = Vec::new();
    for (count, opens) in [
        (0_usize, true),
        (5, true),
        (19, true),
        (20, true),
        (21, false),
        (40, false),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let proxy = format!("http://{}", listener.local_addr()?);
        let stamps: String = (0..count)
            .map(|at| format!("X-Policy-{at}: ok\r\n"))
            .collect();
        let grant = format!("HTTP/1.1 200 Connection established\r\n{stamps}\r\n");
        let answer = "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
        let said = scripted(&listener, &[&grant, answer], || {
            child(&[("HTTP_PROXY", &proxy)], &[OUTSIDE])
        })?;
        let kept = match *said.as_slice() {
            [ref line] if opens => line == "ok 204",
            [ref line] => line.starts_with("err ") && line.contains("too many headers"),
            _ => false,
        };
        if !kept {
            broken.push(format!("{count} headers: {said:?}"));
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
    Ok(())
}
