//! What the module reads of an owner and an access list, on the stand-ins.

use super::*;

/// An elevated process: what it creates here is the user's, and what a library
/// made there without a descriptor is the group's, told apart.
#[test]
fn an_elevated_process_reads_its_own_owner_and_the_groups() -> Outcome {
    let group = Sid::administrators().bytes().to_vec();
    serve(|kernel| kernel.made_as.clone_from(&group));
    drop(make_file(&STAND_IN, &name())?);
    assert_eq!(inspect(&there(), None)?, Owner::User);

    // The descriptor's owner is the group; the list still names only the user.
    let mut theirs = vec![
        1, 0, 4, 0x80, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 36, 0, 0, 0,
    ];
    theirs.extend(&group);
    theirs.extend([2, 0, 32, 0, 1, 0, 0, 0, 0, 0, 24, 0, 0xff, 1, 0x1f, 0]);
    theirs.extend(user_sid());
    KERNEL.with_borrow_mut(|kernel| kernel.descriptor.clone_from(&theirs));
    assert_eq!(inspect(&there(), None)?, Owner::Administrators);
    KERNEL.with_borrow_mut(|kernel| kernel.made_as = user_sid());
    assert!(
        matches!(
            inspect(&there(), None),
            Err(PrivateError::OtherOwner { .. })
        ),
        "the same file, asked by a process that is not elevated"
    );
    Ok(())
}

/// The longest SID fits; an answer that points outside its buffer, and a
/// descriptor cut short or too long, are refusals and never reads.
#[test]
fn an_answer_that_does_not_read_is_a_refusal() -> Outcome {
    let mut longest = vec![1, 15, 0, 0, 0, 0, 0, 5];
    longest.extend([3; 60]);
    serve(|kernel| kernel.user = longest);
    let user = token_account(&STAND_IN, TOKEN_USER)?;
    assert_eq!(user.bytes().len(), 68);

    for stray in [60, 96, 4096, usize::MAX - 200] {
        serve(|kernel| kernel.stray = stray);
        assert!(
            matches!(
                make_file(&STAND_IN, &name()),
                Err(PrivateError::Unreadable { .. })
            ),
            "{stray}"
        );
        assert_eq!(handles(), (0, 0), "refused before anything was made");
    }
    let whole = acl::owner_only(&user, false).ok_or("it fits")?;
    let cut = whole.get(..24).ok_or("longer than its header")?.to_vec();
    for descriptor in [Vec::new(), cut, vec![0; 5000]] {
        serve(|kernel| kernel.descriptor = descriptor);
        assert!(matches!(
            inspect(&there(), None),
            Err(PrivateError::Unreadable { .. })
        ));
    }
    Ok(())
}

/// Enough entries to pass the first room; as Miri is slow, fewer there.
const MANY: usize = if cfg!(miri) { 175 } else { 2000 };

/// The rooms that were offered since the test began.
fn rooms() -> Vec<u32> {
    KERNEL.with_borrow(|kernel| kernel.rooms.clone())
}

/// A long list is read whole, in the room the kernel says it needs, and the
/// decision goes over its last entry too. One that never fits, or that no list can
/// be as long as, ends in a refusal.
#[test]
fn a_long_list_is_read_whole_or_refused() -> Outcome {
    let user = Sid::read(&user_sid()).ok_or("a whole SID")?;
    let entry = |kind: u8, who: &[u8]| [&[kind, 0, 24, 0, 1, 0, 0, 0], who].concat();
    let mut long = AccessList {
        protected: true,
        auto_inherited: false,
        revision: 2,
        entries: Some(vec![entry(1, &user_sid()); MANY]),
    };
    for (last, private) in [
        (user_sid(), true),
        (vec![1, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 8, 0, 0, 0], false),
    ] {
        long.entries.get_or_insert_default().push(entry(0, &last));
        let mut whole = long.descriptor().ok_or("it fits")?;
        serve(|kernel| kernel.descriptor.clone_from(&whole));
        assert_eq!(list(&there())?, long, "every entry");
        let needed = u32::try_from(whole.len())?;
        assert_eq!(rooms(), [4096, needed], "asked again for what it needs");

        // The same with an owner behind it, for the decision.
        let owner = u32::try_from(whole.len())?;
        whole.extend(user.bytes());
        let place = whole.get_mut(4..8).ok_or("no room for the owner")?;
        place.copy_from_slice(&owner.to_le_bytes());
        serve(|kernel| kernel.descriptor = whole);
        assert_eq!(inspect(&there(), None).is_ok(), private);
    }
    serve(|kernel| kernel.grows = true);
    let refused = list(&there());
    assert!(
        matches!(refused, Err(PrivateError::Unreadable { .. })),
        "{refused:?}"
    );
    assert_eq!(rooms(), [4096, 4100, 4104, 4108], "and not for ever");
    serve(|kernel| kernel.descriptor = vec![0; 0x2_0000]);
    let refused = list(&there());
    assert!(
        matches!(refused, Err(PrivateError::Unreadable { .. })),
        "{refused:?}"
    );
    assert_eq!(rooms(), [4096], "no list is as long as that");
    serve(|kernel| kernel.fails = Some((Call::Security, 5)));
    assert_eq!(list(&there()).err().as_ref().and_then(code), Some(5));
    Ok(())
}
