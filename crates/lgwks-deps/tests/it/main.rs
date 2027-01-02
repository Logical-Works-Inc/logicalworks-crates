//! Integration tests for `lgwks_deps`, linked as one binary (#272).
//!
//! One link and one test-binary start per crate instead of one per file.
//! Each former `tests/<name>.rs` is the module `<name>` here, so a filter on
//! `test(/^<name>::/)` selects what `--test <name>` used to.
//! Tests that must own their process stay separate binaries beside this
//! directory; the crate's Cargo.toml or the PR names each and why.

// Fixtures more than one module uses, declared here once: a file loaded as
// a module twice is two copies of every type in it, and clippy refuses it.
// The modules that use them `use crate::<fixture>`.
#[path = "../support/deps_sim.rs"]
mod deps_sim;

#[path = "../support/sim.rs"]
mod sim;

#[path = "../support/replay.rs"]
mod replay;

/// A `Cargo.lock` writer and the scratch directory to put it in.
#[path = "../support/lock_fixture.rs"]
mod lock_fixture;

/// A fixture's `git`, with none of a hook's variables that redirect it.
#[path = "../support/git_env.rs"]
mod git_env;

/// The one list of those variables, shared with the crate and `churn-slot`.
#[path = "../../src/redirecting_env.rs"]
mod redirecting_env;

/// A sparse-index registry on a loopback port, for driving `freshness`.
#[path = "../support/stub_index.rs"]
mod stub_index;

/// The scratch a workflow step runs in under bash, and the toolchain names the journeys draw.
#[cfg(unix)]
#[path = "../support/toolchain_box.rs"]
mod toolchain_box;

/// The workflow files read as text: calls, steps, jobs and the needs between them.
#[path = "../support/workflow_text.rs"]
mod workflow_text;

/// A workflow's `if:` and `group:` expressions, evaluated over an event written for a story.
#[path = "../support/gh_expr.rs"]
mod gh_expr;

/// A copy of the repository the gate reads, the gate's binary over it, and the merge step run
/// under bash; it names no `lgwks`-feature helper, so it builds with the default features off.
#[path = "../support/merge_box.rs"]
mod merge_box;

/// A scratch repository and `PATH` the shipped `acceptance-receipts` binary is run against.
#[cfg(unix)]
#[path = "../support/receipts_rig.rs"]
mod receipts_rig;

/// The estate's one seed substrate: the generator and the replay trace every
/// workspace simulation draws from, so a seed means one stream in every crate.
#[path = "../../../lgwks-runtime/tests/sim/seed.rs"]
mod seed;
/// The weighted coin and the trace's emptiness query, over the same core.
#[path = "../../../lgwks-runtime/tests/sim/seed_helpers.rs"]
mod seed_helpers;

/// The pages an agent starts from, held to the tree.
mod agent_start_page;
/// An agent's worktree, held out of the checkout's status.
mod agent_worktrees;
/// `CHANGELOG.md`'s release rows, held to the manifests.
mod changelog_rows;
/// A page for people, held to one statement per sentence with nothing sold.
mod doc_voice;
/// Every invariant id the tree cites, held to the registers that define it.
mod invariant_citations;
// The runner's journeys need `kill`, `ps` and the process groups its watchdog
// stops, which every Unix host has and Windows does not.
#[cfg(unix)]
mod ai_authoring;
/// Every cfg arm held to the lint floor, including those this host never builds.
mod bench_lint_floor;
mod cfg_arm_silencers;
mod check_cli;
/// The target matrix's checks, listed by the shipped binary and held to deny warnings.
mod check_target_matrix_cli;
/// A red main never turns the cache pruner off.
mod ci_cache_budget;
/// The `Classify the change` step of ci.yml, run under bash with a fake `gh`.
#[cfg(unix)]
mod ci_changes;
/// A stalled checkout fetch gives up and retries before its job is cancelled.
mod ci_checkout_stall;
/// The same step against renames, hostile path names and a missing listing.
#[cfg(unix)]
mod ci_classify_hostile;
/// Every compiling CI job runs rustc through kache and its one shared store.
mod ci_compile_cache;
/// The baked image the Linux rows run in, and the install steps it lets a row skip.
#[cfg(unix)]
mod ci_image;
/// A release job's cargo records all name the release's compiler.
#[cfg(target_os = "linux")]
mod ci_one_toolchain_mark;
/// The shipped `ci-receipt` binary, driven on real failed-job logs.
mod ci_receipt_cli;
/// The tests with a wall-clock budget, by name, against the tests there are.
mod ci_serial_budget;
/// A toolchain bump warmed on `main` before it queues.
#[cfg(unix)]
mod ci_toolchain_warm;
/// The pull-request and merge-queue speeds of ci.yml, and the verdict between them.
#[cfg(unix)]
mod ci_two_speed;
mod contract_schema_compat;
mod default_run;
/// A citation a page adds, refused by name until `--update` pins it.
mod doc_citations_cli;
mod embedding;
mod estate_edges;
mod feature_policy;
/// `published-consumer`'s rows, held to the crates the README says ship.
mod published_consumer_rows;
// The `lgwks` binary is built only with its feature (#787), so its journeys
// run where it exists.
#[cfg(feature = "lgwks")]
#[path = "../support/lgwks_scratch.rs"]
mod lgwks_scratch;

/// A runner's world for the `Install kache` step: fake tools and the step run against them.
#[cfg(unix)]
#[path = "../support/kache_world.rs"]
mod kache_world;

/// A model of the repository's cache served by a `gh` stub, and the pruner's step run against it.
#[cfg(unix)]
#[path = "../support/cache_budget_world.rs"]
mod cache_budget_world;
/// The warm workflow's two scripts and the fake programs they run beside.
#[cfg(unix)]
#[path = "../support/dependabot_rig.rs"]
mod dependabot_rig;
/// A checkout, a layer and the workspace layer's steps run under bash, for the adversary families.
#[cfg(unix)]
#[path = "../support/ws_layer_world.rs"]
mod ws_layer_world;

/// A runner's checkout and temp folder, the dependency builds laid in them, and a model of where
/// each build should be.
#[cfg(unix)]
#[path = "../support/swap_world.rs"]
mod swap_world;

mod gate_consumer;
mod gate_ownership;
/// The doc tests held off the one critical path, by the shipped parity binary.
mod gate_parity_doc_path;
/// The `logical_ci` job's runner, held to where the engine contains lanes.
mod gate_runner;
mod identity_binding;
#[cfg(feature = "lgwks")]
mod lgwks_e2e;
#[cfg(feature = "lgwks")]
mod lgwks_json;
#[cfg(feature = "lgwks")]
mod lgwks_tls;
mod metadata_dimensions;
mod metadata_public_api;
mod origin_binding;
mod prop_parsers;
mod prove_lane;
/// A crate rename held as promises: pins, persisted tags, release claims (ADR 0052).
mod rename_promises;
/// A retired crate name spelled only in history (ADR 0052).
mod retired_names;
mod sdk_surface;
/// The ADR index held to the record directory under seeded faults.
mod sim_adr_index;
/// `stop_run`'s reaper, held to the run it stopped and nothing else.
#[cfg(all(feature = "lgwks", target_os = "linux"))]
mod sim_run_reaper;
// The wrapper's journeys run `/bin/sh` and a program that reads a pipe.
/// The `logical_ci` job never blocks a merge, and it drains kache's uploads.
mod logical_ci_job;
mod sim_advisories_audit;
mod sim_advisories_cli;
mod sim_agent_start_page;
/// A dependency build named for the job's own or for a path.
#[cfg(unix)]
mod sim_build_names;
/// The swap that puts one dependency build in `target` and keeps the others apart.
#[cfg(unix)]
mod sim_build_swap;
/// The swap's wait for a folder the system will not let go.
#[cfg(unix)]
mod sim_build_swap_held;
/// The same swap under a note cut short, a kill after a history of swaps and a second restore.
#[cfg(unix)]
mod sim_build_swap_hostile;
/// The pruner under hostile keys GitHub will not delete, and the usage note under a failing API.
#[cfg(unix)]
mod sim_cache_budget_adversary;
/// The pruner's 29 GiB budget, run under bash against a model of the cache.
#[cfg(unix)]
mod sim_cache_budget_run;
/// The runtime census held to its own totals and to the source tree.
mod sim_census_runtime;
/// `check`'s report layer held fail-closed in both output modes.
mod sim_check_report;
/// The shipped target matrix run against fake rustc, rustup and cargo.
#[cfg(unix)]
mod sim_check_target_matrix_run;
#[cfg(unix)]
mod sim_churn_slot;
/// Only the bot's pull requests reach the merge token, and the token reaches one `gh` call.
mod sim_dependabot_merge;
/// The merge workflow's group, triggers, time bound and the dependency hold it leans on.
mod sim_dependabot_merge_bounds;
/// The gate's binary over the merge workflow and the gate steps, broken one way at a time.
mod sim_dependabot_merge_gate;
/// The gate's binary over the shells and labels the merge workflow's risk review found.
mod sim_dependabot_merge_gate_review;
/// The merge step's script, run under bash with a `gh` that records what it was given.
#[cfg(unix)]
mod sim_dependabot_merge_run;
/// Who re-runs the bot's pull request, who else can read the secret, and the hold on `rustls`.
mod sim_dependabot_merge_secret_scope;
/// The merge step's script at the edges of its inputs: a blank secret, an address that is an option.
#[cfg(unix)]
mod sim_dependabot_merge_step_edges;
/// The Dependabot warm workflow's scripts under bash, with a recording `gh` (#1382).
#[cfg(unix)]
mod sim_dependabot_warm;
mod sim_dependency_policy;
/// The trim of an old dependency build on main: only the units no build read go.
#[cfg(unix)]
mod sim_dependency_trim;
/// The same trim and its keys, under hostile names, file names and base commits.
#[cfg(unix)]
mod sim_dependency_trim_hostile;
/// The same trim, held to what the real cargo reads and rebuilds.
#[cfg(unix)]
mod sim_dependency_trim_real;
/// The verdict the trim believes, across every workflow and job.
#[cfg(unix)]
mod sim_dependency_trim_verdict;
/// Every indexed member held to the docs.rs lane under seeded drift.
mod sim_docs_index;
mod sim_freshness_cli;
/// Each shipped gate over directories, TOML and Rust it cannot read.
mod sim_gate_reads;
mod sim_invariant_register;
mod sim_job_limits;
/// The kache install step run under bash against a model of the release server.
#[cfg(unix)]
mod sim_kache_install;
#[cfg(feature = "lgwks")]
mod sim_lgwks_access;
#[cfg(feature = "lgwks")]
mod sim_lgwks_check;
#[cfg(feature = "lgwks")]
mod sim_lgwks_expand;
#[cfg(feature = "lgwks")]
mod sim_lgwks_id;
#[cfg(feature = "lgwks")]
mod sim_lgwks_legacy;
#[cfg(feature = "lgwks")]
mod sim_lgwks_legacy_fax;
#[cfg(feature = "lgwks")]
mod sim_lgwks_legacy_vba;
#[cfg(feature = "lgwks")]
mod sim_lgwks_legacy_vba_modules;
mod sim_license_policy;
mod sim_lock_dependencies;
mod sim_lock_spellings;
mod sim_lockfile;
mod sim_metadata_dimensions;
/// The one-toolchain walk repeated over the roots a daemon left, each record read once.
#[cfg(target_os = "linux")]
mod sim_one_toolchain_walk_retry;
mod sim_origin;
/// The crates ADR 0052 plans, held to CODEBOOK.md and the workspace members.
mod sim_planned_crates;
mod sim_policy_properties;
/// It drives the `ci_changes` fixture, which runs under bash.
#[cfg(unix)]
mod sim_pr_routing;
/// The `ci-receipt` write against a neighbour that holds its temporary names.
mod sim_receipt_temp;
/// `acceptance-receipts` on the hosts, zones, `PATH`s and command lines a receipt meets.
#[cfg(unix)]
mod sim_receipts_host;
/// `acceptance-receipts` running nextest itself, through a fake `cargo`.
#[cfg(unix)]
mod sim_receipts_nextest;
/// `acceptance-receipts` reading garbled, cut, forged and look-alike JUnit shards.
#[cfg(unix)]
mod sim_receipts_reports;
/// The invariants lane's register discovery on planted crate trees, links and locks included.
#[cfg(unix)]
mod sim_register_discovery;
mod sim_register_policy;
/// The release cut, driven whole: one plan moves every pin, and only the pins.
mod sim_release_cut;
/// The release cut's bounds, refusals and grammars, each driven on its own branch.
mod sim_release_cut_edges;
/// Two writers over one tree: the lock, and a changed file refused before any write.
mod sim_release_cut_writers;
/// Every release pin site held to the member manifests under seeded drift.
mod sim_release_pins;
/// A renamed package restarted: every pin of it moves lower, and only its pins.
mod sim_release_restart;
/// A member that emits a renamed crate's paths moves major with the rename.
mod sim_rename_majors;
mod sim_requirements_pages;
#[cfg(feature = "lgwks")]
mod sim_retire;
/// A chatty registry client, a forged pin move, and a lost reply at every call.
#[cfg(unix)]
mod sim_rust_release_adversary;
/// A new stable Rust moved through the tree and queued with no person.
#[cfg(unix)]
mod sim_rust_release_bump;
/// The same bump and job under failed writes, odd spellings and a dropped merge.
#[cfg(unix)]
mod sim_rust_release_bump_hostile;
/// A Windows checkout, a rebuilt image, a 502 and a reordered channel file.
#[cfg(unix)]
mod sim_rust_release_bump_stories;
/// Words that spell the release and are no pin, and changes nobody can see.
#[cfg(unix)]
mod sim_rust_release_bystanders;
#[cfg(unix)]
mod sim_rust_release_jobs;
mod sim_secrets_family;
mod sim_secrets_stories;
mod sim_seed_draws;
/// The `skill-hygiene` lane, driven through `ci-local` on seeded skill trees.
#[cfg(unix)]
mod sim_skill_hygiene;
#[cfg(feature = "sqlite")]
mod sim_sqlite_first_open;
/// The parity gate and the local runner over a tree whose workflows pin no nightly.
#[cfg(unix)]
mod sim_toolchain_gate;
/// The `hosted-rust` action's kept toolchain: which entry a job names, and what a restore exports.
#[cfg(unix)]
mod sim_toolchain_kept;
/// Every step that reads rustup, with a counting download server behind it.
#[cfg(unix)]
mod sim_toolchain_kept_autoinstall;
/// The same steps against a cut-short restore and a runner with no entry.
#[cfg(unix)]
mod sim_toolchain_kept_hostile;
/// The kept entry under the cache pruner, a dead restore and forged inputs.
#[cfg(unix)]
mod sim_toolchain_kept_worst;
/// The `hosted-rust` action's resolve and install steps once the nightly is named in `rust-toolchain.toml` alone.
#[cfg(unix)]
mod sim_toolchain_resolve;
mod sim_vendor_coverage;
/// One exact release of every action in every file, and a hash that is the release it says.
mod sim_workflow_action_pins;
/// No workflow token passes its ceiling, and no fork's code runs in its context.
mod sim_workflow_trust;
/// The workspace layer's pack and lay steps, run under bash with a real `cargo metadata`.
#[cfg(unix)]
mod sim_workspace_layer;
/// Which layer a row lays: only one built over the dependency build its target holds.
#[cfg(unix)]
mod sim_workspace_layer_present;
#[cfg(feature = "sqlite")]
mod sqlite_defaults;
/// Every `contract/PUBLIC_SURFACE.toml` row names a file in the tree.
mod surface_rows;
mod workspace_lock;
mod workstream_c;
