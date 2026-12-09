#!/usr/bin/env bash
# Production compose stack gate: build the app image through deploy/, boot the
# full stack (Postgres, the Node app, the Rust app-rs service beside it, Caddy)
# as an isolated compose project, and assert the deployment contract end to end
# over TLS. Migrations run once through `/curved migrate` before either app
# starts, and route ownership (the read paths, POST/DELETE /api/session, the
# project/feature writes, the issue create/patch/label/unblock writes, the B5
# agent flow, the B7 GitHub webhook, the B8 server-sent events, the B9 SPA
# shell and static assets, and the B10 passkey routes) is read from the two
# services' request logs, with webhook and event-stream upstream flip/recreate
# round trips. The gate then
# takes a nightly backup set through deploy/backup.sh and restores it through
# deploy/restore.sh (Postgres into a drill database, Caddy in place).
# The stack and its volumes are always removed; the smoke image is removed
# unless `--keep` is given.
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

COMPOSE_FILE="deploy/docker-compose.yml"
SMOKE_IMAGE="curved:compose-smoke"
PROJECT_NAME="curved-compose-smoke-$$"
DOMAIN="localhost"

POSTGRES_USER="smoke"
POSTGRES_DB="smoke"

TMP_DIR=""
ENV_FILE=""
CA_FILE=""
SSE_FILE=""
SSE_PID=""
keep=0

usage() {
  cat <<'EOF'
Usage: bash scripts/compose-smoke.sh [--keep]

Builds the app image from the repository root, boots deploy/docker-compose.yml
as a throwaway compose project with a random UI token, random Postgres and
webhook secrets, and free host ports, then verifies the stack through Caddy
over TLS: the HTTP to HTTPS redirect, the SPA shell and its static ownership,
compression of the JS bundle, the HSTS toggle, the token boundary, the Secure
session cookie, the issue lifecycle, SSE frames, the GitHub webhook route and
its exact-path ownership flip, the event-stream matcher and its ownership flip,
the published ports, and the backup and restore path (a nightly set taken with
deploy/backup.sh, verified, restored into a drill Postgres database, and
restored in place for Caddy).

  --keep     Keep the built smoke image (tag: curved:compose-smoke). The
             stack and its volumes are still removed.
  -h, --help Show this message.

The development stack is never touched.
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --keep)
      keep=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'compose-smoke: unknown argument %s\n\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

fail() {
  printf 'compose-smoke: FAIL %s\n' "$1" >&2
  exit 1
}

cleanup() {
  local status=$?
  if [ -n "$SSE_PID" ]; then
    kill "$SSE_PID" >/dev/null 2>&1 || true
    wait "$SSE_PID" >/dev/null 2>&1 || true
  fi
  if [ -n "$ENV_FILE" ] && [ -f "$COMPOSE_FILE" ]; then
    docker compose -p "$PROJECT_NAME" --env-file "$ENV_FILE" -f "$COMPOSE_FILE" \
      down -v --remove-orphans >/dev/null 2>&1 || true
  fi
  if [ "$keep" -eq 0 ]; then
    docker image rm -f "$SMOKE_IMAGE" >/dev/null 2>&1 || true
  fi
  if [ -n "$TMP_DIR" ]; then
    rm -rf "$TMP_DIR"
  fi
  return "$status"
}
trap cleanup EXIT

if ! command -v docker >/dev/null 2>&1; then
  fail "docker is required"
fi
if ! docker compose version >/dev/null 2>&1; then
  fail "docker compose v2 is required"
fi
if ! command -v curl >/dev/null 2>&1; then
  fail "curl is required"
fi
if ! command -v python3 >/dev/null 2>&1; then
  fail "python3 is required to pick free ports and generate secrets"
fi
if ! command -v tar >/dev/null 2>&1; then
  fail "tar is required to inspect the backup archives"
fi
if ! command -v sha256sum >/dev/null 2>&1; then
  fail "sha256sum is required to verify the backup set"
fi
if [ ! -f "$COMPOSE_FILE" ]; then
  fail "$COMPOSE_FILE is missing"
fi
if [ ! -x deploy/backup.sh ] || [ ! -x deploy/restore.sh ]; then
  fail "deploy/backup.sh and deploy/restore.sh must exist and be executable"
fi

TMP_DIR="$(mktemp -d)"
ENV_FILE="$TMP_DIR/compose.env"
CA_FILE="$TMP_DIR/root.crt"
SSE_FILE="$TMP_DIR/sse.txt"
umask 077

# Three free high ports, held open until the stack binds them.
if ! ports="$(python3 -c 'import socket
sockets = []
for _ in range(3):
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sockets.append(sock)
print(" ".join(str(sock.getsockname()[1]) for sock in sockets))')"; then
  fail "could not pick free host ports"
fi
read -r DB_PORT HTTP_PORT HTTPS_PORT <<< "$ports"

secret() {
  python3 -c 'import secrets
print(secrets.token_hex(24))'
}
POSTGRES_PASSWORD="$(secret)" || fail "failed to generate the Postgres password"
UI_TOKEN="$(secret)" || fail "failed to generate the UI token"
WEBHOOK_SECRET="$(secret)" || fail "failed to generate the webhook secret"

# Reads are a route-table slice, not a build: READS_UPSTREAM names the app that
# serves the GET read paths in deploy/routes.caddy. The default is the Rust
# service; `READS_UPSTREAM=app:4747 scripts/compose-smoke.sh` proves the
# rollback direction with the same assertions.
READS_UPSTREAM="${READS_UPSTREAM:-app-rs:4747}"
case "$READS_UPSTREAM" in
  app|app:*) READS_OWNER="app"; READS_OTHER="app-rs" ;;
  app-rs|app-rs:*) READS_OWNER="app-rs"; READS_OTHER="app" ;;
  *) fail "READS_UPSTREAM=${READS_UPSTREAM} names neither app nor app-rs" ;;
esac

# Session create/logout is a second route-table slice: SESSION_UPSTREAM names
# the app that serves POST and DELETE /api/session. It defaults to the Rust
# service and reverts independently of READS_UPSTREAM.
SESSION_UPSTREAM="${SESSION_UPSTREAM:-app-rs:4747}"
case "$SESSION_UPSTREAM" in
  app|app:*) SESSION_OWNER="app"; SESSION_OTHER="app-rs" ;;
  app-rs|app-rs:*) SESSION_OWNER="app-rs"; SESSION_OTHER="app" ;;
  *) fail "SESSION_UPSTREAM=${SESSION_UPSTREAM} names neither app nor app-rs" ;;
esac

# Project and feature writes are a third route-table slice: WRITES_UPSTREAM
# names the app that serves POST, PATCH, and DELETE on /api/projects and
# /api/projects/*. It defaults to the Rust service and reverts independently of
# the read and session routes.
WRITES_UPSTREAM="${WRITES_UPSTREAM:-app-rs:4747}"
case "$WRITES_UPSTREAM" in
  app|app:*) WRITES_OWNER="app"; WRITES_OTHER="app-rs" ;;
  app-rs|app-rs:*) WRITES_OWNER="app-rs"; WRITES_OTHER="app" ;;
  *) fail "WRITES_UPSTREAM=${WRITES_UPSTREAM} names neither app nor app-rs" ;;
esac

# Issue writes are a fourth route-table slice: ISSUES_UPSTREAM names the app
# that serves POST /api/issues, PATCH /api/issues/*, and POST
# /api/issues/*/labels and /api/issues/*/unblock. It defaults to the Rust
# service and reverts independently of the other three slices; the remaining
# issue actions stay with the Node fallback.
ISSUES_UPSTREAM="${ISSUES_UPSTREAM:-app-rs:4747}"
case "$ISSUES_UPSTREAM" in
  app|app:*) ISSUES_OWNER="app"; ISSUES_OTHER="app-rs" ;;
  app-rs|app-rs:*) ISSUES_OWNER="app-rs"; ISSUES_OTHER="app" ;;
  *) fail "ISSUES_UPSTREAM=${ISSUES_UPSTREAM} names neither app nor app-rs" ;;
esac

# The B5 agent flow is a fifth route-table slice: AGENT_UPSTREAM names the app
# that serves POST on /api/issues/*/transition, /comments, /relations, /block,
# and /release, DELETE on /api/issues/*/relations/*, and POST on
# /api/claims/next. It defaults to the Rust service and reverts independently
# of the other four slices; issue create/patch/labels/unblock stay on
# ISSUES_UPSTREAM, and reads plus the fallback keep their owners.
AGENT_UPSTREAM="${AGENT_UPSTREAM:-app-rs:4747}"
case "$AGENT_UPSTREAM" in
  app|app:*) AGENT_OWNER="app"; AGENT_OTHER="app-rs" ;;
  app-rs|app-rs:*) AGENT_OWNER="app-rs"; AGENT_OTHER="app" ;;
  *) fail "AGENT_UPSTREAM=${AGENT_UPSTREAM} names neither app nor app-rs" ;;
esac

# The B7 GitHub webhook is a sixth route-table slice: WEBHOOK_UPSTREAM names
# the app that serves POST on exactly /webhooks/github. It defaults to the Rust
# service; every other method on that path and the trailing-slash form stay on
# the Node fallback. The gate flips this one at runtime (see the webhook
# ownership leg) to prove both directions with the same stack.
WEBHOOK_UPSTREAM="${WEBHOOK_UPSTREAM:-app-rs:4747}"
case "$WEBHOOK_UPSTREAM" in
  app|app:*) WEBHOOK_OWNER="app"; WEBHOOK_OTHER="app-rs" ;;
  app-rs|app-rs:*) WEBHOOK_OWNER="app-rs"; WEBHOOK_OTHER="app" ;;
  *) fail "WEBHOOK_UPSTREAM=${WEBHOOK_UPSTREAM} names neither app nor app-rs" ;;
esac
WEBHOOK_FLIP_UPSTREAM="$WEBHOOK_OTHER:4747"

# The B8 server-sent events endpoint is a seventh route-table slice:
# EVENTS_UPSTREAM names the app that serves GET on exactly /api/events. It
# defaults to the Rust service; every other method on that path and the
# trailing-slash form stay on the Node fallback. The SSE leg below streams from
# this owner through Caddy, and the ownership leg flips this slice at runtime
# to prove both directions with the same stack.
EVENTS_UPSTREAM="${EVENTS_UPSTREAM:-app-rs:4747}"
case "$EVENTS_UPSTREAM" in
  app|app:*) EVENTS_OWNER="app"; EVENTS_OTHER="app-rs" ;;
  app-rs|app-rs:*) EVENTS_OWNER="app-rs"; EVENTS_OTHER="app" ;;
  *) fail "EVENTS_UPSTREAM=${EVENTS_UPSTREAM} names neither app nor app-rs" ;;
esac
EVENTS_FLIP_UPSTREAM="$EVENTS_OTHER:4747"

# The B9 static slice is another route-table switch: STATIC_UPSTREAM names the
# app that serves the SPA shell and assets, i.e. every GET and HEAD outside
# /api, /api/*, and the exact /webhooks/github path. It defaults to the Rust
# service; the shell request above proves the configured direction from the two
# request logs.
STATIC_UPSTREAM="${STATIC_UPSTREAM:-app-rs:4747}"
case "$STATIC_UPSTREAM" in
  app|app:*) STATIC_OWNER="app"; STATIC_OTHER="app-rs" ;;
  app-rs|app-rs:*) STATIC_OWNER="app-rs"; STATIC_OTHER="app" ;;
  *) fail "STATIC_UPSTREAM=${STATIC_UPSTREAM} names neither app nor app-rs" ;;
esac

# The B10 passkey slice is a route-table switch: PASSKEYS_UPSTREAM names the app
# that serves every method on /api/passkeys and /api/passkeys/* plus
# /api/session/passkey and /api/session/passkey/*. It defaults to the Rust
# service; the probes below produce one completed line per shape so the
# ownership block can prove the configured direction.
PASSKEYS_UPSTREAM="${PASSKEYS_UPSTREAM:-app-rs:4747}"
case "$PASSKEYS_UPSTREAM" in
  app|app:*) PASSKEYS_OWNER="app"; PASSKEYS_OTHER="app-rs" ;;
  app-rs|app-rs:*) PASSKEYS_OWNER="app-rs"; PASSKEYS_OTHER="app" ;;
  *) fail "PASSKEYS_UPSTREAM=${PASSKEYS_UPSTREAM} names neither app nor app-rs" ;;
esac

cat > "$ENV_FILE" <<EOF
POSTGRES_USER=$POSTGRES_USER
POSTGRES_PASSWORD=$POSTGRES_PASSWORD
POSTGRES_DB=$POSTGRES_DB
CURVED_UI_TOKEN=$UI_TOKEN
GITHUB_WEBHOOK_SECRET=$WEBHOOK_SECRET
CURVED_DOMAIN=$DOMAIN
ACME_EMAIL=
CURVED_HSTS_MAX_AGE=
COOKIE_SECURE=1
CURVED_DB_PORT=$DB_PORT
CURVED_HTTP_PORT=$HTTP_PORT
CURVED_HTTPS_PORT=$HTTPS_PORT
CURVED_IMAGE=$SMOKE_IMAGE
READS_UPSTREAM=$READS_UPSTREAM
SESSION_UPSTREAM=$SESSION_UPSTREAM
WRITES_UPSTREAM=$WRITES_UPSTREAM
ISSUES_UPSTREAM=$ISSUES_UPSTREAM
AGENT_UPSTREAM=$AGENT_UPSTREAM
WEBHOOK_UPSTREAM=$WEBHOOK_UPSTREAM
EVENTS_UPSTREAM=$EVENTS_UPSTREAM
STATIC_UPSTREAM=$STATIC_UPSTREAM
PASSKEYS_UPSTREAM=$PASSKEYS_UPSTREAM
EOF
chmod 600 "$ENV_FILE"

COMPOSE=(docker compose -p "$PROJECT_NAME" --env-file "$ENV_FILE" -f "$COMPOSE_FILE")

base_url="https://$DOMAIN:$HTTPS_PORT"

tls_curl() {
  curl -sS --max-time 30 --cacert "$CA_FILE" \
    --resolve "$DOMAIN:$HTTPS_PORT:127.0.0.1" "$@"
}

tls_status() {
  curl -sS --max-time 30 --cacert "$CA_FILE" \
    --resolve "$DOMAIN:$HTTPS_PORT:127.0.0.1" \
    -o /dev/null -w '%{http_code}' "$@"
}

printf 'compose-smoke: starting %s (db %s, http %s, https %s)\n' \
  "$PROJECT_NAME" "$DB_PORT" "$HTTP_PORT" "$HTTPS_PORT"
if ! "${COMPOSE[@]}" build app; then
  fail "could not build $SMOKE_IMAGE"
fi
printf 'compose-smoke: starting db\n'
if ! "${COMPOSE[@]}" up -d --wait --wait-timeout 300 db; then
  fail "db did not report healthy"
fi
# `serve` never migrates, and neither app should start against an unmigrated
# schema, so apply the schema once through the image's Rust runner.
printf 'compose-smoke: applying migrations with /curved migrate\n'
if ! migrate_output="$("${COMPOSE[@]}" run --rm --no-deps -T app /curved migrate 2>&1)"; then
  printf '%s\n' "$migrate_output" >&2
  fail "/curved migrate failed"
fi
printf 'compose-smoke: PASS migrations applied through /curved migrate\n'
if ! "${COMPOSE[@]}" up -d --wait; then
  printf 'compose-smoke: stack did not report healthy; recent logs follow\n' >&2
  "${COMPOSE[@]}" logs --tail=100 >&2 || true
  fail "docker compose up did not report a healthy stack"
fi
printf 'compose-smoke: PASS stack is up and healthy\n'

for service in app app-rs; do
  cid="$("${COMPOSE[@]}" ps -q "$service" 2>/dev/null || true)"
  [ -n "$cid" ] || fail "$service has no container"
  health="$(docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{end}}' \
    "$cid" 2>/dev/null || true)"
  [ "$health" = "healthy" ] || fail "$service health is '${health:-unknown}' (expected healthy)"
done
printf 'compose-smoke: PASS app and app-rs are healthy\n'

# Caddy's internal CA only exists after it provisions the localhost site, so
# poke the TLS listener until the root certificate shows up in /data.
ca_ready=0
for _ in $(seq 1 30); do
  if "${COMPOSE[@]}" exec -T caddy test -f /data/caddy/pki/authorities/local/root.crt >/dev/null 2>&1; then
    if "${COMPOSE[@]}" exec -T caddy cat /data/caddy/pki/authorities/local/root.crt > "$CA_FILE" 2>/dev/null; then
      ca_ready=1
      break
    fi
  fi
  curl -sk -o /dev/null --max-time 5 \
    --resolve "$DOMAIN:$HTTPS_PORT:127.0.0.1" "$base_url/" || true
  sleep 1
done
if [ "$ca_ready" -ne 1 ]; then
  fail "could not read the Caddy internal root CA"
fi
printf 'compose-smoke: PASS Caddy internal root CA extracted\n'

status="$(tls_status "$base_url/" || true)"
[ "$status" = "200" ] || fail "GET / returned ${status:-nothing} (expected 200)"
body="$(tls_curl "$base_url/" || true)"
if ! printf '%s' "$body" | grep -q 'id="root"'; then
  fail "GET / body is missing the SPA root element (id=\"root\")"
fi
printf 'compose-smoke: PASS SPA shell served through Caddy at %s/\n' "$base_url"

redirect="$(curl -s --max-time 30 -o /dev/null -w '%{http_code} %{redirect_url}' \
  -H 'Host: localhost' "http://127.0.0.1:$HTTP_PORT/" || true)"
redirect_code="${redirect%% *}"
redirect_url="${redirect#* }"
case "$redirect_code" in
  3??) ;;
  *) fail "GET http://127.0.0.1:$HTTP_PORT/ returned ${redirect_code:-nothing} (expected a 3xx redirect)" ;;
esac
case "$redirect_url" in
  https://*) ;;
  *) fail "HTTP redirect points at '${redirect_url}' (expected an https:// URL)" ;;
esac
printf 'compose-smoke: PASS HTTP redirects to HTTPS with %s\n' "$redirect_code"

hsts_headers="$TMP_DIR/hsts.headers"
tls_curl -D "$hsts_headers" -o /dev/null "$base_url/" || true
if tr -d '\r' < "$hsts_headers" | grep -qi '^strict-transport-security:'; then
  fail "GET / sent Strict-Transport-Security while CURVED_HSTS_MAX_AGE is empty"
fi
printf 'compose-smoke: PASS no Strict-Transport-Security header while CURVED_HSTS_MAX_AGE is empty\n'

# The shell is small enough that Caddy may not compress it; the JS bundle it
# references is what proves the encoder is active.
tls_curl -D "$TMP_DIR/shell.headers" -o "$TMP_DIR/shell.html" \
  -H 'Accept-Encoding: gzip' "$base_url/" || true
shell_encoding="$(tr -d '\r' < "$TMP_DIR/shell.headers" | grep -i '^content-encoding:' \
  | sed 's/^[^:]*:[[:space:]]*//' | head -n 1 || true)"
case "$shell_encoding" in
  ""|identity) shell_body="$(cat "$TMP_DIR/shell.html")" ;;
  gzip) shell_body="$(gzip -dc "$TMP_DIR/shell.html" 2>/dev/null || true)" ;;
  *) fail "GET / used unsupported content-encoding '${shell_encoding}'" ;;
esac
asset_path="$(printf '%s' "$shell_body" | grep -o '/assets/[^"]*\.js' | head -n 1 || true)"
[ -n "$asset_path" ] \
  || fail "GET / did not reference an /assets/...js bundle to test compression"

asset_headers="$TMP_DIR/asset.headers"
status="$(tls_curl -D "$asset_headers" -o /dev/null -w '%{http_code}' \
  -H 'Accept-Encoding: gzip' "$base_url$asset_path" || true)"
[ "$status" = "200" ] || fail "GET $asset_path returned ${status:-nothing} (expected 200)"
asset_encoding="$(tr -d '\r' < "$asset_headers" | grep -i '^content-encoding:' \
  | sed 's/^[^:]*:[[:space:]]*//' | head -n 1 || true)"
case "$asset_encoding" in
  gzip|zstd) ;;
  *) fail "GET $asset_path content-encoding is '${asset_encoding:-none}' (expected gzip or zstd)" ;;
esac
printf 'compose-smoke: PASS Caddy compresses %s with %s\n' "$asset_path" "$asset_encoding"

status="$(tls_status "$base_url/api/projects" || true)"
[ "$status" = "401" ] || fail "unauthenticated GET /api/projects returned ${status:-nothing} (expected 401)"
printf 'compose-smoke: PASS unauthenticated GET /api/projects is 401\n'

session_headers="$TMP_DIR/session.headers"
status="$(curl -sS --max-time 30 --cacert "$CA_FILE" \
  --resolve "$DOMAIN:$HTTPS_PORT:127.0.0.1" \
  -D "$session_headers" -o "$TMP_DIR/session.json" -w '%{http_code}' \
  -H 'content-type: application/json' \
  --data-binary "{\"token\":\"$UI_TOKEN\"}" \
  "$base_url/api/session" || true)"
[ "$status" = "200" ] || fail "POST /api/session returned ${status:-nothing} (expected 200)"
set_cookie="$(tr -d '\r' < "$session_headers" | grep -i '^set-cookie:' \
  | sed 's/^[^:]*:[[:space:]]*//' | head -n 1 || true)"
[ -n "$set_cookie" ] || fail "POST /api/session returned no Set-Cookie header"
case "$set_cookie" in
  *curved_session=*) ;;
  *) fail "session cookie does not set the curved_session name: $set_cookie" ;;
esac
printf '%s' "$set_cookie" | grep -q 'HttpOnly' || fail "session cookie is missing HttpOnly: $set_cookie"
printf '%s' "$set_cookie" | grep -q 'SameSite=Lax' || fail "session cookie is missing SameSite=Lax: $set_cookie"
printf '%s' "$set_cookie" | grep -q 'Secure' || fail "session cookie is missing Secure (COOKIE_SECURE=1): $set_cookie"
cookie_pair="${set_cookie%%;*}"
printf 'compose-smoke: PASS POST /api/session issued a Secure HttpOnly SameSite=Lax cookie\n'

status="$(tls_status -H "Cookie: $cookie_pair" "$base_url/api/projects" || true)"
[ "$status" = "200" ] || fail "session-authenticated GET /api/projects returned ${status:-nothing} (expected 200)"
body="$(tls_curl -H "Cookie: $cookie_pair" "$base_url/api/projects" || true)"
if ! printf '%s' "$body" | grep -q '"projects"'; then
  fail "GET /api/projects body is missing the projects payload"
fi
printf 'compose-smoke: PASS session cookie authenticates GET /api/projects\n'

# Passkeys are the B10 route-table slice. One completed request per shape (the
# public availability read, the authenticated listing and registration, the
# registration options, deletion, login options, and login completion) gives
# the ownership block below a log line to attribute. Except for the public
# availability read and login options, the probes are unauthenticated so they
# are rejected before any challenge or credential state exists. Login options
# is a 400 because the fresh database has no credential for this RP ID.
status="$(tls_status "$base_url/api/passkeys/available" || true)"
[ "$status" = "200" ] || fail "GET /api/passkeys/available returned ${status:-nothing} (expected 200)"

status="$(tls_status "$base_url/api/passkeys" || true)"
[ "$status" = "401" ] || fail "unauthenticated GET /api/passkeys returned ${status:-nothing} (expected 401)"

status="$(tls_status -X POST -H 'content-type: application/json' \
  --data-binary '{}' "$base_url/api/passkeys/options" || true)"
[ "$status" = "401" ] || fail "unauthenticated POST /api/passkeys/options returned ${status:-nothing} (expected 401)"

status="$(tls_status -X POST -H 'content-type: application/json' \
  --data-binary '{}' "$base_url/api/passkeys" || true)"
[ "$status" = "401" ] || fail "unauthenticated POST /api/passkeys returned ${status:-nothing} (expected 401)"

status="$(tls_status -X DELETE "$base_url/api/passkeys/smoke-missing" || true)"
[ "$status" = "401" ] || fail "unauthenticated DELETE /api/passkeys/smoke-missing returned ${status:-nothing} (expected 401)"

status="$(tls_status -X POST -H 'content-type: application/json' \
  --data-binary '{}' "$base_url/api/session/passkey/options" || true)"
[ "$status" = "400" ] || fail "POST /api/session/passkey/options returned ${status:-nothing} (expected 400 with no registered passkey)"

status="$(tls_status -X POST -H 'content-type: application/json' \
  --data-binary '{"challengeId":"compose-smoke-missing","response":{}}' \
  "$base_url/api/session/passkey" || true)"
[ "$status" = "401" ] || fail "POST /api/session/passkey returned ${status:-nothing} (expected 401 for a missing challenge)"
printf 'compose-smoke: PASS passkey availability, listing, options, completion, and deletion probes through Caddy\n'

status="$(tls_curl -o "$TMP_DIR/project.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"key":"SMK","name":"Smoke"}' \
  "$base_url/api/projects" || true)"
[ "$status" = "201" ] || fail "POST /api/projects returned ${status:-nothing} (expected 201)"
printf 'compose-smoke: PASS created project SMK\n'

status="$(tls_curl -o "$TMP_DIR/issue.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"project":"SMK","title":"Through Caddy","status":"todo"}' \
  "$base_url/api/issues" || true)"
[ "$status" = "201" ] || fail "POST /api/issues returned ${status:-nothing} (expected 201)"
body="$(cat "$TMP_DIR/issue.json")"
if ! printf '%s' "$body" | grep -q 'SMK-1'; then
  fail "POST /api/issues did not create SMK-1: $body"
fi
printf 'compose-smoke: PASS created issue SMK-1 through Caddy\n'

# Issue writes are the fourth route-table slice. PATCH and label replacement
# each get one real request so the ownership block below can prove the lines
# land in ISSUES_UPSTREAM's app and never the other.
status="$(tls_curl -o "$TMP_DIR/issue-patch.json" -w '%{http_code}' -X PATCH \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"title":"Through Caddy (patched)"}' \
  "$base_url/api/issues/SMK-1" || true)"
[ "$status" = "200" ] || fail "PATCH /api/issues/SMK-1 returned ${status:-nothing} (expected 200)"

status="$(tls_curl -o "$TMP_DIR/issue-labels.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"labels":["smoke"]}' \
  "$base_url/api/issues/SMK-1/labels" || true)"
[ "$status" = "200" ] || fail "POST /api/issues/SMK-1/labels returned ${status:-nothing} (expected 200)"
printf 'compose-smoke: PASS patched SMK-1 and set its labels through Caddy\n'

# Project and feature writes are the third route-table slice. A throwaway
# project carries one real request per @writes family - create, edit, feature
# create, feature move, and delete - so the ownership block below can prove the
# lines land in WRITES_UPSTREAM's app and never the other.
status="$(tls_curl -o "$TMP_DIR/write-project.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"key":"WRK","name":"Writes"}' \
  "$base_url/api/projects" || true)"
[ "$status" = "201" ] || fail "POST /api/projects WRK returned ${status:-nothing} (expected 201)"

status="$(tls_curl -o "$TMP_DIR/write-project-patch.json" -w '%{http_code}' -X PATCH \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"summary":"Smoke summary","status":"planned"}' \
  "$base_url/api/projects/WRK" || true)"
[ "$status" = "200" ] || fail "PATCH /api/projects/WRK returned ${status:-nothing} (expected 200)"

status="$(tls_curl -o "$TMP_DIR/write-feature.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"title":"Smoke feature"}' \
  "$base_url/api/projects/WRK/features" || true)"
[ "$status" = "201" ] || fail "POST /api/projects/WRK/features returned ${status:-nothing} (expected 201)"

status="$(tls_curl -o "$TMP_DIR/write-feature-patch.json" -w '%{http_code}' -X PATCH \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"status":"in_progress"}' \
  "$base_url/api/projects/WRK/features/1" || true)"
[ "$status" = "200" ] || fail "PATCH /api/projects/WRK/features/1 returned ${status:-nothing} (expected 200)"

status="$(tls_curl -o "$TMP_DIR/write-project-delete.json" -w '%{http_code}' -X DELETE \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"confirmKey":"WRK"}' \
  "$base_url/api/projects/WRK" || true)"
[ "$status" = "204" ] || fail "DELETE /api/projects/WRK returned ${status:-nothing} (expected 204)"
printf 'compose-smoke: PASS project/feature writes (create, edit, feature create/move, delete) through Caddy\n'

body="$(tls_curl -H "Cookie: $cookie_pair" "$base_url/api/ready?project=SMK" || true)"
if ! printf '%s' "$body" | grep -q 'SMK-1'; then
  fail "GET /api/ready?project=SMK does not list SMK-1: $body"
fi
printf 'compose-smoke: PASS GET /api/ready?project=SMK includes SMK-1\n'

body="$(tls_curl -H "Cookie: $cookie_pair" "$base_url/api/issues/SMK-1" || true)"
if ! printf '%s' "$body" | grep -q 'SMK-1'; then
  fail "GET /api/issues/SMK-1 is missing the issue timeline: $body"
fi
printf 'compose-smoke: PASS GET /api/issues/SMK-1 returns the timeline\n'

issues_body="$(tls_curl -H "Cookie: $cookie_pair" "$base_url/api/issues?project=SMK" || true)"
if ! printf '%s' "$issues_body" | grep -q 'SMK-1'; then
  fail "GET /api/issues?project=SMK does not list SMK-1: $issues_body"
fi
printf 'compose-smoke: PASS GET /api/issues?project=SMK lists SMK-1\n'

project_id="$(printf '%s' "$issues_body" | python3 -c 'import json, sys
payload = json.load(sys.stdin)
issues = payload.get("issues") or []
if not issues:
    raise SystemExit("no issues in list response")
print(issues[0]["projectId"])' 2>/dev/null || true)"
case "$project_id" in
  ''|*[!0-9]*) fail "could not read the project id from GET /api/issues: $issues_body" ;;
esac

# The B5 agent flow is the fifth route-table slice. One real request per
# @agent_flow shape goes through Caddy before the SSE leg: a transition on
# SMK-1, a relation add/remove against a backlog peer, and the comment that
# drives the stream below. Block, release, and claim-next need an agent
# credential the smoke does not mint, so their human-authenticated probes (403)
# prove the same lane ownership without mutating anything. The issue create for
# the peer stays on ISSUES_UPSTREAM; only the action under it enters this slice.
status="$(tls_curl -o "$TMP_DIR/agent-transition.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"to":"in_progress"}' \
  "$base_url/api/issues/SMK-1/transition" || true)"
[ "$status" = "200" ] || fail "POST /api/issues/SMK-1/transition returned ${status:-nothing} (expected 200)"

status="$(tls_curl -o "$TMP_DIR/agent-peer.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"project":"SMK","title":"Agent flow peer","status":"backlog"}' \
  "$base_url/api/issues" || true)"
[ "$status" = "201" ] || fail "POST /api/issues agent-flow peer returned ${status:-nothing} (expected 201)"

status="$(tls_curl -o "$TMP_DIR/agent-relation-add.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"blocking":"SMK-2"}' \
  "$base_url/api/issues/SMK-1/relations" || true)"
[ "$status" = "200" ] || fail "POST /api/issues/SMK-1/relations returned ${status:-nothing} (expected 200)"

status="$(tls_curl -o "$TMP_DIR/agent-relation-remove.json" -w '%{http_code}' -X DELETE \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  "$base_url/api/issues/SMK-1/relations/SMK-2" || true)"
[ "$status" = "200" ] || fail "DELETE /api/issues/SMK-1/relations/SMK-2 returned ${status:-nothing} (expected 200)"

status="$(tls_status -X POST -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"reason":"ownership probe"}' \
  "$base_url/api/issues/SMK-1/block" || true)"
[ "$status" = "403" ] || fail "POST /api/issues/SMK-1/block (human) returned ${status:-nothing} (expected 403)"

status="$(tls_status -X POST -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{}' "$base_url/api/issues/SMK-1/release" || true)"
[ "$status" = "403" ] || fail "POST /api/issues/SMK-1/release (human) returned ${status:-nothing} (expected 403)"

status="$(tls_status -X POST -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{}' "$base_url/api/claims/next" || true)"
[ "$status" = "403" ] || fail "POST /api/claims/next (human) returned ${status:-nothing} (expected 403)"
printf 'compose-smoke: PASS agent transition, relations, and block/release/claim probes through Caddy\n'

# The event stream only accepts the session cookie; an unauthenticated GET on
# exactly /api/events is a completed 401 response, so the ownership block below
# can prove which app serves the slice from a request line. The open stream
# underneath never finishes, and Node logs only on response finish.
status="$(tls_status "$base_url/api/events" || true)"
[ "$status" = "401" ] || fail "unauthenticated GET /api/events returned ${status:-nothing} (expected 401)"
printf 'compose-smoke: PASS unauthenticated GET /api/events is 401 through Caddy\n'

printf 'compose-smoke: streaming /api/events while commenting on SMK-1\n'
curl -sN --max-time 60 --cacert "$CA_FILE" \
  --resolve "$DOMAIN:$HTTPS_PORT:127.0.0.1" \
  -H "Cookie: $cookie_pair" "$base_url/api/events" \
  > "$SSE_FILE" 2>"$TMP_DIR/sse.err" &
SSE_PID=$!

sse_ready=0
for _ in $(seq 1 20); do
  if grep -q '^event: ready' "$SSE_FILE" 2>/dev/null; then
    sse_ready=1
    break
  fi
  sleep 1
done
if [ "$sse_ready" -ne 1 ]; then
  printf 'compose-smoke: SSE stream tail follows\n' >&2
  tail -n 40 "$SSE_FILE" >&2 || true
  fail "SSE stream did not emit an event: ready frame"
fi

status="$(tls_curl -o "$TMP_DIR/comment.json" -w '%{http_code}' -X POST \
  -H "Cookie: $cookie_pair" -H 'content-type: application/json' \
  --data-binary '{"body":"Smoke comment through Caddy"}' \
  "$base_url/api/issues/SMK-1/comments" || true)"
[ "$status" = "201" ] || fail "POST /api/issues/SMK-1/comments returned ${status:-nothing} (expected 201)"

sse_changed=0
for _ in $(seq 1 5); do
  if grep -q '^event: issues_changed' "$SSE_FILE" 2>/dev/null \
    && grep -Fxq "data: $project_id" "$SSE_FILE" 2>/dev/null; then
    sse_changed=1
    break
  fi
  sleep 1
done
if [ "$sse_changed" -ne 1 ]; then
  printf 'compose-smoke: SSE stream tail follows\n' >&2
  tail -n 40 "$SSE_FILE" >&2 || true
  fail "SSE stream did not report issues_changed for project $project_id within 5s"
fi

if ! python3 - "$SSE_FILE" "$project_id" <<'PY'
import sys

raw = open(sys.argv[1], encoding="utf-8", errors="replace").read()
project = sys.argv[2]
frames = [frame for frame in raw.split("\n\n") if frame.strip()]

pairs = []
for frame in frames:
    event = None
    data = []
    for line in frame.splitlines():
        if line.startswith("event:"):
            event = line[len("event:"):].strip()
        elif line.startswith("data:"):
            data.append(line[len("data:"):].strip())
    pairs.append((event, "\n".join(data)))

if not any(event == "ready" for event, _ in pairs):
    raise SystemExit("missing ready frame")
if not any(event == "issues_changed" and data == project for event, data in pairs):
    raise SystemExit(f"missing issues_changed frame for project {project}")
PY
then
  fail "SSE frames do not pair ready with issues_changed($project_id)"
fi

kill "$SSE_PID" >/dev/null 2>&1 || true
wait "$SSE_PID" >/dev/null 2>&1 || true
SSE_PID=""
printf 'compose-smoke: PASS SSE delivered ready and issues_changed(%s) after a comment\n' "$project_id"

status="$(tls_status -X POST -H 'content-type: application/json' \
  --data-binary '{}' "$base_url/webhooks/github" || true)"
[ "$status" = "401" ] || fail "unsigned POST /webhooks/github returned ${status:-nothing} (expected 401)"
printf 'compose-smoke: PASS unsigned POST /webhooks/github is 401 through Caddy\n'

# The matcher is exact: the trailing-slash form is not the webhook route, so it
# falls through to Node, whose POST dispatch answers the constant route-404.
status="$(tls_status -X POST -H 'content-type: application/json' \
  --data-binary '{}' "$base_url/webhooks/github/" || true)"
[ "$status" = "404" ] || fail "POST /webhooks/github/ returned ${status:-nothing} (expected the Node route 404)"
printf 'compose-smoke: PASS POST /webhooks/github/ stays on the Node fallback (404)\n'

# The matcher is method-exact too: a GET on the webhook path falls through to
# Node, whose webhook branch answers route-404 before the secret check.
status="$(tls_status "$base_url/webhooks/github" || true)"
[ "$status" = "404" ] || fail "GET /webhooks/github returned ${status:-nothing} (expected the Node route 404)"
printf 'compose-smoke: PASS GET /webhooks/github stays on the Node fallback (404)\n'

# Both services log every served request as `<METHOD> <path> <status>` when
# CURVED_REQUEST_LOG=1, so the log lines prove which process owns a route: the
# read paths belong to `READS_UPSTREAM`'s app, POST and DELETE /api/session
# belong to SESSION_UPSTREAM's app, the project/feature writes belong to
# WRITES_UPSTREAM's app, the issue create/patch/label writes belong to
# ISSUES_UPSTREAM's app, the agent-flow issue actions and claim-next belong to
# AGENT_UPSTREAM's app, the exact webhook path belongs to WEBHOOK_UPSTREAM's
# app, the exact event-stream path belongs to EVENTS_UPSTREAM's app, the SPA
# shell belongs to STATIC_UPSTREAM's app, the passkey shapes belong to
# PASSKEYS_UPSTREAM's app, the trailing-slash webhook probe
# stays on app, and a direct request to the Rust service must show up only in
# app-rs.
printf 'compose-smoke: checking request ownership between app and app-rs\n'

# Prints the owning service's log tail and fails when `expected` is missing
# from it, then fails when the other service logged the same line.
assert_owner() {
  local owner="$1"
  local other="$2"
  local expected="$3"
  local logged=0
  for _ in $(seq 1 10); do
    if "${COMPOSE[@]}" logs --no-log-prefix "$owner" 2>/dev/null \
      | grep -Fq "$expected"; then
      logged=1
      break
    fi
    sleep 1
  done
  if [ "$logged" -ne 1 ]; then
    printf 'compose-smoke: %s log tail follows\n' "$owner" >&2
    "${COMPOSE[@]}" logs --tail=40 "$owner" >&2 || true
    fail "$owner did not log the request as '$expected'"
  fi
  if "${COMPOSE[@]}" logs --no-log-prefix "$other" 2>/dev/null \
    | grep -Fq "$expected"; then
    fail "$other logged '$expected', which $owner should own"
  fi
}

assert_read_owner() {
  assert_owner "$READS_OWNER" "$READS_OTHER" "$1"
}

assert_session_owner() {
  assert_owner "$SESSION_OWNER" "$SESSION_OTHER" "$1"
}

assert_writes_owner() {
  assert_owner "$WRITES_OWNER" "$WRITES_OTHER" "$1"
}

assert_issues_owner() {
  assert_owner "$ISSUES_OWNER" "$ISSUES_OTHER" "$1"
}

assert_agent_owner() {
  assert_owner "$AGENT_OWNER" "$AGENT_OTHER" "$1"
}

assert_webhook_owner() {
  assert_owner "$WEBHOOK_OWNER" "$WEBHOOK_OTHER" "$1"
}

assert_events_owner() {
  assert_owner "$EVENTS_OWNER" "$EVENTS_OTHER" "$1"
}

assert_static_owner() {
  assert_owner "$STATIC_OWNER" "$STATIC_OTHER" "$1"
}

assert_passkeys_owner() {
  assert_owner "$PASSKEYS_OWNER" "$PASSKEYS_OTHER" "$1"
}

# Counts a request line in one service's log. The webhook and event-stream flip
# legs use counts rather than presence: the same line already exists in the
# other service's log from the default-owner assertion, so only an increase can
# prove the new owner.
webhook_line_count() {
  local service="$1"
  local count
  count="$("${COMPOSE[@]}" logs --no-log-prefix "$service" 2>/dev/null \
    | grep -Fc 'POST /webhooks/github 401' || true)"
  printf '%s' "${count:-0}"
}

events_line_count() {
  local service="$1"
  local count
  count="$("${COMPOSE[@]}" logs --no-log-prefix "$service" 2>/dev/null \
    | grep -Fc 'GET /api/events 401' || true)"
  printf '%s' "${count:-0}"
}

# The shell and asset requests above are the B9 lines: only STATIC_UPSTREAM's
# app served them, and the other app never saw `GET / 200`.
assert_static_owner 'GET / 200'
printf 'compose-smoke: PASS GET / is served only by %s (STATIC_UPSTREAM)\n' \
  "$STATIC_OWNER"

# /api/me rather than /api/projects: app's own healthcheck polls /api/projects,
# so that line would appear in app's log even when reads are app-rs's. The
# bearer is the one credential both services share at B1.
status="$(tls_status -H "Authorization: Bearer $UI_TOKEN" "$base_url/api/me" || true)"
[ "$status" = "200" ] || fail "GET /api/me returned ${status:-nothing} (expected 200)"

# GET /api/projects/SMK is the project-detail shape; the /api/projects list is
# still avoided because the app healthcheck polls it. /api/ready and
# /api/issues/SMK-1 were already requested above, and both services drop the
# query string, so /api/ready?project=SMK logs as `/api/ready`.
status="$(tls_status -H "Cookie: $cookie_pair" "$base_url/api/projects/SMK" || true)"
[ "$status" = "200" ] || fail "GET /api/projects/SMK returned ${status:-nothing} (expected 200)"

assert_read_owner 'GET /api/me 200'
assert_read_owner 'GET /api/projects/SMK 200'
assert_read_owner 'GET /api/ready 200'
assert_read_owner 'GET /api/issues/SMK-1 200'
printf 'compose-smoke: PASS GET /api/me, /api/projects/SMK, /api/ready, and /api/issues/SMK-1 are served only by %s (READS_UPSTREAM)\n' \
  "$READS_OWNER"

# The POST at the session check above is the only session create; its log line
# proves the session matcher's owner in either direction.
assert_session_owner 'POST /api/session 200'
printf 'compose-smoke: PASS POST /api/session is served only by %s (SESSION_UPSTREAM)\n' \
  "$SESSION_OWNER"

# The B10 passkey probes above are one completed line per route shape: the
# public availability read, listing, registration options, registration
# completion, deletion, login options, and login completion. Each must appear
# in PASSKEYS_UPSTREAM's app and never the other.
assert_passkeys_owner 'GET /api/passkeys/available 200'
assert_passkeys_owner 'GET /api/passkeys 401'
assert_passkeys_owner 'POST /api/passkeys/options 401'
assert_passkeys_owner 'POST /api/passkeys 401'
assert_passkeys_owner 'DELETE /api/passkeys/smoke-missing 401'
assert_passkeys_owner 'POST /api/session/passkey/options 400'
assert_passkeys_owner 'POST /api/session/passkey 401'
printf 'compose-smoke: PASS passkey routes are served only by %s (PASSKEYS_UPSTREAM)\n' \
  "$PASSKEYS_OWNER"

# Every @writes family has one real request line from the project/feature write
# block above: project create and edit, feature create and move, project delete.
assert_writes_owner 'POST /api/projects 201'
assert_writes_owner 'PATCH /api/projects/WRK 200'
assert_writes_owner 'POST /api/projects/WRK/features 201'
assert_writes_owner 'PATCH /api/projects/WRK/features/1 200'
assert_writes_owner 'DELETE /api/projects/WRK 204'
printf 'compose-smoke: PASS project/feature writes are served only by %s (WRITES_UPSTREAM)\n' \
  "$WRITES_OWNER"

# The issue create at the SMK seed and the PATCH/label requests after it are one
# real line per @issue_create, @issue_patch, and @issue_actions family.
assert_issues_owner 'POST /api/issues 201'
assert_issues_owner 'PATCH /api/issues/SMK-1 200'
assert_issues_owner 'POST /api/issues/SMK-1/labels 200'
printf 'compose-smoke: PASS issue create/patch/labels are served only by %s (ISSUES_UPSTREAM)\n' \
  "$ISSUES_OWNER"

# The B5 agent flow has one real line per matcher shape: the transition and
# relation POSTs, the relation DELETE, the comment that drove the SSE leg, and
# the human-rejected block, release, and claim probes. Each line must appear in
# AGENT_UPSTREAM's app and never the other.
assert_agent_owner 'POST /api/issues/SMK-1/transition 200'
assert_agent_owner 'POST /api/issues/SMK-1/relations 200'
assert_agent_owner 'DELETE /api/issues/SMK-1/relations/SMK-2 200'
assert_agent_owner 'POST /api/issues/SMK-1/comments 201'
assert_agent_owner 'POST /api/issues/SMK-1/block 403'
assert_agent_owner 'POST /api/issues/SMK-1/release 403'
assert_agent_owner 'POST /api/claims/next 403'
printf 'compose-smoke: PASS agent-flow issue actions and claim-next are served only by %s (AGENT_UPSTREAM)\n' \
  "$AGENT_OWNER"

# The B7 webhook exact path belongs to WEBHOOK_UPSTREAM's app; the trailing
# slash probe above belongs to the Node fallback and never to the webhook owner.
assert_webhook_owner 'POST /webhooks/github 401'
assert_owner app app-rs 'POST /webhooks/github/ 404'
assert_owner app app-rs 'GET /webhooks/github 404'
printf 'compose-smoke: PASS exact POST /webhooks/github is served only by %s (WEBHOOK_UPSTREAM); the trailing slash and non-POST form only by app\n' \
  "$WEBHOOK_OWNER"

# The B8 event-stream slice defaults to EVENTS_UPSTREAM's app. The unauth probe
# above produced a completed 401 line; the streaming 200 line is not asserted
# because Node logs only when a response finishes, and an SSE response is
# aborted rather than finished. The ownership leg below flips this slice and
# restores it, proving both directions with the same stack.
assert_events_owner 'GET /api/events 401'
printf 'compose-smoke: PASS unauthenticated GET /api/events is served only by %s (EVENTS_UPSTREAM)\n' \
  "$EVENTS_OWNER"

# EVENTS_UPSTREAM is a route-table flip too: point the throwaway env at the
# other app, recreate only Caddy, and prove the slice moves with it. The unauth
# probe is a completed 401, so its line count proves the owner (the streaming
# 200 line still cannot finish on abort). The authenticated stream then
# re-proves that the flipped owner serves events by yielding a fresh ready
# frame. Counts prove the direction because the same line already exists in the
# default owner's log.
events_before_flip_owner="$(events_line_count "$EVENTS_OWNER")"
events_before_flip_other="$(events_line_count "$EVENTS_OTHER")"
if ! sed -i "s/^EVENTS_UPSTREAM=.*/EVENTS_UPSTREAM=$EVENTS_FLIP_UPSTREAM/" "$ENV_FILE"; then
  fail "could not point EVENTS_UPSTREAM at $EVENTS_FLIP_UPSTREAM in the smoke env file"
fi
printf 'compose-smoke: flipping EVENTS_UPSTREAM to %s and recreating caddy\n' "$EVENTS_FLIP_UPSTREAM"
if ! "${COMPOSE[@]}" up -d --no-deps --force-recreate caddy; then
  fail "could not recreate caddy with EVENTS_UPSTREAM=$EVENTS_FLIP_UPSTREAM"
fi
events_status=""
for _ in $(seq 1 30); do
  events_status="$(tls_status "$base_url/api/events" || true)"
  [ "$events_status" = "401" ] && break
  sleep 1
done
[ "$events_status" = "401" ] \
  || fail "unauthenticated GET /api/events returned ${events_status:-nothing} after EVENTS_UPSTREAM=$EVENTS_FLIP_UPSTREAM recreate (expected 401)"
events_flipped=0
for _ in $(seq 1 10); do
  if [ "$(events_line_count "$EVENTS_OTHER")" -gt "$events_before_flip_other" ]; then
    events_flipped=1
    break
  fi
  sleep 1
done
[ "$events_flipped" -eq 1 ] \
  || fail "$EVENTS_OTHER did not log the event-stream runtime flip to $EVENTS_FLIP_UPSTREAM"
[ "$(events_line_count "$EVENTS_OWNER")" -eq "$events_before_flip_owner" ] \
  || fail "$EVENTS_OWNER logged the event-stream probe while EVENTS_UPSTREAM=$EVENTS_FLIP_UPSTREAM"

# A fresh ready frame from the flipped owner proves the slice serves, not just
# that the matcher moved; the default stream above wrote a separate file, so
# this frame cannot be a stale one.
curl -sN --max-time 60 --cacert "$CA_FILE" \
  --resolve "$DOMAIN:$HTTPS_PORT:127.0.0.1" \
  -H "Cookie: $cookie_pair" "$base_url/api/events" \
  > "$TMP_DIR/sse-flip.txt" 2>"$TMP_DIR/sse-flip.err" &
SSE_PID=$!
events_ready=0
for _ in $(seq 1 5); do
  if grep -q '^event: ready' "$TMP_DIR/sse-flip.txt" 2>/dev/null; then
    events_ready=1
    break
  fi
  sleep 1
done
if [ "$events_ready" -ne 1 ]; then
  printf 'compose-smoke: flipped SSE stream tail follows\n' >&2
  tail -n 40 "$TMP_DIR/sse-flip.txt" >&2 || true
  fail "SSE stream did not emit event: ready from $EVENTS_FLIP_UPSTREAM within 5s"
fi
kill "$SSE_PID" >/dev/null 2>&1 || true
wait "$SSE_PID" >/dev/null 2>&1 || true
SSE_PID=""
printf 'compose-smoke: PASS EVENTS_UPSTREAM=%s served a fresh ready frame through %s\n' \
  "$EVENTS_FLIP_UPSTREAM" "$EVENTS_OTHER"

# Restore the configured owner and prove the same line comes back to it.
if ! sed -i "s/^EVENTS_UPSTREAM=.*/EVENTS_UPSTREAM=$EVENTS_UPSTREAM/" "$ENV_FILE"; then
  fail "could not restore EVENTS_UPSTREAM=$EVENTS_UPSTREAM in the smoke env file"
fi
printf 'compose-smoke: restoring EVENTS_UPSTREAM=%s and recreating caddy\n' "$EVENTS_UPSTREAM"
if ! "${COMPOSE[@]}" up -d --no-deps --force-recreate caddy; then
  fail "could not recreate caddy with EVENTS_UPSTREAM=$EVENTS_UPSTREAM"
fi
events_restore_owner="$(events_line_count "$EVENTS_OWNER")"
events_restore_other="$(events_line_count "$EVENTS_OTHER")"
events_status=""
for _ in $(seq 1 30); do
  events_status="$(tls_status "$base_url/api/events" || true)"
  [ "$events_status" = "401" ] && break
  sleep 1
done
[ "$events_status" = "401" ] \
  || fail "unauthenticated GET /api/events returned ${events_status:-nothing} after restoring EVENTS_UPSTREAM=$EVENTS_UPSTREAM (expected 401)"
events_restored=0
for _ in $(seq 1 10); do
  if [ "$(events_line_count "$EVENTS_OWNER")" -gt "$events_restore_owner" ]; then
    events_restored=1
    break
  fi
  sleep 1
done
[ "$events_restored" -eq 1 ] \
  || fail "$EVENTS_OWNER did not log the event-stream probe after restoring EVENTS_UPSTREAM=$EVENTS_UPSTREAM"
[ "$(events_line_count "$EVENTS_OTHER")" -eq "$events_restore_other" ] \
  || fail "$EVENTS_OTHER logged the event-stream probe after EVENTS_UPSTREAM was restored to $EVENTS_UPSTREAM"
printf 'compose-smoke: PASS EVENTS_UPSTREAM=%s restored event-stream ownership to %s\n' \
  "$EVENTS_UPSTREAM" "$EVENTS_OWNER"

# WEBHOOK_UPSTREAM is a route-table flip, not a snippet edit: point the
# throwaway env at the other app, recreate Caddy, and prove the new request
# lands there, then restore the configured owner. Counts prove the direction
# because the same line already exists in the default owner's log.
webhook_before_other="$(webhook_line_count "$WEBHOOK_OTHER")"
webhook_before_owner="$(webhook_line_count "$WEBHOOK_OWNER")"
if ! sed -i "s/^WEBHOOK_UPSTREAM=.*/WEBHOOK_UPSTREAM=$WEBHOOK_FLIP_UPSTREAM/" "$ENV_FILE"; then
  fail "could not point WEBHOOK_UPSTREAM at $WEBHOOK_FLIP_UPSTREAM in the smoke env file"
fi
printf 'compose-smoke: flipping WEBHOOK_UPSTREAM to %s and recreating caddy\n' "$WEBHOOK_FLIP_UPSTREAM"
if ! "${COMPOSE[@]}" up -d --no-deps --force-recreate caddy; then
  fail "could not recreate caddy with WEBHOOK_UPSTREAM=$WEBHOOK_FLIP_UPSTREAM"
fi
webhook_status=""
for _ in $(seq 1 30); do
  webhook_status="$(tls_status -X POST -H 'content-type: application/json' \
    --data-binary '{}' "$base_url/webhooks/github" || true)"
  [ "$webhook_status" = "401" ] && break
  sleep 1
done
[ "$webhook_status" = "401" ] \
  || fail "unsigned POST /webhooks/github returned ${webhook_status:-nothing} after WEBHOOK_UPSTREAM=$WEBHOOK_FLIP_UPSTREAM recreate (expected 401)"
webhook_flipped=0
for _ in $(seq 1 10); do
  if [ "$(webhook_line_count "$WEBHOOK_OTHER")" -gt "$webhook_before_other" ]; then
    webhook_flipped=1
    break
  fi
  sleep 1
done
[ "$webhook_flipped" -eq 1 ] \
  || fail "$WEBHOOK_OTHER did not log the webhook runtime flip to $WEBHOOK_FLIP_UPSTREAM"
[ "$(webhook_line_count "$WEBHOOK_OWNER")" -eq "$webhook_before_owner" ] \
  || fail "$WEBHOOK_OWNER logged the webhook while WEBHOOK_UPSTREAM=$WEBHOOK_FLIP_UPSTREAM"
printf 'compose-smoke: PASS WEBHOOK_UPSTREAM=%s served the webhook only by %s\n' \
  "$WEBHOOK_FLIP_UPSTREAM" "$WEBHOOK_OTHER"

# Restore the configured owner and prove the same line comes back to it.
if ! sed -i "s/^WEBHOOK_UPSTREAM=.*/WEBHOOK_UPSTREAM=$WEBHOOK_UPSTREAM/" "$ENV_FILE"; then
  fail "could not restore WEBHOOK_UPSTREAM=$WEBHOOK_UPSTREAM in the smoke env file"
fi
printf 'compose-smoke: restoring WEBHOOK_UPSTREAM=%s and recreating caddy\n' "$WEBHOOK_UPSTREAM"
if ! "${COMPOSE[@]}" up -d --no-deps --force-recreate caddy; then
  fail "could not recreate caddy with WEBHOOK_UPSTREAM=$WEBHOOK_UPSTREAM"
fi
webhook_restore_owner="$(webhook_line_count "$WEBHOOK_OWNER")"
webhook_restore_other="$(webhook_line_count "$WEBHOOK_OTHER")"
webhook_status=""
for _ in $(seq 1 30); do
  webhook_status="$(tls_status -X POST -H 'content-type: application/json' \
    --data-binary '{}' "$base_url/webhooks/github" || true)"
  [ "$webhook_status" = "401" ] && break
  sleep 1
done
[ "$webhook_status" = "401" ] \
  || fail "unsigned POST /webhooks/github returned ${webhook_status:-nothing} after restoring WEBHOOK_UPSTREAM=$WEBHOOK_UPSTREAM (expected 401)"
webhook_restored=0
for _ in $(seq 1 10); do
  if [ "$(webhook_line_count "$WEBHOOK_OWNER")" -gt "$webhook_restore_owner" ]; then
    webhook_restored=1
    break
  fi
  sleep 1
done
[ "$webhook_restored" -eq 1 ] \
  || fail "$WEBHOOK_OWNER did not log the webhook after restoring WEBHOOK_UPSTREAM=$WEBHOOK_UPSTREAM"
[ "$(webhook_line_count "$WEBHOOK_OTHER")" -eq "$webhook_restore_other" ] \
  || fail "$WEBHOOK_OTHER logged the webhook after WEBHOOK_UPSTREAM was restored to $WEBHOOK_UPSTREAM"
printf 'compose-smoke: PASS WEBHOOK_UPSTREAM=%s restored webhook ownership to %s\n' \
  "$WEBHOOK_UPSTREAM" "$WEBHOOK_OWNER"

# B9 makes app-rs answer a direct non-API GET it does not route with the SPA
# shell, so this probe expects 200, not the constant 404 it used before the
# static slice moved. The point is the log line, not the status: it exists only
# in app-rs's log.
owner_probe="/__compose_smoke_owner_probe__"
"${COMPOSE[@]}" exec -T caddy wget -q -O /dev/null \
  "http://app-rs:4747$owner_probe" >/dev/null 2>&1 || true
owner_logged=0
for _ in $(seq 1 10); do
  if "${COMPOSE[@]}" logs --no-log-prefix app-rs 2>/dev/null \
    | grep -Fq "GET $owner_probe 200"; then
    owner_logged=1
    break
  fi
  sleep 1
done
if [ "$owner_logged" -ne 1 ]; then
  printf 'compose-smoke: app-rs log tail follows\n' >&2
  "${COMPOSE[@]}" logs --tail=40 app-rs >&2 || true
  fail "app-rs did not log a direct request as 'GET $owner_probe 200'"
fi
if "${COMPOSE[@]}" logs --no-log-prefix app 2>/dev/null \
  | grep -Fq "GET $owner_probe 200"; then
  fail "app logged a request sent directly to app-rs"
fi
printf 'compose-smoke: PASS the fallback is served by app and app-rs logs only its own requests\n'

# Logout is the DELETE half of the session matcher; this is the last request in
# the script that needs the login cookie.
logout_headers="$TMP_DIR/logout.headers"
status="$(tls_curl -D "$logout_headers" -o "$TMP_DIR/logout.body" \
  -w '%{http_code}' -X DELETE -H "Cookie: $cookie_pair" \
  "$base_url/api/session" || true)"
[ "$status" = "204" ] || fail "DELETE /api/session returned ${status:-nothing} (expected 204)"
if [ -s "$TMP_DIR/logout.body" ]; then
  fail "DELETE /api/session returned a body (expected empty)"
fi
expected_cleared_cookie='curved_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Secure'
cleared_cookie="$(tr -d '\r' < "$logout_headers" | grep -i '^set-cookie:' \
  | sed 's/^[^:]*:[[:space:]]*//' | head -n 1 || true)"
[ "$cleared_cookie" = "$expected_cleared_cookie" ] \
  || fail "DELETE /api/session set-cookie is '${cleared_cookie:-none}' (expected '$expected_cleared_cookie')"
assert_session_owner 'DELETE /api/session 204'
printf 'compose-smoke: PASS DELETE /api/session clears the cookie and is served only by %s (SESSION_UPSTREAM)\n' \
  "$SESSION_OWNER"

db_binding="$("${COMPOSE[@]}" port db 5432 2>/dev/null || true)"
db_binding="${db_binding//[[:space:]]/}"
[ "$db_binding" = "127.0.0.1:$DB_PORT" ] \
  || fail "db port binding is '${db_binding}' (expected 127.0.0.1:$DB_PORT)"
printf 'compose-smoke: PASS db publishes 127.0.0.1:%s only\n' "$DB_PORT"

# An unpublished port has no host binding: compose reports either no output
# (older versions) or `:0` (current versions).
app_binding="$("${COMPOSE[@]}" port app 4747 2>/dev/null || true)"
app_binding="${app_binding//[[:space:]]/}"
case "$app_binding" in
  ""|":0") ;;
  *) fail "app publishes host port '${app_binding}' (expected compose-network only)" ;;
esac
printf 'compose-smoke: PASS app is not published on the host\n'

app_rs_binding="$("${COMPOSE[@]}" port app-rs 4747 2>/dev/null || true)"
app_rs_binding="${app_rs_binding//[[:space:]]/}"
case "$app_rs_binding" in
  ""|":0") ;;
  *) fail "app-rs publishes host port '${app_rs_binding}' (expected compose-network only)" ;;
esac
printf 'compose-smoke: PASS app-rs is not published on the host\n'

if ! sed -i 's/^CURVED_HSTS_MAX_AGE=.*/CURVED_HSTS_MAX_AGE=31536000/' "$ENV_FILE"; then
  fail "could not enable CURVED_HSTS_MAX_AGE in the smoke env file"
fi
if ! "${COMPOSE[@]}" up -d --no-deps --force-recreate caddy; then
  fail "could not recreate caddy with CURVED_HSTS_MAX_AGE=31536000"
fi
hsts_ready=0
for _ in $(seq 1 20); do
  tls_curl -D "$hsts_headers" -o /dev/null "$base_url/" 2>/dev/null || true
  if tr -d '\r' < "$hsts_headers" \
    | grep -Fxi 'strict-transport-security: max-age=31536000' >/dev/null; then
    hsts_ready=1
    break
  fi
  sleep 1
done
if [ "$hsts_ready" -ne 1 ]; then
  fail "GET / did not send 'Strict-Transport-Security: max-age=31536000' within 20s of enabling CURVED_HSTS_MAX_AGE"
fi
printf 'compose-smoke: PASS HSTS max-age=31536000 served after enabling CURVED_HSTS_MAX_AGE\n'

# The route snippet is a bind-mounted file, so a container recreate is not
# guaranteed to reload it; the deployment reloads explicitly and must keep
# serving through the fallback.
printf 'compose-smoke: reloading the Caddy config and re-probing the fallback\n'
if ! "${COMPOSE[@]}" exec -T caddy caddy reload --config /etc/caddy/Caddyfile; then
  fail "caddy reload --config /etc/caddy/Caddyfile failed"
fi
status="$(tls_status "$base_url/" || true)"
[ "$status" = "200" ] || fail "GET / returned ${status:-nothing} after caddy reload (expected 200)"
printf 'compose-smoke: PASS caddy reload kept the fallback serving 200\n'

# Backup and restore leg. deploy/backup.sh nightly archives Postgres and the
# Caddy volumes; the published set must verify on its own. The Postgres restore
# goes into a drill database so the live one keeps serving, then Caddy is
# restored in place and must still answer over TLS. Everything lands under
# TMP_DIR and disappears with the stack in cleanup.
BACKUP_DIR="$TMP_DIR/backups"
backup_set="$BACKUP_DIR/nightly/latest"
backup_log="$TMP_DIR/backup.log"
restore_db="curved_smoke_restore"

if ! ./deploy/backup.sh nightly --output-dir "$BACKUP_DIR" \
  --project "$PROJECT_NAME" --env-file "$ENV_FILE" --compose-file "$COMPOSE_FILE" \
  > "$backup_log" 2>&1; then
  printf 'compose-smoke: backup log follows\n' >&2
  cat "$backup_log" >&2 || true
  fail "deploy/backup.sh nightly failed"
fi
if ! grep -q '^backup: ok ' "$backup_log"; then
  printf 'compose-smoke: backup log follows\n' >&2
  cat "$backup_log" >&2 || true
  fail "deploy/backup.sh nightly did not report 'backup: ok'"
fi

[ -f "$backup_set/manifest.txt" ] || fail "the nightly set has no manifest.txt"
grep -q '^backup_format=1$' "$backup_set/manifest.txt" \
  || fail "manifest.txt does not record backup_format=1"
grep -q '^kind=nightly$' "$backup_set/manifest.txt" \
  || fail "manifest.txt does not record kind=nightly"
grep -q "^postgres_db=$POSTGRES_DB\$" "$backup_set/manifest.txt" \
  || fail "manifest.txt does not record postgres_db=$POSTGRES_DB"
grep -q '^caddy=archived$' "$backup_set/manifest.txt" \
  || fail "manifest.txt does not record caddy=archived"
[ -f "$backup_set/SHA256SUMS" ] || fail "the nightly set has no SHA256SUMS"
if ! (cd "$backup_set" && sha256sum -c --status SHA256SUMS); then
  fail "SHA256SUMS does not verify for the nightly set"
fi
[ -s "$backup_set/postgres.dump" ] || fail "postgres.dump is missing or empty"
for archive in caddy-data.tar.gz caddy-config.tar.gz; do
  [ -s "$backup_set/$archive" ] || fail "$archive is missing or empty"
  if ! archive_listing="$(tar -tzf "$backup_set/$archive")"; then
    fail "tar -tzf $archive failed"
  fi
  case "$archive_listing" in
    *caddy/*) ;;
    *) fail "$archive does not list caddy/" ;;
  esac
done
printf 'compose-smoke: PASS nightly backup set verifies (manifest, SHA256SUMS, dump, caddy archives)\n'

if ! ./deploy/restore.sh postgres "$backup_set" --database "$restore_db" --yes \
  --env-file "$ENV_FILE" --compose-file "$COMPOSE_FILE" --project "$PROJECT_NAME"; then
  fail "deploy/restore.sh postgres into $restore_db failed"
fi
restored_key="$("${COMPOSE[@]}" exec -T db psql -U "$POSTGRES_USER" -d "$restore_db" \
  -tAc "SELECT key FROM issues WHERE key = 'SMK-1'" 2>/dev/null | tr -d '[:space:]' || true)"
[ "$restored_key" = "SMK-1" ] \
  || fail "the restored $restore_db database does not contain SMK-1 (got '${restored_key:-nothing}')"
printf 'compose-smoke: PASS Postgres restore drill into %s contains SMK-1\n' "$restore_db"

running_services="$("${COMPOSE[@]}" ps --status running --services 2>/dev/null || true)"
for service in app app-rs; do
  printf '%s\n' "$running_services" | grep -Fxq "$service" \
    || fail "the Postgres drill stopped $service"
done
printf 'compose-smoke: PASS Postgres drill left app and app-rs running\n'

if ! ./deploy/restore.sh caddy "$backup_set" --yes \
  --env-file "$ENV_FILE" --compose-file "$COMPOSE_FILE" --project "$PROJECT_NAME"; then
  fail "deploy/restore.sh caddy failed"
fi
https_ready=0
for _ in $(seq 1 30); do
  status="$(tls_status "$base_url/" || true)"
  if [ "$status" = "200" ]; then
    https_ready=1
    break
  fi
  sleep 1
done
if [ "$https_ready" -ne 1 ]; then
  fail "GET / did not return 200 within 30s of the Caddy restore (got ${status:-nothing})"
fi
printf 'compose-smoke: PASS Caddy restore kept HTTPS serving 200\n'

printf 'compose-smoke: all checks passed\n'
if [ "$keep" -eq 1 ]; then
  printf 'compose-smoke: kept image %s\n' "$SMOKE_IMAGE"
fi
