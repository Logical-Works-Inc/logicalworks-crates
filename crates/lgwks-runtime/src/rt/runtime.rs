//! The orchestration runtime: one process driver, and runtimes a caller owns.
//!
//! ADR 0006 decision 2: a process holds one tokio runtime, owned by the driver.
//! The crate-private `driver` builds it on first use and hands out its [`Handle`]; the host's
//! `block_on`, the estate's supervised tiers and the free [`block_on`] all run
//! on it, so none of them builds a runtime of its own. Every multi-thread
//! runtime is its own worker pool, I/O driver and timer wheel, and several of
//! them in one process compete for the same cores. The driver lives for the
//! process: dropping a host or an estate cancels and aborts that owner's work,
//! and leaves the driver to the others.
//!
//! A caller that wants a runtime of its own, with its own shutdown, still builds
//! a [`Runtime`] and owns it; [`Handle`] is the cloneable capability to place
//! work on a runtime owned elsewhere.

#[cfg(test)]
use std::cell::Cell;
use std::future::Future;
use std::io;
use std::num::NonZeroUsize;
use std::sync::OnceLock;
use std::time::Duration;

/// Maximum number of native worker threads accepted by [`Builder`].
pub const MAX_WORKER_THREADS: usize = 1024;

/// The largest worker stack [`Builder::thread_stack_size`] accepts: 256 MiB.
///
/// Stacks are reserved address space per worker, so the ceiling is a multiple of
/// worker count's bound, not a limit on how deep any one call may recurse.
pub const MAX_THREAD_STACK_SIZE: usize = 256 * 1024 * 1024;

/// The OS thread name [`Builder`] gives its native workers until a caller names
/// its own.
///
/// A thread's name is how it is identified in a stack trace and in a profiler,
/// and an unnamed worker in a process that also runs other libraries' threads is
/// unattributable. The default is a field value rather than a substitution
/// [`Builder::build`] makes for an absent setting, so the name is decided once at
/// construction and every later read sees the same string.
pub(crate) const DEFAULT_THREAD_NAME: &str = "lgwks-runtime";

/// Configures and builds the owned orchestration [`Runtime`].
///
/// Native targets drive a multi-thread scheduler through the crate-owned
/// engine, or the current-thread one the crate's own tests ask for. WASM
/// targets use the
/// current-thread scheduler because WASM has no native worker-thread driver.
/// Native defaults are discovered, never hardcoded: worker count follows
/// [`std::thread::available_parallelism`] and the thread name is
/// `"lgwks-runtime"`. Setting either makes the native choice explicit.
/// Explicit worker counts above [`MAX_WORKER_THREADS`] are rejected; a discovered
/// count is capped at that value to keep resource use bounded.
#[derive(Debug)]
pub struct Builder {
    /// Explicit native worker count, or `None` to discover it. `NonZeroUsize`
    /// because a runtime with no worker cannot make progress; `Option` because
    /// discovery, not a hardcoded constant, is the default.
    worker_threads: Option<NonZeroUsize>,
    /// The complete OS thread name for native workers, `"lgwks-runtime"`
    /// until [`Builder::thread_name`] sets one. Ignored on WASM, which has no
    /// worker thread.
    thread_name: String,
    /// Ceiling on the blocking pool used by the `fs` driver, or `None` for the
    /// engine's default. `NonZeroUsize` because the engine refuses zero.
    max_blocking_threads: Option<NonZeroUsize>,
    /// Stack size in bytes for native workers, or `None` for the engine's default
    /// of 2 MiB. Ignored on WASM.
    thread_stack_size: Option<NonZeroUsize>,
    /// Whether the runtime drives every task on the thread that calls
    /// `block_on`, with no worker pool. Always so on WASM.
    current_thread: bool,
}

impl Default for Builder {
    /// A builder with every knob at its declared default: the discovered worker
    /// count, `"lgwks-runtime"`, and the driver's own blocking and stack
    /// defaults. Written out rather than derived because `#[derive(Default)]`
    /// would leave `thread_name` empty, and an empty OS thread name is not a
    /// default a stack trace can be read from.
    fn default() -> Self {
        Self {
            worker_threads: None,
            thread_name: String::from(DEFAULT_THREAD_NAME),
            max_blocking_threads: None,
            thread_stack_size: None,
            current_thread: false,
        }
    }
}

impl Builder {
    /// A builder using native defaults; WASM uses a current-thread scheduler.
    ///
    /// `a_builder_names_its_workers_and_defaults_to_this_crates_name` (`tests/it/rt_front_door.rs`)
    /// holds it: workers are named `lgwks-runtime` until a caller says otherwise, so a thread in a stack
    /// trace is attributable with no configuration, and a caller that wants its own name replaces it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fix the number of worker threads on native targets, or pass `None` for
    /// the discovered default. On WASM, a supplied worker count is rejected
    /// because its runtime is necessarily current-thread. The value is a
    /// [`NonZeroUsize`] because a runtime with zero worker threads cannot make
    /// progress.
    #[must_use]
    pub fn worker_threads(mut self, workers: Option<NonZeroUsize>) -> Self {
        self.worker_threads = workers;
        self
    }

    /// Set the complete OS thread name for native worker threads. Has no effect
    /// on WASM, which has no worker thread. The name replaces
    /// `"lgwks-runtime"`; there is no way back to an absent one, because
    /// an unnamed native worker is not a state this crate is willing to build.
    #[must_use]
    pub fn thread_name(mut self, name: impl Into<String>) -> Self {
        self.thread_name = name.into();
        self
    }

    /// Cap the blocking pool used by the `fs` driver. Pass `None` for the
    /// driver's default (512). The value is a [`NonZeroUsize`] because the driver refuses
    /// zero (`assert!(val > 0)`), so an unbounded or zero pool cannot be
    /// expressed by accident; callers that fan out blocking work pair this with
    /// [`crate::rt::task::join_all_bounded`] to keep both async and blocking
    /// concurrency explicit.
    ///
    /// A blocking *call* is made on a caller-owned
    /// [`lgwks_std::task::BlockingPool`] (ADR 0119), which bounds its own
    /// threads and reports each result through a future. This knob bounds the
    /// runtime's own pool — the one the `fs` driver borrows — not those threads.
    #[must_use]
    pub fn max_blocking_threads(mut self, threads: Option<NonZeroUsize>) -> Self {
        self.max_blocking_threads = threads;
        self
    }

    /// Give each native worker thread a stack of `bytes`, or pass `None` for the
    /// driver's default of 2 MiB. Has no effect on WASM.
    ///
    /// A future's own state lives in the task, but every synchronous call a poll
    /// makes uses the worker's stack, and a chain of bounded but deep calls can
    /// exceed the default; the process then aborts with a stack overflow rather
    /// than returning an error. Sizes above [`MAX_THREAD_STACK_SIZE`] are refused
    /// when the runtime is built, as [`Builder::worker_threads`] counts above its
    /// ceiling are, so the knob cannot reserve unbounded address space per worker.
    #[must_use]
    pub fn thread_stack_size(mut self, bytes: Option<NonZeroUsize>) -> Self {
        self.thread_stack_size = bytes;
        self
    }

    /// Drive every task on the thread that calls [`Runtime::block_on`], with no
    /// worker pool.
    ///
    /// The scheduler for the crate's tests whose tasks must interleave on one
    /// thread, observing yielding in the order they created it. The process
    /// driver every door shares stays multi-thread; this runtime is the
    /// caller's own. An explicit [`Builder::worker_threads`] beside it is
    /// refused when the runtime is built. WASM runtimes are current-thread
    /// already, so there it changes nothing. Crate-private and test-only:
    /// `script!` is the one supported interface (#526), so the builder's
    /// public surface does not grow.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn current_thread(mut self) -> Self {
        self.current_thread = true;
        self
    }

    /// Build the runtime.
    ///
    /// This allocates native worker threads immediately; a failure is the OS
    /// refusing a thread, and it is returned rather than panicked so a caller
    /// can degrade instead of aborting. WASM builds a current-thread runtime.
    pub fn build(self) -> io::Result<Runtime> {
        #[cfg(target_family = "wasm")]
        if self.worker_threads.is_some() {
            let refusal = Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "lgwks_runtime: worker_threads is unsupported on WASM",
            ));
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "build: returning an error to the caller");
            return refusal;
        }

        if self.current_thread && self.worker_threads.is_some() {
            let refusal = Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "lgwks_runtime: worker_threads is unsupported on a current-thread runtime",
            ));
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "build: returning an error to the caller");
            return refusal;
        }

        #[cfg(not(target_family = "wasm"))]
        let workers = if self.current_thread {
            None
        } else {
            self.worker_threads.or_else(discover_workers)
        };
        #[cfg(not(target_family = "wasm"))]
        let mut builder = if self.current_thread {
            lgwks_deps::tokio::runtime::Builder::new_current_thread()
        } else {
            lgwks_deps::tokio::runtime::Builder::new_multi_thread()
        };
        #[cfg(target_family = "wasm")]
        let mut builder = lgwks_deps::tokio::runtime::Builder::new_current_thread();
        #[cfg(not(target_family = "wasm"))]
        if let Some(workers) = workers {
            if self.worker_threads.is_some() && workers.get() > MAX_WORKER_THREADS {
                let refusal = Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "lgwks_runtime: worker_threads exceeds MAX_WORKER_THREADS",
                ));
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "build: returning an error to the caller");
                return refusal;
            }
            builder.worker_threads(workers.get().min(MAX_WORKER_THREADS));
        }
        #[cfg(not(target_family = "wasm"))]
        builder.thread_name(&self.thread_name);
        if let Some(max_blocking) = self.max_blocking_threads {
            builder.max_blocking_threads(max_blocking.get());
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(bytes) = self.thread_stack_size {
            if bytes.get() > MAX_THREAD_STACK_SIZE {
                let refusal = Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "lgwks_runtime: thread_stack_size exceeds MAX_THREAD_STACK_SIZE",
                ));
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "build: returning an error to the caller");
                return refusal;
            }
            builder.thread_stack_size(bytes.get());
        }
        builder.enable_all();
        #[cfg(test)]
        BUILT.with(|built| built.set(built.get().saturating_add(1)));
        builder.build().map(|inner| Runtime { inner })
    }
}

#[cfg(test)]
std::thread_local! {
    /// Runtimes [`Builder::build`] has made on this thread.
    static BUILT: Cell<usize> = const { Cell::new(0) };
}

/// Runtimes [`Builder::build`] has made on the calling thread, so a test can
/// count the ones its own doors built (`one_process_holds_one_driver`) while
/// other tests in a shared-process runner build theirs. Both readers need the
/// `script` feature, so a build without it leaves the counter unread.
#[cfg(all(test, feature = "script"))]
pub(crate) fn built_here() -> usize {
    BUILT.with(Cell::get)
}

/// Why the OS refused the process driver: the kind and the text of the first
/// build's failure, kept because an [`io::Error`] is not `Clone`.
#[derive(Debug)]
struct DriverRefused {
    /// The kind the OS refused with.
    kind: io::ErrorKind,
    /// The refusal's own text.
    cause: String,
}

/// The process driver, or why it could not be built, set once by [`driver`] and
/// never dropped.
static DRIVER: OnceLock<Result<Runtime, DriverRefused>> = OnceLock::new();

/// The handle of the one process driver, building it on first use.
///
/// Built with [`Builder`]'s defaults: the discovered worker count, named
/// `lgwks-runtime`. `OnceLock::get_or_init` serialises the first build, so two first
/// callers build one runtime, and once it is set a call is one lock-free read, so
/// every synchronous door on every thread reads the driver without contending.
///
/// # Errors
///
/// The OS refusing the driver's worker threads or I/O resources. The refusal is
/// stored with the slot, so every later call answers it again rather than
/// building a second driver while the first attempt's resources are in doubt.
pub(crate) fn driver() -> io::Result<Handle> {
    let built = DRIVER.get_or_init(|| {
        Builder::new().build().map_err(|error| DriverRefused {
            kind: error.kind(),
            cause: error.to_string(),
        })
    });
    match *built {
        Ok(ref runtime) => Ok(runtime.handle()),
        Err(ref refused) => Err(io::Error::new(refused.kind, refused.cause.clone())),
    }
}

/// The native worker count discovered from the OS, or `None` when the platform
/// cannot report it.
///
/// Discovery rather than a constant: a hardcoded worker count is either too
/// small for the machine it lands on or wastes threads on a small one, and the
/// engine's own default would be a second, invisible policy. A caller that
/// wants a fixed count sets [`Builder::worker_threads`] explicitly.
///
/// Native-only: WASM has no worker-thread driver, so the current-thread
/// scheduler is used unconditionally there and this is not compiled.
#[cfg(not(target_family = "wasm"))]
fn discover_workers() -> Option<NonZeroUsize> {
    std::thread::available_parallelism().ok()
}

/// An owned orchestration runtime. Native targets use multiple worker threads; WASM
/// targets use a current-thread scheduler.
///
/// Dropping the runtime shuts it down and aborts async tasks that have not
/// finished. Started blocking tasks cannot be aborted by the driver and may outlive
/// the runtime. [`Runtime::shutdown_timeout`] bounds the wait for the blocking
/// pool; it does not give async tasks a grace period. A task already executing
/// non-yielding code cannot be forcibly stopped, and a started blocking task
/// may continue on its blocking thread after shutdown returns.
#[derive(Debug)]
pub struct Runtime {
    /// The owned driver runtime. Private so the driver type never appears in
    /// this crate's public surface: a consumer names [`Runtime`], never
    /// `lgwks_deps::tokio::runtime::Runtime`.
    inner: lgwks_deps::tokio::runtime::Runtime,
}

impl Runtime {
    /// Build a runtime with the discovered native worker count, or a
    /// current-thread runtime on WASM.
    pub fn new() -> io::Result<Self> {
        Builder::new().build()
    }

    /// A cloneable handle that can place work on this runtime from any thread.
    #[must_use]
    pub fn handle(&self) -> Handle {
        Handle {
            inner: self.inner.handle().clone(),
        }
    }

    /// Drive one future to completion, blocking the calling thread.
    ///
    /// Panics if called from within an async context (a future already running
    /// on this or another runtime). Blocking inside an async task would stall a
    /// worker thread; the caller must `await` instead.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.inner.block_on(future)
    }

    /// Wait up to `timeout` for shutdown to finish.
    ///
    /// Shutdown stops the async workers as it begins, dropping tasks that
    /// have not completed. A task already executing non-yielding code cannot be
    /// forcibly stopped. The timeout applies to the blocking pool; a started
    /// blocking task cannot be aborted by the driver and may continue on its
    /// blocking thread after this method returns.
    pub fn shutdown_timeout(self, timeout: Duration) {
        self.inner.shutdown_timeout(timeout);
    }
}

/// A cloneable capability to run work on a [`Runtime`] owned elsewhere.
///
/// Cloning is cheap. A handle keeps no ownership of the runtime: it does not
/// keep the runtime alive. What a handle can do is **drive** work —
/// [`Handle::block_on`] runs one future to completion on the owning runtime —
/// and it deliberately cannot *start* work: a `spawn` here would hand back a
/// droppable handle to a running task, which is the shape this crate removes
/// everywhere (see [`crate::rt::task`]). Work that outlives the call belongs in
/// a [`Supervisor`](crate::rt::supervise::Supervisor), which owns it and
/// reports how it ended.
#[derive(Clone, Debug)]
pub struct Handle {
    /// The driver's cloneable handle. Private for the same reason as
    /// [`Runtime::inner`]: the driver type stays behind the orchestration
    /// surface. It holds no
    /// ownership of the runtime, which is why a handle outliving its runtime
    /// cannot keep the runtime alive.
    inner: lgwks_deps::tokio::runtime::Handle,
}

impl Handle {
    /// Drive one future to completion on the owning runtime, blocking the
    /// calling thread. Panics if called from within an async context.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.inner.block_on(future)
    }

    /// The driver's own handle, for a [`JoinSet`](crate::rt::task::JoinSet)
    /// that owns a task started on this runtime.
    #[cfg(all(unix, feature = "process"))]
    pub(crate) const fn engine(&self) -> &lgwks_deps::tokio::runtime::Handle {
        &self.inner
    }
}

/// Whether a runtime is already driving the calling thread.
///
/// The one place this crate asks the driver that question. The synchronous
/// entry points — `EcsBot::tick` and `Host::block_on` — refuse to start a
/// second driver on a thread a runtime already drives, because blocking that
/// thread would stall every task the outer runtime has parked on it. Both read
/// the answer here, so the driver is named once rather than at every refusal.
#[cfg(any(feature = "ecs", feature = "script"))]
pub(crate) fn inside_runtime() -> bool {
    lgwks_deps::tokio::runtime::Handle::try_current().is_ok()
}

#[cfg(feature = "ecs")]
impl crate::ecs::EcsBot {
    /// Whether the driver already drives the calling thread, asked by
    /// `EcsBot::tick` before it parks the thread. Answered here because the
    /// world is core and names no driver (ADR 0006 decision 4).
    pub(crate) fn driver_on_this_thread() -> bool {
        inside_runtime()
    }
}

/// Run one future to completion on the process driver, blocking the calling
/// thread.
///
/// This is the one-off entry for synchronous code that has no runtime to
/// name; it builds nothing after the driver's first use. The future itself is
/// polled on the calling thread, so a borrowed or non-`Send` one-off drives;
/// what it spawns runs on the driver's workers. Panics if called from within an
/// async context. When the OS refuses the driver's resources there is no error
/// channel in `F::Output`, so the refusal is logged and the future is driven on
/// the calling thread without a reactor: a future that needs none completes, and
/// one that does reports the missing reactor itself.
pub fn block_on<F: Future>(future: F) -> F::Output {
    match driver() {
        Ok(handle) => handle.block_on(future),
        Err(error) => {
            lgwks_std::trace::warn!(%error, "rt: the OS refused the process driver, so the future is driven on the calling thread without a reactor");
            lgwks_std::task::block_on(future)
        }
    }
}

/// Run one future to completion on the process driver, or return the OS's
/// refusal of the driver.
///
/// The fallible twin of [`block_on`] for a synchronous library that must
/// report a refused driver as its own typed error (#1279): it drives the
/// future on the same process driver, and it never falls back to polling
/// without a reactor.
///
/// # Errors
///
/// The OS refusing the driver's worker threads or I/O resources. The refusal
/// is kept, so every later call returns it again.
///
/// # Panics
///
/// When called from within an async context, like [`block_on`].
///
/// # Examples
///
/// A synchronous caller runs a flow and keeps a refused driver as its own
/// error, beside the flow's.
///
/// ```
/// # use lgwks_runtime::script::{Scope, Tenant};
/// lgwks_runtime::script! {
///     flow double(value: u32) -> u32:
///         step multiply:
///             value.saturating_mul(2)
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let scope = Scope::root(Tenant::new("acme")?);
/// let doubled = lgwks_runtime::script::try_block_on(double(&scope, 21))??;
/// assert_eq!(doubled, 42);
/// # Ok(())
/// # }
/// ```
pub fn try_block_on<F: Future>(future: F) -> io::Result<F::Output> {
    refusable::block_on(driver(), future)
}

/// The refusable door of [`try_block_on`]: the driver it is handed, or its
/// refusal, never a poll without a reactor.
mod refusable {
    use super::Handle;
    use std::future::Future;
    use std::io;

    /// Drives `future` on `driver`, or hands back the driver's refusal.
    pub(super) fn block_on<F: Future>(
        driver: io::Result<Handle>,
        future: F,
    ) -> io::Result<F::Output> {
        driver.map(|handle| handle.block_on(future))
    }

    /// #1279: a refused driver is the caller's error, not a later panic.
    #[cfg(test)]
    mod tests {
        use super::block_on;
        use std::io;

        #[test]
        fn a_refused_driver_is_an_error_not_a_panic() {
            let refused = block_on(Err(io::Error::other("refused")), async { 1 });
            assert!(matches!(refused, Err(ref error) if error.to_string() == "refused"));
        }

        #[test]
        fn try_block_on_returns_the_future_output() -> io::Result<()> {
            assert_eq!(super::super::try_block_on(async { 7 })?, 7);
            Ok(())
        }
    }
}

/// ADR 0006 R2 falsifier: a process that builds an estate, runs a host, ticks a bot and blocks on
/// a future holds exactly one runtime.
#[cfg(all(test, feature = "script"))]
mod one_driver_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::{block_on, built_here, driver};
    use crate::cap::{Auth, Cap};
    use crate::ecs::EcsError;
    use crate::ecs::tests::test_effects;
    use crate::gate::GrantSet;
    use crate::rt::estate::Estate;
    use crate::rt::task::yield_now;
    use crate::spec::Bot;
    use crate::task::task;
    use crate::verb::{EffectLifetime, Execute, Observe};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A source that yields to the driver once, then reports 1.
    struct YieldsOnce;

    impl Observe for YieldsOnce {
        type Output = u32;

        fn required_caps(&self) -> &[Cap] {
            &[]
        }

        async fn poll(&self, call: (Auth, ())) -> Result<u32, EcsError> {
            call.0.check(Observe::required_caps(self))?;
            yield_now().await;
            Ok(1)
        }

        fn domain_id(&self) -> &str {
            "test::one_driver_source"
        }
    }

    /// An action that marks the tick it ran in.
    struct Marks(Rc<Cell<u32>>);

    impl Execute for Marks {
        type Input = u32;
        type Output = ();

        fn required_caps(&self) -> &[Cap] {
            &[]
        }

        fn effect_lifetime(&self) -> EffectLifetime {
            EffectLifetime::Local
        }

        async fn execute_action(&self, call: (Auth, &u32)) -> Result<(), EcsError> {
            call.0.check(Execute::required_caps(self))?;
            self.0.set(*call.1);
            Ok(())
        }

        fn domain_id(&self) -> &str {
            "test::one_driver_action"
        }
    }

    #[test]
    fn one_process_holds_one_driver() -> TestResult {
        let before = built_here();
        let probe = task("one-driver", |_scope, input: u64| async move {
            Ok(input.saturating_add(1))
        })?;
        let mut supervised = Estate::supervised("acme", 4)?;
        let in_process = Estate::in_process("globex")?;
        let first = supervised.run_blocking(&probe, 1)?;
        let second = in_process.run_blocking(&probe, 2)?;
        let third = in_process.host().block_on(&probe, 3)?;
        let fourth = block_on(async { 4_u64 });
        let handle = supervised
            .handle()
            .ok_or("a supervised estate carries the driver")?;
        let fifth = handle.block_on(async { 5_u64 });
        let drained = supervised.shutdown_blocking()?;
        let after_shutdown = driver()?.block_on(async { 6_u64 });
        let ran = Rc::new(Cell::new(0));
        let mut bot = Bot::builder("one-driver")
            .observe(YieldsOnce)
            .on(|seen: &u32| *seen == 1, Marks(Rc::clone(&ran)))
            .with_effects(test_effects()?)
            .build(&GrantSet::empty())?;
        let fired = block_on(bot.tick_async())?;
        assert_eq!((fired, ran.get()), (1, 1), "the bot ticked on the driver");
        assert_eq!(
            (first.output(), second.output(), third.output()),
            (Some(&2), Some(&3), Some(&4)),
            "every door ran its run"
        );
        assert_eq!((fourth, fifth, after_shutdown), (4, 5, 6));
        assert_eq!(drained.runs_admitted(), 1, "the estate counted its own run");
        // At most one: a runner that shares the process across tests may have built the
        // driver before this test began, and then this one builds none.
        assert!(
            built_here().saturating_sub(before) <= 1,
            "two estates, a host, a bot tick and three block_on calls built one runtime"
        );
        Ok(())
    }
}

#[cfg(all(test, feature = "script"))]
#[path = "sim_one_driver.rs"]
mod sim_one_driver;

#[cfg(all(test, not(target_family = "wasm")))]
#[path = "sim_current_thread.rs"]
mod sim_current_thread;

/// [`Builder::current_thread`]: the caller's own one-thread runtime, which the
/// supervise tests build where tasks must interleave on one thread.
#[cfg(all(test, not(target_family = "wasm")))]
mod current_thread_tests {
    use std::cell::Cell;
    use std::io;
    use std::num::NonZeroUsize;

    use super::Builder;

    std::thread_local! {
        /// Set on the thread that blocks; a worker thread never sets it.
        static CALLER: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn a_current_thread_runtime_runs_what_it_spawns_on_the_calling_thread() -> io::Result<()> {
        CALLER.with(|caller| caller.set(true));
        let runtime = Builder::new().current_thread().build()?;
        let spawned = runtime.block_on(async {
            let mut owned = crate::rt::task::JoinSet::new();
            owned.spawn(async { CALLER.with(Cell::get) });
            owned.join_next().await
        });
        assert!(
            matches!(spawned, Some(Ok(true))),
            "a spawned task runs on the thread that blocks"
        );
        Ok(())
    }

    #[test]
    fn a_current_thread_runtime_refuses_a_worker_count() {
        let refused = Builder::new()
            .current_thread()
            .worker_threads(NonZeroUsize::new(2))
            .build();
        assert!(
            matches!(refused, Err(ref error) if error.kind() == io::ErrorKind::InvalidInput),
            "a worker count beside current_thread is refused, not ignored"
        );
    }
}
