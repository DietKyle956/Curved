#!/usr/bin/env bash
# Repeatable end-to-end acceptance gate for the non-browser entry points.
# Boots Postgres, builds the Rust CLI and server, makes sure the SPA is built,
# then hands off to the Node orchestrator, which starts the mixed stack: the
# Node app and the Rust `app-rs` beside it, both behind a plain-HTTP Caddy
# imported from deploy/routes.caddy. Every HTTP leg enters through Caddy, so the
# gate exercises the deployed routing: the GET read paths default to the Rust
# service, and the reverted matcher direction is checked too. With no
# `--reads-node` and no explicit `READS_UPSTREAM`, this script runs the
# orchestrator twice: the default run (browser leg included), then
# `--reads-node --skip-browser` so the Node-owned read direction is a checked-in
# gate as well. `READS_UPSTREAM=app:4747` or `--reads-node` selects one
# direction explicitly and skips the second run. Every leg runs against a
# throwaway database, so the local `curved` database rows are never touched:
# Postgres is started without applying migrations to it (`db.sh --no-migrate`),
# because the orchestrator migrates the throwaway database itself and captures
# its safety digests of the database before any schema write. The CLI legs drive
# the Rust binary; the orchestrator itself stays on Node for now.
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

# --help and -h only print the orchestrator's usage; run it once and stop so
# the second direction cannot turn a help request into a gate run.
for arg in "$@"; do
  case "$arg" in
    --help|-h) exec node scripts/acceptance.mjs "$@" ;;
  esac
done

# The default invocation proves the checked-in matcher direction (Rust owns
# reads) and the reverted one (Node owns reads). An explicit --reads-node or
# READS_UPSTREAM picks one direction, so the second run is skipped.
run_reads_node=1
for arg in "$@"; do
  case "$arg" in
    --reads-node) run_reads_node=0 ;;
  esac
done
if [ -n "${READS_UPSTREAM:-}" ]; then
  run_reads_node=0
fi

node scripts/acceptance.mjs "$@"

if [ "$run_reads_node" -eq 1 ]; then
  printf 'acceptance: re-running the gate with --reads-node --skip-browser (reverted matcher direction)\n'
  node scripts/acceptance.mjs --reads-node --skip-browser
fi
