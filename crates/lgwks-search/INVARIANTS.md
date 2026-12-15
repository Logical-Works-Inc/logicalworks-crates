# lgwks_search invariants

The rules of `lgwks_search`, one short line each: rule · why · enforced by. They are part of the register
[`INVARIANTS.md`](../../INVARIANTS.md) opens, and ADR 0121 holds the reasoning.

- **INV-SEARCH-1** A normalized query pays the provider once per freshness window. · why: provider spend is the cost · enforced by: `sim_cache_repeat_queries_never_repay_provider`
- **INV-SEARCH-2** Concurrent misses on one key make one provider call; shedding idle flights at 65,536 keeps busy ones. · why: thundering herd on expiry · enforced by: `sim_cache_concurrent_misses_make_one_provider_call`, `shedding_at_the_bound_keeps_busy_flights`
- **INV-SEARCH-3** An outage serves the last copy marked stale, and a typed error only when no copy exists. · why: availability · enforced by: `sim_cache_expiry_outage_and_budget`
- **INV-SEARCH-4** Past its daily budget a namespace makes no provider or model call, and one namespace cannot spend another's. · why: spend cap, tenant isolation · enforced by: `sim_cache_expiry_outage_and_budget`, `sim_budget_is_per_namespace_and_zero_spends_nothing`
- **INV-SEARCH-5** A failed miss is served again, unpaid, for 30 s on its key. · why: an outage herd would pay N times · enforced by: `sim_outage_herd_pays_once_per_retry_window`
- **INV-SEARCH-6** Each namespace's rows past the stale window or `max_entries` are evicted, never another namespace's. · why: disk growth, isolation · enforced by: `sim_answers_are_bounded_like_results`, `sim_eviction_never_crosses_namespaces`
- **INV-SEARCH-7** A hit holds no Unicode 16 hidden character, and its URL is http(s), ASCII, with no userinfo. · why: prompt injection, spoofed links, XSS · enforced by: `sim_hits_carry_no_invisible_character_over_every_codepoint`, `sim_cache_refuses_hostile_input_and_isolates_namespaces`
- **INV-SEARCH-8** The cache key is namespace plus normalized query, never a user; `Stats` counts only its own namespace. · why: privacy · enforced by: `sim_cache_refuses_hostile_input_and_isolates_namespaces`, `sim_stats_count_only_their_own_namespace`
- **INV-SEARCH-9** A provider endpoint is https unless loopback, and a missing key fails at construction. · why: key leak · enforced by: `spec_refuses_insecure_endpoints_and_parses_any_shape`
- **INV-SEARCH-10** A spec sets no header the client sends, no hop-by-hop, framing, proxy or cookie header, and no line break. · why: request smuggling · enforced by: `spec_refuses_framing_headers_crlf_and_malformed_fields`, `key_variable_guards_hold`
- **INV-SEARCH-11** The provider gets the model's search terms, never the question; an answer cites only sources it was given. · why: privacy, invented citations · enforced by: `sim_answer_cites_only_real_sources_and_is_cached`
- **INV-SEARCH-12** A row is fresh while its age is under its ttl, refetched at age == ttl, and a ttl never outlasts the stale window. · why: RFC 9111 4.2 · enforced by: `sim_freshness_ends_exactly_at_its_ttl`, `sim_freshness_is_capped_at_the_stale_window`
- **INV-SEARCH-13** A namespace is 1 to 64 of `[A-Za-z0-9_.-]` or the cache will not open. · why: folding merges two tenants · enforced by: `namespaces_never_fold_into_one_partition`
- **INV-SEARCH-14** An answer keeps line breaks but no other control or hidden character. · why: terminal escapes, bidi tricks · enforced by: `sim_answers_carry_no_control_or_invisible_character`
