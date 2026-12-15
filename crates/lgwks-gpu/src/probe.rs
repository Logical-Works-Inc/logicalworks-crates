//! The backend check: can this host open a GPU window, and on what device.

use crate::error::GpuError;
use crate::platform;

/// The GPU a window opened on.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::{Availability, Device};
/// fn describe(availability: &Availability) -> String {
///     match availability {
///         Availability::Ready(Device { name: Some(name), software: false, .. }) => format!("GPU {name}"),
///         Availability::Ready(_) => "a GPU window, device unnamed or emulated".to_owned(),
///         other => format!("no GPU window: {other:?}"),
///     }
/// }
/// assert!(describe(&Availability::Headless).starts_with("no GPU window"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Device {
    /// The device name the backend reports; absent where the platform reports none.
    pub name: Option<String>,
    /// Whether the device is a CPU emulation such as `llvmpipe`.
    pub software: bool,
}

/// Whether this host can open a GPU window.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::Availability;
/// let none = Availability::NoBackend { cause: "no adapter".to_owned() };
/// assert_ne!(none, Availability::Headless);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Availability {
    /// A window opened on a GPU backend.
    Ready(Device),
    /// The host has no display, so no window can open. A server or a CI box answers this.
    Headless,
    /// The host has a display, but the platform could not start a GPU backend on it.
    NoBackend {
        /// What the platform said.
        cause: String,
    },
    /// This target builds no window: only macOS and Windows carry GPUI in this release.
    Unsupported,
}

/// Ask whether this host can open a GPU window, without showing one.
///
/// A host with no display answers [`Availability::Headless`] and a display with no
/// GPU backend answers [`Availability::NoBackend`]; neither is an error, so a server
/// can call this at start-up and branch. A target that builds no window answers
/// [`Availability::Unsupported`]. macOS needs the main thread, and answers from
/// Metal with no window, so the process keeps its one window run for [`crate::open`].
///
/// # Errors
///
/// [`GpuError::Stopped`] when the platform loop ends before it answers, and
/// [`GpuError::NotMainThread`] on macOS when called off the process's main thread.
///
/// # Examples
///
/// ```no_run
/// use lgwks_gpu::{Availability, GpuError};
/// fn has_gpu() -> Result<bool, GpuError> {
///     Ok(matches!(lgwks_gpu::probe()?, Availability::Ready(_)))
/// }
/// ```
pub fn probe() -> Result<Availability, GpuError> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let answer = platform::probe();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let answer = Ok(platform::probe());
    answer
}
