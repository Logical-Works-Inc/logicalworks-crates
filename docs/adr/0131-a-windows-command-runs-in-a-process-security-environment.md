# ADR 0131: a Windows command runs in a process security environment

Status: **proposed**, 2026-12-24.
The Director admitted the `unsafe` this needs on 2026-12-24 (ADR 0130, Context). The interface itself awaits acceptance.

Stakeholders: the Director; larry, which confines the commands a model writes and refuses to run them on Windows until
this exists (larry#1068); every consumer that runs a command it does not trust.
Concerns: a command reaches only what its policy grants; nothing falls back to an unconfined start; nothing outlives the
launcher; `unsafe` stays in named files under one proof.
Requirements: R10, R11
Viewpoint: a launcher that may be killed at any instant, on a system whose sandbox may be missing.
Elements and relations: `lgwks_std::process::{Sandbox, SandboxPolicy, SandboxError}`, `Command::spawn_in_sandbox`,
`JobChild`, `LaunchError::NotConfined`; `process/psec.rs` encodes the policy, `process/windows/sandbox.rs` asks the
system, `process/windows/launch.rs` starts; feature `process`.

## Context

Windows 11 can start a process in an environment made from a policy. `processmodel.dll` exports the calls. Larry measured
them on Windows 11 build 26200.10251, ARM64 (larry ADR 0272, run 51620058670). "Measured" below means that record. Each
fact holds for that build alone. ADR 0130 starts a process in a job, and its launcher is the base here.

## Decision

- **One launcher, two ties.** A plain launch names its job in the creating call, as before. A sandboxed one names the
  environment there and no job, because Windows ignores a job beside it without an error (measured).
- **The order is the guarantee.** The environment is made to end its processes when it closes. The process is created
  suspended, then assigned to a kill-on-close job. The kernel is asked whether it is in the job and whether its token is
  an AppContainer's. Then it runs. Any failure ends it before it runs an instruction, and the refusal is typed.
- **There is no fallback.** No path starts a sandboxed command another way. Where the calls, version 1.1 of the policy or
  the enforcement of denied and listed folders are missing, the answer is `SandboxError::Unavailable`. Its message names
  the first Windows builds that have them, from Microsoft's support table. The API is asked, not the build number.
- **The network is always denied.** The policy has no setting for it.
- **A policy names folders.** The tree and a scratch folder are written, others are read, written or denied. A state
  directory is denied beside the workspaces. A folder denied inside a granted one is closed (measured).
- **Listing is asked for.** `list_above_tree` lets the folders above the tree be listed. Windows lists recursively, so
  that shows names on the whole volume, except below a denied folder (measured). Git needs it in some places only.
- **Nothing is inherited.** A command whose environment was not cleared is refused, and so is one without `SystemRoot`.
  The start sets `TEMP`, `TMP` and `LOCALAPPDATA` to the scratch folder.
- **`TEMP` and `TMP` are set again inside, by the caller.** Windows changes all three on the way and names a `TEMP` folder
  that does not exist (measured). `Sandbox::scratch` is the value, and the documentation shows a shell that sets it.
- **One sandbox, many commands.** Each `JobChild` shares the environment. Dropping the `Sandbox` ends no running command.
  Dropping a `JobChild` ends its job first. The environment is closed once, after the last of them.
- **What Windows leaves is removable, not removed.** It leaves `Packages\sandbox.{guid}` below the folder `LOCALAPPDATA`
  names (measured). That is the scratch folder, which the caller removes with everything in it.

## Alternatives rejected

- The job alone, or the environment alone. The job alone left 17 suspended children of killed launchers; the environment
  alone left none (measured), but gives no list of members and no `kill`.
- Trusting the creating call. A creation that ignored the job succeeded, so success proves nothing.
- Clearing the environment in silence. A caller that forgot to would get a command that lacks its variables, unexplained.
- Setting `TEMP` inside by a wrapper of this crate. It would choose a shell and quote a command line for the caller.
- Removing the leftover folders here. The crate would delete by pattern in a folder of the caller's.
- Microsoft's `wxc-exec`. One more process for each command, and telemetry that no setting turns off (larry ADR 0272).

## Consequences

A command on a Windows without the sandbox does not run. Windows Server 2025 build 26100.34034 is one (measured).
Making an environment costs about 23 ms at the median, and a start in one 6 to 9 ms more than a plain start (measured).

A folder whose access list names `ALL APPLICATION PACKAGES` is readable without a grant, unless it is denied. That is
Windows' rule (`microsoft/mxc`, `docs/backends/process-container/filesystem.md`).

The token check says "an AppContainer", not which one. A launcher that is itself in an AppContainer could pass it with a
child outside the environment. No such launcher is known.

If Windows refuses even the stop of a process that was not let run, `LaunchError::Os` says so. Closing the environment
then ends it.

Unproven: whether a UDP datagram leaves; any x64 Windows 11; whether the environment's handle can be inherited by a start
that another crate makes; that `LOCALAPPDATA` may name the scratch folder itself, where larry's probe used a folder in it.

## Correspondence

Extends ADR 0130, whose check and typed refusal it uses, and INV-STD-UNSAFE-1 to one more file. The rules are
INV-STD-SANDBOX-1 and, for the bytes of a policy, INV-STD-SANDBOX-SPEC-1.

## Verification

`process::windows::sandbox::tests` drives every call against stand-ins under Miri (lane `miri-unsafe`). It fails each call
in turn, ignores the job and the sandbox, and requires that the child never ran and every handle was closed once.
`windows-latest` has no such API. Its lane `windows-launch` says so and requires the typed refusal, so an image that
gains the API fails the lane instead of skipping.
The confinement tests (`live::confined`) need Windows 11. The queue is at its limit of jobs, so they run in a workflow of
their own, `windows-sandbox.yml` on `windows-11-arm`, by hand and on a pull request that touches these files. It is not a
required check. Each refusal there has a control outside the sandbox that gets through. **They have not run yet**: until
they pass, this record rests on larry's measurements and on the stand-ins.
