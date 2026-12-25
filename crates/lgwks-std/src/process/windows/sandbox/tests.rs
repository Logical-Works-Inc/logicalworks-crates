//! The sandbox seam against stand-ins (run by the `miri-unsafe` lane); `live` asks
//! Windows.
//!
//! The launch's stand-in kernel holds the handles, the job and the child, and
//! [`System`] what the sandbox library answers. The model does what larry's ADR
//! 0272 measured: a job named beside an environment is ignored, and closing an
//! environment ends the process in it.

use std::cell::RefCell;

use super::super::launch::tests::{
    Kernel, LIMITS, Made, NO_RESOURCES, Object, Outcome, STAND_IN as LAUNCH, begin, kernel,
    launch_in, settled,
};
use super::super::launch::{Contained, LaunchError};
use super::*;

/// The live system.
#[cfg(not(miri))]
mod live;

/// A start through the crate's own door. Not under Miri, which has none of the calls
/// `std` makes a pipe and reads a `Command` through.
#[cfg(not(miri))]
mod door;

/// What the stand-in library answers, and what it was asked.
struct System {
    /// The error of a library call that fails, by `GetLastError`.
    lookup_error: i32,
    /// The answer of a sandbox call that fails.
    refusal: HResult,
    /// Whether version 1 is available, and its highest minor version.
    version: (u8, u32),
    /// What can be enforced.
    support: u64,
    /// Whether a creation that succeeds leaves no handle.
    forgets_handle: bool,
    /// Whether a creation that fails leaves a handle.
    leaves_handle: bool,
    /// Whether this process is in an `AppContainer` itself.
    launcher_confined: bool,
    /// The address of the token that was opened last for this process.
    own_token: Option<usize>,
    /// The specification and the flags of the last creation.
    asked: Option<(Vec<u8>, u32)>,
    /// How many children a close ended.
    ended_by_close: u32,
}

/// `HRESULT_FROM_WIN32` of [`NO_RESOURCES`].
const NO_RESOURCES_RESULT: HResult = -0x7FF8_FA56;

impl Default for System {
    /// Windows 11 build 26200.10251, as the probe found it.
    fn default() -> Self {
        Self {
            lookup_error: NO_RESOURCES,
            refusal: NO_RESOURCES_RESULT,
            version: (1, 2),
            support: 0x1F,
            forgets_handle: false,
            leaves_handle: false,
            launcher_confined: false,
            own_token: None,
            asked: None,
            ended_by_close: 0,
        }
    }
}

thread_local! {
    /// The stand-in library this thread's test drives.
    static SYSTEM: RefCell<System> = RefCell::new(System::default());
}

/// Run `call` on the stand-in library.
fn system<T>(call: impl FnOnce(&mut System) -> T) -> T {
    SYSTEM.with_borrow_mut(call)
}

/// Whether the library call `name` is let through; if not, its error is left.
fn looks_up(name: &'static str) -> bool {
    let error = system(|answers| answers.lookup_error);
    kernel(|state| {
        let let_through = state.lets(name);
        if !let_through {
            state.error = error;
        }
        let_through
    })
}

/// What the sandbox call `name` answers.
fn result(name: &'static str) -> HResult {
    if kernel(|state| state.lets(name)) {
        0
    } else {
        system(|answers| answers.refusal)
    }
}

/// The library's handle, which nothing closes.
const LOADED: usize = 0x7000;

unsafe extern "system" fn stand_load(name: *const u16, reserved: Handle, flags: u32) -> Handle {
    let mut read = Vec::new();
    let mut next = name;
    loop {
        // SAFETY: the module's name ends in a NUL, where this stops.
        let unit = unsafe { next.read() };
        if unit == 0 {
            break;
        }
        read.push(unit);
        // Not past the NUL, so still inside the name.
        next = next.wrapping_add(1);
    }
    let asked = (String::from_utf16_lossy(&read), reserved.is_null(), flags);
    if asked != ("processmodel.dll".to_owned(), true, 0x800) {
        kernel(|state| state.wrong.push(format!("loaded {asked:?}")));
    }
    if looks_up("LoadLibraryExW") {
        std::ptr::without_provenance_mut(LOADED)
    } else {
        std::ptr::null_mut()
    }
}

unsafe extern "system" fn stand_find(library: Handle, name: *const u8) -> Option<Export> {
    if library.addr() != LOADED {
        kernel(|state| state.wrong.push("looked in no library".to_owned()));
    }
    // SAFETY: the module's names end in a NUL.
    let name = unsafe { CStr::from_ptr(name.cast()) };
    if !looks_up("GetProcAddress") {
        return None;
    }
    if name == CREATE {
        // SAFETY: one function pointer for another of the same convention, turned
        // back by the module before it is called.
        Some(unsafe { std::mem::transmute::<Create, Export>(stand_create) })
    } else if name == CLOSE {
        // SAFETY: as above.
        Some(unsafe { std::mem::transmute::<Close, Export>(stand_close) })
    } else if name == VERSION {
        // SAFETY: as above.
        Some(unsafe { std::mem::transmute::<Version, Export>(stand_version) })
    } else if name == SUPPORT {
        // SAFETY: as above.
        Some(unsafe { std::mem::transmute::<Support, Export>(stand_support) })
    } else {
        kernel(|state| state.wrong.push(format!("looked for {name:?}")));
        None
    }
}

unsafe extern "system" fn stand_version(
    major: u32,
    available: *mut u8,
    minor: *mut u32,
) -> HResult {
    if major != 1 {
        kernel(|state| state.wrong.push(format!("asked for version {major}")));
    }
    let answer = system(|answers| answers.version);
    // SAFETY: the module passes a live `BOOLEAN`.
    unsafe { available.write(answer.0) };
    // SAFETY: the module passes a live `DWORD`.
    unsafe { minor.write(answer.1) };
    result("IsProcessSecurityEnvironmentVersionSupported")
}

unsafe extern "system" fn stand_support(flags: *mut u64) -> HResult {
    // SAFETY: the module passes a live slot of eight bytes.
    unsafe { flags.write(system(|answers| answers.support)) };
    result("QueryProcessSecurityEnvironmentSupport")
}

unsafe extern "system" fn stand_create(
    specification: *const u8,
    size: u32,
    flags: u32,
    environment: *mut Handle,
) -> HResult {
    let mut read = Vec::new();
    for place in 0..usize::try_from(size).unwrap_or(0) {
        // SAFETY: the module passes `size` live bytes.
        read.push(unsafe { specification.wrapping_add(place).read() });
    }
    system(|answers| answers.asked = Some((read, flags)));
    let answer = result("CreateProcessSecurityEnvironment");
    let leaves = system(|answers| {
        if answer < 0 {
            answers.leaves_handle
        } else {
            !answers.forgets_handle
        }
    });
    if leaves {
        let handle = kernel(|state| state.give(Object::Environment));
        // SAFETY: the module passes a live out-pointer.
        unsafe { environment.write(handle) };
    }
    answer
}

/// Closing ends the child, as the flag of the creation asks for.
unsafe extern "system" fn stand_close(environment: Handle) {
    let ended = kernel(|state| {
        state.expect(
            "CloseProcessSecurityEnvironment",
            environment,
            Object::Environment,
        );
        let _held = state.open.remove(&environment.addr());
        let runs = state.made.is_some_and(|made| made.ended.is_none());
        if runs {
            state.end(1);
        }
        runs
    });
    system(|answers| {
        answers.ended_by_close = answers.ended_by_close.saturating_add(u32::from(ended));
    });
}

/// The constant that means the process that asks: minus one.
const THIS_PROCESS: usize = usize::MAX;

unsafe extern "system" fn stand_this_process() -> Handle {
    std::ptr::without_provenance_mut(THIS_PROCESS)
}

unsafe extern "system" fn stand_open_token(
    process: Handle,
    access: u32,
    token: *mut Handle,
) -> Bool {
    let own = process.addr() == THIS_PROCESS;
    let handle = kernel(|state| {
        if !own {
            state.expect("OpenProcessToken", process, Object::Process);
        }
        if access != 8 {
            state.wrong.push(format!("token access {access}"));
        }
        state
            .lets("OpenProcessToken")
            .then(|| state.give(Object::Token))
    });
    let Some(handle) = handle else { return 0 };
    system(|answers| answers.own_token = own.then(|| handle.addr()));
    // SAFETY: the module passes a live out-pointer.
    unsafe { token.write(handle) };
    1
}

unsafe extern "system" fn stand_token(
    token: Handle,
    class: i32,
    info: *mut c_void,
    length: u32,
    returned: *mut u32,
) -> Bool {
    let own = system(|answers| {
        (answers.own_token == Some(token.addr())).then_some(answers.launcher_confined)
    });
    let confined = kernel(|state| {
        state.expect("GetTokenInformation", token, Object::Token);
        if (class, length) != (29, 4) {
            state.wrong.push(format!("token class {class}, {length}"));
        }
        let confined = own.unwrap_or_else(|| state.made.is_some_and(|made| made.confined));
        state.lets("GetTokenInformation").then_some(confined)
    });
    let Some(confined) = confined else { return 0 };
    // SAFETY: the module passes a live `DWORD` for the answer.
    unsafe { info.cast::<u32>().write(u32::from(confined)) };
    // SAFETY: the module passes a live `DWORD` for the length.
    unsafe { returned.write(4) };
    1
}

/// The stand-in table of pointers.
const STAND_IN: Api = Api {
    launch: LAUNCH,
    load_library: stand_load,
    find_export: stand_find,
    this_process: stand_this_process,
    open_token: stand_open_token,
    token_information: stand_token,
};

/// Some bytes: the module hands them on and does not read them.
const SPECIFICATION: &[u8] = b"a specification";

/// An environment on a new stand-in kernel where the calls at `fails` fail.
fn environment(fails: &[usize], answers: System) -> Result<Environment, SandboxError> {
    begin(Kernel {
        fails: fails.to_vec(),
        ..Kernel::default()
    });
    SYSTEM.set(answers);
    Environment::new(&STAND_IN, SPECIFICATION)
}

/// Start a child in a new sandbox, with the launch's calls at `fails` failing and a
/// kernel that ignores the job or the sandbox. Also the sandbox, still held.
fn launch(
    fails: &[usize],
    ignores_job: bool,
    ignores_sandbox: bool,
) -> Result<(Arc<Environment>, Result<Contained, LaunchError>), SandboxError> {
    let sandbox = Arc::new(environment(&[], System::default())?);
    kernel(|state| {
        state.calls.clear();
        state.fails = fails.to_vec();
        state.ignores_job = ignores_job;
        state.ignores_sandbox = ignores_sandbox;
    });
    let started = launch_in(Arc::clone(&sandbox));
    Ok((sandbox, started))
}

/// The calls of making an environment, in order.
const MAKING: [&str; 10] = [
    "OpenProcessToken",
    "GetTokenInformation",
    "LoadLibraryExW",
    "GetProcAddress",
    "GetProcAddress",
    "GetProcAddress",
    "GetProcAddress",
    "IsProcessSecurityEnvironmentVersionSupported",
    "QueryProcessSecurityEnvironmentSupport",
    "CreateProcessSecurityEnvironment",
];
/// The place of the creation in them.
const CREATION: usize = 9;

/// The calls of a start in a sandbox, in order.
const STARTING: [&str; 15] = [
    "CreateJobObjectW",
    "SetInformationJobObject",
    "InitializeProcThreadAttributeList (size)",
    "InitializeProcThreadAttributeList",
    "UpdateProcThreadAttribute",
    "UpdateProcThreadAttribute",
    "SetHandleInformation",
    "SetHandleInformation",
    "SetHandleInformation",
    "CreateProcessW",
    "AssignProcessToJobObject",
    "IsProcessInJob",
    "OpenProcessToken",
    "GetTokenInformation",
    "ResumeThread",
];

#[test]
fn an_environment_ends_its_processes_on_close_and_is_closed_once() -> Outcome {
    let made = environment(&[], System::default())?;
    kernel(|state| assert_eq!(state.calls, MAKING, "the calls, in order"));
    assert_eq!(
        system(|answers| answers.asked.clone()),
        Some((SPECIFICATION.to_vec(), 1)),
        "the whole specification, and terminate-on-close"
    );
    drop(made);
    settled("a dropped environment");
    Ok(())
}

/// Every call that may fail, failing alone.
#[test]
fn sim_each_call_failing_in_turn_makes_no_environment() {
    for (place, call) in MAKING.iter().enumerate() {
        let refused = environment(&[place], System::default());
        assert!(
            matches!(
                refused,
                Err(SandboxError::Os { ref source, .. })
                    if source.raw_os_error() == Some(NO_RESOURCES)
            ),
            "{call} failed with its own error: {refused:?}"
        );
        drop(refused);
        settled(call);
    }
}

/// A Windows without the calls, with some, with them turned off, or with too little
/// behind them is told as one that lacks the sandbox, by what is missing.
#[test]
fn a_windows_without_the_sandbox_is_named_as_one() {
    let default = System::default;
    let lookup = |lookup_error| System {
        lookup_error,
        ..default()
    };
    let refusal = |refusal| System {
        refusal,
        ..default()
    };
    let version = |available, minor| System {
        version: (available, minor),
        ..default()
    };
    let support = |support| System {
        support,
        ..default()
    };
    let (old, off) = (
        "version 1.1 of the sandbox policy",
        "the feature, which is turned off,",
    );
    let weak = "the enforcement of denied and listed folders";
    for (fails, answers, expected) in [
        (vec![2], lookup(126), "processmodel.dll"),
        (vec![3], lookup(127), "CreateProcessSecurityEnvironment"),
        (vec![4], lookup(127), "CloseProcessSecurityEnvironment"),
        (
            vec![5],
            lookup(127),
            "IsProcessSecurityEnvironmentVersionSupported",
        ),
        (
            vec![6],
            lookup(127),
            "QueryProcessSecurityEnvironmentSupport",
        ),
        // E_NOTIMPL, and the HRESULT of ERROR_CALL_NOT_IMPLEMENTED.
        (vec![7], refusal(-0x7FFF_BFFF), off),
        (vec![8], refusal(-0x7FFF_BFFF), off),
        (vec![CREATION], refusal(-0x7FF8_FF88), off),
        (vec![], version(0, 2), old),
        (vec![], version(1, 0), old),
        (vec![], support(0x1E), weak),
        (vec![], support(0x1B), weak),
    ] {
        let refused = environment(&fails, answers);
        assert!(
            matches!(refused, Err(SandboxError::Unavailable { missing }) if missing == expected),
            "{expected}: {refused:?}"
        );
        drop(refused);
        settled(expected);
    }
    // The lowest answer that is enough.
    let enough = System {
        version: (1, 1),
        support: 5,
        ..System::default()
    };
    assert!(environment(&[], enough).is_ok(), "no more is asked for");
    settled("the lowest answer");
}

#[test]
fn a_creation_an_administrator_forbade_or_that_answers_oddly_is_refused() {
    // The HRESULT of ERROR_ACCESS_DISABLED_BY_POLICY.
    let forbidden = System {
        refusal: -0x7FF8_FB14,
        ..System::default()
    };
    let refused = environment(&[CREATION], forbidden);
    assert!(
        matches!(refused, Err(SandboxError::BlockedByPolicy)),
        "forbidden: {refused:?}"
    );
    settled("a forbidden creation");
    let no_handle = System {
        forgets_handle: true,
        ..System::default()
    };
    let refused = environment(&[], no_handle);
    assert!(
        matches!(refused, Err(SandboxError::Os { .. })),
        "no handle: {refused:?}"
    );
    settled("a creation without a handle");
    let left_handle = System {
        leaves_handle: true,
        ..System::default()
    };
    let refused = environment(&[CREATION], left_handle);
    assert!(
        matches!(refused, Err(SandboxError::Os { .. })),
        "a handle beside a failure: {refused:?}"
    );
    settled("a failed creation that left a handle");
}

/// A launcher in an `AppContainer` is told so, and nothing is made: its child could
/// answer the question about its token without being in any sandbox made here.
#[test]
fn a_launcher_that_is_confined_itself_makes_no_sandbox() {
    let confined = System {
        launcher_confined: true,
        ..System::default()
    };
    let refused = environment(&[], confined);
    assert!(
        matches!(refused, Err(SandboxError::LauncherConfined)),
        "its own refusal: {refused:?}"
    );
    kernel(|state| {
        assert_eq!(
            Some(state.calls.as_slice()),
            MAKING.get(..2),
            "asked about itself, and nothing else"
        );
    });
    drop(refused);
    settled("a confined launcher");
}

/// The first refusal is not lost behind a stop that fails too, and what is left ends
/// with the environment.
#[test]
fn a_child_that_is_neither_let_run_nor_stopped_names_both_causes() -> Outcome {
    // `TerminateProcess` comes right after `IsProcessInJob`.
    let (sandbox, started) = launch(&[12], true, false)?;
    let refusal = started.err().ok_or("a child outside its job was started")?;
    assert!(
        matches!(
            refusal,
            LaunchError::NotStopped { ref cause, ref source }
                if matches!(**cause, LaunchError::NotInJob)
                    && source.raw_os_error() == Some(NO_RESOURCES)
        ),
        "both: {refusal:?}"
    );
    let first = std::error::Error::source(&refusal).map(ToString::to_string);
    assert_eq!(
        first,
        Some(LaunchError::NotInJob.to_string()),
        "the chain leads to the first"
    );
    drop(sandbox);
    settled("a child that was not stopped");
    assert_eq!(
        system(|answers| answers.ended_by_close),
        1,
        "the environment ended it, and it never ran"
    );
    Ok(())
}

#[test]
fn a_sandboxed_child_is_assigned_and_asked_about_before_it_runs() -> Outcome {
    let (sandbox, started) = launch(&[], false, false)?;
    let started = started?;
    kernel(|state| {
        assert_eq!(state.calls, STARTING, "the calls, in order");
        let asked = state.asked.clone().unwrap_or_default();
        assert_eq!(
            (asked.jobs, asked.sandboxes),
            (Vec::new(), vec![sandbox.handle().addr()]),
            "the creating call names the environment and no job"
        );
        assert_eq!(state.limits, Some(LIMITS), "the job was told its limits");
        assert_eq!(
            state.made,
            Some(Made {
                member: true,
                confined: true,
                ran: true,
                ended: None
            }),
            "the child runs in both"
        );
    });
    drop(sandbox);
    assert_eq!(started.status_within(0)?, None, "it outlives its sandbox");
    kernel(|state| {
        assert_eq!(
            state.open.values().copied().collect::<Vec<_>>(),
            [Object::Environment, Object::Job, Object::Process],
            "the environment is open as long as the child"
        );
    });
    drop(started);
    settled("a dropped launch");
    assert_eq!(
        system(|answers| answers.ended_by_close),
        0,
        "the job had ended the child before the environment closed"
    );
    Ok(())
}

#[test]
fn one_environment_takes_one_child_after_another() -> Outcome {
    let (sandbox, first) = launch(&[], false, false)?;
    drop(first?);
    for round in 0..3 {
        kernel(|state| {
            state.made = None;
            state.asked = None;
        });
        let next = launch_in(Arc::clone(&sandbox))?;
        assert!(
            kernel(|state| state.made.is_some_and(|made| made.ran && made.confined)),
            "round {round}: it runs confined"
        );
        drop(next);
        assert!(
            kernel(|state| state.open.values().eq([&Object::Environment])),
            "round {round}: only the environment is held"
        );
    }
    drop(sandbox);
    settled("a used environment");
    Ok(())
}

/// Every call of a start failing alone: refused, never let run, and nothing left.
#[test]
fn sim_each_call_of_a_sandboxed_start_failing_in_turn_runs_nothing() -> Outcome {
    for (place, call) in STARTING.iter().enumerate() {
        let (sandbox, started) = launch(&[place], false, false)?;
        assert!(
            matches!(
                started,
                Err(LaunchError::Os { ref source, .. })
                    if source.raw_os_error() == Some(NO_RESOURCES)
            ),
            "{call} failed with its own error: {started:?}"
        );
        kernel(|state| {
            assert!(
                state
                    .made
                    .is_none_or(|made| !made.ran && made.ended.is_some()),
                "{call}: the child was ended before it ran: {:?}",
                state.made
            );
        });
        drop(sandbox);
        settled(call);
    }
    Ok(())
}

#[test]
fn a_child_outside_its_job_or_its_sandbox_is_stopped_before_it_runs() -> Outcome {
    for (ignores_job, ignores_sandbox) in [(true, false), (false, true), (true, true)] {
        let case = format!("ignores the job {ignores_job}, the sandbox {ignores_sandbox}");
        let (sandbox, started) = launch(&[], ignores_job, ignores_sandbox)?;
        let typed = match started {
            Err(LaunchError::NotInJob) => ignores_job,
            Err(LaunchError::NotConfined) => ignores_sandbox && !ignores_job,
            _ => false,
        };
        assert!(typed, "{case}: {started:?}");
        kernel(|state| {
            assert!(
                state
                    .calls
                    .ends_with(&["TerminateProcess", "WaitForSingleObject"])
                    && !state.calls.contains(&"ResumeThread"),
                "{case}: stopped and seen gone, never let run: {:?}",
                state.calls
            );
        });
        drop(sandbox);
        settled(&case);
        assert_eq!(
            system(|answers| answers.ended_by_close),
            0,
            "{case}: it was gone before the environment closed"
        );
    }
    Ok(())
}

/// Seeded: any set of calls fails, on a kernel that may ignore the job and the
/// sandbox. A child runs only where the start succeeded, and what a refused stop
/// leaves never ran and goes with the environment.
#[test]
fn sim_any_calls_failing_run_nothing_outside_the_sandbox() -> Outcome {
    #[cfg(miri)]
    const SEEDS: u64 = 40;
    #[cfg(not(miri))]
    const SEEDS: u64 = 4096;
    let mut left_to_the_environment = 0_u32;
    for seed in 0..SEEDS {
        let mut stream = crate::seeded::Seeded::from_seed(seed);
        let ignores_job = stream.below(3)? == 0;
        let ignores_sandbox = stream.below(3)? == 0;
        let mut fails = Vec::new();
        for _ in 0..stream.below(4)? {
            // The later calls are the ones with a child to lose.
            fails.push(usize::try_from(stream.below(12)?.saturating_add(8))?);
        }
        let case = format!("seed {seed}: {fails:?}, ignores {ignores_job} {ignores_sandbox}");
        let (sandbox, started) = launch(&fails, ignores_job, ignores_sandbox)?;
        let started_ok = started.is_ok();
        drop(started);
        kernel(|state| {
            if let Some(made) = state.made {
                assert_eq!(made.ran, started_ok, "{case}: it ran only if it started");
            }
        });
        drop(sandbox);
        left_to_the_environment =
            left_to_the_environment.saturating_add(system(|answers| answers.ended_by_close));
        settled(&case);
    }
    #[cfg(not(miri))]
    assert!(
        left_to_the_environment > 0,
        "the sweep reached a child that only the close ended"
    );
    Ok(())
}
