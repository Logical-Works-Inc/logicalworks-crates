//! Test support: real fixtures read at run time, and image surgery that
//! keeps the header mask and page cipher honest.

use std::error::Error;
use std::path::Path;

use super::header::{MASK_AT, MASK_SEED, mask_len, unmask, version_of};
use super::rc4::Rc4;
use crate::legacy::put_at;

/// What every helper here returns.
type KitResult<T> = Result<T, Box<dyn Error>>;

/// The bytes of one Jackcess fixture under `tests/fixtures/access`.
pub(crate) fn fixture(name: &str) -> KitResult<Vec<u8>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("access")
        .join(name);
    Ok(std::fs::read(path)?)
}

/// A copy of `image` with `bytes` written at file offset `at` inside the
/// masked header block, the mask taken off and put back around the write.
pub(crate) fn patch_header(image: &[u8], at: usize, bytes: &[u8]) -> KitResult<Vec<u8>> {
    let version = version_of(*image.get(0x14).ok_or("no version byte")?).ok_or("version")?;
    let mut block = unmask(image, version).ok_or("unmask")?;
    put_at(&mut block, at.saturating_sub(MASK_AT), bytes).ok_or("patch past the block")?;
    let window = block.get_mut(..mask_len(version)).ok_or("block")?;
    Rc4::new(&MASK_SEED)
        .and_then(|mut stream| stream.apply(window))
        .ok_or("remask")?;
    let mut out = image.to_vec();
    put_at(&mut out, MASK_AT, window).ok_or("write back")?;
    Ok(out)
}

/// A copy of `image` with page `number` replaced by `page`.
pub(crate) fn put_page(image: &[u8], number: usize, page: &[u8]) -> KitResult<Vec<u8>> {
    let mut out = image.to_vec();
    put_at(&mut out, number.saturating_mul(page.len()), page).ok_or("page past the image")?;
    Ok(out)
}

/// A data page of `page_size` bytes owned by definition page `owner`: the
/// given rows (entry flags, bytes) laid from the page end downward, with
/// their offset-table entries in row order.
pub(crate) fn data_page(
    page_size: usize,
    owner: u32,
    jet3: bool,
    rows: &[(u16, Vec<u8>)],
) -> KitResult<Vec<u8>> {
    let (count_at, table_at) = if jet3 {
        (8_usize, 10_usize)
    } else {
        (12_usize, 14_usize)
    };
    let mut page = vec![0_u8; page_size];
    put_at(&mut page, 0, &[1, 1]).ok_or("type")?;
    put_at(&mut page, 4, &owner.to_le_bytes()).ok_or("owner")?;
    put_at(
        &mut page,
        count_at,
        &u16::try_from(rows.len())?.to_le_bytes(),
    )
    .ok_or("count")?;
    let mut end = page_size;
    for (index, &(flags, ref bytes)) in rows.iter().enumerate() {
        let start = end
            .checked_sub(bytes.len())
            .ok_or("rows overfill the page")?;
        put_at(&mut page, start, bytes).ok_or("row")?;
        let entry = u16::try_from(start)? | flags;
        let at = table_at.saturating_add(index.saturating_mul(2));
        put_at(&mut page, at, &entry.to_le_bytes()).ok_or("entry")?;
        end = start;
    }
    Ok(page)
}

/// A copy of `image` that carries `key` and holds every page but page 0
/// RC4-encrypted, as an encrypted Jet file does.
pub(crate) fn encrypt_pages(image: &[u8], key: u32) -> KitResult<Vec<u8>> {
    let mut out = patch_header(image, 0x3E, &key.to_le_bytes())?;
    let version = version_of(*image.get(0x14).ok_or("no version byte")?).ok_or("version")?;
    for (number, page) in out.chunks_mut(version.page_size()).enumerate().skip(1) {
        let page_key = key ^ u32::try_from(number)?;
        Rc4::new(&page_key.to_le_bytes())
            .and_then(|mut stream| stream.apply(page))
            .ok_or("encrypt a page")?;
    }
    Ok(out)
}
