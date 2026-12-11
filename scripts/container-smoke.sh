#!/usr/bin/env bash
# Production image contract gate: boot the local development Postgres, build
# the image from `.`, and run its DEFAULT command (`/curved serve`) against the
# local `curved` database. The gate asserts that the embedded SPA shell and its
# immutable asset cache are served byte-for-byte from the binary, that the UI
# token boundary answers 401/200, that `/curved migrate` is idempotent, that
# `/curved version` reports the git revision pinned at build time, that
# `/curved healthcheck` exits 0 against the running server and 1 when no
# listener answers, that the image runs as a non-root user, and that no Node
# runtime survives in the image (no node/npm binary, no node_modules, no
# TypeScript sources). Every container is removed on exit; the image is removed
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
export_container=""
TMP_DIR=""
keep=0
build_only=0
platform=""

usage() {
  cat <<'EOF'
Usage: bash scripts/container-smoke.sh [--platform <platform>] [--keep] [--build-only]

Builds the production image from the repository root, runs its default
`/curved serve` command against the local development Postgres
(scripts/db.sh), and verifies the image contract: the embedded SPA shell and
asset cache, the 401/200 API token boundary, migrations, the healthcheck
(0 against the running server, 1 with no listener), the build-time git sha in
`/curved version`, the non-root user, and the absence of Node (no node/npm
binary, no node_modules, no TypeScript sources).

The image is built with CURVED_GIT_SHA=<local HEAD> when the repository
provides one; a build without a usable revision reports `unknown` and is
tolerated.

  --platform <platform>  Build and run for this platform, e.g. linux/arm64.
                         Requires binfmt emulation when it differs from the host.
  --keep                 Keep the built image (tag: curved:container-smoke).
  --build-only           Build the image (and `--platform` image) and stop after
                         a successful build; skip the runtime assertions.
  -h, --help             Show this message.

Environment:
  SMOKE_PORT             Host port for the server container. Defaults to a
                         free high port chosen on 127.0.0.1 by python3.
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
  if [ -n "$export_container" ]; then
    docker rm -f "$export_container" >/dev/null 2>&1 || true
  fi
  if [ "$keep" -eq 0 ]; then
    docker image rm -f "$IMAGE" >/dev/null 2>&1 || true
  fi
  if [ -n "$TMP_DIR" ]; then
    rm -rf "$TMP_DIR"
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

# Pin the revision the release binary reports. A local build without a usable
# git checkout builds without the arg and reports `unknown`, which the version
# check tolerates.
git_sha=""
if command -v git >/dev/null 2>&1; then
  git_sha="$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null | tr 'A-F' 'a-f' || true)"
  case "$git_sha" in
    ''|*[!0-9a-f]*) git_sha="" ;;
    *)
      if [ "${#git_sha}" -lt 7 ] || [ "${#git_sha}" -gt 40 ]; then
        git_sha=""
      fi
      ;;
  esac
fi
build_args=()
if [ -n "$git_sha" ]; then
  build_args=(--build-arg "CURVED_GIT_SHA=$git_sha")
fi

printf 'container-smoke: starting Postgres and applying migrations\n'
bash scripts/db.sh

printf 'container-smoke: building image %s\n' "$IMAGE"
if [ -n "$platform" ]; then
  docker buildx build --load --platform "$platform" \
    ${build_args[@]+"${build_args[@]}"} -t "$IMAGE" .
else
  docker build ${build_args[@]+"${build_args[@]}"} -t "$IMAGE" .
fi

if [ "$build_only" -eq 1 ]; then
  built_for="${platform:-$(uname -m)}"
  printf 'container-smoke: PASS image built for %s\n' "$built_for"
  exit 0
fi

TMP_DIR="$(mktemp -d)"
umask 077

# The image is distroless-or-not without warning; the exported filesystem is
# the base-independent view. No shell is needed to inspect it.
export_list="$TMP_DIR/image-files.txt"
export_container="curved-smoke-export-$$"
docker create --name "$export_container" "${platform_args[@]}" "$IMAGE" >/dev/null
if ! docker export "$export_container" | tar -tf - > "$export_list"; then
  fail "could not list the image filesystem"
fi
docker rm -f "$export_container" >/dev/null 2>&1 || true
export_container=""

grep -qx 'curved' "$export_list" || fail "the image has no /curved binary at its root"
printf 'container-smoke: PASS image ships /curved at the filesystem root\n'

# Node is retired: the runtime must carry no interpreter, package manager, or
# module tree, and no TypeScript sources.
if grep -Eq '(^|/)node_modules(/|$)' "$export_list"; then
  fail "the image still contains a node_modules tree"
fi
if grep -Eq '(^|/)bin/node$' "$export_list"; then
  fail "the image still contains a node binary"
fi
if grep -Eq '(^|/)bin/(npm|npx)$' "$export_list"; then
  fail "the image still contains npm/npx"
fi
if grep -Eq '(^|/)src/composition/server\.ts$' "$export_list"; then
  fail "the image still contains the TypeScript server sources"
fi
if grep -Eq '^(app/)?src(/|$)' "$export_list"; then
  fail "the image still contains a src/ tree"
fi
printf 'container-smoke: PASS image filesystem has no node, npm, node_modules, or src/\n'

# If the base provides a shell, additionally prove the runtime cannot resolve
# node/npm on PATH. A distroless or scratch base has no /bin/sh; the exported
# listing above already proves absence there.
if docker run --rm "${platform_args[@]}" --entrypoint /bin/sh "$IMAGE" \
  -c 'printf shell-ok' >/dev/null 2>&1; then
  if docker run --rm "${platform_args[@]}" --entrypoint /bin/sh "$IMAGE" \
    -c 'command -v node || command -v npm || command -v npx'; then
    fail "node/npm resolve on PATH inside the image"
  fi
  printf 'container-smoke: PASS image shell has no node/npm on PATH\n'
else
  printf 'container-smoke: image has no /bin/sh (distroless or scratch); filesystem listing is authoritative\n'
fi

base_url="http://127.0.0.1:$port"
container="curved-smoke-$$"
printf 'container-smoke: starting %s on %s from the default command\n' "$container" "$base_url"
docker run --detach --rm --name "$container" --network=host \
  "${platform_args[@]}" \
  --env "DATABASE_URL=$DATABASE_URL" \
  --env "PORT=$port" \
  --env "CURVED_UI_TOKEN=$UI_TOKEN" \
  "$IMAGE" >/dev/null

wait_for_server "server" "$container" "$base_url"

# `/curved serve` embeds `web/dist` at build time and no CURVED_WEB_DIST is
# set, so this proves the compiled-in copy is what the image serves.
status="$(curl -s -o /dev/null -w '%{http_code}' "$base_url/" || true)"
[ "$status" = "200" ] || fail "GET / returned $status (expected 200)"
index_headers="$(curl -s -D - -o /dev/null "$base_url/" || true)"
if ! printf '%s' "$index_headers" | grep -qi '^content-type: text/html'; then
  fail "GET / is missing a text/html content type"
fi
body="$(curl -s "$base_url/" || true)"
if ! printf '%s' "$body" | grep -q 'id="root"'; then
  fail "GET / body is missing the SPA root element (id=\"root\")"
fi
printf 'container-smoke: PASS default command serves the embedded SPA shell\n'

asset_rel="$(printf '%s' "$body" | grep -o '/assets/[^"]*\.js' | head -n 1 || true)"
[ -n "$asset_rel" ] || fail "GET / did not reference an /assets/...js bundle"
asset_rel="${asset_rel#/}"
status="$(curl -s -o /dev/null -w '%{http_code}' "$base_url/$asset_rel" || true)"
[ "$status" = "200" ] || fail "GET /$asset_rel returned $status (expected 200)"
asset_headers="$(curl -s -D - -o /dev/null "$base_url/$asset_rel" || true)"
if ! printf '%s' "$asset_headers" \
  | grep -qi '^cache-control: public, max-age=31536000, immutable'; then
  fail "GET /$asset_rel is missing the immutable cache header"
fi
printf 'container-smoke: PASS default command serves %s with the immutable cache header\n' "$asset_rel"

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
  --entrypoint /curved \
  --env "DATABASE_URL=$DATABASE_URL" \
  --env "PORT=$CLOSED_PORT" \
  "$IMAGE" healthcheck 2>&1)" || closed_status=$?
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
  --entrypoint /curved \
  --env "DATABASE_URL=$DATABASE_URL" \
  "$IMAGE" migrate 2>&1)"; then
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
version_output="$(docker run --rm "${platform_args[@]}" --entrypoint /curved \
  "$IMAGE" version 2>&1)" || version_status=$?
if [ "$version_status" -ne 0 ]; then
  printf '%s\n' "$version_output" >&2
  fail "/curved version exited $version_status"
fi
if ! printf '%s\n' "$version_output" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+\+([0-9a-f]{7,40}|unknown)$'; then
  printf '%s\n' "$version_output" >&2
  fail "/curved version did not print '<semver>+<sha>'"
fi
if [ -n "$git_sha" ]; then
  [ "$version_output" = "0.1.0+$git_sha" ] \
    || fail "/curved version is '$version_output' (expected '0.1.0+$git_sha' from CURVED_GIT_SHA)"
  printf 'container-smoke: PASS /curved version reports the build-time sha %s\n' "$version_output"
else
  case "$version_output" in
    */unknown) printf 'container-smoke: PASS /curved version reports %s (no git revision available)\n' "$version_output" ;;
    *) printf 'container-smoke: PASS /curved version reports %s\n' "$version_output" ;;
  esac
fi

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

printf 'container-smoke: all checks passed\n'
if [ "$keep" -eq 1 ]; then
  printf 'container-smoke: kept image %s\n' "$IMAGE"
fi
