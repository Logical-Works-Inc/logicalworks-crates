# ADR 0130: a Windows process starts inside its job

Status: **proposed**, 2026-12-24.
The Director admitted the `unsafe` this needs on 2026-12-24 (see Context). The interface itself awaits acceptance.

Stakeholders: the Director; larry, which starts git, tool servers and model commands on a person's machine
(larry#1068); every consumer that must not leave a process behind on Windows.
Concerns: no process outlives its launcher, however the launcher dies; a child gets its three streams and nothing else;
`unsafe` stays in named files under one proof.
Requirements: R10, R11
Viewpoint: a launcher that may be killed at any instant, on a system with no process groups.
Elements and relations: `lgwks_std::process::Command::spawn_in_job`, `Command::job_limits`, `JobLimits`, `JobChild`,
`LaunchError`; `process/command_line.rs` and `process/job_limits.rs` encode, `process/windows/launch.rs` asks the
system; feature `process`.

## Context

`std` starts a process, and `ProcessJob::assign` puts it in a job afterwards. A launcher killed between the two leaves
the process with no owner, and what the process forked before the assignment is in no job. Windows takes the job in the
creating call, which stable `std` does not offer. The Director admitted `unsafe` on 2026-12-24 for a few new
Windows-only files of `lgwks_std`: private file permissions, folder access, process launch and the sandbox. The
convention is the one of 2026-10-12 (INV-STD-UNSAFE-1).

## Decision

- **In the job from creation.** The creating call names the job, and the process is made suspended. The kernel is asked
  whether the process is in the job, and only then does it run.
- **The check is not optional.** On Windows 11 build 26200, a creation that named a job and a security environment
  succeeded and ignored the job (larry run 51613290431). Without the environment, the job was honoured.
- **A refused launch leaves nothing.** A process outside its job, or one that cannot be asked about, is terminated and
  waited for before it runs an instruction. The refusal is typed. If Windows refuses that stop too, the refusal says so.
- **The launch makes the job.** A caller cannot pass one, since a refused launch would then kill what was already in it.
  `JobChild` offers `kill` and `members`. This process holds the one handle, so its death kills the job.
- **Three pipes and no other handle.** The call lists the handles the child inherits. This process closes its copies at
  once, so end-of-file arrives when the job is empty. A stream the caller chose is refused, not ignored.
- **One start at a time.** The child's pipe ends are inheritable for an instant, and a start through `std` hands on every
  inheritable handle. One lock in `lgwks_std` covers that instant and each `process::Command` start on Windows.
- **The program is an absolute path**, so no search finds a planted file (CWE-427). A batch file is refused, because
  `cmd.exe` reads its arguments again (CWE-78).
- **The job may have limits**: the memory of the job, the memory of each process, the number of processes, and the
  user time of each process. They go out in the call that arms the kill, before the process is made, so there is no
  job with one and not the other. If Windows refuses that call, nothing starts. ADR 0131's sandbox takes the same job.
- **A limit that cannot be told is refused before any call**: none at all, less memory than one page, or more than the
  field holds. A time is rounded up to Windows' 100 ns. A start that has no job refuses a command with limits, since
  it would drop them in silence.
- **Variables are inherited unless cleared**, as in `std`. The names that `cmd.exe` starts with `=` pass through.

## Alternatives rejected

- Start, then assign, then resume. A launcher killed before the assignment leaves a suspended process for good.
- Creation in the job with no suspension. When the check fails, the child has run and may have started others.
- `std::process::Child`. It cannot be made from a handle, so the launch has a type of its own.
- `windows-sys`. A new dependency for eight functions, and its calls are as `unsafe` as these.
- Limits set on `JobChild` after the start. The process could have passed them by then, and a refusal would come too
  late.
- A limit on the user time of the whole job. Windows ends the job then, or only tells a port; no consumer asked for
  it.

## Consequences

A start made at the same instant through `std`, or by the supervisor of `lgwks_runtime`, can still inherit a pipe end.
End-of-file then waits for that process as well. A process made for the child by a system service, as WMI does, is
outside the job. A caller drops the input of a child that reads it to the end, since `JobChild::wait` closes no
stream. A memory limit makes an allocation fail and ends nobody; a program decides what it does then. Windows looks at
the user time from time to time, so a process runs past that limit for a while. The plain `Command::spawn` is
unchanged but for the refusal of limits, and the supervisor of `lgwks_runtime` still assigns after the start.

## Correspondence

Extends INV-STD-UNSAFE-1 to one more file, after ADR 0129. Beside ADR 0092, whose lifeline is Unix-only. The rule is
INV-STD-LAUNCH-1.

## Verification

`process::windows::launch::tests` drives every call against stand-ins under Miri (lane `miri-unsafe`), and fails each
call in turn. Its `live` tests ask the kernel on a Windows host (lane `windows-launch`). They kill a launcher at seeded
instants, also while its child is suspended, and count what is left in a job around it. No test makes Windows ignore the
job list; that refusal is proved against the stand-in alone.

`launch::tests::live::limits` asks whether each limit bites, against a control without it. The sandbox's
`confined::limits` asks the same of a process that joined its job after it was made (ADR 0131). All four bite in both
places (measured, builds 26100.34034 and 26200.10251, run 51735419444).
