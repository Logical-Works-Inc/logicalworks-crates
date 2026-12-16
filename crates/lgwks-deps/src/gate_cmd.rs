//! `lgwks-deps gate`: the one installable step that makes the `script!` path
//! bind in a consumer repository (#656).
//!
//! The checks exist as separate pieces a consumer would otherwise have to
//! assemble: `check` for the dependency register, `lgwks-ast script check`
//! for the refusals without compiling, `lgwks-ast scan --rule raw-process` for
//! a process started outside the `Supervisor` (#1160), `cargo clippy` for the `forbid` lints
//! the generated flows carry, and `lgwks-ast script diff` for the
//! architecture change against the base. This command runs them in that
//! order, prints one summary and exits once: 0 every applicable leg passed, 1
//! a leg failed, 2 the gate itself could not run. `--json` emits one document
//! for an agent instead of the human transcript.
//!
//! A leg that cannot run is `skipped`, named with its reason, and never
//! counted as passed: no `lgwks-ast` on `PATH` skips the three tool legs
//! (install `lgwks_ast` to run them), and no base revision skips the
//! architecture diff. Skips are visible in both renderings, so a green gate
//! with a skipped leg reads as what it is.
//!
//! Usage: `lgwks-deps gate [PATH] [--json] [--ast BIN] [--base REF|DIR]`.
//! `PATH` defaults to the working directory. `--ast` names the `lgwks-ast`
//! binary (default: `lgwks-ast` on `PATH`). `--base` names the revision or
//! directory the architecture diff reads as the base (default: `origin/main`
//! through the repository's git).

mod args;
#[path = "bin/shared/children.rs"]
mod children;
mod render;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use args::{GateArgError, parse_gate_args};
use children::{Captured, Children, Launch, STOPPED, TIMED_OUT, UNRUNNABLE};
use render::{render_human, render_json};

/// How long the clippy leg may run: a consumer workspace builds real code.
const CLIPPY_BOUND: Duration = Duration::from_secs(600);

/// How many trailing lines of the clippy log the gate keeps: clippy prints
/// its errors last, so the tail is the diagnosis and the head is buildup a
/// second run reproduces.
const CLIPPY_TAIL_LINES: usize = 200;

/// How long a script-tool leg may run: it reads source, it never builds.
const SCRIPT_BOUND: Duration = Duration::from_secs(120);

/// How long one git leg may run.
const GIT_BOUND: Duration = Duration::from_secs(60);

/// Whether a leg passed, failed, could not run, or had nothing to run on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The leg ran and passed.
    Pass,
    /// The leg ran and refused its subject.
    Fail,
    /// The leg had no tool or no base to run on, named with its reason.
    Skip,
    /// The leg could not run to a verdict.
    Error,
}

impl Verdict {
    /// The word both renderings use.
    const fn word(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Skip => "skip",
            Self::Error => "error",
        }
    }
}

/// One leg's outcome: its verdict, the one line that says why, and the full
/// transcript the human rendering prints for a leg that did not pass.
struct Leg {
    /// The leg's name.
    name: &'static str,
    /// What it came to.
    verdict: Verdict,
    /// One line: the refusal, the skip reason, or the pass note.
    detail: String,
    /// Everything the leg printed, for the human rendering.
    transcript: String,
}

impl Leg {
    /// A leg decided without running anything.
    fn decided(name: &'static str, verdict: Verdict, detail: String) -> Self {
        Self {
            name,
            verdict,
            detail: clip(&detail, 160),
            transcript: detail,
        }
    }

    /// A leg decided by a captured child: the summary is its last
    /// interesting line, the transcript is everything it printed.
    fn captured(name: &'static str, verdict: Verdict, ran: &Captured) -> Self {
        Self {
            name,
            verdict,
            detail: summarize(ran),
            transcript: transcript_of(ran),
        }
    }

    /// A leg decided by two in-memory buffers.
    fn buffered(name: &'static str, verdict: Verdict, out: &[u8], err: &[u8]) -> Self {
        Self::captured(
            name,
            verdict,
            &Captured {
                code: 0,
                stdout: String::from_utf8_lossy(out).into_owned(),
                stderr: String::from_utf8_lossy(err).into_owned(),
            },
        )
    }
}

/// The environment a leg's children see: inherited, minus what `cargo run`
/// exports about the crate it launched this gate for. Without that, a nested
/// `cargo clippy` fingerprints those values and rebuilds the world.
fn child_env() -> BTreeMap<String, String> {
    let mut env = children::inherited_env();
    children::forget_launched_crate(&mut env);
    env
}

/// Runs `argv` in `root` for at most `bound`, capturing what it prints.
fn capture(
    children: &Children,
    env: &BTreeMap<String, String>,
    root: &Path,
    argv: &[String],
    bound: Duration,
) -> Captured {
    children.capture(&Launch {
        argv,
        root,
        env,
        stdin: None,
        bound,
    })
}

/// The one-line summary of a captured child: its interesting last line, or
/// the code when it printed nothing.
fn summarize(captured: &Captured) -> String {
    match transcript_of(captured)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
    {
        Some(line) => clip(line, 160),
        None => format!("exit {}", captured.code),
    }
}

/// Everything a captured child printed, stdout then stderr.
fn transcript_of(captured: &Captured) -> String {
    if captured.stderr.is_empty() {
        captured.stdout.clone()
    } else if captured.stdout.is_empty() {
        captured.stderr.clone()
    } else {
        format!("{}\n{}", captured.stdout, captured.stderr)
    }
}

/// The first `max` characters of `line`; a summary is bounded like every
/// other output this gate files.
fn clip(line: &str, max: usize) -> String {
    let clipped: String = line.chars().take(max).collect();
    if clipped.len() < line.len() {
        format!("{clipped}...")
    } else {
        clipped
    }
}

/// The admission leg: the same audit `check` runs, through the library, so
/// the gate and the command cannot disagree about a register.
fn leg_admission(root: &Path) -> Leg {
    let mut out = Vec::new();
    let mut err = Vec::new();
    // An `ExitCode` comparison is the verdict, not a guess: `run_check`
    // reports success only when every authored external edge is owned.
    match super::run_check(Some(root), &None, false, &mut out, &mut err) {
        Ok(ExitCode::SUCCESS) => Leg::buffered("admission", Verdict::Pass, &out, &err),
        Ok(_) => Leg::buffered("admission", Verdict::Fail, &out, &err),
        Err(_) => Leg::buffered("admission", Verdict::Error, &out, &err),
    }
}

/// The doc-citation leg: the one implementation, called as a library.
///
/// Skips when the subject has no citation lock: pinning citations is adopted
/// by running `check-doc-citations --update`, and a repository that has not
/// adopted it has nothing for this leg to check.
fn leg_doc_citations(root: &Path) -> Leg {
    let options = lgwks_deps::doc_citations::Options::new(root.to_path_buf(), false, 5);
    library_leg(
        "doc-citations",
        &root.join("scripts/doc-citations.lock"),
        "no scripts/doc-citations.lock: adopt citation pinning with `check-doc-citations --update` to run this leg",
        |out, err| lgwks_deps::doc_citations::execute(&options, out, err),
    )
}

/// The requirements leg: the one implementation, called as a library.
///
/// Skips when the subject declares no requirements: a repository without a
/// `REQUIREMENTS.md` spine has nothing for this leg to hold unedited.
fn leg_requirements(root: &Path) -> Leg {
    library_leg(
        "requirements",
        &root.join("REQUIREMENTS.md"),
        "no REQUIREMENTS.md: nothing declares the normative sentences this leg pins",
        |out, err| lgwks_deps::requirements::execute(root, false, out, err),
    )
}

/// The spec-owner leg: the one implementation, called as a library.
///
/// Skips when the subject keeps no acceptance rows: ownership is a row
/// requiring an id, and a repository without the table has neither.
fn leg_spec_owners(root: &Path) -> Leg {
    library_leg(
        "spec-owners",
        &root.join("docs/acceptance/t-rows.toml"),
        "no docs/acceptance/t-rows.toml: nothing requires the spec ids this leg owns",
        |out, err| lgwks_deps::spec_owners::execute(root, out, err),
    )
}

/// A leg whose check is a library entry: skipped with `absent` when the
/// subject lacks `marker`, else exit 0 passes, any other exit fails, and an
/// entry that could not run is an error.
fn library_leg<E>(
    name: &'static str,
    marker: &Path,
    absent: &str,
    run: impl FnOnce(&mut Vec<u8>, &mut Vec<u8>) -> Result<u8, E>,
) -> Leg {
    if !marker.is_file() {
        return Leg::decided(name, Verdict::Skip, absent.to_owned());
    }
    let mut out = Vec::new();
    let mut err = Vec::new();
    let verdict = match run(&mut out, &mut err) {
        Ok(0) => Verdict::Pass,
        Ok(_) => Verdict::Fail,
        Err(_) => Verdict::Error,
    };
    Leg::buffered(name, verdict, &out, &err)
}

/// Whether the tool at `argv[0]` exists: a probe that asks nothing of the
/// subject, so a missing tool reads as missing rather than as a verdict
/// about the repository.
fn tool_present(children: &Children, env: &BTreeMap<String, String>, tool: &str) -> bool {
    // `--help` is the lightest probe with a stable success contract; a tool
    // that cannot even print its usage is not installed enough to gate with.
    let argv = vec![tool.to_owned(), "--help".to_owned()];
    let probed = capture(children, env, Path::new("."), &argv, GIT_BOUND);
    probed.code == 0
}

/// What the script legs run with: the owned children, their environment,
/// the subject and the `lgwks-ast` tool.
#[derive(Clone, Copy)]
struct Script<'run> {
    /// The children every launch is owned by.
    children: &'run Children,
    /// The environment the children see.
    env: &'run BTreeMap<String, String>,
    /// The subject repository.
    root: &'run Path,
    /// The `lgwks-ast` tool to run.
    ast: &'run str,
}

/// The skip a script leg named `name` reports when the tool is not installed,
/// or `None` when it is.
fn ast_missing(script: Script<'_>, name: &'static str) -> Option<Leg> {
    let Script {
        children, env, ast, ..
    } = script;
    (!tool_present(children, env, ast)).then(|| {
        Leg::decided(
            name,
            Verdict::Skip,
            format!("{ast} is not installed: install lgwks_ast to run the script legs"),
        )
    })
}

/// A leg named `name` that runs `lgwks-ast` with `verb` over the consumer
/// root: status 0 passes, `refused` (the tool's own refusal contract) fails,
/// and any other status is the leg failing to run, never a pass.
fn tool_leg(script: Script<'_>, name: &'static str, verb: &[&str], refused: i32) -> Leg {
    if let Some(skip) = ast_missing(script, name) {
        return skip;
    }
    let Script {
        children,
        env,
        root,
        ast,
    } = script;
    let mut argv = vec![ast.to_owned()];
    argv.extend(verb.iter().map(|word| (*word).to_owned()));
    argv.push(root.to_string_lossy().into_owned());
    let ran = capture(children, env, root, &argv, SCRIPT_BOUND);
    let verdict = match ran.code {
        0 => Verdict::Pass,
        code if code == refused => Verdict::Fail,
        _ => Verdict::Error,
    };
    Leg::captured(name, verdict, &ran)
}

/// The script-check leg: what the language refuses, read without compiling.
/// Exit 2 is the tool's refusal (a script is refused, or a file could not be
/// read).
fn leg_script_check(script: Script<'_>) -> Leg {
    tool_leg(script, "script-check", &["script", "check"], 2)
}

/// The raw-process leg: no process `Command` built by hand anywhere in the
/// consumer, test code included (#1160 G3). The tests of two consumers started
/// their servers that way, and a SIGKILL left them holding a 24 GB Mac for
/// hours; a `ProcessSpec` handed to the `lgwks_runtime` `Supervisor` is the owner.
/// Exit 1 is the scan's finding; 2 is a file it could not read.
fn leg_raw_process(script: Script<'_>) -> Leg {
    tool_leg(script, "raw-process", &["scan", "--rule", "raw-process"], 1)
}

/// The clippy leg: the `forbid` lints the generated flows carry only bite
/// under clippy, so a runner that only builds never sees them.
///
/// Streams into a log file rather than a buffer: a workspace with
/// diagnostics prints megabytes, and the gate files the last
/// [`CLIPPY_TAIL_LINES`] lines, which is where clippy puts its errors.
fn leg_clippy(children: &Children, env: &BTreeMap<String, String>, root: &Path) -> Leg {
    let log = match clippy_log(root) {
        Ok(log) => log,
        Err(reason) => {
            return Leg::decided(
                "clippy",
                Verdict::Error,
                format!(
                    "no log file could be claimed, so the clippy leg has nowhere to stream: {reason}"
                ),
            );
        }
    };
    let file = match std::fs::File::create(&log) {
        Ok(file) => file,
        Err(error) => {
            return Leg::decided(
                "clippy",
                Verdict::Error,
                format!(
                    "the clippy log {} could not be written: {error}",
                    log.display()
                ),
            );
        }
    };
    let code = children.run(
        &Launch {
            argv: &[
                "cargo".to_owned(),
                "clippy".to_owned(),
                "--locked".to_owned(),
                "--all-targets".to_owned(),
                "--".to_owned(),
                "-D".to_owned(),
                "warnings".to_owned(),
            ],
            root,
            env,
            stdin: None,
            bound: CLIPPY_BOUND,
        },
        Some(&file),
    );
    drop(file);
    let transcript = clippy_tail(&log);
    if let Err(error) = std::fs::remove_file(&log) {
        lgwks_std::trace::debug!(%error, path = ?log, "the clippy log could not be removed");
    }
    if code == UNRUNNABLE {
        return Leg::decided(
            "clippy",
            Verdict::Error,
            "cargo could not be started: the gate audits Rust, and without cargo it cannot"
                .to_owned(),
        );
    }
    if code == STOPPED {
        return Leg::decided(
            "clippy",
            Verdict::Error,
            "the gate stopped before clippy ran".to_owned(),
        );
    }
    // Clippy's own exit is the verdict: the flow `forbid` lints are errors
    // under `-D warnings`, so a refusal reads as a failure, not as noise.
    let mut leg = Leg::decided(
        "clippy",
        if code == 0 {
            Verdict::Pass
        } else if code == TIMED_OUT {
            Verdict::Error
        } else {
            Verdict::Fail
        },
        summarize_transcript(&transcript),
    );
    leg.transcript = transcript;
    leg
}

/// 64 bits from the one entropy source, `lgwks_std::random`. This crate takes
/// `random` off wasm (INV-RANDOM-1), where no gate child can spawn
/// either, so there it is `None` and each caller skips with its reason.
#[cfg(not(target_family = "wasm"))]
fn gate_bits() -> Option<[u8; 8]> {
    lgwks_std::random::bytes::<8>().ok()
}

/// No entropy source on wasm: see the native `gate_bits`.
#[cfg(target_family = "wasm")]
fn gate_bits() -> Option<[u8; 8]> {
    None
}

/// The clippy log's path: 64 random bits under the subject's target
/// directory, so two gates never share one and no build output lands in the
/// repository. The directory is created: a fresh checkout has no `target`
/// until cargo makes one, and the log must exist before clippy runs.
///
/// A refusal names why, so the leg reports the cause rather than a bare
/// "no log file": a `target` that is a regular file, or a directory the user
/// cannot write, is the user's to fix and has to say so.
fn clippy_log(root: &Path) -> Result<PathBuf, LogClaimError> {
    let Some(bits) = gate_bits() else {
        lgwks_std::trace::warn!("no entropy source can name a unique clippy log file");
        return Err(LogClaimError::NoEntropy);
    };
    let dir = root.join("target");
    if let Err(error) = std::fs::create_dir_all(&dir) {
        lgwks_std::trace::warn!(%error, path = ?dir, "the clippy log directory could not be created");
        return Err(LogClaimError::Directory { dir, error });
    }
    Ok(dir.join(format!(
        "lgwks-gate-clippy-{:016x}.log",
        u64::from_le_bytes(bits)
    )))
}

/// Why the clippy leg could not claim a log file.
#[derive(Debug)]
enum LogClaimError {
    /// No entropy source names a unique file (the wasm build has none).
    NoEntropy,
    /// The subject's `target` directory could not be created.
    Directory {
        /// The directory the leg tried to make.
        dir: PathBuf,
        /// The operating system's refusal.
        error: std::io::Error,
    },
}

impl core::fmt::Display for LogClaimError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            Self::NoEntropy => f.write_str("no entropy source can name a unique log file"),
            Self::Directory { ref dir, ref error } => write!(
                f,
                "the log directory could not be created ({error}): {}",
                dir.display()
            ),
        }
    }
}

/// The log's last [`CLIPPY_TAIL_LINES`] lines, or the code when it is empty.
fn clippy_tail(log: &Path) -> String {
    let text = match std::fs::read_to_string(log) {
        Ok(text) => text,
        Err(error) => {
            lgwks_std::trace::debug!(%error, path = ?log, "the clippy log could not be read");
            String::new()
        }
    };
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines
        .iter()
        .rev()
        .take(CLIPPY_TAIL_LINES)
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if tail.trim().is_empty() {
        "clippy printed nothing".to_owned()
    } else {
        tail
    }
}

/// The one-line summary of a transcript: its last interesting line.
fn summarize_transcript(transcript: &str) -> String {
    match transcript
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
    {
        Some(line) => clip(line, 160),
        None => "clippy printed nothing".to_owned(),
    }
}

/// A scratch directory no other gate run holds: 64 random bits under the
/// subject's target directory, claimed with an exclusive `create_dir`, so two
/// gates on one machine never share one. `None` when no entropy answers (then
/// the architecture leg skips with its reason rather than gating on a
/// directory it cannot claim).
fn scratch_dir(root: &Path) -> Option<PathBuf> {
    let bits = gate_bits()?;
    let candidate = root.join(format!(
        "target/lgwks-gate-base-{:016x}",
        u64::from_le_bytes(bits)
    ));
    std::fs::create_dir(&candidate).ok().map(|()| candidate)
}

/// The base revision exported beside the subject, or the skip reason when no
/// base can be produced. A directory base is used as given; a revision is
/// exported with a detached worktree, which needs only git, and removed
/// afterwards whether or not the diff ran.
fn export_base(
    children: &Children,
    env: &BTreeMap<String, String>,
    root: &Path,
    base: &str,
) -> Result<PathBuf, NoBase> {
    if Path::new(base).is_dir() {
        return Ok(PathBuf::from(base));
    }
    let sha_argv = vec![
        "git".to_owned(),
        "merge-base".to_owned(),
        "HEAD".to_owned(),
        base.to_owned(),
    ];
    let sha = capture(children, env, root, &sha_argv, GIT_BOUND);
    if sha.code != 0 {
        return no_base(format!(
            "no base: `git merge-base HEAD {base}` did not succeed — pass a directory to --base to diff against it"
        ));
    }
    let Some(revision) = sha
        .stdout
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    else {
        return no_base(format!(
            "no base: `git merge-base HEAD {base}` printed no revision"
        ));
    };
    let Some(dir) = scratch_dir(root) else {
        return no_base("no base: no scratch directory could be claimed".to_owned());
    };
    let add = capture(
        children,
        env,
        root,
        &[
            "git".to_owned(),
            "worktree".to_owned(),
            "add".to_owned(),
            "--detach".to_owned(),
            dir.to_string_lossy().into_owned(),
            revision.to_owned(),
        ],
        GIT_BOUND,
    );
    if add.code != 0 {
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            lgwks_std::trace::debug!(%error, path = ?dir, "a failed base export left its scratch directory");
        }
        return no_base(format!(
            "no base: the {base} revision ({}) could not be checked out: {}",
            clip(revision, 40),
            summarize(&add)
        ));
    }
    Ok(dir)
}

/// Why no base could be produced: the architecture leg skips with this reason,
/// which names what to pass instead.
#[derive(Debug)]
struct NoBase {
    /// The skip reason the leg reports.
    reason: String,
}

/// Logs `reason` where the base could not be produced, then hands it back.
fn no_base(reason: String) -> Result<PathBuf, NoBase> {
    lgwks_std::trace::debug!(reason = %reason, "gate: the architecture leg has no base");
    Err(NoBase { reason })
}

/// The architecture leg: the structural change between the base and the
/// subject, failing on a widening no `// lgwks-architecture-approved:
/// <reason>` line approves.
fn leg_arch_diff(script: Script<'_>, base: &str) -> Leg {
    if let Some(skip) = ast_missing(script, "arch-diff") {
        return skip;
    }
    let Script {
        children,
        env,
        root,
        ast,
    } = script;
    let based = match export_base(children, env, root, base) {
        Ok(dir) => dir,
        Err(NoBase { reason }) => {
            return Leg::decided("arch-diff", Verdict::Skip, reason);
        }
    };
    // A directory base is the caller's, and stays; an exported worktree is
    // the gate's, and goes whatever the diff says.
    let owned = based.to_string_lossy() != base;
    let argv = vec![
        ast.to_owned(),
        "script".to_owned(),
        "diff".to_owned(),
        based.to_string_lossy().into_owned(),
        root.to_string_lossy().into_owned(),
    ];
    let ran = capture(children, env, root, &argv, SCRIPT_BOUND);
    if owned {
        let removal = capture(
            children,
            env,
            root,
            &[
                "git".to_owned(),
                "worktree".to_owned(),
                "remove".to_owned(),
                "--force".to_owned(),
                based.to_string_lossy().into_owned(),
            ],
            GIT_BOUND,
        );
        if removal.code != 0 {
            lgwks_std::trace::debug!(code = ?removal.code, "arch-diff: the exported worktree was not removed");
        }
    }
    // The diff tool's own contract: 0 nothing widens unapproved, 1 a
    // widening stands without its approval line, 2 the comparison itself
    // could not run.
    Leg::captured(
        "arch-diff",
        match ran.code {
            0 => Verdict::Pass,
            1 => Verdict::Fail,
            _ => Verdict::Error,
        },
        &ran,
    )
}

/// Runs every leg in order: admission, citations, requirements, owners, then
/// the script legs and clippy that need tools outside this binary.
fn run_legs(root: &Path, ast: &str, base: &str) -> Vec<Leg> {
    let children = Children::new(false);
    let env = child_env();
    let script = Script {
        children: &children,
        env: &env,
        root,
        ast,
    };
    let legs = vec![
        leg_admission(root),
        leg_doc_citations(root),
        leg_requirements(root),
        leg_spec_owners(root),
        leg_script_check(script),
        leg_raw_process(script),
        leg_clippy(&children, &env, root),
        leg_arch_diff(script, base),
    ];
    children.stop_all();
    children.finish();
    legs
}

/// The gate's exit: 0 every applicable leg passed, 1 a leg failed, 2 a leg
/// errored or the gate was misused. A skip is neither: it is named, and it is
/// not evidence.
fn gate_code(legs: &[Leg]) -> ExitCode {
    if legs.iter().any(|leg| leg.verdict == Verdict::Error) {
        ExitCode::from(2)
    } else if legs.iter().any(|leg| leg.verdict == Verdict::Fail) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Handles `gate`, keeping the argument parsing out of the legs.
pub(crate) fn handle_gate(
    args: &[String],
    out: &mut impl io::Write,
    err: &mut impl io::Write,
) -> io::Result<ExitCode> {
    let options = match parse_gate_args(args) {
        Ok(options) => options,
        Err(GateArgError(reason)) => {
            if reason == "help" {
                return super::handle_help(out);
            }
            writeln!(err, "lgwks-deps: {reason}\n")?;
            write!(err, "{}", super::USAGE)?;
            return Ok(ExitCode::from(2));
        }
    };
    let legs = run_legs(&options.target, &options.ast, &options.base);
    if options.json {
        write!(
            out,
            "{}",
            render_json(&options.target, &options.base, &legs)
        )?;
    } else {
        render_human(&options.target, &legs, out)?;
    }
    Ok(gate_code(&legs))
}
