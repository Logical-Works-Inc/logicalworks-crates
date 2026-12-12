//! The `request` and `init` commands: the approval template a human fills in,
//! and the fail-closed starting register.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lgwks_deps::CONTRACT_PATH;

use crate::estate::is_estate_crate;

use crate::{LADDER, USAGE, refuse, resolve_repository_root, subject_path};

// ── request ─────────────────────────────────────────────────────────────────

/// Prints the ladder followed by an approval block pre-filled with the crate
/// and version.
///
/// The blank fields are the point: this command writes a template a human must
/// complete and commit, and it deliberately cannot write the register itself.
pub(crate) fn print_request_template(
    krate: &str,
    version: &str,
    out: &mut impl io::Write,
) -> io::Result<()> {
    write!(out, "{LADDER}")?;
    writeln!(
        out,
        "\n\
         If every rung above still leaves a dependency, append this to {CONTRACT_PATH},\n\
         fill in the blanks, and commit it. The commit is the approval.\n\n\
         [[approved]]\n\
         crate = \"{krate}\"\n\
         tier = \"boundary\"          # boundary | vendor — see the ladder above\n\
         version = \"{version}\"\n\
         owner = \"\"                 # workspace crate responsible for the capability\n\
         capability = \"\"            # stable semantic capability name\n\
         license = \"\"              # SPDX expression the package declares\n\
         source = \"registry\"        # registry | git | path\n\
         allowed_consumers = \"\"     # comma-separated workspace crate names\n\
         allowed_kinds = \"normal\"   # normal, build, and/or dev\n\
         reason = \"\"                # one sentence naming what std cannot do\n\
         approved_by = \"\"           # the human who decided\n\
         approved_on = \"\"           # YYYY-MM-DD\n\
         review = \"\"                # path or URL to the evidence\n\
         [approved.retire]\n\
         replacement = \"\"           # std or workspace module path that will own it\n\
         blocker = \"\"               # one sentence: what that module is missing today\n\
         cost = {{ cold_build_s = 0.0, crates = 0, binary_bytes = 0, measured = \"\", command = \"\" }}  # measured, never estimated\n\
         review = \"\"                # YYYY-MM-DD the mortgage is next reviewed\n"
    )
}

/// Why `request` prints no block for an estate crate.
///
/// `request` takes the tier from the ladder, not from a default: one of the
/// five published estate crates is rung 2, admitted by provenance with nothing
/// for a human to sign, so the only block this command could print for one is
/// the third-party form for a crate that is not third-party (#701).
fn estate_refusal(krate: &str, version: &str) -> String {
    format!(
        "{krate} {version} is the estate's own crate: rung 2 of the ladder admits an edge to a \
         published `lgwks_*` crate from crates.io by provenance, so there is no approval block to \
         fill in and no commit to sign. `lgwks-deps init` writes a register that already admits \
         it; run `lgwks-deps check .` to confirm."
    )
}

/// Prints an approval template, or the usage block when either argument is
/// missing.
///
/// Both arguments are required (a template with no crate name is not useful),
/// so a partial invocation is a usage error on stderr with exit code 2. An
/// estate crate is refused for its own reason rather than printed as a
/// third-party boundary approval.
pub(crate) fn run_request(
    krate: Option<&String>,
    version: Option<&String>,
    out: &mut impl io::Write,
    err: &mut impl io::Write,
) -> io::Result<ExitCode> {
    let (Some(krate), Some(version)) = (krate, version) else {
        write!(err, "{USAGE}")?;
        return Ok(ExitCode::from(2));
    };
    if is_estate_crate(krate) {
        return refuse(&estate_refusal(krate, version), err);
    }
    print_request_template(krate, version, out)?;
    Ok(ExitCode::SUCCESS)
}

// ── init ────────────────────────────────────────────────────────────────────

/// The fail-closed register written by `init`.
///
/// `enforce = true` is the default on purpose: a repository brought onto the
/// gate starts refusing unregistered edges immediately, and standing enforcement
/// down is an explicit, reviewable edit rather than a default someone forgot to
/// change.
pub(crate) const STARTER: &str = "\
# Approved dependency edges — the semantic contract for INV-DEP-EDGE-OWNED.
#
# A crate reaches this file only after the ladder in `lgwks-deps tiers` has been
# climbed and every rung above a dependency was rejected for a stated reason.
# Adding a block here is an approval; the commit that adds it is the signature.
#
# An edge to a published estate crate (`lgwks_std`, `lgwks_bot`, `lgwks_ast`, …)
# needs no block and no signature: rung 2 of the ladder admits it by provenance.
#
# ELIMINATE and CONSOLIDATE crates never appear here. They become a module in
# `lgwks_std` instead, which is why `tier` admits only `boundary` and `vendor`.

[policy]
# Schema 3: every approval carries an `[approved.retire]` table, its measured
# exit toward zero dependencies (#788).
schema = 3
# Fail-closed. Set to false only while a repo is being brought onto the gate,
# and only in a diff a human signed off — refusals then report as warnings.
enforce = true
# Canonical repository URL. A workspace member declaring a different repository
# is a copied foreign crate and must be consumed as a released dependency.
repository = \"\"
";

/// Why `init` wrote no register.
#[derive(Debug)]
pub(crate) enum InitError {
    /// A register is already there, and may carry a human's approvals.
    Exists {
        /// The register's path.
        path: PathBuf,
    },
    /// The register's parent directory could not be made.
    CreateDirectory {
        /// The directory.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
    /// The register could not be written.
    Write {
        /// The register's path.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
}

impl std::fmt::Display for InitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Exists { ref path } => write!(
                formatter,
                "{} already exists; init will not overwrite it",
                path.display()
            ),
            Self::CreateDirectory {
                ref path,
                ref cause,
            } => write!(formatter, "cannot create {}: {cause}", path.display()),
            Self::Write {
                ref path,
                ref cause,
            } => write!(formatter, "cannot write {}: {cause}", path.display()),
        }
    }
}

impl std::error::Error for InitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Exists { .. } => None,
            Self::CreateDirectory { ref cause, .. } | Self::Write { ref cause, .. } => Some(cause),
        }
    }
}

/// Refuses when `init` would overwrite an existing register.
///
/// An existing register may carry a human's approvals; `init` never clobbers
/// one. The caller reports the returned error as a refusal.
pub(crate) fn check_target_exists(target: &Path) -> Result<(), InitError> {
    if target.exists() {
        lgwks_std::trace::debug!(?target, "check_target_exists: returns InitError::Exists");
        Err(InitError::Exists {
            path: target.to_path_buf(),
        })
    } else {
        Ok(())
    }
}

/// Creates the register's parent directory if it does not exist.
///
/// A path with no parent (a bare filename) needs no directory and is not an
/// error; `create_dir_all` is idempotent, so an existing directory is fine.
pub(crate) fn create_parent_dirs(target: &Path) -> Result<(), InitError> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|cause| InitError::CreateDirectory {
            path: parent.to_path_buf(),
            cause,
        })
    } else {
        Ok(())
    }
}

/// Writes the starter register, refusing if one is already present.
pub(crate) fn prepare_init_file(target: &Path) -> Result<(), InitError> {
    check_target_exists(target)?;
    create_parent_dirs(target)?;
    std::fs::write(target, STARTER).map_err(|cause| InitError::Write {
        path: target.to_path_buf(),
        cause,
    })
}

/// Writes a fail-closed register at the repository root.
pub(crate) fn run_init(
    path: Option<&Path>,
    out: &mut impl io::Write,
    err: &mut impl io::Write,
) -> io::Result<ExitCode> {
    let start = subject_path(path);
    let root = unwrap_or_refuse!(resolve_repository_root(&start), err);
    let target = root.join(CONTRACT_PATH);
    if let Err(error) = prepare_init_file(&target) {
        return refuse(&error, err);
    }
    writeln!(out, "OK  initialized {}", target.display())?;
    Ok(ExitCode::SUCCESS)
}
