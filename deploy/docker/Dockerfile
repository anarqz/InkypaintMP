# The InkypaintMP server (`server seat` + `server lobby`), built from this checkout (with its submodules: git submodule update --init).
# Used by compose.yaml at the repo root.

FROM rust:1-bookworm AS build
WORKDIR /src
COPY rust/ rust/
COPY npln/rust/ npln/rust/
COPY npln-protocol/rust/ npln-protocol/rust/
COPY infinity-sdk/ infinity-sdk/
RUN --mount=type=cache,id=inkypaintmp-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=inkypaintmp-cargo-target,target=/src/rust/target \
    cargo build --release --locked --manifest-path rust/Cargo.toml -p inkypaintmp-server \
 && cp rust/target/release/server /usr/local/bin/server

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 inkypaintmp \
 && useradd --system --uid 10001 --gid 10001 --home-dir /data inkypaintmp \
 && install -d -o inkypaintmp -g inkypaintmp /data
COPY --from=build /usr/local/bin/server /usr/local/bin/server
COPY --chmod=755 deploy/docker/entrypoint.sh /usr/local/bin/inkypaintmp-entrypoint
WORKDIR /data
VOLUME /data
# First start creates keys, certificate, config and registry in /data; settings come from INKYPAINTMP_* (.env.example).
# Persistent custom TOML overrides live in /data/server.local.toml and are merged into server.toml on every start.
ENV INKYPAINTMP_DATA=/data
ENTRYPOINT ["tini", "-g", "--", "inkypaintmp-entrypoint"]
