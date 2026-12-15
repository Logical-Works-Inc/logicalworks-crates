//! Simulations of the engine a setting chooses (ADR 0126): its settings, and
//! tenants sharing one Qdrant collection, each in its own shard, through the
//! real HTTP path on a loopback Qdrant double.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{WordHash, io, open, scratch};
use lgwks_rag::{Doc, ENGINE_KEY_VAR, ENGINE_VAR, Engine, Hit, Index, RagError};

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
    assert!(
        refused("http://qdrant.example:6333", None, "t"),
        "plain http off loopback"
    );
    assert!(refused("ftp://127.0.0.1", None, "t"), "another scheme");
    assert!(
        refused("https://user:pw@qdrant.example", None, "t"),
        "credentials in the URL"
    );
    assert!(refused("https://qdrant.example/?a=b", None, "t"), "a query");
    assert!(refused("https://", None, "t"), "no host");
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
    for url in [
        "http://127.0.0.1:6333/",
        "http://localhost:6333",
        "http://[::1]:6333",
    ] {
        assert!(
            Engine::qdrant(url, None, "t").is_ok(),
            "loopback http: {url}"
        );
    }
    let fits = Engine::qdrant("https://qdrant.example", None, &"t".repeat(64));
    assert!(fits.is_ok(), "64 bytes is the tenant bound: {fits:?}");
}

/// Set only in the child runs of `engine_from_env_reads_only_its_settings`.
const CHILD: &str = "LGWKS_RAG_SIM_ENGINE_CHILD";

/// The child: what `Engine::from_env` makes of the settings its parent set,
/// one `engine:` line on stdout. Outside a parent run it has nothing to read.
#[test]
fn child_engine_from_env() -> std::io::Result<()> {
    use std::io::Write;
    if std::env::var_os(CHILD).is_some() {
        let mut out = std::io::stdout().lock();
        match Engine::from_env("alice") {
            Ok(engine) => writeln!(out, "engine: ok {} {engine:?}", engine.tenant())?,
            Err(error) => writeln!(out, "engine: refused {error}")?,
        }
    }
    Ok(())
}

/// `Engine::from_env` reads `LGWKS_RAG_ENGINE` and `LGWKS_RAG_ENGINE_KEY_ENV`
/// and nothing else: unset is refused with the choices, an unknown engine is
/// refused, and a key is used but never printed (ADR 0126). Each case runs in
/// a child process, so no test writes this process's environment.
#[test]
fn engine_from_env_reads_only_its_settings() -> Result<(), RagError> {
    let secret = "s3cr3t-never-printed";
    let cases: [(&[(&str, &str)], &str); 5] = [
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
            &[
                (ENGINE_VAR, "qdrant:https://qdrant.example"),
                (ENGINE_KEY_VAR, "LGWKS_RAG_SIM_KEY"),
                ("LGWKS_RAG_SIM_KEY", secret),
            ],
            "engine: ok alice",
        ),
        (
            &[
                (ENGINE_VAR, "qdrant:https://qdrant.example"),
                (ENGINE_KEY_VAR, "LGWKS_RAG_SIM_KEY_NEVER_SET"),
            ],
            "engine: refused key variable LGWKS_RAG_SIM_KEY_NEVER_SET is not set",
        ),
    ];
    let me = std::env::current_exe().map_err(io)?;
    for (settings, want) in cases {
        let mut child = std::process::Command::new(&me);
        child
            .args([
                "--exact",
                "child_engine_from_env",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env_remove(ENGINE_VAR)
            .env_remove(ENGINE_KEY_VAR);
        for (name, value) in settings {
            child.env(name, value);
        }
        let output = child.output().map_err(io)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.lines().find(|line| line.starts_with("engine: "));
        assert!(output.status.success(), "{settings:?}: {stdout}");
        assert!(
            line.is_some_and(|line| line.starts_with(want)),
            "{settings:?}: want {want:?}, got {line:?}"
        );
        assert!(!stdout.contains(secret), "the key never prints: {stdout}");
    }
    Ok(())
}
