//! Which wire each request takes once every proxied hop is a `CONNECT` tunnel.
//! A child run of this binary reads the proxy variables; this process sets none.

#![cfg(feature = "http")]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lgwks_std::http::{Client, Options, Proxy};

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Present only in a child: the URLs it requests on one client, space apart.
const TARGETS: &str = "LWC_ROUTES_TARGETS";
const MARK: &str = "LWC-ROUTE ";
const TOKEN: &str = "Bearer target-only-secret";

#[test]
/// The child's half: one client asks for every URL and says what came back.
fn sim_http_proxy_routes_child() -> Outcome {
    let Ok(targets) = std::env::var(TARGETS) else {
        return Ok(());
    };
    let options = Options::default()
        .proxy(Proxy::Environment)
        .header("Authorization", TOKEN)
        .timeout(Duration::from_secs(5));
    let client = match Client::new(options.clone()) {
        Ok(client) => client,
        Err(error) => return Ok(writeln!(std::io::stdout(), "\n{MARK}err {error}")?),
    };
    for url in targets.split(' ') {
        let said = match client.get_with(url, &options) {
            Ok(answer) => format!("ok {}", answer.status()),
            Err(error) => format!("err {error}"),
        };
        writeln!(std::io::stdout(), "\n{MARK}{said}")?;
    }
    Ok(())
}

/// The child's verdict per URL under exactly these proxy variables.
pub(crate) fn child(variables: &[(&str, &str)], targets: &[&str]) -> std::io::Result<Vec<String>> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "sim_http_proxy_routes::sim_http_proxy_routes_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(TARGETS, targets.join(" "));
    for name in ["NO_PROXY", "ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"] {
        command
            .env_remove(name)
            .env_remove(name.to_ascii_lowercase());
    }
    let output = command.envs(variables.iter().copied()).output()?;
    let printed = String::from_utf8_lossy(&output.stdout);
    Ok(printed
        .lines()
        .filter_map(|line| line.strip_prefix(MARK))
        .map(str::to_owned)
        .collect())
}

/// One request head, or `None` at the end of the connection.
pub(crate) fn head(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<String>> {
    let mut seen = String::new();
    while !seen.ends_with("\r\n\r\n") {
        if reader.read_line(&mut seen)? == 0 {
            return Ok(None);
        }
    }
    Ok(Some(seen))
}

/// Everything one connection to the server carried, head by head.
type Heads = Vec<String>;

/// Serve one connection: a `CONNECT` is granted, every other head gets `407`,
/// which inside a tunnel is the target's own answer.
fn serve(stream: TcpStream) -> std::io::Result<Heads> {
    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut heads = Vec::new();
    while let Some(request) = head(&mut reader)? {
        let reply: &[u8] = if request.starts_with("CONNECT ") {
            b"HTTP/1.1 200 OK\r\n\r\n"
        } else {
            b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n"
        };
        // What follows on an https tunnel is a TLS handshake, not a head.
        let sealed = request.starts_with("CONNECT ") && request.contains(":443 ");
        heads.push(request);
        writer.write_all(reply)?;
        if sealed {
            break;
        }
    }
    Ok(heads)
}

/// Run `act` while `listener` serves; return what each connection carried.
pub(crate) fn served<T>(
    listener: &TcpListener,
    act: impl FnOnce() -> std::io::Result<T>,
) -> Result<(T, Vec<Heads>), Box<dyn std::error::Error>> {
    let address = listener.local_addr()?;
    let done = AtomicBool::new(false);
    let carried = Mutex::new(Vec::new());
    let acted = std::thread::scope(|scope| -> std::io::Result<T> {
        scope.spawn(|| {
            for stream in listener.incoming() {
                if done.load(Ordering::SeqCst) {
                    break;
                }
                scope.spawn(|| {
                    let heads = stream.and_then(serve);
                    if let Ok(mut all) = carried.lock() {
                        all.push(heads.map_err(|error| error.to_string()));
                    }
                });
            }
        });
        let acted = act();
        done.store(true, Ordering::SeqCst);
        TcpStream::connect(address)?;
        acted
    })?;
    let carried = carried
        .into_inner()
        .map_err(|poisoned| poisoned.to_string())?
        .into_iter()
        .collect::<Result<Vec<Heads>, String>>()?;
    Ok((acted, carried))
}

#[test]
/// A laptop with `ssh -D` or Tor exports `ALL_PROXY=socks5://`. A request that
/// never touches that proxy (this machine, or https with its own working
/// `HTTPS_PROXY`) must still go out, as `Proxy::Environment` documents.
fn sim_socks_all_proxy_spares_requests_that_never_use_it() -> Outcome {
    let socks = ("ALL_PROXY", "socks5://127.0.0.1:9");
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let loopback = format!("http://127.0.0.1:{port}/health");
    let (local, _) = served(&listener, || child(&[socks], &[&loopback]))?;
    let proxy = format!("http://127.0.0.1:{port}");
    let (_, carried) = served(&listener, || {
        child(
            &[socks, ("HTTPS_PROXY", &proxy)],
            &["https://service.example.test/ledger"],
        )
    })?;
    let tunnelled = carried
        .iter()
        .flatten()
        .any(|head| head.starts_with("CONNECT service.example.test:443 "));
    assert_eq!(
        (local, tunnelled),
        (vec!["ok 407".to_owned()], true),
        "(loopback answer, https reached its own HTTPS_PROXY)"
    );
    Ok(())
}

#[test]
/// One agent walks five origins through one corporate proxy, then returns to the
/// first. No request slips into another origin's tunnel, the target's token is
/// never shown to the proxy, the proxy's password is never shown to a target,
/// and a target's own `407` is its answer.
fn sim_each_origin_keeps_to_its_own_tunnel() -> Outcome {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let proxy = format!("http://me:proxy-pass@{}", listener.local_addr()?);
    let origins = [
        "alpha.example.test",
        "beta.example.test",
        "alpha.example.test:8080",
        "[2001:db8::7]",
        "[2001:db8::7]:81",
        "alpha.example.test",
    ];
    let targets: Vec<String> = origins
        .iter()
        .enumerate()
        .map(|(index, origin)| format!("http://{origin}/n{index}"))
        .collect();
    let urls: Vec<&str> = targets.iter().map(String::as_str).collect();
    let (said, carried) = served(&listener, || child(&[("HTTP_PROXY", &proxy)], &urls))?;
    assert_eq!(said, vec!["ok 407"; origins.len()]);
    let mut arrived = 0_usize;
    for heads in &carried {
        let mut heads = heads.iter();
        let connect = heads.next().ok_or("an empty connection")?;
        let authority = connect.split(' ').nth(1).ok_or("no authority")?;
        let authority = match authority.strip_suffix(":80") {
            Some(bare) => bare,
            None => authority,
        };
        let authority = authority.to_ascii_lowercase();
        assert!(connect.starts_with("CONNECT "), "{connect}");
        assert!(!connect.contains("target-only-secret"), "{connect}");
        for request in heads {
            arrived += 1;
            let lowered = request.to_ascii_lowercase();
            assert!(
                lowered.contains(&format!("\r\nhost: {authority}\r\n")),
                "tunnel {authority} carried {request}"
            );
            assert!(request.starts_with("GET /n"), "{request}");
            assert!(!lowered.contains("proxy-authorization"), "{request}");
        }
    }
    assert_eq!(arrived, origins.len(), "{carried:#?}");
    Ok(())
}

#[test]
/// `HTTPS_PROXY` as people really paste it: no scheme, IPv6 literal, shouting
/// scheme, trailing slash or newline. Rebuilding the proxy must not lose the
/// address or the password of any form that names one.
fn sim_every_way_of_writing_a_proxy_still_tunnels() -> Outcome {
    let mut broken = Vec::new();
    let login = format!("Basic {}\r\n", lgwks_std::encoding::base64::encode("u:p@w"));
    for host in ["127.0.0.1", "[::1]", "localhost"] {
        let bind = host.replace("localhost", "127.0.0.1");
        let listener = TcpListener::bind(format!("{bind}:0"))?;
        let at = format!("{host}:{}", listener.local_addr()?.port());
        for value in [
            format!("u:p%40w@{at}"),
            format!("HTTP://u:p%40w@{at}"),
            format!("http://u:p%40w@{at}/"),
            format!("  u:p%40w@{at}\n"),
        ] {
            let (said, carried) = served(&listener, || {
                child(
                    &[("HTTP_PROXY", &value)],
                    &["http://service.example.test/x"],
                )
            })?;
            let authed = carried
                .iter()
                .flatten()
                .any(|head| head.starts_with("CONNECT ") && head.contains(&login));
            if said != ["ok 407"] || !authed {
                broken.push(format!("{value:?}: {said:?} {carried:?}"));
            }
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
    Ok(())
}
