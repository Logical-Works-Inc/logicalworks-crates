//! The tick rig's command line: the switches it knows, and the scenario filter.
//!
//! A switch the rig does not know is refused before anything runs: a mistyped
//! `--alloc-reprot` that silently ran the whole suite would report numbers for a
//! run nobody asked for (`sim_an_invented_switch_is_refused_and_does_not_run_the_whole_suite`).

use crate::error::BenchError;

/// The switches that take no value.
const SWITCHES: [&str; 3] = ["--capcheck-only", "--alloc-report", "--profile"];

/// The flags that carry their value after `=`.
const VALUED: [&str; 2] = ["--scenario=", "--json="];

/// Refuse the first argument that is not a switch, a valued flag, or the name
/// after a bare `--scenario`.
///
/// # Errors
///
/// [`BenchError::UnknownFlag`] naming that argument.
pub(crate) fn check_flags(args: &[String]) -> Result<(), BenchError> {
    let mut after_scenario = false;
    for arg in args {
        let known = after_scenario
            || arg == "--scenario"
            || SWITCHES.contains(&arg.as_str())
            || VALUED.iter().any(|prefix| arg.starts_with(prefix));
        if !known {
            let refusal = BenchError::UnknownFlag(arg.clone());
            lgwks_std::trace::warn!(error = ?refusal, "main: refusing an argument");
            return Err(refusal);
        }
        after_scenario = !after_scenario && arg == "--scenario";
    }
    Ok(())
}

/// The scenario name `args` filter on, if any.
///
/// Both spellings, `--scenario NAME` and `--scenario=NAME`: the issue and
/// `bench/README.md` write the first, and a command that silently ignored its
/// filter would report every row without saying so.
///
/// # Errors
///
/// [`BenchError::MissingArg`] when `--scenario` is the last argument.
pub(crate) fn scenario_filter(args: &[String]) -> Result<Option<String>, BenchError> {
    match args.iter().position(|arg| arg == "--scenario") {
        Some(index) => match args.get(index.saturating_add(1)) {
            Some(value) => Ok(Some(value.clone())),
            None => {
                let refusal = BenchError::MissingArg;
                lgwks_std::trace::warn!(error = ?refusal, "main: refusing a filter with no name");
                Err(refusal)
            }
        },
        None => Ok(args
            .iter()
            .find_map(|arg| arg.strip_prefix("--scenario="))
            .map(str::to_owned)),
    }
}
