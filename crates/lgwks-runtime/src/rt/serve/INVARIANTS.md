# `lgwks_runtime` invariants: serving and tenancy

The `lgwks_runtime` rules for the edges, serve, apps, tenants, budgets, brokers and capabilities, one short line per
rule: rule · why · enforced by. The crate's other subjects are listed in [`INVARIANTS.md`](../../../INVARIANTS.md),
and the rest is in the root [`INVARIANTS.md`](../../../../../INVARIANTS.md).

- **INV-BOT-10** External handoffs are admitted on the real dispatch path, and locator-ladder eligibility is enforced. · why: fff9d335, da0a3471 (#116)
- **INV-BOT-31** `Supervisor::snapshot` reads the owner's own admission state, and its capped listing counts what it dropped. · why: #152 · enforced by: `tests/it/inspect_contract.rs`
- **INV-BOT-32** `Scope::require` refuses a missing capability at the reaching step as one `FlowError::Blocked`. · why: #87 T23 · enforced by: `tests/it/repair.rs`
- **INV-BOT-38** A first-step reach declared with `Task::requiring` is `Blocked` before its body at no cost. · why: #87 T23 · enforced by: `the_step_that_reaches_is_the_step_that_blocks`
- **INV-BOT-151** `Supervisor::with_tenancy` admits by deficit round robin, so no tenant passes its ceiling. · why: #268 · enforced by: `tests/it/sim_tenancy_model.rs`
- **INV-BOT-154** A credential lifetime runs on the declared clock, and a lapsed proof is `CredentialExpired`. · why: #278 · enforced by: `tests/it/sim_credential.rs`
- **INV-BOT-162** A retrying proxy reuses each key and payload byte for byte, so the upstream applies each key once. · why: #278 · enforced by: `tests/it/sim_retry_proxy.rs`
- **INV-BOT-171** A host's runs share one retry budget whose credit expires and never pools past twice the reserve. · why: #647 · enforced by: `src/script/sim_policy.rs`
- **INV-BOT-178** A `RequestFeed` hands a request only its tenant's cell and sheds a full mailbox as `503`. · why: ADR 0006 · enforced by: `src/ecs/requests/sim_requests.rs`
- **INV-BOT-180** A panicking message rebuilds only its tenant, without the message, and is answered `500`. · why: #790 · enforced by: `src/cell/sim_cell.rs`
- **INV-CELL-SUPERVISOR-1** A panic in a tenant's code ends one worker, and a new one takes its tenants and queue; every job hears one answer, and 64 in a minute is `503`. · why: ADR 0053, #1006 · enforced by: `cell::host::sim_supervisor`
- **INV-APP-PANIC-1** An effect whose provider panics is answered `Unavailable` and never served again; the message and its other effects stand, and the panic ends no worker or pool thread. · why: ADR 0053, ADR 0134 · enforced by: `a_panicking_provider_leaves_its_worker_and_neighbours_whole`, `sim_effects_liar_upstream_a_panic_costs_its_effect_and_no_thread`
- **INV-APP-EFFECT-1** No provider call runs on a cell worker, and a worker never waits for a pool. · why: #816, ADR 0134 · enforced by: `sim_effects_neighbour_a_blocked_service_never_holds_another_tenant`, `sim_effects_neighbour_a_full_pool_refuses_at_once_and_recovers`
- **INV-APP-EFFECT-2** An open host tells an effect's `on` handler its answer or a refusal that says why, whatever the mailbox holds; only refusals past 4,096 owed to one tenant are dropped, warned and counted. An answer waiting for room gets it as the worker ends each message. · why: #816 · enforced by: `app::sim_effects`, `sim_effects_queue_jumper_a_worker_in_a_full_batch_makes_room_as_it_goes`
- **INV-APP-EFFECT-3** One tenant's effects other than commands run one at a time in log order, and its handler hears of those that ran in that order; a dying pool thread passes the turn on. · why: ADR 0134 · enforced by: `sim_effects_wrong_order_one_tenants_effects_run_one_at_a_time_in_order`, `app::sim_effects_order`
- **INV-APP-EFFECT-4** A command starts only after the other effects returned in front of it in its message have ended or been refused, and is not refused for room once handed over; a close answers it. · why: ADR 0134 · enforced by: `app::sim_effects_order`
- **INV-APP-EFFECT-5** A request's reply does not wait for its own effects; only a command holds it. · why: ADR 0134 · enforced by: `sim_effects_order_a_reply_is_heard_before_its_own_effects_run`, `tests/it/app_approvals.rs`
- **INV-BOT-181** An `App` decodes a body before its handler, and an effect needs a granted cap. · why: #791 · enforced by: `src/app/sim_app.rs`
- **INV-BOT-185** `serve` takes the tenant from the authenticated path and runs each request key once. · why: #782 · enforced by: `tests/it/sim_serve.rs`
- **INV-BOT-188** A model-written plan is admitted against the tenant's `Surface` and runs as compiled `script!` does. · why: #786 · enforced by: `tests/it/sim_apps.rs`
- **INV-BOT-190** The OpenAPI 3.1 document is emitted from the serve route registry. · why: #830 · enforced by: `tests/it/serve_openapi.rs`
- **INV-BOT-191** Capability tokens verify offline, attenuate only narrower, refuse a traversal resource segment, and end a denial at its rule. · why: #779, ADR 0067 · enforced by: `tests/it/cap_tokens.rs`, `tests/it/sim_cap_token_policy.rs`
- **INV-BOT-192** `IdempotentPost` is applied only on a 2xx, never follows a redirect, and leaves a 5xx or a failure after sending unsettled. · why: #910 · enforced by: `idempotent::sim_answer`, `tests/it/retry_proxy.rs`
- **INV-BOT-194** `Scope::require` fails closed: a scope no host admitted covers nothing, and a spawned step keeps its run's authority. · why: #909 · enforced by: `tests/it/sim_require_closed.rs`
- **INV-BOT-EDGE-TLS-1** A chain or key that cannot serve is refused by `Tls::from_pem` by name before any bind, and a caller that never finishes its hello holds no other caller. · why: #1042, ADR 0107 · enforced by: `sim_tls_a_chain_or_key_that_cannot_serve_is_refused_by_name`, `sim_tls_callers_that_never_say_hello_hold_no_one_else`
- **INV-BOT-EDGE-LIMITS-1** A tenant past its rate is `429` and past its in-flight cap `503`, each with `Retry-After`, before its body is read or queued, and no neighbour is touched. · why: #1042, ADR 0107 · enforced by: `sim_limits_a_tenant_past_its_rate_is_answered_429_and_others_are_not`, `sim_limits_a_tenant_at_its_in_flight_cap_is_answered_503_until_one_ends`
- **INV-BOT-EDGE-CONN-1** Every edge serves through `rt::conn`: no connection is accepted past `min(10,000, soft limit - 256)`, and a head past 20 s, an idle past 90 s or a body stalled 30 s closes its connection, counted by reason. · why: #1199, ADR 0111 · enforced by: `sim_conn_clocks_match_the_model`, `sim_conn_a_trickled_head_ends_at_its_clock`, `sim_conn_the_cap_holds_and_a_close_frees_a_slot`, `sim_conn_a_stalled_body_ends_at_its_clock`
- **INV-EDGE-1** Both edges answer `/healthz` themselves, and authentication runs before the verb. · why: #879 · enforced by: `tests/it/sim_app_edge.rs`
- **INV-EDGE-2** An `App` answers `415` to a body not declared JSON, before a handler runs. · why: a cross-site `text/plain` post, CWE-352 · enforced by: `a_body_that_is_not_declared_json_is_415`
- **INV-COMMAND-1** A request held across a command is answered on every path, and a rebuild never reruns it. · why: #898 · enforced by: `app::sim_command`
- **INV-BUDGET-1** An effect past its tenant's budget is refused `app.budget` and never served; no tenant spends another's. · why: #1042 · enforced by: `app::sim_budget`
- **INV-SERVE-1** A served run belongs to the serve, so a client that hangs up never abandons it, and a drain joins or aborts every one. · why: #1008 · enforced by: `tests/it/sim_serve_hop.rs`, `rt::serve::runs`
- **INV-SERVE-2** One tenant's host build never holds another tenant, each tenant's host is built once, and a serve holds at most 1,024 tenants, refusing the next as `TooManyTenants`. · why: #1008 · enforced by: `rt::serve::hosts`
- **INV-SERVE-3** Each route's task is built once at start, serves every tenant its own input, and only the body is a request's identity. · why: #1008 · enforced by: `rt::serve::table`, `rt::serve::ingress`
- **INV-SERVE-4** A request's run id and input digest are pinned bytes, so a hash change cannot orphan a stored receipt. · why: #1008 · enforced by: `task::request::tests`
- **INV-SERVE-5** A serve's ephemeral run store is removed when the serve returns, though a run or a connection still holds its state. · why: #1128 G2, PR #1129's Linux CI · enforced by: `an_ephemeral_store_goes_when_the_serve_returns_though_a_run_holds_on`
- **INV-OBSERVE-1** An app's observer hears every answer once or counts it missed, with no raw path, and cannot stall, change or end the edge. · why: #1177, ADR 0095 · enforced by: `app::sim_observe`
- **INV-APPS-STORE-1** The plan store keeps 4 plans per tenant no neighbour can take, shares 4,096 past the floors, and caps tenants at 1,024 and plans at 8,192. · why: #889 · enforced by: `sim_apps_store_neighbour_full_tenants_never_refuse_a_new_tenants_floor`
- **INV-FENCE-1** A broker refuses a reach in one fixed order: closed, revoked, stale, spent. · why: #876 · enforced by: `tests/it/sim_broker_fence.rs`
