//! The lgwks_runtime guide names the substrate the tree holds (W3, #1003).
//!
//! Since W3 the bot owns its tick state and no shipped build compiles bevy, which
//! the parent module holds for the source. The guide's overview still described a
//! bevy world after the code moved; this holds the prose to the same rule.

use std::error::Error;
use std::fs;
use std::path::Path;

#[test]
/// Every page of `docs/guides/lgwks-runtime` is read, and a line naming bevy is refused.
fn the_guide_names_no_bevy_substrate() -> Result<(), Box<dyn Error>> {
    let guide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guides/lgwks-runtime");
    let mut pages = fs::read_dir(&guide)?.collect::<Result<Vec<_>, _>>()?;
    pages.sort_by_key(fs::DirEntry::path);
    let mut read = 0_usize;
    let mut found = Vec::new();
    for page in pages {
        let path = page.path();
        if path.extension().is_none_or(|extension| extension != "md") {
            continue;
        }
        read = read.saturating_add(1);
        for (index, line) in fs::read_to_string(&path)?.lines().enumerate() {
            if line.to_lowercase().contains("bevy") {
                found.push(format!(
                    "{}:{}: {line}",
                    path.display(),
                    index.saturating_add(1)
                ));
            }
        }
    }
    assert!(read > 10, "the walk found the guide's pages, read {read}");
    assert!(
        found.is_empty(),
        "guide pages naming bevy:\n{}",
        found.join("\n")
    );
    Ok(())
}
