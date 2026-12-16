//! TLS terminated in process for the app edge (ADR 0107, #1042).
//!
//! [`Tls`] is a certificate chain and key checked once, before the edge binds
//! anything to them: a chain with no certificate, a key that does not parse, or
//! a key that is not the leaf certificate's own is a typed [`TlsRefusal`] from
//! [`Tls::from_pem`], never a failure on the first caller. The session is rustls
//! on ring, the estate's one TLS provider, offering TLS 1.3 and 1.2 with its safe
//! default suites (RFC 8446, RFC 5246) and `http/1.1` by ALPN (RFC 7301).
//!
//! [`TlsListener`] feeds axum finished sessions only. The accept loop and every
//! handshake are tasks of one owned set: at most [`MAX_HANDSHAKES`] at once, each
//! ended at [`HANDSHAKE_DEADLINE`], so a caller that opens a connection and never
//! finishes its hello holds one slot for ten seconds and no other caller at all.
//! At the cap the loop stops accepting and the kernel's backlog queues the rest.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use lgwks_deps::axum::extract::connect_info::Connected;
use lgwks_deps::axum::serve::IncomingStream;
use lgwks_deps::tokio::net::{TcpListener, TcpStream};
use lgwks_deps::tokio::sync::OwnedSemaphorePermit;
use lgwks_deps::tokio_rustls::TlsAcceptor;
use lgwks_deps::tokio_rustls::rustls::pki_types::pem::{self, PemObject as _};
use lgwks_deps::tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use lgwks_deps::tokio_rustls::rustls::{self, InconsistentKeys, ServerConfig};
use lgwks_deps::tokio_rustls::server::TlsStream;

use super::{AppError, refused};
use crate::rt::conn::{Gate, Handle, Watched};
use crate::rt::sync::{CancellationToken, mpsc};
use crate::rt::task::JoinSet;

/// Handshakes in progress at once; past it the loop stops accepting.
pub(super) const MAX_HANDSHAKES: usize = 1_024;

/// The longest a handshake may take before its connection is closed.
pub(super) const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);

/// Finished sessions queued for axum, which takes each as soon as it is ready.
const READY_SESSIONS: usize = 64;

/// The pause after an accept error that is not one connection's own, such as a
/// full descriptor table, so a persistent fault does not spin the loop.
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

/// Which part of a certificate chain and key cannot serve TLS.
///
/// # Examples
///
/// ```
/// use lgwks_runtime::app::{AppError, Tls, TlsRefusal};
///
/// let refused = Tls::from_pem(b"-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----\n", b"");
/// assert!(matches!(refused, Err(AppError::Tls { refusal: TlsRefusal::BadCertificate })));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TlsRefusal {
    /// The chain holds no PEM certificate.
    NoCertificate,
    /// A certificate is not well-formed PEM or DER.
    BadCertificate,
    /// The key text holds no PEM private key.
    NoKey,
    /// The private key is not well-formed, or ring cannot sign with it.
    BadKey,
    /// The key is not the private half of the leaf certificate's public key.
    KeyMismatch,
    /// rustls refused the configuration for another reason, named in the log.
    Unusable,
}

impl fmt::Display for TlsRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match *self {
            Self::NoCertificate => "the chain holds no PEM certificate",
            Self::BadCertificate => "a certificate is not well-formed",
            Self::NoKey => "the key text holds no PEM private key",
            Self::BadKey => "the private key is not well-formed or cannot sign",
            Self::KeyMismatch => "the key does not belong to the leaf certificate",
            Self::Unusable => "rustls refused the configuration",
        })
    }
}

/// A certificate chain and its key, checked and ready to serve TLS.
///
/// # Examples
///
/// ```
/// use lgwks_runtime::app::{AppError, Tls, TlsRefusal};
///
/// let refused = Tls::from_pem(b"", b"");
/// assert!(matches!(refused, Err(AppError::Tls { refusal: TlsRefusal::NoCertificate })));
/// ```
#[derive(Clone)]
pub struct Tls(Arc<ServerConfig>);

impl fmt::Debug for Tls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tls")
            .field("alpn", &self.0.alpn_protocols)
            .finish_non_exhaustive()
    }
}

impl Tls {
    /// The PEM certificate `chain`, leaf first, and its PEM private `key`
    /// (PKCS#8, PKCS#1 or SEC1).
    ///
    /// # Errors
    ///
    /// [`AppError::Tls`], naming the part refused.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_runtime::app::{AppError, Tls};
    ///
    /// fn load() -> Result<Tls, Box<dyn std::error::Error>> {
    ///     let chain = std::fs::read("/etc/app/chain.pem")?;
    ///     let key = std::fs::read("/etc/app/key.pem")?;
    ///     Ok(Tls::from_pem(&chain, &key)?)
    /// }
    /// ```
    pub fn from_pem(chain: &[u8], key: &[u8]) -> Result<Self, AppError> {
        let mut certificates = Vec::new();
        for parsed in CertificateDer::pem_slice_iter(chain) {
            match parsed {
                Ok(certificate) => certificates.push(certificate),
                Err(error) => {
                    lgwks_std::trace::debug!(%error, "app: a TLS certificate is not PEM");
                    return refused(AppError::Tls {
                        refusal: TlsRefusal::BadCertificate,
                    });
                }
            }
        }
        if certificates.is_empty() {
            return refused(AppError::Tls {
                refusal: TlsRefusal::NoCertificate,
            });
        }
        let key = match PrivateKeyDer::from_pem_slice(key) {
            Ok(key) => key,
            Err(pem::Error::NoItemsFound) => {
                return refused(AppError::Tls {
                    refusal: TlsRefusal::NoKey,
                });
            }
            Err(error) => {
                lgwks_std::trace::debug!(%error, "app: a TLS key is not PEM");
                return refused(AppError::Tls {
                    refusal: TlsRefusal::BadKey,
                });
            }
        };
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let built = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .and_then(|builder| {
                builder
                    .with_no_client_auth()
                    .with_single_cert(certificates, key)
            });
        match built {
            Ok(mut config) => {
                config.alpn_protocols = vec![b"http/1.1".to_vec()];
                Ok(Self(Arc::new(config)))
            }
            Err(error) => {
                lgwks_std::trace::debug!(%error, "app: rustls refused the certificate and key");
                refused(AppError::Tls {
                    refusal: refusal_of(&error),
                })
            }
        }
    }
}

impl<S> super::App<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    /// [`App::serve`](super::App::serve) over TLS: every connection on `listener`
    /// is a TLS 1.2 or 1.3 session under `tls` before the edge reads a byte of it.
    ///
    /// Handshakes run beside the accept loop, at most 1,024 at once and each within
    /// 10 seconds, so a caller that never finishes one holds no other caller.
    ///
    /// # Errors
    ///
    /// As [`App::serve`](super::App::serve).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::net::TcpListener;
    ///
    /// use lgwks_runtime::app::{App, AppError, Tls};
    /// use lgwks_runtime::rt::edge::EdgeStop;
    ///
    /// fn run(listener: TcpListener, chain: &[u8], key: &[u8], stop: &EdgeStop) -> Result<(), AppError> {
    ///     let tls = Tls::from_pem(chain, key)?;
    ///     App::new("demo").serve_tls(listener, &tls, stop)
    /// }
    /// ```
    pub fn serve_tls(
        self,
        listener: std::net::TcpListener,
        tls: &Tls,
        stop: &crate::rt::edge::EdgeStop,
    ) -> Result<(), AppError> {
        let (edge, observing) = self.edge(stop)?;
        super::serve::serve_host(
            edge,
            observing,
            super::serve::Wire::Tls(listener, tls.clone()),
            stop,
        )
    }
}

/// The part of the chain and key that rustls's `error` names.
fn refusal_of(error: &rustls::Error) -> TlsRefusal {
    match *error {
        rustls::Error::InconsistentKeys(InconsistentKeys::KeyMismatch) => TlsRefusal::KeyMismatch,
        rustls::Error::InvalidCertificate(_) => TlsRefusal::BadCertificate,
        rustls::Error::General(_) => TlsRefusal::BadKey,
        rustls::Error::InappropriateMessage { .. }
        | rustls::Error::InappropriateHandshakeMessage { .. }
        | rustls::Error::InvalidEncryptedClientHello(_)
        | rustls::Error::InvalidMessage(_)
        | rustls::Error::NoCertificatesPresented
        | rustls::Error::UnsupportedNameType
        | rustls::Error::DecryptError
        | rustls::Error::EncryptError
        | rustls::Error::PeerIncompatible(_)
        | rustls::Error::PeerMisbehaved(_)
        | rustls::Error::AlertReceived(_)
        | rustls::Error::InvalidCertRevocationList(_)
        | rustls::Error::FailedToGetCurrentTime
        | rustls::Error::FailedToGetRandomBytes
        | rustls::Error::HandshakeNotComplete
        | rustls::Error::PeerSentOversizedRecord
        | rustls::Error::NoApplicationProtocol
        | rustls::Error::BadMaxFragmentSize
        | rustls::Error::InconsistentKeys(_)
        | rustls::Error::Other(_)
        | _ => TlsRefusal::Unusable,
    }
}

#[cfg(test)]
mod sim_tls_config;

/// A finished session, watched under the edge's clocks, and where it came from.
type Session = (Watched<TlsStream<TcpStream>>, SocketAddr);

/// The listener axum serves: finished TLS sessions, handshaken beside the loop.
/// Each holds a connection permit from before its TCP accept (ADR 0111).
pub(super) struct TlsListener {
    /// Finished sessions, in the order their handshakes ended.
    ready: mpsc::Receiver<Session>,
    /// The bound address.
    local: SocketAddr,
    /// The accept loop, which owns every handshake; dropped with the listener.
    _owner: JoinSet<()>,
}

impl TlsListener {
    /// Accept TLS sessions on `listener` under `tls` and `gate` until `stop`.
    pub(super) fn start(
        listener: TcpListener,
        tls: &Tls,
        gate: Gate,
        stop: CancellationToken,
    ) -> io::Result<Self> {
        let local = listener.local_addr()?;
        let (sender, ready) = mpsc::channel(READY_SESSIONS);
        let acceptor = TlsAcceptor::from(Arc::clone(&tls.0));
        let mut owner = JoinSet::new();
        owner.spawn(accept_loop(listener, acceptor, gate, sender, stop));
        Ok(Self {
            ready,
            local,
            _owner: owner,
        })
    }
}

impl lgwks_deps::axum::serve::Listener for TlsListener {
    type Io = Watched<TlsStream<TcpStream>>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(session) => session,
            // The loop ended at the stop: axum's graceful shutdown ends the serve.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}

impl Connected<IncomingStream<'_, TlsListener>> for Handle {
    fn connect_info(stream: IncomingStream<'_, TlsListener>) -> Self {
        Self::of(stream.io().conn())
    }
}

/// Accept connections until `stop`, handshaking each on a task of its own, at
/// most [`MAX_HANDSHAKES`] at once. A connection permit is taken before each
/// accept, so a full edge leaves the rest in the kernel's backlog.
async fn accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    gate: Gate,
    sender: mpsc::Sender<Session>,
    stop: CancellationToken,
) {
    let mut handshakes: JoinSet<()> = JoinSet::new();
    let mut held: Option<OwnedSemaphorePermit> = None;
    loop {
        let room = has_room(handshakes.len());
        let waiting = held.is_none();
        crate::rt::select! {
            () = stop.cancelled() => break,
            Some(joined) = handshakes.join_next(), if !handshakes.is_empty() => {
                if let Err(error) = joined {
                    lgwks_std::trace::warn!(%error, "app: a TLS handshake task ended abnormally");
                }
            }
            permit = gate.permit(), if waiting => held = Some(permit),
            accepted = listener.accept(), if room && !waiting => match accepted {
                Ok((stream, peer)) => {
                    let Some(permit) = held.take() else { continue };
                    let session = (acceptor.clone(), gate.clone(), permit);
                    handshakes.spawn(handshake(session, stream, peer, sender.clone()));
                }
                Err(error) if connection_error(&error) => {
                    lgwks_std::trace::debug!(%error, "app: a connection ended before accept");
                }
                Err(error) => {
                    lgwks_std::trace::warn!(%error, "app: accept failed; pausing");
                    match stop.run_until_cancelled(crate::rt::time::sleep(ACCEPT_BACKOFF)).await {
                        Some(()) => {}
                        None => break,
                    }
                }
            },
        }
    }
    handshakes.abort_all();
}

/// Whether `running` handshakes leave room to accept another.
const fn has_room(running: usize) -> bool {
    running < MAX_HANDSHAKES
}

/// Turn Nagle off on `stream`, so a session's small TLS records leave at once
/// instead of waiting on the peer's delayed ACK.
fn without_nagle(stream: &TcpStream, peer: SocketAddr) {
    if let Err(error) = stream.set_nodelay(true) {
        lgwks_std::trace::debug!(%error, %peer, "app: TCP_NODELAY was refused; serving without it");
    }
}

/// Whether accept's `error` is one connection's own, so the next is unaffected.
fn connection_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

/// Handshake `stream` within [`HANDSHAKE_DEADLINE`] and queue the session,
/// watched under the gate and holding the permit its accept took.
async fn handshake(
    (acceptor, gate, permit): (TlsAcceptor, Gate, OwnedSemaphorePermit),
    stream: TcpStream,
    peer: SocketAddr,
    ready: mpsc::Sender<Session>,
) {
    without_nagle(&stream, peer);
    let session = match crate::rt::time::timeout(HANDSHAKE_DEADLINE, acceptor.accept(stream)).await
    {
        Ok(Ok(session)) => session,
        Ok(Err(error)) => {
            lgwks_std::trace::debug!(%error, %peer, "app: a TLS handshake was refused");
            return;
        }
        Err(elapsed) => {
            lgwks_std::trace::debug!(%elapsed, %peer, "app: a TLS handshake ran past its deadline");
            return;
        }
    };
    if let Err(_unserved) = ready.send((gate.watch(session, permit), peer)).await {
        lgwks_std::trace::debug!(%peer, "app: the edge stopped before a session was served");
    }
}
