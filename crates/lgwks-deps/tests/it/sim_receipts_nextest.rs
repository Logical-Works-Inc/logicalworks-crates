//! `acceptance-receipts` running the named tests itself, through the shipped
//! binary and a fake `cargo` first on `PATH`.
//!
//! The fools are the stream and the host: nextest prints banners, half lines and
//! events of other kinds between the real ones; cargo dies, or says nothing, or
//! floods its stderr; and a second test binary reports a test of the same name
//! as the one a row names.

use std::error::Error;

use crate::receipts_rig::path_with;
use crate::receipts_rig::{BINARY_MAP, Rig, event, fake_cargo};

type TestResult = Result<(), Box<dyn Error>>;

/// Story: nextest runs, and the named binary's test never reports while another
/// binary's same-named test does (a `libtest-json-plus` name carries the binary
/// before the `$`), alone or beside a failing one in either order; the row is
/// not satisfied by the other binary, and a library test (`pkg$name`) still is.
#[test]
fn sim_receipts_a_same_named_test_of_another_binary_answers_for_no_row_nextest() -> TestResult {
    let lib = event("lgwks_runtime$kernel::lib_t03", "ok");
    let other_ok = event("lgwks_runtime::other$a::one_t01", "ok");
    let it_failed = event("lgwks_runtime::it$a::one_t01", "failed");
    let missing = "named tests not passing: 1\n  T01::it::a::one_t01 was not run\n";
    let failed = "named tests not passing: 1\n  T01::it::a::one_t01=failed\n";
    let stories = [
        (
            "only the other binary ran it",
            vec![other_ok.clone(), lib.clone()],
            missing,
        ),
        (
            "other passes, then it fails",
            vec![other_ok.clone(), it_failed.clone(), lib.clone()],
            failed,
        ),
        (
            "it fails, then other passes",
            vec![it_failed, other_ok, lib],
            failed,
        ),
    ];
    for (story, lines, wanted) in stories {
        let rig = Rig::new("binary-nextest", BINARY_MAP)?;
        let fake = fake_cargo(&rig, &lines.join("\n"), "", "exit 100")?;
        let path = path_with(&fake)?;
        let args = rig.common("rev-binary-run", None);
        let done = rig.exec(&args, &[], Some(&path))?;
        assert_eq!(done.code, Some(1), "{story}: {}", done.both());
        assert_eq!(done.err, wanted, "{story}");
    }
    Ok(())
}
