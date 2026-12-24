//! The specification a Windows process security environment is created from: a
//! policy as version 1.1 of the `PSEC` FlatBuffer.
//!
//! Pure, so every host judges the bytes. The layout is the one Microsoft
//! publishes in `microsoft/mxc`, `external/windows-sdk/
//! ProcessSecurityEnvironment.fbs`; one fixed shape needs no FlatBuffers
//! dependency. The buffer is built from its end, as FlatBuffers builds it, so
//! the bytes equal those of Microsoft's own generated writer.
//!
//! The network has no setter: every specification denies it.
//!
//! `windows::sandbox` hands the bytes to Windows; elsewhere only the tests
//! compile this module.

use std::fmt;
use std::path::{Path, PathBuf};

/// The names Windows gives to devices.
mod device;

#[cfg(test)]
mod tests;

/// The FlatBuffer's file identifier.
const IDENTIFIER: &[u8; 4] = b"PSEC";
/// The schema version: 1.1 is the first with the list-only folders.
const VERSION: (u16, u16) = (1, 1);
/// Every user-interface limit a job object has (`JOB_OBJECT_UILIMIT_*`, with
/// input injection and the input method): the value MXC sends by default.
const UI_RESTRICTIONS: u64 = 0x3FF;

/// Why a rule further down in a writable folder is refused.
const MOVABLE: &str =
    "below a folder that the command could rename, which takes it out of this rule";
/// The most bytes one specification takes.
const MAX_SPECIFICATION: usize = 1 << 20;

/// The width of an offset, a count and a table's link to its vtable.
const WORD: usize = 4;
/// The widest value in the buffer, `ui_restrictions`, which its end aligns to.
const WIDEST: usize = 8;

/// Vtable offsets of the root table's fields. Two fields keep the schema's
/// default and are left out: `capabilities` (6), so there are none, and
/// `disallow_win32k_system_calls` (8), because PowerShell does not load
/// without win32k.
mod root {
    /// `version`.
    pub(super) const VERSION: u16 = 4;
    /// `ui_restrictions`.
    pub(super) const UI_RESTRICTIONS: u16 = 10;
    /// `fs_read_write`.
    pub(super) const READ_WRITE: u16 = 12;
    /// `fs_read_only`.
    pub(super) const READ_ONLY: u16 = 14;
    /// `fs_deny`.
    pub(super) const DENY: u16 = 16;
    /// `network_policy`.
    pub(super) const NETWORK: u16 = 18;
    /// `fs_enumerate`, from version 1.1.
    pub(super) const ENUMERATE: u16 = 20;
}

/// The vtable offset of `egress` in the network policy.
const NETWORK_EGRESS: u16 = 6;

/// Why a policy was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PolicyRefusal {
    /// A path the specification cannot name.
    Path {
        /// The path, as the caller gave it.
        path: PathBuf,
        /// What is wrong with it.
        why: &'static str,
    },
    /// The specification is larger than its bound.
    TooLarge,
}

impl fmt::Display for PolicyRefusal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Path { ref path, why } => write!(out, "{}: {why}", path.display()),
            Self::TooLarge => write!(out, "the policy takes over {MAX_SPECIFICATION} bytes"),
        }
    }
}

impl std::error::Error for PolicyRefusal {}

/// `refusal` as an `Err`, traced on the way out.
fn refused<T>(refusal: PolicyRefusal) -> Result<T, PolicyRefusal> {
    #[cfg(feature = "trace")]
    crate::trace::debug!(error = %refusal, "sandbox policy: returning an error to the caller");
    Err(refusal)
}

/// `path` refused because of `why`.
fn refused_path<T>(path: &Path, why: &'static str) -> Result<T, PolicyRefusal> {
    refused(PolicyRefusal::Path {
        path: path.to_path_buf(),
        why,
    })
}

/// What a command in a [`Sandbox`](crate::process::Sandbox) may reach. The network
/// has no setting: every policy denies it. [`Sandbox`](crate::process::Sandbox) says
/// what of that was measured, and that UDP to another machine was not.
///
/// ```no_run
/// use lgwks_std::process::SandboxPolicy;
/// let mut policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
/// policy.read_only(r"C:\Windows").deny(r"C:\work-state");
/// ```
///
/// Every path is absolute, on a drive, and already resolved by the caller: a
/// link, a short name (`PROGRA~1`) or a mapped drive is another name for a
/// folder, and no rule here sees through it. A `\\?\` in front is taken.
/// [`Sandbox::new`](crate::process::Sandbox::new) refuses every other spelling and
/// changes none: `/` between names, a doubled or a trailing `\`, `.` and `..`, a name
/// that ends in a dot or a space, and a device's name such as `NUL` or `COM1.log`.
///
/// No path may be a whole volume, neither granted nor denied. Microsoft says that a
/// grant of a volume's root does not reach the folders below it (`microsoft/mxc`,
/// `docs/schema.md`). A denial that did the same would look like protection and be
/// none, so deny the folders themselves.
///
/// What nobody grants is unreadable, and its names do not show, with one
/// exception that is Windows' own: a folder whose access list names `ALL
/// APPLICATION PACKAGES`, as much of `C:\Windows` does, is open to every sandbox
/// until it is denied (`microsoft/mxc`, `docs/backends/process-container/
/// filesystem.md`).
///
/// **Rules follow names, not folders** (CWE-41, CWE-367). A command that may rename a
/// folder takes everything in it to a new name, for which there is no rule. Measured on
/// Windows 11 build 26200: with `tree\nest\closed` denied, a command renamed
/// `tree\nest`, then read and changed the denied file (ADR 0131). So a denied or a
/// read-only path inside a folder that may be written has to be that folder's direct
/// child. [`Sandbox::new`](crate::process::Sandbox::new) refuses one further down, for
/// each writable folder around it. The safest place for what a command must not reach
/// is outside every writable folder.
///
/// Denying a folder does not cancel a grant below it: Windows keeps the closer rule. So a state
/// directory may be denied above the workspaces in it, but a tool that lists the
/// folders above its own, as git does, can then fail. A state directory beside the
/// workspaces, denied, with the folders above listed, is the layout in which larry's
/// ADR 0272 measured git at work and the state's names hidden for both its accounts.
#[derive(Clone, Debug)]
pub struct SandboxPolicy {
    /// The working tree: read and written.
    tree: PathBuf,
    /// The scratch folder: read and written, and what `LOCALAPPDATA` names.
    scratch: PathBuf,
    /// Further folders read and written.
    read_write: Vec<PathBuf>,
    /// Folders read, never written.
    read_only: Vec<PathBuf>,
    /// Folders denied.
    deny: Vec<PathBuf>,
    /// Whether each folder above the tree is listed.
    lists_above: bool,
}

impl SandboxPolicy {
    /// Read and write `tree` and `scratch`, and nothing else.
    ///
    /// `scratch` is a folder of the caller's own for this sandbox, outside the
    /// tree: one that is the tree, holds it or lies in it is refused by
    /// [`Sandbox::new`](crate::process::Sandbox::new). Windows leaves folders of its own in it
    /// ([`Sandbox`](crate::process::Sandbox) says which), so the caller makes it
    /// before the first command and removes it with everything in it at the end.
    ///
    /// ```no_run
    /// use lgwks_std::process::SandboxPolicy;
    /// let policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
    /// ```
    #[must_use]
    pub fn for_tree(tree: impl Into<PathBuf>, scratch: impl Into<PathBuf>) -> Self {
        Self {
            tree: tree.into(),
            scratch: scratch.into(),
            read_write: Vec::new(),
            read_only: Vec::new(),
            deny: Vec::new(),
            lists_above: false,
        }
    }

    /// Read and write `path` too, with everything below it.
    ///
    /// ```no_run
    /// use lgwks_std::process::SandboxPolicy;
    /// let mut policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
    /// policy.read_write(r"D:\build-cache");
    /// ```
    pub fn read_write(&mut self, path: impl Into<PathBuf>) -> &mut Self {
        self.read_write.push(path.into());
        self
    }

    /// Read `path` with everything below it, never write it. A program and what
    /// it loads need this: nothing is readable that is not granted. In a folder
    /// that may be written it has to be a direct child, as in [`Self::deny`].
    ///
    /// ```no_run
    /// use lgwks_std::process::SandboxPolicy;
    /// let mut policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
    /// policy.read_only(r"C:\Windows").read_only(r"C:\Program Files");
    /// ```
    pub fn read_only(&mut self, path: impl Into<PathBuf>) -> &mut Self {
        self.read_only.push(path.into());
        self
    }

    /// Deny `path`, inside a listed folder too, and inside a granted one. In one that
    /// may be written it has to be a direct child ([`SandboxPolicy`] says why). A
    /// folder granted below it stays granted. A whole volume is refused, as in a grant.
    ///
    /// ```no_run
    /// use lgwks_std::process::SandboxPolicy;
    /// let mut policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
    /// policy.deny(r"C:\work-state");
    /// ```
    pub fn deny(&mut self, path: impl Into<PathBuf>) -> &mut Self {
        self.deny.push(path.into());
        self
    }

    /// Let each folder above the tree be listed, its volume included.
    ///
    /// **Listing is recursive**: Windows shows the names in every folder below a
    /// listed one, so this shows the names on the tree's whole volume, except
    /// below a denied folder. No content is readable by it. Leave it out unless a
    /// tool fails without it; git in a workspace is such a tool in some places
    /// and not in others (larry's ADR 0272), so try it rather than infer it.
    ///
    /// ```no_run
    /// use lgwks_std::process::SandboxPolicy;
    /// let mut policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
    /// policy.list_above_tree().deny(r"C:\work-state");
    /// ```
    pub fn list_above_tree(&mut self) -> &mut Self {
        self.lists_above = true;
        self
    }

    /// The tree and the scratch folder without a `\\?\` in front, as a start names
    /// them.
    ///
    /// # Errors
    ///
    /// As [`Self::specification`], for these two paths.
    pub(super) fn tree_and_scratch(&self) -> Result<(PathBuf, PathBuf), PolicyRefusal> {
        let tree = drive_path(&self.tree)?;
        let scratch = drive_path(&self.scratch)?;
        if holds(&tree, &scratch) || holds(&scratch, &tree) {
            return refused_path(&self.scratch, "the tree itself, a folder in it or above it");
        }
        Ok((PathBuf::from(tree), PathBuf::from(scratch)))
    }

    /// The policy as the bytes `CreateProcessSecurityEnvironment` reads.
    ///
    /// # Errors
    ///
    /// A path that is not an absolute drive path of plain names, a whole volume, a
    /// path both granted and denied, a scratch folder that is not apart from the
    /// tree, a rule that a rename could leave behind, and a policy past the size
    /// bound.
    pub(super) fn specification(&self) -> Result<Vec<u8>, PolicyRefusal> {
        let denied = self
            .deny
            .iter()
            .map(|path| below_a_volume(path, "a denial of a whole volume"))
            .collect::<Result<Vec<_>, _>>()?;
        let grant = |path: &PathBuf| granted(path, &denied);

        let tree = grant(&self.tree)?;
        // A denied folder above the tree stays in both lists: Windows hides its
        // names then, and shows those of the granted folders below it (measured,
        // larry's ADR 0272).
        let listed = if self.lists_above {
            folders_above(&tree)
        } else {
            Vec::new()
        };
        let read_write = std::iter::once(Ok(tree))
            .chain(
                std::iter::once(&self.scratch)
                    .chain(&self.read_write)
                    .map(grant),
            )
            .collect::<Result<Vec<_>, _>>()?;
        let read_only = self
            .read_only
            .iter()
            .map(grant)
            .collect::<Result<Vec<_>, _>>()?;
        self.tree_and_scratch()?;
        for (given, rule) in self
            .deny
            .iter()
            .zip(&denied)
            .chain(self.read_only.iter().zip(&read_only))
        {
            if read_write.iter().any(|grant| can_be_moved(grant, rule)) {
                return refused_path(given, MOVABLE);
            }
        }

        write_specification(&read_write, &read_only, &denied, &listed)
    }
}

/// `path` as a grant names it.
fn granted(path: &Path, denied: &[String]) -> Result<String, PolicyRefusal> {
    let text = below_a_volume(path, "a grant of a whole volume")?;
    if denied
        .iter()
        .any(|path| holds(path, &text) && holds(&text, path))
    {
        return refused_path(path, "both granted and denied");
    }
    Ok(text)
}

/// `path` as a list names it, or refused because of `whole` where it is a volume.
///
/// Microsoft says that a grant of a volume's root does not cascade, and nobody
/// measured a denial of one, so neither is taken for what it seems to say.
fn below_a_volume(path: &Path, whole: &'static str) -> Result<String, PolicyRefusal> {
    let text = drive_path(path)?;
    if text.ends_with('\\') {
        return refused_path(path, whole);
    }
    Ok(text)
}

/// Whether `rule` lies in the folder `grant` with another folder between them. A
/// command that may write `grant` can rename that one.
fn can_be_moved(grant: &str, rule: &str) -> bool {
    let parent = rule.rsplit_once('\\').map_or("", |(parent, _name)| parent);
    holds(grant, rule) && !holds(parent, grant)
}

/// Whether `inner` is `outer` or lies in it, both as [`drive_path`] gives them.
///
/// It matters only that no two names Windows takes for one are told apart. Two that it
/// tells apart may match here: the policy is then refused, and nothing is opened.
fn holds(outer: &str, inner: &str) -> bool {
    let closed = |path: &str| {
        let end = if path.ends_with('\\') { "" } else { r"\" };
        format!("{path}{end}")
    };
    let inner = closed(inner);
    let mut inner = inner.chars();
    closed(outer)
        .chars()
        .all(|letter| inner.next().is_some_and(|other| same(letter, other)))
}

/// Whether two letters may be one to Windows, which folds case by a table of its own:
/// they are if they have one upper case or one lower case. `ᾳ` and `ᾼ` have the same
/// two letters for an upper case, so the full mappings are compared.
fn same(one: char, other: char) -> bool {
    one == other
        || one.to_uppercase().eq(other.to_uppercase())
        || one.to_lowercase().eq(other.to_lowercase())
}

/// `path` as `C:\folder\name`, or `C:\` for a whole volume: the only result
/// that ends in a backslash.
///
/// Names that Windows would read as another name are refused, because the
/// comparison with the denied paths would miss them: `.`, `..`, a trailing dot
/// or space, `:`, which opens a stream, and a device's name.
fn drive_path(path: &Path) -> Result<String, PolicyRefusal> {
    let Some(text) = path.to_str() else {
        return refused_path(path, "not valid Unicode");
    };
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    let mut rest = text.chars();
    let drive = rest
        .next()
        .is_some_and(|letter| letter.is_ascii_alphabetic());
    if !drive || rest.next() != Some(':') || rest.next() != Some('\\') {
        return refused_path(path, "not an absolute path on a drive");
    }
    let names = rest.as_str();
    if !names.is_empty() {
        for name in names.split('\\') {
            if name.is_empty() {
                return refused_path(path, "an empty name");
            }
            if name.ends_with(['.', ' ']) {
                return refused_path(path, "a name that ends in a dot or a space");
            }
            if name.contains(|letter: char| letter < ' ' || r#"<>:"/|?*"#.contains(letter)) {
                return refused_path(path, "a character no Windows name holds");
            }
            if device::names_one(name) {
                return refused_path(path, "a name that Windows keeps for a device");
            }
        }
    }
    Ok(text.to_owned())
}

/// Each folder above `tree`, the nearest first and the volume last.
fn folders_above(tree: &str) -> Vec<String> {
    let mut above = Vec::new();
    let mut folder = tree;
    while let Some((parent, _name)) = folder.rsplit_once('\\') {
        if parent.contains('\\') {
            above.push(parent.to_owned());
        } else {
            above.push(format!("{parent}\\"));
        }
        folder = parent;
    }
    above
}

/// The buffer for the four path lists, with the network denied.
fn write_specification(
    read_write: &[String],
    read_only: &[String],
    denied: &[String],
    listed: &[String],
) -> Result<Vec<u8>, PolicyRefusal> {
    let mut buffer = TailFirst::default();
    let read_write = buffer.paths(read_write)?;
    let read_only = buffer.paths(read_only)?;
    let denied = buffer.paths(denied)?;
    // An egress table with no field set denies every destination. Without the
    // table, no egress rule is stated at all.
    let egress = buffer.table(&[])?;
    let network = buffer.table(&[(NETWORK_EGRESS, Field::Offset(egress))])?;
    let listed = buffer.paths(listed)?;

    let mut fields = vec![(root::UI_RESTRICTIONS, Field::Wide(UI_RESTRICTIONS))];
    for (slot, offset) in [
        (root::ENUMERATE, listed),
        (root::NETWORK, Some(network)),
        (root::DENY, denied),
        (root::READ_ONLY, read_only),
        (root::READ_WRITE, read_write),
    ] {
        fields.extend(offset.map(|offset| (slot, Field::Offset(offset))));
    }
    fields.push((root::VERSION, Field::Version(VERSION.0, VERSION.1)));
    let specification = buffer.table(&fields)?;
    buffer.finish(specification)
}

/// One field of a table.
#[derive(Clone, Copy)]
enum Field {
    /// The version structure, its major and minor number held in the table.
    Version(u16, u16),
    /// A 64-bit number.
    Wide(u64),
    /// Something already written, named by its distance from the buffer's end.
    Offset(u32),
}

/// A FlatBuffer under construction, held last byte first, so a length is also
/// a distance from the finished buffer's end.
#[derive(Default)]
struct TailFirst {
    /// The bytes so far, in reverse.
    bytes: Vec<u8>,
}

impl TailFirst {
    /// Put `value` in front of what is written.
    fn put(&mut self, value: &[u8]) {
        self.bytes.extend(value.iter().rev());
    }

    /// Pad so that, once `length` more bytes are in front, the front is a
    /// multiple of `width` from the end.
    fn align(&mut self, length: usize, width: usize) {
        while !self
            .bytes
            .len()
            .saturating_add(length)
            .is_multiple_of(width)
        {
            self.bytes.push(0);
        }
    }

    /// The distance from the end to what was written last.
    fn front(&self) -> Result<u32, PolicyRefusal> {
        if self.bytes.len() > MAX_SPECIFICATION {
            return refused(PolicyRefusal::TooLarge);
        }
        number(self.bytes.len())
    }

    /// An aligned link to `target`, which counts from the link itself.
    fn link(&mut self, target: u32) -> Result<(), PolicyRefusal> {
        self.align(WORD, WORD);
        let own = number(self.bytes.len().saturating_add(WORD))?;
        self.put(&own.saturating_sub(target).to_le_bytes());
        Ok(())
    }

    /// A vector of strings; `None` for no path, which leaves the field out.
    fn paths(&mut self, paths: &[String]) -> Result<Option<u32>, PolicyRefusal> {
        if paths.is_empty() {
            return Ok(None);
        }
        let mut written = Vec::with_capacity(paths.len());
        for path in paths {
            // A string is its length, its bytes and a NUL the length leaves out.
            self.align(path.len().saturating_add(1), WORD);
            self.put(&[0]);
            self.put(path.as_bytes());
            self.put(&number(path.len())?.to_le_bytes());
            written.push(self.front()?);
        }
        self.align(0, WORD);
        for &path in written.iter().rev() {
            self.link(path)?;
        }
        self.put(&number(paths.len())?.to_le_bytes());
        self.front().map(Some)
    }

    /// A table of `fields`, the first of them last in the buffer. Its vtable
    /// goes in front of it: no two tables here have one shape to share.
    fn table(&mut self, fields: &[(u16, Field)]) -> Result<u32, PolicyRefusal> {
        let end = self.front()?;
        let mut placed = Vec::with_capacity(fields.len());
        for &(slot, field) in fields {
            match field {
                Field::Version(major, minor) => {
                    self.align(WORD, 2);
                    self.put(&minor.to_le_bytes());
                    self.put(&major.to_le_bytes());
                }
                Field::Wide(value) => {
                    self.align(WIDEST, WIDEST);
                    self.put(&value.to_le_bytes());
                }
                Field::Offset(target) => self.link(target)?,
            }
            placed.push((slot, self.front()?));
        }
        self.align(WORD, WORD);
        let table = number(self.bytes.len().saturating_add(WORD))?;

        let last = fields.iter().map(|&(slot, _)| slot).max();
        let size = last.map_or(4, |slot| slot.saturating_add(2));
        let mut vtable = Vec::from(size.to_le_bytes());
        vtable.extend(short(table.saturating_sub(end))?.to_le_bytes());
        for slot in (4..size).step_by(2) {
            let found = placed.iter().find(|&&(held, _)| held == slot);
            let offset = found.map_or(0, |&(_, at)| table.saturating_sub(at));
            vtable.extend(short(offset)?.to_le_bytes());
        }

        // The vtable starts its own size in front of the table.
        self.put(&u32::from(size).to_le_bytes());
        self.put(&vtable);
        self.front()?;
        Ok(table)
    }

    /// The finished buffer, whose root table is `table`.
    fn finish(mut self, table: u32) -> Result<Vec<u8>, PolicyRefusal> {
        self.align(WORD.saturating_add(IDENTIFIER.len()), WIDEST);
        self.put(IDENTIFIER);
        self.link(table)?;
        self.front()?;
        self.bytes.reverse();
        Ok(self.bytes)
    }
}

/// `length` as the format's 32-bit number.
fn number(length: usize) -> Result<u32, PolicyRefusal> {
    let Ok(length) = u32::try_from(length) else {
        return refused(PolicyRefusal::TooLarge);
    };
    Ok(length)
}

/// `length` as a vtable's 16-bit number.
fn short(length: u32) -> Result<u16, PolicyRefusal> {
    let Ok(length) = u16::try_from(length) else {
        return refused(PolicyRefusal::TooLarge);
    };
    Ok(length)
}
