# ADR 0123: GPU acceleration returns as the lgwks_gpu crate on gpui 0.3.0

Status: **accepted**, 2026-12-15.
Approved-By: AskUserQuestion 0d5e2702-6de6-5611-b6bc-30888fd12afb/toolu_01EhroESgL7gsGzh7rr7a4ux
Director answer: "Accept lgwks_gpu (Recommended)"
Node: gpu
Decision: a new workspace crate `lgwks_gpu` owns `gpui` and `gpui_platform` 0.3.0 from crates.io, with no git pin.
Candidates: a `gpui` feature on `lgwks_deps` (1 storefront, every release waits on 579 packages); wgpu alone (text, layout and input rebuilt by hand); a new crate (1 owner, built only when selected).
Reverses when: a cold build of `lgwks_gpu` > 180 s on the gate host, or a gpui release pulls 1 future-incompatible crate.

Stakeholders: the Director; drishti, whose GPU ink lab window returns; every estate app that needs a GPU window.
Concerns: ADR 0097 removed gpui because crates.io held no `gpui_platform`; the closure is large; a third-party edge
needs one owner.
Requirements: R13, INV-SEC-AUDIT-2.
Viewpoint: the dependency-admission viewpoint, one row per external edge.
Elements and relations: crate `lgwks_gpu`; its edges `gpui` and `gpui_platform`; drishti's `ui` feature; register,
lifecycle and catalog rows; gate lanes for macOS, Linux and Windows.

## Context

ADR 0097 named its reversal: crates.io holds `gpui_platform` and drishti needs a capability only GPUI gives. Both now
hold: crates.io published `gpui` 0.3.0 and `gpui_platform` 0.3.0 on 2026-12-09. A resolve of both locks 579 packages,
with neither `block 0.1.6` nor `proc-macro-error2`. gpui 0.3.0 renders through `gpui_renderer_wgpu` (Metal, Vulkan,
DirectX 12, WebGPU) and needs Rust 1.100 (ADR 0125). The Director chose a new crate on 2026-12-13.

## Decision

1. A new workspace crate `lgwks_gpu` owns `gpui` and `gpui_platform` from crates.io, with no git pin.
2. `lgwks_gpu` exports an estate surface: open a window, draw a scene, read frame timings, with typed errors.
3. drishti's `ui` feature and the ink lab window return on `lgwks_gpu`.
4. The workspace build compiles `lgwks_gpu` only when a consumer selects it, so the cold-build budget holds.

## Alternatives rejected

- **A `gpui` feature on `lgwks_deps` again.** Every `lgwks_deps` release then waits on gpui's closure and its
  advisories, which is the failure ADR 0097 recorded.
- **wgpu directly.** It gives a GPU, not a UI framework: text, layout and input would be rebuilt by hand.

## Consequences

- `lgwks_gpu` is a new package name. It publishes only after this record is accepted and its gate lanes are green.
- The `package` lane of ADR 0125 refuses a pull request that names a crate crates.io does not hold, before merge.
- Measured on 2026-12-15, cold and with no compiler cache, on GitHub-hosted runners: 116 to 162 s on Windows and
  138 to 153 s on macOS, under the 180 s bound. Through the kache compiler wrapper the same build took 215 to 310 s.
  The `gpu-native` row builds once and tests that build, so a job takes about 4 minutes. The register records the worst
  sample and the closure's `.rlib` bytes.

## Correspondence

Would supersede ADR 0097 points 1 and 2 for gpui. ADR 0125 holds the toolchain gpui 0.3.0 needs.

## Verification

The `package` lane packages `lgwks_gpu`. A gate lane per platform builds it and opens a window headless where the
platform allows.
