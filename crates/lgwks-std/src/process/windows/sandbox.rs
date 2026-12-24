//! A sandbox for commands: Windows' process security environment (larry#1068,
//! ADR 0131).
//!
//! Windows makes an environment from a policy, and a process made in it reaches
//! only what the policy grants. `processmodel.dll` exports the calls. Many
//! Windows versions have no such export, so they are looked for at run time, in
//! the system folder alone, and a system without them is told by a refusal of its
//! own. Nothing here starts a command another way when one of them fails.
//!
//! The names, the signatures and the numbers are those of the Windows SDK header
//! `processmodel.h` (10.0.28000), as the probe of larry's ADR 0272 called them on
//! Windows 11 build 26200.10251. The Director admitted `unsafe` here on 2026-12-24
//! under the convention of 2026-10-12 (INV-STD-UNSAFE-1). The isolation is this
//! file, as in the modules beside it:
//!
//! - one `extern "system"` block, with three functions of `kernel32` and two of
//!   `advapi32`; the four of `processmodel.dll` are pointers found through them;
//! - every call goes through [`Api`], a table of function pointers, or through the
//!   [`Exports`] it found, so the tests drive these exact `unsafe` call sites
//!   against Rust stand-ins under the `miri-unsafe` gate lane;
//! - an environment is an [`Environment`], closed once, on drop.

use std::ffi::{CStr, c_void};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::launch::Folders;
use super::{Bool, Handle, Owned};
use crate::process::psec::{PolicyRefusal, SandboxPolicy};

/// A Win32 `HRESULT`: a negative one is a failure.
type HResult = i32;

/// `PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT`: the environment a process is
/// created in.
pub(super) const SECURITY_ENVIRONMENT: usize = 0x2_0023;
/// `LOAD_LIBRARY_SEARCH_SYSTEM32`: no other folder is searched (CWE-427).
const SYSTEM_FOLDER_ONLY: u32 = 0x800;
/// The library, and the export of each call.
const LIBRARY: &str = "processmodel.dll";
/// See [`LIBRARY`].
const CREATE: &CStr = c"CreateProcessSecurityEnvironment";
/// See [`LIBRARY`].
const CLOSE: &CStr = c"CloseProcessSecurityEnvironment";
/// See [`LIBRARY`].
const VERSION: &CStr = c"IsProcessSecurityEnvironmentVersionSupported";
/// See [`LIBRARY`].
const SUPPORT: &CStr = c"QueryProcessSecurityEnvironmentSupport";
/// `PROCESS_SECURITY_ENVIRONMENT_FLAG_TERMINATE_ON_CLOSE`: closing the
/// environment ends every process in it.
const TERMINATE_ON_CLOSE: u32 = 1;
/// The major version of the specification `psec` writes.
const MAJOR: u32 = 1;
/// Its minor version, the first one that is enough.
const MINOR: u32 = 1;
/// What a policy here needs Windows to enforce: denied folders (1) and listed
/// folders (4).
const NEEDED: u64 = 1 | 4;
/// `TOKEN_QUERY`.
const TOKEN_QUERY: u32 = 8;
/// `TokenIsAppContainer`.
const TOKEN_IS_APP_CONTAINER: i32 = 29;
/// `ERROR_MOD_NOT_FOUND`.
const ERROR_MOD_NOT_FOUND: i32 = 126;
/// `ERROR_PROC_NOT_FOUND`.
const ERROR_PROC_NOT_FOUND: i32 = 127;
/// `ERROR_CALL_NOT_IMPLEMENTED`.
const ERROR_CALL_NOT_IMPLEMENTED: i32 = 120;
/// `ERROR_ACCESS_DISABLED_BY_POLICY`.
const ERROR_ACCESS_DISABLED_BY_POLICY: i32 = 1260;
/// `E_NOTIMPL`, `0x8000_4001`.
const E_NOTIMPL: HResult = -0x7FFF_BFFF;

/// An export before its signature is stated (`FARPROC`).
type Export = unsafe extern "system" fn() -> isize;
/// `CreateProcessSecurityEnvironment(specification, size, flags, environment)`.
type Create = unsafe extern "system" fn(*const u8, u32, u32, *mut Handle) -> HResult;
/// `CloseProcessSecurityEnvironment(environment)`.
type Close = unsafe extern "system" fn(Handle);
/// `IsProcessSecurityEnvironmentVersionSupported(major, available, minor)`.
type Version = unsafe extern "system" fn(u32, *mut u8, *mut u32) -> HResult;
/// `QueryProcessSecurityEnvironmentSupport(flags)`.
type Support = unsafe extern "system" fn(*mut u64) -> HResult;

/// The calls this module makes by name, as pointers, so the tests drive the same
/// `unsafe` call sites against stand-ins.
#[derive(Clone, Copy)]
pub(super) struct Api {
    /// The calls of a launch, which a start in a sandbox of this table makes, and
    /// with them those of the module above.
    launch: super::launch::Api,
    /// `LoadLibraryExW(name, reserved, flags)`.
    load_library: unsafe extern "system" fn(*const u16, Handle, u32) -> Handle,
    /// `GetProcAddress(library, name)`.
    find_export: unsafe extern "system" fn(Handle, *const u8) -> Option<Export>,
    /// `GetCurrentProcess()`.
    this_process: unsafe extern "system" fn() -> Handle,
    /// `OpenProcessToken(process, access, token)`.
    open_token: unsafe extern "system" fn(Handle, u32, *mut Handle) -> Bool,
    /// `GetTokenInformation(token, class, info, length, returned)`.
    token_information: unsafe extern "system" fn(Handle, i32, *mut c_void, u32, *mut u32) -> Bool,
}

// SAFETY (declaration): each function is `kernel32`'s or `advapi32`'s, with the
// signature `<libloaderapi.h>`, `<processthreadsapi.h>` and
// `<securitybaseapi.h>` declare, in the `system` (stdcall on x86, C on
// x64/arm64) convention.
#[link(name = "kernel32")]
#[link(name = "advapi32")]
unsafe extern "system" {
    #[link_name = "LoadLibraryExW"]
    fn load_library_ex_w(name: *const u16, reserved: Handle, flags: u32) -> Handle;
    #[link_name = "GetProcAddress"]
    fn get_proc_address(library: Handle, name: *const u8) -> Option<Export>;
    #[link_name = "GetCurrentProcess"]
    fn get_current_process() -> Handle;
    #[link_name = "OpenProcessToken"]
    fn open_process_token(process: Handle, access: u32, token: *mut Handle) -> Bool;
    #[link_name = "GetTokenInformation"]
    fn get_token_information(
        token: Handle,
        class: i32,
        info: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> Bool;
}

/// The real system.
pub(super) const NATIVE: Api = Api {
    launch: super::launch::NATIVE,
    load_library: load_library_ex_w,
    find_export: get_proc_address,
    this_process: get_current_process,
    open_token: open_process_token,
    token_information: get_token_information,
};

/// Why there is no sandbox. Nothing was started.
///
/// ```no_run
/// use lgwks_std::process::{Sandbox, SandboxError};
/// match Sandbox::support() {
///     Ok(()) => println!("commands can be confined"),
///     // The message names the Windows builds that can.
///     Err(refusal @ SandboxError::Unavailable { .. }) => println!("{refusal}"),
///     Err(other) => println!("{other}"),
/// }
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum SandboxError {
    /// This Windows has no sandbox of the kind needed: an update brings it.
    ///
    /// Microsoft names these first builds (`microsoft/mxc`,
    /// `docs/backends/process-container/os-version-support.md`): Windows 11 24H2
    /// 26100.9278, 25H2 26200.9278, 26H1 28000.2804 and 26H2 26300.9550. Ask
    /// [`Sandbox::support`] and not the build number: Windows Server 2025 build
    /// 26100.34034 has none (measured, larry's ADR 0272).
    Unavailable {
        /// What was looked for and not found.
        missing: &'static str,
    },
    /// An administrator's policy forbids it on this machine.
    BlockedByPolicy,
    /// This process itself runs in an `AppContainer`. What it starts can be in one
    /// too, so the question by which a start proves its sandbox would prove nothing.
    LauncherConfined,
    /// A path of the policy is not one it can hold.
    Path {
        /// The path, as the caller named it.
        path: PathBuf,
        /// What is wrong with it.
        why: &'static str,
    },
    /// The policy names more than it can hold.
    TooLarge,
    /// The operating system refused a step.
    Os {
        /// The step.
        action: &'static str,
        /// Its error.
        source: io::Error,
    },
}

impl fmt::Display for SandboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unavailable { missing } => write!(
                formatter,
                "this Windows cannot confine a command ({missing} is missing); Windows 11 can \
                 from build 26100.9278 (24H2), 26200.9278 (25H2), 28000.2804 (26H1) or \
                 26300.9550 (26H2) on"
            ),
            Self::BlockedByPolicy => {
                formatter.write_str("an administrator's policy forbids the sandbox")
            }
            Self::LauncherConfined => formatter.write_str(
                "this process runs in an AppContainer itself, so it cannot prove that a command \
                 it starts is in a sandbox of its own",
            ),
            Self::Path { ref path, why } => {
                write!(
                    formatter,
                    "{} is no path for a policy: {why}",
                    path.display()
                )
            }
            Self::TooLarge => formatter.write_str("the sandbox policy is too large"),
            Self::Os { action, .. } => write!(formatter, "{action} failed"),
        }
    }
}

impl std::error::Error for SandboxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Os { ref source, .. } = *self {
            Some(source)
        } else {
            None
        }
    }
}

impl From<SandboxError> for io::Error {
    /// The nearest kind, with the whole [`SandboxError`] as the payload.
    fn from(error: SandboxError) -> Self {
        let kind = match error {
            SandboxError::Unavailable { .. } => io::ErrorKind::Unsupported,
            SandboxError::BlockedByPolicy => io::ErrorKind::PermissionDenied,
            SandboxError::LauncherConfined => io::ErrorKind::Other,
            SandboxError::Path { .. } | SandboxError::TooLarge => io::ErrorKind::InvalidInput,
            SandboxError::Os { ref source, .. } => source.kind(),
        };
        Self::new(kind, error)
    }
}

/// `refusal` as an `Err`, traced on the way out.
fn refused<T>(refusal: SandboxError) -> Result<T, SandboxError> {
    #[cfg(feature = "trace")]
    crate::trace::debug!(error = %refusal, "windows sandbox: returning an error to the caller");
    Err(refusal)
}

/// The refusal of the policy itself.
fn unwritable<T>(refusal: PolicyRefusal) -> Result<T, SandboxError> {
    refused(match refusal {
        PolicyRefusal::Path { path, why } => SandboxError::Path { path, why },
        PolicyRefusal::TooLarge => SandboxError::TooLarge,
    })
}

/// The refusal of the step `action`, which answered `result`.
///
/// A feature that is present and turned off answers "not implemented", and one an
/// administrator forbade answers 1260 (`microsoft/mxc`,
/// `process_container/common/launch_diagnostics.rs`).
fn answered<T>(action: &'static str, result: HResult) -> Result<T, SandboxError> {
    let [low, high, facility, severity] = result.to_le_bytes();
    // `HRESULT_FROM_WIN32`: 0x8007 above the Win32 error.
    let code = if (facility, severity) == (0x07, 0x80) {
        i32::from(u16::from_le_bytes([low, high]))
    } else {
        result
    };
    refused(match code {
        E_NOTIMPL | ERROR_CALL_NOT_IMPLEMENTED => SandboxError::Unavailable {
            missing: "the feature, which is turned off,",
        },
        ERROR_ACCESS_DISABLED_BY_POLICY => SandboxError::BlockedByPolicy,
        _ => SandboxError::Os {
            action,
            source: io::Error::from_raw_os_error(code),
        },
    })
}

/// The calls of `processmodel.dll`, once all four were found and this Windows
/// said that it can enforce a policy.
#[derive(Clone, Copy)]
struct Exports {
    /// Makes an environment.
    create: Create,
    /// Closes one.
    close: Close,
}

impl Exports {
    /// The calls, where this process can make a sandbox and later prove that a
    /// command is in it.
    fn usable(api: &Api) -> Result<Self, SandboxError> {
        // Asked first: in an AppContainer the calls below may answer otherwise.
        // SAFETY: the call takes nothing and answers a constant that needs no close.
        let this_process = unsafe { (api.this_process)() };
        match in_app_container(api, this_process) {
            Ok(false) => Self::find(api),
            Ok(true) => refused(SandboxError::LauncherConfined),
            Err(source) => refused(SandboxError::Os {
                action: "asking whether this process is confined itself",
                source,
            }),
        }
    }

    /// Find the calls and ask whether they enforce what a policy says.
    ///
    /// The library is never let go, so a pointer into it stays good.
    fn find(api: &Api) -> Result<Self, SandboxError> {
        let name: Vec<u16> = LIBRARY.encode_utf16().chain([0]).collect();
        // SAFETY: `name` is live and ends in a NUL; the second argument is
        // reserved and null.
        let library =
            unsafe { (api.load_library)(name.as_ptr(), std::ptr::null_mut(), SYSTEM_FOLDER_ONLY) };
        if library.is_null() {
            return missing(
                api,
                ERROR_MOD_NOT_FOUND,
                LIBRARY,
                "loading the sandbox library",
            );
        }
        let find = |name: &CStr, missed: &'static str| {
            // SAFETY: `library` is a loaded library that is never let go; `name`
            // ends in a NUL.
            let found = unsafe { (api.find_export)(library, name.to_bytes_with_nul().as_ptr()) };
            match found {
                Some(export) => Ok(export),
                None => missing(
                    api,
                    ERROR_PROC_NOT_FOUND,
                    missed,
                    "finding the sandbox calls",
                ),
            }
        };
        let create = find(CREATE, "CreateProcessSecurityEnvironment")?;
        let close = find(CLOSE, "CloseProcessSecurityEnvironment")?;
        let version = find(VERSION, "IsProcessSecurityEnvironmentVersionSupported")?;
        let support = find(SUPPORT, "QueryProcessSecurityEnvironmentSupport")?;
        // SAFETY: `processmodel.h` declares the export of this name with this
        // signature; both are pointers to a function of the same convention.
        let version = unsafe { std::mem::transmute::<Export, Version>(version) };
        // SAFETY: as above, for the export of this name.
        let support = unsafe { std::mem::transmute::<Export, Support>(support) };
        enforces(version, support)?;
        Ok(Self {
            // SAFETY: as above, for the export of this name.
            create: unsafe { std::mem::transmute::<Export, Create>(create) },
            // SAFETY: as above, for the export of this name.
            close: unsafe { std::mem::transmute::<Export, Close>(close) },
        })
    }
}

/// The refusal where the lookup of `missed` just failed through `api`: `absent`
/// is the error that says it is not there.
fn missing<T>(
    api: &Api,
    absent: i32,
    missed: &'static str,
    action: &'static str,
) -> Result<T, SandboxError> {
    let source = (api.launch.kernel.last_error)();
    refused(if source.raw_os_error() == Some(absent) {
        SandboxError::Unavailable { missing: missed }
    } else {
        SandboxError::Os { action, source }
    })
}

/// Whether this Windows reads version 1.1 of the specification and enforces every
/// kind of rule a policy here can state.
fn enforces(version: Version, support: Support) -> Result<(), SandboxError> {
    let action = "asking what the sandbox can enforce";
    let mut available: u8 = 0;
    let mut minor: u32 = 0;
    // SAFETY: `available` is a live `BOOLEAN` and `minor` a live `DWORD`.
    let result = unsafe { version(MAJOR, &raw mut available, &raw mut minor) };
    if result < 0 {
        return answered(action, result);
    }
    if available == 0 || minor < MINOR {
        return refused(SandboxError::Unavailable {
            missing: "version 1.1 of the sandbox policy",
        });
    }
    // The header gives the flags four bytes and Microsoft's own caller eight:
    // eight zeroed ones read the same either way.
    let mut flags: u64 = 0;
    // SAFETY: `flags` is live, and no shorter than what the call writes.
    let result = unsafe { support(&raw mut flags) };
    if result < 0 {
        return answered(action, result);
    }
    if flags & NEEDED != NEEDED {
        return refused(SandboxError::Unavailable {
            missing: "the enforcement of denied and listed folders",
        });
    }
    Ok(())
}

/// Whether the kernel says that `process`, an open handle or the constant that
/// means this process, runs with an `AppContainer` token.
fn in_app_container(api: &Api, process: Handle) -> io::Result<bool> {
    let kernel = &api.launch.kernel;
    let mut token: Handle = std::ptr::null_mut();
    // SAFETY: `process` is open with every right its creation gave, or means this
    // process; `token` is a live out-pointer.
    let opened = unsafe { (api.open_token)(process, TOKEN_QUERY, &raw mut token) };
    if opened == 0 {
        return super::refused((kernel.last_error)(), "OpenProcessToken");
    }
    let token = Owned {
        api: kernel,
        handle: token,
    };
    let mut inside: u32 = 0;
    let mut returned: u32 = 0;
    // SAFETY: `token` is open with `TOKEN_QUERY`; `inside` is a live `DWORD` of the
    // four bytes named, and `returned` another.
    let read = unsafe {
        (api.token_information)(
            token.handle,
            TOKEN_IS_APP_CONTAINER,
            (&raw mut inside).cast::<c_void>(),
            u32::BITS.div_ceil(u8::BITS),
            &raw mut returned,
        )
    };
    if read == 0 {
        return super::refused((kernel.last_error)(), "GetTokenInformation");
    }
    Ok(inside != 0)
}

/// A process security environment, closed once when dropped. Closing it ends every
/// process still in it.
pub(super) struct Environment {
    /// The table it was made through.
    api: &'static Api,
    /// The export that closes it.
    close: Close,
    /// The environment: never null.
    handle: Handle,
}

// SAFETY: the handle is only named in a creating call, one at a time under the
// start lock, and closed once by the last owner. Microsoft's own caller moves it
// between threads too (`microsoft/mxc`, `BaseContainerSandboxProcess`).
unsafe impl Send for Environment {}
// SAFETY: as for `Send`; every method takes `&self`, and none changes the
// environment.
unsafe impl Sync for Environment {}

impl fmt::Debug for Environment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Environment")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful creation and is closed here
        // once.
        unsafe { (self.close)(self.handle) };
    }
}

impl Environment {
    /// Make the environment `specification` describes.
    pub(super) fn new(api: &'static Api, specification: &[u8]) -> Result<Self, SandboxError> {
        let exports = Exports::usable(api)?;
        let Ok(size) = u32::try_from(specification.len()) else {
            return refused(SandboxError::TooLarge);
        };
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: `specification` is live for the `size` bytes named, which the
        // call only reads; `handle` is a live out-pointer.
        let result = unsafe {
            (exports.create)(
                specification.as_ptr(),
                size,
                TERMINATE_ON_CLOSE,
                &raw mut handle,
            )
        };
        // Owned before the answer is read, so a refusal that left one closes it.
        let made = (!handle.is_null()).then(|| Self {
            api,
            close: exports.close,
            handle,
        });
        let action = "making the sandbox";
        if result < 0 {
            return answered(action, result);
        }
        match made {
            Some(environment) => Ok(environment),
            None => refused(SandboxError::Os {
                action,
                source: io::ErrorKind::InvalidData.into(),
            }),
        }
    }

    /// The handle a creating call names.
    pub(super) const fn handle(&self) -> Handle {
        self.handle
    }

    /// The calls that start a process in it.
    pub(super) const fn launches_with(&self) -> &'static super::launch::Api {
        &self.api.launch
    }

    /// Whether the kernel says that `process` runs with an `AppContainer` token,
    /// as every process of an environment does (measured, larry's ADR 0272). The
    /// process that asks has none itself, so its child's came from the creating call.
    pub(super) fn confines(&self, process: &Owned<'_>) -> io::Result<bool> {
        in_app_container(self.api, process.handle)
    }
}

/// A sandbox made from one [`SandboxPolicy`], for any number of commands, one after
/// another or at once. [`Command::spawn_in_sandbox`] starts them.
///
/// Making a sandbox costs more than a start in one (23 ms at the median on one
/// machine, larry's ADR 0272), so keep it for commands of the same policy.
///
/// **The network.** Every policy denies it and none can allow it. Measured on Windows
/// 11 build 26200 on ARM64 (ADR 0131): a TCP connection over IPv4 to the internet is
/// refused, and neither TCP on `127.0.0.1` and `::1` nor UDP on `127.0.0.1` gets
/// through. **Not measured:** UDP on `::1`, and whether a UDP datagram to another
/// machine leaves. Windows reports such a send as done, so do not count on it that
/// none leaves.
///
/// **Where it was measured.** What is called measured here and in [`SandboxPolicy`]
/// was measured on ARM64. No x64 Windows 11 has been tried. On every machine a start
/// asks the kernel whether the process is confined, and stops it if it is not.
///
/// **Commands of one sandbox are not kept apart.** They hold the same rights on the
/// same tree and scratch folder, one after another or at once, so one can read and
/// change what another left there. Commands that must not meet need a sandbox and
/// folders each.
///
/// **Dropping it** ends no command that still runs: each [`JobChild`] keeps the
/// sandbox open and dies as its own type says. The sandbox is closed once, after the
/// last of them, and closing it ends whatever is still in it.
///
/// **What Windows leaves behind.** Each sandbox can leave a folder
/// `Packages\sandbox.{guid}` in the scratch folder. This crate does not remove it;
/// the caller does, with the scratch folder, once the sandbox and its commands are
/// dropped. No other trace was found (measured, larry's ADR 0272).
///
/// ```no_run
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use lgwks_std::process::{Command, Sandbox, SandboxPolicy};
/// let mut policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
/// policy.read_only(r"C:\Windows").deny(r"C:\work-state");
/// let sandbox = Sandbox::new(&policy)?;
/// for _ in 0..2 {
///     let child = Command::new(r"C:\Windows\System32\whoami.exe")
///         .env_clear()
///         .env("SystemRoot", r"C:\Windows")
///         .spawn_in_sandbox(&sandbox)?;
///     assert!(child.wait()?.success());
/// }
/// # Ok(())
/// # }
/// ```
///
/// [`Command::spawn_in_sandbox`]: crate::process::Command::spawn_in_sandbox
/// [`JobChild`]: crate::process::JobChild
#[derive(Debug)]
pub struct Sandbox {
    /// The environment, shared with each command in it.
    environment: Arc<Environment>,
    /// The policy's tree, where a command starts that names no directory.
    tree: PathBuf,
    /// The policy's scratch folder, as a variable names it.
    scratch: PathBuf,
}

impl Sandbox {
    /// Whether this Windows can confine a command, asked of the calls themselves.
    ///
    /// ```no_run
    /// use lgwks_std::process::Sandbox;
    /// if let Err(refusal) = Sandbox::support() {
    ///     println!("{refusal}");
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// [`SandboxError::Unavailable`] where Windows has no such sandbox,
    /// [`SandboxError::LauncherConfined`] where this process is in one of the kind
    /// itself, and the operating system's refusal otherwise.
    pub fn support() -> Result<(), SandboxError> {
        Exports::usable(&NATIVE).map(|_exports| ())
    }

    /// A sandbox that grants what `policy` says. Beyond that, Windows opens to every
    /// sandbox a folder whose access list names `ALL APPLICATION PACKAGES`, until the
    /// policy denies it.
    ///
    /// The folders need not exist yet. Before the first start the scratch folder has
    /// to, and so has the tree for a command that names no directory, because that is
    /// where it starts.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_std::process::SandboxError> {
    /// use lgwks_std::process::{Sandbox, SandboxPolicy};
    /// let policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
    /// let sandbox = Sandbox::new(&policy)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`SandboxError`]: a policy that cannot be stated is refused before Windows is
    /// asked, and where Windows cannot enforce it there is no sandbox.
    pub fn new(policy: &SandboxPolicy) -> Result<Self, SandboxError> {
        Self::with_api(&NATIVE, policy)
    }

    /// The same through `api`.
    fn with_api(api: &'static Api, policy: &SandboxPolicy) -> Result<Self, SandboxError> {
        let specification = match policy.specification() {
            Ok(bytes) => bytes,
            Err(refusal) => return unwritable(refusal),
        };
        let (tree, scratch) = match policy.tree_and_scratch() {
            Ok(folders) => folders,
            Err(refusal) => return unwritable(refusal),
        };
        Ok(Self {
            environment: Arc::new(Environment::new(api, &specification)?),
            tree,
            scratch,
        })
    }

    /// The scratch folder, as `TEMP` and `TMP` have to be set to it again inside the
    /// sandbox. [`Command::spawn_in_sandbox`] says why and shows how.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_std::process::SandboxError> {
    /// use lgwks_std::process::{Sandbox, SandboxPolicy};
    /// let policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"\\?\C:\work\t1\scratch");
    /// let sandbox = Sandbox::new(&policy)?;
    /// assert_eq!(sandbox.scratch(), std::path::Path::new(r"C:\work\t1\scratch"));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// [`Command::spawn_in_sandbox`]: crate::process::Command::spawn_in_sandbox
    #[must_use]
    pub fn scratch(&self) -> &Path {
        &self.scratch
    }

    /// The folders a start names to its command.
    pub(super) fn folders(&self) -> Folders<'_> {
        Folders {
            tree: &self.tree,
            scratch: &self.scratch,
        }
    }

    /// The environment, for one more command.
    pub(super) fn environment(&self) -> Arc<Environment> {
        Arc::clone(&self.environment)
    }
}

/// The stand-ins, the seam under Miri, and the live system.
#[cfg(test)]
mod tests;
