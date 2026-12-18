# Workflow §12: the CI specification

Moved from `WORKFLOW.md` on 2026-10-22 for the 120-line law (Director, 2026-10-10);
`WORKFLOW.md` is the index and keeps the § number. Rewritten on 2026-11-03 for
GitHub-hosted runners (province#9); the self-hosted layout is in `ci-runs.md`.

---

## 12. CI: the specification

`ci.yml` and `.github/actions/hosted-rust/action.yml` implement this section. A
change to either is held to it; a number below is replaced only by a newer
measurement of the same thing, with its run id.

### The budget

| Measure | Bound | Source |
|---|---|---|
| Wall clock of a run, warm or cold | ≤ 5 min | Director 2026-10-26 and 2026-11-03; the `ci-wall` step |
| Wall clock of one job | ≤ 5 min on a pull request, ≤ 15 min in the queue and on `main` | `sim_job_limits` |
| Outcome | every lane passes | Director: "U CANNOT CLAIM SPEED OF CODE IF UR FUCKING CI DOESNT PASS" |

*Wall clock* is the attempt's `run_started_at` to the required row's last step,
read from the Actions API, queueing included. *Cold* means no rust-cache entry
and an empty kache store; *warm* means main filled both. A pull request runs the
Linux inner loop; the queue and `main` add QUEUE_ONLY and `queue` rows (INV-CI-SPEED-1).
A bound is met by a run that passes; a red run's wall clock is not evidence.

### Where jobs run

Every job runs on a GitHub-hosted runner, and none names `self-hosted`
(INV-CI-RUNNER-CLASS-1, rule 5 of `check-gate-parity`). The repository is
public: hosted runners cost nothing, and a self-hosted runner would execute a
fork's pull request on the Director's Mac.

| Runner | Jobs |
|---|---|
| `ubuntu-24.04-arm` (4 vCPU) | the Linux shards in the baked `lgwks-ci` image (ADR 0115) and every other job |
| `macos-15` (3 vCPU) | the platform gates alone, 11 jobs a run (ADR 0042); `ld64.lld` is `rust-lld` |
| `windows-latest` | the platform gates alone: process containment, the Windows receipt, AppCUI |

### A docs-only change

The `changes` job lists a pull request's files (ADR 0011). When every one is a
`docs/**/*.md` page, a root page other than `README.md`, or `llms.txt`, the
suites are skipped and the gate decides. Its `check-docs` step holds every page
the change touches to the docs bar. `Build and workspace tests` then reads the
classification and the gate, and still holds the 300 s wall. A push to `main`
runs everything. A pull request that changes no lgwks_runtime input skips the bot rows (ADR 0086).

### Each shard builds what it runs

Each suite (the workspace without lgwks_runtime, and lgwks_runtime's `bot-rest` and
`bot-it-*` groups) is compiled in the job of each shard that runs it: lane
`suite-build` lists the binaries, which builds them and runs none, and the run lane
then takes `--partition slice:N/M`. This replaced a build-once archive whose upload,
second runner and download put 60 to 90 s between the compile and the tests (run
41671270220). The lane commands take the selection through
`${NEXTEST_BUILD:-<cargo flags>}`, so `ci-local` runs the same lanes from source. The
first Linux shard of each suite still archives what it built (`simulation-archive`),
and `simulation-evidence` lists those archives instead of compiling the tests again.
An archive carries `target/debug/churn-slot` (`[profile.default.archive]` in
`.config/nextest.toml`), because a run from one resolves the wrapper inside the
extracted target. The acceptance-receipts binary is built by the evidence job
and handed to the required row as an artifact, off the run's critical path.
The `compile` lane (every target, benches and examples included) runs nothing,
so it builds under `ci-bot`, dependencies at opt-level 0: under the test
profile it was cancelled cold at the limit on main (run 41793810191), and main
never saved the cache pull requests restore.

### Caching

One owner per layer, both in `hosted-rust`:

- **rust-cache** holds the registry and the dependency build, keyed by the
  lane group the job builds (`cache-key`), and saves from `main` alone.
  Before this, every ref saved: 9.71 GiB of 10 in 153 entries on 2026-11-03,
  and pull requests evicted main's entries and compiled cold. The key's hash
  is the action's own, over what the dependency build is compiled from (ADR
  0028), because rust-cache's hash moved on any manifest or config edit, and a
  miss deleted every restored artifact older than a week. A pull request that
  moves a registry package misses that key, so a read-only restore lays main's
  entry for the same build under it, else the group's newest, and cargo
  rebuilds only what moved (ADR 0036, 0074). The `it` group rows pass their group cfg through
  `scripts/it_group_rustc.rs` to workspace crates alone and share one `bot-it`
  entry: as RUSTFLAGS it put 11 copies of one build past the 10 GB cap (ADR 0037).
  Only a job that compiles past 150 s cold saves, and `cache-budget.yml` deletes every
  entry main's latest runs did not touch, so the cache stays under 9 GiB (ADR 0041).

The app journeys (lane `app-builds`) have rows of their own, `apps run e2e`,
`apps run json`, `apps clippy` and `apps gate`; each nests a cargo build of a whole app.
- **kache** (2.3.1, checksum-pinned) holds every rustc output in one GHCR store,
  `ghcr.io/logical-works-inc/kache-cache`. `main` and the merge queue write it; a
  pull request reads it. Each compiling job ends with `kache-report`, which prints
  the hit rate (ADR 0086). A job passes `kache: "false"` when its hits cost more
  than the compiles they save (ADR 0115).

Tools arrive prebuilt and pinned: baked into the `lgwks-ci` image for the Linux
rows (tag = first 16 hex of the Dockerfile's SHA-256, built by `ci-image.yml`,
`rust:1.100.1-trixie` when the tag cannot be pulled, ADR 0115) and through
`taiki-e/install-action` elsewhere (`nextest@0.9.149`, `cargo-audit@0.22.2`),
never `cargo install`.

### The nine axes

| Axis | Requirement on the CI | Evidence |
|---|---|---|
| Frontier | Self-hosted layout it replaced: 280 s warm (41569522596); cold failed at 289-364 s. | `ci-runs.md` |
| Hyperscale | Every job, test, artifact and cache is bounded; shards add runners. | `ci.yml`, nextest config |
| Idiomatic | One gate, `scripts/gate-lanes.toml`; `check-gate-parity` refuses drift. | `check-gate-parity` |
| Generalized | Every lane on every code change: features, targets, WASI, 28 grammars, 3 OSes. | parity counts |
| Decoupled | A shard builds and runs alone; the check rows build nothing. | `needs:` in `ci.yml` |
| Ephemeral | A runner dies after its job; a lost cache costs a cold build, never an outcome. | `hosted-rust` |
| Portable | arm64 Linux and macOS, x86_64 Windows, the target matrix; GNU and BSD `date`. | `check-target-matrix` |
| Multi-tenant | Pull requests share no machine, supersede rather than race, and write no cache. | `concurrency:` |
| Fastest | ≤ 5 min wall, cold and warm, on passing runs. | the required row's `ci-wall` step |

### Runs

The run table is [`ci-runs.md`](ci-runs.md), kept whole for the size law.
