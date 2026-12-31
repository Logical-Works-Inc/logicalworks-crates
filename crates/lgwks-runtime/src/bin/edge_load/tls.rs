//! The counter over TLS terminated in process (ADR 0107), and the client that
//! drives it: the same app and the same closed-loop driver as plain HTTP, so a
//! round shows what TLS alone costs.
//!
//! ```text
//! edge-load app-tls CHAIN KEY                serve the app counter over TLS
//! edge-load hit-tls ADDR ROOT CONNS REQUESTS TENANTS
//! ```
//!
//! `CHAIN` and `KEY` are PEM files for `localhost`; `ROOT` is the PEM the
//! client trusts, and nothing else.

use std::sync::Arc;

use lgwks_deps::tokio_rustls::TlsConnector;
use lgwks_deps::tokio_rustls::rustls;
use lgwks_deps::tokio_rustls::rustls::pki_types::pem::PemObject as _;
use lgwks_deps::tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use lgwks_runtime::app::{App, Tls};
use lgwks_runtime::rt::net::TcpStream;

use crate::{LoadError, drive, refused};

/// Serve the app counter over TLS under the PEM files `chain` and `key`.
pub(super) fn serve(chain: &str, key: &str) -> Result<(), LoadError> {
    let tls = match Tls::from_pem(&std::fs::read(chain)?, &std::fs::read(key)?) {
        Ok(tls) => tls,
        Err(cause) => return refused(LoadError::Tls(cause.into())),
    };
    crate::serve_app_by(crate::counter_app(), |app: App<u64>, listener, stop| {
        app.serve_tls(listener, &tls, stop)
    })
}

/// Post to `addr` over TLS sessions that trust exactly the PEM file `root`, as
/// `hit` does over TCP: `counts` are the connections, requests and tenants.
pub(super) fn hit(addr: &str, root: &str, counts: [&str; 3]) -> Result<(), LoadError> {
    let [conns, requests, tenants] = counts;
    let mix = drive::Mix::parse([conns, requests, tenants, "0", "0"], drive::Keys::Hidden)?;
    let pem = std::fs::read(root)?;
    let mut roots = rustls::RootCertStore::empty();
    for parsed in CertificateDer::pem_slice_iter(&pem) {
        let added = match parsed {
            Ok(certificate) => roots.add(certificate),
            Err(cause) => return refused(LoadError::Tls(cause.into())),
        };
        if let Err(cause) = added {
            return refused(LoadError::Tls(cause.into()));
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = match rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
    {
        Ok(builder) => builder.with_root_certificates(roots).with_no_client_auth(),
        Err(cause) => return refused(LoadError::Tls(cause.into())),
    };
    let connector = TlsConnector::from(Arc::new(config));
    drive::drive_with(addr, mix, move |to| {
        let connector = connector.clone();
        async move {
            let tcp = TcpStream::connect(to).await?;
            let name = match ServerName::try_from("localhost") {
                Ok(name) => name,
                Err(cause) => return refused(LoadError::Tls(cause.into())),
            };
            Ok(connector.connect(name, tcp).await?)
        }
    })
}
