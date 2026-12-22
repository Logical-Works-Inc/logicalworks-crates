//! Simulations of the engine a setting chooses (ADR 0126): its settings, and
//! tenants sharing one Qdrant collection, each in its own shard, through the
//! real HTTP path on a loopback Qdrant double.

mod common;
#[path = "common/word_hash.rs"]
mod word_hash;

use std::collections::{BTreeMap, BTreeSet};

use common::qdrant::Shape;
use common::{io, scratch};
use lgwks_rag::{Doc, ENGINE_KEY_VAR, ENGINE_VAR, Engine, Hit, Index, RagError};
use word_hash::{WordHash, open};

/// One draw of a seeded SplitMix64 stream (Steele, Lea and Flood, OOPSLA 2014).
fn draw(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut mixed = *state;
    mixed = (mixed ^ mixed.wrapping_shr(30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed = (mixed ^ mixed.wrapping_shr(27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    mixed ^ mixed.wrapping_shr(31)
}

/// An index for `tenant` on `dir`'s Qdrant double, with its own device file.
fn tenant_index(dir: &common::Scratch, tenant: &str) -> Result<Index<WordHash>, RagError> {
    Index::open(
        &dir.join(format!("{tenant}.sqlite")),
        Engine::qdrant(dir.qdrant.url(), None, tenant)?,
        WordHash::named("wordhash-v1"),
    )
}

/// Two tenants share one Qdrant collection, each in its own shard. Under 24
/// seeds of adds, replaces and removes, every word query returns exactly the
/// documents of the model that hold the word, never another tenant's, and a
/// second device of the same tenant sees the same set (ADR 0126).
#[test]
fn sim_qdrant_engine_round_trips_a_tenant() -> Result<(), RagError> {
    const WORDS: [&str; 6] = ["amber", "basalt", "cedar", "delta", "ember", "fjord"];
    let dir = scratch("qdrant-tenants")?;
    // Tenant `t` holds every word: no other tenant's query may ever see it.
    open(&dir)?.add(&Doc::new("bystander", "", &WORDS.join(" ")))?;
    for seed in 0_u64..24 {
        let mut state = seed;
        let (tenant_a, tenant_b) = (format!("a{seed}"), format!("b{seed}"));
        let (index_a, index_b) = (
            tenant_index(&dir, &tenant_a)?,
            tenant_index(&dir, &tenant_b)?,
        );
        let (mut model_a, mut model_b) = (BTreeMap::new(), BTreeMap::new());
        for _step in 0..40 {
            let (index, model) = if draw(&mut state).rem_euclid(2) == 1 {
                (&index_b, &mut model_b)
            } else {
                (&index_a, &mut model_a)
            };
            let doc = format!("d{}", draw(&mut state).rem_euclid(8));
            if draw(&mut state).rem_euclid(4) == 0 {
                let was = model.remove(&doc).is_some();
                assert_eq!(index.remove(&doc)?, was, "seed {seed}: remove {doc}");
                continue;
            }
            let mut text: Vec<&str> = WORDS
                .iter()
                .filter(|_word| draw(&mut state).rem_euclid(3) == 0)
                .copied()
                .collect();
            // A document always holds a word, so it always stores a passage.
            if text.is_empty() {
                text.push("fjord");
            }
            let text = text.join(" ");
            let same = model.get(&doc) == Some(&text);
            let stored = index.add(&Doc::new(&doc, "", &text))?;
            assert_eq!(stored == 0, same, "seed {seed}: add {doc} {text:?}");
            model.insert(doc, text);
        }
        let sides = [
            (&tenant_a, &index_a, &model_a),
            (&tenant_b, &index_b, &model_b),
        ];
        for (tenant, index, model) in sides {
            let device = tenant_index(&dir, tenant)?;
            for word in WORDS {
                let want: BTreeSet<&str> = model
                    .iter()
                    .filter(|&(_doc, text)| text.split(' ').any(|held| held == word))
                    .map(|(doc, _text)| doc.as_str())
                    .collect();
                for reader in [index, &device] {
                    let hits = reader.search(word, 100)?;
                    let got: BTreeSet<&str> = hits.iter().map(Hit::doc_id).collect();
                    assert_eq!(got, want, "seed {seed} tenant {tenant}: {word}");
                }
            }
        }
    }
    Ok(())
}

/// The engine setting refuses what would send a tenant's text in the clear,
/// name a shard ambiguously, or print a key (ADR 0126).
#[test]
fn engine_settings_refuse_plain_http_bad_tenants_and_bad_key_names() {
    let refused = |url: &str, key: Option<&str>, tenant: &str| {
        matches!(
            Engine::qdrant(url, key, tenant),
            Err(RagError::Input { .. })
        )
    };
    assert!(refused("ftp://127.0.0.1", None, "t"), "another scheme");
    assert!(
        refused("https://user:pw@qdrant.example", None, "t"),
        "credentials in the URL"
    );
    assert!(refused("https://qdrant.example/?a=b", None, "t"), "a query");
    assert!(refused("https://", None, "t"), "no host");
    assert!(
        refused("https://qdrant.example:x", None, "t"),
        "a port of letters"
    );
    assert!(
        refused("https://qdrant.example", None, ""),
        "an empty tenant"
    );
    assert!(
        refused("https://qdrant.example", None, "a b"),
        "a space in a tenant"
    );
    assert!(
        refused("https://qdrant.example", None, &"t".repeat(65)),
        "65 bytes"
    );
    assert!(
        refused("https://qdrant.example", Some("lower"), "t"),
        "a lower-case key name"
    );
    let unset = Engine::qdrant(
        "https://qdrant.example",
        Some("LGWKS_RAG_SIM_KEY_NEVER_SET"),
        "t",
    );
    assert!(
        matches!(unset, Err(ref error) if error.to_string().contains("LGWKS_RAG_SIM_KEY_NEVER_SET")),
        "an unset key names its variable: {unset:?}"
    );
    let fits = Engine::qdrant("https://qdrant.example", None, &"t".repeat(64));
    assert!(fits.is_ok(), "64 bytes is the tenant bound: {fits:?}");
}

/// Plain http reaches only loopback: of a family of hosts that look like it,
/// spell it another way, or wrap it, only the three exact loopback names pass,
/// in any case, with no port or a port of digits (risk review of PR 1334,
/// finding 7; RFC 3986 section 3.2 for the authority grammar).
#[test]
fn plain_http_passes_only_the_three_loopback_hosts() {
    let loopback = ["127.0.0.1", "localhost", "[::1]"];
    let hosts = [
        "127.0.0.1",
        "localhost",
        "[::1]",
        "LOCALHOST",
        "127.0.0.2",
        "127.1",
        "0x7f.0.0.1",
        "2130706433",
        "[::ffff:127.0.0.1]",
        "[0:0:0:0:0:0:0:1]",
        "[fe80::1%25en0]",
        "localhost.",
        "localhost.example",
        "127.0.0.1.nip.io",
        "%6Cocalhost",
        "[::1].example",
        "qdrant.example",
    ];
    for host in hosts {
        for port in ["", ":6333", ":", ":x6333"] {
            let url = format!("http://{host}{port}/");
            let passes = loopback.contains(&host.to_ascii_lowercase().as_str())
                && (port.is_empty() || port == ":6333");
            assert_eq!(
                Engine::qdrant(&url, None, "t").is_ok(),
                passes,
                "{url} passes only when it is loopback with a port of digits"
            );
        }
    }
}

/// Set a fault on `dir`'s Qdrant double: answer `status`, on every path or
/// only those holding `only`.
fn fault(
    dir: &common::Scratch,
    status: Option<&'static str>,
    only: Option<&'static str>,
) -> Result<(), RagError> {
    let mut faults = dir
        .qdrant
        .faults
        .lock()
        .map_err(|poisoned| RagError::Store {
            cause: poisoned.to_string(),
        })?;
    faults.status = status;
    faults.only = only;
    Ok(())
}

/// A refusal from Qdrant reaches the caller as a store error, and a replace
/// cut between its upsert and its delete is finished by the retry, never
/// skipped as unchanged (risk review of PR 1334, findings 2 and 4).
#[test]
fn engine_refusals_reach_the_caller_and_a_cut_replace_is_finished() -> Result<(), RagError> {
    let unavailable = Some("503 Service Unavailable");
    let dir = scratch("faults")?;
    let index = open(&dir)?;
    index.add(&Doc::new("trip", "Trip", "amber"))?;
    fault(&dir, unavailable, Some("/points/delete"))?;
    let cut = index.add(&Doc::new("trip", "Trip", "basalt"));
    assert!(matches!(cut, Err(RagError::Store { .. })), "{cut:?}");
    fault(&dir, None, None)?;
    assert!(
        index.add(&Doc::new("trip", "Trip", "basalt"))? > 0,
        "two versions are never unchanged: the retry writes"
    );
    assert!(
        index.search("amber", 5)?.is_empty(),
        "the old version is gone"
    );
    assert_eq!(index.search("basalt", 5)?.len(), 1, "the new one is whole");
    fault(&dir, unavailable, None)?;
    let add = index.add(&Doc::new("next", "", "cedar"));
    let search = index.search("basalt", 5);
    let reopen = open(&dir);
    fault(&dir, None, None)?;
    assert!(matches!(add, Err(RagError::Store { .. })), "{add:?}");
    assert!(matches!(search, Err(RagError::Store { .. })), "{search:?}");
    assert!(matches!(reopen, Err(RagError::Store { .. })), "{reopen:?}");
    Ok(())
}

/// Set how the double's points routes answer.
fn shape(dir: &common::Scratch, shape: Shape) -> Result<(), RagError> {
    dir.qdrant
        .faults
        .lock()
        .map_err(|poisoned| RagError::Store {
            cause: poisoned.to_string(),
        })?
        .shape = shape;
    Ok(())
}

/// A document of several passages, opening on `word`.
fn long(word: &str) -> Doc {
    let filler: Vec<String> = (0..600).map(|number| format!("f{number}")).collect();
    Doc::new("long", "Long", &format!("{word} {}", filler.join(" ")))
}

/// A server that pages a scroll below the asked limit still has every
/// passage read: the unchanged check and the limit count them all. A scroll
/// that never ends is refused, never followed forever (risk review of PR 1334,
/// round 2, finding 3).
#[test]
fn a_paged_scroll_reads_every_passage_and_an_endless_one_is_refused() -> Result<(), RagError> {
    let dir = scratch("paging")?;
    let first = open(&dir)?.add(&long("amber"))?;
    assert!(first > 1, "the document spans {first} passages");
    let index = open(&dir)?.max_passages(first);
    let paged = Shape {
        page_cap: Some(1),
        ..Shape::default()
    };
    shape(&dir, paged)?;
    assert_eq!(index.add(&long("amber"))?, 0, "unchanged across pages");
    assert_eq!(
        index.add(&long("cedar"))?,
        first,
        "every old passage is counted and replaced, so the limit holds"
    );
    let endless = Shape {
        endless_scroll: true,
        ..Shape::default()
    };
    shape(&dir, endless)?;
    let refused = index.add(&long("amber"));
    shape(&dir, Shape::default())?;
    assert!(
        matches!(refused, Err(RagError::Store { .. })),
        "{refused:?}"
    );
    Ok(())
}

/// An upsert the server cuts after its first point leaves one passage of the
/// version; the retry sees a short version, not a finished one, and writes it
/// whole (risk review of PR 1334, round 2, finding 4).
#[test]
fn an_upsert_cut_after_its_first_point_is_written_whole_by_the_retry() -> Result<(), RagError> {
    let dir = scratch("cut-upsert")?;
    let index = open(&dir)?;
    let cut_upsert = Shape {
        cut_upsert: true,
        ..Shape::default()
    };
    shape(&dir, cut_upsert)?;
    let cut = index.add(&long("amber"));
    shape(&dir, Shape::default())?;
    assert!(matches!(cut, Err(RagError::Store { .. })), "{cut:?}");
    let written = index.add(&long("amber"))?;
    assert!(written > 1, "the retry writes all {written} passages");
    assert_eq!(index.add(&long("amber"))?, 0, "and then it is finished");
    Ok(())
}

/// A remove deletes under the device file's write lock, the lock an add holds
/// across its batches, so it never lands between them and leaves half a
/// document (risk review of PR 1334, round 7, finding 1).
#[test]
fn a_remove_deletes_under_the_device_files_write_lock() -> Result<(), RagError> {
    let dir = scratch("remove-lock")?;
    let index = open(&dir)?;
    index.add(&Doc::new("keys", "Keys", "amber"))?;
    let probe = |device: Option<std::path::PathBuf>| -> Result<Vec<bool>, RagError> {
        let mut faults = dir
            .qdrant
            .faults
            .lock()
            .map_err(|poisoned| RagError::Store {
                cause: poisoned.to_string(),
            })?;
        faults.lock_probe = device;
        Ok(std::mem::take(&mut faults.locked))
    };
    probe(Some(dir.join("me.sqlite")))?;
    let removed = index.remove("keys")?;
    let locked = probe(None)?;
    assert!(removed, "the document was held");
    assert_eq!(locked, [true], "its delete ran under the write lock");
    Ok(())
}

/// Two openers race: the late one is told the collection and the shard are
/// absent, its creates are refused because the first made them, and it takes
/// what exists rather than failing (risk review of PR 1334, finding 4).
#[test]
fn an_opener_racing_another_takes_the_collection_and_shard_it_made() -> Result<(), RagError> {
    let dir = scratch("race")?;
    open(&dir)?.add(&Doc::new("keys", "Keys", "amber"))?;
    {
        let mut faults = dir
            .qdrant
            .faults
            .lock()
            .map_err(|poisoned| RagError::Store {
                cause: poisoned.to_string(),
            })?;
        faults.hide_collection = true;
        faults.hide_shard = true;
    }
    let late = open(&dir)?;
    let hidden = dir
        .qdrant
        .faults
        .lock()
        .map(|faults| (faults.hide_collection, faults.hide_shard))
        .map_err(|poisoned| RagError::Store {
            cause: poisoned.to_string(),
        })?;
    assert_eq!(hidden, (false, false), "both checks answered absent");
    assert_eq!(late.search("amber", 5)?.len(), 1, "and it reads the tenant");
    Ok(())
}

/// Set only in the child runs of the tests below: `settings`, or the
/// directory a keyed child indexes in.
const CHILD: &str = "LGWKS_RAG_SIM_ENGINE_CHILD";

/// The child: what `Engine::from_env` makes of the settings its parent set,
/// or a whole add and search through it, as one `engine:` line on stdout.
/// Outside a parent run it has nothing to read.
#[test]
fn child_engine_from_env() -> Result<(), RagError> {
    use std::io::Write;
    let Some(mode) = std::env::var_os(CHILD) else {
        return Ok(());
    };
    let mut out = std::io::stdout().lock();
    let said = match (mode.to_str(), Engine::from_env("alice")) {
        (_, Err(error)) => writeln!(out, "engine: refused {error}"),
        (Some("settings"), Ok(engine)) => {
            writeln!(out, "engine: ok {} {engine:?}", engine.tenant())
        }
        (_, Ok(engine)) => {
            let dir = std::path::PathBuf::from(&mode);
            let index = Index::open(
                &dir.join("child.sqlite"),
                engine,
                WordHash::named("wordhash-v1"),
            )?;
            let stored = index.add(&Doc::new("k", "Keys", "amber"))?;
            let found = index.search("amber", 5)?.len();
            writeln!(out, "engine: indexed {stored} found {found} {index:?}")
        }
    };
    said.map_err(io)
}

/// Run this binary's child test with `settings` and the engine variables
/// removed first; its `engine:` report and whole stdout.
fn child(
    mode: &str,
    settings: &[(&str, &str)],
    raw: &[(&str, &std::ffi::OsStr)],
) -> Result<(Option<String>, String), RagError> {
    let mut child = std::process::Command::new(std::env::current_exe().map_err(io)?);
    child
        .args([
            "--exact",
            "child_engine_from_env",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, mode)
        .env_remove(ENGINE_VAR)
        .env_remove(ENGINE_KEY_VAR);
    for &(name, value) in settings {
        child.env(name, value);
    }
    for &(name, value) in raw {
        child.env(name, value);
    }
    let output = child.output().map_err(io)?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "{settings:?}: {stdout}");
    // libtest prints `test child_engine_from_env ... ` on the line the child
    // then writes to, so the `engine:` report may start mid-line.
    let line = stdout
        .lines()
        .find_map(|line| line.find("engine: ").and_then(|at| line.get(at..)))
        .map(str::to_owned);
    Ok((line, stdout))
}

/// `Engine::from_env` reads `LGWKS_RAG_ENGINE` and `LGWKS_RAG_ENGINE_KEY_ENV`
/// and nothing else: unset is refused with the choices, an unknown engine is
/// refused, an empty, blank or header-splitting key is refused, and a key is
/// used but never printed (ADR 0126; risk review of PR 1334, finding 6). Each
/// case runs in a child process, so no test writes this process's environment.
#[test]
fn engine_from_env_reads_only_its_settings() -> Result<(), RagError> {
    let secret = "s3cr3t-never-printed";
    let https = (ENGINE_VAR, "qdrant:https://qdrant.example");
    let keyed = (ENGINE_KEY_VAR, "LGWKS_RAG_SIM_KEY");
    let malformed = "engine: refused key variable LGWKS_RAG_SIM_KEY is empty or malformed";
    let cases: [(&[(&str, &str)], &str); 8] = [
        (
            &[],
            "engine: refused no engine is chosen: set LGWKS_RAG_ENGINE",
        ),
        (
            &[(ENGINE_VAR, "lance:/data")],
            "engine: refused LGWKS_RAG_ENGINE names no engine",
        ),
        (
            &[(ENGINE_VAR, "qdrant:http://127.0.0.1:6333")],
            "engine: ok alice",
        ),
        (
            &[https, keyed, ("LGWKS_RAG_SIM_KEY", secret)],
            "engine: ok alice",
        ),
        (
            &[https, (ENGINE_KEY_VAR, "LGWKS_RAG_SIM_KEY_NEVER_SET")],
            "engine: refused key variable LGWKS_RAG_SIM_KEY_NEVER_SET is not set",
        ),
        (&[https, keyed, ("LGWKS_RAG_SIM_KEY", "")], malformed),
        (&[https, keyed, ("LGWKS_RAG_SIM_KEY", "   ")], malformed),
        (
            &[https, keyed, ("LGWKS_RAG_SIM_KEY", "key\r\nx-injected: 1")],
            malformed,
        ),
    ];
    for (settings, want) in cases {
        let (line, stdout) = child("settings", settings, &[])?;
        // A refusal prints the error's Display, which names its kind before
        // the reason; the reason is what each case pins.
        let reported =
            line.as_deref()
                .is_some_and(|line| match want.strip_prefix("engine: refused ") {
                    Some(reason) => line.starts_with("engine: refused ") && line.contains(reason),
                    None => line.starts_with(want),
                });
        assert!(reported, "{settings:?}: want {want:?}, got {line:?}");
        assert!(!stdout.contains(secret), "the key never prints: {stdout}");
    }
    Ok(())
}

/// A setting that is not UTF-8 is refused by its variable's name, never read
/// as something else (risk review of PR 1334, round 7, finding 6).
#[cfg(unix)]
#[test]
fn engine_settings_that_are_not_utf8_are_refused_by_name() -> Result<(), RagError> {
    use std::os::unix::ffi::OsStrExt;
    let bad = std::ffi::OsStr::from_bytes(b"qdrant:\xff");
    let https = (ENGINE_VAR, "qdrant:https://qdrant.example");
    let keyed = (ENGINE_KEY_VAR, "LGWKS_RAG_SIM_KEY");
    let engine_reason = format!("{ENGINE_VAR} is not UTF-8");
    let key_env_reason = format!("{ENGINE_KEY_VAR} is not UTF-8");
    /// The UTF-8 settings, the one raw setting, and the reason the refusal names.
    type Case<'case> = (
        &'case [(&'case str, &'case str)],
        (&'case str, &'case std::ffi::OsStr),
        &'case str,
    );
    let cases: [Case<'_>; 3] = [
        (&[], (ENGINE_VAR, bad), &engine_reason),
        (&[https], (ENGINE_KEY_VAR, bad), &key_env_reason),
        (
            &[https, keyed],
            ("LGWKS_RAG_SIM_KEY", bad),
            "key variable LGWKS_RAG_SIM_KEY is not UTF-8",
        ),
    ];
    for (settings, raw, reason) in cases {
        let (line, stdout) = child("settings", settings, &[raw])?;
        assert!(
            line.as_deref()
                .is_some_and(|line| line.starts_with("engine: refused ") && line.contains(reason)),
            "{settings:?} {raw:?}: want {reason:?}, got {line:?}: {stdout}"
        );
    }
    Ok(())
}

/// A keyed engine sends its key as the `api-key` header on every call, and
/// never prints it (risk review of PR 1334, finding 5).
#[test]
fn a_keyed_engine_sends_its_key_on_every_call() -> Result<(), RagError> {
    let secret = "s3cr3t-never-printed";
    let dir = scratch("keyed")?;
    let engine = format!("qdrant:{}", dir.qdrant.url());
    let mode = dir.to_str().ok_or_else(|| RagError::Store {
        cause: "the scratch path is not UTF-8".to_owned(),
    })?;
    let (line, stdout) = child(
        mode,
        &[
            (ENGINE_VAR, engine.as_str()),
            (ENGINE_KEY_VAR, "LGWKS_RAG_SIM_KEY"),
            ("LGWKS_RAG_SIM_KEY", secret),
        ],
        &[],
    )?;
    assert!(
        line.as_deref()
            .is_some_and(|line| line.starts_with("engine: indexed 1 found 1")),
        "{stdout}"
    );
    assert!(!stdout.contains(secret), "the key never prints: {stdout}");
    let keys = dir
        .qdrant
        .faults
        .lock()
        .map(|faults| faults.keys.clone())
        .map_err(|poisoned| RagError::Store {
            cause: poisoned.to_string(),
        })?;
    assert!(!keys.is_empty(), "the child called the engine");
    assert!(
        keys.iter().all(|key| key.as_deref() == Some(secret)),
        "every call carried the key: {keys:?}"
    );
    Ok(())
}
