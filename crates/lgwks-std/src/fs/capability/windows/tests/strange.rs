//! What a hostile or odd kernel answers, against the seam.

use super::*;

/// The old file's list is asked of whatever a program hands over: a handle
/// served by anything but a disk (a console, a pipe, a remote or a made-up
/// type) gets nothing opened, made or followed, as itself or as the old file.
#[test]
fn only_a_disk_serves_an_entry_or_gives_its_list() {
    let old = Open {
        api: &STAND_IN,
        handle: std::ptr::without_provenance_mut(OLD),
    };
    for served_by in [0, 2, 3, 4, 0x8000, 0x0001_0001, u32::MAX] {
        let odd = |kernel: &mut Kernel| kernel.file_type = served_by;
        let like = served(&[], odd, |root| {
            kind_of(create_like_at(root, &name(), &old).map(drop))
        });
        assert_eq!(like, Some(io::ErrorKind::Unsupported), "{served_by:#x}");
        assert_eq!(asked(), [], "nothing is made for {served_by:#x}");
        let entry = served(&[Ok(FILE)], odd, |root| {
            kind_of(entry_at(root, &name(), OpenFlags::read()).map(drop))
        });
        assert_eq!(entry, Some(io::ErrorKind::Unsupported), "{served_by:#x}");
        assert_eq!(told(), [], "nothing is changed for {served_by:#x}");
    }
}

/// A junction whose stored target fills all 16 KiB the system allows is read
/// whole, and one cut after any byte is refused, never read as a shorter path.
#[test]
fn a_link_target_is_whole_or_refused() -> Outcome {
    let junction = |units: usize| -> Result<Vec<u8>, std::num::TryFromIntError> {
        let bytes = u16::try_from(units.saturating_mul(2))?;
        let mut stored = vec![3, 0, 0, 0xA0, 0, 0, 0, 0, 0, 0];
        stored.extend(bytes.to_le_bytes());
        stored.extend([0; 4]);
        stored.extend([b'a', 0].repeat(units));
        Ok(stored)
    };
    let read = |stored: Vec<u8>| {
        served(
            &[Ok(LINKED)],
            |kernel| kernel.stored = Ok(stored),
            |root| target_at(root, &name()),
        )
    };
    let longest = (16 * 1024 - 16) / 2;
    let full = junction(longest)?;
    assert_eq!(full.len(), 16 * 1024);
    assert_eq!(read(full)?, OsString::from("a".repeat(longest)));
    let short = junction(3)?;
    for cut in 0..short.len() {
        let part = short.get(..cut).ok_or("a prefix")?.to_vec();
        let refused = kind_of(read(part));
        assert_eq!(refused, Some(io::ErrorKind::InvalidData), "cut at {cut}");
    }
    Ok(())
}
