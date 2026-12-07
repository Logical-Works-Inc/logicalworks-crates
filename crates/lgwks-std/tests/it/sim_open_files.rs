//! ADR 0111 through the public API (#1199): the descriptor raise is
//! idempotent and never lowers the limit a server sizes its cap from.

#[test]
/// A second raise settles where the first did, and the limit in force is at
/// least the 256 descriptors every edge keeps in reserve.
fn sim_open_files_raise_is_idempotent() -> std::io::Result<()> {
    let first = lgwks_std::process::raise_open_files()?;
    let second = lgwks_std::process::raise_open_files()?;
    assert_eq!(first, second, "a second raise moved the limit");
    assert!(first >= 256, "the soft limit {first} leaves no reserve");
    Ok(())
}
