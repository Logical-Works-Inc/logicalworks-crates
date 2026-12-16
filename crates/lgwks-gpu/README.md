# lgwks_gpu

A GPU-rendered window for the estate. Open it, draw a scene, read the frame
timings. A headless check says first whether the host can do it at all.

```rust
use lgwks_gpu::{Availability, GpuError, Rect, Scene};

fn run() -> Result<(), GpuError> {
    if let Availability::Ready(_) = lgwks_gpu::probe()? {
        let scene = Scene::new(vec![Rect::new(40.0, 40.0, 200.0, 120.0, 0x0033_99ff)])?;
        let timings = lgwks_gpu::open(scene, 120)?;
        println!("{} frames", timings.frames);
    }
    Ok(())
}
```

## What runs where

GPUI 0.3.0 from crates.io picks the backend for the target. On macOS this crate
adds three things to GPUI. It asks AppKit whether the thread is the main thread.
It stops AppKit's loop when the window closes, so `open` returns. GPUI's own quit
would end the process. And `probe` asks Metal for the device, with no window.

| Target | Backend | GPUI builds | Opens a window |
|---|---|---|---|
| macOS | Metal | yes | on the main thread |
| Windows | DirectX 12 | yes | yes |
| Linux | none in this release | no | `Unsupported` |

Linux needs system fontconfig, xkbcommon and Wayland or X11 development files
for GPUI. The Linux gate host has none, so Linux builds the plain parts only.

The scene check, the frame record and the errors are plain Rust. They run the
same on every target with no display.

## What the calls do

| Case | What happens |
|---|---|
| The host has no display | `probe` says `Headless`. `open` says `NoDisplay`. No abort. |
| A display exists, the GPU does not start | `probe` says `NoBackend`. `open` says `Window`. |
| A scene holds 4,097 rectangles, or one that is not finite | `Scene::new` refuses it. |
| A window runs for hours | The frame record keeps the last 4,096 gaps and counts the rest as shed. |
| The clock runs backwards | The record counts a fault and adds no gap. |
| macOS, a call from a thread that is not the main thread | `probe` and `open` say `NotMainThread`. |
| macOS, a second `open` in one process | `open` says `RunSpent`. AppKit starts once in each process. |

Time comes from a `Clock` you pass in. `open` uses the process clock and
`open_with_clock` takes yours.

## Rules

`INVARIANTS.md` lists each rule and the test that holds it. ADR 0123 holds the
reasoning.

## Publisher

Logical Works Incorporated publishes `lgwks_gpu` as one of ten independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_runtime`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth`, `lgwks_search`, `lgwks_rag`, `lgwks_gpu` and `drishti`.
[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to use each one and when to skip it.
