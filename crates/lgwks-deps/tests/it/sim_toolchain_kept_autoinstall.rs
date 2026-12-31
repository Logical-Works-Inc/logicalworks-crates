//! The family behind the review of #1475: a read of rustup installs the channel the
//! checkout names, so no step that runs may reach the download server for it. A real
//! rustup, a toolchain home of its own, and a listener that counts what it is asked.

use std::error::Error;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use crate::ci_two_speed::step_body;
use crate::replay::refuse;
use crate::sim::Rng;
use crate::toolchain_box::{
    ACTION, Ran, Scratch, TestResult, another, nightly, read, toolchain_toml,
};

const RELEASE: &str = "1.100.1";

/// Runs `act` with the address of a download server that answers nothing, and
/// returns what `act` made with how many connections arrived meanwhile.
fn counting<T>(
    act: impl FnOnce(&str) -> Result<T, Box<dyn Error>>,
) -> Result<(T, usize), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?.to_string();
    let asked = AtomicUsize::new(0);
    let closing = AtomicBool::new(false);
    let made = thread::scope(|scope| {
        scope.spawn(|| {
            for connection in listener.incoming() {
                if closing.load(Ordering::SeqCst) {
                    break;
                }
                if connection.is_ok() {
                    asked.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        let made = act(&address);
        closing.store(true, Ordering::SeqCst);
        TcpStream::connect(&address)?;
        made
    })?;
    Ok((made, asked.load(Ordering::SeqCst)))
}

fn printed(program: &str, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let ran = Command::new(program).args(args).output()?;
    if !ran.status.success() {
        return refuse(format!("{program} {args:?} failed: {:?}", ran.status));
    }
    Ok(String::from_utf8(ran.stdout)?.trim().to_owned())
}

/// A job's checkout and runner: `held` is the only toolchain in its rustup home.
struct Job {
    scratch: Scratch,
    root: PathBuf,
    host: String,
}

impl Job {
    fn new(case: &str, held: &str) -> Result<Self, Box<dyn Error>> {
        let scratch = Scratch::new(&format!("autoinstall-{case}"))?;
        let root =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("one-source-autoinstall-{case}"));
        let path = std::env::var_os("PATH").ok_or("no PATH")?;
        let rustup = std::env::split_paths(&path)
            .map(|dir| dir.join("rustup"))
            .find(|candidate| candidate.is_file())
            .ok_or("no rustup on the PATH")?;
        symlink(rustup, root.join("bin/rustup"))?;
        let version = printed("rustc", &["-vV"])?;
        let host = version
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .ok_or("rustc names no host")?
            .to_owned();
        scratch.put("rustup-home/toolchains/.keep", "")?;
        symlink(
            printed("rustc", &["--print", "sysroot"])?,
            root.join(format!("rustup-home/toolchains/{held}-{host}")),
        )?;
        scratch.put(
            "scripts/gate-lanes.toml",
            &format!("[toolchain]\nrelease = \"{RELEASE}\"\n"),
        )?;
        Ok(Self {
            scratch,
            root,
            host,
        })
    }

    fn run(&self, body: &str, server: &str, more: &[(&str, &str)]) -> Result<Ran, Box<dyn Error>> {
        let home = self.root.join("rustup-home").display().to_string();
        let dist = format!("http://{server}");
        let mut env = vec![
            ("RUSTUP_HOME", home.as_str()),
            ("HOME", home.as_str()),
            ("RUSTUP_DIST_SERVER", dist.as_str()),
            ("RUSTUP_MAX_RETRIES", "0"),
            ("NEXTEST_WANT", "0.9.149"),
        ];
        env.extend_from_slice(more);
        self.scratch.run(body, &env)
    }

    fn toolchains(&self) -> Result<Vec<String>, Box<dyn Error>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.root.join("rustup-home/toolchains"))? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if name != ".keep" {
                names.push(name);
            }
        }
        names.sort_unstable();
        Ok(names)
    }
}

// A release job restores its kept stable while the download server is slow, on a
// checkout whose toolchain file names a nightly in whatever shape a person left it,
// on a runner whose image or owner had auto-install switched on. Every step the job
// runs reads rustup; none may call the server or bring a second toolchain.
#[test]
fn a_release_job_on_a_kept_toolchain_never_calls_the_download_server() -> TestResult {
    let action = read(ACTION)?;
    let name = step_body(&action, "Name the pinned toolchain's cache entry")?;
    let look = step_body(&action, "Look for the baked toolchain and nextest")?;
    let setup = step_body(&action, "Set up the pinned toolchain alone")?;
    let mut rng = Rng::new(0x1475);
    for shape in 0..6_u32 {
        let channel = another(&nightly(&mut rng))?;
        let job = Job::new(&format!("release-{shape}"), RELEASE)?;
        job.scratch
            .put("rust-toolchain.toml", &toolchain_toml(shape, &channel))?;
        if rng.coin() {
            job.scratch.put(
                "rustup-home/settings.toml",
                "version = \"12\"\nauto_install = \"enable\"\n",
            )?;
        }
        let (os, arch) = if job.host.starts_with("aarch64-apple") {
            ("macOS", "ARM64")
        } else if job.host.starts_with("aarch64") {
            ("Linux", "ARM64")
        } else {
            ("Linux", "X64")
        };
        let pin = [("PIN", RELEASE), ("WANT", "clippy")];
        let runner = [pin[0], pin[1], ("RUNNER_OS", os), ("RUNNER_ARCH", arch)];
        let (ran, asked) = counting(|address| {
            Ok([
                ("name", job.run(&name, address, &runner)?),
                ("look", job.run(&look, address, &pin)?),
                ("set up", job.run(&setup, address, &pin)?),
            ])
        })?;
        let case = format!("shape {shape}, checkout names {channel}");
        for &(step, ref ran) in &ran {
            assert_eq!(ran.code, Some(0), "{case}, {step}: {}", ran.stderr);
        }
        let [_, (_, looked), (_, set)] = ran;
        assert_eq!(asked, 0, "{case}: calls to the download server");
        assert_eq!(
            looked.output.lines().next(),
            Some("toolchain=true"),
            "{case}: the kept toolchain spares the install: {}",
            looked.stdout
        );
        assert_eq!(
            set.env_file.trim(),
            format!("RUSTUP_TOOLCHAIN={RELEASE}"),
            "{case}"
        );
        assert_eq!(
            job.toolchains()?,
            vec![format!("{RELEASE}-{}", job.host)],
            "{case}: the runner holds the pin alone"
        );
        job.scratch.finish()?;
    }
    Ok(())
}

// The look misses: the runner holds only the image's own stable, or the kept
// toolchain lacks a component the job asks for. The job installs what it pins, and
// the look itself downloads nothing. The same home with auto-install back on does
// call, so a zero above is the step's doing and not a deaf server.
#[test]
fn a_missed_look_installs_nothing_of_its_own() -> TestResult {
    let look = step_body(&read(ACTION)?, "Look for the baked toolchain and nextest")?;
    let mut rng = Rng::new(0x52_8745_5847);
    for (case, held, want) in [
        ("other-stable", "1.99.0", "clippy"),
        ("short-of-a-component", RELEASE, "clippy, no-such-component"),
    ] {
        let job = Job::new(case, held)?;
        let channel = nightly(&mut rng);
        job.scratch
            .put("rust-toolchain.toml", &toolchain_toml(0, &channel))?;
        let pin = [("PIN", RELEASE), ("WANT", want)];
        let (looked, asked) = counting(|address| job.run(&look, address, &pin))?;
        assert_eq!(looked.code, Some(0), "{case}: {}", looked.stderr);
        assert_eq!(asked, 0, "{case}: calls to the download server");
        assert_eq!(
            looked.output.lines().next(),
            Some("toolchain=false"),
            "{case}: {}",
            looked.stdout
        );
        assert_eq!(job.toolchains()?.len(), 1, "{case}: nothing was installed");

        let listing = "rustup set auto-install enable && rustup toolchain list --quiet || true";
        let (_, control) = counting(|address| job.run(listing, address, &[]))?;
        assert!(
            control > 0,
            "{case}: an auto-installing rustup calls the server, or this test hears nothing"
        );
        job.scratch.finish()?;
    }
    Ok(())
}

// Auto-install off takes away the `rustfmt` the toolchain file used to bring to a
// nightly job for free, so a queue job that checks formatting must ask for it.
#[test]
fn every_job_that_checks_formatting_asks_for_rustfmt() -> TestResult {
    let mut checked = 0_usize;
    for workflow in ["ci.yml", "pages.yml", "logical_ci.yml"] {
        let text = read(&format!(".github/workflows/{workflow}"))?;
        // One chunk per job: each job names its runner once, above its steps.
        for job in text.split("runs-on:").filter(|j| j.contains("cargo fmt")) {
            checked = checked.saturating_add(1);
            let asks = job.lines().any(|line| {
                line.trim_start().starts_with("components:") && line.contains("rustfmt")
            });
            assert!(
                asks,
                "{workflow}: a job runs cargo fmt without rustfmt:\n{job}"
            );
        }
    }
    assert!(checked > 0, "no job checks formatting, so nothing was held");
    Ok(())
}
