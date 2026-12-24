//! The specification against Microsoft's own writer and an independent reader.
//!
//! [`FULL`] and [`SMALL`] are what the bindings `flatc` generates from the
//! schema write for the same two policies, taken once outside this tree:
//! `microsoft/mxc` at `947f4f5`, crate `flatbuffers` 25.12.19, schema SHA-256
//! `0daa0f8894e25bd43ab95abbe24aa5acacdef9b17e546e5d1d37dd031d9c50a1`.
//! [`read`] follows the FlatBuffers format from the root and answers an error
//! for any step out of bounds, off its alignment or into an unknown field.

use std::path::PathBuf;

use super::{PolicyRefusal, SandboxPolicy};
use crate::seeded::{DrawError, Seeded};

/// What a test returns: any failure, named.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Seeds the round trip runs.
const SEEDS: u64 = 4_096;

/// Two folders read and written, two read, one denied, five listed.
const FULL: &str = "\
    24000000505345430000000000001600\
    28000400000000001c0008000c001000\
    14001800160000000100010008010000\
    cc000000a80000009400000010000000\
    ff030000000000000000000005000000\
    580000003c0000002400000010000000\
    0400000003000000433a5c0008000000\
    433a5c5573657273000000000c000000\
    433a5c55736572735c64657600000000\
    11000000433a5c55736572735c646576\
    5c776f726b00000014000000433a5c55\
    736572735c6465765c776f726b5c7431\
    00000000080008000000040008000000\
    08000000040004000400000001000000\
    0400000011000000433a5c5573657273\
    5c6465765c2e73736800000002000000\
    18000000040000000b000000433a5c54\
    6f6f6c735cc3a90014000000433a5c50\
    726f6772616d2046696c65735c476974\
    00000000020000001800000004000000\
    0a000000443a5c736372617463680000\
    19000000433a5c55736572735c646576\
    5c776f726b5c74315c74726565000000";

/// A tree and its scratch folder and nothing else: three lists are absent.
const SMALL: &str = "\
    20000000505345430000000014001c00\
    04000000000010000800000000000c00\
    14000000010001002c00000018000000\
    ff030000000000000000000008000800\
    00000400080000000800000004000400\
    04000000020000001400000004000000\
    04000000433a5c730000000004000000\
    433a5c7700000000";

/// The policy [`FULL`] was written for.
fn full_policy() -> SandboxPolicy {
    let mut policy = SandboxPolicy::for_tree(r"\\?\C:\Users\dev\work\t1\tree", r"D:\scratch");
    policy
        .list_above_tree()
        .read_only(r"C:\Program Files\Git")
        .read_only("C:\\Tools\\\u{e9}")
        .deny(r"C:\Users\dev\.ssh");
    policy
}

/// Byte for byte what Microsoft's generated writer produces.
#[test]
fn a_specification_equals_the_generated_writers_bytes() -> Outcome {
    let small = SandboxPolicy::for_tree(r"C:\w", r"C:\s");
    for (policy, golden) in [(full_policy(), FULL), (small, SMALL)] {
        let written = crate::hex::encode(&policy.specification()?);
        assert_eq!(written, golden, "{policy:?}");
    }
    Ok(())
}

/// `Ok` where `holds`, or `why` it does not.
fn check(holds: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    holds.then_some(()).ok_or_else(why)
}

/// The `N` bytes at `at`, which is a multiple of `width`.
fn bytes_at<const N: usize>(bytes: &[u8], at: usize, width: usize) -> Result<[u8; N], String> {
    check(at.is_multiple_of(width), || {
        format!("offset {at} is not a multiple of {width}")
    })?;
    bytes
        .get(at..)
        .and_then(<[u8]>::first_chunk::<N>)
        .copied()
        .ok_or_else(|| format!("{N} bytes at {at} pass the end"))
}

/// The 16-bit number at `at`.
fn half(bytes: &[u8], at: usize) -> Result<usize, String> {
    bytes_at(bytes, at, 2).map(|value| usize::from(u16::from_le_bytes(value)))
}

/// The 32-bit number at `at`.
fn word(bytes: &[u8], at: usize) -> Result<usize, String> {
    let value = u32::from_le_bytes(bytes_at(bytes, at, 4)?);
    usize::try_from(value).map_err(|error| error.to_string())
}

/// `at` moved on by `by`.
fn past(at: usize, by: usize) -> Result<usize, String> {
    at.checked_add(by)
        .ok_or_else(|| "an offset overflows".to_owned())
}

/// Where the offset at `at` leads, always forward.
fn follow(bytes: &[u8], at: usize) -> Result<usize, String> {
    let by = word(bytes, at)?;
    check(by != 0, || format!("a null offset at {at}"))?;
    past(at, by)
}

/// Where each field of a table is, `None` for one that is absent.
struct Table {
    /// Field positions, from vtable offset 4 on.
    fields: Vec<Option<usize>>,
}

impl Table {
    /// The table at `at`, which may hold at most `known` fields.
    fn read(bytes: &[u8], at: usize, known: usize) -> Result<Self, String> {
        let back = i32::from_le_bytes(bytes_at(bytes, at, 4)?);
        let vtable = isize::try_from(back)
            .ok()
            .and_then(|back| at.checked_add_signed(back.checked_neg()?))
            .ok_or("a vtable before the buffer")?;
        let vtable_size = half(bytes, vtable)?;
        let table_size = half(bytes, past(vtable, 2)?)?;
        check(past(at, table_size)? <= bytes.len(), || {
            format!("the table at {at} passes the end")
        })?;
        let mut fields = Vec::new();
        for slot in (4..vtable_size).step_by(2) {
            let offset = half(bytes, past(vtable, slot)?)?;
            check(offset < table_size, || {
                format!("field {slot} lies outside its table")
            })?;
            fields.push(if offset == 0 {
                None
            } else {
                Some(past(at, offset)?)
            });
        }
        check(fields.len() <= known, || {
            format!("{} fields, {known} known", fields.len())
        })?;
        Ok(Self { fields })
    }

    /// Where the field at vtable offset `slot` is.
    fn field(&self, slot: usize) -> Option<usize> {
        let index = slot.checked_sub(4)?.checked_div(2)?;
        self.fields.get(index).copied().flatten()
    }
}

/// The strings of the vector the offset at `at` leads to; none for no field.
fn strings(bytes: &[u8], at: Option<usize>) -> Result<Vec<String>, String> {
    let Some(at) = at else {
        return Ok(Vec::new());
    };
    let vector = follow(bytes, at)?;
    let count = word(bytes, vector)?;
    check(count != 0, || "a present list is empty".to_owned())?;
    let mut list = Vec::new();
    let mut entry = vector;
    for _ in 0..count {
        entry = past(entry, 4)?;
        let string = follow(bytes, entry)?;
        let start = past(string, 4)?;
        let end = past(start, word(bytes, string)?)?;
        let text = bytes.get(start..end).ok_or("a string passes the end")?;
        check(bytes.get(end) == Some(&0), || {
            "a string is not closed by a NUL".to_owned()
        })?;
        list.push(String::from_utf8(text.to_vec()).map_err(|error| error.to_string())?);
    }
    Ok(list)
}

/// The four path lists of a specification.
#[derive(Debug, PartialEq, Eq)]
struct Lists {
    /// `fs_read_write`.
    read_write: Vec<String>,
    /// `fs_read_only`.
    read_only: Vec<String>,
    /// `fs_deny`.
    deny: Vec<String>,
    /// `fs_enumerate`.
    enumerate: Vec<String>,
}

/// The path lists of `bytes`, once every other field held its one value.
fn read(bytes: &[u8]) -> Result<Lists, String> {
    check(bytes_at(bytes, 4, 4)? == *b"PSEC", || {
        "not a PSEC buffer".to_owned()
    })?;
    // Vtable offsets 4 to 20 are version 1.1; 22 came with 1.3.
    let root = Table::read(bytes, follow(bytes, 0)?, 9)?;
    let version = root.field(4).ok_or("no version")?;
    let version = (half(bytes, version)?, half(bytes, past(version, 2)?)?);
    check(version == (1, 1), || format!("version {version:?}"))?;
    check(root.field(6).is_none() && root.field(8).is_none(), || {
        "a capability is named or win32k is off".to_owned()
    })?;
    let restrictions = bytes_at(bytes, root.field(10).ok_or("no restrictions")?, 8)?;
    check(u64::from_le_bytes(restrictions) == 0x3FF, || {
        format!("restrictions {restrictions:?}")
    })?;
    let network = root.field(18).ok_or("no network policy")?;
    let network = Table::read(bytes, follow(bytes, network)?, 4)?;
    check(
        ![4, 8, 10].iter().any(|&slot| network.field(slot).is_some()),
        || "a proxy, a peer or an ingress rule is named".to_owned(),
    )?;
    let egress = network.field(6).ok_or("no egress policy")?;
    let egress = Table::read(bytes, follow(bytes, egress)?, 3)?;
    check(egress.fields.iter().all(Option::is_none), || {
        "the egress policy is not the default, deny".to_owned()
    })?;
    let read_write = strings(bytes, root.field(12))?;
    let read_only = strings(bytes, root.field(14))?;
    let deny = strings(bytes, root.field(16))?;
    let enumerate = strings(bytes, root.field(20))?;
    Ok(Lists {
        read_write,
        read_only,
        deny,
        enumerate,
    })
}

/// `list` as owned strings.
fn owned(list: &[&str]) -> Vec<String> {
    list.iter().map(|&text| text.to_owned()).collect()
}

/// The reader against Microsoft's bytes, whole and with any byte cut off, so
/// it can judge the writer.
#[test]
fn the_reader_reads_the_generated_writers_bytes() -> Outcome {
    let bytes = crate::hex::decode(FULL)?;
    let expected = Lists {
        read_write: owned(&[r"C:\Users\dev\work\t1\tree", r"D:\scratch"]),
        read_only: owned(&[r"C:\Program Files\Git", "C:\\Tools\\\u{e9}"]),
        deny: owned(&[r"C:\Users\dev\.ssh"]),
        enumerate: owned(&[
            r"C:\Users\dev\work\t1",
            r"C:\Users\dev\work",
            r"C:\Users\dev",
            r"C:\Users",
            r"C:\",
        ]),
    };
    assert_eq!(read(&bytes)?, expected, "the fields of the full policy");
    // The last three bytes pad the last string.
    for length in 0..bytes.len().saturating_sub(3) {
        let cut = bytes.get(..length).ok_or("a cut past the end")?;
        assert!(read(cut).is_err(), "{length} bytes read as a whole buffer");
    }
    Ok(())
}

/// A seeded path of one to six names on drive `C:`, each starting with `tag`.
fn seeded_path(rng: &mut Seeded, tag: &str) -> Result<Vec<String>, DrawError> {
    let mut names = Vec::new();
    for _ in 0..=rng.below(6)? {
        let mut name = tag.to_owned();
        for _ in 0..rng.below(12)? {
            let pieces = ["a", "Z", " b", ".c", "é", "中", "😀"];
            name.extend(pieces.get(rng.index(pieces.len())?).copied());
        }
        names.push(name);
    }
    Ok(names)
}

/// `names` as a path on drive `C:`.
fn on_drive(names: &[String]) -> String {
    format!(r"C:\{}", names.join(r"\"))
}

/// Any policy reads back as the lists it was given, the folders above its tree
/// listed only where it asks for them.
#[test]
fn sim_sandbox_policy_reads_back_as_it_was_given() -> Outcome {
    for seed in 0..SEEDS {
        let mut rng = Seeded::from_seed(seed);
        let mut tree = seeded_path(&mut rng, "t")?;
        let scratch = on_drive(&seeded_path(&mut rng, "s")?);
        let mut expected = Lists {
            read_write: vec![on_drive(&tree), scratch.clone()],
            read_only: Vec::new(),
            deny: Vec::new(),
            enumerate: Vec::new(),
        };
        let verbatim = if rng.below(2)? == 0 { r"\\?\" } else { "" };
        let mut policy =
            SandboxPolicy::for_tree(format!("{verbatim}{}", on_drive(&tree)), &scratch);
        if rng.below(2)? == 0 {
            policy.list_above_tree();
            while tree.pop().is_some() {
                expected.enumerate.push(on_drive(&tree));
            }
        }
        for _ in 0..rng.below(12)? {
            match rng.below(3)? {
                0 => {
                    let path = on_drive(&seeded_path(&mut rng, "w")?);
                    policy.read_write(&path);
                    expected.read_write.push(path);
                }
                1 => {
                    let path = on_drive(&seeded_path(&mut rng, "r")?);
                    policy.read_only(&path);
                    expected.read_only.push(path);
                }
                _ => {
                    let path = on_drive(&seeded_path(&mut rng, "d")?);
                    policy.deny(&path);
                    expected.deny.push(path);
                }
            }
        }
        let bytes = policy.specification()?;
        assert!(bytes.len().is_multiple_of(8), "seed {seed}: end alignment");
        assert_eq!(read(&bytes)?, expected, "seed {seed}");
    }
    Ok(())
}

/// A denied folder above the tree reaches the bytes in both lists: Windows then
/// hides its names and still opens the granted folders below it (measured,
/// larry's ADR 0272).
#[test]
fn a_denied_folder_above_the_tree_stays_in_both_lists() -> Outcome {
    let mut policy = SandboxPolicy::for_tree(r"C:\state\ws\t1\tree", r"C:\s");
    policy.list_above_tree().deny(r"C:\state");
    let lists = read(&policy.specification()?)?;
    assert_eq!(lists.deny, owned(&[r"C:\state"]), "denied as given");
    assert_eq!(
        lists.enumerate,
        owned(&[r"C:\state\ws\t1", r"C:\state\ws", r"C:\state", r"C:\"]),
        "listed as given"
    );
    Ok(())
}

/// Why `policy` was refused, with the path it names.
fn refusal(policy: &SandboxPolicy) -> Result<(PathBuf, &'static str), String> {
    match policy.specification() {
        Err(PolicyRefusal::Path { path, why }) => Ok((path, why)),
        other => Err(format!("{other:?}")),
    }
}

/// Every path that is not one plain name on a drive is refused in each list,
/// and the refusal names it as the caller wrote it.
#[test]
fn a_path_windows_would_read_otherwise_is_refused_in_every_list() -> Outcome {
    let not_on_a_drive = "not an absolute path on a drive";
    let ending = "a name that ends in a dot or a space";
    let character = "a character no Windows name holds";
    for (path, expected) in [
        ("", not_on_a_drive),
        ("folder", not_on_a_drive),
        (r"\folder", not_on_a_drive),
        ("C:", not_on_a_drive),
        ("C:folder", not_on_a_drive),
        ("C:/folder", not_on_a_drive),
        (r"\\server\share\folder", not_on_a_drive),
        (r"\\?\UNC\server\share\folder", not_on_a_drive),
        (r"\\?\Volume{0}\folder", not_on_a_drive),
        (r"\\.\C:\folder", not_on_a_drive),
        (r"\\?\\\?\C:\folder", not_on_a_drive),
        (r"é:\folder", not_on_a_drive),
        (r"C:\a\\b", "an empty name"),
        (r"C:\a\", "an empty name"),
        (r"C:\a\..\b", ending),
        (r"C:\.\a", ending),
        (r"C:\a.", ending),
        (r"C:\a \b", ending),
        (r"C:\a/b", character),
        (r"C:\a:stream", character),
        (r"C:\a*", character),
        ("C:\\a\0b", character),
        ("C:\\a\nb", character),
    ] {
        let base = SandboxPolicy::for_tree(r"C:\w", r"C:\s");
        let mut writes = base.clone();
        writes.read_write(path);
        let mut reads = base.clone();
        reads.read_only(path);
        let mut denies = base;
        denies.deny(path);
        let tree = SandboxPolicy::for_tree(path, r"C:\s");
        let scratch = SandboxPolicy::for_tree(r"C:\w", path);
        assert!(
            scratch.tree_and_scratch().is_err(),
            "{path:?} names no scratch"
        );
        for policy in [tree, scratch, writes, reads, denies] {
            assert_eq!(
                refusal(&policy)?,
                (PathBuf::from(path), expected),
                "{path:?}"
            );
        }
    }
    Ok(())
}

/// A name that is no Unicode text: on Windows half a surrogate pair, on Unix
/// the bytes such a half would take.
#[test]
fn a_path_that_is_not_unicode_is_refused() -> Outcome {
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt as _;
        std::ffi::OsString::from_wide(&[0x43, 0x3A, 0x5C, 0xD800])
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt as _;
        std::ffi::OsString::from_vec(b"C:\\\xED\xA0\x80".to_vec())
    };
    let path = PathBuf::from(name);
    assert_eq!(
        refusal(&SandboxPolicy::for_tree(&path, r"C:\s"))?,
        (path, "not valid Unicode"),
        "an unpaired surrogate"
    );
    Ok(())
}

/// A name that opens a device is refused in every case and with every extension, and
/// one that only starts like it is taken.
#[test]
fn a_device_is_no_name_in_a_path() -> Outcome {
    for name in [
        "CON",
        "con",
        "Prn",
        "aux",
        "NUL",
        "nul.txt",
        "nul .txt",
        "NUL.a.b",
        "CONIN$",
        "conout$",
        "COM1",
        "com9.log",
        "COM0",
        "LPT1",
        "lpt0",
        "COM\u{b9}",
        "LPT\u{b3}.x",
    ] {
        for path in [format!(r"C:\a\{name}"), format!(r"C:\{name}\a")] {
            let mut policy = SandboxPolicy::for_tree(r"C:\w", r"C:\s");
            policy.deny(&path);
            assert_eq!(
                refusal(&policy)?,
                (
                    PathBuf::from(&path),
                    "a name that Windows keeps for a device"
                ),
                "{path}"
            );
        }
    }
    for name in [
        "CONSOLE",
        "null",
        "COM",
        "COM10",
        "COM1x",
        "xCOM1",
        "LPT",
        "a.nul",
        "auxiliary",
        ".con",
        "COM\u{b4}",
    ] {
        let mut policy = SandboxPolicy::for_tree(r"C:\w", r"C:\s");
        policy.deny(format!(r"C:\{name}"));
        assert!(policy.specification().is_ok(), "{name} is a plain name");
    }
    Ok(())
}

/// A command that may rename a folder between its grant and a rule takes the rule's
/// folder out of it (measured, run 51643108212), so such a rule is refused for each
/// writable grant around it. A grant's direct child is taken.
#[test]
fn a_rule_that_a_rename_could_leave_behind_is_refused() -> Outcome {
    let movable = "below a folder that the command could rename, which takes it out of this rule";
    let base = || {
        let mut policy = SandboxPolicy::for_tree(r"C:\w\tree", r"C:\w\s");
        policy.read_write(r"D:\cache").read_write(r"D:\cache\a\b");
        policy
    };
    let both = |path: &str| {
        let (mut denies, mut reads) = (base(), base());
        denies.deny(path);
        reads.read_only(path);
        [denies, reads]
    };
    for path in [
        r"C:\w\tree\nest\closed",
        r"C:\w\tree\a\b\c",
        r"\\?\c:\W\TREE\nest\closed",
        r"C:\w\s\nest\closed",
        r"D:\cache\a\closed",
        // A direct child of the inner grant, and further down in the outer one.
        r"D:\cache\a\b\closed",
    ] {
        for policy in both(path) {
            assert_eq!(refusal(&policy)?, (PathBuf::from(path), movable), "{path}");
        }
    }
    for path in [
        r"C:\w\tree\closed",
        r"\\?\c:\W\tree\CLOSED",
        r"C:\w\s\closed",
        r"D:\cache\closed",
        r"C:\w\tree2\nest\closed",
        r"C:\w\state\nest\closed",
        r"C:\w",
        r"C:\w\t",
    ] {
        for policy in both(path) {
            assert!(policy.specification().is_ok(), "{path}");
        }
    }
    // Inside a folder that is only read, nothing can be renamed.
    let mut policy = base();
    policy.read_only(r"C:\Tools").deny(r"C:\Tools\a\b\closed");
    assert!(policy.specification().is_ok(), "below a read-only folder");
    Ok(())
}

/// Letters that Windows may take for one are one here, those included whose upper
/// case is several letters, or an ASCII one: where that is in doubt, it is refused.
#[test]
fn two_cases_of_any_letter_are_one_name() {
    for (one, other) in [
        ("a", "A"),
        ("é", "É"),
        ("\u{1fb3}", "\u{1fbc}"),
        ("\u{1f80}", "\u{1f88}"),
        ("ß", "\u{1e9e}"),
        ("ǆ", "ǅ"),
        ("k", "\u{212a}"),
        ("s", "ſ"),
        ("\u{10428}", "\u{10400}"),
    ] {
        for (grant, rule) in [(one, other), (other, one)] {
            let base = || SandboxPolicy::for_tree(format!(r"C:\{grant}"), r"D:\s");
            let mut same = base();
            same.deny(format!(r"C:\{rule}"));
            let mut deep = base();
            deep.deny(format!(r"C:\{rule}\nest\closed"));
            let scratch = SandboxPolicy::for_tree(format!(r"C:\{grant}"), format!(r"C:\{rule}\s"));
            for policy in [same, deep, scratch] {
                assert!(refusal(&policy).is_ok(), "{one} and {other}: {policy:?}");
            }
            let mut child = base();
            child.deny(format!(r"C:\{rule}\closed"));
            assert!(
                child.specification().is_ok(),
                "{one} and {other}: a direct child"
            );
        }
    }
}

/// The scratch folder is apart from the tree, whatever the case and the form.
#[test]
fn a_scratch_folder_that_is_not_apart_from_the_tree_is_refused() -> Outcome {
    for (tree, scratch) in [
        (r"C:\w", r"C:\w"),
        (r"C:\Work", r"\\?\c:\wORK"),
        (r"C:\w", r"C:\w\scratch"),
        (r"C:\w\É", r"C:\W\é\a\b"),
        (r"C:\s\w", r"C:\s"),
        (r"\\?\C:\s\a\w", r"c:\S"),
    ] {
        let policy = SandboxPolicy::for_tree(tree, scratch);
        let expected = (
            PathBuf::from(scratch),
            "the tree itself, a folder in it or above it",
        );
        assert_eq!(refusal(&policy)?, expected, "{tree} and {scratch}");
        assert!(policy.tree_and_scratch().is_err(), "{tree} and {scratch}");
    }
    for (tree, scratch) in [
        (r"C:\w", r"C:\w2"),
        (r"C:\w2", r"C:\w"),
        (r"C:\a\w", r"C:\a\s"),
        (r"C:\w", r"D:\w"),
    ] {
        let policy = SandboxPolicy::for_tree(tree, scratch);
        assert!(policy.specification().is_ok(), "{tree} and {scratch}");
    }
    Ok(())
}

/// A whole volume is neither granted nor denied; one path is never both granted and
/// denied, in any case or form.
#[test]
fn a_rule_for_a_volume_or_a_grant_of_a_denied_path_is_refused() -> Outcome {
    let volume = "a grant of a whole volume";
    let denial = "a denial of a whole volume";
    let both = "both granted and denied";
    let with = |tree: &str, write: &str, read: &str, deny: &str| {
        let mut policy = SandboxPolicy::for_tree(tree, write);
        policy.read_only(read).deny(deny);
        policy
    };
    for (policy, path, why) in [
        (with(r"C:\", r"C:\w", r"C:\r", r"C:\d"), r"C:\", volume),
        (
            with(r"C:\t", r"\\?\D:\", r"C:\r", r"C:\d"),
            r"\\?\D:\",
            volume,
        ),
        (with(r"C:\t", r"C:\w", r"D:\", r"C:\d"), r"D:\", volume),
        (with(r"C:\t", r"C:\w", r"C:\r", r"C:\"), r"C:\", denial),
        (
            with(r"C:\t", r"C:\w", r"C:\r", r"\\?\d:\"),
            r"\\?\d:\",
            denial,
        ),
        (
            with(r"C:\Tree", r"C:\w", r"C:\r", r"c:\tREE"),
            r"C:\Tree",
            both,
        ),
        (
            with(r"C:\t", r"\\?\C:\w", r"C:\r", r"C:\W"),
            r"\\?\C:\w",
            both,
        ),
        (with(r"C:\t", r"C:\w", r"C:\É", r"\\?\C:\é"), r"C:\É", both),
    ] {
        assert_eq!(refusal(&policy)?, (PathBuf::from(path), why), "{policy:?}");
    }

    let lists = read(&with(r"C:\d\t", r"C:\d\w", r"C:\r", r"C:\d").specification()?)?;
    assert_eq!(
        lists.read_write,
        owned(&[r"C:\d\t", r"C:\d\w"]),
        "a grant below a denied folder is taken"
    );
    Ok(())
}

/// The size bound takes a policy that fills it and refuses the next larger one.
#[test]
fn a_policy_past_its_size_bound_is_refused() -> Outcome {
    let sized = |length: usize| {
        let mut policy = SandboxPolicy::for_tree(r"C:\w", r"C:\s");
        policy.read_only(format!(r"C:\{}", "a".repeat(length)));
        policy.specification()
    };
    let bound: usize = 1 << 20;
    let around = sized(4_096)?.len().saturating_sub(4_096);
    let filling = bound.saturating_sub(around);
    assert_eq!(
        sized(filling)?.len(),
        bound,
        "a policy that fills the bound"
    );
    assert_eq!(
        sized(filling.saturating_add(8)),
        Err(PolicyRefusal::TooLarge),
        "one step past the bound"
    );
    Ok(())
}

/// Both folders are named to a command as plain paths.
#[test]
fn the_two_folders_lose_their_verbatim_prefix() -> Outcome {
    for front in ["", r"\\?\"] {
        let folder = |path: &str| format!("{front}{path}");
        assert_eq!(
            SandboxPolicy::for_tree(folder(r"C:\w"), folder(r"C:\work\s")).tree_and_scratch()?,
            (PathBuf::from(r"C:\w"), PathBuf::from(r"C:\work\s")),
            "{front}"
        );
    }
    Ok(())
}
