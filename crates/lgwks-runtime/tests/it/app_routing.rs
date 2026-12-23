//! What axum's router promises a client, held for an [`App`] over a real socket.
//!
//! Source: axum's own tests at c59208c86fded335cd85e388030ad59347b0e5ae, in
//! `axum/src/routing/tests/mod.rs`, `axum/src/routing/tests/get_to_head.rs`,
//! `axum/src/routing/method_routing.rs` and `axum/src/json.rs`. Each test names the ones it ports. A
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
use lgwks_std::json::Value;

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
                     content-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n\
                     {chunks}0\r\n\r\n"
                )
                .as_bytes(),
            )
        };
        assert_eq!(chunked("4\r\nnull\r\n")?.status, 200, "at the ceiling");
        assert_eq!(chunked("4\r\nnull\r\n1\r\n \r\n")?.status, 413, "past it");
        Ok(())
    })
}

/// Ports `limited_body_with_content_length`: a body that fills the ceiling is
/// read, and one a byte longer is refused.
#[test]
fn a_body_a_byte_past_the_ceiling_is_too_large() -> Outcome {
    let limits = EdgeLimits::new().body_bytes(4);
    let app = says(App::new("small"), Method::POST, "/", "read").limits(limits, Clock::wall());
    serve_app(app, |client| {
        client.answers("POST", "/t/acme/", b"null", 200, "read")?;
        let over = "the body is over the edge's ceiling";
        client.answers("POST", "/t/acme/", b"null ", 413, over)
    })
}

/// `body` posted to `/` under each of `types`, one `content-type` line a value.
fn typed(client: Client, types: &[&str], body: &str) -> Result<(u16, String), JourneyFailed> {
    let lines: String = types
        .iter()
        .map(|kind| format!("content-type: {kind}\r\n"))
        .collect();
    let length = body.len();
    let answer = client.write(
        format!(
            "POST /t/acme/ HTTP/1.1\r\nhost: app\r\nconnection: close\r\n{lines}\
             content-length: {length}\r\n\r\n{body}"
        )
        .as_bytes(),
    )?;
    Ok((answer.status, answer.body))
}

/// Ports `consume_body_to_json_requires_json_content_type` and
/// `json_content_types`. The refused types a browser sends across sites with no
/// preflight are the CORS-safelisted ones of the Fetch standard (CWE-352).
#[test]
fn a_body_that_is_not_declared_json_is_415() -> Outcome {
    let count = |posted: &mut u64, _: Value| {
        *posted = posted.saturating_add(1);
        vec![Effect::reply(200, posted.to_string().into_bytes())]
    };
    let app = App::new("typed")
        .state::<u64>()
        .route(Method::POST, "/", count);
    serve_app(app, |client| {
        let json = [
            "application/json",
            "application/json; charset=utf-8",
            "application/json;charset=utf-8",
            "application/cloudevents+json",
            "Application/JSON",
        ];
        for (kind, count) in json.iter().zip(1_u64..) {
            let found = typed(client, &[kind], "{}")?;
            assert_eq!(found, (200, count.to_string()), "{kind}");
        }
        let other: [&[&str]; 10] = [
            &[],
            &[""],
            &["text/json"],
            &["text/plain"],
            &["text/plain; application/json"],
            &["application/x-www-form-urlencoded"],
            &["multipart/form-data; boundary=application/json"],
            &["application/jsonp"],
            &["application/+json"],
            &["text/plain", "application/json"],
        ];
        let undeclared = "send this body as application/json".to_owned();
        for kinds in other {
            let found = typed(client, kinds, "{}")?;
            assert_eq!(found, (415, undeclared.clone()), "{kinds:?}");
        }
        let empty = typed(client, &[], "")?;
        assert_eq!(empty, (200, "6".to_owned()), "an empty body is null");
        Ok(())
    })
}

/// Ports `extra_chars_after_valid_json_syntax`: a body is one JSON value, so a
/// second one behind it is refused and never dropped in silence.
#[test]
fn bytes_after_the_json_value_are_refused() -> Outcome {
    let app = App::new("one").route(Method::POST, "/", |_: &mut (), _: Value| {
        vec![Effect::reply(200, b"read".to_vec())]
    });
    serve_app(app, |client| {
        let undecoded = "the body does not decode as this route's input";
        client.answers("POST", "/t/acme/", b"{} \n", 200, "read")?;
        client.answers("POST", "/t/acme/", b"{} baz ", 400, undecoded)?;
        client.answers("POST", "/t/acme/", b"{}{}", 400, undecoded)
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
