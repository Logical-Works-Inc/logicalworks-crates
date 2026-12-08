# lgwks_std 6.0.0 / lgwks_ast 6.1.2 / lgwks_deps 9.2.0 / lgwks_auth 0.3.1 / lgwks_macros 2.1.5 / lgwks_bot 11.0.0 / drishti 0.3.1

Cut 2026-12-08. Two crates take a major bump. `lgwks_std` stops reading the
proxy variables unless a caller asks, and `lgwks_bot` re-exports `lgwks_std` 6
types through `lgwks_bot::json`. The other five move their `lgwks_std`
requirement, so a consumer compiles one `lgwks_std`.

## What a consumer notices

- `lgwks_std::http` is direct by default. `HTTP_PROXY`, `HTTPS_PROXY`,
  `ALL_PROXY` and `NO_PROXY` are read only under `Options::proxy(Proxy::Environment)`
  (#1169, ADR 0110). A program that relied on the environment proxy sets it.
- `lgwks_bot` compiles no third-party ECS. A default build has 47 crates in its
  normal closure, down from 90, and no `bevy_*` crate (#1003, #1138).
- `App::serve_tls` terminates TLS 1.2 and 1.3 in process behind the `tls`
  feature (#1042, ADR 0107).
- `lgwks new` pins `lgwks_bot` 11.0.0 and `lgwks_std` 6.0.0.

## lgwks_std 6.0.0 (major: the proxy default changed)

- `http::Options::proxy` takes `Proxy::Off` (the default) or
  `Proxy::Environment`. The environment proxy is scheme-aware, honours
  `NO_PROXY`, never proxies a loopback target, and is refused beside an address
  rule as `Error::ProxyBypassesAddressRule` (#1169, ADR 0110).
- `hash::derive_key`, keyed and derive-key streams, and a `Key` that wipes itself
  on drop. A content `Hasher::new()` pays no wipe (#1213, #1176, ADR 0109).
- `fs::Dir::publish_new` never replaces a file, and `Dir::entry_names` lists on
  every Unix (#1171). One public durable replace and directory sync (#1141).
- `sign` signs and verifies a record read as a stream (#1184).
- The target matrix denies warnings, and Windows builds clean (#1205).

## lgwks_bot 11.0.0 (major: lgwks_std 6 in its public surface)

- The tick owns its state. `Revisions` answers a change filter by the rule
  bevy's `Changed` used, checked against bevy over 2,048 seeded runs. The bench
  runs steady ticks 21% faster and poll-only ticks 45% faster (#1003).
- Every HTTP edge runs one bounded connection loop (#1199).
- `App::serve_tls`, `Tls::from_pem`, `TlsRefusal` and per-tenant `EdgeLimits`
  (#1042, ADR 0107).
- A supervisor's temp sweep judges a name before it stats it, runs once per
  machine at a time, and stops at a 100 ms budget (#1215, ADR 0108).

## lgwks_deps 9.2.0

- The `axum` feature re-exports `http_body` beside `axum` (#1225).
- `lgwks new` pins the versions above.

## lgwks_ast 6.1.2, lgwks_macros 2.1.5, lgwks_auth 0.3.1, drishti 0.3.1

- Requirements only: each takes `lgwks_std` 6.
