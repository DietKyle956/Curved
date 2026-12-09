#!/usr/bin/env bash
# Production image contract gate: boot the local development Postgres, build
# the image from `.`, run the Node server from it against the local `curved`
# database, and assert that it serves the SPA, enforces the UI token, and ships
# only the runtime files. The same image must also provide the `/curved`
# entrypoints (migrate, version, healthcheck, and the default `serve`) and run
# as a non-root user. The default `serve` command must serve the SPA embedded in
# the release binary byte-for-byte with the immutable asset cache, and
# `/curved healthcheck` must exit 0 against the running server and exit 1 when
# no listener answers. Every container is removed on exit; the image is removed
# unless `--keep` is given.
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

IMAGE="curved:container-smoke"
DATABASE_URL="postgres://curved:curved@127.0.0.1:55432/curved"
UI_TOKEN="container-smoke-token"
READY_TIMEOUT_SECONDS=30
# A port nothing listens on: the negative healthcheck probe still pings the
# database, then must fail its listener half.
CLOSED_PORT=1

container=""
keep=0
build_only=0
platform=""

usage() {
  cat <<'EOF'
Usage: bash scripts/container-smoke.sh [--platform <platform>] [--keep] [--build-only]

Builds the production image from the repository root, runs it against the
local development Postgres (scripts/db.sh), and verifies the image contract:
the SPA shell, the 401/200 API token boundary, migrations, the healthcheck
(0 against the running server, 1 with no listener), the non-root user, the
minimal runtime file set, and the SPA embedded in the default `/curved serve`
(byte-for-byte against the local `web/dist`, built by `npm run build:web`).

  --platform <platform>  Build and run for this platform, e.g. linux/arm64.
                         Requires binfmt emulation when it differs from the host.
  --keep                 Keep the built image (tag: curved:container-smoke).
  --build-only           Build the image (and `--platform` image) and stop after
                         a successful build; skip the runtime assertions.
  -h, --help             Show this message.

Environment:
  SMOKE_PORT             Host port for the Node-mode container server. Defaults
                         to a free high port chosen on 127.0.0.1; python3 picks
                         it and the port for the embedded-SPA check.
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --platform)
      if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        printf 'container-smoke: --platform requires a value\n\n' >&2
        usage >&2
        exit 2
      fi
      platform="$2"
      shift 2
      ;;
    --platform=*)
      platform="${1#*=}"
      if [ -z "$platform" ]; then
        printf 'container-smoke: --platform requires a value\n\n' >&2
        usage >&2
        exit 2
      fi
      shift
      ;;
    --keep)
      keep=1
      shift
      ;;
    --build-only)
      build_only=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'container-smoke: unknown argument %s\n\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

fail() {
  printf 'container-smoke: FAIL %s\n' "$1" >&2
  exit 1
}

cleanup() {
  local status=$?
  if [ -n "$container" ]; then
    docker rm -f "$container" >/dev/null 2>&1 || true
  fi
  if [ "$keep" -eq 0 ]; then
    docker image rm -f "$IMAGE" >/dev/null 2>&1 || true
  fi
  return "$status"
}
trap cleanup EXIT

# Wait until `name` answers 200 at `url/`; on timeout, print its logs and fail.
wait_for_server() {
  local label="$1" name="$2" url="$3"
  local ready=0
  for _ in $(seq 1 "$READY_TIMEOUT_SECONDS"); do
    if [ "$(docker inspect --format '{{.State.Running}}' "$name" 2>/dev/null)" != "true" ]; then
      break
    fi
    if [ "$(curl -s -o /dev/null -w '%{http_code}' "$url/" || true)" = "200" ]; then
      ready=1
      break
    fi
    sleep 1
  done

  if [ "$ready" -ne 1 ]; then
    printf 'container-smoke: %s did not answer on %s within %ss; container logs follow\n' \
      "$label" "$url" "$READY_TIMEOUT_SECONDS" >&2
    docker logs "$name" >&2 || true
    fail "$label did not become ready at $url"
  fi
}

free_port() {
  python3 -c 'import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])'
}

if ! command -v python3 >/dev/null 2>&1; then
  printf 'container-smoke: python3 is required to pick free ports; set SMOKE_PORT to control the first one\n' >&2
  exit 2
fi

if [ -n "${SMOKE_PORT:-}" ]; then
  port="$SMOKE_PORT"
else
  port="$(free_port)"
fi

case "$port" in
  ''|*[!0-9]*)
    printf 'container-smoke: SMOKE_PORT must be an integer between 1 and 65535, got "%s"\n' "$port" >&2
    exit 2
    ;;
esac
if [ "$port" -lt 1 ] || [ "$port" -gt 65535 ]; then
  printf 'container-smoke: SMOKE_PORT must be an integer between 1 and 65535, got "%s"\n' "$port" >&2
  exit 2
fi

platform_args=()
if [ -n "$platform" ]; then
  platform_args=(--platform "$platform")
fi

printf 'container-smoke: starting Postgres and applying migrations\n'
bash scripts/db.sh

printf 'container-smoke: building image %s\n' "$IMAGE"
if [ -n "$platform" ]; then
  docker buildx build --load --platform "$platform" -t "$IMAGE" .
else
  docker build -t "$IMAGE" .
fi

if [ "$build_only" -eq 1 ]; then
  built_for="${platform:-$(uname -m)}"
  printf 'container-smoke: PASS image built for %s\n' "$built_for"
  exit 0
fi

# The release image embeds `web/dist` in `/curved`; no CURVED_WEB_DIST is set,
# so this proves the compiled-in copy. The local `web/dist` is the byte oracle.
dist_index="web/dist/index.html"
[ -f "$dist_index" ] || fail "$dist_index is missing; run 'npm run build:web' first"
dist_assets="web/dist/assets"
[ -d "$dist_assets" ] || fail "$dist_assets is missing; run 'npm run build:web' first"
dist_asset="$(find "$dist_assets" -maxdepth 1 -type f \( -name '*.js' -o -name '*.css' \) \
  | LC_ALL=C sort | sed -n '1p')"
[ -n "$dist_asset" ] || fail "no hashed JS or CSS asset found under $dist_assets"
asset_rel="assets/${dist_asset##*/}"

rs_port="$(free_port)"
rs_base_url="http://127.0.0.1:$rs_port"
container="curved-smoke-serve-$$"
printf 'container-smoke: starting %s on %s to check the embedded SPA\n' "$container" "$rs_base_url"
docker run --detach --rm --name "$container" --network=host \
  "${platform_args[@]}" \
  --env "DATABASE_URL=$DATABASE_URL" \
  --env "PORT=$rs_port" \
  --env "CURVED_UI_TOKEN=$UI_TOKEN" \
  "$IMAGE" >/dev/null
wait_for_server "release server" "$container" "$rs_base_url"

status="$(curl -s -o /dev/null -w '%{http_code}' "$rs_base_url/" || true)"
[ "$status" = "200" ] || fail "release GET / returned $status (expected 200)"
index_headers="$(curl -s -D - -o /dev/null "$rs_base_url/" || true)"
if ! printf '%s' "$index_headers" | grep -qi '^content-type: text/html'; then
  fail "release GET / is missing a text/html content type"
fi
body="$(curl -s "$rs_base_url/" || true)"
if ! printf '%s' "$body" | grep -q 'id="root"'; then
  fail "release GET / body is missing the SPA root element (id=\"root\")"
fi
if ! cmp -s <(curl -s "$rs_base_url/") "$dist_index"; then
  fail "release GET / bytes differ from $dist_index"
fi
printf 'container-smoke: PASS default command serves the embedded SPA shell\n'

status="$(curl -s -o /dev/null -w '%{http_code}' "$rs_base_url/$asset_rel" || true)"
[ "$status" = "200" ] || fail "release GET /$asset_rel returned $status (expected 200)"
if ! cmp -s <(curl -s "$rs_base_url/$asset_rel") "$dist_asset"; then
  fail "release GET /$asset_rel bytes differ from $dist_asset"
fi
asset_headers="$(curl -s -D - -o /dev/null "$rs_base_url/$asset_rel" || true)"
if ! printf '%s' "$asset_headers" \
  | grep -qi '^cache-control: public, max-age=31536000, immutable'; then
  fail "release GET /$asset_rel is missing the immutable cache header"
fi
printf 'container-smoke: PASS default command serves %s with the immutable cache header\n' "$asset_rel"

docker rm -f "$container" >/dev/null 2>&1 || true
container=""

container="curved-smoke-$$"
base_url="http://127.0.0.1:$port"
printf 'container-smoke: starting %s on %s\n' "$container" "$base_url"
# Run the Node server explicitly as the reference implementation for these API
# assertions; the release default command is exercised separately above.
docker run --detach --rm --name "$container" --network=host \
  "${platform_args[@]}" \
  --env "DATABASE_URL=$DATABASE_URL" \
  --env "PORT=$port" \
  --env "CURVED_UI_TOKEN=$UI_TOKEN" \
  "$IMAGE" node src/composition/server.ts >/dev/null

wait_for_server "server" "$container" "$base_url"

status="$(curl -s -o /dev/null -w '%{http_code}' "$base_url/" || true)"
[ "$status" = "200" ] || fail "GET / returned $status (expected 200)"
body="$(curl -s "$base_url/" || true)"
if ! printf '%s' "$body" | grep -q 'id="root"'; then
  fail "GET / body is missing the SPA root element (id=\"root\")"
fi
printf 'container-smoke: PASS SPA shell served at %s/\n' "$base_url"

status="$(curl -s -o /dev/null -w '%{http_code}' "$base_url/api/projects" || true)"
[ "$status" = "401" ] || fail "unauthenticated GET /api/projects returned $status (expected 401)"
printf 'container-smoke: PASS unauthenticated GET /api/projects is 401\n'

status="$(curl -s -o /dev/null -w '%{http_code}' \
  -H "Authorization: Bearer $UI_TOKEN" "$base_url/api/projects" || true)"
[ "$status" = "200" ] || fail "authenticated GET /api/projects returned $status (expected 200)"
body="$(curl -s -H "Authorization: Bearer $UI_TOKEN" "$base_url/api/projects" || true)"
if ! printf '%s' "$body" | grep -q '"projects"'; then
  fail "authenticated GET /api/projects body is missing the projects payload"
fi
printf 'container-smoke: PASS authenticated GET /api/projects is 200 with projects\n'

printf 'container-smoke: checking /curved healthcheck against the running server\n'
if ! docker exec "$container" /curved healthcheck; then
  fail "/curved healthcheck failed against the running server"
fi
printf 'container-smoke: PASS /curved healthcheck exits 0 against the running server\n'

printf 'container-smoke: checking /curved healthcheck without a listener\n'
closed_status=0
closed_output="$(docker run --rm "${platform_args[@]}" --network=host \
  --env "DATABASE_URL=$DATABASE_URL" \
  --env "PORT=$CLOSED_PORT" \
  "$IMAGE" /curved healthcheck 2>&1)" || closed_status=$?
if [ "$closed_status" -ne 1 ]; then
  printf '%s\n' "$closed_output" >&2
  fail "/curved healthcheck exited $closed_status with no listener on port $CLOSED_PORT (expected 1)"
fi
if ! printf '%s' "$closed_output" | grep -Fq 'curved healthcheck: could not connect to'; then
  printf '%s\n' "$closed_output" >&2
  fail "/curved healthcheck did not report the missing listener"
fi
printf 'container-smoke: PASS /curved healthcheck exits 1 with no listener on port %s\n' "$CLOSED_PORT"

printf 'container-smoke: checking migrations inside the image\n'
if ! migrate_output="$(docker run --rm "${platform_args[@]}" --network=host \
  --env "DATABASE_URL=$DATABASE_URL" \
  "$IMAGE" /curved migrate 2>&1)"; then
  printf '%s\n' "$migrate_output" >&2
  fail "/curved migrate inside the image failed"
fi
if ! printf '%s' "$migrate_output" | grep -q 'already up to date'; then
  printf '%s\n' "$migrate_output" >&2
  fail "/curved migrate did not report 'already up to date'"
fi
printf 'container-smoke: PASS /curved migrate reports already up to date\n'

printf 'container-smoke: checking /curved version inside the image\n'
version_status=0
version_output="$(docker run --rm "${platform_args[@]}" "$IMAGE" /curved version 2>&1)" \
  || version_status=$?
if [ "$version_status" -ne 0 ]; then
  printf '%s\n' "$version_output" >&2
  fail "/curved version exited $version_status"
fi
if ! printf '%s\n' "$version_output" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+\+[0-9a-z]+$'; then
  printf '%s\n' "$version_output" >&2
  fail "/curved version did not print a version line"
fi
printf 'container-smoke: PASS /curved version reports %s\n' "$version_output"

printf 'container-smoke: checking the default command runs /curved serve\n'
serve_status=0
serve_output="$(docker run --rm "${platform_args[@]}" "$IMAGE" 2>&1)" || serve_status=$?
if [ "$serve_status" -ne 1 ]; then
  printf '%s\n' "$serve_output" >&2
  fail "the default command exited $serve_status without CURVED_UI_TOKEN (expected 1)"
fi
if ! printf '%s' "$serve_output" \
  | grep -Fq 'CURVED_UI_TOKEN is required to start the HTTP server'; then
  printf '%s\n' "$serve_output" >&2
  fail "the default command did not reject a missing CURVED_UI_TOKEN"
fi
printf 'container-smoke: PASS default command runs /curved serve and requires CURVED_UI_TOKEN\n'

user="$(docker inspect --format '{{.Config.User}}' "$IMAGE")"
user="${user//[[:space:]]/}"
case "$user" in
  ""|"0"|"root"|"0:"*|"root:"*)
    fail "image config user is '${user:-empty}' (expected a non-root user)"
    ;;
esac
printf 'container-smoke: PASS image config user is %s\n' "$user"

if ! docker run --rm "${platform_args[@]}" "$IMAGE" sh -c '
set -e
for path in /app/.env /app/.env.example /app/test /app/scripts /app/docker-compose.yml /app/.github /app/deploy /app/Caddyfile /app/Dockerfile /app/Cargo.toml /app/Cargo.lock /app/crates /app/xtask; do
  if [ -e "$path" ]; then
    printf "unexpected %s in image\n" "$path" >&2
    exit 1
  fi
done
for path in /curved /app/web/dist/index.html /app/migrations/0001_projects.sql; do
  if [ ! -e "$path" ]; then
    printf "missing %s in image\n" "$path" >&2
    exit 1
  fi
done
'; then
  fail "runtime file set does not match the image contract"
fi
printf 'container-smoke: PASS runtime file set is minimal and complete\n'

printf 'container-smoke: all checks passed\n'
if [ "$keep" -eq 1 ]; then
  printf 'container-smoke: kept image %s\n' "$IMAGE"
fi
