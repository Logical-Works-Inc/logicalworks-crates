//! Which route a request's verb and path name. The edge that answers and the
//! observer that reports ask this one table, so they name the same route.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::Method;

/// An app's paths and the verbs each one takes.
#[derive(Debug, Default)]
pub(super) struct Routes(BTreeMap<Arc<str>, Verbs>);

/// The verbs of one path. A path no route has is not in the table, so there is
/// no state for "none".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verbs {
    /// A `GET` route, which answers `HEAD` too.
    Get,
    /// A `POST` route.
    Post,
    /// One of each.
    Both,
}

/// What a request's verb and path name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found<'table> {
    /// The route on this method, at this registered path.
    Route(Method, &'table Arc<str>),
    /// The path has routes and none takes the verb: its `Allow` list
    /// (RFC 9110 section 10.2.1).
    OtherVerb(&'static str),
    /// No route has the path.
    Nowhere,
}

impl Routes {
    /// Add the route on `method` at `path`.
    pub(super) fn add(&mut self, method: Method, path: &str) {
        let own = Verbs::of(method);
        self.0
            .entry(Arc::from(path))
            .and_modify(|verbs| {
                if *verbs != own {
                    *verbs = Verbs::Both;
                }
            })
            .or_insert(own);
    }

    /// What `verb`, as the request line spells it, names at `path`. `HEAD` names
    /// the `GET` route (RFC 9110 section 9.3.2).
    pub(super) fn find(&self, verb: &str, path: &str) -> Found<'_> {
        let Some((template, verbs)) = self.0.get_key_value(path) else {
            return Found::Nowhere;
        };
        let method = if verb == "HEAD" {
            Some(Method::GET)
        } else {
            Method::parse(verb)
        };
        match method {
            Some(method) if verbs.take(method) => Found::Route(method, template),
            Some(_) | None => Found::OtherVerb(verbs.allow()),
        }
    }
}

impl Verbs {
    /// `method` alone.
    fn of(method: Method) -> Self {
        match method {
            Method::GET => Self::Get,
            Method::POST => Self::Post,
        }
    }

    /// Whether a route here is on `method`.
    fn take(self, method: Method) -> bool {
        self == Self::Both || self == Self::of(method)
    }

    /// The `Allow` list.
    fn allow(self) -> &'static str {
        match self {
            Self::Get => "GET,HEAD",
            Self::Post => "POST",
            Self::Both => "GET,HEAD,POST",
        }
    }
}
