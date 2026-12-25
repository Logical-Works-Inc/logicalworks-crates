//! The launch seam against stand-ins (run by the `miri-unsafe` lane); `live`
//! asks the kernel.
//!
//! The model keeps every handle it gave out, the attribute list and the one
//! child, and records in `wrong` what a kernel would not forgive or a launch
//! must never do: a handle closed twice, a value read after it was let go, a
//! child that ran outside its job. An `extern "system"` stand-in cannot fail a
//! test by panicking, so every test ends in [`settled`], which reads the record.

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::*;

/// The live kernel.
#[cfg(not(miri))]
pub(in crate::process::windows) mod live;
/// What a launch reads of a command.
#[cfg(not(miri))]
mod text;

/// What a handle of the stand-in names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::process::windows) enum Object {
    /// The job.
    Job,
    /// The child.
    Process,
    /// The child's first thread.
    Thread,
    /// A pipe end held for the child, and whether a child may inherit it.
    End(bool),
    /// A security environment.
    Environment,
    /// The child's token.
    Token,
}

/// The process the stand-in made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::process::windows) struct Made {
    /// Whether it is in the job.
    pub(in crate::process::windows) member: bool,
    /// Whether it is in a security environment.
    pub(in crate::process::windows) confined: bool,
    /// Whether its first thread was let run.
    pub(in crate::process::windows) ran: bool,
    /// Its exit code, once it ended.
    pub(in crate::process::windows) ended: Option<u32>,
}

/// What `CreateProcessW` was asked for, read through its pointers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::process::windows) struct Asked {
    /// The program.
    pub(in crate::process::windows) application: String,
    /// The command line.
    line: String,
    /// The environment block's units, without the closing NUL of the block.
    pub(in crate::process::windows) environment: String,
    /// The directory.
    pub(in crate::process::windows) directory: Option<String>,
    /// Whether handles are inherited, and the creation flags.
    inherit_and_flags: (Bool, u32),
    /// The addresses of the three streams.
    streams: Vec<usize>,
    /// The addresses in the handle list.
    listed: Vec<usize>,
    /// The addresses in the job list.
    pub(in crate::process::windows) jobs: Vec<usize>,
    /// The addresses in the attribute that names a security environment.
    pub(in crate::process::windows) sandboxes: Vec<usize>,
}

/// The stand-in kernel's state for one test.
#[derive(Default)]
pub(in crate::process::windows) struct Kernel {
    /// Every open handle, by address.
    pub(in crate::process::windows) open: BTreeMap<usize, Object>,
    /// The last address given out.
    pub(in crate::process::windows) last_address: usize,
    /// The calls made that may fail, in order.
    pub(in crate::process::windows) calls: Vec<&'static str>,
    /// The places in `calls` that fail.
    pub(in crate::process::windows) fails: Vec<usize>,
    /// The error the last failed call left.
    pub(in crate::process::windows) error: i32,
    /// Whether the job is taken and not followed: by the creation, and by an
    /// assignment.
    pub(in crate::process::windows) ignores_job: bool,
    /// Whether the pipe ends are real ones, which this kernel first hears of when
    /// they are made inheritable and never sees closed.
    pub(in crate::process::windows) real_ends: bool,
    /// Whether creation takes the security environment and does not follow it.
    pub(in crate::process::windows) ignores_sandbox: bool,
    /// The attribute list's values, while there is a list.
    pub(in crate::process::windows) list: Option<Vec<(usize, *const c_void, usize)>>,
    /// The child.
    pub(in crate::process::windows) made: Option<Made>,
    /// What it was asked for with.
    pub(in crate::process::windows) asked: Option<Asked>,
    /// The limits the job was told, beside the kill of its members.
    pub(in crate::process::windows) limits: Option<Encoded>,
    /// What must never happen, and did.
    pub(in crate::process::windows) wrong: Vec<String>,
}

thread_local! {
    /// The stand-in kernel this thread's test drives.
    static KERNEL: RefCell<Kernel> = RefCell::new(Kernel::default());
}

/// `ERROR_NO_SYSTEM_RESOURCES`: the error of every call made to fail.
pub(in crate::process::windows) const NO_RESOURCES: i32 = 1450;
/// The size the stand-in's attribute list asks for: no multiple of a word, so
/// that rounding down would show.
const LIST_BYTES: usize = 75;
/// The child's id.
const CHILD: u32 = 4321;

impl Kernel {
    /// A new handle for `object`.
    pub(in crate::process::windows) fn give(&mut self, object: Object) -> Handle {
        self.last_address = self.last_address.saturating_add(4);
        self.open.insert(self.last_address, object);
        std::ptr::without_provenance_mut(self.last_address)
    }

    /// Whether the call `name` is let through; if not, its error is left.
    pub(in crate::process::windows) fn lets(&mut self, name: &'static str) -> bool {
        let refuses = self.fails.contains(&self.calls.len());
        self.calls.push(name);
        if refuses {
            self.error = NO_RESOURCES;
        }
        !refuses
    }

    /// Record that `call` was given `handle` for something it is not.
    pub(in crate::process::windows) fn expect(
        &mut self,
        call: &str,
        handle: Handle,
        object: Object,
    ) {
        let found = self.open.get(&handle.addr());
        if found != Some(&object) {
            self.wrong.push(format!("{call} was given {found:?}"));
        }
    }

    /// End the child with `code`, if it still runs.
    pub(in crate::process::windows) fn end(&mut self, code: u32) {
        if let Some(made) = self.made.as_mut()
            && made.ended.is_none()
        {
            made.ended = Some(code);
        }
    }

    /// End the child as the job does, if it is a member.
    fn end_members(&mut self) {
        if self.made.is_some_and(|made| made.member) {
            self.end(1);
        }
    }
}

/// Run `call` on the stand-in kernel.
pub(in crate::process::windows) fn kernel<T>(call: impl FnOnce(&mut Kernel) -> T) -> T {
    KERNEL.with_borrow_mut(call)
}

/// A call of the module above that a launch never makes.
fn stray(name: &str) -> Bool {
    kernel(|state| state.wrong.push(format!("{name} was called")));
    0
}

unsafe extern "system" fn stand_open(_access: u32, _inherit: Bool, _pid: u32) -> Handle {
    let _never = stray("OpenProcess");
    std::ptr::null_mut()
}

unsafe extern "system" fn stand_times(
    _handle: Handle,
    _creation: *mut super::super::FileTime,
    _exit: *mut super::super::FileTime,
    _kernel: *mut super::super::FileTime,
    _user: *mut super::super::FileTime,
) -> Bool {
    stray("GetProcessTimes")
}

unsafe extern "system" fn stand_snapshot(_flags: u32, _pid: u32) -> Handle {
    let _never = stray("CreateToolhelp32Snapshot");
    std::ptr::null_mut()
}

unsafe extern "system" fn stand_entry(
    _snapshot: Handle,
    _entry: *mut super::super::ProcessEntry,
) -> Bool {
    stray("Process32FirstW")
}

/// Only a launch in a sandbox makes this call.
unsafe extern "system" fn stand_assign(job: Handle, process: Handle) -> Bool {
    let sandboxed = |state: &mut Kernel| {
        let asked = state.asked.as_ref();
        asked.is_some_and(|asked| !asked.sandboxes.is_empty())
    };
    if !kernel(sandboxed) {
        return stray("AssignProcessToJobObject");
    }
    kernel(|state| {
        state.expect("AssignProcessToJobObject", job, Object::Job);
        state.expect("AssignProcessToJobObject", process, Object::Process);
        let let_through = state.lets("AssignProcessToJobObject");
        let follows = let_through && !state.ignores_job;
        if let Some(made) = state.made.as_mut() {
            made.member |= follows;
        }
        Bool::from(let_through)
    })
}

unsafe extern "system" fn stand_close(handle: Handle) -> Bool {
    kernel(|state| match state.open.remove(&handle.addr()) {
        Some(Object::Job) => state.end_members(),
        Some(Object::Environment) => {
            state
                .wrong
                .push("CloseHandle closed an environment".to_owned());
        }
        Some(Object::Process | Object::Thread | Object::End(_) | Object::Token) => {}
        None => state.wrong.push(format!("closed twice: {handle:?}")),
    });
    1
}

unsafe extern "system" fn stand_terminate(process: Handle, code: u32) -> Bool {
    kernel(|state| {
        state.expect("TerminateProcess", process, Object::Process);
        let let_through = state.lets("TerminateProcess");
        if let_through {
            state.end(code);
        }
        Bool::from(let_through)
    })
}

unsafe extern "system" fn stand_wait(process: Handle, milliseconds: u32) -> u32 {
    kernel(|state| {
        state.expect("WaitForSingleObject", process, Object::Process);
        if !state.lets("WaitForSingleObject") {
            return u32::MAX;
        }
        if state.made.is_some_and(|made| made.ended.is_some()) {
            return super::super::WAIT_OBJECT_0;
        }
        if milliseconds == INFINITE {
            state.wrong.push("a wait that never ends".to_owned());
        }
        super::super::WAIT_TIMEOUT
    })
}

unsafe extern "system" fn stand_create_job(_attributes: *mut c_void, _name: *const u16) -> Handle {
    kernel(|state| {
        if state.lets("CreateJobObjectW") {
            state.give(Object::Job)
        } else {
            std::ptr::null_mut()
        }
    })
}

unsafe extern "system" fn stand_set_job_info(
    job: Handle,
    class: i32,
    info: *mut c_void,
    length: u32,
) -> Bool {
    let sized = usize::try_from(length) == Ok(std::mem::size_of::<super::super::ExtendedLimit>());
    // SAFETY: the module passes a live `ExtendedLimit` of the length it names.
    let told = unsafe { info.cast::<super::super::ExtendedLimit>().as_ref() };
    kernel(|state| {
        state.expect("SetInformationJobObject", job, Object::Job);
        let kill = super::super::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        match told {
            Some(told)
                if sized
                    && class == super::super::JOB_EXTENDED_CLASS
                    && told.basic.flags & kill != 0 =>
            {
                state.limits = Some(Encoded {
                    flags: told.basic.flags & !kill,
                    job_memory: told.job_memory,
                    process_memory: told.process_memory,
                    active_processes: told.basic.active_process_limit,
                    process_user_time: told.basic.per_process_user_time,
                });
            }
            _ => state
                .wrong
                .push("a job that does not kill its members".to_owned()),
        }
        if state.made.is_some() {
            state
                .wrong
                .push("a limit came after the child was made".to_owned());
        }
        Bool::from(state.lets("SetInformationJobObject"))
    })
}

unsafe extern "system" fn stand_query_job(
    _job: Handle,
    _class: i32,
    _info: *mut c_void,
    _length: u32,
    _returned: *mut u32,
) -> Bool {
    stray("QueryInformationJobObject")
}

unsafe extern "system" fn stand_terminate_job(job: Handle, _code: u32) -> Bool {
    kernel(|state| {
        state.expect("TerminateJobObject", job, Object::Job);
        let let_through = state.lets("TerminateJobObject");
        if let_through {
            state.end_members();
        }
        Bool::from(let_through)
    })
}

/// The last error the stand-in left.
fn stand_last_error() -> io::Error {
    io::Error::from_raw_os_error(kernel(|state| state.error))
}

unsafe extern "system" fn stand_set_handle(handle: Handle, mask: u32, flags: u32) -> Bool {
    kernel(|state| {
        if (mask, flags) != (1, 1) {
            state.wrong.push(format!("handle flags {mask} {flags}"));
        }
        if state.real_ends {
            state
                .open
                .entry(handle.addr())
                .or_insert(Object::End(false));
        }
        state.expect("SetHandleInformation", handle, Object::End(false));
        let let_through = state.lets("SetHandleInformation");
        if let_through {
            state.open.insert(handle.addr(), Object::End(true));
        }
        Bool::from(let_through)
    })
}

unsafe extern "system" fn stand_initialize(
    list: *mut c_void,
    count: u32,
    _flags: u32,
    size: *mut usize,
) -> Bool {
    if list.is_null() {
        let let_through = kernel(|state| {
            let let_through = state.lets("InitializeProcThreadAttributeList (size)");
            if let_through {
                state.error = ERROR_INSUFFICIENT_BUFFER;
            }
            let_through
        });
        if let_through {
            // SAFETY: the module passes a live `usize` for the size.
            unsafe { size.write(LIST_BYTES) };
        }
        return 0;
    }
    // Written whole, so a buffer shorter than the size asked for is an error
    // Miri stops at.
    // SAFETY: the module passes a live buffer of the size this call named.
    unsafe { list.cast::<u8>().write_bytes(0xA5, LIST_BYTES) };
    kernel(|state| {
        if count != 2 {
            state.wrong.push(format!("room for {count} attributes"));
        }
        let let_through = state.lets("InitializeProcThreadAttributeList");
        if let_through && state.list.replace(Vec::new()).is_some() {
            state.wrong.push("a second list".to_owned());
        }
        Bool::from(let_through)
    })
}

unsafe extern "system" fn stand_update(
    _list: *mut c_void,
    _flags: u32,
    attribute: usize,
    value: *const c_void,
    size: usize,
    _previous: *mut c_void,
    _returned: *mut usize,
) -> Bool {
    kernel(|state| {
        let let_through = state.lets("UpdateProcThreadAttribute");
        match state.list.as_mut() {
            Some(list) if let_through => list.push((attribute, value, size)),
            Some(_) => {}
            None => state.wrong.push("an attribute with no list".to_owned()),
        }
        Bool::from(let_through)
    })
}

unsafe extern "system" fn stand_delete(_list: *mut c_void) {
    kernel(|state| {
        if state.list.take().is_none() {
            state.wrong.push("deleted a list twice".to_owned());
        }
    });
}

/// The text at `at`, up to its NUL.
fn text_at(at: *const u16) -> String {
    let mut units = Vec::new();
    let mut next = at;
    loop {
        // SAFETY: the module's texts end in a NUL, where this stops.
        let unit = unsafe { next.read() };
        if unit == 0 {
            return String::from_utf16_lossy(&units);
        }
        units.push(unit);
        // Not past the NUL, so still inside the text.
        next = next.wrapping_add(1);
    }
}

/// The variables of the block at `at`, each with its closing NUL.
fn block_at(at: *const u16) -> String {
    let mut block = String::new();
    let mut next = at;
    loop {
        let variable = text_at(next);
        if variable.is_empty() {
            return block;
        }
        next = next.wrapping_add(variable.encode_utf16().count().saturating_add(1));
        block.push_str(&variable);
        block.push('\0');
    }
}

/// The handles the attribute `wanted` of `list` points at, by address.
fn handles_of(list: &[(usize, *const c_void, usize)], wanted: usize) -> Vec<usize> {
    let mut found = Vec::new();
    for &(attribute, value, size) in list {
        if attribute == wanted {
            for place in 0..size.div_euclid(std::mem::size_of::<Handle>()) {
                let slot = value.cast::<Handle>().wrapping_add(place);
                // SAFETY: the values a list points at stay live as long as it.
                found.push(unsafe { slot.read() }.addr());
            }
        }
    }
    found
}

unsafe extern "system" fn stand_create(
    application: *const u16,
    line: *mut u16,
    process_security: *mut c_void,
    thread_security: *mut c_void,
    inherit: Bool,
    flags: u32,
    environment: *const c_void,
    directory: *const u16,
    startup: *const StartupInfo,
    made: *mut ProcessInformation,
) -> Bool {
    let list = kernel(|state| state.list.clone()).unwrap_or_default();
    // SAFETY: the module passes a live `STARTUPINFOEXW`.
    let startup = unsafe { &*startup };
    let asked = Asked {
        application: text_at(application),
        line: text_at(line),
        environment: block_at(environment.cast::<u16>()),
        directory: (!directory.is_null()).then(|| text_at(directory)),
        inherit_and_flags: (inherit, flags),
        streams: startup.streams.iter().map(|end| end.addr()).collect(),
        listed: handles_of(&list, HANDLE_LIST),
        jobs: handles_of(&list, JOB_LIST),
        sandboxes: handles_of(&list, SECURITY_ENVIRONMENT),
    };
    // The kernel may write to the line, so a line that is only lent is an error
    // Miri stops at.
    // SAFETY: the module passes a line of its own with at least its NUL.
    unsafe { line.write(0) };
    let handles = kernel(|state| {
        let sized = usize::try_from(startup.size) == Ok(std::mem::size_of::<StartupInfo>());
        if !sized || startup.flags != USE_STD_HANDLES || startup.attributes.is_null() {
            state.wrong.push("a malformed STARTUPINFOEXW".to_owned());
        }
        if !process_security.is_null() || !thread_security.is_null() {
            state
                .wrong
                .push("security attributes were named".to_owned());
        }
        for end in &asked.listed {
            if state.open.get(end) != Some(&Object::End(true)) {
                state
                    .wrong
                    .push("a listed handle cannot be inherited".to_owned());
            }
        }
        if state.real_ends {
            state
                .open
                .retain(|address, _| !asked.listed.contains(address));
        }
        let named = asked
            .jobs
            .iter()
            .any(|job| state.open.get(job) == Some(&Object::Job));
        let confined = asked
            .sandboxes
            .iter()
            .any(|sandbox| state.open.get(sandbox) == Some(&Object::Environment));
        state.asked = Some(asked);
        if !state.lets("CreateProcessW") {
            return None;
        }
        state.made = Some(Made {
            // Beside a security environment Windows ignores the job list.
            member: named && !confined && !state.ignores_job,
            confined: confined && !state.ignores_sandbox,
            ran: flags & 0x4 == 0,
            ended: None,
        });
        Some((state.give(Object::Process), state.give(Object::Thread)))
    });
    let Some((process, thread)) = handles else {
        return 0;
    };
    let answered = ProcessInformation {
        process,
        thread,
        process_id: CHILD,
        _thread_id: 8,
    };
    // SAFETY: the module passes a live `PROCESS_INFORMATION`.
    unsafe { made.write(answered) };
    1
}

unsafe extern "system" fn stand_in_job(process: Handle, job: Handle, result: *mut Bool) -> Bool {
    let (let_through, member) = kernel(|state| {
        state.expect("IsProcessInJob", process, Object::Process);
        state.expect("IsProcessInJob", job, Object::Job);
        let ends = |object: &Object| matches!(*object, Object::End(_));
        if state.open.values().any(ends) {
            state
                .wrong
                .push("the child's ends are still held".to_owned());
        }
        let let_through = state.lets("IsProcessInJob");
        (let_through, state.made.is_some_and(|made| made.member))
    });
    if let_through {
        // SAFETY: the module passes a live `BOOL`.
        unsafe { result.write(Bool::from(member)) };
    }
    Bool::from(let_through)
}

unsafe extern "system" fn stand_resume(thread: Handle) -> u32 {
    kernel(|state| {
        state.expect("ResumeThread", thread, Object::Thread);
        if !state.lets("ResumeThread") {
            return u32::MAX;
        }
        let sandboxed = state
            .asked
            .as_ref()
            .is_some_and(|asked| !asked.sandboxes.is_empty());
        if let Some(made) = state.made.as_mut() {
            made.ran = true;
            if !made.member {
                state.wrong.push("the child ran outside its job".to_owned());
            }
            if made.confined != sandboxed {
                state
                    .wrong
                    .push("the child ran outside its sandbox".to_owned());
            }
        }
        1
    })
}

unsafe extern "system" fn stand_exit_code(process: Handle, code: *mut u32) -> Bool {
    let ended = kernel(|state| {
        state.expect("GetExitCodeProcess", process, Object::Process);
        let ended = state.made.and_then(|made| made.ended);
        state.lets("GetExitCodeProcess").then_some(ended)
    });
    let Some(ended) = ended else { return 0 };
    // SAFETY: the module passes a live `u32`; 259 is what a running one answers.
    unsafe { code.write(ended.unwrap_or(259)) };
    1
}

/// The stand-in table of pointers.
pub(in crate::process::windows) const STAND_IN: Api = Api {
    kernel: super::super::Api {
        open_process: stand_open,
        close_handle: stand_close,
        terminate_process: stand_terminate,
        wait: stand_wait,
        times: stand_times,
        snapshot: stand_snapshot,
        first: stand_entry,
        next: stand_entry,
        create_job: stand_create_job,
        set_job_info: stand_set_job_info,
        query_job_info: stand_query_job,
        assign_job: stand_assign,
        terminate_job: stand_terminate_job,
        last_error: stand_last_error,
    },
    set_handle_information: stand_set_handle,
    initialize_list: stand_initialize,
    update_list: stand_update,
    delete_list: stand_delete,
    create_process: stand_create,
    is_process_in_job: stand_in_job,
    resume_thread: stand_resume,
    exit_code: stand_exit_code,
};

/// A pipe end of the stand-in, which closes as an `OwnedHandle` does.
struct End(Handle);

impl AsRawHandle for End {
    fn as_raw_handle(&self) -> Handle {
        self.0
    }
}

impl Drop for End {
    fn drop(&mut self) {
        // SAFETY: a stand-in call, which takes any handle.
        let _closed = unsafe { stand_close(self.0) };
    }
}

/// What the tests' error is.
pub(in crate::process::windows) type Outcome = Result<(), Box<dyn std::error::Error>>;

/// `C:\tools\git.exe status "a b"` as a start reads it. Written out, since
/// `std` reads a `Command` and a path through calls Miri does not have.
fn git_status() -> StartText {
    let ended = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    StartText {
        application: ended(r"C:\tools\git.exe"),
        line: ended(r#""C:\tools\git.exe" status "a b""#),
        environment: ended("=C:=C:\\work\0lang=C\0"),
        directory: Some(ended(r"C:\work")),
        limits: LIMITS,
    }
}

/// The limits of [`git_status`]: each field another number, so that two that were
/// swapped would show.
pub(in crate::process::windows) const LIMITS: Encoded = Encoded {
    flags: 0x30A,
    job_memory: 0x4000_0000,
    process_memory: 0x2000_0000,
    active_processes: 7,
    process_user_time: 50_000_000,
};

/// Begin a test with the stand-in kernel `state`.
pub(in crate::process::windows) fn begin(state: Kernel) {
    KERNEL.set(state);
}

/// Start [`git_status`] on a new stand-in kernel where the calls at `fails` fail.
fn launch(fails: &[usize], ignores_job: bool) -> Result<Contained, LaunchError> {
    begin(Kernel {
        fails: fails.to_vec(),
        ignores_job,
        ..Kernel::default()
    });
    Contained::start(&STAND_IN, git_status(), ends())
}

/// Start [`git_status`] on the stand-in kernel as it is, in `sandbox`.
pub(in crate::process::windows) fn launch_in(
    sandbox: Arc<Environment>,
) -> Result<Contained, LaunchError> {
    Contained::start_confined(&STAND_IN, git_status(), ends(), sandbox)
}

/// Three new pipe ends of the stand-in kernel.
fn ends() -> [End; 3] {
    [(); 3].map(|()| End(kernel(|state| state.give(Object::End(false)))))
}

/// Everything given out was taken back once, and no child is left.
pub(in crate::process::windows) fn settled(case: &str) {
    kernel(|state| {
        assert_eq!(
            state.wrong,
            Vec::<String>::new(),
            "{case}: {:?}",
            state.calls
        );
        assert_eq!(
            state.open,
            BTreeMap::new(),
            "{case}: every handle is closed"
        );
        assert!(
            state.list.is_none(),
            "{case}: the attribute list is deleted"
        );
        assert!(
            state.made.is_none_or(|made| made.ended.is_some()),
            "{case}: a child is left: {:?}",
            state.made
        );
    });
}

#[test]
fn a_launch_names_its_job_and_three_handles_in_the_creating_call() -> Outcome {
    let started = launch(&[], false)?;
    assert_eq!(started.id, CHILD, "the id is the child's");
    kernel(|state| {
        let asked = state.asked.clone().unwrap_or_default();
        let streams = vec![4, 8, 12];
        assert_eq!(
            asked,
            Asked {
                application: r"C:\tools\git.exe".to_owned(),
                line: r#""C:\tools\git.exe" status "a b""#.to_owned(),
                environment: "=C:=C:\\work\0lang=C\0".to_owned(),
                directory: Some(r"C:\work".to_owned()),
                inherit_and_flags: (1, 0x0808_0404),
                streams: streams.clone(),
                listed: streams,
                jobs: vec![16],
                sandboxes: Vec::new(),
            },
            "the creating call, whole"
        );
        assert_eq!(
            state.open.values().copied().collect::<Vec<_>>(),
            [Object::Job, Object::Process],
            "a started launch holds the job and the process alone"
        );
        assert_eq!(state.limits, Some(LIMITS), "the job was told its limits");
        assert_eq!(
            state.made,
            Some(Made {
                member: true,
                confined: false,
                ran: true,
                ended: None
            }),
            "the child runs in the job"
        );
    });
    drop(started);
    settled("a dropped launch");
    Ok(())
}

#[test]
fn an_exit_with_259_is_an_exit_and_a_running_child_has_no_status() -> Outcome {
    let started = launch(&[], false)?;
    assert_eq!(
        started.status_within(0)?,
        None,
        "it runs, whatever the code"
    );
    kernel(|state| state.end(259));
    assert_eq!(
        started
            .status_within(INFINITE)?
            .and_then(|status| status.code()),
        Some(259),
        "the wait tells an exit with 259 from a running child"
    );
    started.job.terminate()?;
    drop(started);
    settled("an ended launch");
    Ok(())
}

#[test]
fn a_failed_question_about_the_child_is_an_error_never_an_answer() -> Outcome {
    let started = launch(&[], false)?;
    kernel(|state| {
        state.end(0);
        let next = state.calls.len();
        // The wait, then the exit code after a wait that answers.
        state.fails = vec![next, next.saturating_add(2)];
    });
    for call in ["the wait", "the exit code"] {
        assert_eq!(
            started
                .status_within(0)
                .map_err(|error| error.raw_os_error()),
            Err(Some(NO_RESOURCES)),
            "{call} failed"
        );
    }
    drop(started);
    settled("failed questions");
    Ok(())
}

/// Every call that may fail, failing alone: the launch is refused by the step's
/// name, the child never ran, and nothing is left.
#[test]
fn sim_each_call_failing_in_turn_leaves_no_handle_and_no_process() {
    let mut failed_calls = Vec::new();
    for place in 0.. {
        let started = launch(&[place], false);
        let Some(call) = kernel(|state| state.calls.get(place).copied()) else {
            assert!(started.is_ok(), "no call failed");
            break;
        };
        failed_calls.push(call);
        match started {
            Err(LaunchError::Os { ref source, .. }) => assert_eq!(
                source.raw_os_error(),
                Some(NO_RESOURCES),
                "{call}: its own error is the refusal"
            ),
            ref other => assert!(other.is_err(), "{call} failed and the launch did not"),
        }
        assert!(
            kernel(|state| state.made.is_none_or(|made| !made.ran)),
            "{call}: the child never ran"
        );
        drop(started);
        settled(call);
    }
    assert_eq!(
        failed_calls,
        [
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
            "IsProcessInJob",
            "ResumeThread",
        ],
        "each fallible call of a launch failed once"
    );
}

#[test]
fn a_child_made_outside_its_job_is_stopped_before_it_runs() {
    let refused = launch(&[], true);
    assert!(
        matches!(refused, Err(LaunchError::NotInJob)),
        "the refusal is typed: {refused:?}"
    );
    kernel(|state| {
        assert!(
            state
                .calls
                .ends_with(&["IsProcessInJob", "TerminateProcess", "WaitForSingleObject"]),
            "stopped and seen gone, never let run: {:?}",
            state.calls
        );
    });
    settled("a child outside its job");
}

/// Seeded: any set of calls fails, on a kernel that may ignore the job. A live
/// child is left in one case, which its refusal names: outside the job, never
/// let run, and its stop refused.
#[test]
fn sim_any_calls_failing_leave_at_most_a_named_child_that_never_ran() -> Outcome {
    #[cfg(miri)]
    const SEEDS: u64 = 40;
    #[cfg(not(miri))]
    const SEEDS: u64 = 4096;
    let mut left_behind = 0_u32;
    for seed in 0..SEEDS {
        let mut stream = crate::seeded::Seeded::from_seed(seed);
        let ignores_job = stream.below(2)? == 0;
        let mut fails = Vec::new();
        for _ in 0..stream.below(4)? {
            // The later calls are the ones with a child to lose.
            fails.push(usize::try_from(stream.below(9)?.saturating_add(8))?);
        }
        let case = format!("seed {seed}: {fails:?}, ignores the job: {ignores_job}");
        let started = launch(&fails, ignores_job);
        let started_ok = started.is_ok();
        let stop_refused = matches!(
            started,
            Err(LaunchError::NotStopped { ref cause, .. })
                if matches!(**cause, LaunchError::NotInJob | LaunchError::Os { .. })
        );
        drop(started);
        if let Some(made) = kernel(|state| state.made) {
            assert_eq!(made.ran, started_ok, "{case}: it ran only if it started");
            if made.ended.is_none() {
                assert!(
                    ignores_job && stop_refused,
                    "{case}: an unnamed child is left"
                );
                left_behind = left_behind.saturating_add(1);
                kernel(|state| state.end(1));
            }
        }
        settled(&case);
    }
    #[cfg(not(miri))]
    assert!(
        left_behind > 0,
        "the sweep reached the one case that leaves a child"
    );
    Ok(())
}

/// A launch whose child stays suspended: this process stops where it asks
/// whether the child is in its job.
#[cfg(not(miri))]
pub(in crate::process::windows) const HELD: Api = Api {
    is_process_in_job: stand_hold,
    ..NATIVE
};

/// A launch in a sandbox that stops before the child is put in its job.
#[cfg(not(miri))]
pub(in crate::process::windows) const HELD_UNASSIGNED: Api = Api {
    kernel: super::super::Api {
        assign_job: stand_hold_unassigned,
        ..super::super::NATIVE
    },
    ..NATIVE
};

#[cfg(not(miri))]
unsafe extern "system" fn stand_hold_unassigned(_job: Handle, _process: Handle) -> Bool {
    live::hold();
    0
}

#[cfg(not(miri))]
unsafe extern "system" fn stand_hold(_process: Handle, _job: Handle, _result: *mut Bool) -> Bool {
    live::hold();
    0
}

/// Let every child started from now on inherit `end`.
#[cfg(not(miri))]
pub(in crate::process::windows) fn make_inheritable(end: &impl AsRawHandle) -> io::Result<()> {
    // SAFETY: `end` is open while it is borrowed; the flags are plain values.
    let set = unsafe {
        (NATIVE.set_handle_information)(
            end.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    if set == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Write one byte to whatever this process holds at `address`, if anything.
#[cfg(not(miri))]
pub(in crate::process::windows) fn write_at(address: usize) -> io::Result<()> {
    use std::os::windows::io::FromRawHandle as _;
    // SAFETY: the handle is only written through and never closed; the kernel
    // refuses one that is not open.
    let file = unsafe { std::fs::File::from_raw_handle(std::ptr::without_provenance_mut(address)) };
    io::Write::write_all(&mut &*std::mem::ManuallyDrop::new(file), b"x")
}
