//! Which agent each hop goes out on: direct, or through a proxy the caller
//! asked for (ADR 0110, #1169).
//!
//! An exchange is direct unless its [`Options`] say [`Proxy::Environment`]: no
//! ambient variable is read otherwise. Under `Environment` the scheme picks the
//! variable (`HTTPS_PROXY` for https, `HTTP_PROXY` for http, `ALL_PROXY` after
//! either, upper case before lower), `NO_PROXY` names hosts that go direct, and
//! a loopback target always goes direct. Each is judged on every hop, redirects
//! included, so a redirect from the internet to `localhost` never leaves
//! through the proxy. One agent per route keeps each route's keep-alive pool.

use std::ffi::OsString;
use std::net::IpAddr;

use ureq::ProxyProtocol;

use super::{Error, FailureCause, FailureKind, FailureStage, Options, PoolConfig};

/// Where an exchange's hops go: straight to the target, or through the proxy
/// the environment names.
///
/// # Examples
///
/// ```rust
/// use lgwks_std::http::{Options, Proxy};
/// // Unset is `Off`: an inherited `HTTPS_PROXY` reroutes nothing.
/// assert_eq!(Proxy::default(), Proxy::Off);
/// // An egress site opts in where it builds its options.
/// let egress = Options::default().proxy(Proxy::Environment);
/// assert!(format!("{egress:?}").contains("Environment"));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Proxy {
    /// Every hop dials its target. The default: no ambient variable is read,
    /// as no ambient `SSL_CERT_FILE` is (ADR 0110).
    #[default]
    Off,
    /// Hops go through the proxy `HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY`
    /// names for their scheme, except a loopback target or one `NO_PROXY`
    /// names. For an egress site that must reach the internet through a
    /// corporate proxy, written `scheme://user:password@host:port` with the
    /// user and password percent-encoded; refused beside an address rule or lookup. A hop whose
    /// proxy is SOCKS is refused.
    Environment,
}

/// The variables an https hop's proxy is read from, first set wins.
const HTTPS_VARIABLES: [&str; 4] = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];
/// The variables an http hop's proxy is read from, first set wins.
const HTTP_VARIABLES: [&str; 4] = ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"];
/// What a proxy value that ureq reads only in part is refused with.
const WRITTEN_WRONG: &str = "is not scheme://user:password@host:port; the port is at most \
    65535, and a / ? # or @ in the password is written %2F %3F %23 or %40";
/// The variables that name hosts which go direct.
const BYPASS_VARIABLES: [&str; 2] = ["NO_PROXY", "no_proxy"];

/// One proxied route: its agent, and the proxy's host for the hop log.
#[derive(Clone)]
pub(super) struct Via {
    /// The agent whose every connection goes through the proxy, or the refusal
    /// a hop on this route gets: another route still serves its own hops.
    agent: Result<ureq::Agent, Error>,
    /// The proxy's host, never its credentials.
    pub(super) host: String,
}

impl std::fmt::Debug for Via {
    /// Names the route by its proxy's host: a `Client`'s `Debug` says where
    /// its hops go, and never renders the agent's config or a credential.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Via")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// The agents one client or one call walks on.
#[derive(Debug, Clone)]
pub(super) struct Routes {
    /// The agent that dials targets itself.
    direct: ureq::Agent,
    /// The route for an http hop, when the environment names one.
    via_http: Option<Via>,
    /// The route for an https hop, when the environment names one.
    via_https: Option<Via>,
    /// The hosts `NO_PROXY` sends direct.
    bypass: Bypass,
}

impl Routes {
    /// The routes `options` ask for, reading the process environment only
    /// under [`Proxy::Environment`].
    pub(super) fn build(options: &Options, pool: &PoolConfig) -> Result<Self, Error> {
        Self::build_with(options, pool, &|name| std::env::var_os(name))
    }

    /// [`Routes::build`] with the environment read through `variable`.
    pub(super) fn build_with(
        options: &Options,
        pool: &PoolConfig,
        variable: &dyn Fn(&str) -> Option<OsString>,
    ) -> Result<Self, Error> {
        let direct = super::exchange::agent_for(options, pool, None)?;
        let Some(Proxy::Environment) = options.proxy else {
            return Ok(Self {
                direct,
                via_http: None,
                via_https: None,
                bypass: Bypass::default(),
            });
        };
        if options.addressing.is_set() {
            let refusal = Err(Error::ProxyBypassesAddressRule);
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = ?refusal.as_ref().err(), "Routes::build: returning an error to the caller");
            return refusal;
        }
        let via = |names: &[&str]| -> Result<Option<Via>, Error> {
            let Some((name, proxy)) = proxy_named(variable, names)? else {
                return Ok(None);
            };
            let host = proxy.host().to_owned();
            // Built without its `socks-proxy` feature, ureq panics on a SOCKS hop.
            let agent = if matches!(proxy.protocol(), ProxyProtocol::Http | ProxyProtocol::Https) {
                Ok(super::exchange::agent_for(options, pool, Some(proxy))?)
            } else {
                Err(refused(&name, "names a proxy that is not http or https"))
            };
            Ok(Some(Via { agent, host }))
        };
        let bypass = match first_set(variable, &BYPASS_VARIABLES)? {
            Some((_, value)) => Bypass::parse(&value),
            None => Bypass::default(),
        };
        Ok(Self {
            direct,
            via_http: via(&HTTP_VARIABLES)?,
            via_https: via(&HTTPS_VARIABLES)?,
            bypass,
        })
    }

    /// The proxied route `target`'s hop takes, or `None` when it goes direct:
    /// no proxy for its scheme, a loopback host, a host `NO_PROXY` names, or
    /// a target whose authority cannot be read.
    pub(super) fn choose(&self, target: &str) -> Option<&Via> {
        let origin = super::walk::origin_of(target)?;
        let via = match origin.scheme.as_str() {
            "https" => self.via_https.as_ref(),
            _ => self.via_http.as_ref(),
        }?;
        (!is_loopback(&origin.host) && !self.bypass.matches(&origin.host)).then_some(via)
    }

    /// The agent `target`'s hop goes out on, or why its proxy cannot carry it.
    pub(super) fn agent_for_hop(&self, target: &str) -> Result<&ureq::Agent, Error> {
        match self.choose(target) {
            Some(via) => {
                #[cfg(feature = "trace")]
                crate::trace::debug!(proxy = %via.host, "http: the hop goes through a proxy");
                via.agent.as_ref().map_err(Error::clone)
            }
            None => {
                #[cfg(feature = "trace")]
                crate::trace::debug!(route = "direct", "http: the hop dials its target");
                Ok(&self.direct)
            }
        }
    }
}

/// The first of `names` that holds a non-empty value, with its name.
fn first_set(
    variable: &dyn Fn(&str) -> Option<OsString>,
    names: &[&str],
) -> Result<Option<(String, String)>, Error> {
    for name in names {
        let Some(raw) = variable(name) else {
            continue;
        };
        // The value is never echoed (it can carry a password), so a value that
        // is not UTF-8 is refused by the variable's name alone.
        let Some(text) = raw.to_str() else {
            let refusal = Err(refused(name, "is not UTF-8"));
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = ?refusal.as_ref().err(), "first_set: returning an error to the caller");
            return refusal;
        };
        if !text.trim().is_empty() {
            return Ok(Some(((*name).to_owned(), text.trim().to_owned())));
        }
    }
    Ok(None)
}

/// The proxy the first set of `names` gives, with that name, refused when it is not a proxy
/// URL. The value is never echoed: it can carry a password. ureq's reason is
/// kept, and names the fault, never the value.
fn proxy_named(
    variable: &dyn Fn(&str) -> Option<OsString>,
    names: &[&str],
) -> Result<Option<(String, ureq::Proxy)>, Error> {
    let Some((name, value)) = first_set(variable, names)? else {
        return Ok(None);
    };
    let built = match ureq::Proxy::new(&value) {
        Ok(proxy) if !is_read_whole(&value, &proxy) => {
            let refusal = Err(refused(&name, WRITTEN_WRONG));
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = ?refusal.as_ref().err(), "proxy_named: returning an error to the caller");
            return refusal;
        }
        parsed => parsed.and_then(|proxy| tunnelled(&proxy)),
    };
    match built {
        Ok(proxy) => Ok(Some((name, proxy))),
        Err(source) => Err(refused(&name, &format!("is not a proxy URL ({source})"))),
    }
}

/// Whether ureq read `proxy` from the whole of `value`: a scheme, an authority and
/// at most a closing slash. It drops what it cannot read, so `me:12/x@proxy` names
/// the host `me`, and a port past 65535 becomes the scheme's default. The password
/// then goes to a host nobody named.
fn is_read_whole(value: &str, proxy: &ureq::Proxy) -> bool {
    let Some(authority) = proxy.uri().authority() else {
        return false;
    };
    let written = match value.split_once("://") {
        Some((_, rest)) => rest,
        None => value,
    };
    let host_and_port = match authority.as_str().rsplit_once('@') {
        Some((_, after)) => after,
        None => authority.as_str(),
    };
    let no_port = matches!(host_and_port.strip_prefix(authority.host()), Some("" | ":"));
    matches!(written.strip_prefix(authority.as_str()), Some("" | "/"))
        && (no_port || authority.port_u16().is_some())
}

/// `proxy`, set to open a `CONNECT` tunnel for an http target too. ureq forwards
/// such a request by default, and the proxy's own 407 or 502 would then read as
/// the target's answer.
fn tunnelled(proxy: &ureq::Proxy) -> Result<ureq::Proxy, ureq::Error> {
    let mut builder = ureq::Proxy::builder(proxy.protocol())
        .host(proxy.host())
        .port(proxy.port())
        .force_tunnel(true);
    if let Some(password) = proxy.password() {
        // The builder drops a password that has no user name beside it.
        builder = builder.username("").password(password);
    }
    if let Some(username) = proxy.username() {
        builder = builder.username(username);
    }
    builder.build()
}

/// A refusal naming the variable and what is wrong with it, at the request
/// stage, so it reads like any other request the client cannot send.
fn refused(name: &str, why: &str) -> Error {
    Error::Failure {
        stage: FailureStage::Request,
        kind: FailureKind::InvalidRequest,
        cause: Some(FailureCause::sanitized(format!("{name} {why}"))),
    }
}

/// `host` without its IPv6 brackets.
fn unbracketed(host: &str) -> &str {
    match host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
    {
        Some(inner) => inner,
        None => host,
    }
}

/// `name` without one trailing dot: `localhost.` is `localhost`.
fn undotted(name: &str) -> &str {
    match name.strip_suffix('.') {
        Some(stripped) => stripped,
        None => name,
    }
}

/// Whether `host` is this machine: `localhost` or a name under it, with or
/// without the trailing dot, or a loopback or unspecified address, an
/// IPv4-mapped one included.
pub(super) fn is_loopback(host: &str) -> bool {
    let bare = unbracketed(host);
    if let Ok(address) = bare.parse::<IpAddr>() {
        let address = address.to_canonical();
        return address.is_loopback() || address.is_unspecified();
    }
    let lowered = bare.to_ascii_lowercase();
    let name = undotted(&lowered);
    name == "localhost" || name.ends_with(".localhost")
}

/// The hosts `NO_PROXY` sends direct, read as curl and Go read it.
#[derive(Debug, Clone, Default)]
pub(super) struct Bypass {
    /// `*` was listed: every host goes direct.
    all: bool,
    /// Names: a host matches one exactly or as a subdomain of it.
    names: Vec<String>,
    /// Addresses and networks, as a base and a prefix length.
    networks: Vec<(IpAddr, u8)>,
}

impl Bypass {
    /// Read a comma- or space-separated list. A leading `*.` or `.` on a name
    /// is dropped, so `.corp`, `*.corp` and `corp` all match `db.corp`.
    pub(super) fn parse(list: &str) -> Self {
        let mut bypass = Self::default();
        for entry in list.split([',', ' ', '\t']).map(str::trim) {
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                bypass.all = true;
                continue;
            }
            if let Some(network) = network_of(entry) {
                bypass.networks.push(network);
                continue;
            }
            let name = entry.trim_start_matches("*.").trim_start_matches('.');
            bypass.names.push(undotted(name).to_ascii_lowercase());
        }
        bypass
    }

    /// Whether `host` goes direct.
    pub(super) fn matches(&self, host: &str) -> bool {
        if self.all {
            return true;
        }
        let bare = unbracketed(host);
        if let Ok(address) = bare.parse::<IpAddr>() {
            return self
                .networks
                .iter()
                .any(|&(base, prefix)| within(address, base, prefix));
        }
        let lowered = bare.to_ascii_lowercase();
        let host = undotted(&lowered);
        self.names.iter().any(|name| {
            host == name
                || host
                    .strip_suffix(name.as_str())
                    .is_some_and(|head| head.ends_with('.'))
        })
    }
}

/// An address (`10.0.0.1`, `::1`) or a network (`10.0.0.0/8`), as a base and
/// a prefix length; `None` for a name or a prefix past the family's width.
fn network_of(entry: &str) -> Option<(IpAddr, u8)> {
    let (base, prefix) = match entry.split_once('/') {
        Some((base, prefix)) => (base, Some(prefix)),
        None => (entry, None),
    };
    let Ok(address) = unbracketed(base).parse::<IpAddr>() else {
        return None;
    };
    let address = address.to_canonical();
    let width: u8 = if address.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix {
        None => width,
        Some(text) => match text.parse::<u8>() {
            Ok(bits) if bits <= width => bits,
            _ => return None,
        },
    };
    Some((address, prefix))
}

/// Whether `address` lies in `base/prefix`: the two share at least `prefix`
/// leading bits. An IPv4-mapped address is read as IPv4; families never match
/// each other.
fn within(address: IpAddr, base: IpAddr, prefix: u8) -> bool {
    let shared = match (address.to_canonical(), base) {
        (IpAddr::V4(address), IpAddr::V4(base)) => {
            (u32::from(address) ^ u32::from(base)).leading_zeros()
        }
        (IpAddr::V6(address), IpAddr::V6(base)) => {
            (u128::from(address) ^ u128::from(base)).leading_zeros()
        }
        _ => return false,
    };
    shared >= u32::from(prefix)
}

#[cfg(test)]
#[path = "sim_proxy.rs"]
mod sim_proxy;
