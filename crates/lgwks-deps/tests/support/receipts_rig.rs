//! A scratch repository, a scratch `PATH`, and the shipped `acceptance-receipts`
//! binary run against them, for the `sim_receipts_*` journeys.
//!
//! The database is read back with the `sqlite3` program and never with the
//! binary under test, so a receipt the binary mis-wrote cannot also mis-read.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use lgwks_std::json::{self, Value};

use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse};

/// The binary under test.
pub(crate) const BINARY: &str = env!("CARGO_BIN_EXE_acceptance-receipts");

/// The map: two rows, one with a gap.
pub(crate) const MAP: &str = "schema = 1\nspec = \"docs/spec.md\"\n\n[[row]]\nid = \"T01\"\nrequires = \"DX-01\"\nstate = \"exercised\"\ngap = \"\"\ntests = [\"it::a::one_t01\", \"it::a::two_t01\"]\n\n[[row]]\nid = \"T02\"\nrequires = \"DX-02\"\nstate = \"present\"\ngap = \"the second half is not asserted\"\ntests = [\"it::b::one_t02\"]\n";

/// A map whose rows name tests of two binaries: `it` and the library's own.
pub(crate) const BINARY_MAP: &str = "schema = 1\nspec = \"docs/spec.md\"\n\n[[row]]\nid = \"T01\"\nrequires = \"DX-01\"\nstate = \"exercised\"\ngap = \"\"\ntests = [\"it::a::one_t01\"]\n\n[[row]]\nid = \"T03\"\nrequires = \"DX-03\"\nstate = \"exercised\"\ngap = \"\"\ntests = [\"lgwks_runtime::kernel::lib_t03\"]\n";

/// The spec, with an empty generated block.
pub(crate) const SPEC: &str =
    "# Spec\n\n<!-- acceptance-table: start -->\nold\n<!-- acceptance-table: end -->\n";

/// The binary id nextest gives the `it` test binary of the package.
pub(crate) const IT: &str = "lgwks_runtime::it";

/// The failure child nextest writes.
pub(crate) const FAILED: &str = "<failure message=\"failed\"/>";

/// What a run printed and exited with.
pub(crate) struct Done {
    /// The exit code; `None` when a signal ended it.
    pub(crate) code: Option<i32>,
    /// Standard output.
    pub(crate) out: String,
    /// Standard error.
    pub(crate) err: String,
}

impl Done {
    /// Both streams, for a failed assertion to show.
    pub(crate) fn both(&self) -> String {
        format!(
            "code={:?}\nstdout:\n{}\nstderr:\n{}",
            self.code, self.out, self.err
        )
    }

    /// Asserts `stream` holds `words`, showing the whole run when it does not.
    pub(crate) fn must_say(&self, stream: &str, words: &str) {
        assert!(
            stream.contains(words),
            "wanted {words:?} in:\n{}",
            self.both()
        );
    }
}

/// One `<testcase>` of binary `class` named `name`, with `child` inside it.
pub(crate) fn case(class: &str, name: &str, child: &str) -> String {
    format!("<testcase classname=\"{class}\" name=\"{name}\" time=\"0.010\">{child}</testcase>")
}

/// A JUnit document holding `cases`.
pub(crate) fn doc(cases: &[String]) -> String {
    format!(
        "<?xml version=\"1.0\"?><testsuites><testsuite name=\"lgwks_runtime\">{}</testsuite></testsuites>",
        cases.concat()
    )
}

/// One scratch repository, its database and its tools, owned by one test.
pub(crate) struct Rig {
    /// The scratch directory every path below lives in.
    scratch: Scratch,
    /// The repository root the binary runs against.
    pub(crate) root: PathBuf,
    /// The receipt database.
    pub(crate) db: PathBuf,
}

impl Rig {
    /// A repository holding `map` and an empty generated block.
    pub(crate) fn new(tag: &str, map: &str) -> Result<Self, Failure> {
        let scratch = Scratch::new(tag)?;
        let root = scratch.path().join("repo");
        fs::create_dir_all(root.join("docs/acceptance"))?;
        fs::write(root.join("docs/acceptance/t-rows.toml"), map)?;
        fs::write(root.join("docs/spec.md"), SPEC)?;
        let db = scratch.path().join("receipts.sqlite");
        Ok(Self { scratch, root, db })
    }

    /// A path under the scratch directory.
    pub(crate) fn at(&self, relative: &str) -> PathBuf {
        self.scratch.path().join(relative)
    }

    /// Writes a shard and returns its path.
    pub(crate) fn shard(&self, name: &str, body: &[u8]) -> Result<PathBuf, Failure> {
        let path = self.at(name);
        fs::write(&path, body)?;
        Ok(path)
    }

    /// The spec as it stands.
    pub(crate) fn spec(&self) -> Result<String, Failure> {
        Ok(fs::read_to_string(self.root.join("docs/spec.md"))?)
    }

    /// `--root` and `--db`, and nothing else.
    pub(crate) fn base(&self) -> Vec<String> {
        vec![
            "--root".to_owned(),
            self.root.display().to_string(),
            "--db".to_owned(),
            self.db.display().to_string(),
        ]
    }

    /// The flags every step shares, for `revision` on `platform` (when named).
    pub(crate) fn common(&self, revision: &str, platform: Option<&str>) -> Vec<String> {
        let mut args = self.base();
        for flag in ["--revision", "--head"] {
            args.push(flag.to_owned());
            args.push(revision.to_owned());
        }
        if let Some(name) = platform {
            args.push("--platform".to_owned());
            args.push(name.to_owned());
        }
        args
    }

    /// `revision` on `linux-x86_64`, reading exactly `shards`.
    pub(crate) fn junit(&self, revision: &str, shards: &[&Path]) -> Vec<String> {
        let mut args = self.common(revision, Some("linux-x86_64"));
        args.push("--from-junit".to_owned());
        args.extend(shards.iter().map(|shard| shard.display().to_string()));
        args
    }

    /// The two passing shards of the standard journey, as `--from-junit` flags.
    pub(crate) fn green_shards(&self) -> Result<Vec<String>, Failure> {
        let one = self.shard(
            "shard-1.xml",
            doc(&[case(IT, "a::one_t01", ""), case(IT, "a::two_t01", "")]).as_bytes(),
        )?;
        let two = self.shard(
            "shard-2.xml",
            doc(&[
                case(IT, "b::one_t02", ""),
                case(IT, "unrelated::elsewhere", ""),
            ])
            .as_bytes(),
        )?;
        Ok(vec![
            "--from-junit".to_owned(),
            one.display().to_string(),
            two.display().to_string(),
        ])
    }

    /// The standard green journey for `revision`, on `linux-x86_64`.
    pub(crate) fn journey(&self, revision: &str) -> Result<Vec<String>, Failure> {
        let mut args = self.common(revision, Some("linux-x86_64"));
        args.extend(self.green_shards()?);
        Ok(args)
    }

    /// The flags that rewrite the table and export the receipt.
    pub(crate) fn table_and_export(&self) -> Vec<String> {
        vec![
            "--spec".to_owned(),
            "docs/spec.md".to_owned(),
            "--write-table".to_owned(),
            "--export".to_owned(),
            self.export().display().to_string(),
        ]
    }

    /// Where the export goes.
    pub(crate) fn export(&self) -> PathBuf {
        self.at("out/receipt.json")
    }

    /// The command for `args`, with `env` set and `path` as the whole `PATH`
    /// when given. `HOME` and `XDG_STATE_HOME` are the scratch's own, so a run
    /// that forgets `--db` still cannot reach the user's state.
    pub(crate) fn command(
        &self,
        args: &[String],
        env: &[(&str, &str)],
        path: Option<&OsStr>,
    ) -> Command {
        let mut command = Command::new(BINARY);
        command
            .args(args)
            .env("HOME", self.at("home"))
            .env("XDG_STATE_HOME", self.at("state"))
            .stdin(Stdio::null());
        if let Some(only) = path {
            command.env("PATH", only);
        }
        for &(key, value) in env {
            command.env(key, value);
        }
        command
    }

    /// Runs the binary and returns what it did.
    pub(crate) fn exec(
        &self,
        args: &[String],
        env: &[(&str, &str)],
        path: Option<&OsStr>,
    ) -> Result<Done, Failure> {
        let output = self.command(args, env, path).output()?;
        Ok(Done {
            code: output.status.code(),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// The rows of `sql`, read by the `sqlite3` program, not by the binary.
    pub(crate) fn query(&self, sql: &str) -> Result<Vec<Value>, Failure> {
        let output = Command::new("sqlite3")
            .args(["-batch", "-json"])
            .arg(&self.db)
            .arg(sql)
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            return refuse(format!(
                "sqlite3 refused {sql}: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        let printed = String::from_utf8_lossy(&output.stdout).into_owned();
        if printed.trim().is_empty() {
            return Ok(Vec::new());
        }
        if let Value::Array(rows) = json::from_str::<Value>(&printed)? {
            Ok(rows)
        } else {
            refuse(format!("sqlite3 printed {printed:?}, not rows"))
        }
    }

    /// The number a one-row `SELECT ... AS n` query returns.
    pub(crate) fn number(&self, sql: &str) -> Result<u64, Failure> {
        let rows = self.query(sql)?;
        rows.first()
            .and_then(|row| row.get("n"))
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("{sql}: no number under n").into())
    }

    /// How many rows `table` holds; none when no database was ever made.
    pub(crate) fn count(&self, table: &str) -> Result<u64, Failure> {
        if !self.db.exists() {
            return Ok(0);
        }
        self.number(&format!("SELECT COUNT(*) AS n FROM {table};"))
    }

    /// Asserts a refused run left nothing behind: no receipt row, no export,
    /// and the spec's bytes as they were.
    pub(crate) fn assert_untouched(&self, why: &str) -> Result<(), Failure> {
        assert_eq!(self.count("run")?, 0, "{why}: a run row was recorded");
        assert_eq!(
            self.count("test_result")?,
            0,
            "{why}: results were recorded"
        );
        assert!(!self.export().exists(), "{why}: an export was written");
        assert_eq!(self.spec()?, SPEC, "{why}: the spec changed");
        Ok(())
    }
}

/// This host's `PATH`, or none at all.
fn host_path() -> OsString {
    match std::env::var_os("PATH") {
        Some(path) => path,
        None => OsString::new(),
    }
}

/// Writes an executable `sh` script `name` into `dir`.
pub(crate) fn script(dir: &Path, name: &str, body: &str) -> Result<PathBuf, Failure> {
    fs::create_dir_all(dir)?;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// This host's `PATH` with `front` searched first.
pub(crate) fn path_with(front: &Path) -> Result<OsString, Failure> {
    let rest = host_path();
    let entries = std::iter::once(front.to_path_buf()).chain(std::env::split_paths(&rest));
    Ok(std::env::join_paths(entries)?)
}

/// The `libtest-json-plus` line for `name` finishing with `kind`.
pub(crate) fn event(name: &str, kind: &str) -> String {
    format!("{{\"type\":\"test\",\"event\":\"{kind}\",\"name\":\"{name}\",\"exec_time\":0.25}}")
}

/// A fake `cargo` in `<scratch>/fake`: it logs how it was called (argv, working
/// directory and the libtest-json switch) to `<scratch>/cargo-argv*`, prints
/// `events` on stdout and `errs` on stderr, and then runs `finish`. Returns the
/// directory to put first on `PATH`.
pub(crate) fn fake_cargo(
    rig: &Rig,
    events: &str,
    errs: &str,
    finish: &str,
) -> Result<PathBuf, Failure> {
    let log = rig.at("cargo-argv");
    let printed = rig.at("cargo-events");
    let complained = rig.at("cargo-errs");
    fs::write(&printed, events)?;
    fs::write(&complained, errs)?;
    let body = format!(
        "printf '%s\\n' \"$@\" > '{log}'\npwd -P > '{log}.cwd'\nprintf '%s' \"$NEXTEST_EXPERIMENTAL_LIBTEST_JSON\" > '{log}.env'\ncat '{printed}'\ncat '{complained}' >&2\n{finish}",
        log = log.display(),
        printed = printed.display(),
        complained = complained.display(),
    );
    script(&rig.at("fake"), "cargo", &body)?;
    Ok(rig.at("fake"))
}
