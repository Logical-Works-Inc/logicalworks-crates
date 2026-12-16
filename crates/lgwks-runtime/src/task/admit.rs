//! Admission: the synchronous entry on the process driver, the budget a run is
//! charged to, and the values a finished or declined run is assembled from.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::cap::{Cap, Deficit, Shortage, uncovered};
use crate::effect::RunId;
use crate::gate::GrantSet;
use crate::registry::DomainRegistry;
use crate::rt::clock::{Clock, TimeSource};
use crate::rt::runtime::Handle;
use crate::rt::sync::{OwnedSemaphorePermit, Semaphore};
use crate::rt::time;
use crate::script::run_store::AuthorityCheck;
use crate::script::{FlowError, Scope, TrailEntry};

use super::host::Installation;
use super::name::TaskName;
use super::{
    BODY_STEP, Disposition, EffectKnowledge, HELD_PERMITS, Host, HostError, RepairTicket, Report,
    Task, Ticket,
};

impl Host {
    /// Run `task` over `input` from synchronous code, driving it on the process
    /// driver.
    ///
    /// The driver is built once per process and shared, so repeated calls, and
    /// other hosts, do not pay a runtime each. Inside an existing runtime this **refuses**
    /// rather than parking the calling thread: parking a thread that owns a
    /// reactor is a deadlock, not a slow call, so it returns
    /// [`HostError::InsideRuntime`] — the same verdict, and for the same
    /// reason, as the crate's synchronous tick. Await [`Host::run`] there
    /// instead.
    ///
    /// # Errors
    ///
    /// [`HostError::InsideRuntime`] when a runtime is already driving this
    /// thread; [`HostError::Runtime`] when the OS refuses the runtime's driver
    /// resources.
    pub fn block_on<I, O, F, Fut>(&self, task: &Task<F>, input: I) -> Result<Report<O>, HostError>
    where
        F: Fn(Scope, I) -> Fut,
        Fut: Future<Output = Result<O, FlowError>>,
    {
        // Checked before the reactor is taken, so the refusal cannot leave a
        // freshly built runtime behind for a caller that never used it.
        if crate::rt::runtime::inside_runtime() {
            let refusal = Err(HostError::InsideRuntime);
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "block_on: returning an error to the caller");
            return refusal;
        }
        let handle = self.reactor()?;
        Ok(handle.block_on(self.run(task, input)))
    }

    /// The process driver this host's synchronous runs drive on (ADR 0006
    /// decision 2): the host owns no runtime of its own.
    pub(super) fn reactor(&self) -> Result<Handle, HostError> {
        crate::rt::runtime::driver().map_err(|cause| HostError::Runtime { cause })
    }

    /// Wait for one of this host's permits, bounded by the run's deadline and
    /// cancellable by the host's stop.
    ///
    /// A nested run — one whose future already holds a permit for this host —
    /// acquires nothing and is charged to the permit its ancestor holds. That is
    /// the whole of the no-deadlock argument: a parent awaiting a child never
    /// holds the last permit while waiting, because it never waits for one.
    pub(super) async fn admit(
        &self,
        started_at: Duration,
        task: &TaskName,
    ) -> Result<Permit, AdmissionFailure> {
        // Both refusals here are distinct facts and both are reported as
        // `Refused`, never `Cancelled`: a run that never held a permit never ran
        // a body, so no step was entered and there is nothing that could have
        // been stopped mid-way. A `Cancelled` disposition means the run was
        // admitted and then stopped, which is a different thing to tell a
        // reader — and the reason this returns a [`Permit`] or a *timeout* is
        // that only a run which entered its body can be cancelled inside it.
        // Outside every scope a run holds nothing, so it is not nested.
        let nested = matches!(
            HELD_PERMITS.try_with(|held| held.contains(&self.inner.identity)),
            Ok(true)
        );
        if nested {
            return Ok(Permit::Charged);
        }
        if self.inner.token.is_cancelled() {
            let refusal = Err(AdmissionFailure::Refused(Refused {
                at: Arc::from(task.as_str()),
            }));
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "admit: returning an error to the caller");
            return refusal;
        }
        // The wait for a permit is bounded on the host's declared clock, charged
        // to the run's deadline: the same timeline the body's `within` reads, so
        // a simulation that advances the clock expires a queued run exactly and
        // two runs of one seed see one admission time. Boxed, so a nested run's
        // frame pays a pointer for the race rather than the race.
        let deadline = self.inner.limits.default_deadline();
        let remaining = deadline.saturating_sub(self.inner.clock.now().saturating_sub(started_at));
        let waiting = self
            .inner
            .token
            .run_until_cancelled(Semaphore::acquire_owned(Arc::clone(&self.inner.admission)));
        match Box::pin(within_budget(&self.inner.clock, remaining, waiting)).await {
            Some(Some(Ok(permit))) if !self.inner.token.is_cancelled() => Ok(Permit::Held(permit)),
            // A permit acquired after the stop is not an admission. The stop
            // ends the runs in flight, their permits go to the queued waiters in
            // release order, and a waiter polled before it observes the stop
            // finds a permit already assigned to it. Admitting it would count a
            // run that never ran as admitted, charge its root budget, and report
            // it `Cancelled` when its scope refuses entry. Which waiters get
            // there first is decided by the order the stop's wakes arrive in,
            // which the channel under the token does not fix, so the same
            // schedule could report the same run either way. Dropping the permit
            // hands it back and the run is `Refused`, whatever that order was.
            Some(Some(Ok(_after_the_stop))) => Err(AdmissionFailure::Refused(Refused {
                at: Arc::from(task.as_str()),
            })),
            // The semaphore is closed only if a `Host` closed it, and it never
            // does. Typed rather than panicked because the invariant that makes
            // this unreachable is a claim, not a proof, and a budget that is
            // closed is a fact the caller needs rather than a panic.
            Some(Some(Err(_closed))) => Err(AdmissionFailure::Failed(FlowError::failed(
                "the host's admission budget is closed",
            ))),
            Some(None) => Err(AdmissionFailure::Refused(Refused {
                at: Arc::from(task.as_str()),
            })),
            None => Err(AdmissionFailure::DeadlineExceeded(FlowError::TimedOut {
                at: Arc::from(BODY_STEP),
                after: deadline,
            })),
        }
    }

    /// Build the report for a terminal state.
    ///
    /// The single place a [`Report`] is assembled, because the field that must
    /// agree with the disposition — an output exactly when it succeeded, an
    /// error exactly when it did not — is the field a hand-written literal at
    /// three call sites would get wrong, and a report that disagrees with itself
    /// is the one thing a caller cannot detect from the type.
    pub(super) fn report<O>(&self, terminal: Terminal<O>) -> Report<O> {
        let Terminal {
            started_at,
            task,
            disposition,
            output,
            error,
            trail,
            run,
            needs,
            repair,
        } = terminal;
        let (trail, dropped_steps) = match trail {
            TrailSnapshot::Taken((entries, dropped)) => (entries, dropped),
            TrailSnapshot::Empty => (Vec::new(), 0),
        };
        let steps = trail.iter().map(TrailEntry::shared_path).collect();
        // The two claims a report makes about durability, both derived from one
        // fact — whether this host holds a store — so they cannot disagree. A
        // report with a store says how many records it has; one without says
        // `None`, which is the honest "nothing survived" rather than a count of
        // zero records that reads like a run that did nothing.
        let effects = match (run, self.inner.records.as_ref()) {
            (Some(run), Some(store)) => store.knowledge(run),
            _ => EffectKnowledge::None,
        };
        // A ticket names where a run stopped, so it exists for a stopped run
        // that has a store. A succeeded run has nothing to resume; a run with no
        // store has nothing to resume *from*. Both are absent, and a reader can
        // tell the two apart by `run_id`, which is the field that says whether
        // the run was durable at all.
        let ticket = run.and_then(|run| {
            if disposition.is_success() {
                return None;
            }
            Some(Ticket {
                run,
                tenant: self.inner.tenant.clone(),
                task: task.clone(),
                disposition,
                at: error
                    .as_ref()
                    .map(FlowError::at)
                    .filter(|path| !path.is_empty())
                    .map(Arc::from),
            })
        });
        Report {
            disposition,
            output,
            error,
            // Read on this host's clock: real time on a wall clock, the driven
            // counter on a virtual one, so a simulation owns the reported time.
            elapsed: self.inner.clock.now().saturating_sub(started_at),
            steps,
            trail,
            dropped_steps,
            progress_capacity: self.inner.limits.progress_capacity(),
            effects,
            tenant: self.inner.tenant.clone(),
            task,
            run,
            ticket,
            needs,
            repair,
        }
    }

    /// Move the counters for a run that has just taken a permit, and hand back the
    /// guard that undoes them.
    ///
    /// The guard is what makes the counters exact. A run that finishes normally,
    /// a run whose body fails, a run that is cancelled and a run whose future
    /// the caller drops while suspended all release through it, so `in_flight`
    /// returns to zero without any path having to remember to decrement it.
    pub(super) fn charge(&self, permit: Permit) -> AdmissionCharge<'_> {
        let held = matches!(permit, Permit::Held(_));
        if held {
            let live = self.inner.in_flight.raise();
            self.inner.peak_in_flight.raise_to(live);
        }
        // Every run is counted, admitted or charged: this is the number of tasks
        // the host actually ran, which is not the number of permits it took.
        self.inner.admitted.fetch_add(1, Ordering::Relaxed);
        AdmissionCharge {
            installation: &self.inner,
            permit,
            held,
        }
    }
}

/// Run `work` for at most `budget` on `clock`: `Some` with its output, or `None`
/// when the budget ran out first.
///
/// A wall clock's budget is the engine's timer. A virtual clock's is parked on
/// the clock until a caller advances it, which no engine timer can see, and a
/// real timer of the same length beside it is the watchdog `within` also arms,
/// so a virtual clock nobody advances still cannot hold a queued run forever.
/// The work is polled first, so a permit that is free is taken at a zero budget.
async fn within_budget<T>(
    clock: &Clock,
    budget: Duration,
    work: impl Future<Output = T>,
) -> Option<T> {
    match clock.source() {
        TimeSource::Wall => match time::timeout(budget, work).await {
            Ok(done) => Some(done),
            Err(elapsed) => {
                lgwks_std::trace::debug!(%elapsed, "admit: the wait for a permit outlived its budget");
                None
            }
        },
        TimeSource::Virtual => {
            let mut work = std::pin::pin!(work);
            lgwks_deps::tokio::select! {
                biased;
                done = &mut work => Some(done),
                () = clock.sleep(budget) => None,
                () = time::sleep(budget) => None,
            }
        }
    }
}

/// A high-water mark over an atomic counter.
///
/// The two operations a ceiling needs — raise to a new maximum, and lower by
/// one — are each written once here rather than at both call sites, so the
/// ordering and the "discard the previous value" shape cannot drift between the
/// path that takes a permit and the path that releases it.
#[derive(Default)]
pub(super) struct HighWater(AtomicUsize);

impl HighWater {
    /// Record that `live` tasks are in flight now.
    ///
    /// Relaxed throughout: these are counters read for reporting and for one
    /// assertion, not guards for anyone else's memory.
    pub(super) fn raise_to(&self, live: usize) {
        // Nothing closes an atomic, so the substitution always happens; the
        // previous value is bound and never read, which is how a returned value
        // is discarded without `let _ =` — the shape `let_underscore_must_use`
        // exists to refuse — or `drop` on a `Copy` value, which does nothing.
        let _previous = self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |peak| {
                (live > peak).then_some(live)
            });
    }

    /// The most tasks that were ever in flight at once.
    pub(super) fn get(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// One admitted run's claim on its host's budget.
///
/// Holds the permit a top-level run took and counts it down on drop. A nested
/// run holds nothing: it is charged to a permit its ancestor already holds, so
/// its drop has no permit to release and no count to undo.
pub(super) struct AdmissionCharge<'installation> {
    /// Where the counters live.
    pub(super) installation: &'installation Installation,
    /// The permit, for a run that took one.
    pub(super) permit: Permit,
    /// Whether `permit` is a real claim on the budget.
    pub(super) held: bool,
}

impl Drop for AdmissionCharge<'_> {
    /// Release the permit and undo the in-flight count.
    ///
    /// Infallible: releasing a permit and decrementing a counter cannot fail, and
    /// a panic in a destructor during an unwind would abort the process.
    fn drop(&mut self) {
        // Taking the permit out and dropping it is the release: an
        // `OwnedSemaphorePermit` returns its slot when it is dropped, and this
        // reads the field the type exists to hold, so nothing here is a
        // no-op that only looks like a release.
        if let Permit::Held(permit) = std::mem::replace(&mut self.permit, Permit::Charged) {
            drop(permit);
        }
        if self.held {
            // The count was raised before this guard was built and nothing else
            // lowers it, so the substitution always succeeds. It is written
            // through the same [`LiveRuns`] the raise path uses, so the two
            // cannot drift on ordering or on how the previous value is handled.
            self.installation.in_flight.release_one();
        }
    }
}

/// The runs live on one host: the count of top-level runs holding a permit, and
/// the table of runs a resume holds.
///
/// One type for the raise and the release, because a count that is written in
/// two places with two orderings is a count whose two paths can disagree — and
/// the disagreement is invisible until the ceiling stops bounding anything. The
/// claims ride here because both are the host's record of what is running now,
/// and a host gains no second field to forget to build.
pub(super) struct LiveRuns {
    /// Top-level runs holding a permit.
    permits: AtomicUsize,
    /// Runs a resume holds.
    claims: RunClaims,
}

impl LiveRuns {
    /// No runs live, and a claim table of at most `claim_ceiling` runs.
    pub(super) fn with_claim_ceiling(claim_ceiling: usize) -> Self {
        Self {
            permits: AtomicUsize::new(0),
            claims: RunClaims::with_ceiling(claim_ceiling),
        }
    }

    /// Take `run` for `tenant` until the returned guard drops.
    ///
    /// # Errors
    ///
    /// As [`RunClaims::claim`].
    pub(super) fn claim(&self, tenant: &str, run: RunId) -> Result<RunClaim<'_>, ClaimRefused> {
        self.claims.claim(tenant, run)
    }

    /// Record that one more run holds a permit, and return the live count.
    pub(super) fn raise(&self) -> usize {
        self.permits
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1)
    }

    /// Record that one fewer run holds a permit.
    pub(super) fn release_one(&self) {
        // `checked_sub` is what makes a double release a refusal rather than a
        // wrap to `usize::MAX`: the closure returns `None`, the fetch reports
        // it, and the counter is left alone for a reader to see. Nothing closes
        // an atomic, so the previous value is bound and never read rather than
        // discarded with `let _ =`, the shape `let_underscore_must_use` refuses.
        let _previous = self
            .permits
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |live| {
                live.checked_sub(1)
            });
    }

    /// How many runs hold a permit right now.
    pub(super) fn get(&self) -> usize {
        self.permits.load(Ordering::Relaxed)
    }
}

/// Why a resume could not take its run.
///
/// Two refusals rather than one, because the caller's answer differs: a run
/// already held is somebody else's to finish and a retry will replay it, while
/// a full table is load this host sheds whatever run was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClaimRefused {
    /// Another call on this host already holds this tenant's run.
    InFlight,
    /// The host already holds as many claimed runs as it will.
    Full {
        /// The most runs the host claims at once.
        ceiling: usize,
    },
}

impl ClaimRefused {
    /// The typed failure a refused resume of `run` reports.
    pub(super) const fn into_error(self, run: RunId) -> FlowError {
        match self {
            Self::InFlight => FlowError::RunInFlight { run },
            Self::Full { ceiling } => FlowError::ResumesSaturated { ceiling },
        }
    }
}

/// The runs this host is resuming right now, one claim per tenant and run.
///
/// Reading the run's owner is not taking it: without a claim, every concurrent
/// resume of one decided run found the step unrecorded, ran its body and only
/// then recorded it, so a double click ran each body once per click (#1055).
/// The claim is taken before admission and held to the end of the call, so the
/// window between a step's lookup and its record has one occupant per run.
///
/// Bounded by `ceiling`, taken from the host's own limits: a claim past it is
/// refused rather than grown, so a flood of distinct runs cannot grow this
/// table past what the host would have admitted or parked anyway. The lock
/// guards one insert, one probe or one remove and is never held across an
/// await.
pub(super) struct RunClaims {
    /// The `(tenant, run)` pairs held now.
    held: Mutex<HashSet<(Arc<str>, RunId)>>,
    /// The most pairs held at once.
    ceiling: usize,
}

impl RunClaims {
    /// An empty table that holds at most `ceiling` claims.
    pub(super) fn with_ceiling(ceiling: usize) -> Self {
        Self {
            held: Mutex::new(HashSet::new()),
            ceiling,
        }
    }

    /// Take `run` for `tenant` until the returned guard drops.
    ///
    /// The conflict is checked before the ceiling, so a second resume of a held
    /// run is told it is held even when the table is full.
    ///
    /// # Errors
    ///
    /// [`ClaimRefused::InFlight`] when the pair is already held, and
    /// [`ClaimRefused::Full`] when the table is at its ceiling.
    pub(super) fn claim(&self, tenant: &str, run: RunId) -> Result<RunClaim<'_>, ClaimRefused> {
        let key: (Arc<str>, RunId) = (Arc::from(tenant), run);
        let mut held = lock(&self.held);
        if held.contains(&key) {
            let refusal = Err(ClaimRefused::InFlight);
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "claim: returning an error to the caller");
            return refusal;
        }
        if held.len() >= self.ceiling {
            let refusal = Err(ClaimRefused::Full {
                ceiling: self.ceiling,
            });
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "claim: returning an error to the caller");
            return refusal;
        }
        held.insert(key.clone());
        Ok(RunClaim { claims: self, key })
    }
}

/// The set behind `held`, recovered if a holder panicked: every critical
/// section is one set operation, so a poisoned set is still a whole one.
fn lock(held: &Mutex<HashSet<(Arc<str>, RunId)>>) -> MutexGuard<'_, HashSet<(Arc<str>, RunId)>> {
    match held.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One run's claim, released on every exit including a dropped future.
#[must_use = "a claim that is dropped at once holds nothing"]
pub(super) struct RunClaim<'claims> {
    /// The table the claim was taken from.
    claims: &'claims RunClaims,
    /// What it holds.
    key: (Arc<str>, RunId),
}

impl Drop for RunClaim<'_> {
    /// Give the run back. Infallible, and never a panic in a destructor.
    fn drop(&mut self) {
        lock(&self.claims.held).remove(&self.key);
    }
}

/// A run the host declined to admit, before any body ran.
///
/// Its own type rather than a `FlowError`, because the disposition it maps to
/// is not the one a located failure maps to: a run that never held a permit
/// never entered a step, so there is no step to be cancelled *at*. Reporting it
/// as `Cancelled` would tell a reader its body had started and then stopped.
#[derive(Debug)]
pub(super) struct Refused {
    /// The task it was refused for, which is the only location it has.
    pub(super) at: Arc<str>,
}

/// Why a run never reached its body, and the disposition each reason reports.
#[derive(Debug)]
pub(super) enum AdmissionFailure {
    /// The host was stopped, or stopped while this run waited.
    Refused(Refused),
    /// The budget could not be acquired at all.
    Failed(FlowError),
    /// The run's deadline passed while it waited for a permit.
    DeadlineExceeded(FlowError),
}

impl AdmissionFailure {
    /// The disposition this admission failure reports.
    pub(super) const fn disposition(&self) -> Disposition {
        match *self {
            Self::Refused(_) => Disposition::Refused,
            Self::DeadlineExceeded(_) => Disposition::DeadlineExceeded,
            Self::Failed(_) => Disposition::Failed,
        }
    }

    /// The located failure this admission failure reports.
    pub(super) fn into_error(self) -> FlowError {
        match self {
            Self::Refused(Refused { at }) => FlowError::Failed {
                at,
                reason: String::from("the host refused to admit this run"),
            },
            Self::Failed(error) | Self::DeadlineExceeded(error) => error,
        }
    }
}

/// The disposition a run's failure is reported as.
pub(super) fn disposition_of(error: &FlowError) -> Disposition {
    match *error {
        FlowError::Cancelled { .. } => Disposition::Cancelled,
        FlowError::TimedOut { .. } => Disposition::DeadlineExceeded,
        FlowError::Parked { .. } => Disposition::Parked,
        FlowError::RunInFlight { .. } | FlowError::ResumesSaturated { .. } => Disposition::Refused,
        FlowError::Exhausted { .. }
        | FlowError::Throttled { .. }
        | FlowError::Refused { .. }
        | FlowError::Intervention { .. }
        | FlowError::Failed { .. }
        | FlowError::Transient { .. }
        | FlowError::Bot { .. }
        | FlowError::UndeclaredDomains { .. }
        | FlowError::TooDeep { .. }
        | FlowError::InvalidTenant { .. }
        | FlowError::InvalidName { .. }
        | FlowError::InvalidRequestKey { .. }
        | FlowError::InvalidBusinessKey { .. }
        | FlowError::Blocked { .. }
        | FlowError::InvalidBound { .. }
        | FlowError::Incompatible { .. }
        | FlowError::Justified { .. }
        | FlowError::Graph { .. }
        | FlowError::ApprovalDenied { .. }
        | FlowError::ApprovalExpired { .. }
        | FlowError::NeedsApproval { .. }
        | FlowError::Store { .. } => Disposition::Failed,
    }
}

/// What a run ended with, assembled in one place.
///
/// Its own struct rather than eight parameters: the fields that must agree —
/// an output exactly when it succeeded, an error exactly when it did not — are
/// the ones a hand-written positional call gets wrong, and a report that
/// disagrees with itself is the one thing a caller cannot detect from the type.
pub(super) struct Terminal<O> {
    /// A reading of this host's clock from when the run started, for the
    /// report's elapsed time.
    pub(super) started_at: Duration,
    /// The task that ran.
    pub(super) task: TaskName,
    /// How it ended.
    pub(super) disposition: Disposition,
    /// Its output, when it succeeded.
    pub(super) output: Option<O>,
    /// Its located failure, when it did not.
    pub(super) error: Option<FlowError>,
    /// Its step trail.
    pub(super) trail: TrailSnapshot,
    /// The run id its records are keyed by.
    pub(super) run: Option<RunId>,
    /// The unmet capabilities this run was admitted short of.
    pub(super) needs: Option<Deficit>,
    /// The repair ticket a blocked run hands back.
    pub(super) repair: Option<RepairTicket>,
}

/// How a host declined a run before its body started.
///
/// The half of a [`Terminal`] that varies between the two reports describing a
/// declined run, gathered so `Host::not_admitted` takes one argument for the
/// refusal rather than five positional ones that could be silently transposed at
/// a call site.
pub(super) struct Declined {
    /// How the run ended.
    pub(super) disposition: Disposition,
    /// Why, located at the task because no step ran.
    pub(super) reason: String,
    /// The run id whose records are keyed by it.
    pub(super) run: Option<RunId>,
    /// The unmet capabilities, for a blocked run.
    pub(super) needs: Option<Deficit>,
    /// The repair ticket a blocked run hands back.
    pub(super) repair: Option<RepairTicket>,
}

impl Declined {
    /// A decline carrying no run identity and no unmet authority.
    pub(super) fn plain(disposition: Disposition, reason: String) -> Self {
        Self {
            disposition,
            reason,
            run: None,
            needs: None,
            repair: None,
        }
    }
}

/// The step paths a report carries.
///
/// A run that entered its task step has a ring to read and passes
/// `Taken`; a run refused before that has no ring at all and passes `Empty`. The
/// two are different facts rather than an `Option` over a snapshot: "no steps"
/// and "no trail to report" must not look the same in a report a reader is
/// reasoning from.
pub(super) enum TrailSnapshot {
    /// The ring's contents, and how many entries it dropped.
    Taken((Vec<TrailEntry>, usize)),
    /// No ring existed: the run was refused before its scope was built.
    Empty,
}

// ── Authority ───────────────────────────────────────────────────────────────

/// The authority a run's steps consult, erased for the task-local it rides in.
///
/// A handle rather than the concrete type for the same reason [`Records`] is: it
/// is installed as a `dyn` behind a task-local, and the script module must not
/// depend on [`Host`].
/// One run's authority: the host's base grant plus this run's repair delta.
///
/// The two are kept apart rather than merged, because merging loses the question
/// the repair door asks. A repair *adds* authority for one run and never widens
/// the host's, so a step's coverage is "either", and a reader of this type can see
/// which half answered.
pub(super) struct RunAuthority {
    /// What the host admits every run against.
    pub(super) base: GrantSet,
    /// What this run's repair authorized, limited to its ticket's needs.
    pub(super) delta: GrantSet,
    /// The registry the host was given, which a repair never changes: a repair
    /// widens what a run may reach, never which domains it can name.
    pub(super) domains: Option<&'static DomainRegistry>,
}

impl AuthorityCheck for RunAuthority {
    /// Every capability in `required` this run's authority does not cover.
    ///
    /// Checked against the base and the delta together, and named once each: a
    /// capability the base already covers is not reported as short however many
    /// times the delta repeats it, so the shortfall is what the run genuinely
    /// lacks rather than what its repair happened to mention.
    fn uncovered(&self, required: &[Cap]) -> Vec<Shortage> {
        uncovered(
            required,
            |cap| self.base.grants(cap) || self.delta.grants(cap),
            None,
        )
    }

    fn domains(&self) -> Option<&'static DomainRegistry> {
        self.domains
    }
}

/// What a run holds for the length of its body.
///
/// `Held` owns budget permit and releases it on drop; `Charged` holds
/// nothing, because a nested run shares its ancestor's permit. Both are dropped
/// on every exit path, so a suspended run the caller abandons returns its permit
/// and its in-flight count with it.
pub(super) enum Permit {
    /// This run took a permit out of the host's budget.
    Held(OwnedSemaphorePermit),
    /// This run is charged to a permit its future already holds.
    Charged,
}

#[cfg(test)]
mod tests {
    //! The claim table's own rules (#1055), at the edge each one decides.

    use super::{ClaimRefused, Disposition, FlowError, RunClaims, disposition_of};
    use crate::effect::{Id128, IdError, RunId};

    /// The one failure these tests carry: a run id that did not parse.
    type TestResult = Result<(), IdError>;

    /// A run id from a small number, for tables that only compare ids.
    fn run(n: u8) -> Result<RunId, IdError> {
        Id128::from_hex(&format!("{n:032x}")).map(RunId::new)
    }

    #[test]
    fn a_table_refuses_exactly_at_its_ceiling_and_admits_one_below() -> TestResult {
        let claims = RunClaims::with_ceiling(2);
        let first = claims.claim("acme", run(1)?);
        assert!(first.is_ok(), "one below the ceiling is taken");
        let second = claims.claim("acme", run(2)?);
        assert!(second.is_ok(), "the ceiling itself is still taken");
        let third = claims.claim("acme", run(3)?).err();
        assert_eq!(
            third,
            Some(ClaimRefused::Full { ceiling: 2 }),
            "one past the ceiling is refused"
        );
        drop(second);
        assert!(
            claims.claim("acme", run(3)?).is_ok(),
            "a released slot is taken again"
        );
        drop(first);
        Ok(())
    }

    #[test]
    fn a_held_run_is_in_flight_for_its_tenant_and_free_for_another() -> TestResult {
        let claims = RunClaims::with_ceiling(1);
        let held = claims.claim("acme", run(7)?);
        assert!(held.is_ok());
        let again = claims.claim("acme", run(7)?).err();
        assert_eq!(
            again,
            Some(ClaimRefused::InFlight),
            "the conflict is named before the full table"
        );
        let other = claims.claim("globex", run(7)?).err();
        assert_eq!(
            other,
            Some(ClaimRefused::Full { ceiling: 1 }),
            "another tenant is never in flight on acme's run"
        );
        drop(held);
        assert!(
            claims.claim("acme", run(7)?).is_ok(),
            "the guard gave the run back"
        );
        Ok(())
    }

    #[test]
    fn a_refused_claim_error_is_never_retryable_and_reports_refused() -> TestResult {
        let id = run(9)?;
        for refusal in [ClaimRefused::InFlight, ClaimRefused::Full { ceiling: 4 }] {
            let error = refusal.into_error(id);
            assert!(
                !error.is_retryable(),
                "{error} is not retryable inside a flow"
            );
            assert_eq!(
                disposition_of(&error),
                Disposition::Refused,
                "{error} reports Refused"
            );
        }
        let in_flight = ClaimRefused::InFlight.into_error(id).to_string();
        assert!(
            in_flight.contains(&id.id().to_hex()),
            "the refusal names its run: {in_flight}"
        );
        assert!(matches!(
            ClaimRefused::Full { ceiling: 4 }.into_error(id),
            FlowError::ResumesSaturated { ceiling: 4 }
        ));
        Ok(())
    }
}
