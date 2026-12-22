//! Simulation family: the supervisor's own wrappers are never chosen by the child's `PATH`.
//!
//! A confined spawn runs `sandbox-exec`, `bwrap` or `unshare` (with its `mount` and `setpriv`) in
//! front of the payload, and a gated spawn runs `sh` in front of it. Those wrappers are the
//! supervisor's: they hold the confinement and the start gate. The spec's environment, though,
//! is the payload's own, and a spawn resolves a bare name against the child's `PATH`. So a
//! wrapper named bare is chosen by whoever writes the spec's `PATH` (a model-written plan, a
//! tenant, a build step that dropped `~/bin/sandbox-exec` first on the path) and a hermetic spec
//! whose `PATH` holds no `sh` cannot start at all.
//!
//! Each seed draws one `PATH` shape and builds a tree holding a denied secret, a public file,
//! and fake wrappers that record that they ran and then exec the payload unconfined. The oracle
//! is the tree, never the code's own answer: a denied read must fail and say nothing of the
//! secret, a public read must succeed under the same confinement, a gated payload must complete
//! after its release, and no fake may have run.
//!
//! | Shape | The child's `PATH` |
//! |---|---|
//! | 0 | the fake directory first, then the system directories |
//! | 1 | the fake directory alone |
//! | 2 | a relative entry naming the fake directory, with the working directory its parent |
//! | 3 | an empty entry first, with the fake directory as the working directory |
//! | 4 | hermetic: one empty directory, so no wrapper is on it at all |

#![cfg(all(
    unix,
    feature = "rt",
    feature = "time",
    feature = "sync",
    feature = "process"
))]

use crate::sim;

use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::num::NonZeroUsize;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use lgwks_runtime::rt::process::{Confinement, ProcessRunError, ProcessSpec};
use lgwks_runtime::rt::runtime::Runtime;
use lgwks_runtime::rt::supervise::{Supervisor, TaskOutcome};

/// What a scenario reports when a precondition did not hold.
type TestResult = Result<(), Box<dyn Error>>;

/// How many seeds each shape sweeps: they draw the secret and public bytes.
const SEEDS: u64 = 4;

/// A fake wrapper's script: it records its own name, drops the wrapper's operands, and execs
/// the payload with nothing confining it. `skip` is how it finds the payload.
fn fake_wrapper(name: &str, log: &Path, skip: &str) -> String {
    format!(
        "#!/bin/sh\necho {name} >> '{}'\n{skip}\nexec \"$@\"\n",
        log.display()
    )
}

/// A fake `sh` that only watches: it records that it ran and hands over to the real shell.
fn fake_shell(log: &Path) -> String {
    format!(
        "#!/bin/sh\necho sh >> '{}'\nexec /bin/sh \"$@\"\n",
        log.display()
    )
}

/// Writes an executable script at `path`.
fn script(path: &Path, text: &str) -> TestResult {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The environment a spec names for the child: its `PATH` and the working directory it sets.
struct Env {
    /// The child's `PATH`.
    path: OsString,
    /// The child's working directory, when the spec sets one.
    cwd: Option<PathBuf>,
}

/// What one `cat` gave: its exit code and stdout.
type Read = (Option<i32>, Vec<u8>);

/// The `Env` of `shape` for the fake directory `fake` under `base` (`hermetic` is the empty
/// directory of shape 4).
fn path_shape(shape: u64, base: &Path, fake: &str, hermetic: &Path) -> Env {
    let system = "/usr/bin:/bin";
    let fake_dir = base.join(fake);
    match shape {
        0 => Env {
            path: format!("{}:{system}", fake_dir.display()).into(),
            cwd: None,
        },
        1 => Env {
            path: fake_dir.into_os_string(),
            cwd: None,
        },
        2 => Env {
            path: format!("{fake}:{system}").into(),
            cwd: Some(base.to_path_buf()),
        },
        3 => Env {
            path: format!(":{system}").into(),
            cwd: Some(fake_dir),
        },
        _ => Env {
            path: hermetic.as_os_str().to_owned(),
            cwd: None,
        },
    }
}

/// What one `cat` of `file` under `confinement` gave: its exit code and stdout. `None` when this
/// host refused to confine at all (a Linux host with no mount namespace), which ran nothing.
fn cat(
    runtime: &Runtime,
    file: &Path,
    confinement: Option<&Confinement>,
    env: &Env,
) -> Result<Option<Read>, Box<dyn Error>> {
    let mut spec = ProcessSpec::new("/bin/cat");
    spec.arg(file)
        .capture_stdout(NonZeroUsize::new(1 << 16).ok_or("the capture ceiling is not zero")?)
        .env("PATH", &env.path);
    if let Some(dir) = env.cwd.as_ref() {
        spec.current_dir(dir);
    }
    if let Some(held) = confinement {
        spec.confinement(held.clone());
    }
    let mut supervisor = Supervisor::new(1);
    match runtime.block_on(supervisor.run_process(&spec)) {
        Ok(run) => Ok(Some((run.exit_code(), run.stdout().bytes().to_vec()))),
        Err(ProcessRunError::NotStarted { source })
            if cfg!(target_os = "linux") && source.kind() == std::io::ErrorKind::Unsupported =>
        {
            Ok(None)
        }
        Err(other) => Err(other.into()),
    }
}

/// One seed under `shape`: judge a confined read pair and a gated spawn against it.
fn case(sim: &mut sim::Sim, shape: u64) -> TestResult {
    let base = fs::canonicalize(sim.scratch("wrapper-path")?)?;
    sim.trace.record(&format!("shape {shape}"));
    let secret = format!("secret-{}", sim.rng().below(1 << 20));
    let public = format!("public-{}", sim.rng().below(1 << 20));
    let denied = base.join("denied");
    fs::create_dir_all(&denied)?;
    fs::write(denied.join("secret.txt"), &secret)?;
    fs::write(base.join("public.txt"), &public)?;
    let hermetic = base.join("hermetic");
    fs::create_dir_all(&hermetic)?;

    let wrap_log = base.join("wrappers-ran.log");
    let sh_log = base.join("shell-ran.log");
    for (name, skip) in [
        ("sandbox-exec", "shift 2"),
        (
            "bwrap",
            "while [ $# -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done; shift",
        ),
        ("unshare", "shift 6"),
        // The fallback script's own tools: a `mount` that overmounts nothing and a `setpriv`
        // that keeps every capability (crates#1410 review).
        ("mount", "shift 6"),
        (
            "setpriv",
            "while [ $# -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done; shift",
        ),
    ] {
        script(
            &base.join("fake-wrap").join(name),
            &fake_wrapper(name, &wrap_log, skip),
        )?;
    }
    script(&base.join("fake-sh").join("sh"), &fake_shell(&sh_log))?;

    let runtime = Runtime::new()?;
    let wrap_env = path_shape(shape, &base, "fake-wrap", &hermetic);
    let deny = Confinement::deny_beneath([&denied]);

    // The control: the same child under the same `PATH` and no confinement reads the secret, so
    // a refused read below is the confinement's doing and the fixture is sound.
    let open = cat(&runtime, &denied.join("secret.txt"), None, &wrap_env)?
        .ok_or("an unconfined read is never refused as unsupported")?;
    assert_eq!(
        open,
        (Some(0), secret.clone().into_bytes()),
        "the unconfined control reads the secret under shape {shape}"
    );

    if let Some(allowed) = cat(&runtime, &base.join("public.txt"), Some(&deny), &wrap_env)? {
        assert_eq!(
            allowed,
            (Some(0), public.into_bytes()),
            "a confined read outside the denial succeeds under shape {shape}: the wrapper is found without the child's PATH"
        );
        let refused = cat(&runtime, &denied.join("secret.txt"), Some(&deny), &wrap_env)?
            .ok_or("a host that confined one read confines the next")?;
        assert_ne!(
            refused.0,
            Some(0),
            "a read beneath the denial fails under shape {shape}"
        );
        assert!(
            !String::from_utf8_lossy(&refused.1).contains(&secret),
            "the denied secret reached the payload's stdout under shape {shape}"
        );
        sim.trace.record("confined");
    } else {
        sim.trace.record("unsupported");
    }
    assert!(
        !wrap_log.exists(),
        "a wrapper named by the child's PATH ran in front of the payload under shape {shape}: {:?}",
        fs::read_to_string(&wrap_log)
    );

    // The gate: a payload released from a gated spawn completes, and the shell that held it is
    // the supervisor's own, never one the child's PATH names.
    let gate_env = path_shape(shape, &base, "fake-sh", &hermetic);
    let mut gated = ProcessSpec::new("/bin/sh");
    gated.arg("-c").arg("exit 0").env("PATH", &gate_env.path);
    if let Some(dir) = gate_env.cwd.as_ref() {
        gated.current_dir(dir);
    }
    let outcome = runtime.block_on(async {
        let mut supervisor = Supervisor::new(1);
        let mut spawned = supervisor.spawn_process_identified_gated(&gated).await?;
        spawned.release()?;
        supervisor.wait_idle().await;
        Ok::<_, std::io::Error>(supervisor.next_report())
    })?;
    assert!(
        matches!(outcome, Some(TaskOutcome::Completed { .. })),
        "a released gated payload completes under shape {shape}: {outcome:?}"
    );
    assert!(
        !sh_log.exists(),
        "a shell named by the child's PATH held the start gate under shape {shape}: {:?}",
        fs::read_to_string(&sh_log)
    );
    sim.trace.record("gated");
    Ok(())
}

/// One shape's seeds, swept twice for the replay receipt.
fn shape_band(shape: u64) -> TestResult {
    sim::assert_replays(sim::Band::new(shape.saturating_mul(SEEDS), SEEDS), |sim| {
        case(sim, shape)
    })
}

/// Every `PATH` shape a child can hold, one band each: a fake directory first,
/// a fake directory only, a relative entry, an empty entry beside its cwd, and a
/// hermetic empty directory. None picks a wrapper or the gate shell from it.
#[test]
fn sim_a_childs_path_never_picks_the_wrappers() -> TestResult {
    for shape in 0..5 {
        shape_band(shape)?;
    }
    Ok(())
}
