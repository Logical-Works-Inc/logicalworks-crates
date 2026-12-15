//! Plug in any JSON search API without code: a [`ProviderSpec`] says where to
//! send the query and where the results sit in the reply, and
//! [`HttpProvider`] runs it.
//!
//! API security is built in, not left to each spec: the endpoint must be HTTPS
//! (plain HTTP only to loopback, for a SearXNG on the same host), carry no
//! credentials in the URL, and the key is read once from an environment
//! variable the spec names, sent only as a header, and never printed. Replies
//! are read under a 2 MiB ceiling and a deadline, redirects are not followed,
//! and every result passes [`WebHit::new`] before anything stores it.

use std::fmt::Write as _;
use std::time::Duration;

use lgwks_std::http::{Options, RedirectPolicy};
use lgwks_std::json::Value;

use crate::error::{Kind, refuse};
use crate::{Provider, SearchError, WebHit};

/// Results read from one reply at most.
const MAX_RESULTS: usize = 50;

/// Bytes one reply may hold.
const MAX_REPLY_BYTES: usize = 2_097_152;

/// The longest spec name or field name accepted.
const MAX_NAME_BYTES: usize = 64;

/// How the query is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    /// As URL query parameters.
    Get,
    /// As a JSON object body.
    Post,
}

/// Where the API key goes: one request header, its value `prefix` + key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Auth {
    /// The header name, e.g. `Authorization`.
    header: String,
    /// Text before the key, e.g. `Bearer `.
    prefix: String,
    /// The environment variable holding the key.
    env: String,
}

/// A JSON search API described as data.
///
/// # Examples
///
/// ```
/// use lgwks_search::{HttpProvider, Provider, ProviderSpec};
/// let spec = ProviderSpec::searxng("http://127.0.0.1:8888")?;
/// let provider = HttpProvider::new(spec)?;
/// assert_eq!(provider.id(), "searxng");
/// # Ok::<(), lgwks_search::SearchError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProviderSpec {
    /// The provider's name, recorded with its results.
    id: String,
    /// The checked endpoint URL.
    endpoint: String,
    /// GET with query parameters, or POST with a JSON body.
    method: Method,
    /// The parameter or field the query goes in.
    query_field: String,
    /// The parameter or field the result count goes in, if the API takes one.
    count_field: Option<String>,
    /// Fixed parameters sent on every call, e.g. `format=json`.
    params: Vec<(String, String)>,
    /// The key header, if the API needs a key.
    auth: Option<Auth>,
    /// JSON Pointer (RFC 6901) to the result array in the reply.
    results: String,
    /// The title field of one result.
    title: String,
    /// The URL field of one result.
    url: String,
    /// The snippet field of one result; empty when the API has none.
    snippet: String,
}

impl ProviderSpec {
    /// A SearXNG instance at `base` (its JSON output format must be enabled).
    ///
    /// # Errors
    ///
    /// [`SearchError::Config`] when `base` is not HTTPS or loopback HTTP.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_search::{HttpProvider, Provider, ProviderSpec};
    /// let spec = ProviderSpec::searxng("http://127.0.0.1:8888")?;
    /// let provider = HttpProvider::new(spec)?;
    /// assert_eq!(provider.id(), "searxng");
    /// # Ok::<(), lgwks_search::SearchError>(())
    /// ```
    pub fn searxng(base: &str) -> Result<Self, SearchError> {
        Ok(Self {
            id: "searxng".to_owned(),
            endpoint: format!("{}/search", check_endpoint(base)?),
            method: Method::Get,
            query_field: "q".to_owned(),
            count_field: None,
            params: vec![("format".to_owned(), "json".to_owned())],
            auth: None,
            results: "/results".to_owned(),
            title: "title".to_owned(),
            url: "url".to_owned(),
            snippet: "content".to_owned(),
        })
    }

    /// The Brave Search web API shape at `endpoint`, its key in `key_env`.
    ///
    /// # Errors
    ///
    /// [`SearchError::Config`] for an unsafe endpoint or a malformed env name.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_search::{HttpProvider, ProviderSpec};
    /// # fn run() -> Result<(), lgwks_search::SearchError> {
    /// let spec = ProviderSpec::brave("https://search.example/res/v1/web/search", "BRAVE_KEY")?;
    /// // Reads BRAVE_KEY now, so a missing key fails here and not on the first search.
    /// let provider = HttpProvider::new(spec)?;
    /// # drop(provider); Ok(()) }
    /// ```
    pub fn brave(endpoint: &str, key_env: &str) -> Result<Self, SearchError> {
        Ok(Self {
            id: "brave".to_owned(),
            endpoint: check_endpoint(endpoint)?,
            method: Method::Get,
            query_field: "q".to_owned(),
            count_field: Some("count".to_owned()),
            params: Vec::new(),
            auth: Some(Auth {
                header: "X-Subscription-Token".to_owned(),
                prefix: String::new(),
                env: env_name(key_env)?,
            }),
            results: "/web/results".to_owned(),
            title: "title".to_owned(),
            url: "url".to_owned(),
            snippet: "description".to_owned(),
        })
    }

    /// Any provider, from JSON:
    ///
    /// ```json
    /// {"id": "acme", "endpoint": "https://api.acme.test/search", "method": "post",
    ///  "query_field": "query", "count_field": "count", "params": {"lang": "en"},
    ///  "auth": {"header": "Authorization", "prefix": "Bearer ", "env": "ACME_KEY"},
    ///  "results": "/data/items", "title": "name", "url": "link", "snippet": "text"}
    /// ```
    ///
    /// `method` (default `get`), `count_field`, `params`, `auth` and `snippet`
    /// are optional.
    ///
    /// # Errors
    ///
    /// [`SearchError::Config`] for malformed JSON, a missing field, an unsafe
    /// endpoint, or a header or env name outside its character set.
    pub fn from_json(text: &str) -> Result<Self, SearchError> {
        let root: Value = text.parse().map_err(Kind::Config.wrap())?;
        let field = |key: &str| -> Result<String, SearchError> {
            root.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    Kind::Config.of(format!("spec field `{key}` is missing or not text"))
                })
        };
        let optional = |key: &str| root.get(key).and_then(Value::as_str).map(str::to_owned);
        let method = match optional("method").as_deref() {
            None | Some("get" | "GET") => Method::Get,
            Some("post" | "POST") => Method::Post,
            Some(other) => {
                return refuse(Kind::Config.of(format!("method {other:?} is not get or post")));
            }
        };
        let mut params = Vec::new();
        if let Some(map) = root.get("params").and_then(Value::as_object) {
            for (key, value) in map.iter() {
                let text = value
                    .as_str()
                    .ok_or_else(|| Kind::Config.of(format!("param `{key}` is not text")))?;
                params.push((name(key)?, text.to_owned()));
            }
        }
        let auth = match root.get("auth") {
            None => None,
            Some(auth) => Some(auth_of(auth)?),
        };
        let results = field("results")?;
        if !results.is_empty() && !results.starts_with('/') {
            return refuse(Kind::Config.of("`results` must be a JSON Pointer such as /results"));
        }
        let id = name(&field("id")?)?;
        let endpoint = check_endpoint(&field("endpoint")?)?;
        let query_field = name(&field("query_field")?)?;
        let count_field = optional("count_field").map(|key| name(&key)).transpose()?;
        let title = name(&field("title")?)?;
        let url = name(&field("url")?)?;
        let snippet = match optional("snippet") {
            Some(key) => name(&key)?,
            None => String::new(),
        };
        Ok(Self {
            id,
            endpoint,
            method,
            query_field,
            count_field,
            params,
            auth,
            results,
            title,
            url,
            snippet,
        })
    }

    /// The valid results in one reply body, up to 50. A result whose URL is
    /// not plain http(s) is dropped, never stored.
    ///
    /// # Errors
    ///
    /// [`SearchError::Provider`] when the body is not JSON or has no result
    /// array where the spec points.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_search::ProviderSpec;
    /// let spec = ProviderSpec::searxng("http://127.0.0.1:8888")?;
    /// let body = br#"{"results": [{"title": "FTS5", "url": "https://sqlite.org/fts5.html", "content": "Full-text search."}]}"#;
    /// let hits = spec.extract(body)?;
    /// assert_eq!(hits.first().map(|hit| hit.url()), Some("https://sqlite.org/fts5.html"));
    /// # Ok::<(), lgwks_search::SearchError>(())
    /// ```
    pub fn extract(&self, body: &[u8]) -> Result<Vec<WebHit>, SearchError> {
        let root: Value = lgwks_std::json::from_slice(body).map_err(Kind::Provider.wrap())?;
        let list = pointer(&root, &self.results)
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Kind::Provider.of(format!("the reply has no result list at {}", self.results))
            })?;
        Ok(list
            .iter()
            .take(MAX_RESULTS)
            .filter_map(|item| self.hit(item))
            .collect())
    }

    /// One result item as a hit, or `None` (logged) when it is not one.
    fn hit(&self, item: &Value) -> Option<WebHit> {
        let text = |key: &str| item.get(key).and_then(Value::as_str);
        let made = match (text(&self.title), text(&self.url), text(&self.snippet)) {
            (Some(title), Some(url), Some(snippet)) => WebHit::new(title, url, snippet),
            // A snippet is optional in every search API; a hit without one is still a hit.
            (Some(title), Some(url), None) => WebHit::new(title, url, ""),
            (None, _, _) | (_, None, _) => Err(Kind::Provider.of("the result has no title or url")),
        };
        match made {
            Ok(hit) => Some(hit),
            Err(error) => {
                lgwks_std::trace::debug!(%error, provider = %self.id, "dropping a result");
                None
            }
        }
    }
}

/// The `auth` member of a JSON spec.
fn auth_of(auth: &Value) -> Result<Auth, SearchError> {
    let part = |key: &str| auth.get(key).and_then(Value::as_str);
    let header = part("header").ok_or_else(|| Kind::Config.of("auth.header is missing"))?;
    let env = part("env").ok_or_else(|| Kind::Config.of("auth.env is missing"))?;
    let prefix = match part("prefix") {
        Some(prefix) if !prefix.contains(['\r', '\n']) => prefix.to_owned(),
        Some(_) => return refuse(Kind::Config.of("auth.prefix may not hold a line break")),
        None => String::new(),
    };
    Ok(Auth {
        header: header_name(header)?,
        prefix,
        env: env_name(env)?,
    })
}

/// Runs any [`ProviderSpec`] over HTTPS.
///
/// # Examples
///
/// ```
/// use lgwks_search::{HttpProvider, Provider, ProviderSpec};
/// let spec = ProviderSpec::searxng("http://127.0.0.1:8888")?;
/// let provider = HttpProvider::new(spec)?;
/// assert_eq!(provider.id(), "searxng");
/// # Ok::<(), lgwks_search::SearchError>(())
/// ```
pub struct HttpProvider {
    /// What to call and how to read it.
    spec: ProviderSpec,
    /// The key, read once at construction; never printed.
    key: Option<String>,
}

impl std::fmt::Debug for HttpProvider {
    /// The provider's name, never its key.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpProvider")
            .field("id", &self.spec.id)
            .field("keyed", &self.key.is_some())
            .finish_non_exhaustive()
    }
}

impl HttpProvider {
    /// A provider for `spec`, reading its key now so a missing one fails here
    /// rather than on the first search.
    ///
    /// # Errors
    ///
    /// [`SearchError::Config`] when the spec names a key variable that is
    /// unset, empty, or holds a line break.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_search::{HttpProvider, Provider, ProviderSpec};
    /// let spec = ProviderSpec::searxng("http://127.0.0.1:8888")?;
    /// let provider = HttpProvider::new(spec)?;
    /// assert_eq!(provider.id(), "searxng");
    /// # Ok::<(), lgwks_search::SearchError>(())
    /// ```
    pub fn new(spec: ProviderSpec) -> Result<Self, SearchError> {
        let key = match spec.auth {
            None => None,
            Some(ref auth) => Some(read_key(&auth.env)?),
        };
        Ok(Self { spec, key })
    }

    /// The fields one call sends: (name, value, whether the value is text).
    fn fields<'call>(
        &'call self,
        query: &'call str,
        count: &'call str,
    ) -> Vec<(&'call str, &'call str, bool)> {
        let mut fields = vec![(self.spec.query_field.as_str(), query, true)];
        if let Some(ref field) = self.spec.count_field {
            fields.push((field.as_str(), count, false));
        }
        fields.extend(
            self.spec
                .params
                .iter()
                .map(|pair| (pair.0.as_str(), pair.1.as_str(), true)),
        );
        fields
    }
}

impl Provider for HttpProvider {
    fn id(&self) -> &str {
        &self.spec.id
    }

    fn search(&self, query: &str, count: usize) -> Result<Vec<WebHit>, SearchError> {
        let count = count.clamp(1, MAX_RESULTS).to_string();
        let mut options = Options::default()
            .user_agent("lgwks_search")
            .timeout(Duration::from_secs(10))
            .deadline(Duration::from_secs(20))
            .max_body_bytes(MAX_REPLY_BYTES)
            .redirect_policy(RedirectPolicy::NoFollow)
            .header("accept", "application/json");
        if let (Some(auth), Some(key)) = (self.spec.auth.as_ref(), self.key.as_ref()) {
            options = options.header(auth.header.clone(), format!("{}{key}", auth.prefix));
        }
        let fields = self.fields(query, &count);
        let response = match self.spec.method {
            Method::Get => {
                let mut url = self.spec.endpoint.clone();
                let mut joiner = if url.contains('?') { '&' } else { '?' };
                for &(key, value, _text) in &fields {
                    url.push(joiner);
                    form(&mut url, key)?;
                    url.push('=');
                    form(&mut url, value)?;
                    joiner = '&';
                }
                lgwks_std::http::get_with(&url, &options)
            }
            Method::Post => {
                let body = json_object(&fields)?;
                lgwks_std::http::post_with(
                    &self.spec.endpoint,
                    "application/json",
                    body.as_bytes(),
                    &options,
                )
            }
        }
        .map_err(Kind::Provider.wrap())?;
        match response.status() {
            200..=299 => self.spec.extract(response.body()),
            401 | 403 => Err(Kind::Config.of(format!(
                "{} refused the key ({})",
                self.spec.id,
                response.status()
            ))),
            status => Err(Kind::Provider.of(format!("{} answered {status}", self.spec.id))),
        }
    }
}

/// The API key in environment variable `env`, read once; never printed.
pub(crate) fn read_key(env: &str) -> Result<String, SearchError> {
    let env = env_name(env)?;
    // Only the variable's name reaches an error: std's NotUnicode message
    // quotes the value itself.
    let key = match std::env::var(&env) {
        Ok(key) => key,
        Err(std::env::VarError::NotPresent) => {
            return refuse(Kind::Config.of(format!("key variable {env} is not set")));
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            return refuse(Kind::Config.of(format!("key variable {env} is not UTF-8")));
        }
    };
    if key.trim().is_empty() || key.contains(['\r', '\n']) {
        return refuse(Kind::Config.of(format!("key variable {env} is empty or malformed")));
    }
    Ok(key)
}

/// `url` checked as a provider endpoint and trimmed of a trailing slash:
/// HTTPS, or HTTP only to loopback, with no credentials or fragment.
pub(crate) fn check_endpoint(url: &str) -> Result<String, SearchError> {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
        || trimmed.contains(['@', '#'])
    {
        return refuse(
            Kind::Config.of("an endpoint may not hold whitespace, credentials or a fragment"),
        );
    }
    lgwks_std::http::validate_url(trimmed).map_err(Kind::Config.wrap())?;
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("https://") {
        return match host(rest) {
            Some(name) if !name.is_empty() => Ok(trimmed.to_owned()),
            Some(_) | None => Err(Kind::Config.of("an endpoint needs a host")),
        };
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return refuse(Kind::Config.of("an endpoint must be https"));
    };
    match host(rest) {
        Some("127.0.0.1" | "localhost" | "[::1]") => Ok(trimmed.to_owned()),
        Some(_) | None => Err(Kind::Config.of("plain http is allowed only to loopback; use https")),
    }
}

/// The host of the part of a URL after its scheme, without its port.
fn host(rest: &str) -> Option<&str> {
    let authority = rest.split(['/', '?']).next()?;
    if authority.starts_with('[') {
        return authority.split_inclusive(']').next();
    }
    authority.split(':').next()
}

/// The value under an RFC 6901 JSON Pointer.
pub(crate) fn pointer<'doc>(root: &'doc Value, path: &str) -> Option<&'doc Value> {
    path.split('/').skip(1).try_fold(root, |node, raw| {
        let token = raw.replace("~1", "/").replace("~0", "~");
        let Value::Array(ref items) = *node else {
            return node.get(token.as_str());
        };
        match token.parse::<usize>() {
            Ok(index) => items.get(index),
            Err(error) => {
                lgwks_std::trace::debug!(%error, %token, "pointer: not an array index");
                None
            }
        }
    })
}

/// A JSON object of `fields`; the flag marks a text value, else a number.
fn json_object(fields: &[(&str, &str, bool)]) -> Result<String, SearchError> {
    let mut members = Vec::with_capacity(fields.len());
    for &(key, value, text) in fields {
        let key = lgwks_std::json::to_string(key).map_err(Kind::Config.wrap())?;
        let value = if text {
            lgwks_std::json::to_string(value).map_err(Kind::Config.wrap())?
        } else {
            value.to_owned()
        };
        members.push(format!("{key}:{value}"));
    }
    Ok(format!("{{{}}}", members.join(",")))
}

/// Append `text` to `out` form-urlencoded (WHATWG URL,
/// application/x-www-form-urlencoded).
fn form(out: &mut String, text: &str) -> Result<(), SearchError> {
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            other => write!(out, "%{other:02X}").map_err(Kind::Input.wrap())?,
        }
    }
    Ok(())
}

/// `text` checked as a spec or field name: 1 to 64 bytes of `[A-Za-z0-9_.-]`.
pub(crate) fn name(text: &str) -> Result<String, SearchError> {
    let valid = !text.is_empty()
        && text.len() <= MAX_NAME_BYTES
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'));
    if valid {
        Ok(text.to_owned())
    } else {
        Err(Kind::Config.of(format!(
            "{text:?} is not a 1-64 character [A-Za-z0-9_.-] name"
        )))
    }
}

/// `text` checked as an HTTP header name a spec may set.
fn header_name(text: &str) -> Result<String, SearchError> {
    let checked = name(text)?;
    // Framing and hop-by-hop fields (RFC 9110 sections 7.6.1 and 8.6, RFC 9112
    // section 6) could smuggle a second request or reroute the call; the ones
    // the client sends itself would be duplicated, and a key in Accept or
    // User-Agent lands in every access log. Proven against a captured request.
    let reserved = [
        "host",
        "accept",
        "accept-encoding",
        "user-agent",
        "content-length",
        "content-type",
        "transfer-encoding",
        "te",
        "trailer",
        "connection",
        "keep-alive",
        "upgrade",
        "expect",
        "proxy-authorization",
        "proxy-authenticate",
        "proxy-connection",
        "cookie",
    ];
    if reserved
        .iter()
        .any(|word| checked.eq_ignore_ascii_case(word))
    {
        return refuse(Kind::Config.of(format!("header {checked} is reserved")));
    }
    Ok(checked)
}

/// `text` checked as an environment variable name: `[A-Z0-9_]`, not empty.
fn env_name(text: &str) -> Result<String, SearchError> {
    let valid = !text.is_empty()
        && text.len() <= MAX_NAME_BYTES
        && text
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_');
    if valid {
        Ok(text.to_owned())
    } else {
        Err(Kind::Config.of(format!("{text:?} is not an [A-Z0-9_] variable name")))
    }
}
