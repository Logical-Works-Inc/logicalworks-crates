//! The network by other ways than the two doors of the test above: a datagram, the
//! IPv6 loopback, and a command that listens. Each has its control outside a sandbox.
//! What becomes of a datagram sent to the internet is not asked: a test has no
//! listener there.

use std::net::{Ipv6Addr, UdpSocket};

use super::*;

/// The variable that names the address of the test's listener.
const LISTENER: &str = "LGWKS_SANDBOX_LISTENER";
/// What a command sends, and what a listening one answers.
const GREETING: &str = "greetings";

/// Play `part`, if it is one of this module.
pub(super) fn plays(part: &str) -> Result<bool, Failure> {
    match part {
        "sends a datagram" => {
            let to = std::env::var(LISTENER)?;
            let sent = UdpSocket::bind("127.0.0.1:0")
                .and_then(|socket| socket.send_to(GREETING.as_bytes(), to));
            say(format!("{sent:?}"))?;
        }
        "connects" => {
            let to: SocketAddr = std::env::var(LISTENER)?.parse()?;
            say(format!("{:?}", TcpStream::connect_timeout(&to, CONNECT)))?;
        }
        "listens" => match TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => {
                say(listener.local_addr()?)?;
                listener.accept()?.0.write_all(GREETING.as_bytes())?;
            }
            Err(error) => say(format!("{error:?}"))?,
        },
        _ => return Ok(false),
    }
    Ok(true)
}

/// `command` in `sandbox`, or in a job alone where `confined` is false.
fn started(
    command: &mut Command,
    sandbox: &Sandbox,
    confined: bool,
) -> Result<JobChild, LaunchError> {
    if confined {
        command.spawn_in_sandbox(sandbox)
    } else {
        command.spawn_in_job()
    }
}

/// The test's own last datagram ends the wait: a socket hands them out in the order
/// in which this machine delivered them.
#[test]
fn a_datagram_does_not_reach_this_machine() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let sandbox = Sandbox::new(&place.policy())?;
    for confined in [false, true] {
        let listener = UdpSocket::bind("127.0.0.1:0")?;
        listener.set_read_timeout(Some(CONNECT))?;
        let address = listener.local_addr()?;
        let mut command = place.plays("sends a datagram");
        command.env(LISTENER, address.to_string());
        let told = said(started(&mut command, &sandbox, confined)?)?;
        UdpSocket::bind("127.0.0.1:0")?.send_to(b"the last", address)?;
        let mut arrived = Vec::new();
        loop {
            let mut room = [0_u8; 64];
            let length = listener.recv(&mut room)?;
            let text = String::from_utf8_lossy(room.get(..length).unwrap_or_default()).into_owned();
            if text == "the last" {
                break;
            }
            arrived.push(text);
        }
        say(format!(
            "in a sandbox: {confined}: sent {told:?}, arrived {arrived:?}"
        ))?;
        let expected: &[&str] = if confined { &[] } else { &[GREETING] };
        assert_eq!(arrived, expected, "in a sandbox: {confined}, sent {told:?}");
    }
    Ok(())
}

#[test]
fn a_connection_over_ipv6_does_not_reach_this_machine() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let sandbox = Sandbox::new(&place.policy())?;
    for confined in [false, true] {
        let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0))?;
        let mut command = place.plays("connects");
        command.env(LISTENER, listener.local_addr()?.to_string());
        let told = said(started(&mut command, &sandbox, confined)?)?;
        say(format!("in a sandbox: {confined}: {told:?}"))?;
        let connected = told.iter().any(|line| line.starts_with("Ok"));
        assert_eq!(told.len(), 1, "it was tried once: {told:?}");
        assert_eq!(connected, !confined, "in a sandbox: {confined}: {told:?}");
    }
    Ok(())
}

/// The command may be refused its listener, or have one that nobody reaches.
#[test]
fn a_listening_command_is_not_reached_from_outside() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let sandbox = Sandbox::new(&place.policy())?;
    for confined in [false, true] {
        let mut child = started(&mut place.plays("listens"), &sandbox, confined)?;
        let mut output = lines_of(&mut child)?;
        let told = heard(&mut output)?.ok_or("it said nothing")?;
        let answer = told
            .parse()
            .map_err(io::Error::other)
            .and_then(|address| TcpStream::connect_timeout(&address, CONNECT))
            .and_then(|mut stream| {
                stream.set_read_timeout(Some(CONNECT))?;
                let mut text = String::new();
                stream.read_to_string(&mut text)?;
                Ok(text)
            });
        say(format!(
            "in a sandbox: {confined}: listens {told}, answered {answer:?}"
        ))?;
        let reached = answer.as_ref().is_ok_and(|text| text == GREETING);
        assert_eq!(
            reached, !confined,
            "in a sandbox: {confined}: listens {told}, answered {answer:?}"
        );
    }
    Ok(())
}
