//! Deterministic simulations of what the shared cache does under an outage,
//! many tenants and hostile provider text, driven through the public API.
//!
//! Requirements (ADR 0001, risk review of PR 13): an outage herd pays once
//! per retry window (negative caching, RFC 2308 section 5); one namespace can
//! never spend another's budget; the answer table is bounded like results; a
//! stored hit carries no invisible character a reader or a model could act on
//! (Unicode tag smuggling, Goodside 2024; Trojan Source, CVE-2021-42574).

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use common::{FakeModel, FakeProvider, ManualClock, Rig, hidden_ranges, rig, store};
use lgwks_search::{
    ChatModel, HttpProvider, Policy, Provider, ProviderSpec, Search, SearchError, Source, WebHit,
};

#[test]
fn sim_outage_herd_pays_once_per_retry_window() -> Result<(), SearchError> {
    let Rig {
        held: _held,
        provider,
        clock,
        search,
    } = rig("outage-herd", Policy::default())?;
    provider.down.store(1, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let handles: Vec<_> = std::iter::repeat_with(|| scope.spawn(|| search.web("down query")))
            .take(32)
            .collect();
        for handle in handles {
            let joined = handle.join();
            assert!(
                matches!(joined, Ok(Err(SearchError::Provider { .. }))),
                "every waiter gets the outage: {joined:?}"
            );
        }
    });
    assert_eq!(provider.calls(), 1, "32 misses in an outage, one paid call");
    clock.advance(29);
    assert!(
        matches!(search.web("down query"), Err(SearchError::Provider { .. })),
        "inside the retry window the failure is served again"
    );
    assert_eq!(provider.calls(), 1, "still one paid call at 29 s");
    provider.down.store(0, Ordering::SeqCst);
    clock.advance(1);
    assert_eq!(
        search.web("down query")?.source(),
        Source::Provider,
        "at 30 s the next caller tries the provider again"
    );
    assert_eq!(provider.calls(), 2, "one more call after the window");
    Ok(())
}

#[test]
fn sim_outage_answer_failures_are_not_repaid() -> Result<(), SearchError> {
    let Rig {
        held: _held,
        search,
        ..
    } = rig("outage-answer", Policy::default())?;
    let model = FakeModel::new();
    model.down.store(1, Ordering::SeqCst);
    for _ in 0..3 {
        assert!(
            matches!(
                search.answer(&model, "what is rust"),
                Err(SearchError::Model { .. })
            ),
            "a model outage is a typed error"
        );
    }
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        1,
        "three asks in the retry window, one model call"
    );
    Ok(())
}

#[test]
fn sim_budget_is_per_namespace_and_zero_spends_nothing() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let clock = ManualClock::new();
    let path = store("budget-tenants")?;
    let open = |namespace: &str, budget: u32| {
        Search::open_with_clock(
            &path,
            Arc::clone(&provider),
            Policy::default().namespace(namespace).daily_budget(budget),
            Arc::clone(&clock),
        )
    };
    let en = open("en-CA", 2)?;
    let fr = open("fr-CA", 2)?;
    en.web("one")?;
    en.web("two")?;
    assert!(
        matches!(en.web("three"), Err(SearchError::Budget { limit: 2 })),
        "en-CA spent its own day"
    );
    assert_eq!(
        fr.web("three")?.source(),
        Source::Provider,
        "fr-CA still has its whole budget on the same file"
    );
    let zero = open("zero", 0)?;
    let before = provider.calls();
    assert!(
        matches!(zero.web("four"), Err(SearchError::Budget { limit: 0 })),
        "a zero budget refuses every paid call"
    );
    assert_eq!(provider.calls(), before, "and never reaches the provider");
    Ok(())
}

#[test]
fn sim_answers_are_bounded_like_results() -> Result<(), SearchError> {
    let Rig {
        held: _held,
        search,
        ..
    } = rig("answer-bound", Policy::default().max_entries(1))?;
    let model = FakeModel::new();
    search.answer(&model, "what is rust")?;
    assert_eq!(
        search.answer(&model, "what is rust")?.source(),
        Source::Cache,
        "a repeat is cached"
    );
    search.answer(&model, "what is go")?;
    assert_eq!(
        search.answer(&model, "what is rust")?.source(),
        Source::Provider,
        "with room for one answer, the older one was evicted"
    );
    Ok(())
}

#[test]
fn sim_eviction_never_crosses_namespaces() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let clock = ManualClock::new();
    let path = store("evict-tenants")?;
    let open = |namespace: &str, max: u64| {
        Search::open_with_clock(
            &path,
            Arc::clone(&provider),
            Policy::default().namespace(namespace).max_entries(max),
            Arc::clone(&clock),
        )
    };
    let big = open("big", 100)?;
    let small = open("small", 1)?;
    let model = FakeModel::new();
    for query in ["alpha", "beta", "gamma"] {
        big.web(query)?;
        big.answer(&model, query)?;
    }
    for query in ["one", "two", "three"] {
        small.web(query)?;
        small.answer(&model, query)?;
    }
    let calls = provider.calls();
    let model_calls = model.calls.load(Ordering::SeqCst);
    for query in ["alpha", "beta", "gamma"] {
        assert_eq!(
            big.web(query)?.source(),
            Source::Cache,
            "{query}: a small tenant's bound never evicts another tenant's results"
        );
        assert_eq!(
            big.answer(&model, query)?.source(),
            Source::Cache,
            "{query}: nor its answers"
        );
    }
    assert_eq!(provider.calls(), calls, "no repaid provider call");
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        model_calls,
        "no repaid model call"
    );
    assert_eq!(
        small.web("one")?.source(),
        Source::Provider,
        "the small tenant's own bound still holds"
    );
    Ok(())
}

#[test]
fn sim_flight_table_sheds_idle_keys_at_its_bound() -> Result<(), SearchError> {
    // 65,536 keys is the flight table's bound; one more sheds idle ones.
    let Rig {
        held: _held,
        provider,
        search,
        ..
    } = rig("flight-bound", Policy::default().daily_budget(u32::MAX))?;
    provider.down.store(1, Ordering::SeqCst);
    assert!(
        search.web("first failure").is_err(),
        "an outage, remembered"
    );
    assert!(search.web("first failure").is_err(), "served from memory");
    assert_eq!(provider.calls(), 1, "the memory saved a call");
    for index in 0..65_536_u32 {
        assert!(search.web(&format!("q{index}")).is_err(), "q{index} fails");
    }
    let before = provider.calls();
    assert!(search.web("first failure").is_err(), "still down");
    assert_eq!(
        provider.calls(),
        before.saturating_add(1),
        "past the bound the idle memory was shed, so the provider is tried again"
    );
    Ok(())
}

#[test]
fn sim_hits_carry_no_invisible_character_over_every_codepoint() -> Result<(), SearchError> {
    let ranges = hidden_ranges()?;
    assert_eq!(ranges.len(), 73, "every Unicode data line was read");
    let invisible = |code: u32| {
        ranges
            .iter()
            .any(|&(low, high)| (low..=high).contains(&code))
    };
    for code in 0..=0x10_ffff_u32 {
        let Some(ch) = char::from_u32(code) else {
            continue;
        };
        let hit = WebHit::new(&format!("a{ch}b"), "https://x.example/", &format!("{ch}"))?;
        let dropped = invisible(code) || ch.is_control() || ch.is_whitespace();
        let want = if dropped {
            "a b".to_owned()
        } else {
            format!("a{ch}b")
        };
        assert_eq!(hit.title(), want, "U+{code:04X} in a title");
        assert_eq!(
            hit.snippet().is_empty(),
            dropped,
            "U+{code:04X} alone in a snippet"
        );
        let url = WebHit::new("t", &format!("https://x.example/p{ch}q"), "");
        if dropped {
            assert!(url.is_err(), "U+{code:04X} in a URL is refused");
        } else if let Ok(ref kept) = url {
            assert!(kept.url().is_ascii(), "U+{code:04X} stored as ASCII");
        }
    }
    let encoded = WebHit::new("t", "https://de.wikipedia.org/wiki/Müller", "")?;
    assert_eq!(
        encoded.url(),
        "https://de.wikipedia.org/wiki/M%C3%BCller",
        "a Unicode path is percent-encoded as UTF-8"
    );
    assert!(
        WebHit::new("t", "https://exаmple.com/", "").is_err(),
        "a Unicode host (here a Cyrillic a) is refused as a possible homograph"
    );
    // RFC 3986 section 7.6: userinfo before "@" makes a link read as another
    // host, so a result URL may carry none.
    for spoof in [
        "https://www.paypal.com@evil.example/login",
        "https://user:pw@x.example/",
        "http://@x.example/",
    ] {
        assert!(WebHit::new("t", spoof, "").is_err(), "{spoof} is refused");
    }
    assert!(
        WebHit::new("t", "https://x.example/a@b?c=d@e", "").is_ok(),
        "an @ in the path or query is ordinary"
    );
    assert!(
        WebHit::new("t", &format!("https://x.example/{}", "é".repeat(700)), "").is_err(),
        "the length bound holds after encoding"
    );
    Ok(())
}

#[test]
fn chat_model_accepts_every_loopback_spelling() {
    for base in [
        "http://localhost:9/v1",
        "http://[::1]:9/v1",
        "http://127.0.0.1:9/v1",
    ] {
        assert!(
            ChatModel::new(base, "m", None).is_ok(),
            "{base} is loopback, so plain http is allowed"
        );
    }
    assert!(
        matches!(
            ChatModel::new("http://localhost.example.com/v1", "m", None),
            Err(SearchError::Config { .. })
        ),
        "a name that only starts like localhost is not loopback"
    );
}

#[test]
fn sim_answer_refusals_are_typed_and_never_cached() -> Result<(), SearchError> {
    // No sources: nothing to answer from, so no model call is spent on it.
    let Rig {
        held: _held,
        provider,
        search,
        ..
    } = rig("answer-empty", Policy::default())?;
    let model = FakeModel::new();
    provider.empty.store(1, Ordering::SeqCst);
    assert!(
        matches!(
            search.answer(&model, "what is rust"),
            Err(SearchError::Provider { .. })
        ),
        "no sources, a provider error"
    );
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        1,
        "only the rewrite ran; no answer was written from nothing"
    );
    // A budget of two: the rewrite and the search spend it, the answer cannot.
    let Rig {
        held: _held,
        search,
        ..
    } = rig("answer-budget", Policy::default().daily_budget(2))?;
    let model = FakeModel::new();
    assert!(
        matches!(
            search.answer(&model, "what is rust"),
            Err(SearchError::Budget { limit: 2 })
        ),
        "the answer call is refused when the budget is spent"
    );
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        1,
        "only the rewrite ran"
    );
    // A model that writes no search terms.
    let Rig {
        held: _held,
        provider,
        search,
        ..
    } = rig("answer-blank", Policy::default())?;
    let model = FakeModel::new();
    model.blank.store(1, Ordering::SeqCst);
    assert!(
        matches!(
            search.answer(&model, "what is rust"),
            Err(SearchError::Model { .. })
        ),
        "blank search terms are a model error"
    );
    assert_eq!(provider.calls(), 0, "and never reach the provider");
    Ok(())
}

#[test]
fn spec_refuses_framing_headers_crlf_and_malformed_fields() {
    let spec = |extra: &str| {
        lgwks_search::ProviderSpec::from_json(&format!(
            r#"{{"id":"s","endpoint":"https://api.example.com/q","query_field":"q",
                "results":"/r","title":"t","url":"u"{extra}}}"#
        ))
    };
    assert!(spec("").is_ok(), "the base spec is valid");
    assert!(
        spec(r#","auth":{"header":"X-Api-Key","env":"K"}"#).is_ok(),
        "an ordinary key header is allowed"
    );
    assert!(
        spec(r#","auth":{"header":"Authorization","prefix":"Bearer ","env":"K"}"#).is_ok(),
        "a plain key prefix is allowed"
    );
    // RFC 9110 section 7.6.1 (Connection and hop-by-hop fields), 6.4
    // (framing) and 7.2 (Host): a spec may set none of them, in any case.
    for header in [
        "Host",
        "Content-Length",
        "Transfer-Encoding",
        "Connection",
        "Keep-Alive",
        "TE",
        "Trailer",
        "Upgrade",
        "Expect",
        "Proxy-Authorization",
        "Proxy-Authenticate",
        "Proxy-Connection",
        "Cookie",
        "Content-Type",
    ] {
        for spelled in [
            header.to_owned(),
            header.to_ascii_lowercase(),
            header.to_ascii_uppercase(),
        ] {
            assert!(
                matches!(
                    spec(&format!(r#","auth":{{"header":"{spelled}","env":"K"}}"#)),
                    Err(SearchError::Config { .. })
                ),
                "{spelled} is refused as an auth header"
            );
        }
    }
    for (extra, why) in [
        (
            r#","auth":{"header":"Authorization","prefix":"Bearer\r\nX-Evil: 1","env":"K"}"#,
            "a CRLF in the key prefix (CWE-93)",
        ),
        (
            r#","auth":{"header":"Authorization","prefix":"Bearer\nX","env":"K"}"#,
            "a bare LF in the key prefix",
        ),
        (r#","method":"delete""#, "a method other than get or post"),
        (r#","results":"r""#, "results that is not a JSON Pointer"),
    ] {
        assert!(
            matches!(spec(extra), Err(SearchError::Config { .. })),
            "{why} is refused"
        );
    }
}

#[test]
fn sim_stats_count_only_their_own_namespace() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let clock = ManualClock::new();
    let path = store("stats-tenants")?;
    let open = |namespace: &str| {
        Search::open_with_clock(
            &path,
            Arc::clone(&provider),
            Policy::default().namespace(namespace),
            Arc::clone(&clock),
        )
    };
    let en = open("en-CA")?;
    let fr = open("fr-CA")?;
    en.web("one")?;
    en.web("two")?;
    fr.web("one")?;
    assert_eq!(en.stats()?.entries(), 2, "en-CA sees its own two entries");
    assert_eq!(
        fr.stats()?.entries(),
        1,
        "fr-CA sees one, and learns nothing of en-CA"
    );
    Ok(())
}

/// The case the key probe checks, set only in its child process.
const KEY_CASE: &str = "LGWKS_SIM_KEY_CASE";

/// The variable the key probe reads.
const KEY_VAR: &str = "LGWKS_SIM_PROBE_KEY";

#[test]
fn key_probe_in_child() {
    // Runs only as a child of `key_variable_guards_hold`, whose environment
    // sets the key; the test harness itself never writes the environment.
    let Ok(case) = std::env::var(KEY_CASE) else {
        return;
    };
    match ChatModel::new("http://127.0.0.1:9/v1", "m", Some(KEY_VAR)) {
        Ok(_) => assert_eq!(case, "good", "only a good key builds a model"),
        Err(error) => {
            assert_ne!(case, "good", "a good key is accepted: {error:?}");
            assert!(
                matches!(error, SearchError::Config { .. }),
                "a bad key is a configuration error: {error:?}"
            );
            let shown = format!("{error} {error:?}");
            assert!(
                !shown.contains("SECRET") && !shown.contains("X-Evil"),
                "the key's value never reaches the error: {shown}"
            );
        }
    }
}

#[test]
fn key_variable_guards_hold() -> Result<(), SearchError> {
    let io = |error: std::io::Error| SearchError::Config {
        cause: error.to_string(),
    };
    let me = std::env::current_exe().map_err(io)?;
    let mut cases: Vec<(&str, std::ffi::OsString)> = vec![
        ("good", "SECRET-good-value".into()),
        ("crlf", "SECRET\r\nX-Evil: 1".into()),
        ("lf", "SECRET\nX".into()),
        ("blank", "   ".into()),
    ];
    // A value that is not Unicode, spelled the way each platform allows.
    #[cfg(unix)]
    cases.push((
        "not-utf8",
        std::os::unix::ffi::OsStringExt::from_vec(b"SECRET\xff\xfe".to_vec()),
    ));
    #[cfg(windows)]
    cases.push((
        "not-utf8",
        std::os::windows::ffi::OsStringExt::from_wide(&[0x53, 0xD800]),
    ));
    for (case, value) in cases {
        let run = std::process::Command::new(&me)
            .args(["--exact", "key_probe_in_child", "--nocapture"])
            .env(KEY_CASE, case)
            .env(KEY_VAR, value)
            .output()
            .map_err(io)?;
        assert!(
            run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
            "{case}: the probe ran and held: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    Ok(())
}

#[test]
fn sim_freshness_ends_exactly_at_its_ttl() -> Result<(), SearchError> {
    // RFC 9111 section 4.2: a response is fresh while its age is under the
    // lifetime, so at age == ttl it is stale and the next call refetches.
    let Rig {
        held: _held,
        provider,
        clock,
        search,
    } = rig("ttl-edge", Policy::default().fresh_secs(100))?;
    let model = FakeModel::new();
    assert_eq!(
        search.web("edge query")?.source(),
        Source::Provider,
        "age 0"
    );
    assert!(
        search
            .answer(&model, "edge question")?
            .text()
            .starts_with("Open [ bracket"),
        "the answer is the model's text"
    );
    clock.advance(99);
    assert_eq!(search.web("edge query")?.source(), Source::Cache, "age 99");
    let cached = search.answer(&model, "edge question")?;
    assert_eq!(cached.source(), Source::Cache, "answer at age 99");
    assert!(
        cached.text().starts_with("Open [ bracket"),
        "cached text kept"
    );
    assert_eq!(
        search.stats()?.served(),
        2,
        "two requests served from cache"
    );
    clock.advance(1);
    let calls = provider.calls();
    assert_eq!(
        search.web("edge query")?.source(),
        Source::Provider,
        "age 100"
    );
    assert_eq!(provider.calls(), calls.saturating_add(1), "refetched once");
    assert_eq!(
        search.answer(&model, "edge question")?.source(),
        Source::Provider,
        "answer at age 100"
    );
    Ok(())
}

#[test]
fn debug_and_display_name_the_parts_and_never_a_secret() -> Result<(), SearchError> {
    let Rig {
        held: _held,
        search,
        ..
    } = rig("debug", Policy::default().namespace("en"))?;
    let shown = format!("{search:?}");
    assert!(shown.contains("fake") && shown.contains("en"), "{shown}");
    let boxed: Box<dyn Provider> = Box::new(FakeProvider::new());
    let store_debug_boxed = store("debug-boxed")?;
    let boxed = Search::open_with_clock(
        &store_debug_boxed,
        boxed,
        Policy::default().count(1),
        ManualClock::new(),
    )?;
    assert!(
        format!("{boxed:?}").contains("fake"),
        "a boxed provider names itself"
    );
    assert_eq!(
        boxed.web("boxed query")?.hits().len(),
        1,
        "a boxed provider searches, asked for count(1) hits"
    );
    let http = HttpProvider::new(ProviderSpec::searxng("http://127.0.0.1:9")?)?;
    let store_debug_http = store("debug-http")?;
    let http = Search::open_with_clock(
        &store_debug_http,
        http,
        Policy::default(),
        ManualClock::new(),
    )?;
    assert!(format!("{http:?}").contains("searxng"), "{http:?}");
    let model = ChatModel::new("http://127.0.0.1:9/v1", "local-model", None)?;
    assert!(format!("{model:?}").contains("local-model"), "{model:?}");
    let error = SearchError::Provider {
        cause: "upstream 503".to_owned(),
    };
    assert!(error.to_string().contains("upstream 503"), "{error}");
    Ok(())
}

#[test]
fn spec_endpoints_refuse_control_characters_and_empty_hosts() {
    for (endpoint, why) in [
        ("https://x.example/\u{1}", "a control character"),
        ("https://x.example/\u{7f}", "DEL"),
        ("https://x .example", "a space"),
        ("https:///search", "an empty host"),
        ("https://", "no host at all"),
        ("https://:443/search", "a port with no host"),
        ("https://?q=1", "a query with no host"),
        ("https://x.example/a\u{a0}b", "a no-break space"),
        ("https://x.example/a\u{2028}b", "a line separator"),
        ("https://x.example/a\u{3000}b", "an ideographic space"),
    ] {
        assert!(
            matches!(
                ProviderSpec::searxng(endpoint),
                Err(SearchError::Config { .. })
            ),
            "{why} is refused"
        );
    }
}

#[test]
fn namespaces_never_fold_into_one_partition() -> Result<(), SearchError> {
    // Two tenants whose names differ only past 64 characters, by whitespace
    // or by a hidden character would share a budget and a partition if the
    // name were folded, so only a plain name opens a cache.
    let long = "n".repeat(64);
    for namespace in [
        "",
        "en CA",
        "en\tCA",
        "en-CA\u{200b}",
        "en-CA\u{e0041}",
        "é",
        &*format!("{long}-A"),
    ] {
        assert!(
            matches!(
                Search::open(
                    &store("ns-refused")?,
                    FakeProvider::new(),
                    Policy::default().namespace(namespace)
                ),
                Err(SearchError::Config { .. })
            ),
            "{namespace:?} is refused"
        );
    }
    for namespace in ["en-CA", "app_1.v2", &*long] {
        Search::open(
            &store("ns-ok")?,
            FakeProvider::new(),
            Policy::default().namespace(namespace),
        )?;
    }
    Ok(())
}

#[test]
fn sim_freshness_is_capped_at_the_stale_window() -> Result<(), SearchError> {
    // Eviction runs on the 30-day stale window, so a longer freshness would
    // drop fresh rows and pay again; u64::MAX once failed after paying.
    let Rig {
        held: _held,
        provider,
        clock,
        search,
    } = rig("ttl-cap", Policy::default().fresh_secs(u64::MAX))?;
    assert_eq!(
        search.web("long lived")?.source(),
        Source::Provider,
        "day 0"
    );
    clock.advance(2_591_999);
    assert_eq!(
        search.web("long lived")?.source(),
        Source::Cache,
        "still fresh"
    );
    clock.advance(1);
    assert_eq!(
        search.web("long lived")?.source(),
        Source::Provider,
        "day 30"
    );
    assert_eq!(provider.calls(), 2, "two paid calls, each kept");
    Ok(())
}

/// A provider or model that panics mid-call leaves its key usable: the next
/// miss pays again and answers. A std `Mutex` is poisoned when its holder
/// unwinds (std::sync::Mutex, "Poisoning"); a plug-in `impl Provider` or
/// `impl Model` can panic (risk review round 6 of PR 13).
#[test]
fn sim_a_panicking_provider_or_model_never_wedges_its_key() -> Result<(), SearchError> {
    let Rig {
        held: _held,
        provider,
        search,
        ..
    } = rig("panic-key", Policy::default())?;
    let crashed = |run: &(dyn Fn() -> bool + Sync)| {
        std::thread::scope(|scope| scope.spawn(run).join().is_err())
    };
    provider.crash.store(1, Ordering::SeqCst);
    assert!(
        crashed(&|| search.web("crash query").is_ok()),
        "the provider panics once"
    );
    let outcome = search.web("crash query")?;
    assert_eq!(
        outcome.source(),
        Source::Provider,
        "the next miss pays again"
    );
    assert_eq!(provider.calls(), 2);
    let model = FakeModel::new();
    model.crash.store(1, Ordering::SeqCst);
    assert!(
        crashed(&|| search.answer(&model, "crash question").is_ok()),
        "the model panics once"
    );
    let answer = search.answer(&model, "crash question")?;
    assert_eq!(
        answer.source(),
        Source::Provider,
        "the next miss asks the model again"
    );
    Ok(())
}
