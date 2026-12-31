//! The access-list parser and decision against an oracle that never parses.

use super::*;
use crate::seeded::{SWEEP_SEEDS, Seeded};

/// What a test returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Counted seeds a sweep runs after the named ones.
#[cfg(miri)]
const SEEDS: u64 = 16;
/// Counted seeds a sweep runs after the named ones.
#[cfg(not(miri))]
const SEEDS: u64 = 4096;

/// `S-1-5-21-1-2-3-<last>`, an ordinary account.
fn account(last: u32) -> Sid {
    let mut bytes = vec![1, 5, 0, 0, 0, 0, 0, 5];
    for part in [21, 1, 2, 3, last] {
        bytes.extend(u32::to_le_bytes(part));
    }
    Sid(bytes)
}

/// `S-1-1-0`, everyone.
fn everyone() -> Sid {
    Sid(vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0])
}

/// One raw entry: its type, flags, mask and SID.
type Raw = (u8, u8, u32, Sid);

/// The bytes of a descriptor owned by `owner`, with the list `entries` when
/// there is one.
fn bytes(owner: &Sid, entries: Option<&[Raw]>) -> Result<Vec<u8>, std::num::TryFromIntError> {
    let mut list = Vec::new();
    for &(kind, flags, mask, ref who) in entries.into_iter().flatten() {
        list.extend([kind, flags]);
        list.extend(u16::try_from(who.bytes().len().saturating_add(8))?.to_le_bytes());
        list.extend(mask.to_le_bytes());
        list.extend(who.bytes());
    }
    let at = if entries.is_some() {
        u32::try_from(owner.bytes().len().saturating_add(20))?
    } else {
        0
    };
    let mut made = vec![1, 0, 0x04, 0x80, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    made.extend(at.to_le_bytes());
    made.extend(owner.bytes());
    if let Some(entries) = entries {
        made.extend([2, 0]);
        made.extend(u16::try_from(list.len().saturating_add(8))?.to_le_bytes());
        made.extend(u16::try_from(entries.len())?.to_le_bytes());
        made.extend([0, 0]);
        made.extend(list);
    }
    Ok(made)
}

/// The decision over `found` as one word a test compares.
fn verdict(found: &[u8], user: &Sid, made_as: &Sid) -> String {
    let read = Descriptor::read(found).map_err(|what| PrivateError::Unreadable { what });
    match read.and_then(|found| decide(&found, user, made_as)) {
        Ok(Owner::User) => "user".to_owned(),
        Ok(Owner::Administrators) => "administrators".to_owned(),
        Err(PrivateError::OtherOwner { owner }) => format!("owner {owner}"),
        Err(PrivateError::OtherAccess { who, .. }) => format!("access {who}"),
        Err(PrivateError::NoAccessList) => "no list".to_owned(),
        Err(PrivateError::Unreadable { .. }) => "unreadable".to_owned(),
        Err(other) => format!("unexpected {other:?}"),
    }
}

/// What this module makes, it accepts, for a user and for the system itself.
#[test]
fn the_descriptor_a_create_uses_is_accepted_and_protected() -> Outcome {
    for user in [account(1001), Sid::system()] {
        for (directory, flags) in [(false, 0), (true, 3)] {
            let made = owner_only(&user, directory).ok_or("the descriptor fits")?;
            assert_eq!(verdict(&made, &user, &user), "user", "{user}");
            assert_eq!(made.len() % 4, 0, "it packs into whole words");
            assert_eq!(
                half(&made, 2),
                Some(0x9004),
                "self-relative, with a list, protected from the parent's entries"
            );
            let first = user.bytes().len().saturating_add(28);
            assert_eq!(
                made.get(first..first.saturating_add(2)),
                Some([0, flags].as_slice()),
                "the first entry allows, and only a directory's is inherited below"
            );
            let count = if user == Sid::system() { 1 } else { 2 };
            let read = Descriptor::read(&made)?;
            assert_eq!(read.entries.map(|list| list.len()), Some(count), "{user}");
        }
    }
    Ok(())
}

/// A list goes out as it came in, whatever its entries are: allowing, denying, of
/// a kind that is not read here, none, no list, and both flags. No owner is told.
#[test]
fn a_list_is_told_as_it_was_read() -> Outcome {
    let user = account(1001);
    let mixed = [
        (1, 0, 2, everyone()),
        (0, 0, 1, user.clone()),
        (9, 0, 1, user.clone()),
        (0, 0x10, 1, everyone()),
    ];
    let full: Vec<Raw> = vec![(1, 0, 1, everyone()); if cfg!(miri) { 175 } else { 3276 }];
    let lists: [Option<&[Raw]>; 4] = [Some(&mixed), Some(&[]), None, Some(&full)];
    for entries in lists {
        for flags in [0, DACL_PROTECTED, DACL_AUTO_INHERITED, 0x1400] {
            let mut found = bytes(&user, entries)?;
            let bits = (SELF_RELATIVE | DACL_PRESENT | flags).to_le_bytes();
            let place = found.get_mut(2..4).ok_or("no room for the flags")?;
            place.copy_from_slice(&bits);
            let read = AccessList::read(&found)?;
            assert_eq!(read.protected, flags & DACL_PROTECTED != 0);
            let count = read.entries.as_ref().map(Vec::len);
            assert_eq!(count, entries.map(<[Raw]>::len));
            let told = read.descriptor().ok_or("it fits")?;
            assert_eq!(told.get(2..4), Some(bits.as_slice()), "the flags");
            assert_eq!(told.get(4..16), Some([0; 12].as_slice()), "no owner");
            // All behind the owner, which is the list, is the same.
            let list = found.get(20 + user.bytes().len()..);
            assert_eq!(told.get(20..), list, "every byte of the list");
            assert_eq!(AccessList::read(&told)?, read);
        }
    }
    let mut unlisted = bytes(&user, Some(&mixed))?;
    *unlisted.get_mut(2).ok_or("no room for the flags")? = 0;
    let unlisted = AccessList::read(&unlisted)?;
    assert_eq!(
        unlisted.entries, None,
        "a list that is not said to be there"
    );
    Ok(())
}

/// What a comparison sees: the protection, the presence, and each entry with its
/// flags and its place; not how Windows writes the list down.
#[test]
fn a_changed_list_is_told_from_a_kept_one() {
    let one = vec![0, 0, 8, 0, 1, 0, 0, 0];
    let two = vec![1, 0, 8, 0, 1, 0, 0, 0];
    let inherited = vec![0, 0x10, 8, 0, 1, 0, 0, 0];
    let list = |protected, entries| AccessList {
        protected,
        auto_inherited: false,
        revision: 2,
        entries,
    };
    let old = list(false, Some(vec![one.clone(), two.clone()]));
    let written_anew = AccessList {
        auto_inherited: true,
        revision: 4,
        ..old.clone()
    };
    assert_eq!(old.lost_in(&written_anew), None);
    for other in [
        list(true, old.entries.clone()),
        list(false, None),
        list(false, Some(Vec::new())),
        list(false, Some(vec![one.clone()])),
        list(false, Some(vec![two.clone(), one.clone()])),
        list(false, Some(vec![one, two.clone(), two.clone()])),
        list(false, Some(vec![inherited, two])),
    ] {
        assert!(old.lost_in(&other).is_some(), "{other:?}");
        assert!(other.lost_in(&old).is_some(), "{other:?}");
    }
    let (none, empty) = (list(true, None), list(true, Some(Vec::new())));
    assert!(none.lost_in(&empty).is_some(), "everyone is not no one");
}

/// A list cut short anywhere, or longer than the 16 bits that count it, is no list.
#[test]
fn a_damaged_or_endless_list_is_refused() -> Outcome {
    let user = account(1001);
    let whole = bytes(
        &user,
        Some(&[(0, 0, 1, user.clone()), (1, 0, 1, everyone())]),
    )?;
    for end in 0..whole.len() {
        let cut = whole.get(..end).ok_or("a cut is in the whole")?;
        assert!(AccessList::read(cut).is_err(), "cut at {end}");
    }
    let endless = AccessList {
        protected: true,
        auto_inherited: false,
        revision: 2,
        entries: Some(vec![vec![0; 20]; 3277]),
    };
    assert_eq!(endless.descriptor(), None);
    Ok(())
}

/// The owner rule: the group's file passes only for a process that makes such
/// files itself, and nobody else's passes at all.
#[test]
fn the_administrators_group_owns_only_for_a_process_that_makes_such_files() -> Outcome {
    let (user, other) = (account(1001), account(1002));
    let administrators = Sid::administrators();
    let own = [(0, 0, 1, user.clone())];
    for (owner, made_as, expected) in [
        (&user, &user, "user"),
        (&user, &administrators, "user"),
        (&administrators, &administrators, "administrators"),
        (&administrators, &user, "owner S-1-5-32-544"),
        (&other, &user, "owner S-1-5-21-1-2-3-1002"),
        (&other, &administrators, "owner S-1-5-21-1-2-3-1002"),
        (&other, &other, "owner S-1-5-21-1-2-3-1002"),
    ] {
        let found = bytes(owner, Some(&own))?;
        assert_eq!(
            verdict(&found, &user, made_as),
            expected,
            "{owner} {made_as}"
        );
    }
    Ok(())
}

/// The entry rule, one case each.
#[test]
fn every_grant_to_another_account_is_refused_by_name() -> Outcome {
    let user = account(1001);
    let near = account(1002);
    for (entries, expected) in [
        (None, "no list"),
        (Some(vec![]), "user"),
        (Some(vec![(0, 0, 1, Sid::system())]), "user"),
        (Some(vec![(0, 0, 1, everyone())]), "access S-1-1-0"),
        // Elevation does not make the group the user.
        (
            Some(vec![(0, 0, 1, Sid::administrators())]),
            "access S-1-5-32-544",
        ),
        // One differing sub-authority is another account.
        (Some(vec![(0, 0, 1, near)]), "access S-1-5-21-1-2-3-1002"),
        // Inherit-only: this object is closed, a file made below is open.
        (Some(vec![(0, 0x0b, 1, everyone())]), "access S-1-1-0"),
        (Some(vec![(0, 0, 0, everyone())]), "user"),
        (Some(vec![(1, 0, 1, everyone())]), "user"),
        // A deny before the grant is not relied on to cancel it.
        (
            Some(vec![(1, 0, 1, everyone()), (0, 0, 1, everyone())]),
            "access S-1-1-0",
        ),
        // Object and callback grants are not read, so they are refused.
        (Some(vec![(5, 0, 1, user.clone())]), "unreadable"),
        (Some(vec![(9, 0, 1, user.clone())]), "unreadable"),
    ] {
        let found = bytes(&user, entries.as_deref())?;
        assert_eq!(verdict(&found, &user, &user), expected, "{entries:?}");
    }
    Ok(())
}

/// Seeded lists: accepted exactly when no drawn entry opens the object, and
/// otherwise refused for the first that does.
#[test]
fn sim_acl_decision_matches_the_model() -> Outcome {
    let user = account(1001);
    let pool = [
        user.clone(),
        Sid::system(),
        Sid::administrators(),
        everyone(),
        account(1002),
    ];
    for seed in SWEEP_SEEDS.into_iter().chain(0..SEEDS) {
        let mut stream = Seeded::from_seed(seed);
        let mut entries = Vec::new();
        let mut expected = "user".to_owned();
        for _ in 0..stream.below(6)? {
            let kind = match stream.below(8)? {
                0 => 1,
                1 => 9,
                _ => 0,
            };
            let mask = u32::try_from(stream.below(3)?)?;
            // Weighted to the two that are allowed, so long lists also pass.
            let drawn = stream.below(8)?;
            let index = usize::try_from(if drawn < 5 { drawn } else { drawn % 2 })?;
            let who = pool.get(index).ok_or("in the pool")?.clone();
            if expected == "user" {
                if kind == 9 {
                    expected = "unreadable".to_owned();
                } else if kind == 0 && mask != 0 && index > 1 {
                    expected = format!("access {who}");
                }
            }
            entries.push((kind, u8::try_from(stream.below(16)?)?, mask, who));
        }
        let found = bytes(&user, Some(&entries))?;
        assert_eq!(verdict(&found, &user, &user), expected, "seed {seed}");
    }
    Ok(())
}

/// Hostile bytes: every truncation of a good descriptor is refused, and a
/// seeded flip never turns an open list into an accepted one unless the bytes
/// read as a closed one. Nothing panics.
#[test]
fn sim_acl_damaged_bytes_never_panic_and_a_prefix_never_passes() -> Outcome {
    let user = account(1001);
    let good = owner_only(&user, true).ok_or("the descriptor fits")?;
    for len in 0..good.len() {
        let cut = good.get(..len).ok_or("in bounds")?;
        assert_eq!(verdict(cut, &user, &user), "unreadable", "cut at {len}");
    }
    let open = bytes(&user, Some(&[(0, 0, 1, everyone())]))?;
    for seed in SWEEP_SEEDS.into_iter().chain(0..SEEDS) {
        let mut stream = Seeded::from_seed(seed);
        let mut found = open.clone();
        let at = usize::try_from(stream.below(u64::try_from(found.len())?)?)?;
        let bit = u32::try_from(stream.below(8)?)?;
        if let Some(byte) = found.get_mut(at) {
            *byte ^= 1_u8.rotate_left(bit);
        }
        if verdict(&found, &user, &user) == "user" {
            let read = Descriptor::read(&found)?;
            let grants = read.entries.into_iter().flatten().any(
                |entry| matches!(entry, Entry::Allow { rights, ref who } if rights != 0 && *who != user && *who != Sid::system()),
            );
            assert!(!grants, "seed {seed}: byte {at} bit {bit}");
        }
    }
    Ok(())
}

/// The text is the one Windows' own tools print, a wide authority included.
#[test]
fn a_sid_prints_as_windows_prints_it() {
    for (sid, text) in [
        (Sid::system(), "S-1-5-18"),
        (Sid::administrators(), "S-1-5-32-544"),
        (account(500), "S-1-5-21-1-2-3-500"),
        (Sid(vec![1, 1, 0, 0, 0, 1, 0, 0, 7, 0, 0, 0]), "S-1-65536-7"),
    ] {
        assert_eq!(sid.to_string(), text);
    }
}
