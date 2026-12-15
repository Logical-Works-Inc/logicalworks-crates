//! The one error type every `lgwks_gpu` call returns.

use std::fmt;

/// Why a GPU call was refused.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::{GpuError, Scene};
/// match Scene::new(Vec::new()) {
///     Ok(scene) => assert!(scene.rects().is_empty()),
///     Err(GpuError::TooManyRects { max, .. }) => println!("at most {max} rectangles"),
///     Err(other) => println!("{other}"),
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GpuError {
    /// A rectangle was not finite, was negative or reached past the scene extent.
    Rect {
        /// Which rectangle of the scene it was, counted from 0.
        index: usize,
    },
    /// A scene held more rectangles than one frame may draw.
    TooManyRects {
        /// How many rectangles it held.
        len: usize,
        /// The most one scene may hold.
        max: usize,
    },
    /// A frame count was 0 or past the most one window may draw.
    FrameBudget {
        /// The count that was asked for.
        wanted: u32,
        /// The most one window may draw.
        max: u32,
    },
    /// The host has no display, so no window can open.
    NoDisplay,
    /// This target builds no window: only macOS and Windows carry GPUI in this release.
    Unsupported,
    /// macOS runs a window on the process's main thread only, and this call came
    /// from another thread. Call `open` or `probe` from `main`.
    NotMainThread,
    /// macOS gives a process one window run, because AppKit announces launch
    /// once, and this process has had it.
    RunSpent,
    /// The platform refused to open the window or to start its GPU backend.
    Window {
        /// What the platform said.
        cause: String,
    },
    /// The platform stopped before the window drew every frame it was asked for.
    Stopped {
        /// Frames drawn before it stopped.
        drawn: u32,
        /// Frames that were asked for.
        wanted: u32,
    },
}

impl fmt::Display for GpuError {
    /// One line naming the refusal and what bound it broke.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Rect { index } => write!(
                formatter,
                "rectangle {index} is not finite, is negative or leaves the scene"
            ),
            Self::TooManyRects { len, max } => {
                write!(
                    formatter,
                    "a scene holds {len} rectangles, at most {max} allowed"
                )
            }
            Self::FrameBudget { wanted, max } => {
                write!(formatter, "{wanted} frames asked for, 1 to {max} allowed")
            }
            Self::NoDisplay => write!(formatter, "the host has no display"),
            Self::Unsupported => write!(formatter, "this target builds no GPU window"),
            Self::NotMainThread => write!(
                formatter,
                "a macOS window opens on the process's main thread only"
            ),
            Self::RunSpent => write!(
                formatter,
                "a macOS process runs one window, and this one has run it"
            ),
            Self::Window { ref cause } => write!(formatter, "the platform refused: {cause}"),
            Self::Stopped { drawn, wanted } => {
                write!(
                    formatter,
                    "the platform stopped after {drawn} of {wanted} frames"
                )
            }
        }
    }
}

impl std::error::Error for GpuError {}

/// A refusal as a `Result`, logged at `debug` with the error it carries, so a
/// refused call leaves a record.
pub(crate) fn refuse<T>(error: GpuError) -> Result<T, GpuError> {
    lgwks_std::trace::debug!(%error, "lgwks_gpu: refused");
    Err(error)
}
