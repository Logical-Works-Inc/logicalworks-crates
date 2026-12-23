//! What axum's router promises a client, held for an [`App`] over a real socket.
//!
//! Source: axum's own tests at c59208c86fded335cd85e388030ad59347b0e5ae, in
//! `axum/src/routing/tests/mod.rs`, `axum/src/routing/tests/get_to_head.rs` and
//! `axum/src/routing/method_routing.rs`. Each test names the ones it ports. A
//! path here has the tenant prefix an app adds, and a client that writes its own
//! bytes stands in for axum's `TestClient`.
//!
//! The ported tests are under axum's licence:
//!
//! Copyright (c) 2019 axum Contributors
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in
//! all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use lgwks_runtime::app::{App, EdgeLimits, Effect, Method};
use lgwks_runtime::clock::Clock;

use super::app::{Client, JourneyFailed, serve_app};

/// What every test here returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// `app` with a route on `method` `path` that answers `200` and `says`.
fn says(app: App<()>, method: Method, path: &str, says: &'static str) -> App<()> {
    app.route(method, path, move |_: &mut (), (): ()| {
        vec![Effect::reply(200, says.as_bytes().to_vec())]
    })
}

/// The status of `method` `path` with no body, and its `Allow` list.
fn allowed(
    client: Client,
    method: &str,
    path: &str,
) -> Result<(u16, Option<String>), JourneyFailed> {
    let answer = client.send(method, path, b"")?;
    Ok((answer.status, answer.header("allow")))
}

/// Ports `wrong_method_handler`, `sets_allow_header` and
/// `different_methods_added_in_different_routes`: RFC 9110 section 15.5.6 makes
/// `Allow` part of every `405`, and an unknown path is `404` whatever the verb.
#[test]
fn a_wrong_method_is_refused_with_the_ones_the_path_takes() -> Outcome {
    let app = says(App::new("methods"), Method::GET, "/", "GET");
    let app = says(app, Method::POST, "/", "POST");
    let app = says(app, Method::POST, "/write", "wrote");
    let app = says(app, Method::GET, "/read", "read");
    serve_app(app, |client| {
        client.answers("GET", "/t/acme/", b"", 200, "GET")?;
        client.answers("POST", "/t/acme/", b"", 200, "POST")?;
        for (method, path, allow) in [
            ("PATCH", "/t/acme/", "GET,HEAD,POST"),
            ("GET", "/t/acme/write", "POST"),
            ("HEAD", "/t/acme/write", "POST"),
            ("POST", "/t/acme/read", "GET,HEAD"),
            ("get", "/t/acme/read", "GET,HEAD"),
        ] {
            let found = allowed(client, method, path)?;
            assert_eq!(found, (405, Some(allow.to_owned())), "{method} {path}");
        }
        for method in ["GET", "HEAD", "POST", "PATCH", "OPTIONS"] {
            let found = allowed(client, method, "/t/acme/bar")?;
            assert_eq!(found, (404, None), "{method} on a path no route has");
        }
        Ok(())
    })
}

/// Ports `get_handles_head`, `get_accepts_head` and
/// `head_content_length_through_hyper_server`: a `HEAD` runs the `GET` route and
/// answers its status and length, and no byte of its body.
#[test]
fn a_head_answers_the_get_route_without_its_body() -> Outcome {
    let app = says(App::new("heads"), Method::GET, "/", "foo");
    serve_app(app, |client| {
        let answer = client.send("HEAD", "/t/acme/", b"")?;
        assert_eq!(answer.status, 200, "{}", answer.head);
        assert_eq!(answer.header("content-length").as_deref(), Some("3"));
        assert_eq!(answer.body, "", "a HEAD answer has no body");
        Ok(())
    })
}

/// Ports `not_found_for_extra_trailing_slash`,
/// `not_found_for_missing_trailing_slash` and `with_and_without_trailing_slash`:
/// `/foo` and `/foo/` are two paths.
#[test]
fn a_trailing_slash_makes_another_path() -> Outcome {
    let app = says(App::new("slashes"), Method::GET, "/foo", "without");
    let app = says(app, Method::GET, "/bar/", "alone");
    let app = says(app, Method::GET, "/both", "without");
    let app = says(app, Method::GET, "/both/", "with");
    serve_app(app, |client| {
        let missing = "no such route";
        client.answers("GET", "/t/acme/foo", b"", 200, "without")?;
        client.answers("GET", "/t/acme/foo/", b"", 404, missing)?;
        client.answers("GET", "/t/acme/bar/", b"", 200, "alone")?;
        client.answers("GET", "/t/acme/bar", b"", 404, missing)?;
        client.answers("GET", "/t/acme/both", b"", 200, "without")?;
        client.answers("GET", "/t/acme/both/", b"", 200, "with")
    })
}

/// Ports `limited_body_with_streaming_body`: a chunked body names no length, so
/// the ceiling holds on the bytes that arrive.
#[test]
fn a_chunked_body_past_the_ceiling_is_413() -> Outcome {
    let limits = EdgeLimits::new().body_bytes(4);
    let app = says(App::new("chunks"), Method::POST, "/", "read").limits(limits, Clock::wall());
    serve_app(app, |client| {
        let chunked = |chunks: &str| {
            client.write(
                format!(
                    "POST /t/acme/ HTTP/1.1\r\nhost: app\r\nconnection: close\r\n\
                     transfer-encoding: chunked\r\n\r\n{chunks}0\r\n\r\n"
                )
                .as_bytes(),
            )
        };
        assert_eq!(chunked("4\r\nnull\r\n")?.status, 200, "at the ceiling");
        assert_eq!(chunked("4\r\nnull\r\n1\r\n \r\n")?.status, 413, "past it");
        Ok(())
    })
}

/// The head of a `POST` whose body the client declares to hold `length` bytes,
/// and never sends.
fn declared(length: usize) -> String {
    format!(
        "POST /t/acme/ HTTP/1.1\r\nhost: app\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n"
    )
}

/// Ports `limited_body_with_content_length` and `body_limited_by_default`: the
/// declared length alone is refused, so no byte past the ceiling is waited for.
#[test]
fn a_body_declared_past_the_ceiling_is_refused_unread() -> Outcome {
    let app = says(App::new("default"), Method::POST, "/", "read");
    serve_app(app, |client| {
        let past = declared(1_024 * 1_024 + 1);
        assert_eq!(client.write(past.as_bytes())?.status, 413, "the default");
        Ok(())
    })?;
    let limits = EdgeLimits::new().body_bytes(4);
    let app = says(App::new("small"), Method::POST, "/", "read").limits(limits, Clock::wall());
    serve_app(app, |client| {
        client.answers("POST", "/t/acme/", b"null", 200, "read")?;
        assert_eq!(client.write(declared(5).as_bytes())?.status, 413, "its own");
        Ok(())
    })
}

/// axum answers a body it could not read `400` (`FailedToBufferBody`) and keeps
/// `413` for one past the limit, so a client learns which of the two to mend.
#[test]
fn a_body_that_breaks_off_is_not_called_too_large() -> Outcome {
    let app = says(App::new("broken"), Method::POST, "/", "read");
    serve_app(app, |client| {
        let broken = b"POST /t/acme/ HTTP/1.1\r\nhost: app\r\nconnection: close\r\n\
            transfer-encoding: chunked\r\n\r\nnot a size\r\n";
        let answer = client.write(broken)?;
        assert_eq!(answer.status, 400, "{}", answer.head);
        assert_eq!(answer.body, "the body could not be read");
        Ok(())
    })
}
