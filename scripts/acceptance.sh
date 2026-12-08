#!/usr/bin/env bash
# Repeatable end-to-end acceptance gate for the non-browser entry points.
# Boots Postgres, builds the Rust CLI and server, makes sure the SPA is built,
# then hands off to the Node orchestrator, which starts the mixed stack: the
# Node app and the Rust `app-rs` beside it, both behind a plain-HTTP Caddy
# imported from deploy/routes.caddy. Every HTTP leg enters through Caddy, so the
# gate exercises the deployed routing: the GET read paths default to the Rust
# service, and `--reads-node` (or `READS_UPSTREAM=app:4747`) proves the
# Node-owned direction. Every leg runs against a throwaway database, so the
# local `curved` database rows are never touched: Postgres is started without
# applying migrations to it (`db.sh --no-migrate`), because the orchestrator
# migrates the throwaway database itself and captures its safety digests of the
# database before any schema write. The CLI legs drive the Rust binary; the
# orchestrator itself stays on Node for now.
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

# The CLI legs and the `app-rs` process drive the Rust binary; the release build
# below produces it for both.
export CURVED_CLI_BIN="${CURVED_CLI_BIN:-$ROOT_DIR/target/release/curved}"
export CURVED_RS_BIN="${CURVED_RS_BIN:-$ROOT_DIR/target/release/curved}"

# The acceptance Caddy is the deployment's pinned edge image, so Docker is a
# prerequisite exactly like it is for Postgres; pull the image once if the host
# does not have it yet.
CADDY_IMAGE="caddy:2.10-alpine"

printf 'acceptance: building the Rust CLI and server with cargo\n'
cargo build --workspace --release --locked

if ! docker image inspect "$CADDY_IMAGE" >/dev/null 2>&1; then
  printf 'acceptance: pulling the acceptance Caddy image %s\n' "$CADDY_IMAGE"
  if ! docker pull "$CADDY_IMAGE"; then
    printf 'acceptance: Docker must be able to run %s for the mixed stack\n' "$CADDY_IMAGE" >&2
    exit 1
  fi
fi

bash scripts/db.sh --no-migrate

# Always rebuild: the browser leg must exercise the SPA built from the tree
# under test, never a stale web/dist left over from an earlier build.
printf 'acceptance: building the web app into web/dist\n'
npm run build:web

exec node scripts/acceptance.mjs "$@"
