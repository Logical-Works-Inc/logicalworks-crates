//! The `lgwks-bench-async` command line, driven as a person or an agent drives it:
//! the built binary, its arguments, its exit code, its words on stderr, and what
//! it leaves in the working directory.
//!
//! The promises: a switch or number the rig does not understand is refused by
//! name before anything runs or is written; the first bad argument in order is the
//! one named; the modes keep their precedence whatever order they are typed in; the
//! seeded model replays bit for bit; and a record the rig writes is a record a
//! reader can parse. Every run happens in a scratch directory of its own, which
//! the test removes.

mod common;

use std::ffi::OsString;

use common::{Cwd, Run, argv, run, slurp, text};

/// What a test fails with.
type TestResult = Result<(), String>;

/// A seeded stream of small numbers (MINSTD), for choosing mutations.
struct Pick(u64);

impl Pick {
    /// A count below `bound`, which must not be zero.
    fn below(&mut self, bound: usize) -> Result<usize, String> {
        self.0 = self
            .0
            .wrapping_mul(48_271)
            .checked_rem(2_147_483_647)
            .ok_or("no modulus")?;
        if self.0 == 0 {
            self.0 = 1;
        }
        let wide = u64::try_from(bound).map_err(text)?;
        usize::try_from(self.0.checked_rem(wide).ok_or("an empty draw")?).map_err(text)
    }
}

/// Every switch the rig takes.
const SWITCHES: [&str; 11] = [
    "alloc-report",
    "mutant-check",
    "tiers",
    "matrix",
    "saturation",
    "refusal",
    "inflight",
    "overload",
    "alloc-attribution",
    "sim-open-loop",
    "flood-split",
];

/// Every flag that takes a number, with the words its refusal uses.
const VALUED: [(&str, &str); 12] = [
    ("rounds", "rounds must be a number"),
    ("window", "window must be a number of seconds"),
    ("tier", "tier must be a number"),
    ("knee", "knee must be an offered rate"),
    ("baseline-seconds", "baseline-seconds must be a number"),
    ("overload-seconds", "overload-seconds must be a number"),
    ("recovery-seconds", "recovery-seconds must be a number"),
    ("body-micros", "body-micros must be a number"),
    ("cpu-rounds", "cpu-rounds must be a number"),
    ("capacity-target", "capacity-target must be a rate"),
    ("bound", "bound must be a number"),
    ("workers", "workers must be a number"),
];

/// Whether `name` is a switch or a valued flag of the rig.
fn is_known(name: &str) -> bool {
    SWITCHES.contains(&name)
        || VALUED.iter().any(|&(flag, _)| flag == name)
        || name == "json"
        || name == "body-kind"
}

/// A near miss of `name`: one letter lost, two swapped, one doubled, a capital, a
/// look-alike letter, a stray mark after it.
fn near_miss(name: &str, pick: &mut Pick) -> Result<String, String> {
    let letters: Vec<char> = name.chars().collect();
    let at = pick.below(letters.len())?;
    let letter = *letters.get(at).ok_or("no letter")?;
    let mut changed = letters.clone();
    match pick.below(7)? {
        0 => {
            changed = letters
                .iter()
                .enumerate()
                .filter(|&(index, _)| index != at)
                .map(|(_, kept)| *kept)
                .collect();
        }
        1 => {
            let next = at.saturating_add(1).min(letters.len().saturating_sub(1));
            changed.swap(at, next);
        }
        2 => changed.insert(at, letter),
        3 => {
            if let Some(slot) = changed.get_mut(at) {
                *slot = letter.to_ascii_uppercase();
            }
        }
        4 => changed.push('\u{200b}'),
        5 => changed.push(' '),
        _ => {
            if let Some(slot) = changed.get_mut(at) {
                *slot = if letter == 'i' { '\u{131}' } else { '_' };
            }
        }
    }
    Ok(changed.into_iter().collect())
}

/// A switch or a flag the rig does not have is refused by its own spelling, with
/// exit code 1, nothing on stdout, nothing written, and before the host is even
/// announced: a mistyped switch must never run the default suite and report
/// numbers for a run nobody asked for.
#[test]
fn sim_a_near_miss_of_every_switch_is_refused_by_name_before_anything_runs() -> TestResult {
    let mut pick = Pick(0xC11_0001);
    let names: Vec<&str> = SWITCHES
        .iter()
        .copied()
        .chain(VALUED.iter().map(|&(flag, _)| flag))
        .chain(["json", "body-kind"])
        .collect();
    let mut tried = 0_usize;
    for round in 0..90_usize {
        let name = *names.get(pick.below(names.len())?).ok_or("no flag")?;
        let miss = near_miss(name, &mut pick)?;
        if is_known(&miss) || miss.is_empty() {
            continue;
        }
        let spelled = if SWITCHES.contains(&name) {
            format!("--{miss}")
        } else {
            format!("--{miss}=5")
        };
        let dir = Cwd::fresh("miss")?;
        let record = dir.file("record.json");
        let args = vec![
            OsString::from(&spelled),
            OsString::from(format!("--json={}", record.display())),
        ];
        let outcome = run(&dir, &args)?;
        tried = tried.saturating_add(1);
        let wanted = format!("Error: unknown flag --{}", spelled.trim_start_matches("--"));
        assert_eq!(
            outcome.last_line(),
            wanted.trim_end(),
            "round {round}: {spelled:?} was not refused by its own spelling\n{}",
            outcome.stderr
        );
        assert_eq!(
            outcome.code,
            Some(1),
            "round {round}: {spelled:?} exit code"
        );
        assert!(
            outcome.stdout.is_empty(),
            "round {round}: {spelled:?} wrote to stdout"
        );
        assert!(
            !outcome.stderr.contains("host cores") && !outcome.stderr.contains("workers_source"),
            "round {round}: {spelled:?} was refused only after the run began"
        );
        assert_eq!(
            dir.names()?,
            Vec::<String>::new(),
            "round {round}: {spelled:?} wrote a file"
        );
    }
    assert!(
        tried >= 40,
        "only {tried} near misses were tried: the generator is broken"
    );
    Ok(())
}

/// A switch typed with the wrong dashes is the one near miss that is not a flag at
/// all: an em dash from a chat window, a single hyphen, a bare word. None of them
/// may quietly run the default suite and print numbers.
#[test]
fn sim_a_switch_typed_with_the_wrong_dashes_does_not_quietly_run_the_default_suite() -> TestResult {
    for spelled in [
        "\u{2014}sim-open-loop",
        "\u{2013}sim-open-loop",
        "-sim-open-loop",
        "sim-open-loop",
        "\u{2212}\u{2212}sim-open-loop",
    ] {
        let dir = Cwd::fresh("dash")?;
        let outcome = run(&dir, &argv(&["--rounds=1", spelled]))?;
        assert!(
            outcome.code != Some(0),
            "{spelled:?} ran the default suite and exited 0, printing numbers for a run nobody asked for:\n{}",
            outcome.messages().join("\n")
        );
        assert_eq!(dir.names()?, Vec::<String>::new(), "{spelled:?} left files");
    }
    Ok(())
}

/// The first refusal in argument order is the one named, and the CPU-rounds rule
/// is judged only after every argument has been read: so the order of two good
/// arguments never matters, the last `--body-kind` wins, and `--cpu-rounds=0` is
/// not rounds at all.
#[test]
fn sim_the_first_bad_argument_in_order_is_named_and_cpu_rounds_wait_for_the_kind() -> TestResult {
    let cpu_refusal =
        "Error: --cpu-rounds needs --body-kind=cpu: timer bodies park, they burn no rounds";
    let rounds_refusal = "Error: rounds must be a number: invalid digit found in string";
    let cases: [(&[&str], Option<&str>); 12] = [
        (
            &["--bogus", "--rounds=x"],
            Some("Error: unknown flag --bogus"),
        ),
        (&["--rounds=x", "--bogus"], Some(rounds_refusal)),
        (
            &["--cpu-rounds=5", "--bogus"],
            Some("Error: unknown flag --bogus"),
        ),
        (&["--cpu-rounds=5", "--rounds=x"], Some(rounds_refusal)),
        (&["--cpu-rounds=5"], Some(cpu_refusal)),
        (
            &["--body-kind=cpu", "--cpu-rounds=5", "--body-kind=timer"],
            Some(cpu_refusal),
        ),
        (
            &["--cpu-rounds=00005", "--body-kind=timer"],
            Some(cpu_refusal),
        ),
        (&["--sim-open-loop", "--cpu-rounds=0"], None),
        (
            &["--sim-open-loop", "--cpu-rounds=5", "--body-kind=cpu"],
            None,
        ),
        (
            &["--sim-open-loop", "--body-kind=cpu", "--cpu-rounds=5"],
            None,
        ),
        (&["--sim-open-loop", "--body-kind=cpu"], None),
        (
            &["--sim-open-loop", "--body-kind=timer", "--cpu-rounds=0"],
            None,
        ),
    ];
    for (args, refusal) in cases {
        let dir = Cwd::fresh("order")?;
        let outcome = run(&dir, &argv(args))?;
        match refusal {
            Some(line) => {
                assert_eq!(outcome.last_line(), line, "{args:?}");
                assert_eq!(outcome.code, Some(1), "{args:?}");
                assert!(
                    !outcome.stderr.contains("host cores"),
                    "{args:?} ran before refusing"
                );
            }
            None => {
                assert_eq!(outcome.code, Some(0), "{args:?}: {}", outcome.stderr);
                assert!(
                    outcome.stderr.contains("seeded open-loop simulation"),
                    "{args:?} did not run the model"
                );
            }
        }
        assert!(outcome.stdout.is_empty(), "{args:?} wrote to stdout");
        assert_eq!(dir.names()?, Vec::<String>::new(), "{args:?} left files");
    }
    Ok(())
}

/// Every numeric flag refuses what a paste, a locale or a typo hands it, in its
/// own words and with the parse failure's reason: empty, signed, fractional,
/// fullwidth and Arabic-Indic digits, separators, a trailing newline or
/// zero-width space, and a count one past the largest.
#[test]
fn sim_a_number_that_is_not_a_number_is_refused_in_the_flags_own_words() -> TestResult {
    let garbage: [(&str, &str); 17] = [
        ("", "cannot parse integer from empty string"),
        ("x", "invalid digit found in string"),
        ("-1", "invalid digit found in string"),
        ("-", "invalid digit found in string"),
        ("+", "invalid digit found in string"),
        ("1.5", "invalid digit found in string"),
        ("1e3", "invalid digit found in string"),
        ("0x10", "invalid digit found in string"),
        ("1_000", "invalid digit found in string"),
        (" 1", "invalid digit found in string"),
        ("1 ", "invalid digit found in string"),
        ("5\n", "invalid digit found in string"),
        ("5\u{200b}", "invalid digit found in string"),
        ("\u{FF11}\u{FF12}", "invalid digit found in string"),
        ("\u{663}", "invalid digit found in string"),
        (
            "18446744073709551616",
            "number too large to fit in target type",
        ),
        (
            "99999999999999999999999999999",
            "number too large to fit in target type",
        ),
    ];
    let mut pick = Pick(0xC11_0002);
    for (flag, words) in VALUED {
        for (value, reason) in garbage {
            // A seeded other argument after it never changes which is named.
            let after = match pick.below(3)? {
                0 => "--bogus",
                1 => "--tier=y",
                _ => "--sim-open-loop",
            };
            let dir = Cwd::fresh("number")?;
            let outcome = run(&dir, &argv(&[&format!("--{flag}={value}"), after]))?;
            assert_eq!(
                outcome.last_line(),
                format!("Error: {words}: {reason}"),
                "--{flag}={value:?}"
            );
            assert_eq!(outcome.code, Some(1), "--{flag}={value:?}");
            assert!(
                outcome.stdout.is_empty(),
                "--{flag}={value:?} wrote to stdout"
            );
            assert!(
                !outcome.stderr.contains("host cores"),
                "--{flag}={value:?} ran first"
            );
            assert_eq!(
                dir.names()?,
                Vec::<String>::new(),
                "--{flag}={value:?} left files"
            );
        }
    }
    // A kind that is not one of the two is refused, case and stray bytes included.
    for kind in ["", "CPU", "Timer", "cpu ", "cpu\u{200b}", "gpu", "cpu\n"] {
        let dir = Cwd::fresh("kind")?;
        let outcome = run(&dir, &argv(&[&format!("--body-kind={kind}")]))?;
        assert!(
            outcome
                .last_line()
                .starts_with("Error: body-kind must be timer or cpu, not "),
            "--body-kind={kind:?}: {}",
            outcome.last_line()
        );
        assert_eq!(outcome.code, Some(1), "--body-kind={kind:?}");
        assert_eq!(dir.names()?, Vec::<String>::new());
    }
    Ok(())
}

/// The largest number every valued flag accepts reads cleanly: parsing never
/// wraps, and the flags a mode does not use are accepted and ignored by it.
#[test]
fn sim_the_largest_number_every_flag_takes_parses_and_the_model_ignores_it() -> TestResult {
    let dir = Cwd::fresh("max")?;
    let mut args = vec![
        OsString::from("--sim-open-loop"),
        OsString::from("--body-kind=cpu"),
    ];
    for (flag, _) in VALUED {
        args.push(OsString::from(format!("--{flag}=18446744073709551615")));
    }
    args.push(OsString::from(format!(
        "--json={}",
        dir.file("unused.json").display()
    )));
    let outcome = run(&dir, &args)?;
    assert_eq!(outcome.code, Some(0), "{}", outcome.stderr);
    assert!(
        outcome.stderr.contains("workers=18446744073709551615"),
        "the workers flag was lost"
    );
    assert!(
        outcome.stderr.contains("workers_source=\"named\""),
        "a named worker count was reported as discovered"
    );
    assert_eq!(
        dir.names()?,
        Vec::<String>::new(),
        "the model wrote a record"
    );
    Ok(())
}

/// An argument that is not valid UTF-8 (a file name pasted from a legacy system,
/// an agent's byte soup) is a refusal like any other bad argument, not a panic.
#[cfg(unix)]
#[test]
fn sim_an_argument_that_is_not_utf8_is_refused_and_does_not_panic() -> TestResult {
    use std::os::unix::ffi::OsStringExt;
    for bytes in [
        vec![0xff_u8],
        b"--rounds=\xff".to_vec(),
        b"--json=\xc3\x28".to_vec(),
    ] {
        let dir = Cwd::fresh("bytes")?;
        let outcome = run(&dir, &[OsString::from_vec(bytes.clone())])?;
        assert!(
            !outcome.stderr.contains("panicked"),
            "{bytes:?} panicked the rig instead of refusing it:\n{}",
            outcome.stderr
        );
        assert_eq!(outcome.code, Some(1), "{bytes:?}: a refusal exits 1");
        assert!(outcome.stdout.is_empty(), "{bytes:?} wrote to stdout");
        assert_eq!(dir.names()?, Vec::<String>::new(), "{bytes:?} left files");
    }
    Ok(())
}

/// One row of the model's table.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// The seed, as printed.
    seed: String,
    /// The in-flight bound.
    bound: u64,
    /// The world's name.
    world: String,
    /// The offered rate.
    offered: u64,
    /// Arrivals admitted.
    admitted: u64,
    /// Arrivals refused.
    refused: u64,
    /// Median latency from the intended start, microseconds.
    p50_intended: f64,
    /// 99th percentile from the intended start.
    p99_intended: f64,
    /// 99th percentile from the actual start.
    p99_actual: f64,
    /// The trace hash, as printed.
    hash: String,
}

/// The model's table rows from a run's log, in order.
fn rows(outcome: &Run) -> Result<Vec<Row>, String> {
    let mut table = Vec::new();
    for message in outcome.messages() {
        if !message.starts_with("0x") {
            continue;
        }
        let cells: Vec<&str> = message.split("  ").collect();
        let &[
            seed,
            bound,
            world,
            offered,
            admitted,
            refused,
            p50,
            p99,
            actual,
            hash,
        ] = cells.as_slice()
        else {
            let refusal = format!("a row with {} cells: {message:?}", cells.len());
            lgwks_std::trace::debug!(refusal, "rows: a model row that does not read");
            return Err(refusal);
        };
        let bound = bound.parse().map_err(text)?;
        let offered = offered.parse().map_err(text)?;
        let admitted = admitted.parse().map_err(text)?;
        let refused = refused.parse().map_err(text)?;
        let p50_intended = p50.parse().map_err(text)?;
        let p99_intended = p99.parse().map_err(text)?;
        let p99_actual = actual.parse().map_err(text)?;
        table.push(Row {
            seed: seed.to_owned(),
            bound,
            world: world.to_owned(),
            offered,
            admitted,
            refused,
            p50_intended,
            p99_intended,
            p99_actual,
            hash: hash.to_owned(),
        });
    }
    Ok(table)
}

/// The seeded open-loop model, run as a reader runs it: twenty-seven worlds, each
/// replayed, the same table every time, the offered rates derived from the bound,
/// every arrival either admitted or refused, the refusal door the only one that
/// refuses, the intended-start latency never below the actual-start one, and a
/// distinct trace hash for every world.
#[test]
fn sim_the_seeded_open_loop_model_prints_one_table_every_time() -> TestResult {
    let first_dir = Cwd::fresh("sim-a")?;
    let second_dir = Cwd::fresh("sim-b")?;
    let first = run(&first_dir, &argv(&["--sim-open-loop"]))?;
    let second = run(&second_dir, &argv(&["--sim-open-loop"]))?;
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    assert!(first.stdout.is_empty(), "the model wrote to stdout");
    let table = rows(&first)?;
    assert_eq!(table, rows(&second)?, "two runs printed different tables");
    assert_eq!(table.len(), 27, "three seeds, three bounds, three worlds");
    assert_eq!(
        first
            .last_line()
            .split_once(": ")
            .map(|(_, rest)| rest.trim().to_owned()),
        Some(
            "every seeded world replayed to the same trace hash; the p99-intended and \
             p99-actual columns are the coordinated-omission gap, measured on one world read \
             two ways"
                .to_owned()
        )
    );
    let mut hashes = std::collections::BTreeSet::new();
    let mut at = table.iter();
    for seed in ["0x1", "0x5eed000000000001", "0xdeadbeef00000001"] {
        for bound in [1_u64, 4, 64] {
            for (world, rate_per_permit) in [
                ("quiet", 20_000_u64),
                ("past the knee", 1_000_000),
                ("refusal door", 1_000_000),
            ] {
                let row = at.next().ok_or("the table ended early")?;
                let label = format!("{seed} bound {bound} {world}");
                assert_eq!(
                    (row.seed.as_str(), row.bound, row.world.as_str()),
                    (seed, bound, world)
                );
                assert_eq!(
                    row.offered,
                    bound.saturating_mul(rate_per_permit),
                    "{label}: offered rate"
                );
                assert_eq!(
                    row.admitted.saturating_add(row.refused),
                    bound.saturating_mul(8),
                    "{label}: every arrival is admitted or refused"
                );
                if world == "refusal door" {
                    assert!(row.refused > 0 && row.admitted >= bound, "{label}: {row:?}");
                } else {
                    assert_eq!(row.refused, 0, "{label}: a door that waits refused someone");
                }
                assert!(
                    row.p50_intended <= row.p99_intended
                        && row.p99_actual <= row.p99_intended + 0.05,
                    "{label}: the percentiles are out of order: {row:?}"
                );
                assert!(
                    row.hash.len() == 18
                        && row.hash.starts_with("0x")
                        && row
                            .hash
                            .chars()
                            .skip(2)
                            .all(|digit| digit.is_ascii_hexdigit()),
                    "{label}: the trace hash is not 16 hex digits: {:?}",
                    row.hash
                );
                assert!(
                    hashes.insert(row.hash.clone()),
                    "{label}: two worlds share a trace hash"
                );
            }
        }
    }
    assert_eq!(
        first_dir.names()?,
        Vec::<String>::new(),
        "the model left files"
    );
    Ok(())
}

/// Every other mode named beside the model is beaten by it, in any order, and
/// nothing else runs or is written: the same table, no record, no measurement.
#[test]
fn sim_the_model_beats_every_slower_mode_named_beside_it() -> TestResult {
    let alone_dir = Cwd::fresh("alone")?;
    let alone = rows(&run(&alone_dir, &argv(&["--sim-open-loop"]))?)?;
    let others = [
        "--saturation",
        "--refusal",
        "--inflight",
        "--overload",
        "--alloc-attribution",
        "--matrix",
        "--mutant-check",
        "--tiers",
        "--alloc-report",
    ];
    let mut pick = Pick(0xC11_0003);
    for round in 0..6_usize {
        let mut args: Vec<OsString> = argv(&["--rounds=3", "--window=9", "--tier=100"]);
        let at = pick.below(others.len().saturating_add(1))?;
        for (index, other) in others.iter().enumerate() {
            if index == at {
                args.push(OsString::from("--sim-open-loop"));
            }
            if pick.below(4)? != 0 {
                args.push(OsString::from(*other));
            }
        }
        if at >= others.len() {
            args.push(OsString::from("--sim-open-loop"));
        }
        let dir = Cwd::fresh("beside")?;
        args.push(OsString::from(format!(
            "--json={}",
            dir.file("record.json").display()
        )));
        let outcome = run(&dir, &args)?;
        assert_eq!(
            outcome.code,
            Some(0),
            "round {round} {args:?}: {}",
            outcome.stderr
        );
        assert_eq!(
            rows(&outcome)?,
            alone,
            "round {round} {args:?}: the table differs from the model alone"
        );
        assert!(
            !outcome.stderr.contains("wrote "),
            "round {round} {args:?}: another mode wrote its record"
        );
        assert_eq!(dir.names()?, Vec::<String>::new(), "round {round} {args:?}");
    }
    // The flood split is the one mode that outranks the model.
    let dir = Cwd::fresh("flood")?;
    let outcome = run(
        &dir,
        &argv(&["--sim-open-loop", "--flood-split", "--rounds=1"]),
    )?;
    assert_eq!(outcome.code, Some(0), "{}", outcome.stderr);
    assert!(
        outcome.stderr.contains("flood split"),
        "the flood split did not run"
    );
    assert!(
        !outcome.stderr.contains("seeded open-loop simulation"),
        "the model ran beside the flood split"
    );
    Ok(())
}

/// Of the quick modes, the in-flight tiers outrank the negative control, which
/// outranks the ladder, in any order they are typed; the one that wins is the one
/// that writes, and a loser writes nothing.
#[test]
fn sim_the_quicker_modes_keep_their_precedence_in_any_order() -> TestResult {
    let orders: [(&[&str], &str, bool); 6] = [
        (&["--inflight", "--mutant-check"], "in-flight tiers", true),
        (&["--mutant-check", "--inflight"], "in-flight tiers", true),
        (&["--inflight", "--tiers"], "in-flight tiers", true),
        (&["--tiers", "--inflight"], "in-flight tiers", true),
        (
            &["--mutant-check", "--tiers"],
            "refused, as required",
            false,
        ),
        (
            &["--tiers", "--mutant-check"],
            "refused, as required",
            false,
        ),
    ];
    for (switches, marker, writes) in orders {
        let dir = Cwd::fresh("precedence")?;
        let record = dir.file("record.json");
        let mut args = argv(switches);
        args.push(OsString::from("--tier=100"));
        args.push(OsString::from(format!("--json={}", record.display())));
        let outcome = run(&dir, &args)?;
        assert_eq!(outcome.code, Some(0), "{switches:?}: {}", outcome.stderr);
        assert!(
            outcome.stderr.contains(marker),
            "{switches:?} did not run the mode with {marker:?}"
        );
        assert!(
            !outcome.stderr.contains("ladder"),
            "{switches:?}: the ladder ran beside a higher mode"
        );
        let want: Vec<String> = if writes {
            vec!["record.json".to_owned()]
        } else {
            Vec::new()
        };
        assert_eq!(dir.names()?, want, "{switches:?}: what was written");
        if writes {
            let written = slurp(&record)?;
            assert!(
                written.starts_with("{\"tool\":\"lgwks-bench-async-inflight\""),
                "{written}"
            );
            assert_eq!(
                written.matches("\"tier\":100,").count(),
                2,
                "one tier on both sides: {written}"
            );
            for side in ["facade", "baseline"] {
                assert!(
                    written.contains(&format!(
                        "\"tier\":100,\"side\":\"{side}\",\"reached\":100,\"ceiling\":100,\"placed\":100,\"completed\":100,\"aborted\":0,\"work_units\":100,"
                    )),
                    "the {side} row did not reach, place and complete its 100: {written}"
                );
            }
        }
    }
    Ok(())
}
