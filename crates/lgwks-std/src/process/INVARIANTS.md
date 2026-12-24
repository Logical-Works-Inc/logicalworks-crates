# `lgwks_std` invariants: what a Windows process starts from and in

The `lgwks_std` rules for the text, the policy and the job of a Windows process start, one short line per rule: rule ·
why · enforced by. The crate's other rules are in [`INVARIANTS.md`](../../INVARIANTS.md), and the rest is in the root
[`INVARIANTS.md`](../../../../INVARIANTS.md).

- **INV-STD-START-TEXT-1** A Windows command line splits back into its arguments by Microsoft's rules; an environment block is sorted, a change replaces the inherited name whatever its case, and what would read back as another text is refused. · why: larry#1068 · enforced by: `sim_command_line_reads_back_as_its_arguments`, `sim_environment_block_reads_back_sorted_and_merged`
- **INV-STD-LAUNCH-1** `Command::spawn_in_job` creates a process in a job of its own, suspended, with three pipes and no other handle; it runs only once the kernel says it is a member, or is ended unrun; the job dies with the `JobChild` and with this process. · why: larry#1068, ADR 0130 · enforced by: `process::windows::launch::tests`, `sim_a_launcher_killed_at_any_instant_leaves_no_descendant`
