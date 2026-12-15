//! The GPUI side: one application that draws a [`Scene`], and the backend check.
//! Built on macOS and Windows; `none.rs` answers for every other target, and
//! `appkit.rs` holds what macOS needs beyond GPUI.

use std::cell::RefCell;
use std::rc::Rc;

#[cfg(target_os = "windows")]
use gpui::Empty;
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, QuitMode,
    Render, Styled as _, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};

use crate::error::{GpuError, refuse};
use crate::probe::Availability;
#[cfg(target_os = "windows")]
use crate::probe::Device;
use crate::scene::{Rect, Scene};
use crate::timing::{Clock, FrameTimings, Timings};

/// A window's width, in logical pixels.
const WIDTH: f32 = 960.0;

/// A window's height, in logical pixels.
const HEIGHT: f32 = 640.0;

/// The window's background, under the scene.
const BACKGROUND: u32 = 0x0010_1418;

/// The shared sink a run writes its first failure to.
type Failure = Rc<RefCell<Option<GpuError>>>;

/// What one window run measured, shared between the view and the caller.
#[derive(Debug, Default)]
struct Run {
    /// Frame times.
    timings: FrameTimings,
    /// Frames the view drew.
    drawn: u32,
}

/// The root view: the scene, and the count of frames still owed.
struct SceneView {
    /// What to draw.
    scene: Scene,
    /// Frames drawn when the window closes: the budget, or fewer for a window
    /// closed part-way.
    close_at: u32,
    /// Where each frame's time is read.
    clock: Box<dyn Clock>,
    /// The record the caller reads when the window closes.
    run: Rc<RefCell<Run>>,
}

impl SceneView {
    /// Record this frame, and report whether the window closes now.
    fn record_frame(&self) -> bool {
        let now = self.clock.now_ns();
        let mut run = self.run.borrow_mut();
        run.timings.record(now);
        run.drawn = run.drawn.saturating_add(1);
        run.drawn >= self.close_at
    }
}

/// One rectangle as an absolutely placed, filled element.
fn paint(rect: &Rect) -> impl IntoElement + use<> {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width))
        .h(px(rect.height))
        .bg(rgb(rect.rgb))
}

impl Render for SceneView {
    /// Draw the scene, then ask for the next frame until the window closes.
    ///
    /// Closing ends the loop the way a user's close does: Windows quits on its
    /// last window, and on macOS `launch`'s window-closed observer calls `end`.
    fn render(&mut self, window: &mut Window, _cx: &mut Context<'_, Self>) -> impl IntoElement {
        if self.record_frame() {
            window.remove_window();
        } else {
            window.request_animation_frame();
        }
        div()
            .relative()
            .size_full()
            .bg(rgb(BACKGROUND))
            .children(self.scene.rects().iter().map(paint))
    }
}

/// End the platform loop so the call returns to its caller.
///
/// GPUI's quit ends a macOS process through AppKit's `terminate:`, so macOS
/// stops AppKit's loop instead; Windows returns from GPUI's quit.
fn end(cx: &mut App) {
    #[cfg(target_os = "macos")]
    match objc2::MainThreadMarker::new() {
        Some(marker) => crate::appkit::stop(marker),
        None => cx.quit(),
    }
    #[cfg(not(target_os = "macos"))]
    cx.quit();
}

/// Whether the last window closing ends the loop. macOS ends it only by `end`,
/// after the window is gone; Windows ends it when the window closes.
const QUIT_MODE: QuitMode = if cfg!(target_os = "macos") {
    QuitMode::Explicit
} else {
    QuitMode::LastWindowClosed
};

#[cfg(target_os = "windows")]
impl Device {
    /// The device a window reports, from what the platform knows of it.
    fn of(window: &Window) -> Self {
        match window.gpu_specs() {
            Some(specs) => Self {
                name: Some(specs.device_name),
                software: specs.is_software_emulated,
            },
            None => Self {
                name: None,
                software: false,
            },
        }
    }
}

/// Open one window and quit the app when it cannot open.
///
/// With `quit_when_open` the app also quits once the window is open, which is
/// what a probe wants; a drawing window quits itself after its last frame.
fn launch<V: Render + 'static>(
    cx: &mut App,
    show: bool,
    quit_when_open: bool,
    failure: Failure,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) {
    if cx.displays().is_empty() {
        *failure.borrow_mut() = Some(GpuError::NoDisplay);
        end(cx);
        return;
    }
    // macOS quits on no window closing (QUIT_MODE), so a window closed by its
    // last frame or by the user's close button ends the loop here; without it
    // `open` would wait forever on a window that is gone.
    #[cfg(target_os = "macos")]
    cx.on_window_closed(|cx, _| end(cx)).detach();
    let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            show,
            ..WindowOptions::default()
        },
        build,
    );
    // The task ends when the platform answers the open, so it holds nothing past that.
    cx.spawn(async move |cx| match opening.await {
        Ok(_) if !quit_when_open => {}
        Ok(_) => cx.update(end),
        Err(error) => {
            *failure.borrow_mut() = Some(GpuError::Window {
                cause: error.to_string(),
            });
            cx.update(end);
        }
    })
    .detach();
}

/// Draw `scene` for `frames` frames in one window, then report the frame timings.
///
/// macOS refuses a call off the main thread, where GPUI's platform panics, and
/// a second run in one process, which AppKit would never launch.
pub(crate) fn run_scene(
    scene: Scene,
    frames: u32,
    clock: impl Clock + 'static,
) -> Result<Timings, GpuError> {
    run_until(scene, frames, frames, clock)
}

/// [`run_scene`], with the window closing once `close_at` frames have drawn,
/// as a user's close would, so a window closed part-way answers `Stopped`.
pub(crate) fn run_until(
    scene: Scene,
    frames: u32,
    close_at: u32,
    clock: impl Clock + 'static,
) -> Result<Timings, GpuError> {
    #[cfg(target_os = "macos")]
    {
        let _marker = crate::appkit::main_thread()?;
        crate::appkit::claim_run()?;
    }
    let run = Rc::new(RefCell::new(Run::default()));
    let failure: Failure = Rc::new(RefCell::new(None));
    gpui_platform::application().with_quit_mode(QUIT_MODE).run({
        let run = Rc::clone(&run);
        let failure = Rc::clone(&failure);
        move |cx: &mut App| {
            launch(cx, true, false, failure, move |_, cx| {
                cx.new(|_| SceneView {
                    scene,
                    close_at,
                    clock: Box::new(clock),
                    run,
                })
            });
        }
    });
    if let Some(error) = failure.take() {
        return refuse(error);
    }
    let run = run.borrow();
    if run.drawn < frames {
        return refuse(GpuError::Stopped {
            drawn: run.drawn,
            wanted: frames,
        });
    }
    Ok(run.timings.summary())
}

/// Ask Metal what a window would draw on, with no run loop, so the process
/// keeps its one AppKit run for `open`.
#[cfg(target_os = "macos")]
pub(crate) fn probe() -> Result<Availability, GpuError> {
    Ok(crate::appkit::probe(crate::appkit::main_thread()?))
}

/// Open a hidden window and report what backed it.
#[cfg(target_os = "windows")]
pub(crate) fn probe() -> Result<Availability, GpuError> {
    let failure: Failure = Rc::new(RefCell::new(None));
    let device: Rc<RefCell<Option<Device>>> = Rc::new(RefCell::new(None));
    gpui_platform::application().with_quit_mode(QUIT_MODE).run({
        let failure = Rc::clone(&failure);
        let device = Rc::clone(&device);
        move |cx: &mut App| {
            launch(cx, false, true, failure, move |window, cx| {
                *device.borrow_mut() = Some(Device::of(window));
                cx.new(|_| Empty)
            });
        }
    });
    match (failure.take(), device.take()) {
        (Some(GpuError::NoDisplay), _) => Ok(Availability::Headless),
        (Some(GpuError::Window { cause }), _) => Ok(Availability::NoBackend { cause }),
        (Some(other), _) => refuse(other),
        (None, Some(found)) => Ok(Availability::Ready(found)),
        (None, None) => refuse(GpuError::Stopped {
            drawn: 0,
            wanted: 1,
        }),
    }
}
