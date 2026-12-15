//! The page generator's unit tests: every crate on the page, the stated count, the
//! head a crawler reads, and the robots and sitemap files.

use super::{
    CRATES, Error as SiteError, Links, TITLE, capitalized, count_word, description, entity_graph,
    read_sources, render_index, render_robots, render_sitemap,
};
use lgwks_deps::catalog;
use std::error::Error;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// Every crate directory is on the page and in `CRATES`, so a new crate cannot ship
/// without appearing here.
#[test]
fn every_crate_directory_is_on_the_page() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (abilities, links) = read_sources()?;
    let rendered = render_index(&abilities, &links)?;
    for entry in fs::read_dir(root.join("crates"))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let package = name.replace('-', "_");
        assert!(
            CRATES.iter().any(|item| item.name == package),
            "the CRATES table names no crate for crates/{name}"
        );
        assert!(
            rendered.contains(&package),
            "the page names no crate for crates/{name}"
        );
    }
    Ok(())
}

/// Every capability in the register is on the page with its owner, so the
/// page cannot list one the code does not own or miss one it does (#732).
#[test]
fn every_catalog_row_is_on_the_page() -> TestResult {
    let (abilities, links) = read_sources()?;
    let rendered = render_index(&abilities, &links)?;
    let section = catalog::render_site_section(&abilities).map_err(|error| error.to_string())?;
    assert!(
        abilities.capabilities() >= 30,
        "the register must cover the estate"
    );
    assert_eq!(
        section.lines().count(),
        abilities.capabilities(),
        "the page carries one row per capability"
    );
    for row in section.lines() {
        assert!(
            rendered.contains(row),
            "the page does not carry this register row: {row}"
        );
        assert_eq!(
            row.split("<td>").count(),
            5,
            "a row is a capability, an owner, a crate and a default: {row}"
        );
    }
    Ok(())
}

/// The count the page states and the names its description and entity carry
/// are the ones `CRATES` holds, so a new crate cannot leave the prose behind.
#[test]
fn the_page_states_the_count_and_names_that_crates_holds() -> TestResult {
    let (abilities, links) = read_sources()?;
    let rendered = render_index(&abilities, &links)?;
    let word = count_word();
    let heading = format!("<h2>The {word} crates</h2>");
    assert!(
        rendered.contains(&heading),
        "the heading misstates the count"
    );
    let lede = format!("{} independently versioned crates", capitalized(&word));
    assert!(rendered.contains(&lede), "the lede misstates the count");
    let summary = description();
    let stated = format!("{word} independently versioned crates");
    assert!(
        summary.contains(&stated),
        "the description misstates the count"
    );
    let graph = entity_graph(&links);
    for item in &CRATES {
        assert!(
            summary.contains(item.name),
            "the description omits {}",
            item.name
        );
        let named = format!("\"{}\"", item.name);
        assert!(graph.contains(&named), "the entity omits {}", item.name);
    }
    Ok(())
}

/// The title, description and canonical address are the ones a crawler and
/// an answer engine read.
#[test]
fn the_head_names_the_page_and_its_entity() -> TestResult {
    let (abilities, links) = read_sources()?;
    let rendered = render_index(&abilities, &links)?;
    assert!(rendered.contains(TITLE), "the title is missing");
    assert!(
        rendered.contains(&description()),
        "the description is missing"
    );
    let canonical = format!("<link rel=\"canonical\" href=\"{}\">", links.site);
    assert!(
        rendered.contains(&canonical),
        "the canonical link is missing"
    );
    assert!(
        rendered.contains("SoftwareSourceCode"),
        "the entity graph is missing"
    );
    assert!(
        rendered.contains("Logical Works Incorporated"),
        "the publisher is missing"
    );
    for item in &CRATES {
        assert!(
            rendered.contains(item.name),
            "the page does not name {}",
            item.name
        );
    }
    Ok(())
}

/// The crawl files point at the same address as the page.
#[test]
fn the_crawl_files_name_the_site() -> TestResult {
    let (_, links) = read_sources()?;
    let sitemap_line = format!("Sitemap: {}sitemap.xml", links.site);
    assert!(render_robots(&links).contains(&sitemap_line));
    let sitemap = render_sitemap(&links);
    assert!(sitemap.contains(&links.site));
    assert!(sitemap.contains(&links.sitemap_namespace));
    Ok(())
}

/// The addresses are data: a register missing a field, holding a site
/// without its trailing slash, or not JSON at all renders no page, and the
/// refusal names the field.
#[test]
fn a_broken_address_register_renders_no_page() -> TestResult {
    let bits = lgwks_std::random::bytes::<8>().map_err(|error| error.to_string())?;
    let root = std::env::temp_dir().join(format!(
        "lgwks-render-site-links-{:016x}",
        u64::from_le_bytes(bits)
    ));
    fs::create_dir_all(root.join("contract"))?;
    let good =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contract/SITE.json"))?;
    let cases = [
        (good.replace("\"license\"", "\"licence\""), "`license`"),
        (good.replacen("crates/\",", "crates\",", 1), "`site`"),
        ("{".to_owned(), "is not JSON"),
    ];
    for (text, named) in cases {
        fs::write(root.join("contract/SITE.json"), &text)?;
        match Links::read(&root) {
            Err(error @ (SiteError::SiteField { .. } | SiteError::SiteParse { .. })) => {
                assert!(error.to_string().contains(named), "{error}");
            }
            Err(other) => return Err(format!("wrong refusal: {other}").into()),
            Ok(_) => return Err(format!("a broken register rendered: {named}").into()),
        }
    }
    if fs::remove_dir_all(&root).is_err() {
        // Left for the operating system: a test must not fail on cleanup.
    }
    Ok(())
}

/// The agent index is served at the site root: the file the site serves
/// is the generated `llms.txt` itself, so the root never drifts from it.
#[test]
fn the_site_root_serves_the_agent_index() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Random bits, not the process id: pids are reused by the OS, so two
    // runs share no identity through them (the `id` row of the catalog).
    let bits = lgwks_std::random::bytes::<8>().map_err(|error| error.to_string())?;
    let dir = std::env::temp_dir().join(format!(
        "lgwks-render-site-{:016x}",
        u64::from_le_bytes(bits)
    ));
    let (abilities, links) = read_sources()?;
    let mut out = Vec::new();
    super::run(&dir, &abilities, &links, &mut out)?;
    let served = fs::read_to_string(dir.join("llms.txt"))?;
    let generated = fs::read_to_string(root.join("llms.txt"))?;
    assert_eq!(
        served, generated,
        "the site root must serve the generated index, not a copy"
    );
    assert!(
        String::from_utf8_lossy(&out).contains("llms.txt"),
        "the render receipt names the index it served"
    );
    if fs::remove_dir_all(&dir).is_err() {
        // Left for the operating system: a test must not fail on cleanup.
    }
    Ok(())
}
