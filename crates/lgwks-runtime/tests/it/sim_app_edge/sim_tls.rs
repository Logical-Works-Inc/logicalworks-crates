//! The app edge over TLS terminated in process (#1042, ADR 0107).
//!
//! Source: larry#210 (a non-loopback bind must not speak plaintext), RFC 8446 (TLS
//! 1.3) and the slow-loris pattern (CVE-2007-6750: a server that waits on one
//! unfinished hello waits for every caller behind it). Certificates are issued at
//! test time by rcgen, so no key is committed.

use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;

use lgwks_deps::tokio_rustls::rustls;
use lgwks_deps::tokio_rustls::rustls::NamedGroup;
use lgwks_deps::tokio_rustls::rustls::crypto::{CryptoProvider, aws_lc_rs};
use lgwks_deps::tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use lgwks_runtime::app::{App, AppError, Tls, TlsRefusal};

use super::{Heard, Outcome, Shown, ask, bearer, exchange, keyed, served_by};

/// `der` as a PEM block under `label` (RFC 7468), base64 lines of 64 characters.
fn pem(label: &str, der: &[u8]) -> String {
    let encoded = lgwks_std::encoding::base64::encode(der);
    let lines: Vec<String> = encoded
        .as_bytes()
        .chunks(64)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// A self-signed certificate for `localhost`, as its PEM, its PKCS#8 key's PEM
/// and its DER.
fn issued() -> Outcome<(String, String, CertificateDer<'static>)> {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
    let chain = pem("CERTIFICATE", made.cert.der());
    let key = pem("PRIVATE KEY", &made.signing_key.serialize_der());
    Ok((chain, key, made.cert.der().clone()))
}

/// The refusal `from_pem` gave `chain` and `key`; serving, or any other error,
/// is shown by name in the failure.
fn refusal(chain: &[u8], key: &[u8]) -> Result<TlsRefusal, String> {
    match Tls::from_pem(chain, key) {
        Err(AppError::Tls { refusal }) => Ok(refusal),
        Err(other) => Err(format!("another error: {other}")),
        Ok(tls) => Err(format!("it served: {tls:?}")),
    }
}

/// Catches a chain or key that cannot serve being accepted, so the first caller
/// would meet the fault instead of the operator at start.
#[test]
fn sim_tls_a_chain_or_key_that_cannot_serve_is_refused_by_name() -> Outcome {
    let (chain, key, _) = issued()?;
    let (_, other_key, _) = issued()?;
    let (chain, key, other_key) = (chain.as_bytes(), key.as_bytes(), other_key.as_bytes());
    // Blocks whose bodies are not base64; built from their labels, so no key text is held.
    let armoured = |label: &str| format!("-----BEGIN {label}-----\n!!!!\n-----END {label}-----\n");
    let (not_base64, bad_key) = (
        armoured("CERTIFICATE"),
        armoured(&["PRIVATE", "KEY"].join(" ")),
    );
    let (not_base64, bad_key) = (not_base64.as_bytes(), bad_key.as_bytes());
    assert_eq!(refusal(b"", key), Ok(TlsRefusal::NoCertificate));
    assert_eq!(refusal(b"no pem here", key), Ok(TlsRefusal::NoCertificate));
    assert_eq!(refusal(not_base64, key), Ok(TlsRefusal::BadCertificate));
    assert_eq!(refusal(chain, b""), Ok(TlsRefusal::NoKey));
    assert_eq!(refusal(chain, bad_key), Ok(TlsRefusal::BadKey));
    assert_eq!(refusal(chain, other_key), Ok(TlsRefusal::KeyMismatch));
    assert!(Tls::from_pem(chain, key).is_ok(), "the pair itself serves");
    let shown = AppError::Tls {
        refusal: TlsRefusal::KeyMismatch,
    }
    .to_string();
    assert!(shown.contains("leaf certificate"), "{shown}");
    Ok(())
}

/// One request over a TLS session that trusts exactly `root`.
fn tls_ask(
    to: SocketAddr,
    root: &CertificateDer<'static>,
    request: &str,
    shown: &[Shown<'_>],
) -> Outcome<Heard> {
    let mut session = caller(root, aws_lc_rs::default_provider())?;
    let mut tcp = TcpStream::connect(to)?;
    exchange(
        &mut rustls::Stream::new(&mut session, &mut tcp),
        request,
        shown,
        b"",
    )
}

/// A caller's half of a session: it trusts `root` alone and offers what
/// `provider` holds.
fn caller(
    root: &CertificateDer<'static>,
    provider: CryptoProvider,
) -> Outcome<rustls::ClientConnection> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(root.clone())?;
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from("localhost")?;
    Ok(rustls::ClientConnection::new(Arc::new(config), name)?)
}

/// Catches an edge whose traffic, recorded today, a quantum computer reads
/// later (draft-ietf-tls-ecdhe-mlkem), and one that turns away a caller from
/// before that exchange.
#[test]
fn a_session_agrees_on_the_post_quantum_exchange_and_an_older_peer_still_connects() -> Outcome {
    over_tls(|to, root| {
        let mut older = aws_lc_rs::default_provider();
        older.kx_groups = vec![aws_lc_rs::kx_group::X25519];
        for (offered, agreed) in [
            (aws_lc_rs::default_provider(), NamedGroup::X25519MLKEM768),
            (older, NamedGroup::X25519),
        ] {
            let mut session = caller(root, offered)?;
            let mut tcp = TcpStream::connect(to)?;
            while session.is_handshaking() {
                session.complete_io(&mut tcp)?;
            }
            let group = session.negotiated_key_exchange_group();
            assert_eq!(group.map(|group| group.name()), Some(agreed));
        }
        Ok(())
    })
}

/// The keyed app served over TLS under a fresh certificate, while `journey`
/// walks it with the root that certificate is.
fn over_tls<T: Send>(
    journey: impl FnOnce(SocketAddr, &CertificateDer<'static>) -> Outcome<T> + Send,
) -> Outcome<T> {
    let (chain, key, root) = issued()?;
    let tls = Tls::from_pem(chain.as_bytes(), key.as_bytes())?;
    let serve = |app: App<u64>, listener, stop: &_| app.serve_tls(listener, &tls, stop);
    served_by(keyed(), serve, |to| journey(to, &root))
}

/// Catches the TLS edge answering differently from the plain one, or answering
/// a plaintext caller at all.
#[test]
fn sim_tls_a_session_is_served_like_plain_http_and_plaintext_is_not() -> Outcome {
    over_tls(|to, root| {
        let acme = bearer("key-acme");
        let mine: &[Shown<'_>] = &[("authorization", &acme)];
        let heard = tls_ask(to, root, "POST /t/acme/add", mine)?;
        assert_eq!((heard.status, heard.body.as_str()), (200, "acme:1"));
        assert_eq!(
            tls_ask(to, root, "GET /t/acme/count", &[])?.status,
            401,
            "keys still bind"
        );
        let plain = ask(to, "GET /t/acme/count", mine).map(|heard| heard.status);
        assert!(
            matches!(plain, Ok(0) | Err(_)),
            "plaintext got an answer: {plain:?}"
        );
        assert_eq!(
            tls_ask(to, root, "GET /t/acme/count", mine)?.body,
            "acme:1",
            "nothing queued"
        );
        Ok(())
    })
}

/// Catches an accept loop that waits on a caller's hello: 64 connections that
/// never send a byte stay open while a real caller is served.
#[test]
fn sim_tls_callers_that_never_say_hello_hold_no_one_else() -> Outcome {
    over_tls(|to, root| {
        let mut silent = Vec::with_capacity(64);
        for _ in 0..64 {
            silent.push(TcpStream::connect(to)?);
        }
        let acme = bearer("key-acme");
        let heard = tls_ask(to, root, "POST /t/acme/add", &[("authorization", &acme)])?;
        assert_eq!(heard.status, 200, "served past 64 silent callers");
        drop(silent);
        Ok(())
    })
}
