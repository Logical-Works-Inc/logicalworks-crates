//! An agent's worktree under `.claude/worktrees/` is its own branch, landed by its
//! own pull request. Git must ignore it, or every agent run leaves the checkout dirty.

use std::process::Command;

#[test]
fn an_agent_worktree_never_dirties_the_checkout() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut command = Command::new("git");
    // A CI container mounts the checkout under another owner; git refuses it without this.
    command.current_dir(&root).args([
        "-c",
        "safe.directory=*",
        "check-ignore",
        "--no-index",
        "--quiet",
        ".claude/worktrees/agent-a1/Cargo.toml",
    ]);
    let output = crate::git_env::deaf(command).output()?;
    assert!(
        output.status.success(),
        "git does not ignore .claude/worktrees/ ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
