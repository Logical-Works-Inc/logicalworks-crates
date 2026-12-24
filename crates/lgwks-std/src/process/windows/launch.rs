//! A process that is in a job object from its creation (larry#1068, ADR 0130).
//!
//! `std` can start a process and [`ProcessJob::assign`] can put it in a job
//! afterwards, and a launcher killed between the two leaves the process with no
//! owner. Windows takes the job in the creating call itself, which `std` does
//! not offer, so this file makes that call. The Director admitted `unsafe` for
//! it on 2026-12-24, in a few Windows-only files under the convention of
//! 2026-10-12: direct system calls only, behind FFI isolation, with a Miri
//! proof (INV-STD-UNSAFE-1).
//!
//! The order is the guarantee:
//!
//! 1. everything the caller wrote is judged and encoded, in safe code;
//! 2. the job is made, armed to kill its members when its handle closes;
//! 3. the process is created in that job, suspended, with its three pipe ends
//!    and no other handle, and this process closes those ends at once;
//! 4. the kernel is asked whether the process is in the job, and only then does
//!    it run its first instruction.
//!
//! This process holds the job's one handle, so its own death at any step closes
//! the job and kills what is in it.
//!
//! A start in a [`Sandbox`] differs in two steps (ADR 0131). Windows ignores a
//! job named beside a security environment, without an error (measured, larry's
//! ADR 0272), so step 3 names the environment alone, and the suspended process
//! is assigned to the job after it. Until then the environment owns it: closing
//! that ends its processes too. Step 4 also asks whether the process's token is
//! confined. No branch of this file starts a sandboxed command another way.
//!
//! The isolation is this file, as in the module above, whose [`Owned`] and
//! calls it shares:
//!
//! - one `extern "system"` block naming eight more `kernel32` functions;
//! - every call goes through [`Api`], a table of function pointers, so the
//!   tests drive these exact `unsafe` call sites against Rust stand-ins under
//!   the `miri-unsafe` gate lane;
//! - the attribute list borrows the values it points at for as long as it lives
//!   and is deleted once, on drop.

use std::ffi::{OsStr, c_void};
use std::fmt;
use std::io::{self, PipeReader, PipeWriter};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt as _;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;

use super::sandbox::{Environment, SECURITY_ENVIRONMENT, Sandbox};
use super::{Bool, Handle, Owned, ProcessJob, exited_from_wait};
use crate::process::DescendantSet;
use crate::process::command_line::{command_line, environment_block, folded};

/// Why a process was not started.
mod error;

pub use error::LaunchError;

/// `HANDLE_FLAG_INHERIT`.
const HANDLE_FLAG_INHERIT: u32 = 0x1;
/// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`: the only handles the child inherits.
const HANDLE_LIST: usize = 0x2_0002;
/// `PROC_THREAD_ATTRIBUTE_JOB_LIST`: the jobs the child is created in.
const JOB_LIST: usize = 0x2_000D;
/// `STARTF_USESTDHANDLES`.
const USE_STD_HANDLES: u32 = 0x100;
/// `CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT |
/// EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW`.
const CREATION_FLAGS: u32 = 0x4 | 0x400 | 0x8_0000 | 0x0800_0000;
/// `ERROR_INSUFFICIENT_BUFFER`: how the size of an attribute list is answered.
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
/// The variables a start in a sandbox sets to the scratch folder, whatever the
/// caller said: Windows makes its own folders below the last one.
const SCRATCH_VARIABLES: [&str; 3] = ["TEMP", "TMP", "LOCALAPPDATA"];
/// `INFINITE`.
const INFINITE: u32 = u32::MAX;
/// How long a process that was told to end is waited for, in milliseconds.
const STOP_WAIT: u32 = 5_000;

/// `STARTUPINFOEXW`.
#[repr(C)]
struct StartupInfo {
    /// `cb`: the size of the whole struct.
    size: u32,
    /// `lpReserved`, null.
    _reserved: *mut u16,
    /// `lpDesktop`, null: the desktop of this process.
    _desktop: *mut u16,
    /// `lpTitle`, null.
    _title: *mut u16,
    /// `dwX` to `dwFillAttribute`, unread without their flags.
    _window: [u32; 7],
    /// `dwFlags`.
    flags: u32,
    /// `wShowWindow` and `cbReserved2`, zero.
    _show: [u16; 2],
    /// `lpReserved2`, null.
    _reserved_bytes: *mut u8,
    /// `hStdInput`, `hStdOutput`, `hStdError`.
    streams: [Handle; 3],
    /// `lpAttributeList`.
    attributes: *mut c_void,
}

/// `PROCESS_INFORMATION`.
#[repr(C)]
struct ProcessInformation {
    /// `hProcess`.
    process: Handle,
    /// `hThread`.
    thread: Handle,
    /// `dwProcessId`.
    process_id: u32,
    /// `dwThreadId` (unread).
    _thread_id: u32,
}

// The sizes `<processthreadsapi.h>` and `<winbase.h>` give on a 64-bit target.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<StartupInfo>() == 112 && std::mem::size_of::<ProcessInformation>() == 24,
    "STARTUPINFOEXW is 112 bytes and PROCESS_INFORMATION 24 on a 64-bit target"
);

/// The calls a launch makes, as pointers, so the tests drive the same `unsafe`
/// call sites against stand-ins.
#[derive(Clone, Copy)]
pub(super) struct Api {
    /// The calls of the module above: the job, the waits and `CloseHandle`.
    pub(super) kernel: super::Api,
    /// `SetHandleInformation(handle, mask, flags)`.
    set_handle_information: unsafe extern "system" fn(Handle, u32, u32) -> Bool,
    /// `InitializeProcThreadAttributeList(list, count, flags, size)`.
    initialize_list: unsafe extern "system" fn(*mut c_void, u32, u32, *mut usize) -> Bool,
    /// `UpdateProcThreadAttribute(list, flags, attribute, value, size,
    /// previous, returned)`.
    update_list: unsafe extern "system" fn(
        *mut c_void,
        u32,
        usize,
        *const c_void,
        usize,
        *mut c_void,
        *mut usize,
    ) -> Bool,
    /// `DeleteProcThreadAttributeList(list)`.
    delete_list: unsafe extern "system" fn(*mut c_void),
    /// `CreateProcessW(application, line, process_security, thread_security,
    /// inherit, flags, environment, directory, startup, made)`.
    create_process: unsafe extern "system" fn(
        *const u16,
        *mut u16,
        *mut c_void,
        *mut c_void,
        Bool,
        u32,
        *const c_void,
        *const u16,
        *const StartupInfo,
        *mut ProcessInformation,
    ) -> Bool,
    /// `IsProcessInJob(process, job, result)`.
    is_process_in_job: unsafe extern "system" fn(Handle, Handle, *mut Bool) -> Bool,
    /// `ResumeThread(thread)`.
    resume_thread: unsafe extern "system" fn(Handle) -> u32,
    /// `GetExitCodeProcess(process, code)`.
    exit_code: unsafe extern "system" fn(Handle, *mut u32) -> Bool,
}

// SAFETY (declaration): each function is `kernel32`'s, with the signature
// `<handleapi.h>`, `<processthreadsapi.h>` and `<jobapi.h>` declare, in the
// `system` (stdcall on x86, C on x64/arm64) convention.
#[link(name = "kernel32")]
unsafe extern "system" {
    #[link_name = "SetHandleInformation"]
    fn set_handle_information(handle: Handle, mask: u32, flags: u32) -> Bool;
    #[link_name = "InitializeProcThreadAttributeList"]
    fn initialize_proc_thread_attribute_list(
        list: *mut c_void,
        count: u32,
        flags: u32,
        size: *mut usize,
    ) -> Bool;
    #[link_name = "UpdateProcThreadAttribute"]
    fn update_proc_thread_attribute(
        list: *mut c_void,
        flags: u32,
        attribute: usize,
        value: *const c_void,
        size: usize,
        previous: *mut c_void,
        returned: *mut usize,
    ) -> Bool;
    #[link_name = "DeleteProcThreadAttributeList"]
    fn delete_proc_thread_attribute_list(list: *mut c_void);
    #[link_name = "CreateProcessW"]
    fn create_process_w(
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
    ) -> Bool;
    #[link_name = "IsProcessInJob"]
    fn is_process_in_job(process: Handle, job: Handle, result: *mut Bool) -> Bool;
    #[link_name = "ResumeThread"]
    fn resume_thread(thread: Handle) -> u32;
    #[link_name = "GetExitCodeProcess"]
    fn get_exit_code_process(process: Handle, code: *mut u32) -> Bool;
}

/// The real kernel.
const NATIVE: Api = Api {
    kernel: super::NATIVE,
    set_handle_information,
    initialize_list: initialize_proc_thread_attribute_list,
    update_list: update_proc_thread_attribute,
    delete_list: delete_proc_thread_attribute_list,
    create_process: create_process_w,
    is_process_in_job,
    resume_thread,
    exit_code: get_exit_code_process,
};

/// `refusal` as an `Err`, traced on the way out.
fn refused<T>(refusal: LaunchError) -> Result<T, LaunchError> {
    #[cfg(feature = "trace")]
    crate::trace::debug!(error = %refusal, "windows launch: returning an error to the caller");
    Err(refusal)
}

/// `source` as the refusal of the step `action`.
fn step(action: &'static str) -> impl FnOnce(io::Error) -> LaunchError {
    move |source| LaunchError::Os { action, source }
}

/// The refusal of a call that just failed through `api`.
fn failed<T>(api: &Api, action: &'static str) -> Result<T, LaunchError> {
    refused(step(action)((api.kernel.last_error)()))
}

/// What the caller asked for, encoded: each text ends in a NUL.
pub(super) struct StartText {
    /// The program's absolute path, so no search path is read.
    application: Vec<u16>,
    /// The command line, which `CreateProcessW` may write to.
    line: Vec<u16>,
    /// The environment block.
    environment: Vec<u16>,
    /// The directory to start in, or this process's own.
    directory: Option<Vec<u16>>,
}

impl StartText {
    /// What `command` asks for. `cleared` says that it inherits no variable,
    /// which `std` does not tell. `scratch` is the scratch folder of the sandbox
    /// it is for.
    pub(super) fn of(
        command: &std::process::Command,
        cleared: bool,
        scratch: Option<&Path>,
    ) -> Result<Self, LaunchError> {
        let mut application = program(command.get_program())?;
        let arguments: Vec<Vec<u16>> = command.get_args().map(wide).collect();
        let line = match command_line(&application, arguments.iter().map(Vec::as_slice)) {
            Ok(line) => line,
            Err(refusal) => {
                return refused(LaunchError::Argument {
                    why: refusal.reason(),
                });
            }
        };
        application.push(0);
        let inherited: Vec<(Vec<u16>, Vec<u16>)> = if cleared {
            Vec::new()
        } else {
            std::env::vars_os()
                .map(|(name, value)| (wide(&name), wide(&value)))
                .collect()
        };
        let mut changes: Vec<(Vec<u16>, Option<Vec<u16>>)> = command
            .get_envs()
            .map(|(name, change)| (wide(name), change.map(wide)))
            .collect();
        if let Some(folder) = scratch {
            for_a_sandbox(&mut changes, cleared, folder)?;
        }
        let environment = match environment_block(
            inherited
                .iter()
                .map(|pair| (pair.0.as_slice(), pair.1.as_slice())),
            changes
                .iter()
                .map(|pair| (pair.0.as_slice(), pair.1.as_deref())),
        ) {
            Ok(block) => block,
            Err(refusal) => {
                return refused(LaunchError::Environment {
                    why: refusal.reason(),
                });
            }
        };
        let directory = command.get_current_dir().map(directory).transpose()?;
        Ok(Self {
            application,
            line,
            environment,
            directory,
        })
    }
}

/// Make `changes` the environment of a sandboxed command, whose scratch folder
/// is `scratch`.
///
/// What this process holds in its environment may be a secret, so a command that
/// would inherit it is refused and not cleared in silence. Windows starts nothing
/// in a security environment without `SystemRoot` and `LOCALAPPDATA`
/// (`microsoft/mxc`, `process_container/common/launch_diagnostics.rs`).
fn for_a_sandbox(
    changes: &mut Vec<(Vec<u16>, Option<Vec<u16>>)>,
    cleared: bool,
    scratch: &Path,
) -> Result<(), LaunchError> {
    if !cleared {
        return refused(LaunchError::Environment {
            why: "a sandboxed command inherits no variable: call env_clear and set each it needs",
        });
    }
    let is = |name: &[u16], wanted: &str| folded(name) == folded(&wide(OsStr::new(wanted)));
    if !changes
        .iter()
        .any(|change| change.1.is_some() && is(&change.0, "SystemRoot"))
    {
        return refused(LaunchError::Environment {
            why: "a sandboxed command needs SystemRoot, without which Windows does not start it",
        });
    }
    changes.retain(|change| {
        !SCRATCH_VARIABLES
            .iter()
            .any(|&wanted| is(&change.0, wanted))
    });
    changes.extend(
        SCRATCH_VARIABLES
            .iter()
            .map(|&name| (wide(OsStr::new(name)), Some(wide(scratch.as_os_str())))),
    );
    Ok(())
}

/// `text` as UTF-16 units, with no closing NUL.
fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().collect()
}

/// The full path of `name`, which must already be an absolute path of a program
/// Windows runs itself.
///
/// A relative name would be searched for, and a file planted where the search
/// looks first would run (CWE-427). A batch file is run by `cmd.exe`, which
/// reads the line again by rules the quoting here does not follow (CWE-78).
fn program(name: &OsStr) -> Result<Vec<u16>, LaunchError> {
    let path = Path::new(name);
    let refuse = |why| {
        refused(LaunchError::Program {
            path: path.to_path_buf(),
            why,
        })
    };
    if wide(name).contains(&0) {
        return refuse("its name holds a zero character");
    }
    if !path.is_absolute() {
        return refuse("it is not an absolute path");
    }
    // In full first: Windows drops the dots and spaces that end a name, so
    // `x.bat. .` is `x.bat`.
    let full = std::path::absolute(path).map_err(step("reading the program's path"))?;
    let units = wide(full.as_os_str());
    if is_batch(&units) {
        return refuse("it is a batch file, whose arguments cmd.exe would read again");
    }
    Ok(units)
}

/// Whether `path` names a file Windows hands to `cmd.exe`.
fn is_batch(path: &[u16]) -> bool {
    let text = String::from_utf16_lossy(path).to_ascii_lowercase();
    let name = text.trim_end_matches(['.', ' ']);
    name.ends_with(".bat") || name.ends_with(".cmd")
}

/// `path` with its closing NUL.
fn directory(path: &Path) -> Result<Vec<u16>, LaunchError> {
    let mut units = wide(path.as_os_str());
    if units.contains(&0) {
        return refused(LaunchError::Directory {
            path: path.to_path_buf(),
        });
    }
    units.push(0);
    Ok(units)
}

/// A `PROC_THREAD_ATTRIBUTE_LIST`, deleted once when dropped. It points at the
/// values it was given, so it borrows them for as long as it lives.
struct AttributeList<'values> {
    /// The table the list was made through, which also deletes it.
    api: &'static Api,
    /// The list, in words so that it is aligned for the pointers it holds.
    room: Vec<usize>,
    /// The values the list points at.
    values: PhantomData<&'values [Handle]>,
}

impl Drop for AttributeList<'_> {
    fn drop(&mut self) {
        // SAFETY: `room` holds a list that was initialised once and is deleted
        // here once.
        unsafe { (self.api.delete_list)(self.room.as_mut_ptr().cast::<c_void>()) };
    }
}

impl<'values> AttributeList<'values> {
    /// An empty list with room for `count` attributes.
    fn new(api: &'static Api, count: u32) -> Result<Self, LaunchError> {
        let action = "making the start's attribute list";
        let mut size: usize = 0;
        // SAFETY: a null list asks only for the size, written to the live
        // `usize`.
        let sized = unsafe { (api.initialize_list)(std::ptr::null_mut(), count, 0, &raw mut size) };
        if sized == 0 {
            let error = (api.kernel.last_error)();
            if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER) {
                return refused(step(action)(error));
            }
        }
        let mut room = vec![0_usize; size.div_ceil(std::mem::size_of::<usize>())];
        // SAFETY: `room` is live and holds at least the `size` bytes named,
        // which the call fills; `size` is a live `usize`.
        let made = unsafe {
            (api.initialize_list)(room.as_mut_ptr().cast::<c_void>(), count, 0, &raw mut size)
        };
        if made == 0 {
            return failed(api, action);
        }
        Ok(Self {
            api,
            room,
            values: PhantomData,
        })
    }

    /// Set `attribute` to the handles `values`.
    fn set(&mut self, attribute: usize, values: &'values [Handle]) -> Result<(), LaunchError> {
        // SAFETY: `room` holds an initialised list with room for this
        // attribute; `values` is live for as long as the list, and the size is
        // its own; the last two arguments are reserved and null.
        let set = unsafe {
            (self.api.update_list)(
                self.room.as_mut_ptr().cast::<c_void>(),
                0,
                attribute,
                values.as_ptr().cast::<c_void>(),
                std::mem::size_of_val(values),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if set == 0 {
            return failed(
                self.api,
                "naming what the process starts in and its handles",
            );
        }
        Ok(())
    }
}

/// What the creating call names beside the three handles: never both, because
/// Windows then ignores the job.
#[derive(Clone, Copy)]
enum Tie<'made> {
    /// The job the process is made in.
    Job(&'made ProcessJob),
    /// The security environment it is made in.
    Sandbox(&'made Environment),
}

impl Tie<'_> {
    /// The attribute, and the handle it names.
    fn attribute(self) -> (usize, Handle) {
        match self {
            Self::Job(job) => (JOB_LIST, job.handle),
            Self::Sandbox(environment) => (SECURITY_ENVIRONMENT, environment.handle()),
        }
    }
}

/// A process that was made and has not run.
struct Suspended {
    /// Its handle.
    process: Owned<'static>,
    /// Its first thread, which has never been resumed.
    thread: Owned<'static>,
    /// Its id.
    id: u32,
}

/// Make the process `text` describes in `tie`, suspended, with `ends` as its
/// three streams and no other handle. This process's `ends` are closed when
/// this returns, whatever it returns.
///
/// The caller holds the start lock: from the first call here to the close, the
/// ends are inheritable, and any other start would carry them away.
fn create<End: AsRawHandle>(
    api: &'static Api,
    text: &mut StartText,
    tie: Tie<'_>,
    ends: [End; 3],
) -> Result<Suspended, LaunchError> {
    let streams = ends.each_ref().map(AsRawHandle::as_raw_handle);
    let (attribute, handle) = tie.attribute();
    let tied = [handle];
    let mut list = AttributeList::new(api, 2)?;
    list.set(HANDLE_LIST, &streams)?;
    list.set(attribute, &tied)?;
    for stream in streams {
        // SAFETY: `stream` is open, held by `ends`; the flags are plain values.
        let set = unsafe {
            (api.set_handle_information)(stream, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
        };
        if set == 0 {
            return failed(api, "handing the process its streams");
        }
    }
    let startup = StartupInfo {
        size: u32::try_from(std::mem::size_of::<StartupInfo>())
            .map_err(|error| step("sizing the start")(io::Error::other(error)))?,
        _reserved: std::ptr::null_mut(),
        _desktop: std::ptr::null_mut(),
        _title: std::ptr::null_mut(),
        _window: [0; 7],
        flags: USE_STD_HANDLES,
        _show: [0; 2],
        _reserved_bytes: std::ptr::null_mut(),
        streams,
        attributes: list.room.as_mut_ptr().cast::<c_void>(),
    };
    let mut made = ProcessInformation {
        process: std::ptr::null_mut(),
        thread: std::ptr::null_mut(),
        process_id: 0,
        _thread_id: 0,
    };
    let directory = text
        .directory
        .as_ref()
        .map_or(std::ptr::null(), |path| path.as_ptr());
    // SAFETY: each text is live and ends in a NUL, the block in two, and the
    // line is this call's to write; `startup` is live, names its own size and
    // points at the live list, whose values and handles are open; `made` is a
    // live out struct; null security attributes mean the default ones.
    let created = unsafe {
        (api.create_process)(
            text.application.as_ptr(),
            text.line.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            1,
            CREATION_FLAGS,
            text.environment.as_ptr().cast::<c_void>(),
            directory,
            &raw const startup,
            &raw mut made,
        )
    };
    if created == 0 {
        return failed(api, "making the process");
    }
    // The child has its own; held here, they would keep its streams from ending.
    drop(ends);
    let owned = |handle| Owned {
        api: &api.kernel,
        handle,
    };
    Ok(Suspended {
        process: owned(made.process),
        thread: owned(made.thread),
        id: made.process_id,
    })
}

/// Resume `made`, once the kernel says it is in `job` and, where it was made in
/// `sandbox`, confined. That one is put in the job here first.
fn resume_in(
    api: &Api,
    made: &Suspended,
    job: &ProcessJob,
    sandbox: Option<&Environment>,
) -> Result<(), LaunchError> {
    if sandbox.is_some() {
        job.hold(&made.process)
            .map_err(step("putting the process in its job"))?;
    }
    let mut inside: Bool = 0;
    // SAFETY: both handles are open, with every right their creation gave;
    // `inside` is a live `BOOL`.
    let asked =
        unsafe { (api.is_process_in_job)(made.process.handle, job.handle, &raw mut inside) };
    if asked == 0 {
        return failed(api, "asking whether the process is in its job");
    }
    if inside == 0 {
        return refused(LaunchError::NotInJob);
    }
    if let Some(environment) = sandbox
        && !environment
            .confines(&made.process)
            .map_err(step("asking whether the process is confined"))?
    {
        return refused(LaunchError::NotConfined);
    }
    // SAFETY: `thread` is the open handle of the process's first thread.
    let count = unsafe { (api.resume_thread)(made.thread.handle) };
    if count == u32::MAX {
        return failed(api, "letting the process run");
    }
    Ok(())
}

/// Whether `process` ended within `milliseconds`.
///
/// Read from the wait and never from the exit code, as [`super::signalled`]
/// does: 259 is both "still running" and a code a process may end with.
fn ended_within(process: &Owned<'_>, milliseconds: u32) -> io::Result<bool> {
    // SAFETY: `process` is open with `SYNCHRONIZE`; the time is a plain value.
    let waited = unsafe { (process.api.wait)(process.handle, milliseconds) };
    match exited_from_wait(waited) {
        Some(ended) => Ok(ended),
        None => super::refused((process.api.last_error)(), "WaitForSingleObject"),
    }
}

/// End a process that has not run, and see it gone.
fn stop(process: &Owned<'_>) -> io::Result<()> {
    // SAFETY: `process` is open with `PROCESS_TERMINATE`.
    let told = unsafe { (process.api.terminate_process)(process.handle, 1) };
    if told == 0 {
        return super::refused((process.api.last_error)(), "TerminateProcess");
    }
    if ended_within(process, STOP_WAIT)? {
        return Ok(());
    }
    super::refused(io::ErrorKind::TimedOut.into(), "WaitForSingleObject")
}

/// A running process in the job made for it, which dies with this value.
pub(super) struct Contained {
    /// The table the process was made through.
    api: &'static Api,
    /// The process; closed before its job.
    process: Owned<'static>,
    /// The job that holds it and everything it starts.
    pub(super) job: ProcessJob,
    /// Its id.
    id: u32,
    /// The sandbox it runs in. The last field, so that it is let go only after
    /// the job is closed.
    _sandbox: Option<Arc<Environment>>,
}

// SAFETY: a process handle names a kernel object that every thread of this
// process may use; the calls made through it are thread-safe kernel calls and
// this struct holds no thread-affine state.
unsafe impl Send for Contained {}
// SAFETY: as for `Send`; every method takes `&self` and only calls the kernel.
unsafe impl Sync for Contained {}

impl fmt::Debug for Contained {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Contained")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Drop for Contained {
    /// Every process in the job is told to end and the first one is waited for,
    /// within a bound; closing the job then kills what a refused call left.
    fn drop(&mut self) {
        let _told = self.job.terminate();
        let _ended = ended_within(&self.process, STOP_WAIT);
    }
}

impl Contained {
    /// Start what `text` describes in a job of its own, with `ends` as its
    /// streams, in `sandbox` where there is one.
    pub(super) fn start<End: AsRawHandle>(
        api: &'static Api,
        mut text: StartText,
        ends: [End; 3],
        sandbox: Option<Arc<Environment>>,
    ) -> Result<Self, LaunchError> {
        let job = ProcessJob::with_api(api.kernel).map_err(step("making the job"))?;
        let tie = sandbox.as_deref().map_or(Tie::Job(&job), Tie::Sandbox);
        let made = {
            let _alone = super::one_start_at_a_time();
            create(api, &mut text, tie, ends)?
        };
        Self::let_run(api, made, job, sandbox)
    }

    /// Let `made` run once the kernel says it is in `job` and `sandbox`, or end
    /// it.
    ///
    /// How it came to be in the job is not assumed: a creation that succeeded is
    /// no proof. On Windows 11 build 26200 one that also names a security
    /// environment succeeds and ignores the job list (ADR 0130).
    fn let_run(
        api: &'static Api,
        made: Suspended,
        job: ProcessJob,
        sandbox: Option<Arc<Environment>>,
    ) -> Result<Self, LaunchError> {
        // A refusal was logged where it was made; it is handed on as it is.
        match resume_in(api, &made, &job, sandbox.as_deref()) {
            Ok(()) => Ok(Self {
                api,
                process: made.process,
                job,
                id: made.id,
                _sandbox: sandbox,
            }),
            Err(refusal) => {
                // In the job or not, it has run nothing and is not left behind.
                stop(&made.process).map_err(step("stopping a process that was not let run"))?;
                Err(refusal)
            }
        }
    }

    /// The exit status, once the process ended within `milliseconds`.
    pub(super) fn status_within(&self, milliseconds: u32) -> io::Result<Option<ExitStatus>> {
        if !ended_within(&self.process, milliseconds)? {
            return Ok(None);
        }
        let mut code: u32 = 0;
        // SAFETY: `process` is open with every right its creation gave; `code`
        // is a live `u32`.
        let read = unsafe { (self.api.exit_code)(self.process.handle, &raw mut code) };
        if read == 0 {
            return super::refused((self.api.kernel.last_error)(), "GetExitCodeProcess");
        }
        Ok(Some(ExitStatus::from_raw(code)))
    }
}

/// A process started by [`Command::spawn_in_job`] or
/// [`Command::spawn_in_sandbox`], and the job that owns it and everything it
/// starts.
///
/// The job lives as long as this value. Dropping it, or this process dying by
/// any path, kills every process in the job, even after the first one ended.
///
/// ```no_run
/// # fn main() -> std::io::Result<()> {
/// use std::io::Read as _;
/// let mut child =
///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
/// let mut said = String::new();
/// if let Some(mut output) = child.take_stdout() {
///     output.read_to_string(&mut said)?;
/// }
/// assert!(child.wait()?.success());
/// # Ok(())
/// # }
/// ```
///
/// [`Command::spawn_in_job`]: crate::process::Command::spawn_in_job
/// [`Command::spawn_in_sandbox`]: crate::process::Command::spawn_in_sandbox
#[derive(Debug)]
pub struct JobChild {
    /// The process and its job.
    process: Contained,
    /// The child's input, when not yet taken.
    stdin: Option<PipeWriter>,
    /// The child's output, when not yet taken.
    stdout: Option<PipeReader>,
    /// The child's error stream, when not yet taken.
    stderr: Option<PipeReader>,
}

impl JobChild {
    /// The id of the process that was started.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.id() > 0);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn id(&self) -> u32 {
        self.process.id
    }

    /// The child's input, taken. The child reads end-of-file once it is dropped.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// use std::io::Write as _;
    /// let mut child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// if let Some(mut input) = child.take_stdin() {
    ///     input.write_all(b"b\r\na\r\n")?;
    /// }
    /// child.wait()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn take_stdin(&mut self) -> Option<PipeWriter> {
        self.stdin.take()
    }

    /// The child's output, taken. It ends once no process in the job holds it.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let mut child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.take_stdout().is_some());
    /// # Ok(())
    /// # }
    /// ```
    pub fn take_stdout(&mut self) -> Option<PipeReader> {
        self.stdout.take()
    }

    /// The child's error stream, taken. It ends as the output does.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let mut child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.take_stderr().is_some());
    /// # Ok(())
    /// # }
    /// ```
    pub fn take_stderr(&mut self) -> Option<PipeReader> {
        self.stderr.take()
    }

    /// The exit status of the process that was started, and `None` while it
    /// runs. What it started may still run.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// assert!(child.try_wait()?.is_none());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the process cannot be asked.
    pub fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.process.status_within(0)
    }

    /// Wait for the process that was started to end. What it started may still
    /// run.
    ///
    /// Nothing is closed first, unlike in `std`, so that another thread can
    /// [`kill`](Self::kill) meanwhile: a child that reads its input to the end
    /// waits until [`take_stdin`](Self::take_stdin)'s pipe is dropped, and one
    /// that fills a pipe nobody reads waits for a reader.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.wait()?.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the wait fails.
    pub fn wait(&self) -> io::Result<ExitStatus> {
        match self.process.status_within(INFINITE)? {
            Some(status) => Ok(status),
            None => super::refused(io::ErrorKind::TimedOut.into(), "WaitForSingleObject"),
        }
    }

    /// Kill every process in the job at once. A job already empty is no error.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// child.kill()?;
    /// assert!(!child.wait()?.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the job cannot be terminated.
    pub fn kill(&self) -> io::Result<()> {
        self.process.job.terminate()
    }

    /// Every process now in the job, as the kernel lists them. An ended process
    /// leaves the list, so an empty one says that nothing is left.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// assert!(!child.members()?.is_empty());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the list cannot be read.
    pub fn members(&self) -> io::Result<DescendantSet> {
        self.process.job.members()
    }
}

/// Start `command` in a job of its own with three pipes, and in `sandbox` where
/// there is one. `cleared` says that it inherits no variable.
pub(in crate::process) fn spawn(
    command: &std::process::Command,
    cleared: bool,
    sandbox: Option<&Sandbox>,
) -> Result<JobChild, LaunchError> {
    let text = StartText::of(command, cleared, sandbox.map(Sandbox::scratch))?;
    let pipe = || io::pipe().map_err(step("making the process's pipes"));
    let (child_input, stdin) = pipe()?;
    let (stdout, child_output) = pipe()?;
    let (stderr, child_errors) = pipe()?;
    let ends = [
        OwnedHandle::from(child_input),
        OwnedHandle::from(child_output),
        OwnedHandle::from(child_errors),
    ];
    Ok(JobChild {
        process: Contained::start(&NATIVE, text, ends, sandbox.map(Sandbox::environment))?,
        stdin: Some(stdin),
        stdout: Some(stdout),
        stderr: Some(stderr),
    })
}

/// The stand-ins, the seam under Miri, and the live kernel.
#[cfg(test)]
pub(super) mod tests;
