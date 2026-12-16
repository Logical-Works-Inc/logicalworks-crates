//! The four verbs on the bot's own tick state.
//!
//! `Bot` executes a spec by polling every source on every tick and
//! evaluating every condition on the freshly polled value. That is correct and
//! it re-derives an answer it already had: a source that did not move is
//! evaluated anyway. This module keeps the same four verbs and the same
//! `(condition, action)` tuples, and moves the *execution* onto change
//! detection: a source's revision steps only when its value moves, and a
//! condition is asked only of a source that moved.
//!
//! # The mapping
//!
//! | Verb | On this substrate |
//! |---|---|
//! | `GrantSet` | the tick state's `grants`: one authority per bot |
//! | `Observe` | a `chains` entry, committed by `observe_fold` |
//! | `Evaluate::check` | the change stamps: a revision bumped since the decision pass last ran |
//! | `Execute::execute_action` | `fire_plan`, whose effects run after the decision step |
//! | `Bot::tick()` | `EcsBot::tick_async`, one decision step between two awaited phases |
//!
//! # One execution path, and who drives it
//!
//! A tick is four phases, and only the middle one is a synchronous step:
//!
//! 1. **observe** — every source is polled, in bounded waves, awaited on the
//!    caller's executor.
//! 2. **decide** — one decision step folds those observations into the tick
//!    state (committing each value and bumping its revision where it moved) and
//!    records the effect program for this tick.
//! 3. **act** — the recorded effects run in declaration order, awaited on the
//!    caller's executor.
//! 4. **report** — the count and the first failure are written back.
//!
//! `EcsBot::tick_async` is the whole of it, and it is the way to run a bot
//! from async code: the verb futures are awaited *by* the caller's runtime, so
//! a source that waits on a timer, a socket, or a sibling task has a driver
//! making progress underneath it. `EcsBot::tick` is a synchronous adapter
//! over the same four phases for verbs that need no reactor; it is refused,
//! not hung, when an async runtime is already driving the calling thread.
//!
//! # One semantic delta, stated rather than discovered
//!
//! `Bot::tick` evaluates a condition on **every** tick.
//! `EcsBot::tick` evaluates it only on a tick where the observed value
//! **moved**. For a condition that stays true ("status is 500" while the
//! endpoint stays down) the first fires on every tick and the second fires
//! once, on the transition. That is the point of the substrate, and it is a
//! behaviour change rather than a re-implementation: a bot that must act on a
//! *held* state belongs on `Bot`, and a bot that acts on a *transition* belongs
//! here.
//!
//! # Work outlives the change filter
//!
//! A moved revision says a chain is *eligible*; it is not a record of what
//! still has to happen. Committing the revision and then failing halfway marks
//! the source handled, so the entries the failure skipped are never reached on
//! an unchanged source, and a failure in the first chain stops every later
//! chain as well, because the loop that stops is outside the per-chain one.
//!
//! Eligible work therefore lives in its own structure — the ledger — keyed by
//! `(chain, entry)` and by the revision that made it due, and `fire` walks
//! *that* rather than the change set. The filter is consulted only to open a
//! transition; a chain with work outstanding is walked on every tick until the
//! work is settled, whether or not its source moves. One transition per chain
//! at a time: a source that moves again while its work is outstanding joins the
//! transition in progress, because the observed value is the only one the
//! substrate keeps (`Box<dyn Any>` is compared, not cloned) and a second
//! transition would replay effects the first already acknowledged.
//!
//! An entry is never skipped to reach a later one. The walk resumes at the
//! first entry that is not resolved and stops at the first it cannot settle, so
//! an effect that already happened is never replayed to get past a successor —
//! the failure mode where retrying a refused second entry duplicates the first
//! entry's merge. An entry that *may* have happened
//! ([`KernelError::EffectIndeterminate`](crate::error::KernelError::EffectIndeterminate)) is held outright: it is attempted again
//! only when the caller supplies evidence, through `EcsBot::resolve_effect`.
//!
//! A tick is clean only when nothing is left holding a transition. When
//! something is, `EcsBot::tick` reports it — the entry, what is holding it, how
//! many entries are outstanding — so a clean subsequent tick cannot be read as
//! "the transition was handled". An error a source or an action produced keeps
//! precedence over that report, because it carries the typed variant a retry
//! classifier reads; the abandonment it caused is named by `EcsBot::pending`,
//! which lists every entry that is not finished, given-up entries included, with
//! the reason and the source revision. A tick that gives up on work is never
//! clean, and an entry it gave up on is never silently dropped.
//!
//! # A restart continues the record rather than the process
//!
//! `EcsBot::tick` is not a boundary the run has to survive: the journal is.
//! Every dispatch appends `IntentAdmitted` and `DispatchPrepared` *before* the
//! effect exists to hand over, so a process that dies mid-attempt leaves a
//! record of an attempt with no outcome behind it — and
//! `EcsBot::into_journal` is how a host carries that record into the next
//! process. Assembly folds in every attempt the record names, and the three
//! decisions it takes are deliberately different from one another:
//!
//! - **Outcome unknown** — nothing established whether the bytes arrived, so
//!   the action is *held*. The walk stops at it rather than beginning another
//!   attempt, the tick reports
//!   [`EcsError::PendingTransition`](crate::ecs::EcsError::PendingTransition), and
//!   the key a caller settles by is on the report.
//! - **Outcome landed** — the effect is done for the generation its key names,
//!   so the walk retires the entry rather than dispatching it again. That
//!   retirement is scoped to the generation: a source that moves opens the next
//!   one, and new work, which is the only thing that may legitimately re-run an
//!   acknowledged action.
//! - **Outcome missing or negative** — an admitted intent that was never handed
//!   over, or a delivery that was established not to have happened. Neither
//!   leaves anything held, so the entry is eligible again — under a *new*
//!   attempt identity, because the journal's ladder allows one walk per key and
//!   the attempt the record already holds cannot be minted twice.
//!
//! # Limits
//!
//! A panic that unwinds out of an action's future unwinds out of `fire` and out
//! of `tick` with it. The walk holds the chain's transition while it runs, so
//! that unwind loses the transition for the chain in flight — the entries it had
//! already resolved with it. Nothing in this module catches an unwind, and the
//! in-flight record it writes before an attempt (`EntryState::Unrecorded`) is
//! therefore durable for a tick that returns, not for a thread that panics. A
//! caller that catches an unwind around `tick` must treat that chain's work as
//! unknown rather than as handled.
//!
//! # Why the tick owns its state
//!
//! Until W3 (#1003) this ran on a `bevy_ecs` world, and what that engine's own
//! rules allowed is what shaped it. A `Box<dyn Any>` is not `Send`, so every
//! verb and value lived in a `NonSend` resource that only an exclusive system
//! can reach; a `Commands` write with no ordered successor was dropped under a
//! stepped `Schedule::run`, so every effect was a direct write; the two systems
//! were chained, so nothing ran in parallel. Every system exclusive, every
//! resource reached by a type-map lookup, one thread: the engine's scheduler
//! and storage bought nothing the tick used. The state is now one struct
//! (`state::TickState`), the schedule is two calls in a fixed order, and
//! `Changed<Revision>` is a column of change stamps that answers by bevy's rule:
//! `ecs/tests/sim_state.rs` runs bevy beside it as the oracle over 2,048 seeded
//! runs.
//!
//! # One path
//!
//! This is how a bot executes, not a candidate the caller may decline. The
//! `ecs` feature is on by default: `Bot` *is* this, and the project's build and
//! test gate compiles and tests it like any other code. A process-only build
//! opts out with `--no-default-features` (#687).
//!
//! # Failure ordering
//!
//! The decision step returns nothing, so a failure at tick time is parked in
//! the tick state's `error` and surfaced by `EcsBot::tick`: the same error
//! ordering `Bot::tick` documents, where the first error in declaration order
//! is returned.

// The world layer's one error: what the verbs, the spec and the substrate refuse with (#990).
mod error;
/// The per-stage tick profiler. Compiled out entirely without the default-off
/// `profile` feature: every charge site in this file sits behind the same
/// `cfg`, so a build without it reads no clock and does no per-stage arithmetic.
#[cfg(feature = "profile")]
mod profile;
#[cfg(feature = "profile")]
pub use profile::{TickProfile, TickStage};

// The substrate, behind `ecs` (#687).
#[cfg(feature = "ecs")]
mod admit;
#[cfg(feature = "ecs")]
mod bot;
#[cfg(feature = "ecs")]
mod bot_poll;
#[cfg(feature = "ecs")]
mod bot_run;
#[cfg(feature = "ecs")]
mod builder;
#[cfg(feature = "ecs")]
mod effects;
#[cfg(feature = "ecs")]
mod entry;
#[cfg(feature = "ecs")]
mod fold;
#[cfg(feature = "ecs")]
mod ledger;
// Spec chains turned into erased chains, every unmet need recorded.
#[cfg(feature = "ecs")]
mod materialize;
// Requests into the world: the HTTP edge's events (ADR 0006 R4). Gated with
// the edge, its one producer.
#[cfg(feature = "edge")]
mod requests;
// A consumer's fold over its own record journal, one row per key (#877).
#[cfg(all(feature = "ecs", feature = "wire"))]
mod projection;
#[cfg(feature = "ecs")]
mod resources;
// Runs into the world: the admitted and settled events (ADR 0006 R3).
#[cfg(feature = "ecs")]
mod runs;
// Wakes and deadlines: which sources a tick polls, and when a tick is due (ADR
// 0006 R5).
#[cfg(feature = "ecs")]
mod wake;
#[cfg(feature = "ecs")]
mod watchdog;
// The admitted-input identity the registry derives for `script` and
// `inspect` as well as the substrate.
#[cfg(any(feature = "ecs", feature = "script", feature = "inspect"))]
mod identity;
#[cfg(feature = "ecs")]
mod scope;
// The tick's owned state: the revisions and the change stamps that replace
// `Changed<Revision>` (W3, #1003).
#[cfg(feature = "ecs")]
mod state;
// The vocabulary the substrate reports in, built in every configuration.
mod work;
// Entity UUID and tenant-scoped FoundationDB tuple entity index (#851).

#[cfg(feature = "edge")]
pub(crate) use crate::cell::SubmitRefused;
pub use crate::journal::EffectEvidence;
#[cfg(feature = "ecs")]
pub use bot::EcsBot;
#[cfg(feature = "ecs")]
pub use builder::EcsBuilder;
#[cfg(feature = "ecs")]
pub use builder::EcsObserveBuilder;
pub use error::EcsError;
pub use lgwks_std::retry::RetryPolicy;
#[cfg(all(feature = "ecs", feature = "wire"))]
pub use projection::{ProjectionError, RecordFold, RecordProjection};
#[cfg(all(feature = "edge", test))]
pub(crate) use requests::RequestRefused;
#[cfg(feature = "edge")]
pub(crate) use requests::{MAX_TENANTS, valid_tenant};
#[cfg(feature = "edge")]
pub use requests::{Request, RequestCounts, RequestFeed, Response};
#[cfg(feature = "ecs")]
pub use resources::ForcedRefresh;
#[cfg(feature = "ecs")]
pub use resources::StalledSource;
#[cfg(feature = "ecs")]
pub use resources::SupersededObservation;
#[cfg(feature = "ecs")]
pub use resources::TickReport;
#[cfg(all(feature = "ecs", feature = "script"))]
pub(crate) use runs::RunFeedError;
#[cfg(all(feature = "ecs", feature = "sync"))]
pub(crate) use runs::RunTicket;
#[cfg(feature = "ecs")]
pub use runs::{RunCounts, RunFeed, RunOutcome, SettledRun};
#[cfg(feature = "ecs")]
pub use scope::EffectScope;
#[cfg(all(feature = "ecs", feature = "ephemeral"))]
pub use scope::EphemeralError;
#[cfg(feature = "edge")]
pub(crate) use wake::NextTick;
#[cfg(feature = "ecs")]
pub use wake::WakeHandle;
#[cfg(feature = "ecs")]
pub use watchdog::DEFAULT_POLL_DEADLINE;
#[cfg(feature = "ecs")]
pub use watchdog::MAX_POLL_DEADLINE;
pub use work::AbandonReason;
#[cfg(any(feature = "ecs", feature = "script", feature = "inspect"))]
pub(crate) use work::AdmittedInput;
pub use work::PendingWork;
pub use work::TransitionHold;
pub use work::WorkId;
#[cfg(any(feature = "ecs", feature = "script", feature = "inspect"))]
pub(crate) use work::identify_output;
#[cfg(any(feature = "ecs", feature = "script", feature = "inspect"))]
pub(crate) use work::same_output;

#[cfg(all(test, feature = "ecs"))]
pub(super) mod tests;
