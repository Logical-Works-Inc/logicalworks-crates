//! `http`'s PUT tests, beside the fixtures in the parent module.

use super::*;

/// A PUT reaches the server as a PUT, with its content type, and its reply is
/// read like any other: Qdrant creates a collection or a shard key this way.
#[test]
fn a_put_sends_its_verb_body_and_content_type() -> Result<(), Box<dyn std::error::Error>> {
    let reply = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned();
    let (port, server) = serve_recording(vec![reply])?;
    let response = put_with(
        &format!("http://127.0.0.1:{port}/collections/notes"),
        "application/json",
        b"{\"shard_number\":1}",
        &quiet(),
    )?;
    assert_eq!(response.status, 200);
    assert_eq!(response.text()?, "ok");
    let heads = join_server(server)?;
    let head = heads.first().ok_or("the server saw no request")?;
    assert!(head.starts_with("put /collections/notes "), "{head}");
    assert!(head.contains("content-type: application/json"), "{head}");
    Ok(())
}

/// No redirect of a PUT is followed: a 303 would turn it into a GET the caller
/// never asked for, and a 307 would replay its body at a target the caller
/// never named. It is refused without a second request.
#[test]
fn a_redirected_put_is_refused_without_a_second_request() -> Result<(), Box<dyn std::error::Error>>
{
    for status in ["302 Found", "303 See Other", "307 Temporary Redirect"] {
        let (port, server) = serve_recording(vec![redirect_reply(status, "/again")])?;
        let result = put_with(
            &format!("http://127.0.0.1:{port}/collections/notes"),
            "application/json",
            b"{}",
            &quiet(),
        );
        assert!(
            matches!(
                result,
                Err(Error::Failure {
                    stage: FailureStage::Redirect,
                    kind: FailureKind::Transport,
                    ..
                })
            ),
            "{status}: {result:?}"
        );
        assert_eq!(join_server(server)?.len(), 1, "{status}: one request only");
    }
    Ok(())
}
