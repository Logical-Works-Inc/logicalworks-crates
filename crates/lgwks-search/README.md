# lgwks_search

Web search through any provider you plug in. A shared SQLite cache sits in
front of the provider, so a repeat query by anyone costs no provider call. It
also writes cited AI answers from the results, and caches those too.

```rust
use std::sync::Arc;
use lgwks_search::{HttpProvider, Policy, ProviderSpec, Search, SearchError};

fn run() -> Result<(), SearchError> {
    let provider = HttpProvider::new(ProviderSpec::searxng("https://search.example.org")?)?;
    let search = Search::open("search.db".as_ref(), Arc::new(provider), Policy::default())?;
    let outcome = search.web("rust sqlite fts5")?;
    println!("{} hits from {:?}", outcome.hits().len(), outcome.source());
    Ok(())
}
```

## Plug in a provider

- Use a preset: `ProviderSpec::searxng(base)` or `ProviderSpec::brave(endpoint, key_env)`.
- Or describe any JSON search API as data: `ProviderSpec::from_json`. Name the endpoint, the key variable, the query field and the JSON pointer to the result list.
- Or write `impl Provider` for an API a spec cannot describe.

The key comes from an environment variable the spec names. It is never logged.
Plain `http://` is refused, except on loopback, for your own SearXNG.

## What the cache does

| Case | What happens |
|---|---|
| A fresh copy is cached | It is served. No provider call. |
| 32 callers miss one query at once | One provider call. The others wait for it. |
| The provider is down | The last copy is served, marked stale. A failure is remembered for 30 s. |
| The daily budget is spent | No call is made. A stale copy is served if one exists. |
| Two apps share one file | Each namespace has its own budget, rows and stats. |

The cache key is the namespace and the normalized query. It never holds a user.
The server learns what was searched, not who searched it.

## AI web search

`Search::answer(&model, question)` asks any OpenAI-compatible model for search
terms. The provider sees those terms, not the question. The model then writes
the answer from the results. A `[n]` marker that names no result is dropped, so
an answer cites only real sources.

## Rules

`INVARIANTS.md` lists each rule and the test that holds it. ADR 0121 holds the
reasoning.

## Publisher

Logical Works Incorporated publishes `lgwks_search` as one of ten independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_runtime`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth`, `lgwks_search`, `lgwks_rag`, `lgwks_gpu` and `drishti`.
[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to use each one and when to skip it.
