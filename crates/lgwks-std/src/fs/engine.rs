//! The traversal engine behind every walk entry point: the strict and tolerant modes, the
//! per-entry record, the shared context, and the recursion with its four bounds.

use std::collections::HashMap;
use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};

use super::{
    Descend, FileKind, OmissionStage, WalkEntry, WalkFailure, WalkLimits, WalkOmission,
    WalkOptions, WalkReport,
};

/// How the walk engine answers an omission.
///
/// Strict is the fail-closed mode: the first omission refuses the whole
/// walk. Tolerant records the omission and continues with the rest of the
/// tree. Root resolution is not omittable in either mode: without a resolved
/// root path neither mode can apply its root-bounded symlink policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WalkMode {
    /// Refuse the first incomplete observation.
    Strict,
    /// Return observed entries and explicitly record omissions.
    Tolerant,
}

/// What the engine records for one admitted entry, and the one read that
/// classifies it.
///
/// This is how the path walks and the metadata walk stay one traversal: a
/// path record classifies from the directory entry's file type, which most
/// platforms answer from the listing itself, and a [`WalkEntry`] classifies
/// from one `lstat` it then keeps. Neither reads an entry twice.
pub(super) trait Record: Sized {
    /// What classifying one entry reads.
    type Stat;
    /// Reads `entry`'s classification without following a final symlink.
    fn stat(entry: &DirEntry) -> io::Result<Self::Stat>;
    /// The file type the read established.
    fn file_type(stat: &Self::Stat) -> fs::FileType;
    /// The record kept for an admitted entry.
    fn record(path: PathBuf, kind: FileKind, stat: Self::Stat, root_components: usize) -> Self;
}

impl Record for PathBuf {
    type Stat = fs::FileType;

    fn stat(entry: &DirEntry) -> io::Result<fs::FileType> {
        entry.file_type()
    }

    fn file_type(stat: &fs::FileType) -> fs::FileType {
        *stat
    }

    fn record(path: PathBuf, _kind: FileKind, _stat: fs::FileType, _root: usize) -> Self {
        path
    }
}

impl Record for WalkEntry {
    type Stat = fs::Metadata;

    fn stat(entry: &DirEntry) -> io::Result<fs::Metadata> {
        // `DirEntry::metadata` does not traverse a final symlink on any
        // platform std supports: it is the entry's own `lstat`.
        entry.metadata()
    }

    fn file_type(stat: &fs::Metadata) -> fs::FileType {
        stat.file_type()
    }

    fn record(path: PathBuf, kind: FileKind, stat: fs::Metadata, root_components: usize) -> Self {
        Self {
            path,
            kind,
            metadata: stat,
            root_components,
        }
    }
}

/// The predicate the path walks run under: every entry is entered.
pub(super) fn enter_everything(_path: &Path, _kind: FileKind) -> Descend {
    Descend::Enter
}

/// Everything one walk call shares, threaded through the recursion.
///
/// A single context is what keeps the engine's functions under the argument
/// limit as modes and omission sinks join the traversal state: each function
/// takes the path it acts on, its depth, and the walk it belongs to.
struct WalkContext<'a, E, P> {
    /// The resolved root directory used by best-effort path checks.
    canonical_root: &'a Path,
    /// Components of `canonical_root`, so a record can name its relative path.
    root_components: usize,
    /// Depth bound, symlink policy and ordering.
    options: &'a WalkOptions,
    /// Whether the first omission refuses or is recorded.
    mode: WalkMode,
    /// Entries admitted so far, in walk order.
    out: &'a mut Vec<E>,
    /// Omissions recorded so far, in walk order.
    omissions: &'a mut Vec<WalkOmission>,
    /// Canonical directories already entered, for loop termination, each
    /// with the shallowest depth it was entered at.
    visited: &'a mut HashMap<PathBuf, Visit>,
    /// Optional producer ceilings; absent only for legacy materializers.
    limits: Option<&'a WalkLimits>,
    /// The caller's per-entry decision.
    prune: P,
    /// Number of directory entries observed so far.
    entries_seen: usize,
    /// Cumulative path-byte charge.
    path_bytes_seen: usize,
    /// Set when tolerant traversal returns a budget-limited prefix.
    budget_exhausted: bool,
    /// Set when the predicate answered [`Descend::Stop`].
    stopped: bool,
}

/// Runs every entry point through the same traversal engine.
pub(super) fn run_walk<E, P>(
    root: &Path,
    options: &WalkOptions,
    mode: WalkMode,
    limits: Option<&WalkLimits>,
    prune: P,
) -> io::Result<WalkReport<E>>
where
    E: Record,
    P: FnMut(&Path, FileKind) -> Descend,
{
    let canonical_root = root.canonicalize().map_err(|source| {
        let kind = source.kind();
        io::Error::new(
            kind,
            WalkFailure {
                path: root.to_path_buf(),
                stage: OmissionStage::RootResolution,
                source,
            },
        )
    })?;
    let mut report = WalkReport::new(options);
    let mut visited = HashMap::new();
    let mut ctx = WalkContext {
        canonical_root: &canonical_root,
        root_components: canonical_root.components().count(),
        options,
        mode,
        out: &mut report.entries,
        omissions: &mut report.omissions,
        visited: &mut visited,
        limits,
        prune,
        entries_seen: 0,
        path_bytes_seen: 0,
        budget_exhausted: false,
        stopped: false,
    };
    walk_recursive(root, &canonical_root, 0, &mut ctx)?;
    report.budget_exhausted = ctx.budget_exhausted;
    report.stopped = ctx.stopped;
    Ok(report)
}

/// Refuses an omission under `mode`: strict returns the error, tolerant
/// records it and continues.
///
/// The two arms are the whole of the strict/tolerant contract. Every
/// omission in the engine passes through here, so no new omission site can
/// silently pick a mode: it states one by calling this.
fn omit<E, P>(ctx: &mut WalkContext<'_, E, P>, omission: WalkOmission) -> io::Result<()> {
    if ctx.mode == WalkMode::Strict {
        let kind = omission.error.kind();
        let refusal = Err(io::Error::new(
            kind,
            WalkFailure {
                path: omission.path,
                stage: omission.stage,
                source: omission.error,
            },
        ));
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "omit: returning an error to the caller");
        return refusal;
    }
    if let Some(limits) = ctx.limits
        && ctx.omissions.len() >= limits.max_omissions
    {
        ctx.budget_exhausted = true;
        return Ok(());
    }
    ctx.omissions.push(omission);
    Ok(())
}

/// Charges an observed path and entry before the directory list retains it.
fn charge_entry<E, P>(
    ctx: &mut WalkContext<'_, E, P>,
    path: &Path,
    directory_entries: usize,
) -> io::Result<bool> {
    let Some(limits) = ctx.limits else {
        return Ok(true);
    };
    let next_count = ctx.entries_seen.saturating_add(1);
    let next_path_bytes = ctx.path_bytes_seen.saturating_add(path.as_os_str().len());
    let exceeded = next_count > limits.max_entries
        || directory_entries >= limits.max_directory_entries
        || next_path_bytes > limits.max_path_bytes;
    if exceeded {
        if ctx.mode == WalkMode::Strict {
            omit(
                ctx,
                WalkOmission {
                    path: path.to_path_buf(),
                    stage: OmissionStage::ResourceBudget,
                    error: io::Error::new(
                        io::ErrorKind::OutOfMemory,
                        "filesystem walk budget reached",
                    ),
                },
            )?;
        } else {
            ctx.budget_exhausted = true;
        }
        return Ok(false);
    }
    ctx.entries_seen = next_count;
    ctx.path_bytes_seen = next_path_bytes;
    Ok(true)
}

/// What the walk knows of one canonical directory it entered.
#[derive(Debug, Clone, Copy)]
struct Visit {
    /// The shallowest depth the directory was entered at.
    depth: usize,
    /// Whether `max_depth` cut anything below it on that entry.
    cut: bool,
}

/// Whether to enter a directory, from [`track_canonical_visit`].
enum Admission {
    /// Walk it. The key, when the path resolved, is the visit to settle.
    Enter(Option<PathBuf>),
    /// Already walked at least as deep as this path could reach. The flag is
    /// whether `max_depth` cut that earlier walk.
    Skip(bool),
}

/// Records that `dir` is entered at `depth`, or says why it is not.
///
/// The map holds canonical paths, so the same directory reached through two
/// different symlinks (or through `..`) is recognised as one node and a symlink
/// loop terminates instead of recursing until the stack is exhausted. A
/// directory is entered again only when its earlier entry was cut by
/// `max_depth` and this path is shallower: the shallower path reaches levels
/// the deeper one could not (#913 item 7), and depth strictly falls on each
/// re-entry, so each directory is entered at most `max_depth + 1` times. A
/// skipped directory that was cut makes the caller's walk cut too, so a later
/// shallower path to the caller re-enters it. A path that could not be
/// canonicalised (`None`) is treated as new rather than skipped; the caller
/// reports that failure, or any later failure to read it.
fn track_canonical_visit(
    canonical: Option<&PathBuf>,
    depth: usize,
    visited: &mut HashMap<PathBuf, Visit>,
) -> Admission {
    let Some(canonical) = canonical else {
        return Admission::Enter(None);
    };
    if let Some(seen) = visited.get(canonical)
        && !(seen.cut && depth < seen.depth)
    {
        return Admission::Skip(seen.cut);
    }
    visited.insert(canonical.clone(), Visit { depth, cut: false });
    Admission::Enter(Some(canonical.clone()))
}

/// Reads a directory into a bounded working set and records item errors.
///
/// Sorting by filename makes output deterministic across filesystems. With
/// limits present, entry count, per-directory width and cumulative path bytes
/// are charged before each `DirEntry` is retained.
fn read_sorted_entries<E, P>(
    dir: &Path,
    logical_dir: &Path,
    sort_alphabetically: bool,
    ctx: &mut WalkContext<'_, E, P>,
) -> io::Result<Vec<DirEntry>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        match item {
            Ok(entry) => {
                let output_path = logical_dir.join(entry.file_name());
                if !charge_entry(ctx, &output_path, entries.len())? {
                    break;
                }
                entries.push(entry);
            }
            Err(error) => {
                omit(
                    ctx,
                    WalkOmission {
                        path: logical_dir.to_path_buf(),
                        stage: OmissionStage::ReadEntries,
                        error,
                    },
                )?;
                if ctx.budget_exhausted {
                    break;
                }
            }
        }
    }
    if sort_alphabetically {
        entries.sort_by_cached_key(DirEntry::file_name);
    }
    Ok(entries)
}

/// Resolves a symlink's target, relative to the directory holding the link.
///
/// `read_link` returns the target exactly as stored, so a relative target is
/// meaningful only against the link's own directory. A failed read is an
/// omission, not evidence that the link is outside the root.
fn resolve_symlink_path(dir: &Path, path: &Path) -> io::Result<PathBuf> {
    let target = fs::read_link(path)?;
    if target.is_relative() {
        Ok(dir.join(target))
    } else {
        Ok(target)
    }
}

/// What one successful symlink resolution establishes.
struct SymlinkResolution {
    /// Whether the target lies within the root and may be listed.
    within_root: bool,
    /// The canonical in-root directory to traverse, when the target is one.
    directory: Option<PathBuf>,
}

/// Resolves a symlink once for both its listed and traversed decisions.
///
/// A failed `read_link` or canonicalization is an omission; a successfully
/// resolved target outside the root is a policy exclusion. Canonicalizing
/// before comparing avoids textual-prefix mistakes, while the public contract
/// remains best-effort against concurrent replacement.
fn resolve_symlink(
    dir: &Path,
    path: &Path,
    canonical_root: &Path,
) -> io::Result<SymlinkResolution> {
    let resolved = resolve_symlink_path(dir, path)?;
    let canon = resolved.canonicalize()?;
    let within_root = canon.starts_with(canonical_root);
    let directory = (within_root && canon.is_dir()).then_some(canon);
    Ok(SymlinkResolution {
        within_root,
        directory,
    })
}

/// Recurses into a subdirectory that has already been accepted.
///
/// Kept separate from the symlink path so the two ways of descending are
/// readable side by side; `depth` is the depth of `path` itself, and
/// `walk_recursive` is what bounds it against `options.max_depth`.
fn handle_directory_entry<E, P>(
    path: &Path,
    logical_path: &Path,
    depth: usize,
    ctx: &mut WalkContext<'_, E, P>,
) -> io::Result<bool>
where
    E: Record,
    P: FnMut(&Path, FileKind) -> Descend,
{
    walk_recursive(path, logical_path, depth, ctx)
}

/// Descends through a symlink entry when the options allow it.
///
/// The link is followed only when `follow_symlinks` is set *and* the resolved
/// target stays within the root policy, so enabling the option widens the walk to
/// links within the root and never to the rest of the filesystem. `depth` is
/// the link's own depth, so a chain of links cannot buy extra levels.
fn handle_symlink_entry<E, P>(
    target_dir: Option<PathBuf>,
    logical_path: &Path,
    depth: usize,
    ctx: &mut WalkContext<'_, E, P>,
) -> io::Result<bool>
where
    E: Record,
    P: FnMut(&Path, FileKind) -> Descend,
{
    if ctx.options.follow_symlinks
        && let Some(target_dir) = target_dir
    {
        return walk_recursive(&target_dir, logical_path, depth, ctx);
    }
    Ok(false)
}

/// Offers one admitted entry to the caller's predicate and records it.
///
/// The entry is recorded under every answer; the answer is whether the walk
/// may go below it. A stop is latched on the context, which every loop in the
/// engine checks before it reads anything further.
fn admit<E, P>(
    ctx: &mut WalkContext<'_, E, P>,
    logical_path: PathBuf,
    kind: FileKind,
    stat: E::Stat,
) -> bool
where
    E: Record,
    P: FnMut(&Path, FileKind) -> Descend,
{
    let decision = (ctx.prune)(&logical_path, kind);
    ctx.out
        .push(E::record(logical_path, kind, stat, ctx.root_components));
    match decision {
        Descend::Enter => true,
        Descend::Skip => false,
        Descend::Stop => {
            ctx.stopped = true;
            false
        }
    }
}

/// Classifies one directory entry and records it under the walk's policy.
///
/// Directories are recorded and then descended into, symlinks are recorded and
/// possibly followed, and regular files are recorded; the caller's predicate
/// decides, per admitted entry, whether the walk goes below it. An entry whose
/// file type cannot be read is an omission under both modes — refused by
/// strict, reported by tolerant — never a silent skip: the walk observed a
/// name it cannot classify, and guessing "file" would misreport a directory
/// the walk then fails to descend into.
fn process_entry<E, P>(
    entry: &DirEntry,
    dir: &Path,
    logical_dir: &Path,
    current_depth: usize,
    ctx: &mut WalkContext<'_, E, P>,
) -> io::Result<bool>
where
    E: Record,
    P: FnMut(&Path, FileKind) -> Descend,
{
    let path = entry.path();
    let logical_path = logical_dir.join(entry.file_name());
    let stat = match E::stat(entry) {
        Ok(stat) => stat,
        Err(error) => {
            omit(
                ctx,
                WalkOmission {
                    path: logical_path,
                    stage: OmissionStage::EntryType,
                    error,
                },
            )?;
            return Ok(false);
        }
    };
    let file_type = E::file_type(&stat);
    let kind = FileKind::of(file_type);

    // One level deeper than the directory being read. `current_depth` is
    // already bounded by `options.max_depth` when the walk recurses, and a
    // directory tree cannot be deeper than `usize::MAX` levels, so this cannot
    // saturate.
    let next_depth = current_depth.saturating_add(1);
    if file_type.is_dir() {
        if admit(ctx, logical_path.clone(), kind, stat) {
            return handle_directory_entry(&path, &logical_path, next_depth, ctx);
        }
    } else if file_type.is_symlink() {
        let resolution = match resolve_symlink(dir, &path, ctx.canonical_root) {
            Ok(resolution) => resolution,
            Err(error) => {
                omit(
                    ctx,
                    WalkOmission {
                        path: logical_path.clone(),
                        stage: OmissionStage::SymlinkTarget,
                        error,
                    },
                )?;
                return Ok(false);
            }
        };
        // A link outside the root is a policy exclusion: never listed, never
        // offered to the predicate, and its `directory` is `None`.
        if resolution.within_root && admit(ctx, logical_path.clone(), kind, stat) {
            return handle_symlink_entry(resolution.directory, &logical_path, next_depth, ctx);
        }
    } else {
        admit(ctx, logical_path, kind, stat);
    }
    Ok(false)
}

/// Checks that `dir` currently resolves to an in-root directory.
///
/// Returns the canonical path string observed by this path-based check. Failure
/// means the directory cannot be canonicalised or resolves outside the
/// root. The caller treats that as an omission — refused by strict, reported
/// by tolerant. This is not a filesystem-object identity, and a later
/// path-based read is not bound to this pathname; the
/// surrounding before/after checks are best-effort only.
fn check_directory_path(dir: &Path, canonical_root: &Path) -> io::Result<PathBuf> {
    require_within_root(dir, dir.canonicalize()?, canonical_root)
}

/// Refuses `canon`, the canonical path `dir` resolved to, when it lies
/// outside the root; [`check_directory_path`] with the resolution done.
fn require_within_root(dir: &Path, canon: PathBuf, canonical_root: &Path) -> io::Result<PathBuf> {
    if !canon.starts_with(canonical_root) {
        let refusal = Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "walked directory {} resolves outside the root",
                dir.display()
            ),
        ));
        #[cfg(feature = "trace")]
        crate::trace::debug!(error = ?refusal.as_ref().err(), "check_directory_path: returning an error to the caller");
        return refusal;
    }
    Ok(canon)
}

/// Walks `dir` depth-first, appending every entry the policy admits.
///
/// The recursion has four bounds, and all four are needed for
/// INV-FS-SAFE-WALK: `options.max_depth` caps how deep the walk goes, the
/// canonical-visited set makes a symlink loop terminate, the root check
/// decides which symlinks are followed at all, and the
/// before/after canonical-path checks determine whether what was read may be
/// reported. `dir` is the directory currently being read and `current_depth`
/// is its depth; the root call is depth zero, so `max_depth: 0` reports only
/// the root's own children.
///
/// The read happens through the original path, so reported entry paths keep
/// the spelling the caller walked. The canonical path string is checked
/// before and after; if those observations differ, entries read in between
/// are discarded. This does not establish filesystem-object identity. A
/// swap forth and back inside the window, or replacement at the same path,
/// remains invisible. A handle-relative platform API is required to close
/// that threat model; the public contract says trusted-tree listing.
///
/// Returns whether `max_depth` cut anything at or below `dir`, which is what
/// lets a later, shallower path re-enter it.
fn walk_recursive<E, P>(
    dir: &Path,
    logical_dir: &Path,
    current_depth: usize,
    ctx: &mut WalkContext<'_, E, P>,
) -> io::Result<bool>
where
    E: Record,
    P: FnMut(&Path, FileKind) -> Descend,
{
    if current_depth > ctx.options.max_depth {
        return Ok(true);
    }
    if ctx.budget_exhausted || ctx.stopped {
        return Ok(false);
    }
    // One resolution serves the visited set and the first canonical-path
    // observation: nothing touches the filesystem between the two uses.
    let observed = dir.canonicalize();
    let key = match track_canonical_visit(observed.as_ref().ok(), current_depth, ctx.visited) {
        Admission::Enter(key) => key,
        Admission::Skip(cut) => return Ok(cut),
    };
    let cut = walk_entered(dir, logical_dir, current_depth, observed, ctx)?;
    if let Some(visit) = key.and_then(|key| ctx.visited.get_mut(&key)) {
        visit.cut = cut;
    }
    Ok(cut)
}

/// Reads and records one directory [`walk_recursive`] has admitted, and
/// says whether `max_depth` cut anything below it. `observed` is the
/// canonicalization of `dir` taken just before admission: the first of the
/// two canonical-path observations.
fn walk_entered<E, P>(
    dir: &Path,
    logical_dir: &Path,
    current_depth: usize,
    observed: io::Result<PathBuf>,
    ctx: &mut WalkContext<'_, E, P>,
) -> io::Result<bool>
where
    E: Record,
    P: FnMut(&Path, FileKind) -> Descend,
{
    let checked = observed.and_then(|canon| require_within_root(dir, canon, ctx.canonical_root));
    let canonical_path = match checked {
        Ok(canonical_path) => canonical_path,
        Err(error) => {
            omit(
                ctx,
                WalkOmission {
                    path: logical_dir.to_path_buf(),
                    stage: OmissionStage::DirectoryResolution,
                    error,
                },
            )?;
            return Ok(false);
        }
    };
    let out_len = ctx.out.len();
    let omissions_len = ctx.omissions.len();
    let listed = match read_sorted_entries(dir, logical_dir, ctx.options.sort_alphabetically, ctx) {
        Ok(entries) => entries,
        Err(error) => {
            if error
                .get_ref()
                .is_some_and(|source| source.is::<WalkFailure>())
            {
                let refusal = Err(error);
                #[cfg(feature = "trace")]
                crate::trace::debug!(error = ?refusal.as_ref().err(), "walk_recursive: returning an error to the caller");
                return refusal;
            }
            omit(
                ctx,
                WalkOmission {
                    path: logical_dir.to_path_buf(),
                    stage: OmissionStage::ReadEntries,
                    error,
                },
            )?;
            return Ok(false);
        }
    };
    let budget_reached_during_listing = ctx.budget_exhausted;
    let mut cut = false;
    for entry in &listed {
        if ctx.stopped || (ctx.budget_exhausted && !budget_reached_during_listing) {
            break;
        }
        cut |= process_entry(entry, dir, logical_dir, current_depth, ctx)?;
    }
    // The second canonical-path observation: anything read above is reported
    // only if the path string still resolves the same way. On a
    // mismatch the entries and any omissions recorded for them are rolled
    // back — a partial attribution to a path with changed canonical
    // resolution is exactly the
    // outside-content-under-inside-names failure — and the directory itself
    // is recorded as the omission.
    match check_directory_path(dir, ctx.canonical_root) {
        Ok(again) if again == canonical_path => Ok(cut),
        changed => {
            ctx.out.truncate(out_len);
            ctx.omissions.truncate(omissions_len);
            let error = match changed {
                Ok(_) => io::Error::new(
                    io::ErrorKind::InvalidData,
                    "walked directory changed canonical path during the read",
                ),
                Err(error) => error,
            };
            omit(
                ctx,
                WalkOmission {
                    path: logical_dir.to_path_buf(),
                    stage: OmissionStage::DirectoryResolution,
                    error,
                },
            )?;
            Ok(cut)
        }
    }
}
