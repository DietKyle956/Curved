# syntax=docker/dockerfile:1

# The SPA build. Its output is embedded into the Rust binary at release time;
# the runtime image never contains Node, sources, or node_modules.
FROM node:26-slim AS web
WORKDIR /app

COPY package.json package-lock.json ./
RUN npm ci

COPY tsconfig.base.json tsconfig.web.json ./
COPY web ./web

RUN npm run build:web

# The Rust entrypoints (`/curved serve|healthcheck|migrate`) as a static musl
# binary. The rust image's architecture matches TARGETARCH, so the toolchain
# targets the host natively. The linker deliberately stays rustc's default
# (`cc`): Debian's musl-gcc emits a dynamic PT_INTERP.
FROM rust:1-bookworm AS rust
ARG TARGETARCH
ARG CURVED_GIT_SHA=unknown
ENV CURVED_GIT_SHA=$CURVED_GIT_SHA
RUN apt-get update \
 && apt-get install -y --no-install-recommends musl-tools \
 && rm -rf /var/lib/apt/lists/*
RUN case "${TARGETARCH:-amd64}" in \
      amd64) printf '%s\n' x86_64-unknown-linux-musl > /rust-target ;; \
      arm64) printf '%s\n' aarch64-unknown-linux-musl > /rust-target ;; \
      *) printf 'unsupported TARGETARCH: %s\n' "${TARGETARCH}" >&2; exit 1 ;; \
    esac \
 && rustup target add "$(cat /rust-target)"
# Static linking is requested explicitly; the runtime is a minimal glibc image,
# so the binary must not depend on a musl loader.
ENV RUSTFLAGS="-C target-feature=+crt-static"

WORKDIR /app
# The workspace manifest reads every member, curved-postgres embeds
# ../../migrations at build time, and the release build embeds `web/dist`, so
# all of them are needed to build `curved`.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY xtask ./xtask
COPY migrations ./migrations
# The web stage built the SPA; the release build compiles it into the binary.
COPY --from=web /app/web/dist ./web/dist
RUN cargo build --release --locked --package curved --target "$(cat /rust-target)" \
 && mkdir -p /out \
 && cp "target/$(cat /rust-target)/release/curved" /out/curved

# Minimal Node-free runtime: the single static `curved` binary serves the API,
# SSE, MCP, and the embedded SPA on port 4747 as an unprivileged user.
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*

COPY --from=rust /out/curved /curved

USER 10001
EXPOSE 4747
CMD ["/curved", "serve"]
