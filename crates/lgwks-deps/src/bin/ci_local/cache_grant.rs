//! Whether rust-cache saves the build of a job this run failed.
//!
//! A warm run of a toolchain bump (#1371) saves no failed job's build: a compile
//! that stopped part way would pin a partial build under the bump's exact key, and
//! no later run replaces an exact hit. A job whose every lane passed and whose only
//! failure is [`super::WALL_BUDGET`] built everything, though: warm run 50515789390
//! compiled the docs.rs row whole in 307.8 s and saved nothing, so that row stayed
//! cold in the merge queue. Such a run turns saving back on, and a later refused
//! lane in the same job turns it off again.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::Path;

use super::console::Console;

/// Swatinem/rust-cache v2 exports this from its restore step and saves after a
/// failure only while it reads `true` (its action.yml `post-if`). hosted-rust
/// sets it `false` on a warm run alone.
const SAVE_FAILED: &str = "CACHE_ON_FAILURE";
/// Written beside a grant, so only a grant this job made is taken back.
const GRANTED: &str = "LGWKS_SLOW_BUILD_KEPT";

/// The lines a run owes `$GITHUB_ENV`, from the two variables as the job holds
/// them, whether a lane was refused, and whether the run broke its wall budget.
fn owed(
    save_failed: Option<&OsStr>,
    granted: Option<&OsStr>,
    refused: bool,
    slow: bool,
) -> Option<&'static str> {
    if refused {
        return (granted == Some(OsStr::new("true"))).then_some("CACHE_ON_FAILURE=false\n");
    }
    (slow && save_failed == Some(OsStr::new("false")))
        .then_some("CACHE_ON_FAILURE=true\nLGWKS_SLOW_BUILD_KEPT=true\n")
}

/// Appends what the run owes to the file `$GITHUB_ENV` names; outside Actions it
/// does nothing. A failed write is printed: the run already exits 1.
pub(crate) fn settle(console: &Console, refused: bool, slow: bool) {
    let save_failed = std::env::var_os(SAVE_FAILED);
    let granted = std::env::var_os(GRANTED);
    let Some(lines) = owed(save_failed.as_deref(), granted.as_deref(), refused, slow) else {
        return;
    };
    let Some(env_file) = std::env::var_os("GITHUB_ENV") else {
        return;
    };
    if let Err(error) = append(Path::new(&env_file), lines) {
        console.warn(&format!(
            "ci-local: could not write {SAVE_FAILED} to $GITHUB_ENV: {error}"
        ));
    }
}

/// Appends `lines` to an existing file; Actions creates `$GITHUB_ENV` per step.
fn append(path: &Path, lines: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(path)?;
    file.write_all(lines.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::owed;

    /// The lines that turn saving on and mark the grant.
    const GRANT: Option<&str> = Some("CACHE_ON_FAILURE=true\nLGWKS_SLOW_BUILD_KEPT=true\n");
    /// The line that turns saving off again.
    const SAVE_OFF: Option<&str> = Some("CACHE_ON_FAILURE=false\n");

    #[test]
    fn only_a_warm_run_that_built_everything_and_ran_slow_turns_saving_on() {
        let off = Some(OsStr::new("false"));
        let on = Some(OsStr::new("true"));
        let odd = Some(OsStr::new("FALSE"));
        assert_eq!(
            owed(off, None, false, true),
            GRANT,
            "warm, every lane passed, slow"
        );
        assert_eq!(
            owed(off, None, false, false),
            None,
            "a passing run needs no grant"
        );
        assert_eq!(
            owed(on, None, false, true),
            None,
            "a run that already saves failures"
        );
        assert_eq!(
            owed(None, None, false, true),
            None,
            "no rust-cache step in the job"
        );
        assert_eq!(
            owed(odd, None, false, true),
            None,
            "only rust-cache's own spelling"
        );
        assert_eq!(
            owed(off, None, true, true),
            None,
            "a refused lane may have stopped the compile"
        );
        assert_eq!(
            owed(off, None, true, false),
            None,
            "a refused lane with no grant owes nothing"
        );
    }

    #[test]
    fn a_refused_lane_takes_back_only_a_grant_this_job_made() {
        let on = Some(OsStr::new("true"));
        let off = Some(OsStr::new("false"));
        assert_eq!(
            owed(on, on, true, false),
            SAVE_OFF,
            "granted earlier, refused now"
        );
        assert_eq!(
            owed(on, on, true, true),
            SAVE_OFF,
            "granted earlier, refused and slow now"
        );
        assert_eq!(
            owed(on, None, true, false),
            None,
            "a run that saved failures from the start keeps saving"
        );
        assert_eq!(
            owed(on, off, true, false),
            None,
            "a marker that is not `true` is no grant"
        );
        assert_eq!(
            owed(on, on, false, true),
            None,
            "a second slow pass needs nothing new"
        );
    }
}
