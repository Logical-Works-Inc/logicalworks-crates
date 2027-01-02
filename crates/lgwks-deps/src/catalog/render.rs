//! The catalog's renderings: the terminal table, the published page's rows, the
//! generated `docs/catalog.md` and the JSON `lgwks-deps catalog --json` prints.
//! Reading and checking the register stay in `catalog`; this module only writes.

use std::fmt;

use super::{Capability, Catalog, CatalogError};

/// `text` with the characters a Markdown table cell or a JSON string cannot
/// carry raw replaced.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '|' => out.push_str("\\|"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

/// One rendered line of the page.
fn line(out: &mut String, arguments: fmt::Arguments<'_>) -> Result<(), CatalogError> {
    use std::fmt::Write as _;
    writeln!(out, "{arguments}").map_err(|cause| CatalogError::Render { cause })
}

/// A row's default cell: `on`, or `off` with the reason an `off` row is off.
fn default_cell(row: &Capability) -> String {
    match (row.default_on(), row.reason()) {
        (true, _) => "on".to_owned(),
        (false, Some(reason)) => format!("off — {}", escaped(reason)),
        (false, None) => "off".to_owned(),
    }
}

/// `values` as a JSON array of strings.
fn json_strings(out: &mut String, values: &[String]) {
    out.push('[');
    for (position, value) in values.iter().enumerate() {
        if position > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&escaped(value));
        out.push('"');
    }
    out.push(']');
}

/// One line per capability for a terminal, in register order.
///
/// ```
/// use lgwks_deps::catalog::{CatalogError, read, render_table};
/// let catalog = read(std::path::Path::new("../.."))?;
/// assert!(render_table(&catalog)?.contains("lgwks_std::"));
/// # Ok::<(), CatalogError>(())
/// ```
pub fn render_table(printable: &Catalog) -> Result<String, CatalogError> {
    let mut out = String::new();
    for row in printable.rows() {
        let state = if row.default_on() { "on" } else { "off" };
        line(
            &mut out,
            format_args!("{state:3}  {:<24} {}", row.name(), row.owner()),
        )?;
    }
    Ok(out)
}

/// The capability table as the published page renders it: one `<tr>` per
/// capability, owner linked to the repository path, and the default column
/// carrying the reason an `off` row is off.
///
/// ```
/// use lgwks_deps::catalog::{CatalogError, read, render_site_section};
/// let catalog = read(std::path::Path::new("../.."))?;
/// assert!(render_site_section(&catalog)?.starts_with("<tr><td><code>"));
/// # Ok::<(), CatalogError>(())
/// ```
pub fn render_site_section(catalog: &Catalog) -> Result<String, CatalogError> {
    let mut out = String::new();
    for row in catalog.rows() {
        line(
            &mut out,
            format_args!(
                "<tr><td><code>{}</code></td><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                escaped(row.name()),
                escaped(row.owner()),
                escaped(row.krate()),
                default_cell(row)
            ),
        )?;
    }
    Ok(out)
}

/// The generated page.
pub(crate) fn render_document(catalog: &Catalog) -> Result<String, CatalogError> {
    let mut out = String::new();
    out.push_str("# Capability catalog\n\n");
    out.push_str(
        "> Generated from [`contract/CATALOG.toml`](../contract/CATALOG.toml) by\n\
         > `lgwks-deps catalog --write`. Do not edit this page: change the register and\n\
         > re-render. The `catalog` lane refuses a page that differs from a fresh render.\n\n",
    );
    out.push_str(
        "Every capability this repository owns, the path that owns it, and whether it\n\
         is on by default. A row whose **Default** is `on` needs no feature flag: adding\n\
         the crate is the decision. `lgwks-deps catalog --json` also gives the crate,\n\
         the search words, and why a row is `off` (ADR 0003).\n\n",
    );
    out.push_str("| Capability | Owner | Feature | Default |\n");
    out.push_str("|---|---|---|---|\n");
    for row in &catalog.rows {
        let default = if row.default_on() { "on" } else { "off" };
        line(
            &mut out,
            format_args!(
                "| {} | `{}` | `{}` | {default} |",
                escaped(&row.name),
                escaped(row.owner()),
                escaped(&row.feature)
            ),
        )?;
    }
    out.push_str(
        "\n## When the gate refuses your code\n\n\
         The std-first gate refuses a capability hand-rolled beside the module that\n\
         owns it, and names the owner. That name is a row above: read the owner's\n\
         module documentation, or print the machine-readable catalog with\n\
         `lgwks-deps catalog --json`. The refusal and this page are held together by\n\
         the `catalog` lane, which refuses an owner the gate can name and this page\n\
         does not list.\n",
    );
    Ok(out)
}

/// The catalog as one JSON document: `{"capabilities":[…]}`.
///
/// ```
/// use lgwks_deps::catalog::{CatalogError, read, render_json};
/// let catalog = read(std::path::Path::new("../.."))?;
/// assert!(render_json(&catalog).starts_with("{\"capabilities\":[{"));
/// # Ok::<(), CatalogError>(())
/// ```
#[must_use]
pub fn render_json(catalog: &Catalog) -> String {
    let mut out = String::from("{\"capabilities\":[");
    for (index, row) in catalog.rows.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":\"");
        out.push_str(&escaped(&row.name));
        out.push_str("\",\"path\":");
        match row.path {
            Some(ref path) => {
                out.push('"');
                out.push_str(&escaped(path));
                out.push('"');
            }
            None => out.push_str("null"),
        }
        out.push_str(",\"file\":\"");
        out.push_str(&escaped(&row.file));
        out.push_str("\",\"crate\":\"");
        out.push_str(&escaped(&row.krate));
        out.push_str("\",\"feature\":\"");
        out.push_str(&escaped(&row.feature));
        out.push_str("\",\"default\":\"");
        out.push_str(if row.default_on { "on" } else { "off" });
        if let Some(reason) = row.reason() {
            out.push_str("\",\"reason\":\"");
            out.push_str(&escaped(reason));
        }
        out.push_str("\",\"words\":");
        json_strings(&mut out, &row.words);
        out.push_str(",\"replaces\":");
        json_strings(&mut out, &row.replaces);
        out.push('}');
    }
    out.push_str("]}\n");
    out
}
