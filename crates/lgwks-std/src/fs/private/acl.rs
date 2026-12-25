//! The Windows access-list decision as pure code: a security descriptor's bytes
//! in, "only the owner" or the first thing that says otherwise out.
//!
//! Nothing here calls the system and nothing is `unsafe`, so the decision is
//! tested on every host. The layouts are the self-relative forms MS-DTYP gives
//! (2.4.2 SID, 2.4.4 ACE, 2.4.5 ACL, 2.4.6 `SECURITY_DESCRIPTOR`), little
//! endian on every Windows target. A byte that does not parse is a refusal,
//! never a guess.

use std::fmt;

use super::{Owner, PrivateError, refused};

/// `SE_DACL_PRESENT`.
const DACL_PRESENT: u16 = 0x0004;
/// `SE_DACL_AUTO_INHERITED`: the inherited entries are marked as such.
const DACL_AUTO_INHERITED: u16 = 0x0400;
/// `SE_DACL_PROTECTED`: a parent's entries are never inherited.
const DACL_PROTECTED: u16 = 0x1000;
/// `SE_SELF_RELATIVE`: the four links are offsets into these bytes.
const SELF_RELATIVE: u16 = 0x8000;
/// The bytes of a `SECURITY_DESCRIPTOR` header.
const HEADER_LEN: usize = 20;
/// The bytes of an `ACL` header.
const LIST_HEADER_LEN: usize = 8;
/// The bytes of an allow or deny entry before its SID.
const ENTRY_HEADER_LEN: usize = 8;
/// The most sub-authorities a SID holds (`SID_MAX_SUB_AUTHORITIES`).
const MAX_SUB_AUTHORITIES: u8 = 15;
/// `FILE_ALL_ACCESS`.
const FILE_ALL_ACCESS: u32 = 0x001f_01ff;
/// `OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE`: files and directories made
/// below take the entry.
const INHERITED_BY_CHILDREN: u8 = 0x03;

/// A security identifier, held as the bytes the kernel compares.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Sid(Vec<u8>);

impl Sid {
    /// `S-1-5-18`, the operating system's own account.
    pub(crate) fn system() -> Self {
        Self(vec![1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0])
    }

    /// `S-1-5-32-544`, the local Administrators group.
    pub(crate) fn administrators() -> Self {
        Self(vec![1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0])
    }

    /// The SID that `bytes` starts with, `None` when they hold no whole one.
    pub(crate) fn read(bytes: &[u8]) -> Option<Self> {
        let &[revision, count, ..] = bytes else {
            return None;
        };
        if revision != 1 || count > MAX_SUB_AUTHORITIES {
            return None;
        }
        let len = usize::from(count).checked_mul(4)?.checked_add(8)?;
        Some(Self(bytes.get(..len)?.to_vec()))
    }

    /// The bytes of the SID.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Sid {
    /// The `S-1-…` text `whoami /user` and `icacls` print.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let authority = self
            .0
            .iter()
            .skip(2)
            .take(6)
            .fold(0_u64, |sum, byte| (sum << 8) | u64::from(*byte));
        write!(formatter, "S-1-{authority}")?;
        let mut at = 8;
        while let Some(part) = word(&self.0, at) {
            write!(formatter, "-{part}")?;
            at = at.saturating_add(4);
        }
        Ok(())
    }
}

impl fmt::Debug for Sid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

/// What one access-list entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Grants `rights` to `who`, on the object or on what is made below it.
    Allow {
        /// Who is granted.
        who: Sid,
        /// The access mask.
        rights: u32,
    },
    /// Takes rights away, which opens the object to nobody.
    Deny,
    /// A kind this module does not read, by its type byte.
    Other(u8),
}

/// The two parts of a security descriptor the decision reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Descriptor {
    /// The owner.
    pub(crate) owner: Sid,
    /// The access list, `None` when there is none, which grants everyone all.
    pub(crate) entries: Option<Vec<Entry>>,
}

/// The little-endian `u16` at `at`.
fn half(bytes: &[u8], at: usize) -> Option<u16> {
    let found = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(found.try_into().ok()?))
}

/// The little-endian `u32` at `at`.
fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let found = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(found.try_into().ok()?))
}

/// The bytes from the offset stored at `at`, `None` for the offset 0 that says
/// the part is absent.
fn linked(bytes: &[u8], at: usize) -> Result<Option<&[u8]>, &'static str> {
    let offset = word(bytes, at).ok_or("the descriptor is shorter than its header")?;
    if offset == 0 {
        return Ok(None);
    }
    usize::try_from(offset)
        .ok()
        .filter(|&offset| offset >= HEADER_LEN)
        .and_then(|offset| bytes.get(offset..))
        .map(Some)
        .ok_or("a descriptor offset points outside it")
}

/// The entry `bytes` hold, which are exactly the size its header names.
fn entry(bytes: &[u8]) -> Result<Entry, &'static str> {
    match bytes.first().copied() {
        // ACCESS_ALLOWED_ACE_TYPE.
        Some(0) => {
            let rights = word(bytes, 4).ok_or("an entry is shorter than its mask")?;
            let who = bytes
                .get(ENTRY_HEADER_LEN..)
                .and_then(Sid::read)
                .ok_or("an entry holds no whole SID")?;
            Ok(Entry::Allow { who, rights })
        }
        // ACCESS_DENIED, its object, callback and callback-object forms.
        Some(1 | 6 | 10 | 12) => Ok(Entry::Deny),
        Some(other) => Ok(Entry::Other(other)),
        None => Err("an entry has no header"),
    }
}

/// The entries of the access list `bytes` start with, each as its own bytes.
fn split(bytes: &[u8]) -> Result<Vec<&[u8]>, &'static str> {
    let short = "the access list is shorter than its header";
    let size = usize::from(half(bytes, 2).ok_or(short)?);
    let count = half(bytes, 4).ok_or(short)?;
    let mut rest = bytes
        .get(..size)
        .and_then(|whole| whole.get(LIST_HEADER_LEN..))
        .ok_or("the access list runs past the descriptor")?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let size = usize::from(half(rest, 2).ok_or("the access list ends inside an entry")?);
        if size < 4 {
            return refused("an entry is shorter than its header");
        }
        let (one, after) = rest
            .split_at_checked(size)
            .ok_or("an entry runs past the access list")?;
        entries.push(one);
        rest = after;
    }
    Ok(entries)
}

/// The control bits of the self-relative descriptor in `bytes`.
fn control(bytes: &[u8]) -> Result<u16, &'static str> {
    let control = half(bytes, 2).ok_or("the descriptor is shorter than its header")?;
    if bytes.first() != Some(&1) || control & SELF_RELATIVE == 0 {
        return refused("the descriptor is not in its self-relative form");
    }
    Ok(control)
}

/// An access list as its bytes, to be given to another object: no entry of any
/// kind is read, so none is lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccessList {
    /// The parent adds nothing to it.
    pub(crate) protected: bool,
    /// Its inherited entries are marked as such.
    pub(crate) auto_inherited: bool,
    /// The revision of the list.
    pub(crate) revision: u8,
    /// The entries, `None` when there is no list, which grants everyone all. Each
    /// says in its own flags whether it was inherited.
    pub(crate) entries: Option<Vec<Vec<u8>>>,
}

impl AccessList {
    /// The access list of the descriptor in `bytes`, which need name no owner.
    ///
    /// # Errors
    ///
    /// What did not parse.
    pub(crate) fn read(bytes: &[u8]) -> Result<Self, &'static str> {
        let control = control(bytes)?;
        let found = linked(bytes, 16)?.filter(|_found| control & DACL_PRESENT != 0);
        let revision = found.and_then(|found| found.first().copied());
        let entries = found.map(split).transpose()?;
        Ok(Self {
            protected: control & DACL_PROTECTED != 0,
            auto_inherited: control & DACL_AUTO_INHERITED != 0,
            revision: revision.unwrap_or(2),
            entries: entries.map(|all| all.into_iter().map(<[u8]>::to_vec).collect()),
        })
    }

    /// The self-relative descriptor that tells this list and no owner, a missing
    /// list told as missing. `None` when it is longer than a list can be.
    pub(crate) fn descriptor(&self) -> Option<Vec<u8>> {
        let mut control = SELF_RELATIVE | DACL_PRESENT;
        if self.protected {
            control |= DACL_PROTECTED;
        }
        if self.auto_inherited {
            control |= DACL_AUTO_INHERITED;
        }
        let mut made = vec![1, 0];
        made.extend(control.to_le_bytes());
        // No owner, no group and no audit list.
        made.extend([0; 12]);
        let Some(entries) = self.entries.as_ref() else {
            made.extend([0; 4]);
            return Some(made);
        };
        let size = entries.iter().map(Vec::len).sum::<usize>();
        let size = size.checked_add(LIST_HEADER_LEN)?;
        made.extend(u32::try_from(HEADER_LEN).ok()?.to_le_bytes());
        made.extend([self.revision, 0]);
        made.extend(u16::try_from(size).ok()?.to_le_bytes());
        made.extend(u16::try_from(entries.len()).ok()?.to_le_bytes());
        made.extend([0, 0]);
        for entry in entries {
            made.extend(entry);
        }
        Some(made)
    }

    /// What of this list `other` does not have, `None` when it has all of it and
    /// nothing else. Whether entries are marked as inherited is in the entries, so
    /// the bit that says that they are, and the revision, are not compared.
    pub(crate) fn lost_in(&self, other: &Self) -> Option<&'static str> {
        if self.protected != other.protected {
            Some("whether its folder adds to it")
        } else if self.entries != other.entries {
            Some("its entries")
        } else {
            None
        }
    }
}

impl Descriptor {
    /// The descriptor in `bytes`, in its self-relative form.
    ///
    /// # Errors
    ///
    /// What did not parse.
    pub(crate) fn read(bytes: &[u8]) -> Result<Self, &'static str> {
        let control = control(bytes)?;
        let owner = linked(bytes, 4)?
            .ok_or("the descriptor names no owner")
            .and_then(|found| Sid::read(found).ok_or("the owner is not a whole SID"))?;
        let found = linked(bytes, 16)?;
        let entries = match found {
            Some(found) if control & DACL_PRESENT != 0 => Some(
                split(found)?
                    .into_iter()
                    .map(entry)
                    .collect::<Result<_, _>>()?,
            ),
            _ => None,
        };
        Ok(Self { owner, entries })
    }
}

/// Whether `found` leaves the object to `user` alone, beside the system.
///
/// `made_as` is the owner this process's own token gives what it makes. An
/// elevated administrator's is the Administrators group, so a file such a
/// process makes without naming an owner is the group's, and it is accepted
/// from a process like that and from no other.
///
/// Every entry that grants anything counts, one that only children inherit
/// included, since a file made below would be open. Deny entries grant nothing.
///
/// # Errors
///
/// The first of the owner, the missing list and the entries that says the
/// object is not `user`'s alone.
pub(crate) fn decide(found: &Descriptor, user: &Sid, made_as: &Sid) -> Result<Owner, PrivateError> {
    let administrators = Sid::administrators();
    let owner = if found.owner == *user {
        Owner::User
    } else if found.owner == administrators && *made_as == administrators {
        Owner::Administrators
    } else {
        return refused(PrivateError::OtherOwner {
            owner: found.owner.to_string(),
        });
    };
    let Some(entries) = found.entries.as_ref() else {
        return refused(PrivateError::NoAccessList);
    };
    let system = Sid::system();
    for entry in entries {
        match *entry {
            Entry::Allow { ref who, rights } => {
                if rights != 0 && who != user && *who != system {
                    return refused(PrivateError::OtherAccess {
                        who: who.to_string(),
                        rights,
                    });
                }
            }
            Entry::Deny => {}
            Entry::Other(_) => {
                return refused(PrivateError::Unreadable {
                    what: "an access list entry of a kind that is not read here",
                });
            }
        }
    }
    Ok(owner)
}

/// The self-relative descriptor of a new object that only `user` and the system
/// may open: `user` its owner, the list protected, so no parent adds to it.
///
/// A directory's entries are inherited by what is made below it, so a file a
/// library makes there with no descriptor of its own (a database's log) is as
/// private as the directory. The system account is named because no list keeps
/// it out, and leaving it off breaks what it runs: scanners, backup, indexing.
///
/// `None` when a length does not fit its field, which no SID can cause.
pub(crate) fn owner_only(user: &Sid, directory: bool) -> Option<Vec<u8>> {
    let system = Sid::system();
    let mut granted = vec![user];
    if *user != system {
        granted.push(&system);
    }
    let flags = if directory { INHERITED_BY_CHILDREN } else { 0 };
    let mut entries = Vec::new();
    for who in &granted {
        let size = ENTRY_HEADER_LEN.checked_add(who.bytes().len())?;
        entries.extend([0, flags]);
        entries.extend(u16::try_from(size).ok()?.to_le_bytes());
        entries.extend(FILE_ALL_ACCESS.to_le_bytes());
        entries.extend(who.bytes());
    }
    let list_at = HEADER_LEN.checked_add(user.bytes().len())?;
    let list_len = LIST_HEADER_LEN.checked_add(entries.len())?;
    let control = SELF_RELATIVE | DACL_PRESENT | DACL_PROTECTED;
    let mut made = vec![1, 0];
    made.extend(control.to_le_bytes());
    // The owner, the group (the kernel takes the token's), the audit list.
    made.extend(u32::try_from(HEADER_LEN).ok()?.to_le_bytes());
    made.extend([0; 8]);
    made.extend(u32::try_from(list_at).ok()?.to_le_bytes());
    made.extend(user.bytes());
    // ACL_REVISION, a zero byte, the size, the count and two zero bytes.
    made.extend([2, 0]);
    made.extend(u16::try_from(list_len).ok()?.to_le_bytes());
    made.extend(u16::try_from(granted.len()).ok()?.to_le_bytes());
    made.extend([0, 0]);
    made.extend(entries);
    Some(made)
}

/// Seeded simulations of the parser and the decision, on every host.
#[cfg(test)]
mod sim_acl;
