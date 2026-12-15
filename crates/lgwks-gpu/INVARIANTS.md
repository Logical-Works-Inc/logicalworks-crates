# lgwks_gpu invariants

The rules of `lgwks_gpu`, one short line each: rule · why · enforced by. They are part of the register
[`INVARIANTS.md`](../../INVARIANTS.md) opens, and ADR 0123 holds the reasoning.

- **INV-GPU-1** A scene holds at most 4,096 rectangles, each finite, non-negative and inside 16,384 px, with a 24-bit colour. · why: hostile or corrupt geometry never reaches the GPU · enforced by: `sim_scene_accepts_exactly_the_drawable_rects`, `sim_scene_bound_binds_then_recovers`
- **INV-GPU-2** The frame record holds at most 4,096 gaps and counts each one it sheds. · why: a window left open for days holds a fixed memory · enforced by: `sim_ring_saturates_sheds_oldest_and_recovers`, `sim_a_million_frames_hold_the_ring_bound`
- **INV-GPU-3** The percentiles are nearest-rank, and a clock that runs backwards counts a fault and adds no gap. · why: p99 is the number an operator alerts on · enforced by: `sim_percentiles_match_a_reference_model`, `sim_clock_fool_counts_faults_and_never_wraps`
- **INV-GPU-4** The same seed gives the same timing trace, and two records share no state. · why: a replay of a bad frame must be exact · enforced by: `sim_same_seed_same_timing_trace`, `sim_two_records_never_share_state`
- **INV-GPU-5** A target that builds no GPUI answers `Unsupported`, and a host with no display answers `Headless` to the check and `NoDisplay` to a window; neither aborts. · why: servers and CI boxes have no display, and Linux lacks the system libraries GPUI needs · enforced by: `probe_answers_typed_on_this_host`, `open_draws_every_frame_or_refuses_typed`
- **INV-GPU-6** A frame count of 0 or past 36,000 is refused before any platform call. · why: a window always ends · enforced by: `open_refuses_a_bad_frame_budget_before_any_platform_call`
- **INV-GPU-7** The window reads time only through the `Clock` it is given. · why: determinism · enforced by: `open_draws_every_frame_or_refuses_typed`, `system_clock_never_runs_backwards`
- **INV-GPU-8** On macOS, AppKit's main-thread marker decides the thread, never its name, and a call off it answers `NotMainThread`. · why: GPUI panics off the main thread, and any thread can be named "main" · enforced by: `window_on_the_main_thread`
- **INV-GPU-9** On macOS, `open` returns its timings and the process lives on; a second `open` answers `RunSpent`. · why: GPUI's quit ends the process, and AppKit launches once · enforced by: `window_on_the_main_thread`
- **INV-GPU-10** A window closed before its last frame ends the loop and answers `Stopped`. · why: a user's close must not leave `open` waiting · enforced by: `a_window_closed_part_way_answers_stopped`

Signals, each a field of `Timings` or a `debug` or `warn` event of `lgwks_std::trace`; the owner is the caller of `open`:

| Signal | Unit | Alert when |
|---|---|---|
| `Spread::p99_ns` | nanoseconds | above 33,000,000 (a 30 Hz floor) |
| `Timings::shed` | gaps | rises at all in a session meant to be short |
| `Timings::clock_faults` | frames | above 0 |
| `lgwks_gpu: refused` event | one per refusal | any `Window` refusal on a host that has a display |
