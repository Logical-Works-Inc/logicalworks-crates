# lgwks_bot 10.1.0

Cut 2026-11-29. `lgwks_bot::app::App` tells a host about every answer its edge writes (#1177). New public items, so
this is a minor.

## What a consumer notices

- `App::observe(|answered| ...)` is called once for each answer: every edge refusal, the probe, and each route or
  command answer.
- `Answered` gives the method, the matched route path, the status, the admitted tenant and principal, the body bytes and
  the time taken. It never gives a raw path or a header.
- The observer runs on one thread of its own. Past 4,096 waiting answers one is not heard, and `Answered::missed`
  counts it. A panic ends that call alone.
- `App::observe_clock` times answers on a clock you give.
- An app with no observer starts no thread and reads no clock.

## lgwks_bot 10.1.0 (minor)

- `app::Answered`, `App::observe` and `App::observe_clock` (ADR 0095, INV-OBSERVE-1).
