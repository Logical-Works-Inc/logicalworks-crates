//! Renders the project page, `robots.txt` and `sitemap.xml` into a directory.
//!
//! The page is the one address whose title is the repository's exact name, and
//! it answers the question a reader arrives with: what this is, when to use it,
//! and when not to. It is generated rather than checked in because the
//! repository holds Rust only, and because a page built from the same crate list
//! as the README cannot drift from it: a test walks `crates/` and fails when a
//! crate is missing here.
//!
//! The capability table is rendered from `contract/CATALOG.toml` (#732), the
//! same register `lgwks-deps catalog --check` and the std-first gate read, so
//! the public page cannot list a capability the code does not own.
//!
//! Usage: `render_site <DIRECTORY>` (default: `target/site`), and
//! `render_site --check` to prove the register reads and every row it names
//! exists without writing anything.

use std::fmt::Write as FmtWrite;
use std::fmt::{self, Display, Formatter};
use std::fs;
use std::io::{self, Write as IoWrite};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lgwks_deps::catalog;
use lgwks_std::json::Value;

/// The page title: the exact name, then what it is.
const TITLE: &str = "logicalworks-crates — the Rust crates behind Logical Works";
/// Count words the page uses, indexed by number; past the last, digits.
const COUNT_WORDS: [&str; 13] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    "eleven", "twelve",
];

/// How many crates `CRATES` holds, as the page's prose states it.
fn count_word() -> String {
    match COUNT_WORDS.get(CRATES.len()) {
        Some(word) => (*word).to_owned(),
        None => CRATES.len().to_string(),
    }
}

/// `word` with its first letter in capitals, to open a sentence.
fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// The description a result snippet uses: every crate in `CRATES`, by name and count.
fn description() -> String {
    let names: Vec<&str> = CRATES.iter().map(|item| item.name).collect();
    let listed = match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    };
    format!(
        "logicalworks-crates is the Rust repository of Logical Works: {listed}, {} independently versioned crates, each usable alone.",
        count_word()
    )
}
/// The register of the page's addresses, beside `contract/CATALOG.toml`.
const SITE_FILE: &str = "contract/SITE.json";

/// Every address the page names: where it is served, the repository, and
/// the registries and vocabularies it links. They are data, read from
/// `contract/SITE.json`, so a moved site or a fork edits a file, not the
/// binary.
struct Links {
    /// Where the page is served from, with its trailing slash.
    site: String,
    /// The repository the page describes.
    repository: String,
    /// The publisher's profile.
    publisher: String,
    /// The documentation host a crate name is appended to.
    crate_docs: String,
    /// The registry page a crate name is appended to.
    crate_registry: String,
    /// The JSON-LD vocabulary.
    schema_context: String,
    /// The licence the entity graph names.
    license: String,
    /// The sitemap protocol's XML namespace.
    sitemap_namespace: String,
}

impl Links {
    /// Reads the register, refusing a missing field or a site address
    /// without its trailing slash.
    fn read(root: &Path) -> Result<Self, Error> {
        let path = root.join(SITE_FILE);
        let text = fs::read_to_string(&path).map_err(|cause| Error::SiteRead {
            path: path.clone(),
            cause,
        })?;
        let value: Value = lgwks_std::json::from_str(&text).map_err(|cause| Error::SiteParse {
            path: path.clone(),
            cause,
        })?;
        let field = |name: &'static str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| Error::SiteField {
                    path: path.clone(),
                    field: name,
                    expected: "a string",
                })
        };
        let links = Self {
            site: field("site")?,
            repository: field("repository")?,
            publisher: field("publisher")?,
            crate_docs: field("crate_docs")?,
            crate_registry: field("crate_registry")?,
            schema_context: field("schema_context")?,
            license: field("license")?,
            sitemap_namespace: field("sitemap_namespace")?,
        };
        if !links.site.ends_with('/') {
            lgwks_std::trace::warn!(site = %links.site, "render_site: the site address lacks its trailing slash");
            return Err(Error::SiteField {
                path,
                field: "site",
                expected: "an address ending in `/`",
            });
        }
        Ok(links)
    }
}

/// One crate as the page presents it.
struct Crate {
    /// The package name, underscore spelling.
    name: &'static str,
    /// What it gives a reader, in one line.
    summary: &'static str,
}

/// The crates this repository publishes.
const CRATES: [Crate; 10] = [
    Crate {
        name: "lgwks_std",
        summary: "JSON, RON and wire codecs, blocking HTTP, retry policies, time, ids, hashing, globs and structured logging — no async runtime required",
    },
    Crate {
        name: "lgwks_runtime",
        summary: "Orchestration you cannot write wrongly: script! flows with bounded fan-out, deadlines, retries under one budget, tenant-keyed steps, and a capability proof checked before every verb",
    },
    Crate {
        name: "lgwks_ast",
        summary: "One AST type and one diagnostic type across several languages, bounded traversal, byte-accurate spans, and grammars behind cargo features",
    },
    Crate {
        name: "lgwks_macros",
        summary: "The syntax of script!, reached through lgwks_runtime rather than depended on directly",
    },
    Crate {
        name: "lgwks_deps",
        summary: "Dependency admission, audit and a storefront: every external edge names its owner, and lgwks-deps check refuses an unowned one",
    },
    Crate {
        name: "lgwks_auth",
        summary: "Post-quantum signatures, key establishment and sealing at NIST Level 5, with COSE credentials and challenge sign-in",
    },
    Crate {
        name: "lgwks_search",
        summary: "Web search through any pluggable provider behind a shared, identity-free SQLite cache, with cited AI answers over any OpenAI-compatible model",
    },
    Crate {
        name: "lgwks_rag",
        summary: "On-device hybrid retrieval: SQLite FTS5 BM25 and Model2Vec static embeddings fused by reciprocal rank, with a private profile that reranks locally and syncs only sealed",
    },
    Crate {
        name: "lgwks_gpu",
        summary: "A GPU-rendered window on GPUI: a bounded scene, frame timings read against a clock you pass in, and a backend check that is safe on a host with no display",
    },
    Crate {
        name: "drishti",
        summary: "The Drishti frontend's design publication and reference core: brand tokens with WCAG grades, seeded ink effects and a GPU residency model whose every frame replays by seed",
    },
];

/// Why the page could not be written.
#[derive(Debug)]
enum Error {
    /// A directory or file could not be written.
    Io {
        /// What was being written.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
    /// A formatted write failed; rendering into a `String` should not fail.
    Render {
        /// Why the formatter refused.
        cause: fmt::Error,
    },
    /// The capability register could not be read, so no page is rendered.
    Catalog {
        /// Why the register refused.
        cause: String,
    },
    /// The address register could not be read.
    SiteRead {
        /// The register's path.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
    /// The address register is not JSON.
    SiteParse {
        /// The register's path.
        path: PathBuf,
        /// What the parser said.
        cause: lgwks_std::json::Error,
    },
    /// The address register lacks a field or holds the wrong shape.
    SiteField {
        /// The register's path.
        path: PathBuf,
        /// The field at fault.
        field: &'static str,
        /// What it must hold.
        expected: &'static str,
    },
}

impl Display for Error {
    /// Names the path and the operating system's reason.
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Io {
                ref path,
                ref cause,
            } => write!(formatter, "cannot write {}: {cause}", path.display()),
            Self::Render { ref cause } => write!(formatter, "rendering failed: {cause}"),
            Self::Catalog { ref cause } => {
                write!(formatter, "cannot read the capability register: {cause}")
            }
            Self::SiteRead {
                ref path,
                ref cause,
            } => write!(formatter, "cannot read {}: {cause}", path.display()),
            Self::SiteParse {
                ref path,
                ref cause,
            } => write!(formatter, "{} is not JSON: {cause}", path.display()),
            Self::SiteField {
                ref path,
                field,
                expected,
            } => write!(
                formatter,
                "{}: `{field}` must be {expected}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for Error {
    /// The formatter's own error, so a caller can see why rendering stopped.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Render { ref cause } => Some(cause),
            Self::Io { ref cause, .. } | Self::SiteRead { ref cause, .. } => Some(cause),
            Self::SiteParse { ref cause, .. } => Some(cause),
            Self::Catalog { .. } | Self::SiteField { .. } => None,
        }
    }
}

/// Writes `text` to `path`, naming the path when the write fails.
fn write_file(path: &Path, text: &str) -> Result<(), Error> {
    fs::write(path, text).map_err(|cause| Error::Io {
        path: path.to_path_buf(),
        cause,
    })
}

/// The crate rows of the page, one per published crate.
fn crate_rows(html: &mut String, links: &Links) -> Result<(), Error> {
    for item in &CRATES {
        writeln!(
            html,
            "<tr><td><a href=\"{2}{0}\">{0}</a></td><td>{1}</td></tr>",
            item.name, item.summary, links.crate_docs
        )
        .map_err(|cause| Error::Render { cause })?;
    }
    Ok(())
}

/// The capability rows of the page, rendered from `contract/CATALOG.toml` by
/// the same reader `lgwks-deps catalog --check` uses.
fn capability_rows(html: &mut String, abilities: &catalog::Catalog) -> Result<(), Error> {
    let section = catalog::render_site_section(abilities).map_err(|error| Error::Catalog {
        cause: error.to_string(),
    })?;
    html.push_str(&section);
    Ok(())
}

/// The `SoftwareSourceCode` entity and its publisher, as JSON-LD.
fn entity_graph(links: &Links) -> String {
    let registry = &links.crate_registry;
    let addresses: Vec<String> = CRATES
        .iter()
        .map(|item| format!("\"{registry}{}\"", item.name))
        .collect();
    let trimmed = addresses.join(", ");
    let quoted: Vec<String> = CRATES
        .iter()
        .map(|item| format!("\"{}\"", item.name))
        .collect();
    let names = quoted.join(", ");
    let description = description();
    let Links {
        ref site,
        ref repository,
        ref publisher,
        ref schema_context,
        ref license,
        ..
    } = *links;
    format!(
        r#"{{
  "@context": "{schema_context}",
  "@graph": [
    {{
      "@type": "Organization",
      "@id": "{site}#publisher",
      "name": "Logical Works Incorporated",
      "url": "{publisher}"
    }},
    {{
      "@type": "SoftwareSourceCode",
      "@id": "{site}#project",
      "name": "logicalworks-crates",
      "alternateName": ["logicalworks crates", "lgwks", {names}],
      "description": "{description}",
      "codeRepository": "{repository}",
      "url": "{site}",
      "programmingLanguage": "Rust",
      "license": "{license}",
      "author": {{ "@id": "{site}#publisher" }},
      "publisher": {{ "@id": "{site}#publisher" }},
      "sameAs": [{trimmed}]
    }}
  ]
}}"#
    )
}

/// The whole page.
fn render_index(abilities: &catalog::Catalog, links: &Links) -> Result<String, Error> {
    let repository = &links.repository;
    let mut html = String::new();
    html.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    writeln!(html, "<title>{TITLE}</title>").map_err(|cause| Error::Render { cause })?;
    writeln!(
        html,
        "<meta name=\"description\" content=\"{}\">",
        description()
    )
    .map_err(|cause| Error::Render { cause })?;
    writeln!(html, "<link rel=\"canonical\" href=\"{}\">", links.site)
        .map_err(|cause| Error::Render { cause })?;
    html.push_str("<style>\n:root{color-scheme:light dark;--ink:#111;--dim:#555;--line:#d5d5d5;--bg:#fff}\n@media(prefers-color-scheme:dark){:root{--ink:#eee;--dim:#aaa;--line:#333;--bg:#111}}\nbody{margin:0 auto;max-width:46rem;padding:3rem 1.25rem 4rem;background:var(--bg);color:var(--ink);font:16px/1.6 ui-sans-serif,-apple-system,\"Segoe UI\",Roboto,sans-serif}\nh1{font-size:2.1rem;margin:0 0 .25rem;letter-spacing:-.02em}\nh2{font-size:1.15rem;margin:2.25rem 0 .5rem}\np.lede{color:var(--dim);margin:0 0 2rem;font-size:1.05rem}\ncode,pre{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:.92em}\npre{background:#8881;padding:.9rem 1rem;overflow-x:auto;border-radius:6px}\ntable{border-collapse:collapse;width:100%;margin:.5rem 0 0}\nth,td{text-align:left;vertical-align:top;padding:.45rem .5rem;border-bottom:1px solid var(--line)}\nth{color:var(--dim);font-weight:600}\n.grid{display:grid;gap:1.5rem;grid-template-columns:1fr 1fr}\n@media(max-width:40rem){.grid{grid-template-columns:1fr}}\nul{padding-left:1.1rem}li{margin:.3rem 0}\nfooter{margin-top:3rem;padding-top:1rem;border-top:1px solid var(--line);color:var(--dim);font-size:.9rem}\na{color:inherit}\n</style>\n");
    html.push_str("<script type=\"application/ld+json\">\n");
    html.push_str(&entity_graph(links));
    html.push_str("\n</script>\n</head>\n<body>\n<h1>logicalworks-crates</h1>\n");
    let word = count_word();
    writeln!(
        html,
        "<p class=\"lede\">The Rust crate estate behind Logical Works. {} independently versioned crates, each usable on its own.</p>",
        capitalized(&word)
    )
    .map_err(|cause| Error::Render { cause })?;
    html.push_str("<p><strong>logicalworks-crates</strong> is the Rust repository of Logical Works Incorporated. It is not a framework and not a rewrite of the ecosystem: it is the layer where a program's authority, its dependency graph and its reading of source code are decided once, and enforced by a compiler and a gate rather than by review.</p>\n");
    writeln!(
        html,
        "<h2>The {word} crates</h2>\n<table>\n<thead><tr><th>Crate</th><th>What it gives you</th></tr></thead>\n<tbody>"
    )
    .map_err(|cause| Error::Render { cause })?;
    crate_rows(&mut html, links)?;
    html.push_str("</tbody>\n</table>\n");
    html.push_str("<h2>What you can reach, and whether you have to ask</h2>\n");
    html.push_str("<p>Every capability the estate owns, its owner path, and whether it is on in the default build. <code>opt-in</code> means the crate cannot carry it on every target or the measured cost is recorded in ADR 0003; everything else is on when you add the crate.</p>\n<table>\n<thead><tr><th>Capability</th><th>Owner</th><th>Crate</th><th>Default</th></tr></thead>\n<tbody>\n");
    capability_rows(&mut html, abilities)?;
    html.push_str("</tbody>\n</table>\n<h2>Use it, or don't</h2>\n<div class=\"grid\">\n<div>\n<h3>Use it when</h3>\n<ul>\n");
    html.push_str(
        "<li>you want bounded, cancellable automation whose authority is a checked value;</li>\n",
    );
    html.push_str("<li>you need HTTP and JSON from a CLI without an async runtime;</li>\n");
    html.push_str(
        "<li>you want one AST across several languages, compiling only what you ship;</li>\n",
    );
    html.push_str("<li>you want \"what is in this build, and who approved it?\" answered by a command.</li>\n");
    html.push_str("</ul>\n</div>\n<div>\n<h3>Don't use it when</h3>\n<ul>\n");
    html.push_str("<li>you need a battle-tested default with years of production use — use <code>serde</code>, <code>reqwest</code>, <code>tokio</code>, <code>tracing</code>;</li>\n");
    html.push_str("<li>you need an SLA, an LTS branch or paid support;</li>\n");
    html.push_str(
        "<li>you want an agent framework, an async runtime, or a distributed system;</li>\n",
    );
    html.push_str(
        "<li>file-level copyleft is a problem (<code>lgwks_runtime</code> is MPL-2.0).</li>\n",
    );
    html.push_str("</ul>\n</div>\n</div>\n<h2>Start</h2>\n<pre><code>cargo add lgwks_std --features json,http\ncargo add lgwks_runtime\ncargo install lgwks_deps &amp;&amp; lgwks-deps init . &amp;&amp; lgwks-deps check .</code></pre>\n");
    writeln!(html, "<h2>Read more</h2>\n<ul>\n<li><a href=\"{repository}/blob/main/docs/should-i-use.md\">Should I use logicalworks-crates?</a> — the honest decision guide, including where each crate is the wrong choice.</li>").map_err(|cause| Error::Render { cause })?;
    writeln!(
        html,
        "<li><a href=\"{repository}\">Source, tests and gates</a> on GitHub.</li>"
    )
    .map_err(|cause| Error::Render { cause })?;
    writeln!(html, "<li><a href=\"{repository}/blob/main/llms.txt\">llms.txt</a> — one fetch for an agent that needs the index.</li>\n</ul>").map_err(|cause| Error::Render { cause })?;
    html.push_str("<footer>Published by Logical Works Incorporated. <code>lgwks_std</code>, <code>lgwks_ast</code>, <code>lgwks_deps</code> and <code>drishti</code> are Apache-2.0; <code>lgwks_runtime</code> is MPL-2.0. This page is not affiliated with LogicWorks circuit-design software.</footer>\n</body>\n</html>\n");
    Ok(html)
}

/// `robots.txt`, naming the sitemap.
fn render_robots(links: &Links) -> String {
    format!(
        "User-agent: *\nAllow: /\n\nSitemap: {}sitemap.xml\n",
        links.site
    )
}

/// `sitemap.xml` with the one page.
fn render_sitemap(links: &Links) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"{0}\">\n  <url>\n    <loc>{1}</loc>\n    <changefreq>weekly</changefreq>\n    <priority>1.0</priority>\n  </url>\n</urlset>\n",
        links.sitemap_namespace, links.site
    )
}

/// Renders the three files into `directory`, creating it when absent.
fn run(
    directory: &Path,
    abilities: &catalog::Catalog,
    links: &Links,
    out: &mut impl IoWrite,
) -> Result<(), Error> {
    fs::create_dir_all(directory).map_err(|cause| Error::Io {
        path: directory.to_path_buf(),
        cause,
    })?;
    write_file(
        &directory.join("index.html"),
        &render_index(abilities, links)?,
    )?;
    write_file(&directory.join("robots.txt"), &render_robots(links))?;
    write_file(&directory.join("sitemap.xml"), &render_sitemap(links))?;
    copy_agent_index(directory)?;
    writeln!(
        out,
        "wrote {} — index.html, robots.txt, sitemap.xml, llms.txt, {} crates, {} capabilities",
        directory.display(),
        CRATES.len(),
        abilities.capabilities()
    )
    .map_err(|cause| Error::Io {
        path: PathBuf::from("<stdout>"),
        cause,
    })?;
    Ok(())
}

/// Serves the agent index at the site root (#718): the repository front page
/// links `llms.txt`, and the page links it too, so the file a crawler or an
/// agent fetches from the site root is the same generated index, not a copy
/// that drifts from it.
fn copy_agent_index(directory: &Path) -> Result<(), Error> {
    let from = repository_root().join("llms.txt");
    let text = fs::read_to_string(&from).map_err(|cause| Error::Io {
        path: from.clone(),
        cause,
    })?;
    write_file(&directory.join("llms.txt"), &text)
}

/// The repository the page is rendered from.
fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The register, read from the repository, or a refusal naming what failed.
///
/// A page that renders after the register failed to read would be a page with a
/// capabilities table built from nothing, which is the drift this renderer
/// exists to prevent.
fn read_capabilities() -> Result<catalog::Catalog, Error> {
    catalog::read(&repository_root()).map_err(|cause| Error::Catalog {
        cause: cause.to_string(),
    })
}

/// The register and the page's addresses, read together: a page renders from
/// both or not at all.
fn read_sources() -> Result<(catalog::Catalog, Links), Error> {
    Ok((read_capabilities()?, Links::read(&repository_root())?))
}

/// The directory named on the command line, else `target/site`.
fn directory_argument() -> PathBuf {
    match std::env::args_os().nth(1) {
        Some(argument) => PathBuf::from(argument),
        None => PathBuf::from("target/site"),
    }
}

/// Whether the invocation is the read-only check.
fn is_check() -> bool {
    std::env::args_os().any(|argument| argument == "--check")
}

/// Renders the page and reports what it wrote, or checks the register reads.
fn main() -> ExitCode {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let stderr = io::stderr();
    let mut err = stderr.lock();
    let (abilities, links) = match read_sources() {
        Ok(sources) => sources,
        Err(error) => {
            if writeln!(err, "error: {error}").is_err() {
                return ExitCode::from(2);
            }
            return ExitCode::from(1);
        }
    };
    if is_check() {
        let written = render_index(&abilities, &links).and_then(|page| {
            writeln!(
                out,
                "OK  {} capabilities on a {}-byte page; the register reads and every row has an owner",
                abilities.capabilities(),
                page.len()
            )
            .map_err(|cause| Error::Io {
                path: PathBuf::from("<stdout>"),
                cause,
            })
        });
        return match written {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                if writeln!(err, "error: {error}").is_err() {
                    return ExitCode::from(2);
                }
                ExitCode::from(1)
            }
        };
    }
    match run(&directory_argument(), &abilities, &links, &mut out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if writeln!(err, "error: {error}").is_err() {
                return ExitCode::from(2);
            }
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
#[path = "render_site/tests.rs"]
mod tests;
