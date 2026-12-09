#!/usr/bin/env bash
# Repeatable end-to-end acceptance gate for the non-browser entry points.
# Boots Postgres, builds the SPA, then builds the Rust CLI and server that
# embeds it, then hands off to the Node orchestrator, which starts the mixed
# stack: the Node app and the Rust `app-rs` beside it, both behind a plain-HTTP
# Caddy imported from deploy/routes.caddy. Every HTTP leg enters through Caddy,
# so the gate exercises the deployed routing: the GET read paths, the
# POST/DELETE session routes, the POST/PATCH/DELETE project and feature writes,
# the issue create/patch/label/unblock writes, the B5 agent flow (issue
# transition/comments/relations/block/release and claim-next), the B7 GitHub
# webhook, the B8 server-sent events, the B9 SPA shell and static assets, and
# the B10 passkey routes default to the Rust service, and each reverted matcher
# direction is checked too. With no `--reads-node`, no `--session-node`, no
# `--writes-node`, no `--issues-node`, no `--agent-node`, no `--webhook-node`,
# no `--events-node`, no `--static-node`, no `--passkeys-node`, and none of
# `READS_UPSTREAM`, `SESSION_UPSTREAM`, `WRITES_UPSTREAM`, `ISSUES_UPSTREAM`,
# `AGENT_UPSTREAM`, `WEBHOOK_UPSTREAM`, `EVENTS_UPSTREAM`, `STATIC_UPSTREAM`,
# `PASSKEYS_UPSTREAM` set, this script runs the orchestrator ten times: the
# default run (browser leg included, whose real passkey ceremony needs the
# native owner; webhook, events, static, and passkeys on Rust), then
# `--session-node --skip-browser` (session matcher reverted, reads, writes,
# issues, agent, webhook, events, static, and passkeys native), then
# `--writes-node --skip-browser` (writes matcher reverted, reads, session,
# issues, agent, webhook, events, static, and passkeys native), then
# `--issues-node --skip-browser` (issues matcher reverted, reads, session,
# writes, agent, webhook, events, static, and passkeys native), then
# `--agent-node --skip-browser` (agent matcher reverted, reads, session,
# writes, issues, webhook, events, static, and passkeys native), then
# `--webhook-node --skip-browser` (webhook matcher reverted, reads, session,
# writes, issues, agent, events, static, and passkeys native), then
# `--events-node --skip-browser` (events matcher reverted, reads, session,
# writes, issues, agent, webhook, static, and passkeys native), then
# `--static-node --skip-browser` (static matcher reverted, reads, session,
# writes, issues, agent, webhook, events, and passkeys native), then
# `--passkeys-node --skip-browser` (passkey matcher reverted, reads, session,
# writes, issues, agent, webhook, events, and static native), then
# `--reads-node --skip-browser` (reads matcher reverted, session, writes,
# issues, agent, webhook, events, static, and passkeys native). Any explicit
# selection (`--reads-node`, `--session-node`, `--writes-node`, `--issues-node`,
# `--agent-node`, `--webhook-node`, `--events-node`, `--static-node`,
# `--passkeys-node`, `READS_UPSTREAM`, `SESSION_UPSTREAM`, `WRITES_UPSTREAM`,
# `ISSUES_UPSTREAM`, `AGENT_UPSTREAM`, `WEBHOOK_UPSTREAM`, `EVENTS_UPSTREAM`,
# `STATIC_UPSTREAM`, or `PASSKEYS_UPSTREAM`) runs the gate once. Every leg runs
# against a throwaway database, so the local `curved` database rows are never
# touched: Postgres is started without applying migrations to it
# (`db.sh --no-migrate`), because the orchestrator migrates the throwaway
# database itself and captures its safety digests of the database before any
# schema write. The CLI legs drive the Rust binary; the orchestrator itself
# stays on Node for now.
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
    printf 'acceptance: Docker must be able to run %s for the mixed stack\n' "$CADDY_IMAGE" >&2
    exit 1
  fi
fi

bash scripts/db.sh --no-migrate

# --help and -h only print the orchestrator's usage; run it once and stop so
# the extra directions cannot turn a help request into a gate run.
for arg in "$@"; do
  case "$arg" in
    --help|-h) exec node scripts/acceptance.mjs "$@" ;;
  esac
done

# The default invocation proves the checked-in matcher directions (Rust owns
# every native slice, the webhook, events, static, and passkeys included) plus
# each reverted one. Any explicit selection picks a single direction, so the
# extra runs are skipped.
explicit_direction=0
for arg in "$@"; do
  case "$arg" in
    --reads-node|--session-node|--writes-node|--issues-node|--agent-node|--webhook-node|--events-node|--static-node|--passkeys-node) explicit_direction=1 ;;
  esac
done
if [ -n "${READS_UPSTREAM:-}" ] || [ -n "${SESSION_UPSTREAM:-}" ] \
  || [ -n "${WRITES_UPSTREAM:-}" ] || [ -n "${ISSUES_UPSTREAM:-}" ] \
  || [ -n "${AGENT_UPSTREAM:-}" ] || [ -n "${WEBHOOK_UPSTREAM:-}" ] \
  || [ -n "${EVENTS_UPSTREAM:-}" ] || [ -n "${STATIC_UPSTREAM:-}" ] \
  || [ -n "${PASSKEYS_UPSTREAM:-}" ]; then
  explicit_direction=1
fi

node scripts/acceptance.mjs "$@"

if [ "$explicit_direction" -eq 0 ]; then
  printf 'acceptance: re-running the gate with --session-node --skip-browser (session matcher reverted, reads, writes, issues, agent, webhook, events, static, and passkeys native)\n'
  node scripts/acceptance.mjs --session-node --skip-browser
  printf 'acceptance: re-running the gate with --writes-node --skip-browser (writes matcher reverted, reads, session, issues, agent, webhook, events, static, and passkeys native)\n'
  node scripts/acceptance.mjs --writes-node --skip-browser
  printf 'acceptance: re-running the gate with --issues-node --skip-browser (issues matcher reverted, reads, session, writes, agent, webhook, events, static, and passkeys native)\n'
  node scripts/acceptance.mjs --issues-node --skip-browser
  printf 'acceptance: re-running the gate with --agent-node --skip-browser (agent matcher reverted, reads, session, writes, issues, webhook, events, static, and passkeys native)\n'
  node scripts/acceptance.mjs --agent-node --skip-browser
  printf 'acceptance: re-running the gate with --webhook-node --skip-browser (webhook matcher reverted, reads, session, writes, issues, agent, events, static, and passkeys native)\n'
  node scripts/acceptance.mjs --webhook-node --skip-browser
  printf 'acceptance: re-running the gate with --events-node --skip-browser (events matcher reverted, reads, session, writes, issues, agent, webhook, static, and passkeys native)\n'
  node scripts/acceptance.mjs --events-node --skip-browser
  printf 'acceptance: re-running the gate with --static-node --skip-browser (static matcher reverted, reads, session, writes, issues, agent, webhook, events, and passkeys native)\n'
  node scripts/acceptance.mjs --static-node --skip-browser
  printf 'acceptance: re-running the gate with --passkeys-node --skip-browser (passkey matcher reverted, reads, session, writes, issues, agent, webhook, events, and static native)\n'
  node scripts/acceptance.mjs --passkeys-node --skip-browser
  printf 'acceptance: re-running the gate with --reads-node --skip-browser (reads matcher reverted, session, writes, issues, agent, webhook, events, static, and passkeys native)\n'
  node scripts/acceptance.mjs --reads-node --skip-browser
fi
