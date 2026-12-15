//! Where passages are stored and searched: the engine a setting chooses.
//!
//! Compute is kept apart from the work (ADR 0126): the index embeds, chunks
//! and reranks, and the engine stores and retrieves. A Qdrant server runs the
//! hybrid query: a dense prefetch and Qdrant's own BM25, fused by RRF.

use crate::RagError;
use crate::error::refuse;

/// The Qdrant REST client.
mod qdrant;

pub(crate) use qdrant::{Passage, Qdrant};

/// The setting naming the engine: `qdrant:<base url>`.
///
/// # Examples
///
/// ```
/// // LGWKS_RAG_ENGINE=qdrant:https://qdrant.example
/// let chosen = std::env::var_os(lgwks_rag::ENGINE_VAR).is_some();
/// # drop(chosen);
/// ```
pub const ENGINE_VAR: &str = "LGWKS_RAG_ENGINE";

/// The setting naming the environment variable that holds the engine's API
/// key, when it needs one.
///
/// # Examples
///
/// ```
/// // LGWKS_RAG_ENGINE_KEY_ENV=QDRANT_API_KEY, and QDRANT_API_KEY holds the key.
/// let keyed = std::env::var_os(lgwks_rag::ENGINE_KEY_VAR).is_some();
/// # drop(keyed);
/// ```
pub const ENGINE_KEY_VAR: &str = "LGWKS_RAG_ENGINE_KEY_ENV";

/// The longest tenant name, in bytes.
const MAX_TENANT_BYTES: usize = 64;

/// The engine one tenant's passages live in.
///
/// # Examples
///
/// ```
/// use lgwks_rag::Engine;
/// let engine = Engine::qdrant("http://127.0.0.1:6333", None, "alice")?;
/// assert_eq!(engine.tenant(), "alice");
/// # Ok::<(), lgwks_rag::RagError>(())
/// ```
#[derive(Debug)]
pub struct Engine {
    /// The Qdrant server, before a model binds its collection.
    pub(crate) server: Qdrant,
}

impl Engine {
    /// A Qdrant server at `base_url`, holding `tenant`'s passages in their own
    /// shard. Plain `http` is allowed only to loopback. `key_env` names the
    /// environment variable holding the server's API key; the key is read now
    /// and never printed.
    ///
    /// # Errors
    ///
    /// [`RagError::Input`] for an insecure or malformed URL, a tenant that is
    /// not 1 to 64 bytes of ASCII letters, digits, `-` and `_`, or a key
    /// variable that is unset or malformed.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_rag::Engine;
    /// assert!(Engine::qdrant("http://qdrant.example:6333", None, "alice").is_err());
    /// assert!(Engine::qdrant("https://qdrant.example", None, "alice").is_ok());
    /// ```
    pub fn qdrant(base_url: &str, key_env: Option<&str>, tenant: &str) -> Result<Self, RagError> {
        let tenant = checked_tenant(tenant)?;
        let key = match key_env {
            None => None,
            Some(name) => Some(read_key(name)?),
        };
        Ok(Self {
            server: Qdrant::new(checked_base(base_url)?, key, tenant),
        })
    }

    /// The engine the settings name for `tenant`: [`ENGINE_VAR`] holds
    /// `qdrant:<base url>`, and [`ENGINE_KEY_VAR`], when set, names the
    /// variable holding its API key. Nothing is chosen silently.
    ///
    /// # Errors
    ///
    /// [`RagError::Input`] when [`ENGINE_VAR`] is unset or names no engine,
    /// listing the choices; otherwise what [`Engine::qdrant`] refuses.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::Engine;
    /// // LGWKS_RAG_ENGINE=qdrant:http://127.0.0.1:6333
    /// let engine = Engine::from_env("alice")?;
    /// # drop(engine); Ok::<(), lgwks_rag::RagError>(())
    /// ```
    pub fn from_env(tenant: &str) -> Result<Self, RagError> {
        let choices = "set LGWKS_RAG_ENGINE to qdrant:<the server's base URL>";
        let setting = match std::env::var(ENGINE_VAR) {
            Ok(setting) => setting,
            Err(std::env::VarError::NotPresent) => {
                return refuse(RagError::input(format!("no engine is chosen: {choices}")));
            }
            Err(std::env::VarError::NotUnicode(_)) => {
                return refuse(RagError::input(format!(
                    "{ENGINE_VAR} is not UTF-8: {choices}"
                )));
            }
        };
        let key_env = match std::env::var(ENGINE_KEY_VAR) {
            Ok(name) => Some(name),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return refuse(RagError::input(format!("{ENGINE_KEY_VAR} is not UTF-8")));
            }
        };
        match setting.trim().split_once(':') {
            Some(("qdrant", base)) => Self::qdrant(base, key_env.as_deref(), tenant),
            Some(_) | None => refuse(RagError::input(format!(
                "{ENGINE_VAR} names no engine: {choices}"
            ))),
        }
    }

    /// The tenant whose shard this engine reads and writes.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_rag::Engine;
    /// let engine = Engine::qdrant("https://qdrant.example", None, "alice")?;
    /// assert_eq!(engine.tenant(), "alice");
    /// # Ok::<(), lgwks_rag::RagError>(())
    /// ```
    #[must_use]
    pub fn tenant(&self) -> &str {
        self.server.tenant()
    }
}

/// `tenant`, when it is 1 to 64 bytes of ASCII letters, digits, `-` and `_`:
/// it names a shard and travels in every request body.
fn checked_tenant(tenant: &str) -> Result<String, RagError> {
    let fits = !tenant.is_empty()
        && tenant.len() <= MAX_TENANT_BYTES
        && tenant
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if fits {
        Ok(tenant.to_owned())
    } else {
        refuse(RagError::input(
            "a tenant is 1 to 64 bytes of ASCII letters, digits, '-' and '_'",
        ))
    }
}

/// The host of `rest`, the part of a lowercased URL after its scheme, when
/// its authority is exactly a host and an optional port of digits.
fn host_of(rest: &str) -> Option<&str> {
    let authority = rest.split('/').next()?;
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']')?;
            match after.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None if after.is_empty() => (host, None),
                None => return None,
            }
        }
        None => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    match port {
        Some(port) if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) => None,
        Some(_) | None => Some(host),
    }
}

/// `url` without a trailing slash, when it is https, or plain http to
/// loopback, and holds no credentials, query, fragment or whitespace.
fn checked_base(url: &str) -> Result<String, RagError> {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
        || trimmed.contains(['@', '#', '?'])
    {
        return refuse(RagError::input(
            "an engine URL may not hold whitespace, credentials, a query or a fragment",
        ));
    }
    lgwks_std::http::validate_url(trimmed).map_err(RagError::input)?;
    let lower = trimmed.to_ascii_lowercase();
    let (rest, secure) = match lower.strip_prefix("https://") {
        Some(rest) => (rest, true),
        None => match lower.strip_prefix("http://") {
            Some(rest) => (rest, false),
            None => return refuse(RagError::input("an engine URL must be http or https")),
        },
    };
    match (secure, host_of(rest)) {
        (_, None | Some("")) => refuse(RagError::input("an engine URL needs a host")),
        (true, Some(_)) | (false, Some("127.0.0.1" | "localhost" | "::1")) => {
            Ok(trimmed.to_owned())
        }
        (false, Some(_)) => refuse(RagError::input(
            "plain http is allowed only to loopback; use https",
        )),
    }
}

/// The API key in environment variable `name`. An error names the variable,
/// never its value.
fn read_key(name: &str) -> Result<String, RagError> {
    let named = !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
    if !named {
        return refuse(RagError::input(
            "a key variable name is upper-case ASCII letters, digits and '_'",
        ));
    }
    let key = match std::env::var(name) {
        Ok(key) => key,
        Err(std::env::VarError::NotPresent) => {
            return refuse(RagError::input(format!("key variable {name} is not set")));
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            return refuse(RagError::input(format!("key variable {name} is not UTF-8")));
        }
    };
    if key.trim().is_empty() || key.contains(['\r', '\n']) {
        return refuse(RagError::input(format!(
            "key variable {name} is empty or malformed"
        )));
    }
    Ok(key)
}
