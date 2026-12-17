//! An agent's worktree under `.claude/worktrees/` is its own branch, landed by its
//! own pull request. Git must ignore it, or every agent run leaves the checkout dirty.

use std::process::Command;

#[test]
fn an_agent_worktree_never_dirties_the_checkout() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut command = Command::new("git");
    command.current_dir(&root).args([
        "check-ignore",
        "--no-index",
        "--quiet",
        ".claude/worktrees/agent-a1/Cargo.toml",
    ]);
    let status = crate::git_env::deaf(command).status()?;
    assert!(status.success(), "git does not ignore .claude/worktrees/");
    Ok(())
}
