//! Proxy variables as people really type them: a password pasted unencoded, a
//! value two machines half agree on, a proxy that stops talking.

#![cfg(feature = "http")]

use std::io::Write;
use std::net::TcpListener;

use lgwks_std::seeded::Seeded;

use crate::sim_http_proxy_routes::{child, head, served};

type Outcome = Result<(), Box<dyn std::error::Error>>;

const TARGET: &str = "http://service.example.test/ledger";

#[test]
/// Alice's password is `2024/Winter`, typed as it is. The URL now ends at the
/// `/`, so her user name reads as the proxy's host and the digits as its port.
/// A client that believes it dials a stranger. It must refuse by the variable's
/// name and dial nobody; the same password percent-encoded still works.
fn sim_an_unencoded_password_never_turns_the_user_name_into_the_proxy() -> Outcome {
    let stranger = TcpListener::bind("127.0.0.1:0")?;
    stranger.set_nonblocking(true)?;
    let digits = stranger.local_addr()?.port();
    let corp = TcpListener::bind("127.0.0.1:0")?;
    let at = corp.local_addr()?;
    let mut broken = Vec::new();
    for (raw, coded) in [("/", "%2F"), ("?", "%3F"), ("#", "%23")] {
        let typed = format!("http://127.0.0.1:{digits}{raw}Winter@{at}");
        let (said, carried) = served(&corp, || child(&[("HTTP_PROXY", &typed)], &[TARGET]))?;
        let refused = matches!(
            said.as_slice(),
            [line] if line.starts_with("err ") && line.contains("HTTP_PROXY")
        );
        let dialled = stranger.accept().is_ok();
        if !refused || dialled || said.iter().any(|line| line.contains("Winter")) {
            broken.push(format!(
                "{raw:?}: {said:?} stranger-dialled={dialled} {carried:?}"
            ));
        }
        let encoded = format!("http://127.0.0.1:{digits}{coded}Winter@{at}");
        let (said, _) = served(&corp, || child(&[("HTTP_PROXY", &encoded)], &[TARGET]))?;
        if said != ["ok 407"] || stranger.accept().is_ok() {
            broken.push(format!("{coded}: {said:?}"));
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
    Ok(())
}

#[test]
/// A support engineer gets the same screenshot from two people whose proxy
/// values differ only in the password. Whatever is wrong with the value, both
/// see the same words, naming the variable, and neither sees a password.
fn sim_a_broken_proxy_value_says_the_same_thing_for_every_password() -> Outcome {
    let shapes = [
        "http://me:{}@127.0.0.1:99999",
        "http://{}@127.0.0.1:99999",
        "htp://me:{}@127.0.0.1:9",
        "ftp://me:{}@127.0.0.1:9",
        "http://me:{} x@127.0.0.1:9",
        "http://me:{}%ff@127.0.0.1:9",
        "http://me:{}@",
        "me:{}@[::1:3128",
        "socks5h://me:{}@127.0.0.1:9",
    ];
    let mut state = Seeded::from_seed(0xFA7);
    let mut broken = Vec::new();
    for shape in shapes {
        let mut heard = Vec::new();
        for length in [6_usize, 40] {
            let mut secret = String::from("zq");
            for _ in 0..length {
                secret.push(char::from(b'A' + u8::try_from(state.index(26)?)?));
            }
            let value = shape.replace("{}", &secret);
            let said = child(&[("HTTP_PROXY", &value)], &[TARGET])?;
            if said.iter().any(|line| line.contains(&secret)) {
                broken.push(format!("{shape}: leaked {said:?}"));
            }
            heard.push(said);
        }
        let named = heard.iter().all(|said| {
            matches!(said.as_slice(), [line] if line.starts_with("err ") && line.contains("HTTP_PROXY"))
        });
        if !named || heard.first() != heard.last() {
            broken.push(format!("{shape}: {heard:?}"));
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
    Ok(())
}

#[test]
/// The plane's wifi takes the `CONNECT` and goes quiet, or stops halfway
/// through its grant. The call ends at its timeout with an error, the request
/// never goes down the half-open tunnel, and the password is not printed.
fn sim_a_proxy_that_goes_quiet_ends_the_call_and_gets_no_request() -> Outcome {
    for grant in ["", "HTTP/1.1 200 OK\r\n"] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let proxy = format!("http://me:hunter2secret@{}", listener.local_addr()?);
        let (said, after) = std::thread::scope(|scope| -> std::io::Result<_> {
            let quiet = scope.spawn(|| -> std::io::Result<Option<String>> {
                let (stream, _) = listener.accept()?;
                let mut writer = stream.try_clone()?;
                let mut reader = std::io::BufReader::new(stream);
                head(&mut reader)?;
                writer.write_all(grant.as_bytes())?;
                // Reads until the client gives up and closes.
                head(&mut reader)
            });
            let said = child(&[("HTTP_PROXY", &proxy)], &[TARGET])?;
            let after = match quiet.join() {
                Ok(read) => read?,
                Err(panic) => {
                    let said = format!("the proxy thread panicked: {panic:?}");
                    return Err(std::io::Error::other(said));
                }
            };
            Ok((said, after))
        })?;
        assert!(
            matches!(said.as_slice(), [line] if line.starts_with("err ") && !line.contains("hunter2secret")),
            "{grant:?}: {said:?}"
        );
        assert_eq!(
            after, None,
            "{grant:?}: a request followed an unfinished grant"
        );
    }
    Ok(())
}
