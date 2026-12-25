# Architecture decision records, 0051 on

The second part of the record index. The fields each record holds, and records 0001 to 0050, are in [the first part](../README.md).

| Record | Decision |
|---|---|
| [0051](../0051-a-cited-invariant-id-is-a-registered-one.md) | A cited invariant id is a registered one |
| [0052](../0052-the-runtime-is-lgwks-runtime-in-seven-crates.md) | The runtime is `lgwks_runtime` in seven crates under one facade |
| [0053](../0053-a-world-per-tenant-on-an-owned-engine.md) | A world per tenant on an owned engine; the cell host is the supervisor (decision 5 refined by 0134) |
| [0054](../0054-each-tenant-spends-its-own-effect-budget.md) | Each tenant spends its own effect budget |
| [0055](../0055-the-owned-world-is-columns-ticks-and-one-hash.md) | The owned world is columns, ticks and one hash (refines 0053) |
| [0056](../0056-a-served-run-is-owned-by-the-serve-not-the-connection.md) | A served run is owned by the serve, not the connection |
| [0057](../0057-the-serve-shards-its-tenant-hosts-and-caps-them.md) | The serve shards its tenant hosts and caps them |
| [0058](../0058-drishti-has-one-home.md) | drishti has one home: the Canvas code folds into `crates/drishti` and reaches every third-party crate through the storefront |
| [0059](../0059-the-serve-builds-each-route-task-once-at-start.md) | The serve builds each route's task once, at start |
| [0060](../0060-the-serve-keeps-its-request-hashes-and-pins-their-bytes.md) | The serve keeps its request hashes and pins their bytes |
| [0061](../0061-one-typed-error-per-layer.md) | One typed error per layer; a lower layer never names an upper one |
| [0062](../0062-test-builds-of-workspace-crates-are-incremental.md) | Test builds of workspace crates are incremental |
| [0063](../0063-the-durable-bench-rival-is-restate-in-the-bench-workspace.md) | The durable bench rival is Restate, in the bench workspace |
| [0064](../0064-the-crate-root-exports-the-supported-surface.md) | The crate root exports the supported surface; `kernel` gains `task`, `cap` and `sealed` (refines 0021) |
| [0065](../0065-a-sealed-store-answers-absence-like-a-plain-one.md) | A sealed store answers absence like a plain one; a key fault fails the pending listing |
| [0066](../0066-ci-builds-on-nightly-releases-build-on-stable.md) | CI builds on a dated nightly, releases build on stable |
| [0067](../0067-a-capability-scope-refuses-a-traversal-segment.md) | A capability scope refuses a traversal segment; a denial ends at its rule |
| [0068](../0068-a-glob-refusal-names-its-utf-8-byte-offset.md) | A glob refusal names its UTF-8 byte offset |
| [0069](../0069-every-hosted-toolchain-carries-the-wrapper.md) | Every hosted toolchain carries the clippy wrapper the cargo config names |
| [0070](../0070-a-model-call-is-a-durable-step.md) | A model call is a durable step: a resume replays the answer and never pays twice |
| [0071](../0071-a-justify-token-rule-bounds-a-runs-model-spend.md) | A `justify` token rule bounds a run's model spend: reserve before the call, settle to the bill |
| [0072](../0072-a-landlock-allowlist-holds-4096-rules.md) | A Landlock allowlist holds 4,096 rules and 1 MiB of path bytes, refused before the fork |
| [0073](../0073-gpui-builds-from-zed-main-until-it-ships.md) | gpui builds from Zed main until crates.io holds the fix for two future-incompatible crates (superseded by 0097) |
| [0074](../0074-a-moved-lockfile-builds-on-mains-entry-for-its-own-build.md) | A moved lockfile builds on main's entry for its own build (refines 0036) |
| [0075](../0075-every-page-reads-zero-findings-with-no-exemption.md) | Every page reads 0 `check-docs` findings, `AGENTS.md` included |
| [0076](../0076-doc-tests-run-beside-the-suites-on-their-own-cache.md) | Doc tests run beside the suites, on their own cache |
| [0077](../0077-supervised-children-get-a-private-temp-dir.md) | Supervised children get a private temp dir |
| [0078](../0078-every-test-is-judged-by-what-it-leaves.md) | Every test is judged by what it leaves |
| [0079](../0079-the-shared-darwin-temp-dir-is-scanned-once-per-machine.md) | The shared Darwin temp dir is scanned once per machine |
| [0080](../0080-a-finished-run-returns-the-heap.md) | A finished run returns the heap to its baseline |
| [0081](../0081-a-parked-child-is-reaped-with-no-later-start.md) | A parked child is reaped with no later start |
| [0082](../0082-a-test-is-judged-by-the-processes-it-leaves.md) | A test is judged by the processes it leaves |
| [0083](../0083-a-denied-child-keeps-its-devices-and-loses-the-user-manager.md) | A denied child keeps its devices and loses the user manager |
| [0084](../0084-a-skill-hygiene-lane.md) | A skill hygiene lane: every skill loads, routes and compiles |
| [0085](../0085-a-sliced-shard-runs-each-slice-once.md) | A sliced shard runs each slice once |
| [0086](../0086-one-compile-cache-and-two-ci-speeds.md) | One compile cache, and two CI speeds |
| [0087](../0087-a-lifeline-releases-what-a-dead-owner-held.md) | A lifeline releases what a dead owner held |
| [0088](../0088-every-ci-fetch-has-a-deadline.md) | Every CI fetch has a deadline |
| [0089](../0089-a-consumer-starts-a-process-only-through-the-supervisor.md) | A consumer starts a process only through the Supervisor |
| [0090](../0090-a-lease-ledger-releases-what-a-dead-owner-and-its-lifeline-held.md) | A lease ledger releases what a dead owner and its lifeline held |
| [0091](../0091-a-meta-prover-holds-every-resource-kind-to-three-proofs.md) | A meta prover holds every resource kind to three proofs |
| [0092](../0092-a-process-starts-only-through-the-owned-command.md) | A process starts only through the owned `Command` |
| [0093](../0093-the-process-kind-is-modelled-by-kani.md) | The process kind is modelled by Kani on an allocation-free host |
| [0094](../0094-an-address-rule-judges-every-answer-before-a-dial.md) | An address rule judges every answer before a dial |
| [0095](../0095-one-call-for-every-answer-the-app-edge-writes.md) | One call for every answer the app edge writes, off the driver and bounded |
| [0096](../0096-lgwks-deps-ships-the-statement-cache.md) | lgwks_deps 8.1.0 ships rusqlite's statement cache |
| [0097](../0097-gpui-leaves-the-workspace.md) | gpui leaves the workspace, and lgwks_deps 9.0.0 uploads without it |
| [0098](../0098-lgwks-auth-level-5-post-quantum.md) | lgwks_auth, the Level 5 post-quantum crate |
| [0099](../0099-lgwks-auth-ships-a-consumer-binary.md) | lgwks_auth ships the `lgwks-auth` binary |
| [0100](../0100-lgwks-auth-draws-fresh-os-entropy.md) | lgwks_auth draws fresh OS entropy for every operation |
| [0101](../0101-p384-builds-with-its-base-point-table.md) | `lgwks_deps` builds P-384 with its base-point table |
| [0102](../0102-lgwks-auth-names-who-holds-a-key.md) | lgwks_auth names who holds a key, and signs them in |
| [0103](../0103-pr-builds-stay-kache-read-only.md) | Pull-request builds stay read-only on the kache store (rejected) |
| [0104](../0104-sign-a-record-read-as-a-stream.md) | Sign and verify a record read as a stream |
| [0105](../0105-one-durable-replace-in-lgwks-std.md) | One durable replace in lgwks_std::fs |
| [0106](../0106-a-held-directory-publishes-without-replacing.md) | A held directory publishes without replacing, and lists on every Unix |
| [0107](../0107-the-app-edge-serves-tls-and-holds-each-tenant-to-its-limits.md) | The app edge serves TLS in process and holds each tenant to its own limits |
| [0108](../0108-a-temp-sweep-reads-names-before-it-stats.md) | A temp sweep reads names before it stats, runs once at a time, and stops at a budget |
| [0109](../0109-hash-derives-keys-and-wipes-them.md) | lgwks_std::hash derives keys, keys a stream, and wipes the key it holds |
| [0110](../0110-http-is-direct-unless-a-proxy-is-asked-for.md) | lgwks_std::http is direct unless a proxy is asked for |
| [0111](../0111-one-bounded-connection-loop-under-every-http-edge.md) | One bounded connection loop under every HTTP edge |
| [0112](../0112-publish-the-2026-12-08-release.md) | Publish every crate at the 2026-12-08 milestone |
| [0113](../0113-one-test-code-rule-in-lgwks-ast-scan.md) | One test-code rule, `lgwks_ast::scan::test_only_spans` |
| [0114](../0114-the-broker-audit-fails-closed.md) | The drishti broker audit fails closed, on a durable group-commit log |
| [0115](../0115-the-linux-suites-run-in-a-baked-image.md) | The Linux suites run in a baked image, and the longest chain of a run is cut first |
| [0116](../0116-the-logical-ci-job-drains-kache-and-reports-its-hit-rate.md) | The logical_ci job drains kache and reports its hit rate |
| [0117](../0117-a-pull-request-runs-the-docs-rows-when-rustdoc-input-changes.md) | A pull request runs the docs rows when a rustdoc input changes |
| [0118](../0118-the-logical-ci-job-runs-on-hosted-linux-and-a-pull-request-runs-its-fast-gates.md) | The logical_ci job runs on hosted Linux, and a pull request runs its fast gates |
| [0119](../0119-the-v7-generator-and-the-blocking-pool-are-caller-owned.md) | The UUIDv7 generator and the blocking pool are values the caller owns |
| [0120](../0120-a-blocking-join-handle-resolves-to-a-result.md) | A blocking JoinHandle resolves to a Result, and nothing unwinds across the pool |
| [0121](../0121-lgwks-search-and-lgwks-rag-join-the-workspace.md) | lgwks_search and lgwks_rag join the workspace (decision 2 superseded by 0126) |
| [0122](../0122-the-workspace-carries-the-whole-lint-floor.md) | lgwks_std 8.0.0 carries the whole lint floor, and the crates on it follow |
| [0123](../0123-gpu-acceleration-returns-as-the-lgwks-gpu-crate.md) | GPU acceleration returns as the lgwks_gpu crate on gpui 0.3.0 |
| [0124](../0124-lgwks-deps-splits-into-the-gate-lgwks-storefront-and-lgwks-gates.md) | lgwks_deps splits into the gate, lgwks_storefront and lgwks_gates |
| [0125](../0125-every-crate-builds-on-the-newest-rust-and-a-pull-request-packages-it.md) | Every crate builds on the newest Rust, and a pull request packages what it publishes |
| [0126](../0126-lgwks-rag-runs-on-qdrant-server-and-qdrant-edge.md) | lgwks_rag runs on Qdrant server and Qdrant Edge, synced per tenant |
| [0127](../0127-a-pull-request-runs-what-has-caught-defects-and-the-queue-runs-the-rest.md) | A pull request runs what has caught defects, and the merge queue runs the rest |
