# Security policy

This page names what an attacker can reach, which advisories are assessed and
left in place, and how to report a flaw.

## Attack surface in scope

These crates parse untrusted bytes and open sockets. The parsers are
`lgwks_std::json` / `ron` / `wire` deserialization, `lgwks_std::http` URL
handling and response bodies, `lgwks_ast` tree-sitter parsing of hostile source
files, and `lgwks_runtime::spec` manifest parsing with a 1 MiB cap. `lgwks_runtime::cap_token`
decodes token bytes and resource names, and refuses every traversal spelling
(ADR 0067). Documented boundaries:

- Error diagnostics never echo untrusted URLs or field names raw (log-forging
  refusal is enforced in code, not convention).
- `lgwks_ast` refuses oversized sources, over-budget trees, and recovery nodes
  before consumers see them; the unchecked `parse` escape hatch is for
  diagnostics and tests only.
- `lgwks_runtime` authority is explicit and auditable, not a sandbox: in-process
  code can always dial out directly. A flow's `Tenant` is its trusted host's
  partition key, not an authenticated identity; direct file, network and process
  paths from a flow are compile-time refusals, so I/O runs only through domains.

Out of scope for these crates (see `docs/distributed-boundaries.md`): key lifecycle
and rotation, tracing/metrics facades, consensus.

## Transitive advisories assessed and not actioned

An advisory claims something about a crate, not about the call paths this
workspace reaches. Where the flagged code is unreachable, the entry below
records the evidence and what would reopen it. The machine-readable half is
`.cargo/audit.toml` (`advisories.ignore` names these ids and nothing else);
an id silenced there with no section here is unchecked and fails review. The
`grid` advisory (GHSA-38c5-483c-4qqp) left with gpui (ADR 0097): no `grid`
resolves in the lockfile.

### `zip 8.6.0`: RUSTSEC-2026-0367, -0368, -0369 and GHSA-m665-v7pm-7grj, fixed by an upstream pin

`candle-core 0.11.0` on crates.io requires `zip ^8.6`. We filed
huggingface/candle#4074, and upstream merged zip 9.1.3 in #4078 (2026-10-30).
The candle edges now resolve that merge commit, `9515d41`, through an
`upstream-pin` row in `contract/PATCHES.toml`, and the lockfile holds
`zip 9.1.3`. None of the three ids is silenced in `.cargo/audit.toml` any more.

**Reopen if** the pin is removed before a candle release requiring
`zip >= 9.0.5` publishes.

### Unmaintained transitive crates: three default-off advisories

No advisory here has a patched version, so no bump clears one. Each is absent
from the default graph and from every build that does not select the named
feature (assessed 2026-10-20; re-read 2026-12-03, when gpui left with ADR 0097
and took nine ids with it).

| Crates and versions | Advisory ids | Reached by | Reopen if |
|---|---|---|---|
| `ttf-parser` 0.25.1 | RUSTSEC-2026-0192 | `desktop-preview` → `cosmic-text` → `fontdb` → `ttf-parser` | `cosmic-text` moves to a maintained font parser, or a shipped binary enables `desktop-preview` |
| `chrono` 0.4.45 | RUSTSEC-2026-0543 | `oauth2` → `oauth2 5.0.0`; `mcp` → `rmcp`; `appcui` | one of those features turns default-on, a shipped binary enables one, or `chrono` gains a maintained release |
| `paste` 1.0.15 | RUSTSEC-2024-0436 | `ml-candle` → `candle-core`, `gemm`, `pulp`; `ml-tokenizers` → `tokenizers 0.23.2` | either feature ships, or those parents drop `paste` |

### `rsa 0.10.0-rc.19`: RUSTSEC-2023-0071, Marvin timing sidechannel

Test-only `lgwks_std` dev edge for the #714 throwaway PKI
(`allowed_kinds = "dev"` in `contract/APPROVED.toml`): fresh keys per run,
loopback use in the same process, discarded after. No remote party observes
decryption timing; `cargo tree -i rsa` shows only test-target parents, so the
flagged path never ships. No fixed version exists, so no bump clears it.

**Reopen if** a patched `rsa` appears, or if any non-test target depends on it.

## Reporting

Report vulnerabilities privately to the repository owner via a GitHub private
vulnerability report on
[Logical-Works-Inc/logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates).
Do not open a public issue for a suspected vulnerability.

## Response

- Acknowledgement within 3 business days (ESTIMATE: single-maintainer best effort).
- Fix lands as a patch release with a `CHANGELOG.md` entry naming the
  affected versions; reporters are credited unless they decline.
- Supported versions: the latest published minor of each crate's current
  major. A major release may break; pin the major in production manifests.
