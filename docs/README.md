# Documentation

The index of every document here. The `llms-txt` binary of `lgwks_deps` builds `llms.txt` from this table and fails when a document under `docs/` is missing.

To use a crate, start with the [consumer guides](guides/index.md). The table below lists entry pages; each page links its parts in one hop.

## Documentation

| Document | Covers |
|---|---|
| [`SKILLS`](../SKILLS.md) | Where an agent starts: map, task-to-skill route, commands, traps. |
| [`use-cases`](use-cases.md) | What each crate is for, what none is, rivals, security, background work. |
| [`choosing-a-crate`](choosing-a-crate.md) | Which crate and feature for a need, dependency graph, core features. |
| [`should-i-use`](should-i-use.md) | Who publishes this, when to use each crate, and what to use instead. |
| [`candidate-architecture`](candidate-architecture.md) | Search and retrieval graph, candidates weighed, reversal thresholds. |
| [`comparison-vs-temporal-tokio`](comparison-vs-temporal-tokio.md) | `lgwks_runtime` vs Temporal and raw tokio: tradeoffs, benchmarks. |
| [`guides`](guides/index.md) | Consumer guides index, crate selection, versions, supported surface. |
| [`lgwks-runtime`](guides/lgwks-runtime/index.md) | `lgwks_runtime`: purpose, non-goals, and supported versions. |
| [`getting-started`](guides/lgwks-runtime/getting-started.md) | One source, condition, and effect compiled and run. |
| [`failures`](guides/lgwks-runtime/failures.md) | Poll failure, partial action failure, and unknown effect. |
| [`authority`](guides/lgwks-runtime/authority.md) | Admission, `Auth` snapshot, and the no-sandbox boundary. |
| [`background-work`](guides/lgwks-runtime/background-work.md) | Bounded fan-out, supervision, and cancellation limits. |
| [`migrating-to-1-0`](guides/lgwks-runtime/migrating-to-1-0.md) | What 1.0.0 removed, replacements, and compiler-invisible traps. |
| [`domains`](guides/lgwks-runtime/domains.md) | Support code: domain registry and spec identifier resolution. |
| [`lgwks-std`](guides/lgwks-std/index.md) | `lgwks_std`: install, feature selection, HTTP, logging, and reference. |
| [`lgwks-ast`](guides/lgwks-ast/index.md) | `lgwks_ast`: install, identify, parse, bounds, and diagnostics. |
| [`grammars`](guides/lgwks-ast/grammars.md) | Grammar selection by cargo feature and compiled extension table. |
| [`script-and-custom`](guides/lgwks-ast/script-and-custom.md) | The `script!` reader and custom-language entry points of `lgwks_ast`. |
| [`bounds`](guides/lgwks-ast/bounds.md) | Bounds of checked parse and inspection walk, with measurements. |
| [`lgwks-deps`](guides/lgwks-deps/index.md) | `lgwks_deps`: library vs CLI, storefront features, and gate embedding. |
| [`dependency-doctrine`](dependency-doctrine.md) | Dependency admission, replacement matrix, and gaps. |
| [`deferral`](deferral.md) | Deferred crate catalog: owner and measured trigger per row. |
| [`patches`](patches.md) | Upstream pins and TLS provider path with sealed exceptions. |
| [`async-parity`](async-parity.md) | `lgwks_runtime::rt` vs tokio: capability matrix and divergences. |
| [`async-sdk-shape`](async-sdk-shape.md) | Async SDK surface: shape, invariants, and migration. |
| [`declarative-orchestration.spec`](declarative-orchestration.spec.md) | Task-first front door: typed task, host, report, composition. |
| [`orchestration-lifecycle.spec`](orchestration-lifecycle.spec.md) | Single-owner state, commits, evidence, durability boundary. |
| [`script-language.spec`](script-language.spec.md) | The `script!` language: lexicon, parser, and word guarantees. |
| [`catalog`](catalog.md) | Every capability the estate owns, its crate, feature, and default. |
| [`CODEBOOK`](../CODEBOOK.md) | Code rules, lint contract, and crate module map. |
| [`WORKFLOW`](../WORKFLOW.md) | Delivery loop, local CI, CI layout, evidence, and agent rules. |
| [`GOVERNANCE`](../GOVERNANCE.md) | Authority, engineering law, gates, open work, and ledgers. |
| [`adr`](adr/README.md) | ADR contract (42010) and index of all decision records. |
| [`adr-part-2`](adr/index/part-2.md) | Second part of the ADR index, records 0051 on. |
| [`adr-0001`](adr/0001-one-rust-reader.md) | ADR 0001: one Rust reader, `lgwks_ast`, with measurements. |
| [`adr-0002`](adr/0002-scan-routed-through-lgwks-ast.md) | ADR 0002: `scan` reads Rust through `lgwks_ast`, with measurements. |
| [`ledger-2026-12-10`](governance/ledger-2026-12-10.md) | Governance §5 ledger 2026-12-10: the newest part; §5 lists the rest. |
| [`ledger-2026-09-28-releases`](governance/ledger-2026-09-28-releases.md) | Release ledger 2026-09-28 to 2026-10-06 and release notes. |
| [`ledger-2026-09-12`](governance/ledger-2026-09-12.md) | Release ledger 2026-09-13 to 2026-09-30 and standing doctrine. |
| [`prd`](prd/README.md) | PRD contract (29148) and product requirement index. |
| [`ai-orchestration.spec`](ai-orchestration.spec.md) | AI-authored scripts: proposals, bounds, pinning, evaluation. |
| [`pr-review-orchestration.spec`](pr-review-orchestration.spec.md) | Reference journey: pinned snapshot, publication, reconciliation. |
| [`orchestration-acceptance.spec`](orchestration-acceptance.spec.md) | The 36 public-interface falsifiers and their driving tests. |
| [`orchestration-acceptance-evaluation`](orchestration-acceptance-evaluation.md) | How falsifier evidence and developer experience are graded. |
| [`script-lexicon`](script-lexicon.md) | Every `script!` word: forms, refusals, guarantees, examples. |
| [`script-word-admission`](script-word-admission.md) | How a word joins `script!`: criteria, refusals, sims, census. |
| [`orchestration-evidence`](orchestration-evidence.md) | Source findings, Rust assessment, and orchestration references. |
| [`bot-on-ecs`](bot-on-ecs.md) | Bot semantics on an ECS substrate and the mapping cost. |
| [`effect-kernel`](effect-kernel.md) | Durable effect dispatch and recovery kernel: journal, settlement. |
| [`bevy-admission`](bevy-admission.md) | Bevy ECS decision, alternatives weighed, and hazard analysis. |
| [`bevy-0.20-spike`](bevy-0.20-spike.md) | Spike re-run on `bevy_ecs` 0.20: controls, caveat, and cost. |
| [`candle-admission`](candle-admission.md) | ML inference admission: authority, surface, and verification. |
| [`appcui-admission`](appcui-admission.md) | Native terminal UI admission: authority and verification. |
| [`distributed-boundaries`](distributed-boundaries.md) | What these crates do and refuse on a distributed network path. |
| [`general-bot-fold`](general-bot-fold.md) | Browser recorder-and-replayer architecture fold analysis. |
| [`security-posture`](security-posture.md) | Execution-locus claims, browser integrity ceiling, evidence. |
| [`guidance-runner-spec`](guidance-runner-spec.md) | Flow and invariant-register workstreams and corrections. |
| [`estate-asset-inventory`](estate-asset-inventory.md) | Adjacent repositories searched, taken, and left behind. |
| [`frontier`](frontier.md) | State of the art across nine areas with measured anchors. |
| [`framework-comparison`](framework-comparison.md) | Framework landscape, four axes of difference, open axis. |
| [`census-runtime`](census-runtime.md) | `lgwks_runtime` module census, features, and delete/move lists. |
| [`production-readiness`](production-readiness.md) | Fifteen-axis readiness of `lgwks_runtime` and failing rows. |
| [`std-ast-deps-closure-matrix`](std-ast-deps-closure-matrix.md) | Modules of `lgwks_std`, `lgwks_ast`, `lgwks_deps` and their tests. |
| [`std-deps-capability-gaps.spec`](std-deps-capability-gaps.spec.md) | First-party and storefront gaps for `lgwks_std` and `lgwks_deps`. |
| [`invariants-long-form`](invariants-long-form.md) | Reasoning, measurements, and limits behind `INVARIANTS.md`. |
| [`12-2026-09-21-cut-never-published-p1`](changelog/12-2026-09-21-cut-never-published-p1.md) | Unpublished 2026-09-21 cut, linking its twelve parts. |
| [`CHANGELOG`](../CHANGELOG.md) | Per-release changes across all ten crates. |
| [`SECURITY`](../SECURITY.md) | Attack surface, reporting process, and advisories assessed. |
| [`REQUIREMENTS`](../REQUIREMENTS.md) | Immutable product requirements R1 to R13 and six detail pages. |

Each crate also carries its own README: [`lgwks_std`](../crates/lgwks-std/README.md),
[`lgwks_runtime`](../crates/lgwks-runtime/README.md), [`lgwks_ast`](../crates/lgwks-ast/README.md), [`lgwks_macros`](../crates/lgwks-macros/README.md),
[`lgwks_deps`](../crates/lgwks-deps/README.md), [`lgwks_auth`](../crates/lgwks-auth/README.md), [`lgwks_search`](../crates/lgwks-search/README.md), [`lgwks_rag`](../crates/lgwks-rag/README.md), [`lgwks_gpu`](../crates/lgwks-gpu/README.md), [`drishti`](../crates/drishti/README.md).
