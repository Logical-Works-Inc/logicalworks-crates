# Capability catalog

> Generated from [`contract/CATALOG.toml`](../contract/CATALOG.toml) by
> `lgwks-deps catalog --write`. Do not edit this page: change the register and
> re-render. The `catalog` lane refuses a page that differs from a fresh render.

Every capability this repository owns, the path that owns it, and whether it
is on by default. A row whose **Default** is `on` needs no feature flag: adding
the crate is the decision. `lgwks-deps catalog --json` also gives the crate,
the search words, and why a row is `off` (ADR 0003).

| Capability | Owner | Feature | Default |
|---|---|---|---|
| build scripts | `lgwks_std::build` | `build` | on |
| hash | `lgwks_std::hash` | `hash` | on |
| trace | `lgwks_std::trace` | `trace` | on |
| trace install | `lgwks_std::trace::install` | `trace-install` | on |
| hex | `lgwks_std::hex` | `core` | on |
| encoding | `lgwks_std::encoding` | `core` | on |
| json | `lgwks_std::json` | `json` | on |
| ron | `lgwks_std::ron` | `ron` | on |
| wire | `lgwks_std::wire` | `wire` | on |
| http | `lgwks_std::http` | `http` | off |
| online | `lgwks_std::online` | `online` | on |
| pattern | `lgwks_std::pattern` | `pattern` | on |
| glob | `lgwks_std::glob` | `core` | on |
| time | `lgwks_std::time` | `core` | on |
| id | `lgwks_std::id` | `random` | on |
| random | `lgwks_std::random` | `random` | on |
| seeded | `lgwks_std::seeded` | `core` | on |
| sign | `lgwks_std::sign` | `sign` | on |
| similarity | `lgwks_std::similarity` | `core` | on |
| fs | `lgwks_std::fs` | `core` | on |
| task | `lgwks_std::task` | `core` | on |
| process | `lgwks_std::process` | `process` | on |
| retry | `lgwks_std::retry` | `core` | on |
| leb128 | `lgwks_std::leb128` | `core` | on |
| script | `lgwks_runtime::script` | `script` | on |
| async | `lgwks_runtime::rt` | `rt` | on |
| inspect | `lgwks_runtime::inspect` | `inspect` | off |
| authority | `lgwks_runtime::cap` | `always` | on |
| journal | `lgwks_runtime::journal` | `always` | on |
| ecs | `lgwks_runtime::ecs` | `ecs` | on |
| sealed records at rest | `lgwks_runtime::sealed` | `sealed` | off |
| parse | `lgwks_ast::parser` | `parser` | on |
| scan | `lgwks_ast::scan` | `scan` | on |
| script reader | `lgwks_ast::script` | `script` | on |
| dependency admission | `lgwks_deps` | `always` | on |
| storefront | `lgwks_deps::storefront` | `always` | on |
| async storefront | `crates/lgwks-deps/src/lib.rs` | `tokio-full` | off |
| ecs storefront | `crates/lgwks-deps/src/lib.rs` | `bevy-app` | off |
| native tui | `crates/lgwks-deps/src/lib.rs` | `appcui` | off |
| ml inference | `crates/lgwks-deps/src/lib.rs` | `ml-candle` | off |
| zoned time (interim) | `lgwks_deps::storefront::jiff` | `time-jiff` | off |
| durable sqlite | `lgwks_deps::sqlite` | `sqlite` | off |
| durable sqlite engine | `lgwks_deps::storefront::rusqlite` | `sqlite` | off |
| http server | `crates/lgwks-deps/src/lib.rs` | `axum` | off |
| http middleware | `crates/lgwks-deps/src/lib.rs` | `tower-http` | off |
| ai input guard | `crates/lgwks-deps/src/lib.rs` | `llm-guard` | off |
| documentation governance | `docs/adr/README.md` | `always` | on |
| sealed records | `lgwks_deps::storefront::chacha20poly1305` | `sealed-aead` | off |
| post-quantum engines | `lgwks_deps::storefront::ml_kem` | `pqc` | off |
| post-quantum signatures | `lgwks_auth::SigningKey` | `always` | on |
| root signatures | `lgwks_auth::RootSigningKey` | `always` | on |
| post-quantum key establishment | `lgwks_auth::DecapsulationKey` | `always` | on |
| sealing to a public key | `lgwks_auth::seal` | `always` | on |
| key-holder credentials | `lgwks_auth::Credential` | `always` | on |
| revocation and credential checks | `lgwks_auth::Trust` | `always` | on |
| challenge sign-in | `lgwks_auth::Challenge` | `always` | on |
| in-process tls | `lgwks_deps::storefront::tls` | `tls` | off |
| model context protocol | `lgwks_deps::storefront::rmcp` | `mcp` | off |
| model client | `lgwks_deps::storefront::genai` | `model` | off |
| json schema validation | `lgwks_deps::storefront::jsonschema` | `json-schema` | off |
| oauth 2.1 with pkce | `lgwks_deps::storefront::oauth2` | `oauth2` | off |
| cose receipts | `lgwks_deps::storefront::coset` | `cose` | off |
| merkle log | `lgwks_deps::storefront::ct_merkle` | `merkle-log` | off |
| opentelemetry | `lgwks_deps::storefront::opentelemetry` | `otel` | off |
| record journal | `lgwks_runtime::journal::RecordJournal` | `wire` | on |
| environment fence | `lgwks_runtime::broker::Broker` | `always` | on |
| record projection | `lgwks_runtime::RecordProjection` | `ecs` | on |
| durable stop | `lgwks_runtime::script::JournaledCancel` | `script` | on |
| app authentication | `lgwks_runtime::app::Principal` | `edge` | on |
| recorded instant | `lgwks_runtime::kernel::clock::RecordedInstant` | `wire` | on |
| kernel surface | `lgwks_runtime::kernel` | `wire` | on |
| cached web search | `lgwks_search::Search` | `always` | on |
| pluggable search provider | `lgwks_search::ProviderSpec` | `always` | on |
| cited AI answers | `lgwks_search::Search::answer` | `always` | on |
| on-device hybrid retrieval | `lgwks_rag::Index` | `always` | on |
| static embeddings | `lgwks_rag::StaticEmbedder` | `always` | on |
| sealed personal profile | `lgwks_rag::SealKey` | `always` | on |
| GPU window | `lgwks_gpu::open` | `always` | on |
| GPU backend check | `lgwks_gpu::probe` | `always` | on |
| frame timings | `lgwks_gpu::FrameTimings` | `always` | on |

## When the gate refuses your code

The std-first gate refuses a capability hand-rolled beside the module that
owns it, and names the owner. That name is a row above: read the owner's
module documentation, or print the machine-readable catalog with
`lgwks-deps catalog --json`. The refusal and this page are held together by
the `catalog` lane, which refuses an owner the gate can name and this page
does not list.
