//! `acceptance-receipts` reading JUnit shards, through the shipped binary.
//!
//! The fools are the reports: garbled in each of ten ways, cut off by a full
//! disk at every byte, forged by a test that prints markup, named with entities
//! and look-alike letters, and shared by two test binaries that reuse a name.
//! Each journey asserts the exit code, the exact words, and that a refusal left
//! no receipt row, no export and the spec's bytes as they were.

use std::error::Error;

use crate::receipts_rig::{BINARY_MAP, FAILED, IT, MAP, Rig, case, doc};

type TestResult = Result<(), Box<dyn Error>>;

/// Story: a garbled report states a test's time as `NaN`, `inf`, `1e999` or a
/// negative number, and the parser calls each of them a number; a receipt must
/// not record "0.0 seconds" in the database and print `wall=NaNs` for a time no
/// test could have taken. Each is refused like the word `soon` is.
#[test]
fn sim_receipts_a_time_that_is_no_duration_is_refused_not_recorded() -> TestResult {
    for time in ["NaN", "inf", "-inf", "1e999", "-3", "-0.5"] {
        let body = format!(
            "<testsuites><testsuite><testcase classname=\"{IT}\" name=\"a::one_t01\" time=\"{time}\"/></testsuite></testsuites>"
        );
        let rig = Rig::new("bad-time", MAP)?;
        let shard = rig.shard("shard-1.xml", body.as_bytes())?;
        let mut args = rig.junit("rev-time", &[&shard]);
        args.extend(rig.table_and_export());
        let done = rig.exec(&args, &[], None)?;
        let why = format!("time {time:?} must be refused: {}", done.both());
        assert_eq!(done.code, Some(2), "{why}");
        assert!(!done.out.contains("NaN"), "{why}");
        rig.assert_untouched(time)?;
    }
    Ok(())
}

/// Story: the map names `it::a::one_t01`, the `it` file loses that test, and a
/// test of the same name lives on in another binary; its pass must not stand in
/// for the row, because the row names one binary. The library's own test, whose
/// binary id is the package, still answers for its row.
#[test]
fn sim_receipts_a_same_named_test_of_another_binary_answers_for_no_row_junit() -> TestResult {
    let rig = Rig::new("binary-junit", BINARY_MAP)?;
    let shard = rig.shard(
        "shard.xml",
        doc(&[
            case("lgwks_runtime::other", "a::one_t01", ""),
            case("lgwks_runtime", "kernel::lib_t03", ""),
        ])
        .as_bytes(),
    )?;
    let done = rig.exec(&rig.junit("rev-binary", &[&shard]), &[], None)?;
    assert_eq!(done.code, Some(1), "{}", done.both());
    assert_eq!(
        done.err, "named tests not passing: 1\n  T01::it::a::one_t01 was not run\n",
        "only the row whose binary never ran its test is red"
    );
    done.must_say(&done.out, "tests_passed=1/2");
    Ok(())
}

/// Story: the same name in two binaries of one report, the `it` one failing and
/// the other passing, in either order; a failure is never hidden by a later or
/// an earlier pass of a different test.
#[test]
fn sim_receipts_a_failure_is_not_hidden_by_a_same_named_pass_in_either_order() -> TestResult {
    let (it, other) = ("lgwks_runtime::it", "lgwks_runtime::other");
    for (story, first, second) in [
        ("fail then pass", (it, FAILED), (other, "")),
        ("pass then fail", (other, ""), (it, FAILED)),
    ] {
        let rig = Rig::new("binary-order", BINARY_MAP)?;
        let shard = rig.shard(
            "shard.xml",
            doc(&[
                case(first.0, "a::one_t01", first.1),
                case(second.0, "a::one_t01", second.1),
                case("lgwks_runtime", "kernel::lib_t03", ""),
            ])
            .as_bytes(),
        )?;
        let done = rig.exec(&rig.junit("rev-order", &[&shard]), &[], None)?;
        assert_eq!(done.code, Some(1), "{story}: {}", done.both());
        assert_eq!(
            done.err, "named tests not passing: 1\n  T01::it::a::one_t01=failed\n",
            "{story}"
        );
    }
    Ok(())
}
