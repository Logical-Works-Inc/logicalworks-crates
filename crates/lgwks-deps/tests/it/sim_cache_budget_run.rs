//! The cache pruner's budget, run the way a runner runs it.
//!
//! Source: `.github/workflows/cache-budget.yml` keeps the repository's Actions cache inside
//! `BUDGET_BYTES`. The job's token is refused the read of the repository's cap, so the number
//! in the file is the budget that holds; at 9 GiB every push deleted the workspace builds main
//! had just saved (run 51296348838), and the Director set it to 29 GiB of a 30 GB cap
//! (2026-12-23, "Keep it at 30."). Its observers are the Director reading a run's log, every
//! pull request that restores what main saved, and an attacker who can write a cache entry
//! under any key from a pull request. The step's script is extracted from the committed
//! workflow and executed under bash with a `gh` that serves a model of the repository's cache,
//! so the promise is held and not the script's spelling.

use std::fs;
use std::process::Command;

use crate::cache_budget_world::{
    BUDGET, BUDGET_FILE, Entry, GIB, Run, Scene, Stamp, budget_said, ensure_code, ensure_said,
    ensure_untouched, env_value, gib, prune, read, set_of, stage_gh, tool_dir,
};
use crate::lock_fixture::Scratch;
use crate::replay::refuse;
use crate::workflow_text::Verdict;

/// The cap in MiB the usage line prints.
const CAP_MIB: u64 = 30_720;

#[test]
fn sim_the_budget_is_29_gib_and_the_usage_line_prints_the_cap_it_sits_one_gib_under() -> Verdict {
    // The Director reads two numbers in two files: the budget the pruner holds and the cap the
    // run summary prints. One edit of either (a 9 GiB left behind, a 30720 typed as 30270) leaves
    // them disagreeing while every check stays green; they must stay one GiB apart, and the
    // summary line must print the use against that cap in whole MiB, rounded down.
    let budget = env_value(&read(BUDGET_FILE)?, "BUDGET_BYTES")?;
    if budget != BUDGET.to_string() {
        return refuse(format!(
            "BUDGET_BYTES is {budget}, the Director's number is {BUDGET}"
        ));
    }
    let ci = read(".github/workflows/ci.yml")?;
    let Some(line) = ci
        .lines()
        .find(|row| row.contains("actions/cache/usage"))
        .map(str::trim)
    else {
        return refuse("ci.yml prints no cache usage line");
    };
    let shown = line
        .rsplit_once(" of ")
        .and_then(|(_, tail)| tail.split('"').next())
        .and_then(|number| number.parse::<u64>().ok());
    if shown != Some(CAP_MIB) || CAP_MIB.saturating_sub(1024).saturating_mul(1_048_576) != BUDGET {
        return refuse(format!(
            "the usage line prints {shown:?} MiB as the cap; the budget is not one GiB under it"
        ));
    }
    // Run the line itself against a repository holding the budget, a byte short of a MiB over
    // it, one byte short of a MiB, and nothing.
    for (bytes, count, said) in [
        (BUDGET, 9, "cache: 9 entries, 29696 MiB of 30720"),
        (
            BUDGET.saturating_add(1_048_575),
            2,
            "cache: 2 entries, 29696 MiB of 30720",
        ),
        (0, 0, "cache: 0 entries, 0 MiB of 30720"),
        (1_048_575, 1, "cache: 1 entries, 0 MiB of 30720"),
    ] {
        let dir = Scratch::new("cache-usage")?;
        let (bin, state) = (dir.path().join("bin"), dir.path().join("state"));
        stage_gh(&bin)?;
        fs::create_dir_all(&state)?;
        fs::write(
            state.join("usage.json"),
            format!("{{\"active_caches_count\":{count},\"active_caches_size_in_bytes\":{bytes}}}"),
        )?;
        let output = Command::new(tool_dir("bash")?.join("bash"))
            .arg("-e")
            .arg("-c")
            .arg(line)
            .env_clear()
            .env(
                "PATH",
                format!("{}:{}", bin.display(), tool_dir("jq")?.display()),
            )
            .env("GITHUB_REPOSITORY", "o/r")
            .env("GH_TOKEN", "ghs_unused")
            .env("FAKE_STATE", &state)
            .output()?;
        let out = String::from_utf8_lossy(&output.stdout);
        if output.status.code() != Some(0) || out.trim_end() != said {
            return refuse(format!(
                "the usage line printed {out:?} ({:?}), not {said:?}",
                output.status.code()
            ));
        }
    }
    Ok(())
}

/// One story of the pruner, told through the committed step.
fn story_a_set_the_old_9_gib_budget_shed_stays_whole_when_the_cap_read_is_refused() -> Verdict {
    // The job's token is refused the cap read, as on run 51296348838, and main just saved 13 GiB
    // of builds and layers. At the old budget every push deleted the workspace layers it had just
    // made; now the run notes the fallback budget, deletes nothing, asks for nothing but reads,
    // and leaves the cache as it found it.
    let scene = Scene::calm(set_of(13, 0));
    let seen = prune("budget-old-nine", &scene)?;
    ensure_code(&seen, 0, "13 GiB under a refused cap read")?;
    ensure_untouched(&seen, "13 GiB under a refused cap read")?;
    ensure_said(
        &seen,
        &format!("::notice::the cache cap could not be read; the budget stays {BUDGET} bytes"),
        "the fallback",
    )?;
    ensure_said(
        &seen,
        &format!("cache: {} bytes in 5 entries, budget {BUDGET}", gib(13)),
        "the total",
    )?;
    if seen.stdout.contains("deleted") || seen.stdout.contains("::error::") || !seen.clean {
        return refuse(format!(
            "the quiet run said more than it did:\n{}",
            seen.stdout
        ));
    }
    if seen.stdout.contains(&scene.token) || seen.stderr.contains(&scene.token) {
        return refuse("the token reached the log");
    }
    Ok(())
}

/// One story of the pruner, told through the committed step.
fn story_the_29_gib_budget_holds_to_the_byte_and_the_layers_are_shed_oldest_first() -> Verdict {
    // A set of exactly 29 GiB fits; one byte more sheds exactly one layer, the oldest, and the
    // other layer and every dependency build main touched stay. With no layer left to shed the
    // run goes red naming the byte budget and the entries that fill it, largest first.
    let fits = prune("budget-edge-fits", &Scene::calm(set_of(29, 0)))?;
    ensure_code(&fits, 0, "exactly 29 GiB")?;
    ensure_untouched(&fits, "exactly 29 GiB")?;
    ensure_said(&fits, &format!("budget {BUDGET}"), "exactly 29 GiB")?;

    let over = prune("budget-edge-over", &Scene::calm(set_of(29, 1)))?;
    ensure_code(&over, 0, "29 GiB and a byte, with layers")?;
    if over.deleted != [4] {
        return refuse(format!(
            "one byte over shed {:?}; the promise is only the oldest layer, id 4",
            over.deleted
        ));
    }
    ensure_said(
        &over,
        &format!("deleted the workspace layer v0-ws-linux-sha1 ({GIB} bytes) to hold the budget"),
        "the shed",
    )?;

    let mut bare = set_of(31, 1);
    bare.truncate(3);
    let held: u64 = bare.iter().map(|entry| entry.size).sum();
    let red = prune("budget-edge-red", &Scene::calm(bare))?;
    ensure_code(&red, 1, "29 GiB and a byte, no layer left")?;
    ensure_untouched(&red, "no layer left to shed")?;
    ensure_said(
        &red,
        &format!(
            "::error::the current set holds {held} bytes, past the {BUDGET}-byte budget (ADR 0041); the largest entries:"
        ),
        "the refusal",
    )?;
    let sizes: Vec<u64> = red
        .stdout
        .lines()
        .skip_while(|line| !line.contains("the largest entries"))
        .skip(1)
        .filter_map(|line| line.split('\t').next()?.parse().ok())
        .collect();
    if sizes.len() != 3 || sizes.windows(2).any(|pair| pair.first() < pair.get(1)) {
        return refuse(format!(
            "the entries are not listed largest first: {sizes:?}"
        ));
    }
    Ok(())
}

/// One story of the pruner, told through the committed step.
fn story_a_readable_cap_of_30_and_the_unreadable_fallback_hold_the_same_budget() -> Verdict {
    // On the day GitHub lets the token read the cap, the budget must not move: a 30 GB cap
    // reads as 29 GiB, the number the fallback holds, so a set one byte over it sheds the same
    // layer either way, and a cap of 10 (the old plan) holds 9 GiB, not the fallback.
    for (cap, budget) in [
        (None, 29),
        (Some("30"), 29),
        (Some("10"), 9),
        (Some("31"), 30),
        (Some("2"), 1),
        (Some("100000"), 99_999),
    ] {
        let mut scene = Scene::calm(set_of(8, 0));
        scene.cap = cap.map(str::to_owned);
        let seen = prune("budget-cap-reads", &scene)?;
        let said = budget_said(&seen);
        if said != Some(gib(budget)) {
            return refuse(format!(
                "cap {cap:?}: the run held {said:?}, not {budget} GiB:\n{}",
                seen.stdout
            ));
        }
        let noticed = seen.stdout.contains("the cache cap could not be read");
        if noticed != cap.is_none() {
            return refuse(format!("cap {cap:?}: the fallback notice is {noticed}"));
        }
    }
    // The same story at the edge: 30 reads as exactly the fallback.
    for cap in [None, Some("30")] {
        let mut scene = Scene::calm(set_of(29, 1));
        scene.cap = cap.map(str::to_owned);
        let seen = prune("budget-cap-edge", &scene)?;
        if seen.deleted != [4] || seen.code != Some(0) {
            return refuse(format!("cap {cap:?}: {:?} {:?}", seen.code, seen.deleted));
        }
    }
    Ok(())
}

/// One story of the pruner, told through the committed step.
fn story_a_cap_the_api_garbles_never_wraps_the_budget_and_falls_back_to_29_gib() -> Verdict {
    // The cap read is a number from the network. A reply with a sign, a decimal point, an
    // exponent, a hex prefix, a second line, a carriage return, a unit, seven digits, a number
    // too big for a shell integer, or a cap no plan offers must never become a budget: the run
    // holds 29 GiB. A cap with leading zeros is decimal (`09` is nine, not an octal error).
    for text in [
        "",
        " ",
        "-30",
        "+30",
        "30.0",
        "3e1",
        "0x1e",
        "30\n31",
        "30\r",
        " 30",
        "30 ",
        "30GB",
        "null",
        "0",
        "1",
        "100001",
        "1000000",
        "99999999999999999999999",
        "\u{663}\u{660}",
        "30\u{200b}",
        "30,000",
        "-0",
        "00",
        "\"30\"",
        "1e",
        "$((30))",
        "30;touch PWNED",
    ] {
        let scene = Scene::calm(set_of(8, 0)).capped(text);
        let seen = prune("budget-cap-garbled", &scene)?;
        if budget_said(&seen) != Some(BUDGET) || seen.code != Some(0) || !seen.clean {
            return refuse(format!(
                "cap {text:?}: held {:?}, exit {:?}, clean {}:\n{}",
                budget_said(&seen),
                seen.code,
                seen.clean,
                seen.stdout
            ));
        }
    }
    for (text, held) in [
        ("09", 8),
        ("010", 9),
        ("000011", 10),
        ("08", 7),
        ("30", 29),
        ("0030", 29),
    ] {
        let seen = prune("budget-cap-zeros", &Scene::calm(set_of(8, 0)).capped(text))?;
        if budget_said(&seen) != Some(gib(held)) {
            return refuse(format!(
                "cap {text:?} held {:?}, not {held} GiB",
                budget_said(&seen)
            ));
        }
    }
    Ok(())
}

/// One story of the pruner, told through the committed step.
fn story_a_layer_github_evicted_first_does_not_stop_the_shed_or_hide_the_overrun() -> Verdict {
    // GitHub evicts an entry between the listing and the delete, so the DELETE of the oldest
    // layer answers 404. The run must not count the bytes as freed, must go on to the next
    // layer, and when every layer is gone and the set still passes the budget it must go red.
    let mut entries = set_of(20, 0);
    entries.push(Entry::layer(6, "v0-ws-mac-sha3", gib(2), 30));
    entries.push(Entry::layer(7, "v0-ws-win-sha4", gib(3), 40));
    let mut scene = Scene::calm(entries).capped("21");
    scene.gone = vec![4, 5];
    // 25 GiB held against 20: layers 4 and 5 are evicted, so 6 then 7 are shed.
    let seen = prune("budget-evicted-first", &scene)?;
    ensure_code(&seen, 0, "the shed goes on past an evicted layer")?;
    if seen.deleted != [6, 7] || seen.asked != ["4", "5", "6", "7"] {
        return refuse(format!(
            "deleted {:?} after asking {:?}; the promise is 4 and 5 asked and refused, then 6 and 7",
            seen.deleted, seen.asked
        ));
    }

    // A budget no layer can meet: every layer shed, the run red, the entries named.
    let hopeless = Scene::calm(set_of(20, 0)).capped("5");
    let red = prune("budget-evicted-red", &hopeless)?;
    ensure_code(&red, 1, "a set no layer can fit")?;
    if red.deleted != [4, 5] {
        return refuse(format!(
            "shed {:?}, the promise is both layers",
            red.deleted
        ));
    }
    ensure_said(&red, "::error::the current set holds", "the overrun")
}

/// One story of the pruner, told through the committed step.
fn story_two_saving_workflows_on_two_commits_hold_the_shed_and_name_why() -> Verdict {
    // Main pushes while the second workflow is still on the commit before: until both have run
    // one commit the old set is still in use, so a layer shed now is lost for nothing. Over the
    // budget or not, the run ends green, says it waits, and deletes nothing but pull-request
    // entries and what no current run touched.
    let mut scene = Scene::calm(set_of(40, 0));
    scene.logical = vec![Run::ran("old", Stamp::noon(10))];
    let seen = prune("budget-two-commits", &scene)?;
    ensure_code(&seen, 0, "two commits")?;
    ensure_said(
        &seen,
        "::notice::the saving workflows last passed on different commits; the budget is held on the next run",
        "the wait",
    )?;
    if !seen.deleted.is_empty() {
        return refuse(format!("shed {:?} while the commits differ", seen.deleted));
    }

    // A workflow with no run that ran its jobs: nothing is pruned by use, nothing is shed.
    let mut stranger = Scene::calm(set_of(40, 0));
    stranger.entries.push(Entry {
        accessed: Stamp::noon(1),
        ..Entry::main(9, "v0-deps-stale-dddd", GIB)
    });
    stranger.logical = vec![Run::ran("abc", Stamp::noon(11)).ended("cancelled")];
    let seen = prune("budget-no-run", &stranger)?;
    ensure_code(&seen, 0, "no run that ran its jobs")?;
    if !seen.deleted.is_empty() {
        return refuse(format!(
            "pruned {:?} though one workflow has no run that ran its jobs",
            seen.deleted
        ));
    }
    ensure_said(&seen, "has no main run that ran its jobs", "the notice")
}

/// One story of the pruner, told through the committed step.
fn story_a_cancelled_newest_run_never_sets_the_cutoff_and_a_red_main_still_does() -> Verdict {
    // The newest main run was cancelled (touched nothing), the one under it failed (it restored
    // and saved before failing), and an older success sits below. The cutoff is the failed run's
    // start: an entry used one second before it is stale and goes, one used at that second stays.
    let started = Stamp::noon(12);
    let mut scene = Scene::calm(vec![
        Entry::main(1, "v0-deps-keep-aaaa", GIB),
        Entry {
            accessed: started,
            ..Entry::main(2, "v0-deps-edge-bbbb", GIB)
        },
        Entry {
            accessed: started.before(),
            ..Entry::main(3, "v0-deps-stale-cccc", GIB)
        },
    ]);
    scene.ci = vec![
        Run::ran("abc", Stamp::noon(14)).ended("cancelled"),
        Run::ran("abc", started).ended("failure"),
        Run::ran("abc", Stamp::noon(3)),
    ];
    scene.logical = vec![Run::ran("abc", Stamp::noon(13))];
    let seen = prune("budget-red-main", &scene)?;
    ensure_code(&seen, 0, "a red main")?;
    if seen.deleted != [3] {
        return refuse(format!(
            "pruned {:?}, the promise is only the stale id 3",
            seen.deleted
        ));
    }
    Ok(())
}

#[test]
fn sim_a_cache_key_written_by_a_pull_request_cannot_steer_a_delete_or_run_a_command() -> Verdict {
    // An attacker opens a pull request whose job saves a cache under a key of their choosing,
    // and the pruner prints and parses every key. A key with shell syntax, a glob, a leading
    // dash, a tab or a newline carrying a forged row must never run, expand, or make the pruner
    // delete an id that is not its own entry: main's dependency build, id 1, must survive.
    let mut entries = vec![Entry::main(1, "v0-deps-linux-aaaa", gib(6))];
    let keys = [
        "v0-ws-$(touch PWNED)-aaaa",
        "`touch PWNED`",
        "\"; touch PWNED; \"",
        "*",
        "-n",
        "a\tb\tc\td",
        "forged\n1\t1\trefs/heads/main\tv0-deps-linux-aaaa",
        "forged\n1",
        "v0-ws-\\n-x",
        "-- --silent",
    ];
    for (id, key) in (10_u32..).zip(keys) {
        entries.push(Entry {
            git_ref: "refs/pull/77/merge".to_owned(),
            ..Entry::main(id, key, GIB)
        });
    }
    let seen = prune("budget-hostile-keys", &Scene::calm(entries))?;
    ensure_code(&seen, 0, "hostile keys")?;
    if !seen.clean {
        return refuse("a key ran as a command or wrote into the work directory");
    }
    if seen.deleted.contains(&1) || seen.asked.iter().any(|asked| asked == "1") {
        return refuse(format!(
            "a forged key steered a delete of main's build: asked {:?}",
            seen.asked
        ));
    }
    let mut got = seen.deleted;
    got.sort_unstable();
    if !(10..20).eq(got.iter().copied()) {
        return refuse(format!(
            "the pull request entries were not all deleted, once each: {got:?}"
        ));
    }
    Ok(())
}

#[test]
fn sim_the_29_gib_budget_holds_through_a_refused_cap_read_the_byte_edge_and_a_garbled_cap()
-> Verdict {
    // The token is refused the cap read, the API garbles it, or it reads 30: the budget is
    // 29 GiB to the byte every way, and the old 9 GiB set stays whole.
    story_a_set_the_old_9_gib_budget_shed_stays_whole_when_the_cap_read_is_refused()?;
    story_the_29_gib_budget_holds_to_the_byte_and_the_layers_are_shed_oldest_first()?;
    story_a_readable_cap_of_30_and_the_unreadable_fallback_hold_the_same_budget()?;
    story_a_cap_the_api_garbles_never_wraps_the_budget_and_falls_back_to_29_gib()
}

#[test]
fn sim_the_pruner_survives_an_eviction_two_commits_no_run_and_a_red_main() -> Verdict {
    // GitHub evicts a layer mid-shed, main moves between two workflows, one workflow has no
    // run, and main is red: the shed never over-counts, waits when it must, and the cutoff
    // is the latest run that ran its jobs.
    story_a_layer_github_evicted_first_does_not_stop_the_shed_or_hide_the_overrun()?;
    story_two_saving_workflows_on_two_commits_hold_the_shed_and_name_why()?;
    story_a_cancelled_newest_run_never_sets_the_cutoff_and_a_red_main_still_does()
}
