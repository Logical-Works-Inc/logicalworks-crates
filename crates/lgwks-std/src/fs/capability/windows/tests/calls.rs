//! What each call asks of the kernel and makes of the answer, on the stand-ins.

use super::*;

/// Every call that takes the held directory and one name, or none.
const CALLS: [Call; 12] = [
    |root| directory_at(root, &name(), READ_DIRECTORY).map(drop),
    |root| entry_at(root, &name(), OpenFlags::read()).map(drop),
    |root| entry_at(root, &name(), OpenFlags::create_truncate()).map(drop),
    |root| create_at(root, &name(), GENERIC_WRITE, New::OwnersFile).map(drop),
    |root| create_at(root, &name(), GENERIC_WRITE, New::InheritingFile).map(drop),
    |root| create_at(root, &name(), 0, New::InheritingDirectory).map(drop),
    |root| remove_at(root, &name(), false),
    |root| replace_at(root, &name(), &name()),
    |root| link_at(root, &name(), &name()),
    |root| target_at(root, &name()).map(drop),
    |root| names_at(root, &mut Collector::new(ListLimits::default())),
    |root| Flusher::of(root).map(drop),
];

/// The whole of an ordinary open: the name, only the access it needs, the link
/// left as itself and none gone through, nothing created, one open.
#[test]
fn an_open_asks_for_the_name_itself() -> Outcome {
    served(&[Ok(DIRECTORY)], plain, |root| {
        directory_at(root, &name(), READ_DIRECTORY).map(drop)
    })?;
    assert_eq!(
        asked(),
        [Asked {
            name: "k".to_owned(),
            access: 0x10_0081,
            disposition: 1,
            options: 0x20_0021,
            object: 0x1040,
            list: None,
        }]
    );
    served(&[Ok(FILE)], plain, |root| {
        entry_at(root, &name(), OpenFlags::read()).map(drop)
    })?;
    let read = asked();
    let read = read.first().ok_or("one open")?;
    assert_eq!((read.access, read.disposition), (0x12_0089, 1));
    assert_eq!((read.options, read.object), ITSELF);
    Ok(())
}

/// Every refusal of an open is the system's own, keeps its kind, and opens
/// nothing more; "delete pending" is not made "access denied".
#[test]
fn a_refused_open_keeps_its_reason() {
    let cases = [
        (ABSENT, 2, io::ErrorKind::NotFound),
        (DENIED, 5, io::ErrorKind::PermissionDenied),
        (TAKEN, 183, io::ErrorKind::AlreadyExists),
        (IN_USE, 32, io::Error::from_raw_os_error(32).kind()),
        (
            STATUS_DELETE_PENDING,
            303,
            io::Error::from_raw_os_error(303).kind(),
        ),
    ];
    for (status, want, kind) in cases {
        for (index, call) in CALLS.into_iter().enumerate() {
            let refused = served(&[Err(status)], plain, call);
            assert_eq!(kind_of(refused), Some(kind), "{status:x}, call {index}");
            assert_eq!(code(served(&[Err(status)], plain, call)), Some(want));
        }
    }
}

/// A Windows without `OBJ_DONT_REPARSE` is asked again without it, for the same
/// name in the same way; every other refusal, and the second one, is final.
#[test]
fn an_unknown_flag_is_left_out_and_nothing_else() {
    for (index, call) in CALLS.into_iter().enumerate() {
        let finds = [Err(STATUS_INVALID_PARAMETER), Err(DENIED)];
        assert_eq!(code(served(&finds, plain, call)), Some(5), "call {index}");
        let opens = asked();
        let whole = opens.first().map(|first| Asked {
            object: 0x40,
            ..first.clone()
        });
        assert_eq!(opens.first().map(|first| first.object), Some(0x1040));
        assert_eq!(opens.last(), whole.as_ref(), "call {index}");
        assert_eq!(opens.len(), 2, "call {index}");
        let twice = [Err(STATUS_INVALID_PARAMETER); 2];
        assert_eq!(code(served(&twice, plain, call)), Some(87), "call {index}");
        let met = served(&[Err(STATUS_REPARSE_POINT)], plain, call);
        assert_eq!(code(met), Some(4395), "call {index}: the kernel's own");
    }
}

/// A held directory that has become a junction refuses every call by type, both
/// where the kernel met it, by either of its answers, and where the kernel does
/// not know the flag; it is not asked again. A directory that is no link keeps
/// the kernel's answer.
#[test]
fn a_held_directory_that_became_a_link_refuses_every_call() {
    for (index, call) in CALLS.into_iter().enumerate() {
        let kept = served(&[Err(NOT_RESOLVED)], plain, call);
        assert_eq!(code(kept), Some(1921), "call {index}");
    }
    for status in [STATUS_REPARSE_POINT, NOT_RESOLVED, STATUS_INVALID_PARAMETER] {
        for (index, call) in CALLS.into_iter().enumerate() {
            let refused = served(&[Err(status)], |kernel| kernel.root = LINKED, call);
            assert_eq!(code(refused), Some(267), "{status:x}, call {index}");
            assert_eq!((asked().len(), told()), (1, Vec::new()), "call {index}");
        }
    }
    let flags = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    let followed = served(
        &[],
        |kernel| kernel.root = LINKED,
        |root| code(entry_at(root, &name(), flags).map(drop)),
    );
    assert_eq!(followed, Some(267), "before anything is followed");
    let cloud = served(
        &[Ok(DIRECTORY)],
        |kernel| kernel.root = CLOUD_DIRECTORY,
        |root| replace_at(root, &name(), &name()),
    );
    assert_eq!(code(cloud), None, "a driver's tag is no link");
}

/// A rename and a link ask the held directory just before each change: one that
/// became a junction after the source was opened, or after the newer form was
/// refused, changes nothing more.
#[test]
fn a_change_is_not_made_in_a_directory_that_became_a_link() {
    let turned = |turns: usize, changes: &[NtStatus], call: fn(&Open<'_>) -> io::Result<()>| {
        let refused = served(
            &[Ok(FILE)],
            |kernel| {
                kernel.turns = Some(turns);
                kernel.changes = changes.iter().copied().collect();
            },
            call,
        );
        (code(refused), told().len())
    };
    let replace: fn(&Open<'_>) -> io::Result<()> = |root| replace_at(root, &name(), &name());
    // The source is opened, then the name it is to take is looked at.
    assert_eq!(turned(2, &[], replace), (Some(267), 0));
    assert_eq!(turned(3, &[NOT_SUPPORTED], replace), (Some(267), 1));
    let both = [NOT_SUPPORTED; 2];
    assert_eq!(turned(4, &both, replace), (Some(267), 2));
    assert_eq!(
        turned(1, &[], |root| link_at(root, &name(), &name())),
        (Some(267), 0)
    );
}

/// A success with no handle is a refusal, not a null handle in use.
#[test]
fn a_null_handle_is_a_refusal() {
    let refused = served(
        &[Ok(FILE)],
        |kernel| kernel.real = Some(0),
        |root| {
            let refused = code(entry_at(root, &name(), OpenFlags::read()).map(drop));
            KERNEL.with_borrow_mut(|kernel| kernel.held.clear());
            refused
        },
    );
    assert_eq!(refused, Some(31));
    assert_eq!(asked().len(), 1, "nor asked again");
}

/// A link is refused by what each call would take it for, after the one open
/// that left it as itself.
#[test]
fn a_link_is_refused_and_never_opened_again() {
    let subdir = served(&[Ok(LINKED)], plain, |root| {
        code(directory_at(root, &name(), READ_DIRECTORY).map(drop))
    });
    assert_eq!(subdir, Some(267), "as ENOTDIR");
    let entry = served(&[Ok(LINKED)], plain, |root| {
        code(entry_at(root, &name(), OpenFlags::create_truncate()).map(drop))
    });
    assert_eq!(entry, Some(1921), "as ELOOP");
    let removed = served(&[Ok(LINKED)], plain, |root| {
        code(remove_at(root, &name(), true))
    });
    assert_eq!((removed, told()), (Some(267), Vec::new()), "nor removed");
}

/// What a driver serves is opened through the driver, under the flag that stops
/// at a link, with nothing created the second time.
#[test]
fn a_drivers_file_is_opened_through_the_driver() -> Outcome {
    let flags = OpenFlags::create_truncate();
    served(&[Ok(CLOUD_FILE), Ok(CLOUD_FILE)], plain, |root| {
        entry_at(root, &name(), flags).map(drop)
    })?;
    let opens = asked();
    let [ref first, ref second] = opens[..] else {
        return Err("two opens".into());
    };
    assert_eq!(
        (first.disposition, first.list.clone()),
        (3, Some(owners(false)))
    );
    assert_eq!((first.options, first.object), ITSELF);
    assert_eq!((second.disposition, second.list.clone()), (1, None));
    assert_eq!((second.options, second.object), (0x20, 0x1040));
    assert_eq!(second.access, first.access);
    served(&[Ok(CLOUD_DIRECTORY), Ok(DIRECTORY)], plain, |root| {
        directory_at(root, &name(), READ_DIRECTORY).map(drop)
    })?;
    Ok(())
}

/// Where no driver takes the tag, or the kernel does not know the flag, a
/// directory is used as itself and a file, whose bytes would be a stub, is
/// refused. Any other refusal is passed on.
#[test]
fn an_unserved_tag_keeps_a_directory_and_refuses_a_file() -> Outcome {
    for status in [
        STATUS_REPARSE_POINT,
        STATUS_TAG_NOT_HANDLED,
        STATUS_INVALID_PARAMETER,
    ] {
        served(&[Ok(CLOUD_DIRECTORY), Err(status)], plain, |root| {
            directory_at(root, &name(), READ_DIRECTORY).map(drop)
        })?;
        let file = served(&[Ok(CLOUD_FILE), Err(status)], plain, |root| {
            code(entry_at(root, &name(), OpenFlags::read()).map(drop))
        });
        assert_eq!(file, Some(1920));
    }
    let other = served(&[Ok(CLOUD_DIRECTORY), Err(DENIED)], plain, |root| {
        code(directory_at(root, &name(), READ_DIRECTORY).map(drop))
    });
    assert_eq!(other, Some(5));
    Ok(())
}

/// The second open is judged anew: a name that became a link, or another kind,
/// between the two is refused.
#[test]
fn a_swap_between_the_two_opens_is_judged() {
    for found in [LINKED, FILE] {
        let refused = served(&[Ok(CLOUD_DIRECTORY), Ok(found)], plain, |root| {
            code(directory_at(root, &name(), READ_DIRECTORY).map(drop))
        });
        assert_eq!(refused, Some(267), "{found:x?}");
    }
}

/// A question that fails refuses the call, whichever it is, and changes nothing.
#[test]
fn an_unanswered_question_is_a_refusal() {
    for answered in 0..4 {
        let refused = served(
            &vec![Ok(CLOUD_DIRECTORY); if answered < 2 { 1 } else { 2 }],
            |kernel| kernel.answers = Some(answered),
            |root| code(directory_at(root, &name(), READ_DIRECTORY).map(drop)),
        );
        assert_eq!(refused, Some(1450), "question {answered}");
    }
    for call in [
        |root: &Open<'_>| remove_at(root, &name(), false),
        |root: &Open<'_>| target_at(root, &name()).map(drop),
    ] {
        let refused = served(&[Ok(LINKED)], |kernel| kernel.answers = Some(1), call);
        assert_eq!((code(refused), told()), (Some(1450), Vec::new()));
    }
}

/// An entry that is no regular file is refused: a directory by what was asked of
/// it, a socket of WSL, and a pipe under an ordinary name.
#[test]
fn an_entry_is_a_regular_file_of_a_disk() {
    let entry = |finds: &[Result<Object, NtStatus>], file_type: u32, flags: OpenFlags| {
        served(
            finds,
            |kernel| kernel.file_type = file_type,
            |root| kind_of(entry_at(root, &name(), flags).map(drop)),
        )
    };
    let unsupported = Some(io::ErrorKind::Unsupported);
    let written = OpenFlags::read().with_access(Access::ReadWrite);
    assert_eq!(entry(&[Ok(DIRECTORY)], 1, OpenFlags::read()), unsupported);
    assert_eq!(
        entry(&[Ok(DIRECTORY)], 1, written),
        Some(io::ErrorKind::IsADirectory)
    );
    let socket = (ATTRIBUTE_REPARSE_POINT, TAG_AF_UNIX);
    let opens = [Ok(socket), Ok(socket)];
    assert_eq!(entry(&opens, 1, OpenFlags::read()), unsupported);
    assert_eq!(entry(&[Ok(FILE)], 3, OpenFlags::read()), unsupported);
    assert_eq!(entry(&[Ok(FILE)], 1, written), None);
    let access = asked().first().map(|asked| asked.access);
    assert_eq!(access, Some(0x12_019F), "to read and to write");
}

/// Following is one ordinary open, and only when it is stated.
#[test]
fn a_stated_follow_is_one_open_through_the_link() -> Outcome {
    let flags = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    served(&[Ok(FILE)], plain, |root| {
        entry_at(root, &name(), flags).map(drop)
    })?;
    let opens = asked();
    let open = opens.first().ok_or("one open")?;
    assert_eq!((open.options, open.object), (0x20, 0x40));
    Ok(())
}

/// Each kind in the terms of Unix; a link to a directory is a link.
#[test]
fn a_kind_is_read_from_the_attributes_and_the_tag() {
    let point = ATTRIBUTE_REPARSE_POINT;
    let cases = [
        (FILE, FileKind::File),
        (DIRECTORY, FileKind::Directory),
        (LINKED, FileKind::Symlink),
        ((point, 0xA000_000C), FileKind::Symlink),
        ((point, 0xA000_001D), FileKind::Symlink),
        (CLOUD_FILE, FileKind::File),
        (CLOUD_DIRECTORY, FileKind::Directory),
        ((point, 0x8000_0013), FileKind::File),
        ((point, 0x8000_0023), FileKind::Socket),
        ((point, 0x8000_0024), FileKind::Fifo),
        ((point, 0x8000_0025), FileKind::CharDevice),
        ((point, 0x8000_0026), FileKind::BlockDevice),
    ];
    for (found, want) in cases {
        let kind = served(&[Ok(found)], plain, |root| {
            let owned = open_one(root, &name(), Ask::itself(0))?;
            Facts::of(&owned.open()).map(Facts::kind)
        });
        assert_eq!(kind.ok(), Some(want), "{found:x?}");
    }
}

/// A create carries its access list in the call that makes the object, or none
/// where the directory's is wanted, replaces nothing, and follows nothing.
#[test]
fn a_create_carries_its_protection() -> Outcome {
    for (new, options, list) in [
        (New::OwnersFile, 0x20_0020, Some(owners(false))),
        (New::InheritingFile, 0x20_0020, None),
        (New::OwnersDirectory, 0x20_0021, Some(owners(true))),
        (New::InheritingDirectory, 0x20_0021, None),
    ] {
        served(&[Ok(FILE)], plain, |root| {
            create_at(root, &name(), GENERIC_WRITE, new).map(drop)
        })?;
        assert_eq!(
            asked(),
            [Asked {
                name: "k".to_owned(),
                access: 0x12_0196,
                disposition: 2,
                options,
                object: 0x1040,
                list,
            }]
        );
    }
    Ok(())
}

/// A list that cannot be made refuses the create before anything is made.
#[test]
fn a_create_without_a_list_is_not_made() {
    served(
        &[],
        |kernel| kernel.unlisted = true,
        |root| {
            assert!(create_at(root, &name(), GENERIC_WRITE, New::OwnersFile).is_err());
            assert!(entry_at(root, &name(), OpenFlags::create_truncate()).is_err());
        },
    );
    assert_eq!(asked(), []);
}

/// A removal takes the name of the kind it was asked for, a link with the files;
/// the wrong kind is refused before anything is told.
#[test]
fn a_removal_takes_its_own_kind_alone() -> Outcome {
    for (found, is_directory) in [(FILE, false), (LINKED, false), (DIRECTORY, true)] {
        served(&[Ok(found)], plain, |root| {
            remove_at(root, &name(), is_directory)
        })?;
        assert_eq!(told(), [Told::DisposeEx(0x13)], "{found:x?}");
        let access = asked().first().map(|asked| asked.access);
        assert_eq!(access, Some(0x11_0080));
        let refused = served(&[Ok(found)], plain, |root| {
            code(remove_at(root, &name(), !is_directory))
        });
        let want = if is_directory { 336 } else { 267 };
        assert_eq!((refused, told()), (Some(want), Vec::new()), "{found:x?}");
    }
    Ok(())
}

/// The statuses of a file system that lacks an operation, with their codes.
const MISSING: [(NtStatus, i32); 3] = [
    (NOT_IMPLEMENTED, 1),
    (NOT_SUPPORTED, 50),
    (STATUS_INVALID_PARAMETER, 87),
];

/// The newer delete is tried without the read-only flag, then the older one,
/// where the one before is missing, and nowhere else.
#[test]
fn a_removal_falls_back_only_where_the_new_one_is_missing() -> Outcome {
    let remove = |changes: &[NtStatus]| {
        served(
            &[Ok(DIRECTORY)],
            |kernel| kernel.changes = changes.iter().copied().collect(),
            |root| remove_at(root, &name(), true),
        )
    };
    for (status, _code) in MISSING {
        remove(&[status])?;
        assert_eq!(told(), [Told::DisposeEx(0x13), Told::DisposeEx(3)]);
        remove(&[status, status])?;
        assert_eq!(
            told(),
            [Told::DisposeEx(0x13), Told::DisposeEx(3), Told::Dispose(1)]
        );
        assert_eq!(code(remove(&[status, NOT_EMPTY])), Some(145));
        assert_eq!(told().len(), 2, "the second form's answer is final");
        assert_eq!(code(remove(&[status, status, NOT_EMPTY])), Some(145));
    }
    assert_eq!(
        kind_of(remove(&[NOT_EMPTY])),
        Some(io::ErrorKind::DirectoryNotEmpty)
    );
    assert_eq!(told(), [Told::DisposeEx(0x13)], "asked once");
    Ok(())
}

/// A rename names the held directory and replaces; it is tried without the
/// read-only flag, then in the older form, where the one before is missing, and
/// nowhere else.
#[test]
fn a_replace_names_the_held_directory() -> Outcome {
    let to = Component::of("target")?;
    let replace = |changes: &[NtStatus]| {
        served(
            &[Ok(FILE)],
            |kernel| kernel.changes = changes.iter().copied().collect(),
            |root| replace_at(root, &name(), &to),
        )
    };
    let new = Told::Named(65, 0x43, "target".to_owned());
    let plainer = Told::Named(65, 3, "target".to_owned());
    let old = Told::Named(10, 1, "target".to_owned());
    replace(&[])?;
    assert_eq!(told(), std::slice::from_ref(&new));
    assert_eq!(asked().first().map(|asked| asked.access), Some(0x11_0080));
    for (status, _code) in MISSING {
        replace(&[status])?;
        assert_eq!(told(), [new.clone(), plainer.clone()]);
        replace(&[status, status])?;
        assert_eq!(told(), [new.clone(), plainer.clone(), old.clone()]);
        assert_eq!(code(replace(&[status, DENIED])), Some(5));
        assert_eq!(told().len(), 2, "the second form's answer is final");
        assert_eq!(code(replace(&[status, status, DENIED])), Some(5));
    }
    assert_eq!(code(replace(&[IN_USE])), Some(32));
    assert_eq!(told(), [new], "asked once");
    Ok(())
}

/// A directory takes a directory's name alone, and nothing else takes one; a link
/// to a directory and a driver's directory are what they are to every call. A
/// refusal tells the kernel nothing. A look that was denied decides nothing: the
/// rename asks for another right.
#[test]
fn a_replace_looks_at_what_it_replaces() {
    let cases = [
        (FILE, Ok(FILE), None),
        (FILE, Ok(LINKED), None),
        (LINKED, Ok(FILE), None),
        (DIRECTORY, Ok(DIRECTORY), None),
        (FILE, Err(ABSENT), None),
        (FILE, Ok(DIRECTORY), Some(336)),
        (LINKED, Ok(DIRECTORY), Some(336)),
        (FILE, Ok(CLOUD_DIRECTORY), Some(336)),
        (DIRECTORY, Ok(FILE), Some(267)),
        (DIRECTORY, Ok(LINKED), Some(267)),
        (FILE, Err(DENIED), None),
        (FILE, Err(IN_USE), Some(32)),
    ];
    for (source, target, want) in cases {
        let done = served(&[Ok(source), target], plain, |root| {
            replace_at(root, &name(), &name())
        });
        assert_eq!(code(done), want, "{source:x?} over {target:x?}");
        let changes = usize::from(want.is_none());
        assert_eq!(told().len(), changes, "{source:x?} over {target:x?}");
        let look = asked().last().map(|look| (look.access, look.options));
        assert_eq!(look, Some((0x10_0080, 0x20_0020)), "a look, at the name");
    }
}

/// The longest name fits what a rename is told.
#[test]
fn the_longest_name_is_told_whole() -> Outcome {
    let longest = "n".repeat(255);
    let to = Component::of(&longest)?;
    served(&[Ok(FILE)], plain, |root| replace_at(root, &name(), &to))?;
    assert_eq!(told(), [Told::Named(65, 0x43, longest)]);
    Ok(())
}

/// A link never replaces, and a volume without links says so in a type.
#[test]
fn a_link_never_replaces() -> Outcome {
    let to = Component::of("target")?;
    let link = |changes: &[NtStatus]| {
        served(
            &[Ok(FILE)],
            |kernel| kernel.changes = changes.iter().copied().collect(),
            |root| link_at(root, &name(), &to),
        )
    };
    link(&[])?;
    assert_eq!(told(), [Told::Named(11, 0, "target".to_owned())]);
    assert_eq!(asked().first().map(|asked| asked.access), Some(0x10_0180));
    assert_eq!(kind_of(link(&[TAKEN])), Some(io::ErrorKind::AlreadyExists));
    for (status, code) in MISSING {
        let refused = link(&[status]).err().ok_or("no links is a refusal")?;
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
        assert!(
            refused.to_string().contains(&format!("os error {code}")),
            "the system's own answer is kept: {refused}"
        );
    }
    Ok(())
}

/// A held directory that cannot be asked whether it is a link refuses with the
/// question's own error, even one that would mean a missing operation if the
/// change had answered it; nothing is changed, and no other form is tried.
#[test]
fn an_unanswered_look_is_not_a_missing_operation() {
    for (_status, missing) in MISSING {
        // A replace has asked its source what it is before.
        let link: Call = |root| link_at(root, &name(), &name());
        let replace: Call = |root| replace_at(root, &name(), &name());
        let calls = [(0, link), (1, replace)];
        for (answered, call) in calls {
            let refused = served(
                &[Ok(FILE)],
                |kernel| {
                    kernel.answers = Some(answered);
                    kernel.unanswered = missing;
                },
                call,
            );
            assert_eq!((code(refused), told()), (Some(missing), Vec::new()));
        }
    }
}

/// The target is read up to what the kernel wrote, and a failed read, a file
/// that is no link, a cut answer and one past the buffer are refusals.
#[test]
fn a_link_target_is_read_from_what_was_written() -> Outcome {
    let mut stored = vec![3, 0, 0, 0xA0, 12, 0, 0, 0, 0, 0, 4, 0, 4, 0, 0, 0];
    stored.extend([b'a', 0, b'b', 0]);
    let read = |found: Object, stored: Result<Vec<u8>, i32>| {
        served(
            &[Ok(found)],
            |kernel| kernel.stored = stored,
            |root| target_at(root, &name()),
        )
    };
    assert_eq!(read(LINKED, Ok(stored.clone()))?, OsString::from("ab"));
    for found in [FILE, CLOUD_FILE] {
        let refused = read(found, Ok(stored.clone()));
        assert_eq!(kind_of(refused), Some(io::ErrorKind::InvalidInput));
    }
    assert_eq!(code(read(LINKED, Err(5))), Some(5));
    stored.pop();
    for unread in [stored, vec![0; 16 * 1024 + 1]] {
        let refused = read(LINKED, Ok(unread));
        assert_eq!(kind_of(refused), Some(io::ErrorKind::InvalidData));
    }
    Ok(())
}

/// One part of a listing: a single entry `name`.
fn entry(name: &str) -> Vec<u8> {
    let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut bytes = vec![0_u8; wide::ENTRY_NAME];
    bytes.splice(60..64, units.len().to_le_bytes().into_iter().take(4));
    bytes.extend(units);
    bytes
}

/// Lists a directory whose parts are `parts`.
fn list(parts: Vec<Result<Vec<u8>, i32>>, limits: ListLimits) -> io::Result<Vec<String>> {
    served(
        &[Ok(DIRECTORY)],
        |kernel| kernel.listing = parts.into(),
        |root| {
            let mut collector = Collector::new(limits);
            names_at(root, &mut collector)?;
            Ok(collector.finish().names().to_vec())
        },
    )
}

/// A listing reads the held directory through a handle of its own, part by part
/// to the end; the empty root of a volume is empty; an error anywhere else, and
/// an answer that does not read, are refusals.
#[test]
fn a_listing_ends_where_the_kernel_says() -> Outcome {
    let all = ListLimits::default();
    let parts = vec![Ok(entry(".")), Ok(entry("b")), Ok(entry("a"))];
    assert_eq!(list(parts.clone(), all)?, ["a", "b"]);
    let opens = asked();
    let open = opens.first().ok_or("one open")?;
    assert_eq!((open.name.as_str(), open.access), ("", 0x10_0081));
    assert_eq!(list(Vec::new(), all)?, [""; 0]);
    assert_eq!(list(vec![Err(2)], all)?, [""; 0], "an empty root");
    assert_eq!(code(list(vec![Err(5)], all)), Some(5));
    assert_eq!(code(list(vec![Ok(entry("a")), Err(2)], all)), Some(2));
    let damaged = list(vec![Ok(vec![0xff; 80])], all);
    assert_eq!(kind_of(damaged), Some(io::ErrorKind::InvalidData));
    assert_eq!(
        list(parts, ListLimits::new(1, 9))?,
        ["b"],
        "a ceiling ends it"
    );
    Ok(())
}

/// A flush asks for the right to add files to the directory and no more, says so
/// when it is refused, flushes once, and passes a failed flush on.
#[test]
fn a_flush_opens_the_directory_for_writing() -> Outcome {
    let sync = |finds: &[Result<Object, NtStatus>], error: Option<i32>| {
        served(
            finds,
            |kernel| kernel.unflushed = error,
            |root| Flusher::of(root)?.flush(),
        )
    };
    sync(&[Ok(DIRECTORY)], None)?;
    let flushed = KERNEL.with_borrow(|kernel| kernel.flushed);
    assert_eq!(flushed, 1, "the kernel was asked to flush");
    let opens = asked();
    let open = opens.first().ok_or("one open")?;
    assert_eq!((open.name.as_str(), open.access), ("", 0x10_0082));
    assert_eq!(code(sync(&[Err(DENIED)], None)), Some(5));
    assert_eq!(code(sync(&[Ok(DIRECTORY)], Some(1117))), Some(1117));
    Ok(())
}

/// A handle that becomes a `File` is closed by the file and not here. The
/// handle is a real one, a finished thread's, so a second close would be an
/// error Miri stops at.
#[test]
fn a_handle_given_to_a_file_is_closed_by_the_file_alone() -> Outcome {
    use std::os::windows::io::IntoRawHandle as _;
    let real = std::thread::Builder::new().spawn(|| {})?.into_raw_handle();
    served(&[], plain, |root| {
        let file = Owned {
            api: root.api,
            handle: real,
        }
        .into_file();
        assert_eq!(file.as_raw_handle(), real);
        assert_eq!(Open::of(&STAND_IN, &file).handle, real);
        // The stand-in's close would end the test: it never opened this one.
        drop(file);
    });
    Ok(())
}
