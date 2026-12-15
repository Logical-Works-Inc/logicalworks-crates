//! The macOS parts GPUI leaves out: the main-thread check, the Metal device a
//! window would draw on, and a run loop that stops so the call returns.
//!
//! GPUI's own quit sends AppKit `terminate:`, and AppKit then ends the process,
//! so `open` would never return its timings. Stopping the loop instead lets
//! `Application::run` return. AppKit announces launch once per process, so a
//! second GPUI loop would wait for that announcement forever: the process gets
//! one run, and a second is refused.

use std::sync::atomic::{AtomicBool, Ordering};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_graphics::{CGDisplayIsActive, CGMainDisplayID};
use objc2_foundation::NSPoint;
use objc2_metal::{MTLCopyAllDevices, MTLCreateSystemDefaultDevice, MTLDevice as _};

use crate::error::{GpuError, refuse};
use crate::probe::{Availability, Device};

/// Set once this process has started its one AppKit run.
static RAN: AtomicBool = AtomicBool::new(false);

/// AppKit's proof that this is the process's main thread, whatever the thread is named.
pub(crate) fn main_thread() -> Result<MainThreadMarker, GpuError> {
    match MainThreadMarker::new() {
        Some(marker) => Ok(marker),
        None => refuse(GpuError::NotMainThread),
    }
}

/// Claim the process's one AppKit run; the second claim is refused.
pub(crate) fn claim_run() -> Result<(), GpuError> {
    if RAN.swap(true, Ordering::SeqCst) {
        return refuse(GpuError::RunSpent);
    }
    Ok(())
}

/// What a window would draw on, with no window and no run loop.
///
/// No active display answers `Headless`, read where GPUI reads it: GPUI lists
/// CoreGraphics' active displays, and that list is empty exactly when the main
/// display is inactive. AppKit's screen list is not that list: in an SSH session
/// on a Mac it named a screen while GPUI saw none, so `probe` said `Ready` and
/// `open` said `NoDisplay`. Otherwise the device is the one GPUI's Metal
/// renderer picks: of every device, a fixed one before a removable one and a
/// low-power one before a high-power one, else the system default.
pub(crate) fn probe(_marker: MainThreadMarker) -> Availability {
    if !CGDisplayIsActive(CGMainDisplayID()) {
        return Availability::Headless;
    }
    let device = MTLCopyAllDevices()
        .iter()
        .min_by_key(|device| (device.isRemovable(), !device.isLowPower()))
        .or_else(MTLCreateSystemDefaultDevice);
    match device {
        Some(device) => Availability::Ready(Device {
            name: Some(device.name().to_string()),
            software: false,
        }),
        None => Availability::NoBackend {
            cause: "macOS reports no Metal device".to_owned(),
        },
    }
}

/// Stop AppKit's loop so GPUI's `run` returns to its caller.
///
/// `stop:` takes effect once the loop finishes the event in hand, and a frame
/// callback is no event, so an application-defined event is posted to wake it,
/// as Apple's documentation of `stop:` directs.
pub(crate) fn stop(marker: MainThreadMarker) {
    let app = NSApplication::sharedApplication(marker);
    app.stop(None);
    let wake = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    );
    match wake {
        Some(event) => app.postEvent_atStart(&event, true),
        None => lgwks_std::trace::warn!(
            "lgwks_gpu: AppKit made no wake event; the loop stops at the next input"
        ),
    }
}
