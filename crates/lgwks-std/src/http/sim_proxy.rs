//! ADR 0110's routing, against a model written here from the ADR's words: a
//! hop is direct unless the call asked for the environment's proxy, its
//! scheme's variable is set, its host is not loopback and `NO_PROXY` does not
//! name it (#1169).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

use super::{Bypass, Proxy, Routes, is_loopback};
use crate::http::{Client, Error, Options, PoolConfig};
use crate::seeded::Seeded;

/// The proxy every variable in a sim names: its host says which variable won.
fn proxy_url(name: &str) -> String {
    format!("http://{}.proxy.test:3128", name.to_ascii_lowercase())
}

/// Every proxy variable ADR 0110 reads.
const VARIABLES: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// The two spellings of the bypass list.
const BYPASS_NAMES: [&str; 2] = ["NO_PROXY", "no_proxy"];

/// Hosts a hop may target: loopback forms, private and public names and
/// addresses, and near misses of each.
const HOSTS: [&str; 16] = [
    "api.example.com",
    "localhost",
    "LOCALHOST.",
    "x.localhost",
    "127.0.0.9",
    "[::1]",
    "[::ffff:127.0.0.1]",
    "0.0.0.0",
    "[::]",
    "10.1.2.3",
    "db.corp",
    "a.db.corp",
    "corp.example",
    "localhost.example.com",
    "[::ffff:10.1.2.3]",
    "192.168.4.4",
];

/// `NO_PROXY` values a sim draws from.
const BYPASSES: [&str; 5] = [
    "",
    "*",
    ".corp, 10.0.0.0/8",
    "db.corp 192.168.0.0/16",
    "*.example.com",
];

/// The model's answer: the proxy host a hop goes through, or `None` for direct.
fn model(env: &BTreeMap<&str, String>, scheme: &str, host: &str) -> Option<String> {
    let set = |names: &[&str]| {
        names
            .iter()
            .find(|name| {
                env.get(**name)
                    .is_some_and(|value| !value.trim().is_empty())
            })
            .map(|name| format!("{}.proxy.test", name.to_ascii_lowercase()))
    };
    let proxy = if scheme == "https" {
        set(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"])
    } else {
        set(&["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"])
    }?;
    let loopback = [
        "localhost",
        "localhost.",
        "x.localhost",
        "127.0.0.9",
        "[::1]",
        "[::ffff:127.0.0.1]",
        "0.0.0.0",
        "[::]",
    ];
    let host = host.to_ascii_lowercase();
    if loopback.contains(&host.as_str()) {
        return None;
    }
    let named = ["NO_PROXY", "no_proxy"]
        .iter()
        .find_map(|name| env.get(*name).filter(|value| !value.trim().is_empty()));
    let bypass = match named {
        Some(value) => value.as_str(),
        None => "",
    };
    let direct = match bypass {
        "*" => true,
        ".corp, 10.0.0.0/8" => {
            host == "db.corp"
                || host == "a.db.corp"
                || host == "10.1.2.3"
                || host == "[::ffff:10.1.2.3]"
        }
        "db.corp 192.168.0.0/16" => {
            host == "db.corp" || host == "a.db.corp" || host == "192.168.4.4"
        }
        "*.example.com" => host == "api.example.com" || host == "localhost.example.com",
        _ => false,
    };
    (!direct).then_some(proxy)
}

/// One seeded draw below `bound`.
fn draw(state: &mut Seeded, bound: usize) -> Result<usize, crate::seeded::DrawError> {
    state.index(bound)
}

/// One seeded pick from `items`.
fn pick<'item>(state: &mut Seeded, items: &[&'item str]) -> std::io::Result<&'item str> {
    let at = state.index(items.len()).map_err(std::io::Error::other)?;
    items
        .get(at)
        .copied()
        .ok_or_else(|| std::io::Error::other(format!("draw {at} is past {} items", items.len())))
}

#[test]
/// Seeded environments and targets: the route each hop takes is the model's.
fn sim_proxy_routes_match_the_model() -> Result<(), Box<dyn std::error::Error>> {
    let options = Options::default().proxy(Proxy::Environment);
    for seed in 0..256_u64 {
        let mut state = Seeded::from_seed(seed);
        let mut env = BTreeMap::new();
        for name in &VARIABLES {
            match draw(&mut state, 3)? {
                0 => {}
                1 => {
                    env.insert(*name, String::from("  "));
                }
                _ => {
                    env.insert(*name, proxy_url(name));
                }
            }
        }
        let bypass = pick(&mut state, &BYPASSES)?;
        env.insert(pick(&mut state, &BYPASS_NAMES)?, bypass.to_owned());
        let routes = Routes::build_with(&options, &PoolConfig::default(), &|name| {
            env.get(name).map(OsString::from)
        })?;
        for _ in 0..16 {
            let scheme = pick(&mut state, &["http", "https"])?;
            let host = pick(&mut state, &HOSTS)?;
            let target = format!("{scheme}://{host}/path");
            assert_eq!(
                routes.choose(&target).map(|via| via.host.clone()),
                model(&env, scheme, host),
                "seed {seed}: {target} under {env:?}"
            );
        }
    }
    Ok(())
}

#[test]
/// Every loopback form goes direct even with every variable set; its near
/// misses do not.
fn sim_proxy_seatbelt_sends_every_loopback_form_direct() {
    for host in [
        "localhost",
        "LOCALHOST",
        "localhost.",
        "a.b.localhost",
        "a.localhost.",
        "127.0.0.1",
        "127.255.0.9",
        "[::1]",
        "[::ffff:127.0.0.1]",
        "[::ffff:7f00:1]",
        "0.0.0.0",
        "[::]",
    ] {
        assert!(is_loopback(host), "{host} is this machine");
    }
    for host in [
        "localhost.example.com",
        "notlocalhost",
        "128.0.0.1",
        "10.0.0.1",
        "[::2]",
        "[::ffff:10.0.0.1]",
        "localhostx",
        "[fe80::1]",
    ] {
        assert!(!is_loopback(host), "{host} is not this machine");
    }
}

#[test]
/// `NO_PROXY` reads names, subdomains, addresses and networks, and `*`.
fn sim_proxy_bypass_reads_names_and_networks() {
    let bypass =
        Bypass::parse(" .corp,*.svc.local example.net 10.0.0.0/8, ::1 fd00::/8 192.168.1.7");
    for host in [
        "corp",
        "db.corp",
        "a.b.corp",
        "x.svc.local",
        "example.net",
        "www.example.net",
        "10.9.9.9",
        "[::1]",
        "[fd12::3]",
        "192.168.1.7",
        "[::ffff:10.2.3.4]",
        "DB.CORP.",
    ] {
        assert!(bypass.matches(host), "{host} goes direct");
    }
    for host in [
        "xcorp",
        "corp.evil",
        "example.network",
        "11.0.0.1",
        "192.168.1.8",
        "[fe00::1]",
        "svc.localx",
    ] {
        assert!(!bypass.matches(host), "{host} goes through the proxy");
    }
    assert!(Bypass::parse("*").matches("anything.example"));
    assert!(!Bypass::parse("").matches("anything.example"));
    assert!(Bypass::parse("0.0.0.0/0").matches("203.0.113.5"));
    assert!(
        !Bypass::parse("10.0.0.0/33").matches("10.0.0.1"),
        "a prefix past 32 is a name, never a network"
    );
}

#[test]
/// Unset or `Off`, no variable is read at all.
fn proxy_off_reads_no_variable() -> Result<(), Error> {
    for options in [Options::default(), Options::default().proxy(Proxy::Off)] {
        let read = RefCell::new(Vec::new());
        let routes = Routes::build_with(&options, &PoolConfig::default(), &|name| {
            read.borrow_mut().push(name.to_owned());
            Some(OsString::from(proxy_url(name)))
        })?;
        assert!(read.borrow().is_empty(), "read {:?}", read.borrow());
        assert!(routes.choose("https://api.example.com/").is_none());
    }
    Ok(())
}

#[test]
/// A proxy resolves its target, so `Environment` beside an address rule is
/// refused when the client is built.
fn environment_beside_an_address_rule_is_refused() {
    let options = Options::default()
        .proxy(Proxy::Environment)
        .address_rule(|address| !address.is_loopback());
    assert!(matches!(
        Client::new(options.clone()),
        Err(Error::ProxyBypassesAddressRule)
    ));
    let refused = Routes::build_with(&options, &PoolConfig::default(), &|_| None);
    assert!(matches!(refused, Err(Error::ProxyBypassesAddressRule)));
}

#[test]
/// A proxy URL that does not parse is refused by its variable's name, and its
/// value, which can carry a password, is never echoed.
fn a_malformed_proxy_is_refused_without_echoing_it() -> Result<(), String> {
    let options = Options::default().proxy(Proxy::Environment);
    let refused = Routes::build_with(&options, &PoolConfig::default(), &|name| {
        (name == "HTTPS_PROXY").then(|| OsString::from("http://user:s3cret@[bad"))
    });
    let text = match refused {
        Err(error) => error.to_string(),
        Ok(_) => return Err("a malformed proxy was accepted".to_owned()),
    };
    assert!(text.contains("HTTPS_PROXY"), "{text}");
    assert!(!text.contains("s3cret"), "{text}");
    Ok(())
}

#[test]
/// A per-call `Options` without a proxy keeps the client's; one that names a
/// different proxy runs on its own agent.
fn a_per_call_option_keeps_the_clients_proxy() {
    let base = Options::default().proxy(Proxy::Environment);
    let differ = crate::http::exchange::agent_settings_differ;
    assert!(!differ(
        &base,
        &Options::default().header("Authorization", "Bearer t")
    ));
    assert!(differ(&base, &Options::default().proxy(Proxy::Off)));
    assert!(differ(
        &Options::default(),
        &Options::default().proxy(Proxy::Environment)
    ));
}

/// Read one request head from `reader`: its first line, then its headers.
fn request_head(reader: &mut impl BufRead) -> std::io::Result<String> {
    let mut head = String::new();
    while reader.read_line(&mut head)? > 2 {}
    Ok(head)
}

#[test]
/// End to end: a hop to a name opens a `CONNECT` tunnel through the loopback
/// proxy, an http target included (RFC 9110, 9.3.6), and the answer sent down
/// the tunnel is returned. The proxy hears the credentials its URL holds, and
/// the target does not. The proxy is a real socket.
fn a_named_target_goes_through_the_proxy_on_the_wire() -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let proxy = format!(
        "http://us%40er:p%3Aw@127.0.0.1:{}",
        listener.local_addr()?.port()
    );
    let options = Options::default()
        .proxy(Proxy::Environment)
        .timeout(Duration::from_secs(10));
    let routes = Routes::build_with(&options, &PoolConfig::default(), &|name| {
        (name == "HTTP_PROXY").then(|| OsString::from(proxy.clone()))
    })?;
    std::thread::scope(|scope| -> Result<(), Box<dyn std::error::Error>> {
        let server = scope.spawn(|| -> std::io::Result<(String, String)> {
            let (stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(10)))?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut writer = stream;
            let connect = request_head(&mut reader)?;
            writer.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
            let tunnelled = request_head(&mut reader)?;
            writer.write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            Ok((connect, tunnelled))
        });
        let answer = crate::http::walk::exchange_on(
            &routes,
            "http://service.example.test/ping",
            crate::http::Method::Get,
            &options,
        )?;
        let (connect, tunnelled) = server
            .join()
            .map_err(|panic| format!("the proxy thread panicked: {panic:?}"))??;
        assert_eq!(answer.status(), 204);
        assert!(
            connect.starts_with("CONNECT service.example.test:80 "),
            "{connect}"
        );
        let login = crate::encoding::base64::encode("us@er:p:w");
        assert!(connect.contains(&format!("Basic {login}\r\n")), "{connect}");
        assert!(tunnelled.starts_with("GET /ping "), "{tunnelled}");
        assert!(!tunnelled.contains("Basic "), "{tunnelled}");
        Ok(())
    })
}
