//! The page-0 header: magic, engine version, the masked field block, the code
//! page and the database key.
//!
//! Layout (Jackcess `JetFormat`, `BASE_HEADER_MASK`): `00 01 00 00`, then
//! `Standard Jet DB\0` or `Standard ACE DB\0` at offset 4, the version byte at
//! 0x14 and, from 0x18, a field block XORed with the RC4 stream of the seed
//! `C7 DA 39 6B`: 126 bytes on Jet 3, 128 on Jet 4 and ACE. Unmasked, the code
//! page is a `u16` at 0x3C and the database key a `u32` at 0x3E.

use super::rc4::Rc4;
use super::{AccessError, DbVersion};
use crate::legacy::{get_u16_le, get_u32_le};

/// The four bytes every Jet and ACE file starts with.
const LEAD: [u8; 4] = [0x00, 0x01, 0x00, 0x00];

/// The engine name Jet files carry at offset 4.
const JET_NAME: &[u8; 16] = b"Standard Jet DB\0";

/// The engine name ACE files carry at offset 4.
const ACE_NAME: &[u8; 16] = b"Standard ACE DB\0";

/// Offset of the engine name.
const NAME_AT: usize = 4;

/// Offset of the version byte.
const VERSION_AT: usize = 0x14;

/// Offset where the masked field block starts.
pub(super) const MASK_AT: usize = 0x18;

/// Offset of the code page, in file coordinates.
const CODE_PAGE_AT: usize = 0x3C;

/// Offset of the database key, in file coordinates.
const KEY_AT: usize = 0x3E;

/// Bytes of the masked block on Jet 4 and ACE; Jet 3 masks two fewer.
pub(super) const MASK_LEN: usize = 128;

/// Bytes of the masked block on Jet 3.
const JET3_MASK_LEN: usize = 126;

/// The published seed of the header mask's RC4 stream.
pub(super) const MASK_SEED: [u8; 4] = [0xC7, 0xDA, 0x39, 0x6B];

/// The Windows code page Jet 3 text is stored in.
const CP1252: u16 = 1252;

/// What the header names: the engine, its code page and its page key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    /// The engine the file declares.
    pub(crate) version: DbVersion,
    /// The code page the file declares, 1252 when it names none.
    pub(crate) code_page: u16,
    /// The RC4 page key of a Jet 3 or Jet 4 file; `None` when not encrypted.
    pub(crate) page_key: Option<u32>,
}

/// The engine a version byte names.
pub(super) fn version_of(byte: u8) -> Option<DbVersion> {
    match byte {
        0x00 => Some(DbVersion::Jet3),
        0x01 => Some(DbVersion::Jet4),
        0x02 => Some(DbVersion::Ace2007),
        0x03 => Some(DbVersion::Ace2010),
        0x05 => Some(DbVersion::Ace2016),
        0x06 => Some(DbVersion::Ace2019),
        _ => None,
    }
}

impl Header {
    /// Reads page 0 of `image`: refuses a bad magic, an unknown version, a
    /// Jet 3 code page other than 1252 and an encrypted ACE file.
    pub(crate) fn parse(image: &[u8]) -> Result<Self, AccessError> {
        let need = MASK_AT.saturating_add(MASK_LEN);
        let Some(head) = image.get(..need) else {
            return super::truncated(image.len(), need);
        };
        let named = head.get(NAME_AT..NAME_AT.saturating_add(JET_NAME.len()));
        let known = head.get(..LEAD.len()) == Some(LEAD.as_slice())
            && (named == Some(JET_NAME.as_slice()) || named == Some(ACE_NAME.as_slice()));
        if !known {
            return crate::legacy::refuse(AccessError::BadMagic);
        }
        let Some(&byte) = head.get(VERSION_AT) else {
            return super::truncated(image.len(), VERSION_AT);
        };
        let Some(version) = version_of(byte) else {
            return crate::legacy::refuse(AccessError::UnknownVersion { version: byte });
        };
        let Some(block) = unmask(head, version) else {
            return super::bad_page(0, "the header mask could not be made");
        };
        let code_page = get_u16_le(&block, CODE_PAGE_AT.saturating_sub(MASK_AT));
        let key = get_u32_le(&block, KEY_AT.saturating_sub(MASK_AT));
        let (Some(code_page), Some(key)) = (code_page, key) else {
            return super::truncated(image.len(), need);
        };
        let code_page = if code_page == 0 { CP1252 } else { code_page };
        if version == DbVersion::Jet3 && code_page != CP1252 {
            return crate::legacy::refuse(AccessError::UnsupportedCodePage { code_page });
        }
        if key != 0 && version.is_ace() {
            return crate::legacy::refuse(AccessError::Encrypted);
        }
        Ok(Self {
            version,
            code_page,
            page_key: (key != 0).then_some(key),
        })
    }
}

/// Bytes of the masked block for `version`.
pub(super) fn mask_len(version: DbVersion) -> usize {
    if version == DbVersion::Jet3 {
        JET3_MASK_LEN
    } else {
        MASK_LEN
    }
}

/// The masked block of `head` with its mask removed (the mask is its own
/// inverse, so the test kit uses this to put a mask back).
pub(super) fn unmask(head: &[u8], version: DbVersion) -> Option<[u8; MASK_LEN]> {
    let len = mask_len(version);
    let mut block = [0_u8; MASK_LEN];
    let source = head.get(MASK_AT..MASK_AT.saturating_add(len))?;
    let window = block.get_mut(..len)?;
    for (slot, byte) in window.iter_mut().zip(source) {
        *slot = *byte;
    }
    Rc4::new(&MASK_SEED)?.apply(window)?;
    Some(block)
}

#[cfg(test)]
mod tests {
    use super::{CODE_PAGE_AT, Header, KEY_AT, NAME_AT, VERSION_AT};
    use crate::legacy::access::testkit::{fixture, patch_header};
    use crate::legacy::access::{AccessError, DbVersion};

    /// What every test here returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_fixture_names_its_version_code_page_and_no_key() -> TestResult {
        let want = [
            ("delTestV1997.mdb", DbVersion::Jet3),
            ("testV1997.mdb", DbVersion::Jet3),
            ("test2V1997.mdb", DbVersion::Jet3),
            ("adox_jet4.mdb", DbVersion::Jet4),
            ("fixedNumericTestV2000.mdb", DbVersion::Jet4),
            ("testUnicodeCompV2003.mdb", DbVersion::Jet4),
            ("testPromotionV2007.accdb", DbVersion::Ace2007),
        ];
        for (name, version) in want {
            let header = Header::parse(&fixture(name)?)?;
            assert_eq!(header.version, version, "{name}: version");
            assert_eq!(header.code_page, 1252, "{name}: code page");
            assert_eq!(header.page_key, None, "{name}: no page key");
        }
        Ok(())
    }

    #[test]
    fn a_bad_magic_a_short_file_and_an_unknown_version_are_typed() -> TestResult {
        let image = fixture("adox_jet4.mdb")?;
        assert_eq!(
            Header::parse(image.get(..64).ok_or("slice")?),
            Err(AccessError::Truncated {
                offset: 64,
                need: 0x98
            })
        );
        let mut flipped = image.clone();
        *flipped.get_mut(NAME_AT).ok_or("slot")? = b's';
        assert_eq!(
            Header::parse(&flipped),
            Err(AccessError::BadMagic),
            "a changed name"
        );
        let mut lead = image.clone();
        *lead.get_mut(1).ok_or("slot")? = 2;
        assert_eq!(
            Header::parse(&lead),
            Err(AccessError::BadMagic),
            "a changed lead"
        );
        let mut odd = image;
        *odd.get_mut(VERSION_AT).ok_or("slot")? = 4;
        assert_eq!(
            Header::parse(&odd),
            Err(AccessError::UnknownVersion { version: 4 }),
            "version 4 is reserved"
        );
        Ok(())
    }

    #[test]
    fn a_jet_key_is_kept_and_an_ace_key_is_refused_as_encrypted() -> TestResult {
        let jet = patch_header(
            &fixture("adox_jet4.mdb")?,
            KEY_AT,
            &0x1234_5678_u32.to_le_bytes(),
        )?;
        assert_eq!(
            Header::parse(&jet)?.page_key,
            Some(0x1234_5678),
            "Jet 4 keeps its key"
        );
        let ace = patch_header(
            &fixture("testPromotionV2007.accdb")?,
            KEY_AT,
            &1_u32.to_le_bytes(),
        )?;
        assert_eq!(
            Header::parse(&ace),
            Err(AccessError::Encrypted),
            "ACE with a key"
        );
        Ok(())
    }

    #[test]
    fn a_jet3_code_page_other_than_1252_is_refused_by_name() -> TestResult {
        let image = fixture("testV1997.mdb")?;
        let russian = patch_header(&image, CODE_PAGE_AT, &1251_u16.to_le_bytes())?;
        assert_eq!(
            Header::parse(&russian),
            Err(AccessError::UnsupportedCodePage { code_page: 1251 }),
            "cp1251 on Jet 3"
        );
        let unset = patch_header(&image, CODE_PAGE_AT, &0_u16.to_le_bytes())?;
        assert_eq!(Header::parse(&unset)?.code_page, 1252, "zero means cp1252");
        let jet4 = patch_header(
            &fixture("adox_jet4.mdb")?,
            CODE_PAGE_AT,
            &1251_u16.to_le_bytes(),
        )?;
        assert_eq!(
            Header::parse(&jet4)?.code_page,
            1251,
            "Jet 4 text is UCS-2 whatever the page"
        );
        Ok(())
    }
}
