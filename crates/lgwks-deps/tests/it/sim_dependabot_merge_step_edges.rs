//! The Dependabot merge step's script, run under bash at the edges of what the runner hands it:
//! a secret that is only white space, and an address that could be read as an option.
//!
//! Source: `.github/workflows/dependabot-merge.yml` refuses an empty secret with a red run that
//! names it, then runs `gh pr merge --auto "${PR}"`. `sim_dependabot_merge_run` holds the empty
//! secret, hostile addresses as one argument, and two secrets leaving one trace. These journeys
//! hold the neighbours: the secret a person stored with nothing in it, which the empty-string
//! guard lets through to a `gh` that then fails with words that name nothing, and an address
//! that begins with a dash.

use crate::merge_box::{Ran, run_step};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim_dependabot_merge::{committed, run_script};
use crate::workflow_text::Verdict;

/// A pull request address the bot's event would carry.
const URL: &str = "https://github.com/o/r/pull/41";

/// The step's script, as committed.
fn script() -> Result<String, Failure> {
    let (_, script) = run_script(&committed()?)?;
    Ok(script)
}

/// Fail unless `ran` is the red run that names the secret and called nothing.
fn ensure_names_the_secret(ran: &Ran, story: &str) -> Verdict {
    if ran.code != Some(1) {
        return refuse(format!(
            "{story}: the step ended {:?}, the promise is 1 (calls {:?})",
            ran.code, ran.calls
        ));
    }
    if !ran.said.contains("::error::") || !ran.said.contains("DEPENDABOT_MERGE_TOKEN") {
        return refuse(format!(
            "{story}: the refusal does not name the secret: {:?}",
            ran.said
        ));
    }
    if !ran.calls.is_empty() || !ran.tripped.is_empty() {
        return refuse(format!(
            "{story}: gh was called or a tripwire fired: {:?} {:?}",
            ran.calls, ran.tripped
        ));
    }
    Ok(())
}

#[test]
fn sim_a_secret_of_nothing_but_white_space_is_refused_like_a_missing_one() -> Result<(), Failure> {
    // A Director pastes the token into the secret box and the box keeps a lone newline, a space
    // or a tab: GitHub hands the step a variable that is not empty, so the guard passes and gh
    // is asked to merge with a blank credential. The run must go red naming the secret, with the
    // same words as the empty one, and gh must never be called.
    let script = script()?;
    let empty = run_step(&script, Some(""), URL, "edge-empty")?;
    ensure_names_the_secret(&empty, "the empty secret")?;
    for (story, token) in [
        ("one space", " "),
        ("a tab", "\t"),
        ("a newline", "\n"),
        ("a Windows line end", "\r\n"),
        ("a padded newline", " \n "),
    ] {
        let ran = run_step(&script, Some(token), URL, "edge-blank")?;
        ensure_names_the_secret(&ran, story)?;
        if ran.said != empty.said {
            return refuse(format!(
                "{story}: the refusal words differ from the empty secret's: {:?} against {:?}",
                ran.said, empty.said
            ));
        }
    }
    replay_sweep("blank secrets", 16, |rng, trace| {
        let pieces = [" ", "\t", "\n", "\r", "\u{b}", "\u{c}"];
        let mut token = String::new();
        for _ in 0..rng.between(1, 8) {
            token.push_str(rng.pick_named("white space", &pieces)?);
        }
        let ran = run_step(&script, Some(&token), URL, "edge-blank-seeded")?;
        ensure_names_the_secret(&ran, &format!("the secret {token:?}"))?;
        trace.record(&token);
        Ok(())
    })
}

#[test]
fn sim_an_address_that_begins_with_a_dash_is_never_read_by_gh_as_an_option() -> Result<(), Failure>
{
    // The address is text another system wrote. If one ever began with a dash, `gh pr merge
    // --auto --admin` would bypass the queue it exists to wait for: the step must either refuse
    // without calling gh, or hand gh the address after `--` so it can only be an operand.
    let script = script()?;
    let clean = run_step(&script, Some("tok"), URL, "edge-clean")?;
    if clean.code != Some(0) || clean.calls.len() != 1 {
        return refuse(format!("the control did not merge once: {clean:?}"));
    }
    let mut loose = Vec::new();
    for address in [
        "--admin",
        "--delete-branch",
        "-d",
        "-R=evil/fork",
        "--body=x",
        "--repo",
        "-",
        "--auto=false",
    ] {
        let ran = run_step(&script, Some("tok"), address, "edge-dash")?;
        if !ran.tripped.is_empty() {
            loose.push(format!("{address}: a tripwire fired"));
        }
        for call in &ran.calls {
            let marker = call.iter().position(|word| word == "--");
            let place = call.iter().position(|word| word == address);
            let guarded = matches!((marker, place), (Some(before), Some(after)) if before < after);
            if place.is_some() && !guarded {
                loose.push(format!("{address}: gh was given {call:?}"));
            }
        }
        if ran.calls.is_empty() && ran.code == Some(0) {
            loose.push(format!("{address}: the step passed without merging"));
        }
    }
    if loose.is_empty() {
        Ok(())
    } else {
        refuse(format!("addresses read as options:\n{}", loose.join("\n")))
    }
}
