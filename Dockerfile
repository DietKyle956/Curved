# syntax=docker/dockerfile:1

# The SPA build plus the pruned production Node dependencies for the runtime.
FROM node:26-slim AS web
WORKDIR /app

COPY package.json package-lock.json ./
RUN npm ci

COPY tsconfig.base.json tsconfig.web.json ./
COPY web ./web
COPY src ./src

RUN npm run build:web
RUN npm prune --omit=dev

# The Rust entrypoints (`/curved serve|healthcheck|migrate`) as a static musl
# binary. The rust image's architecture matches TARGETARCH, so the toolchain
# targets the host natively. The linker deliberately stays rustc's default
# (`cc`): Debian's musl-gcc emits a dynamic PT_INTERP, which the glibc Node
# runtime cannot load.
FROM rust:1-bookworm AS rust
ARG TARGETARCH
RUN apt-get update \
 && apt-get install -y --no-install-recommends musl-tools \
 && rm -rf /var/lib/apt/lists/*
RUN case "${TARGETARCH:-amd64}" in \
      amd64) printf '%s\n' x86_64-unknown-linux-musl > /rust-target ;; \
      arm64) printf '%s\n' aarch64-unknown-linux-musl > /rust-target ;; \
      *) printf 'unsupported TARGETARCH: %s\n' "${TARGETARCH}" >&2; exit 1 ;; \
    esac \
 && rustup target add "$(cat /rust-target)"
# Static linking is requested explicitly; the runtime is a glibc Node image with
# no musl loader, so the binary must not depend on one.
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

# One image carries both entrypoints during the transition: the Node server is
# the default runtime state, and `/curved` runs the Rust service beside it. The
# compose services override the command they need.
FROM node:26-slim AS runtime
ENV NODE_ENV=production
WORKDIR /app

COPY --from=web --chown=node:node /app/package.json ./package.json
COPY --from=web --chown=node:node /app/node_modules ./node_modules
COPY --from=web --chown=node:node /app/src ./src
COPY --from=web --chown=node:node /app/web/dist ./web/dist
COPY --chown=node:node migrations ./migrations
COPY --from=rust --chown=node:node /out/curved /curved

USER node
EXPOSE 4747
CMD ["/curved", "serve"]
