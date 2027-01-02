# ADR 0136: in-process TLS runs on aws-lc

Status: **accepted**, 2026-12-31. Supersedes ADR 0015 decision 2. Implements #1470.
Approved-By: AskUserQuestion ef2167b1-9b64-52c1-969b-aea53037acdf/toolu_017jyJzsvuLNJTg6MKWV6TJ4
Director answer: "Accept and ship (Recommended)"

Stakeholders: the Director; every consumer of `lgwks_std::http`, of `App::serve_tls` and of the agent-standards clients.
Concerns: traffic recorded today and read later; one TLS provider per process; what a build needs on each target.
Requirements: R2, R9, R13
Viewpoint: the dependency viewpoint, from the three crates that open a TLS session to the one provider under them.
Elements and relations: `lgwks_std` feature `http` (ureq on rustls); `lgwks_deps` features `tls` and `edge-tls`, and
`lgwks_deps::storefront::tls::install`; `lgwks_runtime` feature `tls` and `App::serve_tls`; the provider exceptions of
`contract/PATCHES.toml`.
Node: tls

Decision: aws-lc-rs is the one TLS provider, with the post-quantum key exchange on by default.
Candidates: ring (4.4 ms a handshake, no post-quantum exchange); graviola (1.2 ms, 21 s cold build, needs newer CPU instructions); aws-lc-rs (1.2 ms, 81 s cold build).
Reverses when: `graviola` runs on every CPU a declared target covers, 100% of them.

## Context

Every crate ran TLS on `ring`, a provider rustls deprecates from 0.23.48. It has no post-quantum key exchange. Traffic
recorded now can then be read once a large quantum computer exists. ureq 3.6 dropped its `ring` feature, so a tree
that kept `ring` would compile two providers.

What would Apple do in this situation? It moved iMessage and its system TLS to a post-quantum exchange before the
threat was real, on every device at once, and asked nobody to choose.

Measured 2026-12-30: one TLS 1.3 handshake in memory, client and server together, with a P-256 certificate, 5,000 after
1,000 of warm-up, the median of three runs; and a cold release build of that program.

| Provider | Key exchange | p50 x86-64 | p50 arm64 | Cold build x86-64 | arm64 |
|---|---|---|---|---|---|
| ring, rustls 0.23.47 (before) | X25519 | 0.74 ms | not run | not run | not run |
| ring, rustls 0.23.49 | secp384r1 | 4.4 ms | 4.2 ms | 46 s | 24 s |
| aws-lc-rs 1.20.0 | X25519MLKEM768 | 1.2 ms | 0.73 ms | 81 s | 43 s |
| graviola 0.4.6 | X25519MLKEM768 | 1.2 ms | 0.92 ms | 21 s | 12 s |

1 GiB in 16 KiB records takes 1.0 to 1.5 s on each. The x86-64 host is a Xeon Silver 4216.

## Decision

1. **One provider, aws-lc-rs**, for `lgwks_std` `http`, the `lgwks_deps` storefront and `lgwks_runtime`'s app edge. The
   built tree holds no `ring`.
2. **The post-quantum exchange is on by default.** Both ends offer X25519MLKEM768 first. A peer without it still
   connects, on X25519, P-256 or P-384.
3. **No public name holds the provider.** The feature `tls-ring` is `tls`, and `tls::install_ring` is `tls::install`. The
   next move then breaks no caller.
4. **No licence exception for aws-lc.** Every licence `aws-lc-rs` and `aws-lc-sys` declare is in the register's
   accepted set. The question to the Director said otherwise and named a dated exception; none is needed. `ring` stays
   on the blocked list and keeps a dated row, because the lock still names it: `rustls-webpki` holds the weak entry
   `ring?/alloc`, which Cargo writes into every lock. Nothing compiles it.

## Alternatives rejected

- **Stay on `ring`.** No post-quantum exchange, and deprecated upstream.
- **`graviola`.** It builds fastest, needs no C compiler and its licence passes. It stops the process on an x86-64 CPU
  without AVX2, ADX and BMI2, and on an arm64 CPU without the AES instructions. Low-cost computers in use have such CPUs.
- **Both `ring` and `aws-lc-rs`.** Two providers in one process make the handshake depend on call order.

## Consequences

- A cold build with TLS on takes longer: 35 s more for the program above on x86-64 and 19 s more on arm64.
- A handshake costs about 0.45 ms more on x86-64 than on `ring` with X25519. That is the price of the exchange.
- `http` and `tls` still need a C compiler for the target, as with `ring`. They run no cmake and no Go, which only the
  FIPS build does. Windows on x86-64 links the assembled objects the crate ships, so it needs no assembler.
- `lgwks_deps` takes a major version, for the two names of decision 3.

## Correspondence

Supersedes ADR 0015 decision 2. Its other decisions stand. ADR 0107 keeps its edge and changes provider. Keeps ADR 0003:
`http` stays off by default, since a C build is still a cost.

## Verification

- `the_agent_feature_resolves_one_tls_provider` holds the built `agent` tree to aws-lc-rs and refuses ring and OpenSSL.
- `a_session_agrees_on_the_post_quantum_exchange_and_an_older_peer_still_connects` drives the served app with both.
- `lgwks-deps check .` refuses `ring` in the lock once its row lapses.
