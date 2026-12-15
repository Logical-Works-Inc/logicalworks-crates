//! A GPU-rendered window for the estate: open it, draw a scene, read the frame
//! timings, and ask a host whether it has a GPU backend at all.
//!
//! The window runs on GPUI 0.3.0 from crates.io (ADR 0123). GPUI picks the
//! backend by target: Metal on macOS and DirectX 12 on Windows. Only those two
//! targets build GPUI in this release, because its Linux backend needs system
//! fontconfig, xkbcommon and Wayland or X11 development files that the Linux gate
//! host does not carry. Every other target builds the scene, the frame record and
//! the errors, which are plain Rust that a simulation checks with no display, and
//! answers [`GpuError::Unsupported`] to a window.
//!
//! ```no_run
//! use lgwks_gpu::{Availability, GpuError, Rect, Scene};
//!
//! fn run() -> Result<(), GpuError> {
//!     if let Availability::Ready(_) = lgwks_gpu::probe()? {
//!         let scene = Scene::new(vec![Rect::new(40.0, 40.0, 200.0, 120.0, 0x0033_99ff)])?;
//!         let timings = lgwks_gpu::open(scene, 120)?;
//!         assert_eq!(timings.frames, 120);
//!     }
//!     Ok(())
//! }
//! ```

#[cfg(target_os = "macos")]
mod appkit;
mod error;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod gpu;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod none;
mod probe;
mod scene;
#[cfg(test)]
mod tests;
mod timing;
mod window;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use gpu as platform;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use none as platform;

pub use error::GpuError;
pub use probe::{Availability, Device, probe};
pub use scene::{Rect, Scene};
pub use timing::{Clock, FrameTimings, Spread, Timings};
pub use window::{open, open_with_clock};
