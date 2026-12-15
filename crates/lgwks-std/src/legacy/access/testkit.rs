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

/// One column of a synthetic Jet 4 table definition.
pub(crate) struct ColSpec<'name> {
    /// The column name.
    pub(crate) name: &'name str,
    /// The type code.
    pub(crate) code: u8,
    /// The column number: its null-mask bit.
    pub(crate) number: u16,
    /// The variable-column index.
    pub(crate) var_index: u16,
    /// The fixed-data offset.
    pub(crate) fixed_offset: u16,
}

/// A Jet 4 definition page: no physical indexes, `var_cols` variable columns,
/// the usage map in row `used.0` of page `used.1`, and `cols` with their names.
/// A page with no columns and a `link` is a chain's tail.
pub(crate) fn tdef_page(
    link: u32,
    var_cols: u16,
    used: (u8, u32),
    cols: &[ColSpec<'_>],
) -> KitResult<Vec<u8>> {
    const HEADERS: usize = 63;
    const HEADER_SIZE: usize = 25;
    let mut page = vec![0_u8; 4096];
    put_at(&mut page, 0, &[2, 1]).ok_or("type")?;
    put_at(&mut page, 4, &link.to_le_bytes()).ok_or("link")?;
    put_at(&mut page, 43, &var_cols.to_le_bytes()).ok_or("var cols")?;
    put_at(&mut page, 45, &u16::try_from(cols.len())?.to_le_bytes()).ok_or("cols")?;
    let [low, middle, high, _] = used.1.to_le_bytes();
    put_at(&mut page, 55, &[used.0, low, middle, high]).ok_or("used pages")?;
    let mut name_at = HEADERS.saturating_add(cols.len().saturating_mul(HEADER_SIZE));
    for (index, col) in cols.iter().enumerate() {
        let at = HEADERS.saturating_add(index.saturating_mul(HEADER_SIZE));
        put_at(&mut page, at, &[col.code]).ok_or("code")?;
        put_at(&mut page, at.saturating_add(5), &col.number.to_le_bytes()).ok_or("number")?;
        put_at(
            &mut page,
            at.saturating_add(7),
            &col.var_index.to_le_bytes(),
        )
        .ok_or("var index")?;
        put_at(
            &mut page,
            at.saturating_add(21),
            &col.fixed_offset.to_le_bytes(),
        )
        .ok_or("fixed offset")?;
        let units: Vec<u8> = col.name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        put_at(
            &mut page,
            name_at,
            &u16::try_from(units.len())?.to_le_bytes(),
        )
        .ok_or("name length")?;
        put_at(&mut page, name_at.saturating_add(2), &units).ok_or("name")?;
        name_at = name_at.saturating_add(2).saturating_add(units.len());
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
