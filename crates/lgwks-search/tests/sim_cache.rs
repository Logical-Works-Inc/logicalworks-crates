//! Deterministic simulations of the shared search cache, driven through the
//! public API against a seeded fake provider and a manual clock.
//!
//! Requirement (ADR 0001): a repeat query, by anyone, never pays the provider
//! twice inside its freshness window; a provider outage serves stale results
//! instead of failing; a daily budget caps spend. Real-world source: the
//! thundering-herd failure on cache expiry (Facebook "Scaling Memcache",
//! NSDI 2013, section 3.2.1 leases) is what the single-flight case asserts.

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use common::{FakeModel, FakeProvider, ManualClock, Rig, hidden_ranges, rig, store};
use lgwks_search::{
    Answer, ChatModel, HttpProvider, Model, Outcome, Policy, Provider, ProviderSpec, Search,
    SearchError, Source, Stats, WebHit,
};

/// A seeded linear congruential stream (Knuth MMIX constants).
struct Lcg(u64);

impl Lcg {
    /// The next value in the stream.
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn sim_cache_repeat_queries_never_repay_provider() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let store_repeat = store("repeat")?;
    let search = Search::open_with_clock(
        &store_repeat,
        Arc::clone(&provider),
        Policy::default(),
        ManualClock::new(),
    )?;
    let mut rng = Lcg(0x5eed_0001);
    for _ in 0..2_000 {
        let pick = rng.next().rem_euclid(50);
        // Case and spacing vary; the normalized query is one of 50.
        let query = if rng.next() & 1 == 0 {
            format!("rust   Query {pick}")
        } else {
            format!(" RUST query {pick} ")
        };
        let outcome: Outcome = search.web(&query)?;
        assert_eq!(outcome.hits().len(), 2, "both hits come back");
    }
    assert_eq!(provider.calls(), 50, "one provider call per distinct query");
    let stats: Stats = search.stats()?;
    assert_eq!(stats.entries(), 50, "one cached entry per distinct query");
    assert_eq!(stats.provider_calls(), 50, "stats count provider calls");
    assert!(
        stats.hit_permille() >= Some(970),
        "hit rate {:?} per mille",
        stats.hit_permille()
    );
    Ok(())
}

#[test]
fn sim_cache_concurrent_misses_make_one_provider_call() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let store_herd = store("herd")?;
    let search = Search::open_with_clock(
        &store_herd,
        Arc::clone(&provider),
        Policy::default(),
        ManualClock::new(),
    )?;
    std::thread::scope(|scope| {
        let handles: Vec<_> =
            std::iter::repeat_with(|| scope.spawn(|| search.web("same cold query")))
                .take(32)
                .collect();
        for handle in handles {
            let joined = handle.join();
            assert!(matches!(joined, Ok(Ok(_))), "every waiter gets the result");
        }
    });
    assert_eq!(
        provider.calls(),
        1,
        "32 concurrent misses, one provider call"
    );
    Ok(())
}

#[test]
fn sim_cache_expiry_outage_and_budget() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let clock = ManualClock::new();
    let policy = Policy::default().daily_budget(3);
    let path = store("expiry")?;
    first_process(&path, &provider, &clock, &policy)?;

    // Next UTC day: the budget resets, and the store survives a reopen.
    clock.advance(86_400);
    let reopened = Search::open_with_clock(&path, Arc::clone(&provider), policy, clock)?;
    assert_eq!(
        reopened.web("another new topic")?.source(),
        Source::Provider,
        "new day spends"
    );
    provider.down.store(1, Ordering::SeqCst);
    let cold = reopened.web("never seen before");
    assert!(
        matches!(cold, Err(SearchError::Provider { .. })),
        "no copy, typed error"
    );
    Ok(())
}

/// The first process of the expiry case: its store closes when it returns.
fn first_process(
    path: &std::path::Path,
    provider: &Arc<FakeProvider>,
    clock: &Arc<ManualClock>,
    policy: &Policy,
) -> Result<(), SearchError> {
    let search = Search::open_with_clock(
        path,
        Arc::clone(provider),
        policy.clone(),
        Arc::clone(clock),
    )?;

    assert_eq!(
        search.web("stable topic")?.source(),
        Source::Provider,
        "first is a miss"
    );
    assert_eq!(
        search.web("stable topic")?.source(),
        Source::Cache,
        "second is a hit"
    );
    assert_eq!(
        search.web("latest news today")?.source(),
        Source::Provider,
        "news miss"
    );

    // Past the news window but inside the default window.
    clock.advance(2 * 3_600);
    assert_eq!(
        search.web("stable topic")?.source(),
        Source::Cache,
        "evergreen still fresh"
    );
    provider.down.store(1, Ordering::SeqCst);
    let stale = search.web("latest news today")?;
    assert_eq!(
        stale.source(),
        Source::Stale,
        "outage serves the stale copy"
    );
    assert_eq!(stale.hits().len(), 2, "stale copy is whole");
    provider.down.store(0, Ordering::SeqCst);

    // Three provider calls were spent today (the outage call counts too).
    let calls_before = provider.calls();
    let refused = search.web("another new topic");
    assert!(
        matches!(refused, Err(SearchError::Budget { limit: 3 })),
        "budget holds: {refused:?}"
    );
    assert_eq!(
        provider.calls(),
        calls_before,
        "a refused call never reaches the provider"
    );
    Ok(())
}

#[test]
fn sim_cache_refuses_hostile_input_and_isolates_namespaces() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let path = store("hostile")?;
    let en = Search::open_with_clock(
        &path,
        Arc::clone(&provider),
        Policy::default().namespace("en-CA"),
        ManualClock::new(),
    )?;
    // The second tenant opens the same file on the system clock, as an app would.
    let fr = Search::open(
        &path,
        Arc::clone(&provider),
        Policy::default().namespace("fr-CA"),
    )?;
    assert!(
        matches!(en.web("   "), Err(SearchError::Input { .. })),
        "blank refused"
    );
    let long = "x".repeat(4_096);
    assert!(
        matches!(en.web(&long), Err(SearchError::Input { .. })),
        "oversized refused"
    );
    // The default bound is 512 characters, counted as chars, not bytes.
    assert!(
        en.web(&"é".repeat(512)).is_ok(),
        "a query of exactly 512 characters is served"
    );
    assert!(
        matches!(en.web(&"é".repeat(513)), Err(SearchError::Input { .. })),
        "513 characters is one too many"
    );
    for codepoint in ['\u{0}', '\u{202e}', '\u{1b}'] {
        let outcome = en.web(&format!("query{codepoint}name"));
        assert!(
            outcome.is_ok(),
            "control characters are stripped, not fatal"
        );
    }
    en.web("shared words")?;
    fr.web("shared words")?;
    assert_eq!(
        provider.calls(),
        4,
        "one call for the stripped query, one at the length bound, one per namespace"
    );
    for url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,x",
        "",
    ] {
        assert!(
            WebHit::new("t", url, "s").is_err(),
            "{url:?} can never be a hit"
        );
    }
    Ok(())
}

#[test]
fn sim_answer_cites_only_real_sources_and_is_cached() -> Result<(), SearchError> {
    let provider = FakeProvider::new();
    let store_answer = store("answer")?;
    let search = Search::open_with_clock(
        &store_answer,
        Arc::clone(&provider),
        Policy::default(),
        ManualClock::new(),
    )?;
    let model = FakeModel::new();
    let first: Answer = search.answer(&model, "what is rust")?;
    assert_eq!(
        first.source(),
        Source::Provider,
        "the first answer is written"
    );
    assert_eq!(
        first.citations().len(),
        2,
        "[9] names no source and is dropped"
    );
    assert_eq!(
        first.citations().first().map(WebHit::url),
        Some("https://two.example/b"),
        "order follows the text"
    );
    assert_eq!(
        first.citations().first().map(WebHit::title),
        Some("rust language two"),
        "the provider got the rewritten terms, quotes and later lines stripped, not the question"
    );
    let second = search.answer(&model, "What is   Rust")?;
    assert_eq!(second.text(), first.text(), "same answer");
    assert_eq!(second.source(), Source::Cache, "second answer is cached");
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        2,
        "the model ran twice: rewrite, then answer"
    );
    assert_eq!(provider.calls(), 1, "the provider ran once");
    assert_eq!(
        search.stats()?.provider_calls(),
        3,
        "both model calls spent the daily budget beside the provider call"
    );
    Ok(())
}

#[test]
fn spec_refuses_insecure_endpoints_and_parses_any_shape() -> Result<(), SearchError> {
    let insecure = ProviderSpec::searxng("http://search.example.com");
    assert!(
        matches!(insecure, Err(SearchError::Config { .. })),
        "plain http off loopback is refused"
    );
    assert!(
        ProviderSpec::searxng("http://127.0.0.1:8888").is_ok(),
        "loopback is allowed"
    );
    // Header and request smuggling through the URL: whitespace alone, a
    // control alone, and both, each refused (CWE-93).
    for hostile in [
        "https://search.example.com/a b",
        "https://search.example.com/a\u{a0}b",
        "https://search.example.com/a\u{7f}b",
        "https://search.example.com/a\u{0}b",
        "https://search.example.com/a\r\nX-Injected: 1",
        "https://user@search.example.com",
        "https://search.example.com/#frag",
    ] {
        assert!(
            matches!(
                ProviderSpec::searxng(hostile),
                Err(SearchError::Config { .. })
            ),
            "{hostile:?} is refused as an endpoint"
        );
    }
    let brave = ProviderSpec::brave(
        "https://brave.example/res/v1/web/search",
        "LGWKS_SIM_KEY_THAT_IS_UNSET",
    )?;
    assert!(
        matches!(HttpProvider::new(brave), Err(SearchError::Config { .. })),
        "a missing key is refused at construction, not at the first call"
    );
    let custom = ProviderSpec::from_json(
        r#"{"id":"custom","endpoint":"https://api.example.com/q","method":"post",
            "query_field":"query","count_field":"count","results":"/data/items",
            "title":"name","url":"link","snippet":"text"}"#,
    )?;
    let body = br#"{"data":{"items":[
        {"name":"A","link":"https://a.example/","text":"alpha"},
        {"name":"B","link":"ftp://b.example/","text":"bad scheme"},
        {"name":"C","link":"https://c.example/","text":"gamma"}]}}"#;
    let hits = custom.extract(body)?;
    assert_eq!(hits.len(), 2, "the ftp result is dropped");
    assert!(
        custom.extract(b"not json").is_err(),
        "garbage is a typed error"
    );
    Ok(())
}

/// Answer one request on `listener` with the JSON `body`; returns the request.
fn serve_one(listener: &std::net::TcpListener, body: &str) -> std::io::Result<String> {
    serve(listener, "200 OK", body)
}

/// Answer one request on `listener` with `status` and `body`; return the
/// request as received.
fn serve(listener: &std::net::TcpListener, status: &str, body: &str) -> std::io::Result<String> {
    use std::io::{Read, Write};
    let (mut stream, _) = listener.accept()?;
    // Headers and body may arrive in separate packets: read until the
    // declared body is whole, within 64 KiB.
    let mut request = String::new();
    let mut chunk = [0_u8; 4_096];
    loop {
        let read = stream.read(&mut chunk)?;
        let part = chunk.get(..read).ok_or(std::io::ErrorKind::InvalidData)?;
        request.push_str(&String::from_utf8_lossy(part));
        let whole = match request.split_once("\r\n\r\n") {
            Some((head, rest)) => {
                let declared = head
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|&(name, _)| name.eq_ignore_ascii_case("content-length"));
                match declared {
                    // A GET carries no body: the head alone is the request.
                    None => true,
                    Some((_, value)) => {
                        let length = value.trim().parse::<usize>().map_err(|error| {
                            std::io::Error::new(std::io::ErrorKind::InvalidData, error)
                        })?;
                        rest.len() >= length
                    }
                }
            }
            None => false,
        };
        if whole || read == 0 || request.len() > 65_536 {
            break;
        }
    }
    let reply = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes())?;
    Ok(request)
}

#[test]
fn http_provider_drives_a_real_searxng_shaped_server() -> Result<(), SearchError> {
    let config = |error: std::io::Error| SearchError::Config {
        cause: error.to_string(),
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(config)?;
    let port = listener.local_addr().map_err(config)?.port();
    let provider = HttpProvider::new(ProviderSpec::searxng(&format!("http://127.0.0.1:{port}"))?)?;
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            serve_one(
                &listener,
                r#"{"results":[{"title":"Hello","url":"https://hello.example/","content":"hi"}]}"#,
            )
        });
        let hits = provider.search("hello world", 5);
        assert!(
            matches!(hits.as_deref(), Ok([hit]) if hit.title() == "Hello"),
            "one parsed hit: {hits:?}"
        );
        let served = server.join();
        assert!(
            matches!(served, Ok(Ok(ref request)) if request.contains("format=json") && request.contains("q=hello")),
            "searxng is asked for JSON with the query: {served:?}"
        );
        if let Ok(Ok(ref request)) = served {
            client_headers_are_reserved(request);
        }
    });
    Ok(())
}

#[test]
fn chat_model_speaks_openai_chat_and_refuses_unsafe_setups() -> Result<(), SearchError> {
    for (base, model, why) in [
        ("http://llm.example.com/v1", "m", "plain http off loopback"),
        (
            "https://user:pass@llm.example.com/v1",
            "m",
            "credentials in the URL",
        ),
        ("http://127.0.0.1:9/v1", "   ", "a blank model name"),
        (
            "http://127.0.0.1:9/v1",
            "bad\nname",
            "a control character in the name",
        ),
    ] {
        assert!(
            matches!(
                ChatModel::new(base, model, None),
                Err(SearchError::Config { .. })
            ),
            "{why} is refused at construction"
        );
    }
    assert!(
        matches!(
            ChatModel::new(
                "http://127.0.0.1:9/v1",
                "m",
                Some("LGWKS_SIM_KEY_THAT_IS_UNSET")
            ),
            Err(SearchError::Config { .. })
        ),
        "a named key that is unset is refused at construction, not at the first call"
    );
    let config = |error: std::io::Error| SearchError::Config {
        cause: error.to_string(),
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(config)?;
    let port = listener.local_addr().map_err(config)?.port();
    let model = ChatModel::new(&format!("http://127.0.0.1:{port}/v1/"), "local-model", None)?;
    assert_eq!(model.id(), "local-model", "the id is the model name");
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            serve_one(
                &listener,
                r#"{"choices":[{"message":{"role":"assistant","content":"Rust is a language [1]."}}]}"#,
            )
        });
        let reply = model.complete("system \"quoted\"", "line one\nline two");
        assert_eq!(
            reply.as_deref().ok(),
            Some("Rust is a language [1]."),
            "the reply is /choices/0/message/content: {reply:?}"
        );
        let served = server.join();
        assert!(
            matches!(served, Ok(Ok(ref request))
                if request.starts_with("POST /v1/chat/completions ")
                && request.contains(r#""model":"local-model""#)
                && request.contains(r#"system \"quoted\""#)
                && request.contains(r"line one\nline two")
                && !request.to_ascii_lowercase().contains("authorization:")),
            "one escaped JSON chat request, no key header when none is named: {served:?}"
        );
    });
    Ok(())
}

#[test]
fn sim_cache_stale_window_ends_exactly_at_its_bound() -> Result<(), SearchError> {
    // The default stale window is 30 days: 2,592,000 seconds.
    let common::Rig {
        held: _held,
        provider,
        clock,
        search,
    } = common::rig("stale-edge", Policy::default())?;
    let model = FakeModel::new();
    search.web("edge one")?;
    search.web("edge two")?;
    search.answer(&model, "what is rust")?;
    search.answer(&model, "what is rust really")?;
    provider.down.store(1, Ordering::SeqCst);
    model.down.store(1, Ordering::SeqCst);
    // One second inside the stale window: the old copy stands in.
    clock.advance(2_591_999);
    assert_eq!(
        search.web("edge one")?.source(),
        Source::Stale,
        "an expired copy one second inside the stale window is served"
    );
    assert_eq!(
        search.answer(&model, "what is rust")?.source(),
        Source::Stale,
        "an expired answer one second inside the stale window is served"
    );
    // Exactly at the bound: too old, the outage surfaces.
    clock.advance(1);
    assert!(
        matches!(search.web("edge two"), Err(SearchError::Provider { .. })),
        "a copy exactly as old as the stale window is never served"
    );
    assert!(
        matches!(
            search.answer(&model, "what is rust really"),
            Err(SearchError::Model { .. })
        ),
        "an answer exactly as old as the stale window is never served"
    );
    Ok(())
}

#[test]
fn http_provider_posts_typed_json_and_refuses_bad_names() -> Result<(), SearchError> {
    for (id, why) in [
        ("bad id", "a space"),
        ("", "an empty name"),
        (&*"n".repeat(65), "a 65-byte name"),
        ("ok;rm", "a shell character"),
    ] {
        let spec = format!(
            r#"{{"id":"{id}","endpoint":"https://api.example.com/q","query_field":"q",
                "results":"/r","title":"t","url":"u"}}"#
        );
        assert!(
            matches!(
                ProviderSpec::from_json(&spec),
                Err(SearchError::Config { .. })
            ),
            "{why} is refused as a spec name"
        );
    }
    assert!(
        ProviderSpec::from_json(&format!(
            r#"{{"id":"{}","endpoint":"https://api.example.com/q","query_field":"q",
                "results":"/r","title":"t","url":"u"}}"#,
            "n".repeat(64)
        ))
        .is_ok(),
        "a 64-byte name is accepted"
    );
    let keyed = |env: &str| {
        ProviderSpec::from_json(&format!(
            r#"{{"id":"k","endpoint":"https://api.example.com/q","query_field":"q",
                "results":"/r","title":"t","url":"u","auth":{{"header":"X-Key","env":"{env}"}}}}"#
        ))
    };
    assert!(
        keyed(&"K".repeat(64)).is_ok(),
        "a 64-byte key variable name is accepted"
    );
    for (env, why) in [
        (&*"K".repeat(65), "a 65-byte variable name"),
        ("", "an empty variable name"),
        ("lower", "a lowercase variable name"),
    ] {
        assert!(
            matches!(keyed(env), Err(SearchError::Config { .. })),
            "{why} is refused as a key variable"
        );
    }
    let config = |error: std::io::Error| SearchError::Config {
        cause: error.to_string(),
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(config)?;
    let port = listener.local_addr().map_err(config)?.port();
    let spec = ProviderSpec::from_json(&format!(
        r#"{{"id":"posty","endpoint":"http://127.0.0.1:{port}/search","method":"post",
            "query_field":"query","count_field":"count","params":{{"lang":"en"}},
            "results":"/hits","title":"name","url":"link"}}"#
    ))?;
    let provider = HttpProvider::new(spec)?;
    let shown = format!("{provider:?}");
    assert!(
        shown.contains("posty") && shown.contains("keyed: false"),
        "Debug names the provider and says it holds no key: {shown}"
    );
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            serve_one(
                &listener,
                r#"{"hits":[{"name":"Posted","link":"https://posted.example/"}]}"#,
            )
        });
        let hits = provider.search("say \"hi\"", 5);
        assert!(
            matches!(hits.as_deref(), Ok([hit]) if hit.title() == "Posted" && hit.snippet().is_empty()),
            "one hit, no snippet field needed: {hits:?}"
        );
        let served = server.join();
        assert!(
            matches!(served, Ok(Ok(ref request))
                if request.starts_with("POST /search ")
                && request.contains(r#""query":"say \"hi\"""#)
                && request.contains(r#""count":5"#)
                && request.contains(r#""lang":"en""#)),
            "text fields are JSON strings, the count a number: {served:?}"
        );
        if let Ok(Ok(ref request)) = served {
            client_headers_are_reserved(request);
        }
    });
    Ok(())
}

#[test]
fn http_provider_maps_a_refused_key_to_a_config_error() -> Result<(), SearchError> {
    // RFC 9110 sections 15.5.2 and 15.5.4: 401 and 403 mean the credential is
    // wrong, which retrying cannot fix, so it surfaces as configuration.
    let config = |error: std::io::Error| SearchError::Config {
        cause: error.to_string(),
    };
    for status in ["401 Unauthorized", "403 Forbidden"] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(config)?;
        let port = listener.local_addr().map_err(config)?.port();
        let provider =
            HttpProvider::new(ProviderSpec::searxng(&format!("http://127.0.0.1:{port}"))?)?;
        std::thread::scope(|scope| {
            let server = scope.spawn(|| serve(&listener, status, r#"{"error":"bad key"}"#));
            let refused = provider.search("anything", 3);
            assert!(
                matches!(refused, Err(SearchError::Config { .. })),
                "{status} is a configuration error: {refused:?}"
            );
            assert!(matches!(server.join(), Ok(Ok(_))), "the request was served");
        });
    }
    Ok(())
}

/// Every header the client really sent in `request`, and every hop-by-hop
/// field RFC 9110 section 7.6.1 names, is refused as a spec's key header: a
/// spec can neither duplicate the client's own fields nor smuggle framing.
fn client_headers_are_reserved(request: &str) {
    let sent = request
        .split("\r\n\r\n")
        .next()
        .into_iter()
        .flat_map(|head| head.lines().skip(1))
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim().to_owned()));
    let hop_by_hop = [
        "Connection",
        "Proxy-Connection",
        "Keep-Alive",
        "TE",
        "Transfer-Encoding",
        "Upgrade",
    ]
    .map(str::to_owned);
    let mut checked = 0_usize;
    for header in sent.chain(hop_by_hop) {
        let spec = ProviderSpec::from_json(&format!(
            r#"{{"id":"h","endpoint":"https://api.example.com/q","query_field":"q",
                "results":"/r","title":"t","url":"u","auth":{{"header":"{header}","env":"K"}}}}"#
        ));
        assert!(
            matches!(spec, Err(SearchError::Config { .. })),
            "{header} is reserved"
        );
        checked = checked.saturating_add(1);
    }
    assert!(checked > 6, "the request carried headers to check");
}

/// A model that rewrites to fixed terms and answers with whatever `reply` holds.
struct Echo {
    /// The next answer text.
    reply: std::sync::Mutex<String>,
}

impl Model for Echo {
    fn id(&self) -> &str {
        "echo"
    }

    fn complete(&self, _system: &str, prompt: &str) -> Result<String, SearchError> {
        if !prompt.contains("Sources:") {
            return Ok("echo terms".to_owned());
        }
        let held = self.reply.lock().map_err(|error| SearchError::Model {
            cause: error.to_string(),
        })?;
        Ok(held.clone())
    }
}

#[test]
fn sim_answers_carry_no_control_or_invisible_character() -> Result<(), SearchError> {
    // A page can steer the model into writing terminal escapes, bidi
    // overrides or tag text (CVE-2021-42574); the answer a person reads keeps
    // only its line breaks. The oracle is Unicode's data plus Cc.
    let banned: std::collections::BTreeSet<char> = hidden_ranges()?
        .iter()
        .flat_map(|&(low, high)| low..=high)
        .chain((0..=0x9f_u32).filter(|&code| code != 0x0a && !(0x20..0x7f).contains(&code)))
        .filter_map(char::from_u32)
        .collect();
    let Rig {
        held: _held,
        search,
        ..
    } = rig("answer-clean", Policy::default().daily_budget(u32::MAX))?;
    let model = Echo {
        reply: std::sync::Mutex::new(String::new()),
    };
    let ordered: Vec<char> = banned.iter().copied().collect();
    for (turn, chunk) in ordered.chunks(8_000).enumerate() {
        let payload: String = chunk
            .iter()
            .flat_map(|&ch| ['a', ch])
            .chain("\nend".chars())
            .collect();
        *model.reply.lock().map_err(|error| SearchError::Model {
            cause: error.to_string(),
        })? = payload;
        let answer = search.answer(&model, &format!("question {turn}"))?;
        let kept = answer
            .text()
            .chars()
            .filter(|ch| banned.contains(ch))
            .count();
        assert_eq!(kept, 0, "turn {turn}: banned characters kept");
        assert!(
            answer.text().ends_with("a\nend"),
            "turn {turn}: the visible text and line break stay"
        );
    }
    Ok(())
}
