# Candidate architecture

This page draws the search and retrieval part of the workspace: `lgwks_search` answers web queries from any pluggable provider through a shared, identity-free cache, and `lgwks_rag` retrieves over the user's own data on the user's device.
Moving them in brought the workspace lint floor, which reshaped `lgwks_std`'s file-open flags, so that node is drawn too. The other crates are recorded in their own ADRs, and both crates here build only on `lgwks_std` and the `lgwks_deps` storefront.
The GPU window, the dependency storefront, the toolchain pins and the CI gate are drawn as well, because five open records (ADR 0123 to 0125, ADR 0127, ADR 0128) decide them. ADR 0126 moves retrieval onto Qdrant. ADR 0052 gives the durable runtime its name, `lgwks_runtime`.

```mermaid
graph LR
  search[lgwks_search::Search] --> cache[(Shared SQLite cache)]
  search --> provider[Provider: HttpProvider + ProviderSpec]
  answer[Answer + ChatModel] --> search
  rag[lgwks_rag::Index] --> qdrant[(Qdrant server: a shard per tenant)]
  rag --> edge[(Qdrant Edge: mirror + local shard)]
  edge --> qdrant
  rag --> dense[Models by setting: embed, rerank]
  rag --> profile[Sealed profile]
  profile --> search
  floor[Workspace lint floor] --> flags[lgwks_std::fs::OpenFlags]
  search --> storefront[lgwks_storefront]
  gpu[lgwks_gpu: gpui 0.3.0] --> toolchain[rust-version 1.101.0]
  ci[CI gate: pull request rows, then the merge queue] --> toolchain
  ci --> cicache[(Actions cache: dependencies + workspace layer)]
  runtime[lgwks_runtime: durable runs] --> journal[(Effect journal: fsynced file)]
  runtime --> flags
  runtime --> tls[TLS provider: rustls on aws-lc-rs]
  search --> tls
```

| Node | Candidates | Chosen | Reverses when | ADR |
|---|---|---|---|---|
| search | a self-hosted crawler; one cached API provider | one cached API provider | cache hit rate < 70% after a week | 0121 |
| cache | a per-user cache; an identity-free shared SQLite cache | an identity-free shared SQLite cache | a provider's terms forbid shared caching | 0121 |
| provider | Keiro; Brave; SearXNG; any JSON spec | any JSON spec | a provider needs a call a spec cannot describe | 0121 |
| answer | a fresh search per question; a cached search plus a cached answer | a cached search plus a cached answer | answer hit rate < 50% after a week | 0121 |
| rag | our own engine (weeks to parity: estimate); LanceDB (no offline copy); Qdrant server + Edge synced per tenant (43 of 88 direct dependencies already locked) | Qdrant server + Edge synced per tenant | a sync simulation loses a document, or a metric < 0.99 of raw Qdrant | 0126 |
| qdrant | a collection per tenant; one collection with a tenant shard key | a tenant shard key | a partial snapshot carries another tenant's point | 0126 |
| edge | a Qdrant server on loopback; Qdrant Edge in process (88 direct dependencies, 43 locked) | Qdrant Edge in process, behind the `edge` feature | a cold build with `edge` over 180 s on a hosted runner | 0126 |
| dense | Model2Vec potion-retrieval-32M fixed (recall@10 16 of 20); any model chosen by setting | any model chosen by setting | a setting cannot name a model the user runs | 0126 |
| profile | a server-side profile; an on-device centroid sealed with ChaCha20-Poly1305 | an on-device sealed centroid | a rerank lifts no labelled question | 0121 |
| floor | the 2026-12-12 floor in some crates; the whole floor in the workspace | the whole floor in the workspace | a floor lint fires on a shape no refactor can remove | 0122 |
| flags | four public bool fields under a guard exception; private fields behind constructors, as `std::fs::OpenOptions` | private fields behind constructors | an estate repo sets the fields and cannot move to the constructors | 0122 |
| gpu | a `gpui` feature on `lgwks_deps`; wgpu alone; a new crate `lgwks_gpu` | a new crate `lgwks_gpu` | a cold build of `lgwks_gpu` > 180 s on the gate host | 0123 |
| storefront | one crate; a crate per capability; gate, storefront and gates | gate, storefront and gates | releases per month rise after the split | 0124 |
| tls | ring, no post-quantum exchange (4.4 ms a handshake); graviola, needs newer CPU instructions (1.2 ms, 21 s cold build); aws-lc-rs (1.2 ms, 81 s cold build) | aws-lc-rs | graviola runs on every CPU a declared target covers | 0136 |
| toolchain | bump once with no lane; a low MSRV; the newest stable held by two lanes | the newest stable held by two lanes | the newest stable fails the workspace gate | 0125 |
| runtime | keep the old name (a bot is one use of the runtime); `lgwks_runtime`, a facade over the crates of ADR 0052, at 0.1.0 | `lgwks_runtime` at 0.1.0 | a consumer has to name a crate below the facade | 0052 |
| journal | one fsync per record, 3 per external effect at about 3 ms each; one fsync per batch (group commit) | one fsync per record | a tick spends more than half its time in journal syncs | |
| ci | yield and owner rows with the full suite in the merge queue, about 72 runner-minutes; postsubmit with auto-revert, 17 of 19 main runs red; crate-graph selection, 7% fewer rows; the layout tuned, about 95 runner-minutes | yield and owner rows with the full suite in the merge queue | a `queue` row evicts more than 1 in 10 queued pull requests in a week | 0127 |
| cicache | a workspace layer with a source-time reset, 155 s to 2 s; content freshness, every switch rebuilds 52 units; kache for workspace units, 229 s against 63 s; build once from an archive, about 200 s serial | a workspace layer with a source-time reset | a laid row compiles more than 3 workspace units on a change that touches none | 0128 |
| cicache | every job saves its build, the workspace lint 148 s to 1 s after a one-file edit; only jobs past 150 s save, about 600 unchanged crates compiled a pull request; only main starts warm, 566 s to about 255 s and no pull request faster | every job saves its build | the saved set passes 29 GiB | 0137 |

The profile reranks web hits on the device, and the server never sees it.
`lgwks_gpu` builds GPUI on macOS and Windows. Linux builds its plain parts, because gpui's Linux backend needs system fontconfig, xkbcommon and Wayland or X11 headers that the Linux gate host lacks.
The rules and their tests are in [`crates/lgwks-search/INVARIANTS.md`](../crates/lgwks-search/INVARIANTS.md) and [`crates/lgwks-rag/INVARIANTS.md`](../crates/lgwks-rag/INVARIANTS.md).
