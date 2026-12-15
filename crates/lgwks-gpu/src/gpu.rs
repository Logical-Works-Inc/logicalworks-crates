//! The GPUI side: one application that draws a [`Scene`], and the backend check.
//! Built on macOS and Windows; `none.rs` answers for every other target.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Bounds, Context, Empty, Entity, IntoElement, ParentElement as _,
    QuitMode, Render, Styled as _, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};

use crate::error::{GpuError, refuse};
use crate::probe::{Availability, Device};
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
    /// Frames to draw before the window closes.
    frames: u32,
    /// Where each frame's time is read.
    clock: Box<dyn Clock>,
    /// The record the caller reads when the window closes.
    run: Rc<RefCell<Run>>,
}

impl SceneView {
    /// Record this frame, and report whether the frame budget is spent.
    fn record_frame(&self) -> bool {
        let now = self.clock.now_ns();
        let mut run = self.run.borrow_mut();
        run.timings.record(now);
        run.drawn = run.drawn.saturating_add(1);
        run.drawn >= self.frames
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
    /// Draw the scene, then ask for the next frame until the budget is spent.
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        if self.record_frame() {
            cx.quit();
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
        cx.quit();
        return;
    }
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
        Ok(_) => cx.update(|cx| cx.quit()),
        Err(error) => {
            *failure.borrow_mut() = Some(GpuError::Window {
                cause: error.to_string(),
            });
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Refuse a call off the process's main thread on macOS, where GPUI's platform
/// panics outside it. The Rust runtime names the thread that runs `main` "main";
/// a thread it did not start answers no name and is refused, never panicked on.
fn on_main_thread() -> Result<(), GpuError> {
    if cfg!(target_os = "macos") && std::thread::current().name() != Some("main") {
        return refuse(GpuError::NotMainThread);
    }
    Ok(())
}

/// Draw `scene` for `frames` frames in one window, then report the frame timings.
pub(crate) fn run_scene(
    scene: Scene,
    frames: u32,
    clock: impl Clock + 'static,
) -> Result<Timings, GpuError> {
    on_main_thread()?;
    let run = Rc::new(RefCell::new(Run::default()));
    let failure: Failure = Rc::new(RefCell::new(None));
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run({
            let run = Rc::clone(&run);
            let failure = Rc::clone(&failure);
            move |cx: &mut App| {
                launch(cx, true, false, failure, move |_, cx| {
                    cx.new(|_| SceneView {
                        scene,
                        frames,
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

/// Open a hidden window and report what backed it.
pub(crate) fn probe() -> Result<Availability, GpuError> {
    on_main_thread()?;
    let failure: Failure = Rc::new(RefCell::new(None));
    let device: Rc<RefCell<Option<Device>>> = Rc::new(RefCell::new(None));
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run({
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
