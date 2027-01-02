//! The release job against a chatty registry client, a bump patch that forges a pin
//! move, and a GitHub that loses a reply or a runner at any call.

use crate::ci_two_speed::step_body;
use crate::sim_rust_release_bump::{HERE, read_step};
use crate::sim_rust_release_jobs::misjudged;
use crate::toolchain_box::{Scratch, TestResult, read};

const WORKFLOW: &str = ".github/workflows/rust-release.yml";
const CHANNEL: &str = "[pkg.rust]\nversion = \"1.102.0 (beef 2026-01-01)\"\n";

// A docker that answers and also grumbles on stderr has still answered.
#[test]
fn sim_a_warning_beside_the_digest_does_not_stop_the_bump() -> TestResult {
    let digest = format!("sha256:{}", "b".repeat(64));
    let mut wrong = Vec::new();
    for noise in [
        "WARNING: Error loading config file: permission denied",
        "time=\"2027-01-01T00:00:00Z\" level=warning msg=\"retrying\"",
        "DEPRECATED: the legacy builder will be removed",
    ] {
        let docker = format!("echo '{noise}' >&2\necho {digest}\n");
        let ran = read_step("release-adversary-noise", CHANNEL, &docker)?;
        if ran.code != Some(0) || ran.output != format!("version=1.102.0\ndigest={digest}\n") {
            wrong.push(format!("{noise}: exit {:?} {}", ran.code, ran.stdout));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// Commits, in both copies, a workflow whose words and pins no bump has cause to move.
const WORDS: &str = r#"for dir in ../tree .; do
  printf 'env:\n  DIGEST: x\n  RELEASE: y\ntool: 1.102.0\nother: img@%s\n' "${DIGEST}" > "${dir}/.github/workflows/words.yml"
  git -C "${dir}" add .github/workflows/words.yml
  git -C "${dir}" commit -qm words -- .github/workflows/words.yml
done
edit() { sed -e "$1" .github/workflows/words.yml > ../next; cat ../next > .github/workflows/words.yml; }
"#;

/// Hunks beside a whole bump, none of which moves the old pin to the new one.
const FORGED: [[&str; 2]; 4] = [
    ["a key named DIGEST", r#"edit "s/DIGEST:/${DIGEST}:/""#],
    ["a key named RELEASE", "edit 's/RELEASE:/1.102.0:/'"],
    ["a pin taken back", r"edit 's/1\.102\.0/1.101.0/'"],
    ["an image taken back", r#"edit "s/${DIGEST}/${HELD}/""#],
];

// A build script forges hunks that read as pins only after the check blanks both sides.
#[test]
fn sim_a_hunk_that_does_not_move_old_to_new_never_reaches_the_token() -> TestResult {
    let mut cases = vec![("the pins alone", ":", true)];
    cases.extend(FORGED.map(|[name, change]| (name, change, false)));
    let wrong = misjudged("release-adversary-forge", WORDS, &cases)?;
    assert!(wrong.is_empty(), "the token job misjudged: {wrong:#?}");
    Ok(())
}

/// A git that fails or kills its caller at `FAULT`, before or after doing the work.
const FAKE_GIT: &str = r#"step="$1"
if [ "$1" = push ] && [ "$3" = --delete ]; then step=delete; fi
if [ "$step" = "${FAULT}" ]; then
  if [ "${WHEN}" = after ]; then /usr/bin/git "$@" >/dev/null 2>&1; fi
  if [ "${HOW}" = dies ]; then kill -9 "$PPID"; fi
  exit 1
fi
exec /usr/bin/git "$@"
"#;

/// A GitHub that keeps one pull request in a file and loses replies the same way.
const FAKE_GH: &str = r#"case "$1 $2" in
  'api '*) step=api ;;
  *) step="$2" ;;
esac
effect() {
  case "$step" in
    create)
      /usr/bin/git -C "${ROOT}/origin.git" rev-parse -q --verify "refs/heads/bot/rust-1.102.0" >/dev/null || exit 1
      echo '[{"state":"open","auto_merge":null}]' > "${ROOT}/prs.json" ;;
    merge) echo '[{"state":"open","auto_merge":{}}]' > "${ROOT}/prs.json" ;;
  esac
}
if [ "$step" = "${FAULT}" ]; then
  if [ "${WHEN}" = after ]; then effect; fi
  if [ "${HOW}" = dies ]; then kill -9 "$PPID"; fi
  exit 1
fi
effect
case "$step" in
  api) jq -r "$4" "${ROOT}/prs.json" ;;
  create) echo https://github.test/pull/7 ;;
esac
"#;

/// The remote before the first day, with a dead run's branch when `START` says so.
const ORIGIN: &str = r#"set -e
echo '[]' > prs.json
git init -q --bare -b main origin.git
git clone -q origin.git first 2>/dev/null
cd first
echo old > pin
git add pin
git commit -qm first
/usr/bin/git push -q origin HEAD:main
if [ "${START}" = orphan ]; then
  git commit -qm dead --allow-empty
  /usr/bin/git push -q origin HEAD:refs/heads/bot/rust-1.102.0
fi
"#;

/// GitHub closes a pull request whose head branch is gone; prints what it holds.
const GITHUB: &str = r#"if ! git -C origin.git rev-parse -q --verify refs/heads/bot/rust-1.102.0 >/dev/null; then
  sed 's/open/closed/' prs.json > next
  cat next > prs.json
fi
cat prs.json
"#;

/// A git identity that reads no person's settings.
const PLAIN: [(&str, &str); 5] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("EMAIL", "seed@test.invalid"),
    ("GIT_AUTHOR_NAME", "seed"),
    ("GIT_COMMITTER_NAME", "seed"),
];

// GitHub drops a reply, or the runner dies, at every call in turn; tomorrow's run
// must end queued, or be red over an open pull request, and never green over nothing.
#[test]
fn sim_any_call_lost_today_is_never_forgotten_tomorrow() -> TestResult {
    let step = step_body(&read(WORKFLOW)?, "Open the pull request and queue it")?;
    let mut wrong = Vec::new();
    let mut cases = Vec::new();
    for fault in ["ls-remote", "delete", "push", "api", "create", "merge"] {
        for start in ["clean", "orphan"] {
            for (how, when) in [("fails", "before"), ("fails", "after"), ("dies", "before")] {
                cases.push((fault, start, how, when));
            }
            cases.push((fault, start, "dies", "after"));
        }
    }
    for (fault, start, how, when) in cases {
        let scratch = Scratch::new("release-adversary-lost")?;
        scratch.bin("git", FAKE_GIT)?;
        scratch.bin("gh", FAKE_GH)?;
        let mut env = HERE.to_vec();
        env.extend(PLAIN);
        env.extend([("GH_TOKEN", "t"), ("START", start), ("FAULT", "none")]);
        let seeded = scratch.run(ORIGIN, &env)?;
        assert_eq!(seeded.code, Some(0), "{}", seeded.stderr);
        let mut last = (None, String::new());
        let mut prs = String::new();
        for (clone, date, broken) in [
            ("day1", "2027-01-01T05:17:00Z", fault),
            ("day2", "2027-01-02T05:17:00Z", "none"),
        ] {
            // A new runner each day, with the bump staged as the step before leaves it.
            // The last `exit` keeps a shell above the last call, so a death is its own.
            let body = format!(
                "export ROOT=\"$PWD\"\ngit clone -q origin.git {clone}\ncd {clone}\necho new > pin\ngit add pin\n{step}\nexit 0\n"
            );
            let mut today = env.clone();
            today.extend([
                ("FAULT", broken),
                ("WHEN", when),
                ("HOW", how),
                ("GIT_COMMITTER_DATE", date),
            ]);
            let ran = scratch.run(&body, &today)?;
            last = (ran.code, format!("{}{}", ran.stdout, ran.stderr));
            prs = scratch.run(GITHUB, &env)?.stdout;
        }
        let (code, said) = last;
        let open = prs.contains(r#""state":"open""#);
        let queued = open && prs.contains(r#""auto_merge":{}"#);
        let waiting = open && prs.contains(r#""auto_merge":null"#);
        let told = said.contains("nothing will merge it");
        if !((queued && code == Some(0)) || (waiting && code == Some(1) && told)) {
            wrong.push(format!(
                "{start} {fault} {when} {how}: exit {code:?} {prs} {said}"
            ));
        }
        scratch.finish()?;
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}
