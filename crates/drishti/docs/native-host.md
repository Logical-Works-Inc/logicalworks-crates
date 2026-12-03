# The native host

Status: no window consumes the residency model in [gpu-runtime.md](gpu-runtime.md) today. The GPUI ink
lab window left the workspace with ADR 0097 (2026-12-03). Device qualification stays open (G15).

## What is a native window now

The only native window is the `desktop` feature (`src/preview/desktop.rs`). It opens a read-only
window with winit, draws into a softbuffer CPU surface, and shapes text with cosmic-text. All three
come through the `lgwks_deps/desktop-preview` storefront feature. It shows the canvas scene through
the CPU reference painter. It makes no GPU-efficiency claim.

`native_host` (`src/native_host/`) is not a window. It holds the signal broker, the stores, the
telemetry, the command bar and the attestation evidence. Its module map is in
[codebase.md](codebase.md).

## What a window backend must do

A future window backend consumes the residency model through the same contract. The removed host
followed these rules, and a new one must follow them too:

* it calls `Runtime::present` once per frame and requests another frame only while the report has
  demand. An idle runtime puts the window to sleep until input arrives;
* it keeps one *resident* frame per host. It replaces that frame only for `report.uploads()`, paints
  the resident copy for reused receipts, and drops every resident frame when the epoch changes or
  the device is lost;
* backpressure and device loss appear in the status line and in the session report, with measured
  frame-interval percentiles and peak counters.

`BYTES_PER_SHAPE` remains a modelled figure until G15's device capture. A new backend enters through
an `lgwks_deps` storefront feature and a new ADR. It is never a direct dependency of this package.
