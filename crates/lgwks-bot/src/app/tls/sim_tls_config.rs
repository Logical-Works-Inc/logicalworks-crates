//! The TLS config's own decisions (#1042, ADR 0107): which rustls refusal names
//! which part, and which accept error is one connection's own.
//!
//! Source: rustls 0.23 `Error` (the variants `with_single_cert` returns), and
//! accept(2) ERRORS (`ECONNABORTED` is the peer's; `EMFILE` is the process's).

use std::io;

use lgwks_deps::tokio_rustls::rustls::{self, CertificateError, InconsistentKeys};

use super::{MAX_HANDSHAKES, TlsRefusal, connection_error, has_room, refusal_of, without_nagle};
use crate::rt::net::{TcpListener, TcpStream};

/// Catches a refusal mapped to the wrong part, so an operator fixes the key
/// when the certificate is at fault.
#[test]
fn sim_tls_config_each_rustls_refusal_names_its_part() {
    let cases = [
        (
            rustls::Error::InconsistentKeys(InconsistentKeys::KeyMismatch),
            TlsRefusal::KeyMismatch,
        ),
        (
            rustls::Error::InconsistentKeys(InconsistentKeys::Unknown),
            TlsRefusal::Unusable,
        ),
        (
            rustls::Error::InvalidCertificate(CertificateError::BadEncoding),
            TlsRefusal::BadCertificate,
        ),
        (
            rustls::Error::General("no key".to_owned()),
            TlsRefusal::BadKey,
        ),
        (rustls::Error::HandshakeNotComplete, TlsRefusal::Unusable),
    ];
    for (case, pair) in cases.iter().enumerate() {
        assert_eq!(&refusal_of(&pair.0), &pair.1, "case {case}");
    }
}

/// Catches a process-wide accept fault read as one peer's, which would spin the
/// loop, or a peer's read as the process's, which would pause every caller.
#[test]
fn sim_tls_config_only_a_peers_own_accept_error_is_skipped() {
    for kind in [
        io::ErrorKind::ConnectionRefused,
        io::ErrorKind::ConnectionAborted,
        io::ErrorKind::ConnectionReset,
    ] {
        assert!(connection_error(&io::Error::from(kind)), "{kind:?}");
    }
    for kind in [
        io::ErrorKind::OutOfMemory,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::Other,
    ] {
        assert!(!connection_error(&io::Error::from(kind)), "{kind:?}");
    }
    let full_table = io::Error::from_raw_os_error(24);
    assert!(!connection_error(&full_table), "EMFILE is the process's");
}

/// Catches each refusal reading the same: every part has its own sentence.
#[test]
fn sim_tls_config_every_refusal_reads_differently() {
    let all = [
        TlsRefusal::NoCertificate,
        TlsRefusal::BadCertificate,
        TlsRefusal::NoKey,
        TlsRefusal::BadKey,
        TlsRefusal::KeyMismatch,
        TlsRefusal::Unusable,
    ];
    let shown: std::collections::BTreeSet<String> = all.iter().map(ToString::to_string).collect();
    assert_eq!(shown.len(), all.len(), "{shown:?}");
}

/// Catches a handshake cap that lets one more in, or stops one short: there is
/// room up to one below the cap and none at it.
#[test]
fn sim_tls_config_handshakes_stop_at_their_cap() {
    assert!(has_room(0) && has_room(MAX_HANDSHAKES.saturating_sub(1)));
    assert!(!has_room(MAX_HANDSHAKES), "the cap itself is full");
}

/// Catches a session left under Nagle (RFC 896), whose small records would wait
/// on the peer's delayed ACK (RFC 1122 4.2.3.2): an accepted stream is served
/// with `TCP_NODELAY` on.
#[test]
fn sim_tls_config_an_accepted_stream_is_served_without_nagle()
-> Result<(), Box<dyn std::error::Error>> {
    crate::rt::runtime::block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let caller = TcpStream::connect(listener.local_addr()?).await?;
        let (stream, peer) = listener.accept().await?;
        without_nagle(&stream, peer);
        assert!(stream.nodelay()?, "Nagle is off once served");
        drop(caller);
        Ok(())
    })
}
