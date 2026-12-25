//! `Dir::create_new_like`: what the creating call is told and what a file that got
//! another list comes to, on the stand-ins; and what Windows makes of a told list.

use super::*;

/// `S-1-5-21-9`.
const ONE: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 9, 0, 0, 0];

/// An entry of the kind `kind` (0 allows, 1 denies) with the flags `flags`, for
/// [`ONE`] and the rights `rights`.
fn entry(kind: u8, flags: u8, rights: u32) -> Vec<u8> {
    let mut made = vec![kind, flags, 24, 0];
    made.extend(rights.to_le_bytes());
    made.extend(ONE);
    made
}

/// A list of `entries`.
fn list(protected: bool, entries: Option<Vec<Vec<u8>>>) -> AccessList {
    AccessList {
        protected,
        auto_inherited: !protected,
        revision: 2,
        entries,
    }
}

/// As many entries as a list holds; as Miri is slow, fewer there.
const MOST: usize = if cfg!(miri) { 175 } else { 2730 };

/// The lists that every step has to carry whole: a deny entry before inherited
/// ones, no entry, no list, an entry of a kind that nothing here reads, and as many
/// entries as a list holds.
fn hostile() -> [AccessList; 6] {
    let mixed = vec![entry(1, 0, 2), entry(0, 0, 3), entry(0, 0x10, 1)];
    let unread = vec![vec![9, 0, 8, 0, 1, 0, 0, 0]];
    [
        list(false, Some(mixed.clone())),
        list(true, Some(mixed)),
        list(true, Some(Vec::new())),
        list(false, None),
        list(true, Some(unread)),
        list(true, Some(vec![entry(1, 0, 1); MOST])),
    ]
}

/// The open file whose list is taken.
fn old() -> Open<'static> {
    Open {
        api: &STAND_IN,
        handle: std::ptr::without_provenance_mut(OLD),
    }
}

/// [`create_like_at`] where the creates and opens find `finds` and each list that
/// is asked for is the next of `lists`.
fn like(
    finds: &[Result<Object, NtStatus>],
    lists: &[Result<AccessList, i32>],
    with: impl FnOnce(&mut Kernel),
) -> io::Result<()> {
    served(
        finds,
        |kernel| {
            kernel.lists = lists.iter().cloned().collect();
            with(kernel);
        },
        |root| create_like_at(root, &name(), &old()).map(drop),
    )
}

/// The list goes out in the creating call, whole and with its flags, and one that
/// comes back the same is accepted. Nothing is removed.
#[test]
fn a_list_is_told_in_the_creating_call() -> Outcome {
    for wanted in hostile() {
        like(
            &[Ok(FILE)],
            &[Ok(wanted.clone()), Ok(wanted.clone())],
            plain,
        )?;
        let asked = asked();
        let [ref create] = asked[..] else {
            return Err(format!("one create: {asked:?}").into());
        };
        assert_eq!(
            (create.name.as_str(), create.access, create.disposition),
            ("k", 0x12_0196, 2)
        );
        let told = create.list.as_deref().ok_or("a list was told")?;
        assert_eq!(AccessList::read(told)?, wanted);
        assert_eq!(told.get(4..16), Some([0; 12].as_slice()), "and no owner");
        assert_eq!(self::told(), [], "nothing is removed");
    }
    Ok(())
}

/// A file that came with any other list, or whose list cannot be read, is opened
/// anew through its own handle, removed, and the call refuses.
#[test]
fn another_list_is_removed_and_refused() -> Outcome {
    let [wanted, protected, empty, none, ..] = hostile();
    let unmarked = list(
        false,
        Some(vec![entry(1, 0, 2), entry(0, 0, 3), entry(0, 0, 1)]),
    );
    for got in [protected, empty, none, unmarked] {
        let refused = like(
            &[Ok(FILE), Ok(FILE)],
            &[Ok(wanted.clone()), Ok(got.clone())],
            plain,
        );
        assert_eq!(
            kind_of(refused),
            Some(io::ErrorKind::Unsupported),
            "{got:?}"
        );
        let asked = asked();
        let again = asked.last().ok_or("an open")?;
        assert_eq!(
            (again.name.as_str(), again.access, again.disposition),
            ("", 0x11_0080, 1),
            "the file itself, for deletion"
        );
        assert_eq!(self::told(), [Told::DisposeEx(0x13)]);
    }
    let unread = like(&[Ok(FILE), Ok(FILE)], &[Ok(wanted), Err(5)], plain);
    assert_eq!(code(unread), Some(5), "the reason is kept");
    assert_eq!(told(), [Told::DisposeEx(0x13)]);
    Ok(())
}

/// A file that cannot be removed is told of, with both reasons.
#[test]
fn a_file_that_stays_is_told_of() {
    let [wanted, got, ..] = hostile();
    let refused = like(&[Ok(FILE), Err(DENIED)], &[Ok(wanted), Ok(got)], plain).err();
    let said = refused.map(|error| (error.kind(), error.to_string()));
    assert!(
        matches!(said, Some((io::ErrorKind::Unsupported, ref said)) if said.contains("still there")),
        "{said:?}"
    );
}

/// What has no list to take is refused before anything is made: a directory, a
/// link, a pipe, a list that cannot be read or is too long to be told.
#[test]
fn an_old_file_that_gives_no_list_makes_nothing() {
    let object = |object| move |kernel: &mut Kernel| kernel.old = object;
    assert_eq!(code(like(&[], &[], object(DIRECTORY))), Some(336));
    assert_eq!(code(like(&[], &[], object(LINKED))), Some(1921));
    let pipe = like(&[], &[], |kernel| kernel.file_type = 3);
    assert_eq!(kind_of(pipe), Some(io::ErrorKind::Unsupported));
    assert_eq!(code(like(&[], &[Err(5)], plain)), Some(5));
    let long = list(true, Some(vec![entry(1, 0, 1); 2731]));
    let long = like(&[], &[Ok(long)], plain);
    assert_eq!(kind_of(long), Some(io::ErrorKind::InvalidData));
    assert_eq!(asked(), [], "nothing is made");
}

/// A name that is taken is refused as such, and what has it is left alone.
#[test]
fn a_taken_name_is_left_alone() {
    let [wanted, ..] = hostile();
    let taken = like(&[Err(TAKEN)], &[Ok(wanted)], plain);
    assert_eq!(kind_of(taken), Some(io::ErrorKind::AlreadyExists));
    assert_eq!(asked().len(), 1, "one create");
    assert_eq!(told(), [], "and no removal");
}

/// The live kernel. Whether Windows keeps a told list is not documented for every
/// case, so each prints a line that begins with `LIKE`.
#[cfg(not(miri))]
mod live {
    use std::fs;
    use std::io::Write as _;
    use std::os::windows::io::AsHandle as _;
    use std::path::PathBuf;

    use super::super::super::super::Dir;
    use super::super::live::{icacls, set_access};
    use super::*;
    use crate::fs::private::acl::Sid;

    /// Everyone, whom `here` hands an entry down for.
    const EVERYONE: &str = "S-1-1-0";
    /// The Guests group, which `there` hands one down for.
    const GUESTS: &str = "S-1-5-32-546";

    /// Two folders, each of which hands an entry down that the other does not.
    struct Place {
        /// Holds both; removed on drop.
        folder: tempfile::TempDir,
        /// `here`, held.
        here: Dir,
    }

    impl Place {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let folder = tempfile::tempdir()?;
            for (name, who) in [("here", EVERYONE), ("there", GUESTS)] {
                let path = folder.path().join(name);
                fs::create_dir(&path)?;
                set_access(&path, &["/grant", &format!("*{who}:(OI)(CI)(R)")])?;
            }
            let here = Dir::open(folder.path().join("here"))?;
            Ok(Self { folder, here })
        }

        /// The path `name` below the two folders.
        fn at(&self, name: &str) -> PathBuf {
            self.folder.path().join(name)
        }

        /// `here\old`, as any program makes it, changed by `icacls` with each of
        /// `told`, and open for reading only. It is opened first: a list that
        /// lets nobody in would refuse the open.
        fn old(&self, told: &[&[&str]]) -> Result<File, Box<dyn std::error::Error>> {
            let path = self.at(r"here\old");
            fs::write(&path, b"old")?;
            let old = File::open(&path)?;
            for told in told {
                set_access(&path, told)?;
            }
            Ok(old)
        }

        /// `here\old`, made with `list` by the call under test itself.
        fn told(&self, list: &AccessList) -> Result<File, Box<dyn std::error::Error>> {
            let told = SecurityBuffer::of(&list.descriptor().ok_or("it fits")?);
            let root = Open::of(&NATIVE, &self.here.held);
            let name = Component::of("old")?;
            let made = create_at(&root, &name, GENERIC_READ, New::ToldFile(&told))?;
            Ok(made.into_file())
        }

        /// What Windows makes of the list of `old` with no check after it, and what
        /// the public call answers: `true` where that is a file. Both are printed.
        /// A returned file always has the very list, and a refusal leaves no file.
        fn answers(&self, case: &str, old: &File) -> Result<bool, Box<dyn std::error::Error>> {
            let wanted = access_list(old.as_handle())?;
            let told = SecurityBuffer::of(&wanted.descriptor().ok_or("it fits")?);
            let root = Open::of(&NATIVE, &self.here.held);
            let probe = Component::of("probe")?;
            let raw = create_at(&root, &probe, GENERIC_WRITE, New::ToldFile(&told))?;
            let got = list_of(&raw.open())?;
            drop(raw);
            let made = self.here.create_new_like("new", old);
            writeln!(
                io::stderr(),
                "LIKE {case}: Windows {}; the call: {:?}\n  told {}\n  made {}",
                wanted
                    .lost_in(&got)
                    .map_or("kept the list".to_owned(), |lost| format!("changed {lost}")),
                made.as_ref().map(drop),
                short(&wanted),
                short(&got),
            )?;
            let new = self.at(r"here\new");
            let kept = match made {
                Ok(file) => {
                    assert_eq!(file.metadata()?.len(), 0, "{case}: it is empty");
                    let got = access_list(file.as_handle())?;
                    assert_eq!(wanted.lost_in(&got), None, "{case}: {got:?}");
                    true
                }
                Err(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::Unsupported, "{case}: {error}");
                    assert!(!new.exists(), "{case}: the file is still there");
                    false
                }
            };
            Ok(kept)
        }
    }

    /// Whether `file` has an entry for `who` that is marked as inherited.
    fn inherits(file: &File, who: &str) -> io::Result<bool> {
        let entries = access_list(file.as_handle())?.entries.unwrap_or_default();
        Ok(entries.iter().any(|entry| {
            let marked = entry.get(1).is_some_and(|flags| flags & 0x10 != 0);
            let named = entry.get(8..).and_then(Sid::read);
            marked && named.is_some_and(|sid| sid.to_string() == who)
        }))
    }

    /// `list` in one line, a long one by its size.
    fn short(list: &AccessList) -> String {
        let entries = list.entries.as_ref().map(|entries| {
            let shown = entries.iter().take(8).map(|entry| {
                let rights = entry.get(4..8).unwrap_or_default();
                let who = entry.get(8..).and_then(Sid::read);
                format!("{:x?} {rights:x?} {who:?}", entry.get(..2))
            });
            (entries.len(), shown.collect::<Vec<_>>())
        });
        format!("protected: {}, {entries:x?}", list.protected)
    }

    /// The two ordinary cases, which `create_new_like` is for: a file that has what
    /// its folder gave it, and one with entries of its own beside that, a denial
    /// among them. If one of these fails, the call is of no use and has to change.
    #[test]
    fn a_file_and_its_new_self_in_one_folder_have_one_list() -> Outcome {
        let user = std::env::var("USERNAME")?;
        let denied = format!("{user}:(X)");
        let own: [&[&str]; 2] = [&["/grant", "*S-1-5-32-546:(R)"], &["/deny", &denied]];
        for (case, told) in [("inherited", &own[..0]), ("inherited and explicit", &own)] {
            let place = Place::new()?;
            let old = place.old(told)?;
            let had = access_list(old.as_handle())?;
            let entries = had.entries.clone().unwrap_or_default();
            let is = |kind: u8, inherited: bool| {
                entries.iter().any(|entry| {
                    let marked = entry.get(1).is_some_and(|flags| flags & 0x10 != 0);
                    entry.first() == Some(&kind) && marked == inherited
                })
            };
            assert!(
                !had.protected && is(0, true),
                "{case}: the premise: {had:?}"
            );
            let (allows, denies) = (is(0, false), is(1, false));
            let own = !told.is_empty();
            assert_eq!((allows, denies), (own, own), "{case}: the premise: {had:?}");
            assert!(place.answers(case, &old)?, "{case}: it is refused");
            let [old, new] = ["old", "new"].map(|name| icacls(&place.at("here").join(name)));
            assert_eq!(old?, new?, "{case}: `icacls` sees one list");
        }
        Ok(())
    }

    /// A protected list is taken as it is told: by icacls, with every entry copied
    /// or none left, and told here, empty, of denials and as long as a list can be.
    #[test]
    fn a_protected_list_is_kept_as_it_is() -> Outcome {
        let place = Place::new()?;
        let old = place.old(&[&["/inheritance:d"], &["/grant", "*S-1-5-32-546:(R)"]])?;
        assert!(access_list(old.as_handle())?.protected, "the premise");
        assert!(place.answers("protected copy", &old)?);
        let place = Place::new()?;
        let old = place.old(&[&["/inheritance:r"]])?;
        assert!(access_list(old.as_handle())?.protected, "the premise");
        assert!(place.answers("protected and bare", &old)?);
        let [_, _, empty, ..] = hostile();
        let denials = list(true, Some(vec![entry(1, 0, 1), entry(0, 0, 0x12_0089)]));
        let long = list(true, Some(vec![entry(1, 0, 1); 2700]));
        for (case, told) in [("empty", empty), ("denials", denials), ("long", long)] {
            let place = Place::new()?;
            let old = place.told(&told)?;
            assert_eq!(
                told.lost_in(&access_list(old.as_handle())?),
                None,
                "{case}: the old file has the list"
            );
            assert!(place.answers(case, &old)?, "{case}: it is refused");
        }
        Ok(())
    }

    /// The list of `old` is kept, once it is seen to have an entry for `who` marked as
    /// inherited that a new file in `here` does not get.
    fn foreign(place: &Place, old: &File, who: &str, case: &str) -> Outcome {
        fs::write(place.at(r"here\plain"), b"")?;
        let plain = File::open(place.at(r"here\plain"))?;
        assert!(
            inherits(old, who)?,
            "{case}: the premise: the old file has it"
        );
        assert!(
            !inherits(&plain, who)?,
            "{case}: the premise: `here` lacks it"
        );
        assert!(place.answers(case, old)?, "{case}: it is refused");
        Ok(())
    }

    /// The cases in which the documents let Windows work out another list. It kept
    /// each when this was measured, so a refusal here is news about Windows.
    #[test]
    fn a_list_from_elsewhere_is_kept_whole() -> Outcome {
        // An entry marked as inherited that `here` does not give: the old file was
        // made elsewhere and is still there, or was moved here while it was open. A
        // move changes no list.
        for (case, is_moved) in [("in another folder", false), ("moved here", true)] {
            let place = Place::new()?;
            fs::write(place.at(r"there\old"), b"old")?;
            let old = File::open(place.at(r"there\old"))?;
            if is_moved {
                fs::rename(place.at(r"there\old"), place.at(r"here\old"))?;
            }
            foreign(&place, &old, GUESTS, case)?;
        }
        // The folder's own list changed and did not reach the old file, which was
        // elsewhere at that time: `icacls` hands a change on to what is in the folder.
        let place = Place::new()?;
        let old = place.old(&[])?;
        fs::rename(place.at(r"here\old"), place.at(r"there\away"))?;
        let here = place.at("here");
        set_access(&here, &["/remove:g", &format!("*{EVERYONE}")])?;
        set_access(&here, &["/grant", &format!("*{GUESTS}:(OI)(CI)(R)")])?;
        fs::rename(place.at(r"there\away"), place.at(r"here\old"))?;
        assert!(
            !inherits(&old, GUESTS)?,
            "the premise: it lacks the new entry"
        );
        foreign(&place, &old, EVERYONE, "folder changed since")?;
        // Unprotected with no inherited entry, and with no list at all.
        for (case, entries) in [
            (
                "unprotected, none inherited",
                Some(vec![entry(0, 0, 0x12_0089)]),
            ),
            ("no list", None),
        ] {
            for protected in [false, true] {
                let place = Place::new()?;
                let old = place.told(&list(protected, entries.clone()))?;
                assert!(
                    place.answers(case, &old)?,
                    "{case}, told as protected {protected}: it is refused"
                );
            }
        }
        Ok(())
    }

    /// The list is the open file's, whatever has its name now, and the owner-only
    /// file of this module gives an owner-only one.
    #[test]
    fn the_handle_and_not_the_name_gives_the_list() -> Outcome {
        let place = Place::new()?;
        drop(place.here.create_new("old")?);
        let old = File::open(place.at(r"here\old"))?;
        fs::rename(place.at(r"here\old"), place.at(r"there\away"))?;
        fs::write(place.at(r"here\old"), b"another, open to everyone")?;
        assert!(place.answers("renamed meanwhile", &old)?);
        crate::fs::private::check(&File::open(place.at(r"here\new"))?)?;
        Ok(())
    }

    /// A file deleted meanwhile still has its list, or the system says that it
    /// cannot be read; then nothing is made.
    #[test]
    fn a_deleted_file_gives_its_list_or_an_error() -> Outcome {
        let place = Place::new()?;
        let old = place.old(&[])?;
        let wanted = access_list(old.as_handle())?;
        fs::remove_file(place.at(r"here\old"))?;
        let made = place.here.create_new_like("new", &old);
        writeln!(io::stderr(), "LIKE deleted meanwhile: {made:?}")?;
        match made {
            Ok(file) => {
                let got = access_list(file.as_handle())?;
                assert_eq!(wanted.lost_in(&got), None, "{got:?}");
            }
            Err(_) => assert!(!place.at(r"here\new").exists(), "nothing is made"),
        }
        Ok(())
    }
}
