# Logical Works Codebook

> Provenance: copied verbatim from the estate governance suite
> (`logical-DB/CODEBOOK.md`, `logical-DB/WORKFLOW.md`) on 2026-09-21 and
> maintained here as this repository's copy. Where a rule names this
> repository's own gates, `scripts/ci-local.sh` is the definition.

The code rules for this repository, and its module map. Process is in `WORKFLOW.md`. Authority, decisions, and the completion ledger are in `GOVERNANCE.md`. The agent entry point is `AGENTS.md`.

This file and its parts bind every line of source in the repository, including
test code. There is no separate, weaker standard for tests.

## The rules

Each section lives in one part under `docs/codebook/`; a citation of
`CODEBOOK.md §N` resolves through this table.

| § | Rule | Part |
|---|---|---|
| 1 | Precedence | [`lints.md`](docs/codebook/lints.md) |
| 2 | The lint contract: `forbid`, silent traps, coverage ceiling, API bans | [`lints.md`](docs/codebook/lints.md) |
| 3 | Anti-slop invariants: types, errors, arithmetic, patterns, locks | [`anti-slop.md`](docs/codebook/anti-slop.md) |
| 4 | API shape | [`api.md`](docs/codebook/api.md) |
| 5 | Concurrency and resources | [`api.md`](docs/codebook/api.md) |
| 6 | Observability | [`api.md`](docs/codebook/api.md) |
| 7 | Tests | [`tests.md`](docs/codebook/tests.md) |
| 8 | Comments and naming | [`tests.md`](docs/codebook/tests.md) |
| 9 | Suppressions | [`tests.md`](docs/codebook/tests.md) |
| 10 | Dependencies and the reuse ladder | [`dependencies.md`](docs/codebook/dependencies.md) |
| 11 | Banned constructs and their replacement | [`dependencies.md`](docs/codebook/dependencies.md) |
| 12 | What a green gate does not prove | [`dependencies.md`](docs/codebook/dependencies.md) |

## Module map

The crates, what each owns, and the invariants that bind it. The workspace
graph is §10; dependency ownership is `AGENTS.md` and `contract/APPROVED.toml`.

| Crate | Path | Owns | Invariants |
|---|---|---|---|
| `lgwks_std` | `crates/lgwks-std` | the core surface: codecs, time, ids, hashing, regex, `glob`, JSON/RON/wire, HTTP, process control, trace, filesystem, and the blocking task pool; no async runtime | INV-RANDOM-*, INV-ID-*, INV-DEP-20, INV-STD-HTTP-3, INV-STD-HTTP-6, INV-TLS-2, INV-STD-PROCESS-2, INV-CI-ORPHANS-1, INV-STD-LIFELINE-1, INV-STD-LEDGER-1, INV-STD-COMMAND-1, INV-STD-START-TEXT-1, INV-STD-SANDBOX-SPEC-1, INV-STD-SANDBOX-1, INV-STD-LAUNCH-1, INV-FS-6, INV-FS-8, INV-FS-REPLACE-1, INV-FS-PUBLISH-1, INV-FS-DIR-1, INV-FS-DIR-2, INV-FS-PRIVATE-1, INV-FS-ID-1 |
| `lgwks_runtime` | `crates/lgwks-runtime` | orchestration on one tick substrate: `ecs`, `rt`, `script!` flows, journal, supervision, serving, tenancy, apps, and one typed error per layer (ADR 0061). Planned (ADR 0052): this crate becomes a facade over `lgwks_kernel`, `lgwks_rt`, `lgwks_world`, `lgwks_script`, `lgwks_domains` and `lgwks_app`, each planned until its carve lands. The session carve is closed (ADR 0052) | every `INVARIANTS.md` within `crates/lgwks-runtime` |
| `lgwks_ast` | `crates/lgwks-ast` | the one parser: language identification, tree-sitter grammars, `script!` reading, `scan` and `hunks` | SL-2 |
| `lgwks_macros` | `crates/lgwks-macros` | the `script!` compiler and `lexicon_docs` renderer | SL-2 |
| `lgwks_deps` | `crates/lgwks-deps` | the storefront: dependency admission, `catalog`, the `lgwks` CLI, `ci-local`, `churn-slot`, and the gate binaries | INV-DEP-EDGE-OWNED, INV-CI-SLOT-1, INV-SCAN-GATED-1, INV-DOC-8, INV-CI-BRITTLE-1, INV-CI-RESIDUE-1, INV-CI-FAIL-RECEIPT-1, INV-DOC-10 |
| `lgwks_auth` | `crates/lgwks-auth` | Level 5 post-quantum auth (ADR 0098): `sign` (composite ML-DSA-87 + ECDSA-P384, draft-19), `kem` (composite ML-KEM-1024 + ECDH-P384, draft-23), `seal` (the KEM, an SP 800-56C SHA3-256 KDF, AES-256-GCM, bounded at 16 MiB), `root` (composite + SLH-DSA-SHAKE-256s, bound together), `ecc` (the P-384 encodings both drafts fix), `entropy` (a SHAKE256 stream rekeyed from fresh OS bytes at every operation, ADR 0100; `entropy/sim_fork` copies one as a fork does), `error` (`AuthError`, one `Verification` for every component), `envelope` (the COSE_Sign1 envelope and `Window`), `credential` (CWT credentials, `Issuer`), `trust` (`Revocations`, `Trust`, `Identity`, lists that fail closed), `sign_in` (`Challenge`, `Proof`) per ADR 0102; engines only through the `lgwks_deps` `pqc` and `cose` features | INV-AUTH-1 to INV-AUTH-14 |
| `lgwks_search` | `crates/lgwks-search` | web search (ADR 0121): `spec` (`ProviderSpec`, `HttpProvider`), `provider` (`Provider`, `WebHit`), `cache` (`Search`, `Policy`, single flight, budget, eviction), `answer` (`Model`, `ChatModel`, `Answer`), `error` | INV-SEARCH-1 to INV-SEARCH-14 |
| `lgwks_rag` | `crates/lgwks-rag` | on-device retrieval (ADR 0121): `chunk` (`passages`), `embed` (`StaticEmbedder`, `fetch`), `index` (`Index`, RRF, the profile store), `profile` (`SealKey`), `error` | INV-SEARCH-1 to INV-SEARCH-14 |
| `lgwks_gpu` | `crates/lgwks-gpu` | a GPU window on GPUI 0.3.0 (ADR 0123): `scene` (`Scene`, `Rect`), `timing` (`FrameTimings`, `Clock`), `window` (`open`), `probe` (`probe`, `Availability`), `error`; `gpu` holds the GPUI calls on macOS and Windows and `none` answers `Unsupported` elsewhere | INV-GPU-1 to INV-GPU-7 |
| `drishti` | `crates/drishti` | the frontend framework and the one home of Canvas (ADR 0058): `canvas_protocol`, `canvas_scene`, `motion`, `preview`, and `native_host`, whose tenant-keyed broker (registrations in `broker/registry.rs`), fail-closed audit sink and durable `audit_log` (ADR 0114; unit cases in `audit_log/tests.rs`), governance store and attestation evidence take `lgwks_deps` features `p256`, `libm` and `desktop-preview`; the GPUI window `native` left with ADR 0097, and `preview`'s `desktop` window is the native one | the `drishti` rows of `INVARIANTS.md` |
