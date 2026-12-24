//! The live system. `confined` needs a Windows with the sandbox and fails on one
//! without; the test here says which of the two this host is. Not under Miri.

use super::*;
use crate::process::SandboxPolicy;

/// What a command in a sandbox reaches, and what is left of it.
mod confined;

/// The variable by which a run says that its host has no sandbox.
const HOST: &str = "LGWKS_SANDBOX_HOST";

/// A host is taken to have the sandbox unless the run says `lacks`. Either way a
/// host that turns out to be the other kind fails here, so no run passes because
/// nothing was asked.
#[test]
fn the_host_has_the_sandbox_or_refuses_by_type() -> Outcome {
    let lacks = match std::env::var(HOST).as_deref() {
        Ok("lacks") => true,
        Err(&std::env::VarError::NotPresent) => false,
        other => return Err(format!("{HOST} is {other:?}, not `lacks` or unset").into()),
    };
    let folder = tempfile::tempdir()?;
    let made = Sandbox::new(&SandboxPolicy::for_tree(
        folder.path().join("tree"),
        folder.path().join("scratch"),
    ));
    let answers = [Sandbox::support(), made.map(drop)];
    for answer in answers {
        if lacks {
            let Err(refusal @ SandboxError::Unavailable { .. }) = answer else {
                return Err(format!("this host lacks no sandbox: {answer:?}").into());
            };
            assert!(
                refusal.to_string().contains("26100.9278"),
                "the refusal names the update: {refusal}"
            );
            assert_eq!(
                io::Error::from(refusal).kind(),
                io::ErrorKind::Unsupported,
                "and reads as unsupported"
            );
        } else {
            answer?;
        }
    }
    Ok(())
}
