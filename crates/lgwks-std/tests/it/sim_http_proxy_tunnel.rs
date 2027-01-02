//! Hostile proxies against the `CONNECT` tunnel every proxied hop now opens.
//! A child run of this binary reads the proxy variables; this process sets none.

#![cfg(feature = "http")]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::Command;
use std::time::Duration;

use lgwks_std::encoding::base64;
use lgwks_std::http::{Options, Proxy, get_with};
use lgwks_std::seeded::Seeded;

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Present only in a child: the URL it requests.
const TARGET: &str = "LWC_TUNNEL_TARGET";
const MARK: &str = "LWC-OUT ";
const URL: &str = "http://service.example.test/ledger";

#[test]
/// The child's half: request `TARGET` and say what came back.
fn sim_http_proxy_tunnel_child() -> Outcome {
    let Some(target) = std::env::var_os(TARGET) else {
        return Ok(());
    };
    let target = target
        .into_string()
        .map_err(|raw| format!("target is not UTF-8: {raw:?}"))?;
    let options = Options::default()
        .proxy(Proxy::Environment)
        .timeout(Duration::from_secs(5));
    let said = match get_with(&target, &options) {
        Ok(answer) => format!("ok {}", answer.status()),
        Err(error) => format!("err {error} {error:?}"),
    };
    writeln!(std::io::stdout(), "\n{MARK}{said}")?;
    Ok(())
}

/// Run the child: what it said (`None` if it died first) and all it printed.
fn child(variable: &str, proxy: &str, target: &str) -> std::io::Result<(Option<String>, String)> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "sim_http_proxy_tunnel::sim_http_proxy_tunnel_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(TARGET, target);
    for name in ["NO_PROXY", "ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"] {
        command
            .env_remove(name)
            .env_remove(name.to_ascii_lowercase());
    }
    let output = command.env(variable, proxy).output()?;
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let said = printed
        .lines()
        .find_map(|line| line.strip_prefix(MARK))
        .map(str::to_owned);
    Ok((said, printed))
}

/// Read until a blank line or the end; a client that reset is an end.
fn head(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut seen = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !seen.windows(4).any(|four| four == b"\r\n\r\n") {
        let read = match stream.read(&mut chunk) {
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => 0,
            other => other?,
        };
        if read == 0 {
            break;
        }
        seen.extend(chunk.iter().take(read));
    }
    Ok(seen)
}

/// What one run of the child showed, and what the proxy socket received.
struct Run {
    said: Option<String>,
    printed: String,
    first: Vec<u8>,
    after: Vec<u8>,
}

/// One child against one proxy that answers `reply` to the first head.
fn run(scheme: &str, userinfo: &str, reply: &[u8]) -> Result<Run, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address: SocketAddr = listener.local_addr()?;
    let proxy = format!("{scheme}://{userinfo}{address}");
    let tls = scheme == "https";
    std::thread::scope(|scope| {
        let server = scope.spawn(|| -> std::io::Result<(Vec<u8>, Vec<u8>)> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(8)))?;
            let first = if tls {
                let mut chunk = [0_u8; 4096];
                let read = stream.read(&mut chunk)?;
                chunk.iter().take(read).copied().collect()
            } else {
                head(&mut stream)?
            };
            // A client that already hung up makes the write fail; that is fine.
            let wrote = stream.write_all(reply);
            let closed = stream.shutdown(std::net::Shutdown::Write);
            let mut after = Vec::new();
            if wrote.is_ok() && closed.is_ok() && !tls {
                after = head(&mut stream)?;
            }
            Ok((first, after))
        });
        let ran = child("HTTP_PROXY", &proxy, URL);
        // Releases the accept of a child that never dialled.
        TcpStream::connect(address)?;
        let (first, after) = server.join().map_err(|panic| {
            #[cfg(feature = "trace")]
            lgwks_std::trace::debug!(?panic, "the proxy thread panicked");
            format!("the proxy thread panicked: {panic:?}")
        })??;
        let (said, printed) = ran?;
        Ok(Run {
            said,
            printed,
            first,
            after,
        })
    })
}

/// Every byte percent-encoded, as a password manager pastes it into a URL.
fn encoded(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02X}")).collect()
}

#[test]
/// A developer behind `ssh -D` or Tor exports `ALL_PROXY=socks5://...`. The
/// client cannot speak SOCKS, so the request must be refused as an error the
/// caller can handle, never a panic, and the password must not be printed.
fn sim_socks_proxy_is_an_error_not_a_panic() -> Outcome {
    let mut broken = Vec::new();
    for scheme in ["socks4", "socks4a", "socks5", "socks5h", "socks", "SOCKS5"] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let proxy = format!("{scheme}://me:hunter2secret@{}", listener.local_addr()?);
        let (said, printed) = child("ALL_PROXY", &proxy, "http://192.0.2.1/ledger")?;
        assert!(!printed.contains("hunter2secret"), "{scheme}: {printed}");
        match said {
            Some(said) if said.starts_with("err ") => {}
            other => broken.push(format!("{scheme}: {other:?} {printed}")),
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
    Ok(())
}

#[test]
/// A captive portal or a corporate proxy refuses the tunnel, or hangs up, or
/// talks nonsense. The caller gets an error, never the proxy's page as the
/// target's answer, and the request never follows down a refused tunnel.
fn sim_proxy_refusal_is_never_the_targets_answer() -> Outcome {
    let replies = [
        "HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 6\r\n\r\nPORTAL",
        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 403 Forbidden\r\n\r\n",
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200",
        "SSH-2.0-OpenSSH\r\n\r\n",
        "",
    ];
    for reply in replies {
        let seen = run("http", "me:hunter2secret@", reply.as_bytes())?;
        let said = seen.said.ok_or_else(|| seen.printed.clone())?;
        assert!(said.starts_with("err "), "{reply:?}: {said}");
        assert!(!seen.printed.contains("hunter2secret"), "{}", seen.printed);
        assert!(!seen.printed.contains("PORTAL"), "{}", seen.printed);
        assert!(seen.first.starts_with(b"CONNECT service.example.test:80 "));
        assert_eq!(seen.after, b"", "{reply:?}: bytes followed a refusal");
    }
    Ok(())
}

#[test]
/// Passwords full of `@ : / % #`, spaces and emoji, a token with no user name,
/// a user with no password: the proxy hears exactly the pair the URL named.
fn sim_proxy_credentials_survive_the_rebuild() -> Outcome {
    const PARTS: [&str; 12] = [
        "a", "Z", "9", "@", ":", "/", "%", "#", " ", "é", "🔑", "-._~",
    ];
    let mut state = Seeded::from_seed(0x7A11);
    let mut word = |colon: bool| -> Result<String, lgwks_std::seeded::DrawError> {
        let mut out = String::from("q");
        for _ in 0..=state.index(9)? {
            let part = PARTS.iter().skip(state.index(PARTS.len())?).take(1);
            out.extend(part.filter(|part| colon || **part != ":").copied());
        }
        Ok(out)
    };
    let mut cases: Vec<(String, String)> = Vec::new();
    for _ in 0..3 {
        let (user, password) = (word(false)?, word(true)?);
        cases.push((
            format!("{}:{}@", encoded(&user), encoded(&password)),
            format!("{user}:{password}"),
        ));
        cases.push((format!(":{}@", encoded(&password)), format!(":{password}")));
        cases.push((format!("{}@", encoded(&user)), format!("{user}:")));
        cases.push((format!("{}:@", encoded(&user)), format!("{user}:")));
    }
    let token = "tok-en._".repeat(600);
    cases.push((format!("u:{token}@"), format!("u:{token}")));
    for (userinfo, pair) in cases {
        let seen = run("http", &userinfo, b"HTTP/1.1 403 Forbidden\r\n\r\n")?;
        let sent = String::from_utf8_lossy(&seen.first).into_owned();
        let wanted = format!("Basic {}\r\n", base64::encode(pair.as_bytes()));
        assert!(sent.contains(&wanted), "{pair:?}: {sent} {:?}", seen.said);
    }
    Ok(())
}

#[test]
/// An `https://` proxy is asked for an http target on airport wifi: the tunnel
/// request, its password and the target's name must travel inside TLS or not at
/// all. A listener on the path sees only a handshake.
fn sim_https_proxy_password_never_travels_in_clear() -> Outcome {
    let seen = run("https", "me:hunter2secret@", b"HTTP/1.1 200 OK\r\n\r\n")?;
    let said = seen.said.ok_or_else(|| seen.printed.clone())?;
    assert!(said.starts_with("err "), "{said}");
    assert_eq!(
        seen.first.first(),
        Some(&0x16),
        "not a TLS handshake record"
    );
    let wire = String::from_utf8_lossy(&seen.first).into_owned();
    for leaked in [
        "CONNECT",
        "hunter2secret",
        "bWU6aHVudGVyMnNlY3JldA",
        "service.example.test",
    ] {
        assert!(!wire.contains(leaked), "{leaked} in clear");
    }
    assert!(!seen.printed.contains("hunter2secret"), "{}", seen.printed);
    Ok(())
}
