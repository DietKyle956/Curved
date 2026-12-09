#!/usr/bin/env bash
# Repeatable end-to-end acceptance gate for the non-browser entry points.
# Boots Postgres, builds the SPA, then builds the Rust CLI and server that
# embeds it, then hands off to the acceptance orchestrator. The orchestrator
# starts one `curved serve` process behind a plain-HTTP Caddy imported from
# deploy/routes.caddy, which forwards every path to that one app. Every HTTP
# leg enters through Caddy, so the gate exercises the deployed routing: the
# read paths, the POST/DELETE session routes, the POST/PATCH/DELETE project and
# feature writes, the issue create/patch/label/unblock writes, the B5 agent
# flow (issue transition/comments/relations/block/release and claim-next), the
# B7 GitHub webhook, the B8 server-sent events, the B9 SPA shell and static
# assets, and the B10 passkey routes. The browser leg's real passkey ceremony
# runs against the same edge unless `--skip-browser` is given.
#
# Every leg runs against a throwaway database, so the local `curved` database
# rows are never touched: Postgres is started without applying migrations to it
# (`db.sh --no-migrate`), because the orchestrator migrates the throwaway
# database itself and captures its safety digests of the database before any
# schema write. The CLI legs and the app process both drive the Rust binary.
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

# The CLI legs and the app process both drive the Rust binary; the release
# build below produces it for both.
export CURVED_CLI_BIN="${CURVED_CLI_BIN:-$ROOT_DIR/target/release/curved}"

# The acceptance Caddy is the deployment's pinned edge image, so Docker is a
# prerequisite exactly like it is for Postgres; pull the image once if the host
# does not have it yet.
CADDY_IMAGE="caddy:2.10-alpine"

# Always rebuild: the browser leg must exercise the SPA built from the tree
# under test, never a stale web/dist left over from an earlier build. The
# release binary embeds web/dist, so this has to run before cargo compiles it.
printf 'acceptance: building the web app into web/dist\n'
npm run build:web

printf 'acceptance: building the Rust CLI and server with cargo (embeds web/dist)\n'
cargo build --workspace --release --locked

if ! docker image inspect "$CADDY_IMAGE" >/dev/null 2>&1; then
  printf 'acceptance: pulling the acceptance Caddy image %s\n' "$CADDY_IMAGE"
  if ! docker pull "$CADDY_IMAGE"; then
    printf 'acceptance: Docker must be able to run %s for the acceptance stack\n' "$CADDY_IMAGE" >&2
    exit 1
  fi
fi

bash scripts/db.sh --no-migrate

# --help and -h only print the orchestrator's usage; run it once and stop so a
# help request never turns into a gate run.
for arg in "$@"; do
  case "$arg" in
    --help|-h) exec node scripts/acceptance.mjs "$@" ;;
  esac
done

node scripts/acceptance.mjs "$@"
