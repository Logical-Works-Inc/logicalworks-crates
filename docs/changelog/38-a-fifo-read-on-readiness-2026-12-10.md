# lgwks_bot 11.1.0

Cut 2026-12-10. `lgwks_bot` takes a minor bump for one new public module. No
public item is removed, and no other crate moves.

## What a consumer notices

- `lgwks_bot::rt::net::unix::pipe` names the two ends of a FIFO: `OpenOptions`,
  `Receiver`, `Sender` and `pipe()` (#1251).
- A `Receiver` opens non-blocking and reads on readiness, from the runtime's
  own driver. A silent pipe holds no blocking-pool thread, and a cancel ends a
  read at once. `rt::fs::File` reads a FIFO on the blocking pool instead.
- `lgwks new` pins `lgwks_bot` 11.1.0.

## lgwks_bot 11.1.0 (minor: a new public module)

- `rt::net::unix::pipe` re-exports the engine's pipe ends beside the socket
  halves. Open an end from a task on the runtime that reads it.
- Measured on logical_ci, 10,000 lanes on 8 cores (logical_ci#588): each live
  lane parked two blocking threads in FIFO reads before this release.
