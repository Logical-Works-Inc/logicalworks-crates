//! The `Install kache` step of the hosted-rust action, run under bash against a
//! model of the release server, so a version bump is held to what a runner sees.
//!
//! Source: the change that moved kache from 2.3.0 to 2.3.1 (the merge queue
//! uploaded "0 B" under 2.3.0). The change is six asset names, six checksums
//! and one version, and every one is a string a runner either fetches and
//! hashes or does not. Requirement proved: on each of the six platforms the
//! step asks the release server for that platform's own 2.3.1 asset and nothing
//! else; hashes the bytes it fetched, from stdin; extracts and runs only bytes
//! whose SHA-256 is the pinned one; refuses every other byte string by name
//! before it extracts or runs anything; refuses a platform it has no release
//! for before it touches the network; survives a few transient failures and
//! gives up, bounded, on a persistent one; and leaves only the files it names.
//!
//! The world is `support/kache_world.rs`. Its platform table is the oracle, and
//! nothing here reads a name or a sum back from the action.

use crate::kache_world::{
    OLD_VERSION, PLANTED, PLATFORMS, Platform, Ran, VERSION, action_text, declared_version,
    digest_in_world, genuine, plan_for, release_url, run_install, scratch_dir,
};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// Seeds per sweep. Each seed spawns one bash.
const SEEDS: u64 = 72;

/// Directory names a runner's temp directory could hold: spaces, shell words,
/// a glob, a Windows spelling with backslashes and a drive colon, and a letter
/// in both Unicode normal forms.
fn temp_names() -> Vec<String> {
    let windows = ["D:", "a", "_temp"].join("\\");
    let mut names: Vec<String> = [
        "_temp",
        "a b",
        "$(touch PWNED)",
        "`touch PWNED`",
        "a;touch PWNED",
        "*",
        "it's",
        "\"quoted\"",
        "Zo\u{eb}",
        "Zoe\u{301}",
        "100%s%n",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect();
    names.push(windows);
    names
}

/// One `key=value` word of a curl flag line.
fn flag(line: &str, key: &str) -> Option<String> {
    line.split_whitespace()
        .find_map(|word| word.strip_prefix(key))
        .map(str::to_owned)
}

/// Requires the fetch to be fail-fast, time-bounded and retried.
fn require_bounded_fetch(ran: &Ran) -> Result<(), Failure> {
    let (Some(line), 1) = (ran.curl_flags.first(), ran.curl_flags.len()) else {
        return refuse(format!("curl ran {} times, not once", ran.curl_flags.len()));
    };
    if flag(line, "fail=").as_deref() != Some("1") {
        return refuse(format!(
            "curl saves an HTTP error page as the asset: {line:?}"
        ));
    }
    let max = flag(line, "max=").and_then(|text| text.parse::<u32>().ok());
    if !max.is_some_and(|seconds| (1..=60).contains(&seconds)) {
        return refuse(format!("curl has no bound of 1 to 60 s a try: {line:?}"));
    }
    let retry = flag(line, "retry=").and_then(|text| text.parse::<u32>().ok());
    if !retry.is_some_and(|times| times >= 3) {
        return refuse(format!(
            "curl survives fewer than 3 transient failures: {line:?}"
        ));
    }
    Ok(())
}

/// Requires one healthy install of `platform`, every observable of it.
fn require_installed(ran: &Ran, platform: Platform, fails: u32) -> Result<(), Failure> {
    if !ran.succeeded {
        return refuse(format!(
            "the step failed: stdout {:?} stderr {:?}",
            ran.stdout, ran.stderr
        ));
    }
    let wanted_urls = vec![release_url(platform); usize::try_from(fails)?.saturating_add(1)];
    if ran.curl_urls != wanted_urls {
        return refuse(format!(
            "curl asked for {:?}, the release serves {wanted_urls:?}",
            ran.curl_urls
        ));
    }
    require_bounded_fetch(ran)?;
    let payload = genuine(platform.asset, VERSION);
    if ran.hashed != [format!("stdin {payload}")] {
        return refuse(format!(
            "the bytes fetched were hashed as {:?}, not once from stdin",
            ran.hashed
        ));
    }
    let tool = if platform.asset.ends_with(".zip") {
        "7z"
    } else {
        "tar"
    };
    if ran.extracted != [format!("{tool} {payload}")] {
        return refuse(format!("{tool} should extract once: {:?}", ran.extracted));
    }
    if ran.executed != [format!("payload={payload} args=--version")] {
        return refuse(format!("kache ran as {:?}", ran.executed));
    }
    let shown = format!("kache-fake {payload} --version");
    if !ran.stdout.contains(&shown) || ran.stdout.contains("::error") {
        return refuse(format!("the step printed {:?}", ran.stdout));
    }
    let exe = if tool == "7z" { ".exe" } else { "" };
    let mut wanted = vec![
        "kache/".to_owned(),
        "kache/bin/".to_owned(),
        format!("kache/bin/kache{exe}"),
        format!("kache/bin/rustc-kache{exe}"),
        "kache/store/".to_owned(),
        format!("kache/{}", platform.asset),
    ];
    wanted.sort();
    if ran.tree != wanted || !ran.cwd_left.is_empty() || ran.hung {
        return refuse(format!(
            "the step left {:?} under the temp directory and {:?} in its directory",
            ran.tree, ran.cwd_left
        ));
    }
    Ok(())
}

/// A transient failure kind and how many requests it spoils.
fn draw_fault(rng: &mut Rng) -> Result<(&'static str, u32), Failure> {
    let kind = *rng.pick_named("fault kinds", &["504", "timeout", "reset"])?;
    Ok((kind, rng.between(0, 3)))
}

#[test]
fn sim_every_platform_installs_its_own_checksummed_release() -> Result<(), Failure> {
    // Story: six runners, each with an odd temp directory (a space, `$(...)`, a
    // Windows spelling), a server that drops the first requests, and a host
    // with `shasum` alone; each must fetch its own 2.3.1 asset once, hash what
    // it fetched from stdin, extract it with the right tool, run it once, and
    // leave kache under both its names, its directories and the asset.
    let names = temp_names();
    replay_sweep("install", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        let platform = *rng.pick_named("platforms", &PLATFORMS)?;
        let temp_name = rng.pick_named("temp names", &names)?;
        let (kind, fails) = draw_fault(rng)?;
        let mut plan = plan_for("install", platform);
        plan.temp_name = temp_name;
        plan.shasum_only = rng.coin();
        plan.kind = kind;
        plan.fails = fails;
        let shown = format!(
            "{}-{} {temp_name:?} {kind}x{fails} shasum_only={}",
            platform.os, platform.arch, plan.shasum_only
        );
        trace.record(&shown);
        let ran = run_install(&plan)?;
        require_installed(&ran, platform, fails).map_err(|cause| format!("{shown}: {cause}"))?;
        trace.record(&ran.stdout);
        Ok(())
    })
}

/// A byte string a mirror, a proxy or an attacker could serve instead of
/// `platform`'s 2.3.1 asset, by name.
fn impostor(name: &str, platform: Platform) -> Result<String, Failure> {
    let own = genuine(platform.asset, VERSION);
    let neighbour = PLATFORMS
        .iter()
        .find(|other| other.asset != platform.asset)
        .ok_or("the platform table has one entry")?;
    Ok(match name {
        "one letter swapped" => own.replacen("GENUINE", "GENUlNE", 1),
        "empty" => String::new(),
        "another platform's real asset" => genuine(neighbour.asset, VERSION),
        "the 2.3.0 asset of this platform" => genuine(platform.asset, OLD_VERSION),
        "a rate-limit page" => "<html><body>429 Too Many Requests</body></html>".to_owned(),
        "the asset cut short" => own.trim_end_matches(char::is_alphanumeric).to_owned(),
        "the asset and a newline" => format!("{own}\n"),
        "the asset and a zero-width space" => format!("{own}\u{200b}"),
        "the asset and a tab" => format!("{own}\t"),
        "a quarter megabyte" => "A".repeat(262_144),
        other => return refuse(format!("no impostor named {other}")),
    })
}

/// The impostors, by name.
const IMPOSTORS: [&str; 10] = [
    "one letter swapped",
    "empty",
    "another platform's real asset",
    "the 2.3.0 asset of this platform",
    "a rate-limit page",
    "the asset cut short",
    "the asset and a newline",
    "the asset and a zero-width space",
    "the asset and a tab",
    "a quarter megabyte",
];

/// Requires the refusal of the bytes the world served to `platform`: the exit,
/// the words, and that nothing was extracted or run.
fn require_refused(
    ran: &Ran,
    platform: Platform,
    actual: &str,
    planted: bool,
) -> Result<(), Failure> {
    let said = format!(
        "::error::{} has SHA-256 {actual}, not the released {}",
        platform.asset, platform.sum
    );
    if ran.succeeded || !ran.stdout.lines().any(|line| line == said) {
        return refuse(format!(
            "exit ok={} and the step said {:?}, not {said:?}",
            ran.succeeded, ran.stdout
        ));
    }
    if !ran.extracted.is_empty() || !ran.executed.is_empty() {
        return refuse(format!(
            "bytes with the wrong digest were extracted {:?} or run {:?}",
            ran.extracted, ran.executed
        ));
    }
    if ran.bin_kache.as_deref() != planted.then_some(PLANTED) {
        return refuse(format!(
            "the install directory's kache changed to {:?}",
            ran.bin_kache
        ));
    }
    if ran.hashed.len() != 1 || !ran.cwd_left.is_empty() || ran.hung {
        return refuse(format!(
            "hashed {:?}, left {:?} in its directory",
            ran.hashed, ran.cwd_left
        ));
    }
    Ok(())
}

#[test]
fn sim_a_wrong_byte_string_is_refused_by_name_before_anything_runs() -> Result<(), Failure> {
    // Story: a hijacked mirror, a stale cache of the 2.3.0 release, a captive
    // portal's page, another platform's real tarball, a download cut short, a
    // trailing newline or zero-width space; with a planted `kache` already in
    // the directory from an earlier attempt. The step must name the asset, the
    // digest it got and the one released, exit non-zero, and run nothing.
    replay_sweep("tamper", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        let platform = *rng.pick_named("platforms", &PLATFORMS)?;
        let name = *rng.pick_named("impostors", &IMPOSTORS)?;
        let bytes = impostor(name, platform)?;
        let planted = rng.coin();
        let mut plan = plan_for("tamper", platform);
        plan.shasum_only = rng.coin();
        plan.served = Some(&bytes);
        plan.planted = planted;
        let shown = format!("{}-{} {name} planted={planted}", platform.os, platform.arch);
        trace.record(&shown);
        let ran = run_install(&plan)?;
        let actual = digest_in_world(&scratch_dir("tamper"), &bytes)?;
        require_refused(&ran, platform, &actual, planted)
            .map_err(|cause| format!("{shown}: {cause}"))?;
        trace.record(&actual);
        Ok(())
    })
}

#[test]
fn a_path_with_a_backslash_is_not_what_gets_hashed() -> Result<(), Failure> {
    // Story: Git Bash on Windows prints `\` before the digest of a path that
    // holds a backslash, so the runner's `D:\a\_temp` made every genuine
    // download look tampered (run 45522616196). The step must hash from stdin,
    // and a genuine asset under such a temp directory must install.
    let windows = ["D:", "a", "_temp"].join("\\");
    for platform in PLATFORMS {
        let mut plan = plan_for("backslash", platform);
        plan.temp_name = &windows;
        let ran = run_install(&plan)?;
        require_installed(&ran, platform, 0)
            .map_err(|cause| format!("{}-{}: {cause}", platform.os, platform.arch))?;
    }
    Ok(())
}

/// Near misses of a platform name, and the empty runner.
const STRANGERS: [(&str, &str); 14] = [
    ("Linux", "X86"),
    ("Linux", "ARM"),
    ("Linux", "x64"),
    ("linux", "X64"),
    ("LINUX", "X64"),
    ("Linux", "X64 "),
    ("Linux", "X64\r"),
    ("macOS", "X86"),
    ("macos", "ARM64"),
    ("Windows", "ARM"),
    ("FreeBSD", "X64"),
    ("", ""),
    ("Linux", ""),
    ("Linux-X64", ""),
];

#[test]
fn sim_a_runner_with_no_release_is_refused_before_the_network() -> Result<(), Failure> {
    // Story: a self-hosted 32-bit ARM Linux box, a lowercase `macos`, a `\r`
    // from a Windows-edited env file, a runner that sets nothing at all. The
    // step must say which release it has none for, exit non-zero, and ask the
    // network for nothing, leaving the temp directory as it found it.
    let [first, ..] = PLATFORMS;
    for (at, (os, arch)) in STRANGERS.into_iter().enumerate() {
        let label = format!("stranger-{at}");
        let mut plan = plan_for(&label, first);
        plan.os = os;
        plan.arch = Some(arch);
        let ran = run_install(&plan)?;
        let said = format!("::error::kache {VERSION} has no release for {os}-{arch}");
        if ran.succeeded || !ran.stdout.contains(&said) {
            return refuse(format!(
                "{os:?}-{arch:?}: ok={} said {:?}",
                ran.succeeded, ran.stdout
            ));
        }
        if !ran.curl_urls.is_empty() || !ran.tree.is_empty() || !ran.executed.is_empty() {
            return refuse(format!(
                "{os:?}-{arch:?}: asked {:?} and left {:?}",
                ran.curl_urls, ran.tree
            ));
        }
    }
    Ok(())
}

#[test]
fn a_runner_that_sets_no_architecture_fails_closed_without_the_network() -> Result<(), Failure> {
    // Story: a local runner with RUNNER_OS and no RUNNER_ARCH. Under `set -u`
    // the step stops at once: no request, no file, no run, a non-zero exit.
    let [_, second, ..] = PLATFORMS;
    let mut plan = plan_for("no-arch", second);
    plan.arch = None;
    let ran = run_install(&plan)?;
    if ran.succeeded
        || !ran.curl_urls.is_empty()
        || !ran.tree.is_empty()
        || !ran.executed.is_empty()
    {
        return refuse(format!(
            "ok={} asked {:?} left {:?}",
            ran.succeeded, ran.curl_urls, ran.tree
        ));
    }
    Ok(())
}

#[test]
fn sim_a_server_that_never_recovers_ends_the_step_bounded_with_no_asset() -> Result<(), Failure> {
    // Story: GHCR-style 504s, a hung socket and a reset connection, forever.
    // The step must exit non-zero after a bounded number of tries, never leave
    // curl waiting with no time limit, never save an error page as the asset,
    // and never hash, extract or run anything.
    for kind in ["504", "timeout", "reset"] {
        for platform in PLATFORMS {
            let mut plan = plan_for("forever", platform);
            plan.kind = kind;
            plan.fails = 1000;
            let ran = run_install(&plan)?;
            let asset = format!("kache/{}", platform.asset);
            let attempts = ran.curl_urls.len();
            let shown = format!("{kind} {}-{}", platform.os, platform.arch);
            if ran.succeeded || ran.hung || !(2..=10).contains(&attempts) {
                return refuse(format!(
                    "{shown}: ok={} hung={} after {attempts} attempts",
                    ran.succeeded, ran.hung
                ));
            }
            if ran.tree.contains(&asset) || !ran.hashed.is_empty() || !ran.extracted.is_empty() {
                return refuse(format!(
                    "{shown}: an error page was kept or used: {:?} {:?}",
                    ran.tree, ran.hashed
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn a_merge_conflict_that_reverts_only_the_version_or_only_the_sums_installs_nothing()
-> Result<(), Failure> {
    // Story: two branches bump kache; the merge keeps one side's version line
    // and the other side's sums. The server holds both releases, so a step
    // asking for 2.3.0 meets 2.3.1's sums and the reverse; either must refuse
    // by name and run nothing, where the unmixed action installs.
    let action = action_text()?;
    let declared = declared_version(&action)?;
    if declared != VERSION {
        return refuse(format!(
            "the action installs kache {declared}, not {VERSION}"
        ));
    }
    let old_version_only = action.replacen(
        &format!("KACHE_VERSION: \"{VERSION}\""),
        &format!("KACHE_VERSION: \"{OLD_VERSION}\""),
        1,
    );
    let mut old_sums_only = action;
    for platform in PLATFORMS {
        old_sums_only = old_sums_only.replacen(platform.sum, platform.old_sum, 1);
    }
    for (name, text) in [("version", &old_version_only), ("sums", &old_sums_only)] {
        for platform in PLATFORMS {
            let label = format!("skew-{name}");
            let mut plan = plan_for(&label, platform);
            plan.action = Some(text);
            let ran = run_install(&plan)?;
            let wrong_bytes = ran.hashed.len() == 1 && !ran.succeeded;
            if !wrong_bytes || !ran.extracted.is_empty() || !ran.executed.is_empty() {
                return refuse(format!(
                    "{name} skew on {}-{}: ok={} extracted {:?} ran {:?}",
                    platform.os, platform.arch, ran.succeeded, ran.extracted, ran.executed
                ));
            }
            if !ran
                .stdout
                .contains(&format!("::error::{} has SHA-256 ", platform.asset))
            {
                return refuse(format!(
                    "{name} skew was not refused by name: {:?}",
                    ran.stdout
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn the_digest_of_a_genuine_release_asset_is_the_one_its_release_published() -> Result<(), Failure> {
    // Story: the model itself drifts, and every test above passes against a
    // world that no longer matches the release. Pins the model's two tables.
    let scratch = scratch_dir("model");
    for platform in PLATFORMS {
        let new = digest_in_world(&scratch, &genuine(platform.asset, VERSION))?;
        let old = digest_in_world(&scratch, &genuine(platform.asset, OLD_VERSION))?;
        if new != platform.sum || old != platform.old_sum || new == old {
            return refuse(format!("{}: new {new} old {old}", platform.asset));
        }
    }
    Ok(())
}
