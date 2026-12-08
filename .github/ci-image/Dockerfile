# The image the Linux suites run in (ADR 0115): the `rust:<release>-trixie` the
# suites already ran in (its util-linux 2.41 `setpriv` applies Landlock, #337),
# plus the pinned nightly with the components `rust-toolchain.toml` names,
# cargo-nextest and sqlite3. A row that starts here installs none of them.
#
# The tag is the first 16 hex digits of this file's SHA-256, so a pin that
# moves is a new tag and a tag never changes meaning. `ci-image.yml` builds a
# tag that does not exist yet; `ci.yml` runs a row in the tag it can pull and
# falls back to the plain `rust` image, which `hosted-rust` then installs into.
# The base is named by the digest of its multi-arch index, so the tag of this image
# means the same bytes on every build, and the fallback row of `ci.yml` runs on it.
# `tests/it/ci_image.rs` holds that digest and the pins below to the files they repeat.
FROM rust:1.100.0-trixie@sha256:e84068000361bf3d4a5ba2b7647f62893528b1eb9f847d7a23b493f5ce8ea254

ARG NIGHTLY=nightly-2026-11-12
ARG NEXTEST=0.9.149

LABEL org.opencontainers.image.source="https://github.com/Logical-Works-Inc/logicalworks-crates"
LABEL org.opencontainers.image.description="The Linux test image of logicalworks-crates CI"

RUN apt-get update -qq \
 && apt-get install -y -qq --no-install-recommends sqlite3 jq unzip \
 && rm -rf /var/lib/apt/lists/*

RUN rustup toolchain install "${NIGHTLY}" --profile minimal --component clippy --component rustfmt

# The prebuilt release, checked against the SHA-256 of the tarball as fetched on
# 2026-12-08, as `hosted-rust` checks kache: a swapped file never runs.
RUN set -eu; \
    case "$(uname -m)" in \
      aarch64) asset=linux-arm; sum=6f82e375187cf3a1f3e336879a51940c315a5d0ce7253f7e517ad28295b74189 ;; \
      x86_64) asset=linux; sum=32d1d8c0567b7a80bee2bad8bb09125c846da96bc009b2de11ec08557290c770 ;; \
      *) echo "cargo-nextest ${NEXTEST} has no build for $(uname -m)" >&2; exit 1 ;; \
    esac; \
    curl -fsSL --max-time 60 --retry 5 --retry-all-errors -o /tmp/nextest.tar.gz "https://get.nexte.st/${NEXTEST}/${asset}"; \
    echo "${sum}  /tmp/nextest.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/nextest.tar.gz -C "${CARGO_HOME}/bin"; \
    rm /tmp/nextest.tar.gz; \
    cargo-nextest nextest --version
