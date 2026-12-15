//! The sites a release pins, and why a read, a plan or a write is refused.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// A crate name and a version: a member and its manifest version, or a pin of one.
///
/// # Examples
///
/// ```
/// use lgwks_deps::release_pins::Release;
/// let pin: Release = ("lgwks_std".to_owned(), "8.1.0".to_owned());
/// assert_eq!(pin.1, "8.1.0");
/// ```
pub type Release = (String, String);

/// How a site writes its pins.
///
/// # Examples
///
/// ```
/// use lgwks_deps::release_pins::{spelled, Kind};
/// let row = spelled(Kind::Readme, "lgwks_std", "8.1.0");
/// assert_eq!(row.as_deref(), Some("| `lgwks_std` | 8.1.0 |"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// A member's own `Cargo.toml`: the `version` of its `[package]` table.
    Manifest,
    /// `name = { version = "v", path = ... }` rows of the root manifest.
    Workspace,
    /// `` | `name` | v | `` rows of the README table.
    Readme,
    /// `"tag": "name-vV"` entries of `context7.json`.
    Context7,
    /// `const NAME: &str = "v";` lines of the `lgwks new` scaffold.
    Scaffold,
    /// `[[package]]` blocks of a lock with no `source`.
    Lock,
}

/// One pin site: where it is, how it writes a pin, and its text.
///
/// ```
/// use lgwks_deps::release_pins::{Kind, Site};
/// let site = Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n");
/// assert_eq!(site.kind(), Kind::Readme);
/// assert_eq!(site.with_text(String::new()).text(), "");
/// ```
#[derive(Clone, Debug)]
pub struct Site {
    /// The path from the tree's root, spelled with `/`.
    pub(super) label: String,
    /// How the text writes a pin.
    pub(super) kind: Kind,
    /// The whole text.
    pub(super) text: String,
}

impl Site {
    /// A site at `label` of `kind` holding `text`; a label that leaves the
    /// tree's root is refused when the site is written.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_deps::release_pins::{Kind, Site};
    /// let site = Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n");
    /// assert_eq!(site.label(), "README.md");
    /// ```
    #[must_use]
    pub fn new(label: impl Into<String>, kind: Kind, text: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            kind,
            text: text.into(),
        }
    }

    /// The path from the tree's root, spelled with `/`.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_deps::release_pins::{Kind, Site};
    /// let site = Site::new("crates/a/Cargo.toml", Kind::Manifest, "");
    /// assert_eq!(site.label(), "crates/a/Cargo.toml");
    /// ```
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// How the text writes a pin.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_deps::release_pins::{Kind, Site};
    /// let site = Site::new("context7.json", Kind::Context7, "");
    /// assert_eq!(site.kind(), Kind::Context7);
    /// ```
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Every byte of the site's file, pins included, as a write would store it.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_deps::release_pins::{Kind, Site};
    /// let site = Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n");
    /// assert_eq!(site.text(), "| `a` | 1.0.0 |\n");
    /// ```
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// This site with `text` in place of its own.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_deps::release_pins::{Kind, Site};
    /// let site = Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n");
    /// let moved = site.with_text("| `a` | 1.1.0 |\n".to_owned());
    /// assert_eq!((moved.label(), moved.text()), ("README.md", "| `a` | 1.1.0 |\n"));
    /// assert_eq!(site.text(), "| `a` | 1.0.0 |\n");
    /// ```
    #[must_use]
    pub fn with_text(&self, text: String) -> Self {
        Self {
            label: self.label.clone(),
            kind: self.kind,
            text,
        }
    }
}

/// Why a read, a plan or a write was refused.
///
/// # Examples
///
/// ```
/// use lgwks_deps::release_pins::{write_tree, CutError, Kind, Site};
/// use std::path::Path;
/// let away = Site::new("../README.md", Kind::Readme, "");
/// let refused = write_tree(Path::new("."), &[away.clone()], &[away]);
/// assert!(matches!(refused, Err(CutError::Outside { .. })));
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum CutError {
    /// A file or directory could not be read, or a file written. A write that
    /// fails midway leaves the files before it written, and `cargo run --locked`
    /// then refuses the tree: run the same plan with the built
    /// `target/debug/release-pins`.
    Io {
        /// What was being accessed.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
    /// A site is bigger than the read bound.
    TooLarge {
        /// The site.
        path: PathBuf,
        /// The bound, in bytes.
        limit: u64,
    },
    /// A tree holds more than a bound allows.
    TooMany {
        /// What was counted.
        what: &'static str,
        /// The bound.
        limit: usize,
    },
    /// A manifest has no `[package]` name and version of its own.
    NoPackage {
        /// The manifest.
        label: String,
    },
    /// The plan names a package that no manifest of the tree carries.
    NotMember {
        /// The package.
        package: String,
    },
    /// A package is named twice, in the plan or by two manifests.
    Twice {
        /// The package.
        package: String,
    },
    /// A version is not `MAJOR.MINOR.PATCH` in plain digits.
    BadVersion {
        /// The text as given.
        text: String,
    },
    /// The plan moves a package below its manifest version.
    Downgrade {
        /// The package.
        package: String,
        /// Its manifest version.
        from: String,
        /// The version asked for.
        to: String,
    },
    /// A site would still disagree with the manifests after the cut: a pin the
    /// tool cannot write, or a tag it cannot remove.
    Drift {
        /// Each disagreement, as [`drift`](super::drift) words it.
        problems: Vec<String>,
    },
    /// A label leaves the tree's root, or two trees do not line up.
    Outside {
        /// The label.
        label: String,
    },
    /// Another writer holds the lock file of the tree.
    Locked {
        /// The lock file.
        path: PathBuf,
    },
    /// A file no longer holds the text the cut was made over, so another
    /// writer changed it after it was read. Every file is checked before the
    /// first replace, so the tree is left as that writer left it, with nothing
    /// of this cut written.
    Changed {
        /// The site.
        label: String,
    },
}

impl fmt::Display for CutError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Io {
                ref path,
                ref cause,
            } => {
                write!(formatter, "cannot access {}: {cause}", path.display())
            }
            Self::TooLarge { ref path, limit } => {
                write!(formatter, "{} is over {limit} bytes", path.display())
            }
            Self::TooMany { what, limit } => write!(formatter, "more than {limit} {what}"),
            Self::NoPackage { ref label } => {
                write!(formatter, "{label} has no [package] name and version")
            }
            Self::NotMember { ref package } => write!(formatter, "{package} is not a member"),
            Self::Twice { ref package } => write!(formatter, "{package} is named twice"),
            Self::BadVersion { ref text } => {
                write!(
                    formatter,
                    "{text:?} is not MAJOR.MINOR.PATCH in plain digits"
                )
            }
            Self::Downgrade {
                ref package,
                ref from,
                ref to,
            } => write!(formatter, "{package} is {from}, and {to} is lower"),
            Self::Drift { ref problems } => {
                write!(
                    formatter,
                    "the cut would leave drift:\n{}",
                    problems.join("\n")
                )
            }
            Self::Outside { ref label } => {
                write!(formatter, "{label} is not a path inside the tree")
            }
            Self::Locked { ref path } => {
                write!(formatter, "{} is held by another writer", path.display())
            }
            Self::Changed { ref label } => {
                write!(
                    formatter,
                    "{label} changed after it was read; nothing was written, run the plan again"
                )
            }
        }
    }
}

impl std::error::Error for CutError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Io { ref cause, .. } => Some(cause),
            Self::TooLarge { .. }
            | Self::TooMany { .. }
            | Self::NoPackage { .. }
            | Self::NotMember { .. }
            | Self::Twice { .. }
            | Self::BadVersion { .. }
            | Self::Downgrade { .. }
            | Self::Drift { .. }
            | Self::Outside { .. }
            | Self::Locked { .. }
            | Self::Changed { .. } => None,
        }
    }
}
