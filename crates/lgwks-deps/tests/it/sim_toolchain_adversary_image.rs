//! The CI image's build, its job's events, the lookup the Linux rows make, the
//! routing of its inputs and the action's reading of `rust-toolchain.toml`, under
//! registries, events and files that behave as real ones do on a bad day.
//!
//! Source: #1282 (PR #1365). The image tag became a hash of two files, the build
//! rebuilds only when the registry says the tag is missing, the image job skips
//! Dependabot and fork pull requests, and `hosted-rust` reads the nightly from a
//! file with an `awk` line. Requirement proved: only the registry's own "no such
//! tag" makes a tag new, whatever else it says; the image job runs for exactly the
//! events whose token may push, and no two commits share a concurrency group; a
//! lookup the registry cannot answer never fails a row, and the tag it asks for is
//! the tag the build names under every shape of the two files; a Dockerfile that
//! loses its nightly argument builds nothing; the inputs of the image move the
//! routing and the listings key; and a toolchain file that holds another table's
//! `channel`, or spells its key as TOML allows, still resolves to the one rustup
//! reads.

use std::error::Error;

use crate::ci_changes::Fixture;
use crate::gh_expr::{self, Ctx, Val};
use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_image::{
    BUILT, DOCKERFILE, IMAGE_WORKFLOW, build, ci_lookup, dockerfile_nightly_run, image_scratch,
    image_tag,
};
use crate::toolchain_box::{
    Scratch, TestResult, another, nightly, pinned_body, read, resolve_body, toolchain_toml,
};

/// What a registry says when it has no such tag. `{image}` is the tag asked for.
const MISSING: [&str; 4] = [
    "no such manifest: {image}",
    "manifest unknown",
    "Error response from daemon: manifest unknown: manifest unknown",
    "failed to fetch the manifest: no such manifest",
];

/// What it says when it cannot say whether the tag exists.
const UNSURE: [&str; 10] = [
    "unauthorized: authentication required",
    "denied: permission_denied: read_package",
    "toomanyrequests: You have reached your pull rate limit",
    "received unexpected HTTP status: 503 Service Unavailable",
    "dial tcp: lookup ghcr.io: no such host",
    "net/http: request canceled (Client.Timeout exceeded while awaiting headers)",
    "context deadline exceeded",
    "no such image: {image}",
    "",
    "Killed",
];

/// What a registry that has the tag may still print beside the answer.
const NOISE: [&str; 3] = [
    "WARNING: the manifest command is experimental",
    "time=\"2026-12-18T00:00:00Z\" level=warning msg=\"a config file is missing\"",
    "",
];

/// What a log line may carry before or after the registry's words.
const WRAPS: [(&str, &str); 4] = [
    ("", ""),
    ("Error: ", ""),
    ("", "\n"),
    ("level=error msg=\"", "\"\r\n"),
];

/// Answers `manifest inspect` with `code` and `text` on stderr, logs every call,
/// lets the login pass unless `login-fails` is there, and succeeds at the rest.
fn registry(scratch: &Scratch, code: i32, text: &str) -> TestResult {
    scratch.put("inspect-text", text)?;
    scratch.logging_bin(
        "docker",
        &format!(
            "case \"$1\" in\n  login) cat >/dev/null; [ ! -e login-fails ] ;;\n  manifest) cat inspect-text >&2; exit {code} ;;\n  *) exit 0 ;;\nesac\n"
        ),
    )
}

#[test]
fn sim_only_the_registrys_own_missing_tag_makes_a_tag_new() -> TestResult {
    // Story: ghcr.io answers the existence check with a 401 while a token expires,
    // a rate limit, a 503, a DNS failure, a kill from the runner, or nothing at all,
    // on the tag main's rows already run in; or says "no such manifest" inside a
    // wrapped log line. The step must rebuild and push only for the registry's own
    // two words, stop red for every other error, and treat a success that prints
    // warnings as the tag existing.
    replay_sweep("registry-text", 8, |rng: &mut Rng, trace| {
        let channel = nightly(rng);
        let scratch = image_scratch("adv-registry", &channel)?;
        for _ in 0..6 {
            let (head, tail) = *rng.pick_named("wraps", &WRAPS)?;
            let kind = rng.below(3);
            let text = match kind {
                0 => *rng.pick_named("missing", &MISSING)?,
                1 => *rng.pick_named("unsure", &UNSURE)?,
                _ => *rng.pick_named("noise", &NOISE)?,
            }
            .replace("{image}", BUILT);
            let said = format!("{head}{text}{tail}");
            let exit = i32::from(kind != 2);
            registry(&scratch, exit, &said)?;
            let ran = build(&scratch, BUILT)?;
            let verbs = ran.verbs("docker");
            trace.record(&format!("{kind} {said:?} {:?} {verbs:?}", ran.code));
            let pushed = ran.with_head("docker", &["push"]);
            let right = match kind {
                0 => {
                    ran.code == Some(0)
                        && verbs == ["manifest", "build", "run", "push", "image"]
                        && pushed.len() == 1
                        && pushed.iter().all(|args| {
                            args.len() == 2 && args.get(1).map(String::as_str) == Some(BUILT)
                        })
                }
                1 => {
                    ran.code == Some(1)
                        && verbs == ["manifest"]
                        && ran.stdout.contains("cannot tell whether")
                        && ran.stdout.contains(BUILT)
                }
                _ => ran.code == Some(0) && verbs == ["manifest"] && ran.stdout.contains("exists"),
            };
            if !right {
                return refuse(format!(
                    "the registry said {said:?} (exit {exit}): code {:?}, docker {verbs:?}, stdout {:?}",
                    ran.code, ran.stdout
                ));
            }
        }
        scratch.finish()
    })
}

/// The job's `if:` as one line: a folded block's lines joined by a space.
fn job_condition(text: &str) -> Result<String, Box<dyn Error>> {
    let job: Vec<&str> = text
        .lines()
        .skip_while(|line| line.trim_end() != "  image:")
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with("   "))
        .collect();
    let at = job
        .iter()
        .position(|line| line.starts_with("    if:"))
        .ok_or("the image job has no `if:`")?;
    let head = job
        .get(at)
        .ok_or("the image job has no `if:`")?
        .trim_start()
        .trim_start_matches("if:")
        .trim();
    if !matches!(head, ">-" | ">" | "|" | "|-") {
        return Ok(head.to_owned());
    }
    let body: Vec<&str> = job
        .iter()
        .skip(at.saturating_add(1))
        .take_while(|line| line.starts_with("      "))
        .map(|line| line.trim())
        .collect();
    Ok(body.join(" "))
}

/// The repository the events are about.
const REPOSITORY: &str = "Logical-Works-Inc/logicalworks-crates";

/// What an event is, as the workflow's contexts see it.
struct Event {
    /// `github.event_name`.
    name: &'static str,
    /// The pull request's head repository, when the event is one and it has one.
    head: Option<&'static str>,
    /// `github.actor`.
    actor: &'static str,
}

/// Whether a token that may push is held, said from the promise and not the text:
/// anything but a pull request has one; a pull request has one only from this
/// repository (a fork's, or a deleted fork's, is read-only), and never from
/// Dependabot, whatever the case of its name.
fn may_push(event: &Event) -> bool {
    event.name != "pull_request"
        || (event
            .head
            .is_some_and(|head| head.eq_ignore_ascii_case(REPOSITORY))
            && !event.actor.eq_ignore_ascii_case("dependabot[bot]"))
}

/// The event's context, the way the runner hands it to an expression.
fn event_context(event: &Event, sha: &str, number: i64) -> Ctx {
    let mut ctx = Ctx::new();
    gh_expr::put(&mut ctx, "github.event_name", event.name);
    gh_expr::put(&mut ctx, "github.repository", REPOSITORY);
    gh_expr::put(&mut ctx, "github.actor", event.actor);
    gh_expr::put(&mut ctx, "github.sha", sha);
    if event.name == "pull_request" {
        ctx.insert(
            "github.event.pull_request.number".to_owned(),
            Val::Num(number),
        );
        if let Some(head) = event.head {
            gh_expr::put(
                &mut ctx,
                "github.event.pull_request.head.repo.full_name",
                head,
            );
        }
    }
    ctx
}

#[test]
fn sim_the_image_job_runs_for_exactly_the_events_whose_token_may_push() -> TestResult {
    // Story: a Dependabot bump of rust-toolchain.toml, a fork's drive-by, a pull
    // request whose fork was deleted (its head repository is null), a push by the
    // org's owner under another case of the name, and a plain push. The job must
    // run where its token can push and nowhere else, or the step is red on every
    // Dependabot bump; and two different commits never share a concurrency group.
    const HEADS: [Option<&str>; 6] = [
        Some("Logical-Works-Inc/logicalworks-crates"),
        Some("logical-works-inc/LOGICALWORKS-CRATES"),
        Some("someone/logicalworks-crates"),
        Some("Logical-Works-Inc/logicalworks-crates-fork"),
        Some("Logical-Works-Inc/logicalworks-crate"),
        None,
    ];
    const ACTORS: [&str; 7] = [
        "octocat",
        "dependabot[bot]",
        "Dependabot[bot]",
        "DEPENDABOT[BOT]",
        "dependabot",
        "github-actions[bot]",
        "renovate[bot]",
    ];
    const NAMES: [&str; 5] = [
        "push",
        "pull_request",
        "workflow_dispatch",
        "merge_group",
        "schedule",
    ];
    let text = read(IMAGE_WORKFLOW)?;
    let condition = job_condition(&text)?;
    let group = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("group: "))
        .ok_or("the workflow has no concurrency group")?
        .to_owned();
    replay_sweep("image-events", 12, |rng: &mut Rng, trace| {
        let mut seen: Vec<(String, String)> = Vec::new();
        for _ in 0..40 {
            let event = Event {
                name: rng.pick_named("names", &NAMES)?,
                head: *rng.pick_named("heads", &HEADS)?,
                actor: rng.pick_named("actors", &ACTORS)?,
            };
            let sha = format!("{:040x}", rng.below(9));
            let number = i64::from(rng.between(1, 4));
            let ctx = event_context(&event, &sha, number);
            let runs = gh_expr::condition(&condition, &ctx)?;
            trace.record(&format!(
                "{} {:?} {} {runs}",
                event.name, event.head, event.actor
            ));
            if runs != may_push(&event) {
                return refuse(format!(
                    "{} from {:?} by {}: the job {} but a token {} push",
                    event.name,
                    event.head,
                    event.actor,
                    if runs { "runs" } else { "is skipped" },
                    if may_push(&event) { "may" } else { "may not" }
                ));
            }
            let who = if event.name == "pull_request" {
                format!("pr {number}")
            } else {
                format!("sha {sha}")
            };
            seen.push((who, gh_expr::interpolate(&group, &ctx)?));
        }
        for first in &seen {
            for second in &seen {
                if (first.0 == second.0) != (first.1 == second.1) {
                    return refuse(format!(
                        "{} and {} share their run but the groups {:?} and {:?} {}",
                        first.0,
                        second.0,
                        first.1,
                        second.1,
                        if first.1 == second.1 {
                            "collide"
                        } else {
                            "differ"
                        }
                    ));
                }
            }
        }
        Ok(())
    })
}

/// How the registry answers the lookup: the exit code and what it prints.
const ANSWERS: [(i32, &str); 5] = [
    (0, ""),
    (1, "no such manifest"),
    (124, ""),
    (1, "unauthorized: authentication required"),
    (1, "Killed"),
];

/// Bytes an editor or a checkout leaves at the end of a file.
const ENDINGS: [&str; 5] = ["", "\n", "\r\n", "\n\n# an edit\n", "\u{feff}"];

#[test]
fn sim_a_lookup_the_registry_cannot_answer_never_fails_a_row_and_asks_for_the_built_tag()
-> TestResult {
    // Story: a Linux row's first step asks the registry for the tag the build
    // names. The registry is down, times out, refuses the login, says 401, or has
    // the tag; the token is empty on a fork or has a space or a newline in it;
    // the files are CRLF, lack a final newline or end in a byte-order mark. The
    // step never fails the job, writes exactly its two outputs, falls back to the
    // stock image unless the registry said yes, and asks for the tag the image
    // workflow names from the same files.
    replay_sweep("lookup", 12, |rng: &mut Rng, trace| {
        let channel = nightly(rng);
        let scratch = image_scratch("adv-lookup", &channel)?;
        let shape = rng.below(6);
        scratch.put("rust-toolchain.toml", &toolchain_toml(shape, &channel))?;
        let ending = *rng.pick_named("endings", &ENDINGS)?;
        scratch.put(DOCKERFILE, &format!("{}{ending}", read(DOCKERFILE)?))?;
        let (code, said) = *rng.pick_named("answers", &ANSWERS)?;
        registry(&scratch, code, said)?;
        if rng.coin() {
            scratch.put("login-fails", "")?;
        }
        let token = *rng.pick_named("tokens", &["", "ghs_abc", "has a space", "line\nbreak"])?;
        let named = image_tag(&scratch)?;
        let ran = ci_lookup(&scratch, token)?;
        scratch.finish()?;
        let baked = code == 0;
        let lines: Vec<&str> = ran.output.lines().collect();
        trace.record(&format!("{shape} {ending:?} {code} {baked} {named}"));
        let Some(image) = lines.first().and_then(|line| line.strip_prefix("image=")) else {
            return refuse(format!(
                "the step wrote no `image=` first: {:?}",
                ran.output
            ));
        };
        let asked = ran.with_head("docker", &["manifest"]);
        let asked_tag = asked
            .first()
            .and_then(|args| args.last())
            .map(String::as_str);
        let image_right = if baked {
            image == named
        } else {
            image.starts_with("rust:")
        };
        let flag = if baked { "baked=true" } else { "baked=false" };
        if ran.code != Some(0)
            || lines.len() != 2
            || lines.get(1).copied() != Some(flag)
            || asked.len() != 1
            || asked_tag != Some(named.as_str())
            || !image_right
            || ran.stdout != format!("Linux rows run in {image}\n")
        {
            return refuse(format!(
                "shape {shape}, ending {ending:?}, registry ({code}, {said:?}): code {:?}, output {:?}, asked {asked:?}, wanted tag {named}, stdout {:?}",
                ran.code, ran.output, ran.stdout
            ));
        }
        Ok(())
    })
}

#[test]
fn sim_the_lookup_and_the_build_name_one_tag_from_the_same_two_files() -> TestResult {
    // Story: an agent "fixes" one workflow's tag formula to hash a third file (the
    // lane table) or the two in the other order. A bump still moves both, but they
    // no longer agree on a tag for the same bytes, and every row falls back to the
    // stock image with nothing red to say so. A file the image is not built from
    // never moves the tag, and a tag that exists is found.
    let scratch = image_scratch("adv-same-files", "nightly-2026-11-12")?;
    scratch.put("scripts/gate-lanes.toml", &read("scripts/gate-lanes.toml")?)?;
    let before = image_tag(&scratch)?;
    scratch.put("exists", &format!("{before}\n"))?;
    let found = ci_lookup(&scratch, "t")?;
    scratch.put(
        "scripts/gate-lanes.toml",
        "[toolchain]\nrelease = \"9.9.9\"\n",
    )?;
    scratch.put("Cargo.lock", "# a lock\n")?;
    scratch.put("docs/page.md", "# a page\n")?;
    let after = image_tag(&scratch)?;
    let still = ci_lookup(&scratch, "t")?;
    scratch.finish()?;
    assert_eq!(
        after, before,
        "files the image is not built from do not move its tag"
    );
    assert_eq!(
        found.output,
        format!("image={before}\nbaked=true\n"),
        "the lookup finds the tag the build names"
    );
    assert_eq!(
        still.output, found.output,
        "and still finds it after an unrelated file moved"
    );
    Ok(())
}

#[test]
fn a_dockerfile_that_loses_its_nightly_argument_builds_nothing() -> TestResult {
    // Story: a tidying agent deletes the "unused" `ARG NIGHTLY` line. Docker only
    // warns that the build argument went unconsumed, `${NIGHTLY}` is empty, and
    // the image must not come out holding no toolchain or a stale default: the
    // build is red, nothing is run or pushed, and rustup is never asked to
    // install a toolchain with no name.
    let scratch = image_scratch("adv-lost-arg", "nightly-2026-11-12")?;
    let original = read(DOCKERFILE)?;
    let edited: String = original
        .lines()
        .filter(|line| !line.trim_start().starts_with("ARG NIGHTLY"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_ne!(
        edited, original,
        "the Dockerfile has an `ARG NIGHTLY` to lose"
    );
    scratch.put(DOCKERFILE, &edited)?;
    scratch.put("nightly-run", &dockerfile_nightly_run(&edited)?)?;
    let ran = build(&scratch, BUILT)?;
    scratch.finish()?;
    let verbs = ran.verbs("docker");
    assert_ne!(ran.code, Some(0), "the step is red: {:?}", ran.calls);
    assert!(
        !verbs.iter().any(|verb| verb == "push" || verb == "run"),
        "nothing is run or pushed: {verbs:?}"
    );
    assert!(
        ran.with_head("rustup", &["toolchain", "install"])
            .is_empty(),
        "no toolchain is installed from an empty name: {:?}",
        ran.calls
    );
    Ok(())
}

/// The listings key a scratch git index of the build inputs gives.
fn listings_key(
    case: &str,
    toolchain: &str,
    dockerfile: &str,
    guide: &str,
) -> Result<String, Box<dyn Error>> {
    let fixture = Fixture::new(
        case,
        &[
            ("Cargo.toml", "[workspace]\n"),
            ("rust-toolchain.toml", toolchain),
            (DOCKERFILE, dockerfile),
            ("docs/guide.md", guide),
        ],
    )?;
    let (status, written) = fixture.classify("", 0)?;
    fixture.finish()?;
    assert_eq!(status, Some(0), "{case}: the step must not fail the run");
    written
        .get("key")
        .cloned()
        .ok_or_else(|| "the step wrote no key".into())
}

/// A listing, then what `code`, `bot` and a workspace-wide `own` must be.
const ROUTES: [(&str, &str, &str, &str, bool); 7] = [
    (
        "toolchain file",
        "rust-toolchain.toml",
        "true",
        "true",
        true,
    ),
    ("legacy name", "rust-toolchain", "true", "true", true),
    (
        "image file",
        ".github/ci-image/Dockerfile",
        "true",
        "true",
        true,
    ),
    (
        "image workflow",
        ".github/workflows/ci-image.yml",
        "true",
        "true",
        true,
    ),
    (
        "bump with a page",
        "docs/guide.md\nrust-toolchain.toml\nllms.txt",
        "true",
        "true",
        true,
    ),
    (
        "a page about it",
        "docs/rust-toolchain.md",
        "false",
        "false",
        false,
    ),
    (
        "a page and the lock",
        "docs/guide.md\nCargo.lock",
        "true",
        "true",
        true,
    ),
];

#[test]
fn sim_a_bump_of_the_toolchain_file_or_the_image_runs_the_suites_and_moves_the_key() -> TestResult {
    // Story: Dependabot bumps rust-toolchain.toml and nothing else, or an agent
    // edits the Dockerfile. If the step reads either as a reader page, the suites
    // are skipped on the new nightly; if the listings key does not move, main's
    // cached listings of the old inputs let the bot rows skip. A page about the
    // toolchain is still a page, and a page edit never moves the key.
    let fixture = Fixture::new("adv-route", &[("Cargo.toml", "[workspace]\n")])?;
    for (label, listing, code, bot, all) in ROUTES {
        let (status, written) = fixture.classify(listing, 0)?;
        let own = written
            .get("own")
            .cloned()
            .ok_or("the step wrote no `own`")?;
        assert_eq!(status, Some(0), "{label}: the step must not fail the run");
        assert_eq!(
            written.get("code").map(String::as_str),
            Some(code),
            "{label}: code"
        );
        assert_eq!(
            written.get("bot").map(String::as_str),
            Some(bot),
            "{label}: bot"
        );
        assert_eq!(own.contains(" all "), all, "{label}: own {own:?}");
    }
    fixture.finish()?;
    replay_sweep("listings-key", 6, |rng: &mut Rng, trace| {
        let first = nightly(rng);
        let second = another(&first)?;
        let dockerfile = read(DOCKERFILE)?;
        let base = listings_key(
            "adv-key-base",
            &toolchain_toml(0, &first),
            &dockerfile,
            "one\n",
        )?;
        let again = listings_key(
            "adv-key-again",
            &toolchain_toml(0, &first),
            &dockerfile,
            "one\n",
        )?;
        let bumped = listings_key(
            "adv-key-bump",
            &toolchain_toml(0, &second),
            &dockerfile,
            "one\n",
        )?;
        let image = listings_key(
            "adv-key-image",
            &toolchain_toml(0, &first),
            &format!("{dockerfile}# a change\n"),
            "one\n",
        )?;
        let page = listings_key(
            "adv-key-page",
            &toolchain_toml(0, &first),
            &dockerfile,
            "two\n",
        )?;
        trace.record(&format!("{base} {bumped}"));
        if again != base || page != base || bumped == base || image == base {
            return refuse(format!(
                "keys: base {base}, same inputs {again}, bump {bumped}, image edit {image}, page edit {page}"
            ));
        }
        Ok(())
    })
}

/// A toolchain file in which another table also has a `channel`: `{real}` is what
/// rustup reads, `{decoy}` is not.
const DECOYED: [&str; 3] = [
    "[toolchain]\nchannel = \"{real}\"\n[metadata]\nchannel = \"{decoy}\"\n",
    "[metadata]\nchannel = \"{decoy}\"\n[toolchain]\nchannel = \"{real}\"\n",
    "[toolchain]\nchannel = \"{real}\"\ncomponents = [\"clippy\"]\n[profile.ci]\nchannel=\"{decoy}\"\n",
];

/// Spellings of the key and its value that TOML allows and rustup reads.
const SPELLED: [&str; 3] = [
    "[toolchain]\nchannel = '{real}'\n",
    "[toolchain]\n  channel = \"{real}\"\n",
    "[toolchain]\nchannel\t=\t\"{real}\"\n",
];

/// Runs the action's two toolchain steps over `text` and returns what is wrong
/// with them, or nothing: the pin resolves to `real` alone, the install step
/// admits `real` and uninstalls nothing else, and it refuses `other`.
fn judge(
    case: &str,
    text: &str,
    real: &str,
    other: &str,
) -> Result<Option<String>, Box<dyn Error>> {
    let scratch = Scratch::new(case)?;
    scratch.put("rust-toolchain.toml", text)?;
    scratch.put(
        "scripts/gate-lanes.toml",
        "[toolchain]\nrelease = \"1.100.1\"\nrelease_jobs = [\"ci.yml docs\"]\n",
    )?;
    scratch.put("installed", &format!("{real}-x86_64-unknown-linux-gnu\n"))?;
    scratch.logging_bin(
        "rustup",
        "if [ \"$1\" = toolchain ] && [ \"$2\" = list ]; then cat installed; fi\n",
    )?;
    let resolved = scratch.run(&resolve_body()?, &[("WARM", ""), ("ASKED", "")])?;
    let admitted = scratch.run(&pinned_body()?, &[("PIN", real)])?;
    let refused = scratch.run(&pinned_body()?, &[("PIN", other)])?;
    scratch.finish()?;
    let good = resolved.code == Some(0)
        && resolved.output == format!("toolchain={real}\n")
        && admitted.code == Some(0)
        && admitted.with_head("rustup", &["default"]).len() == 1
        && admitted.uninstalled().is_empty()
        && refused.code == Some(1)
        && refused.verbs("rustup").is_empty();
    if good {
        return Ok(None);
    }
    Ok(Some(format!(
        "{text:?}: resolve {:?} {:?} {:?}, install {:?} {:?}, other {:?} {:?}",
        resolved.code,
        resolved.output,
        resolved.stdout,
        admitted.code,
        admitted.calls,
        refused.code,
        refused.calls
    )))
}

#[test]
fn sim_a_toolchain_file_with_another_tables_channel_resolves_to_the_one_rustup_reads() -> TestResult
{
    // Story: a person adds a table that has its own `channel` key to
    // rust-toolchain.toml (rustup reads `[toolchain]` and ignores the rest). The
    // action's awk prints both, so the job's pin is two lines, GitHub rejects the
    // output, or the install step refuses a job that asks for the real channel.
    // The action must resolve to the table rustup reads, install that, and still
    // refuse a job that asks for the other.
    replay_sweep("decoy-tables", 8, |rng: &mut Rng, trace| {
        let real = nightly(rng);
        let decoy = another(&real)?;
        let shape = *rng.pick_named("shapes", &DECOYED)?;
        let text = shape.replace("{real}", &real).replace("{decoy}", &decoy);
        trace.record(&format!("{real} {decoy} {shape:?}"));
        match judge("adv-decoy", &text, &real, &decoy)? {
            None => Ok(()),
            Some(why) => refuse(why),
        }
    })
}

#[test]
fn sim_a_channel_spelled_the_way_toml_allows_still_resolves() -> TestResult {
    // Story: a person or a formatter writes the channel with single quotes (a TOML
    // literal string), or indents the key under its table. Rustup reads both; the
    // action's awk reads neither, finds no channel and every job in the repository
    // is red with "names no channel" for a file rustup accepts.
    replay_sweep("toml-spellings", 6, |rng: &mut Rng, trace| {
        let real = nightly(rng);
        let other = another(&real)?;
        let shape = *rng.pick_named("spellings", &SPELLED)?;
        let text = shape.replace("{real}", &real);
        trace.record(&format!("{real} {shape:?}"));
        match judge("adv-spelled", &text, &real, &other)? {
            None => Ok(()),
            Some(why) => refuse(why),
        }
    })
}
