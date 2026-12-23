//! Integration tests for `lgwks_deps`, linked as one binary (#272).
//!
//! One link and one test-binary start per crate instead of one per file.
//! Each former `tests/<name>.rs` is the module `<name>` here, so a filter on
//! `test(/^<name>::/)` selects what `--test <name>` used to, and the
//! `sim_*` module paths are what the simulation-evidence lane counts.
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

/// A job's matrix rows and the `if:` of a step read three-valued.
#[path = "../support/workflow_cond.rs"]
mod workflow_cond;

/// What each job uploads, what each job downloads, and the checkouts between.
#[path = "../support/workflow_flow.rs"]
mod workflow_flow;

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

/// A fake repository's `gh`, kept in files, for the warm workflow's simulations.
#[cfg(unix)]
#[path = "../support/dependabot_fake_gh.rs"]
mod dependabot_fake_gh;
/// A repository, a runner and the warm workflow's two scripts, for the simulations.
#[cfg(unix)]
#[path = "../support/dependabot_rig.rs"]
mod dependabot_rig;
/// A cache store, a run history and a fake `gh`, and the pruner's step run against them.
#[cfg(unix)]
#[path = "../support/prune_world.rs"]
mod prune_world;
/// A runner's world for the toolchain warm: its steps under bash, a fake `rustup`, a calendar.
#[cfg(unix)]
#[path = "../support/warm_world.rs"]
mod warm_world;
/// A checkout, a layer and the workspace layer's steps run under bash, for the adversary families.
#[cfg(unix)]
#[path = "../support/ws_layer_world.rs"]
mod ws_layer_world;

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
mod sim_advisories_audit;
mod sim_advisories_cli;
mod sim_agent_start_page;
/// The paths of main's dependency build, held to what rust-cache saved, run under bash.
#[cfg(unix)]
mod sim_base_paths;
/// The pruner over a deferred verdict, a liar's cap, shed order and families the first family missed.
#[cfg(unix)]
mod sim_cache_budget_adversary;
/// The cache pruner's step over the workspace layers and the budget, against a stand-in `gh`.
#[cfg(unix)]
mod sim_cache_budget_layers;
/// The cache pruner against a fake `gh`: a warm set lives until its bump lands.
#[cfg(unix)]
mod sim_cache_budget_warm;
/// The runtime census held to its own totals and to the source tree.
mod sim_census_runtime;
/// `check`'s report layer held fail-closed in both output modes.
mod sim_check_report;
#[cfg(unix)]
mod sim_churn_slot;
/// The consolidated ci.yml: a pull request's job budget, the ruleset's check names, the verdict's needs, the test groups and the app journeys.
#[cfg(unix)]
mod sim_ci_consolidation;
/// The consolidated ci.yml's hand-offs: JUnit reports, simulation listings and the lane steps that replaced two check rows.
#[cfg(unix)]
mod sim_ci_consolidation_flows;
/// Only the bot's pull requests reach the merge token, and the token reaches one `gh` call.
mod sim_dependabot_merge;
/// The merge workflow's group, triggers, time bound and the dependency hold it leans on.
mod sim_dependabot_merge_bounds;
/// The gate's binary over the merge workflow and the gate steps, broken one way at a time.
mod sim_dependabot_merge_gate;
/// The gate's binary over spellings and places the merge workflow's own tests did not name.
mod sim_dependabot_merge_gate_evasion;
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
/// Mangled values, the guards and the names that join the warm workflow's files.
#[cfg(unix)]
mod sim_dependabot_warm_hostile;
/// Drawn repositories for the warm workflow, judged by a model written from the story.
#[cfg(unix)]
mod sim_dependabot_warm_model;
/// The warm workflow against a repository that answers like GitHub does.
#[cfg(unix)]
mod sim_dependabot_warm_world;
mod sim_dependency_policy;
/// Every indexed member held to the docs.rs lane under seeded drift.
mod sim_docs_index;
mod sim_freshness_cli;
/// The gate's binary held to a real bash: a step body it passes exits non-zero after a failed check.
#[cfg(unix)]
mod sim_gate_shell_adversary;
/// The gate's binary over `set` lines, branches and arms, against a bash with errexit on or off.
#[cfg(unix)]
mod sim_gate_shell_errexit;
/// The gate's binary over the `run:` spellings YAML folds, seeded bodies, and oversized steps.
#[cfg(unix)]
mod sim_gate_shell_family;
/// The gate's binary over the step and job keys that skip or forgive a check, and the curl deadline.
mod sim_gate_workflow_keys;
mod sim_invariant_register;
mod sim_job_budget;
mod sim_job_limits;
/// The kache install step run under bash against a model of the release server.
#[cfg(unix)]
mod sim_kache_install;
/// The docs' kache release numbers held to the release the install step downloads.
#[cfg(unix)]
mod sim_kache_pin_docs;
/// The kache wrapper step run under bash: one writer per build, none for a pull request.
#[cfg(unix)]
mod sim_kache_wrapper;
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
/// The workspace simulations start first under a real nextest run of the repository's config.
#[cfg(unix)]
mod sim_nextest_priority;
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
mod sim_seed_draws;
/// The `skill-hygiene` lane, driven through `ci-local` on seeded skill trees.
#[cfg(unix)]
mod sim_skill_hygiene;
#[cfg(feature = "sqlite")]
mod sim_sqlite_first_open;
/// The shipped `check-target-matrix` driven over fake rustc, rustup and cargo: which targets a run checks, each once.
#[cfg(unix)]
mod sim_target_matrix_run;
/// The parity gate over trees whose release pins are switched off, built before, or hidden in spellings and files rule 4 may not read.
#[cfg(unix)]
mod sim_toolchain_adversary_gate;
/// The CI image's registry check, its job's events, its lookup and its routing, under hostile registries and events.
#[cfg(unix)]
mod sim_toolchain_adversary_image;
/// The parity gate and the local runner over a tree whose workflows pin no nightly.
#[cfg(unix)]
mod sim_toolchain_gate;
/// The CI image's tag and build once the nightly comes from `rust-toolchain.toml`.
#[cfg(unix)]
mod sim_toolchain_image;
/// The committed `rust-toolchain.toml` held to `rustup` itself, for every file a bump can leave and every day it can land on.
#[cfg(unix)]
mod sim_toolchain_pin_bump;
/// Every spelling by which a release job could reach the pinned nightly past the gate, and every hidden release pin.
#[cfg(unix)]
mod sim_toolchain_pin_reach;
/// The `hosted-rust` action's resolve and install steps once the nightly is named in `rust-toolchain.toml` alone.
#[cfg(unix)]
mod sim_toolchain_resolve;
/// The toolchain gate and install step over composite actions in odd places, key cases, comments, empty pins, extra steps, CRLF and a second reader of the lane table.
#[cfg(unix)]
mod sim_toolchain_stranger;
/// The toolchain gate over the install step's reader of the lane table, an unreadable workflow and steps written flush with their key.
#[cfg(unix)]
mod sim_toolchain_stranger_reader;
/// The toolchain gate over every spelling of a local action's path the runner follows.
#[cfg(unix)]
mod sim_toolchain_stranger_uses;
/// Every reader of the toolchain file and the warm over drawn files: decoy tables, refusals in the runner's words, the pin check, and the warm's faults.
#[cfg(unix)]
mod sim_toolchain_table_readers;
/// The compiler step's walk over a tree a daemon prunes, under finds that lose the race a seeded number of times.
#[cfg(target_os = "linux")]
mod sim_toolchain_walk_races;
/// The toolchain warm step under bash: a real nightly bumps the date alone, anything else is refused.
#[cfg(unix)]
mod sim_toolchain_warm;
/// What a warm run does to the jobs after it: events, landings, the resolve step, the dispatch form.
#[cfg(unix)]
mod sim_toolchain_warm_run;
/// The toolchain gate over escaped paths, last-wins deadlines, a reformatted lane table, a hand-typed channel and a nightly in an expression.
#[cfg(unix)]
mod sim_toolchain_worst_day;
/// The gate's `curl` deadline rule over a zero deadline, a swallowed deadline and a hidden fetch.
#[cfg(unix)]
mod sim_toolchain_worst_day_curl;
/// The steps that read `rust-toolchain.toml` over files whose first channel is another table's.
#[cfg(unix)]
mod sim_toolchain_worst_day_readers;
mod sim_vendor_coverage;
/// The cache pruner over failed reads, evictions, copies, a draining `gh` and drawn histories.
#[cfg(unix)]
mod sim_warm_prune_adversary;
/// The warm step over toolchain files of any bytes and years no nightly had.
#[cfg(unix)]
mod sim_warm_step_adversary;
/// One exact release of every action in every file, and a hash that is the release it says.
mod sim_workflow_action_pins;
/// No two matrix rows upload one artifact name.
mod sim_workflow_artifacts;
/// The update bot reads every directory a remote `uses:` lives in.
mod sim_workflow_bot;
/// A download waits for the job that uploads it and survives a checkout.
mod sim_workflow_reads;
/// No workflow token passes its ceiling, and no fork's code runs in its context.
mod sim_workflow_trust;
/// A `with:` key is an input its pinned action declares.
mod sim_workflow_with_inputs;
/// The workspace layer's pack and lay steps, run under bash with a real `cargo metadata`.
#[cfg(unix)]
mod sim_workspace_layer;
/// The lay step over clocks, links, names and caches the first family did not draw.
#[cfg(unix)]
mod sim_workspace_layer_lay_adversary;
/// The pack step over runners, names and trees the first family did not draw.
#[cfg(unix)]
mod sim_workspace_layer_pack_adversary;
/// Which layer a row lays: only one built over the dependency build its target holds.
#[cfg(unix)]
mod sim_workspace_layer_present;
/// The same choice over cache names, locales and timelines the first family did not draw.
#[cfg(unix)]
mod sim_workspace_layer_present_adversary;
/// The same choice over cache timelines the first family did not draw.
#[cfg(unix)]
mod sim_workspace_layer_present_timeline;
/// It reads the rows `sim_pr_routing` parses.
#[cfg(unix)]
mod sim_workspace_slices;
#[cfg(feature = "sqlite")]
mod sqlite_defaults;
/// Every `contract/PUBLIC_SURFACE.toml` row names a file in the tree.
mod surface_rows;
/// No workflow step idles: a `sleep` in CI spends the run's 300 s wall on nothing.
mod workflow_idle_sleeps;
mod workspace_lock;
mod workstream_c;
