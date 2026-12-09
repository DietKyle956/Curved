#!/usr/bin/env bash
# One-command release for the production Curved stack on its host.
#
# The flow is: bring the database up, take a pre-deploy backup of Postgres and
# (when Caddy runs) its volumes, build the image for the current HEAD, apply
# migrations once through a one-shot container, recreate the app service,
# start and explicitly reload Caddy, prove the app process is healthy, then
# prove the public HTTPS API answers with the configured UI token. Only a
# release that passes (or one whose probe was explicitly or first-time skipped)
# moves curved:latest and records the release state.
#
# Usage:
#   deploy/release.sh [--skip-public-probe] [--require-public-probe]
#                     [--state-file PATH] [--env-file PATH]
#                     [--compose-file PATH]
#   deploy/release.sh rollback <tag> [--skip-public-probe]
#                     [--state-file PATH] [--env-file PATH]
#                     [--compose-file PATH]
#
# This script never tears the stack down; it only creates and updates the db,
# app, and Caddy containers. Volumes and data are left untouched.
#
# Environment:
#   CURVED_BACKUP_DIR       Backup root directory. Inherited by the pre-deploy
#                           backup; when unset it uses its own default,
#                           /srv/curved/backups.
#   CURVED_RELEASE_STATE    Release state file (default /srv/curved/release-state).
#   RELEASE_PROBE_ATTEMPTS  Public probe attempts (default 30).
#   RELEASE_PROBE_INTERVAL  Seconds between attempts (default 2).
#   ACME_EMAIL              Non-empty selects public ACME TLS; the probe then
#                           also requires a Strict-Transport-Security header.
#   CURVED_HSTS_MAX_AGE     When set, the public probe requires that header's
#                           max-age to equal this value.
#
# The environment file supplies Compose interpolation and the container
# environment. Secret values are never printed.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

PROJECT_NAME="curved-prod"
MODE="deploy"
TAG=""
SKIP_PUBLIC_PROBE=0
REQUIRE_PUBLIC_PROBE=0
ENV_FILE="deploy/.env"
COMPOSE_FILE="deploy/docker-compose.yml"
STATE_FILE="${CURVED_RELEASE_STATE:-/srv/curved/release-state}"
PROBE_ATTEMPTS="${RELEASE_PROBE_ATTEMPTS:-30}"
PROBE_INTERVAL="${RELEASE_PROBE_INTERVAL:-2}"
TMP_DIR=""

usage() {
  cat <<'EOF'
Usage: deploy/release.sh [options]
       deploy/release.sh rollback <tag> [options]

Build, migrate, and release the current HEAD to the production Compose stack,
or roll back to an existing image tag. The release is tagged curved:<short>
and curved:latest only after the public endpoint passes.

Deploy options:
  --skip-public-probe     Skip the HTTPS probe with a warning. The release is
                          still tagged and recorded.
  --require-public-probe  Enforce the HTTPS probe even when no release state
                          exists (first release included).
  --state-file PATH       Release state file (default $CURVED_RELEASE_STATE or
                          /srv/curved/release-state). Its absence means "first
                          release", which skips the probe unless required.
  --env-file PATH         Compose environment file (default deploy/.env).
  --compose-file PATH     Compose file (default deploy/docker-compose.yml).
  -h, --help              Show this message and exit.

Rollback options:
  --skip-public-probe     Skip the HTTPS probe with a warning.
  --state-file PATH       Release state file.
  --env-file PATH         Compose environment file.
  --compose-file PATH     Compose file.

Deploy runs, in order: database up and healthy, a pre-deploy backup of Postgres
and (when Caddy runs) its volumes, build curved:<short>, one-shot migrations,
recreation of the app service (app) and its health, Caddy start plus an
explicit reload, the internal healthcheck of the app process, the
public probe, then the curved:latest tag and the state file. A failed backup
stops before the build; a failed migration stops immediately and leaves the
previous app serving. Rollback takes no backup, never runs migrations, and warns
that a non-backward-compatible migration needs a database restore instead.

With a public certificate (ACME_EMAIL set) a passing probe must also see a
Strict-Transport-Security header, and CURVED_HSTS_MAX_AGE, when set, must match
that header's max-age value. With the internal CA no HSTS header is required.

Requires docker compose v2 and git. Run it from anywhere inside the checkout.
EOF
}

argument_error() {
  printf 'release: %s\n\n' "$1" >&2
  usage >&2
  exit 2
}

if [ -t 2 ]; then
  RED=$'\033[31m'
  RESET=$'\033[0m'
else
  RED=""
  RESET=""
fi

fail() {
  printf '%srelease: error: %s%s\n' "$RED" "${1:-failed}" "$RESET" >&2
  exit 1
}

warn() {
  printf 'release: warning: %s\n' "$1" >&2
}

info() {
  printf 'release: %s\n' "$1"
}

cleanup() {
  if [ -n "$TMP_DIR" ] && [ -d "$TMP_DIR" ]; then
    rm -rf -- "$TMP_DIR"
  fi
}
trap cleanup EXIT

# Parse arguments. `rollback` may only be the first word; every other argument
# is an option, so `deploy/release.sh rollback <tag> --env-file ...` works.
if [ "${1:-}" = "rollback" ]; then
  MODE="rollback"
  shift
fi

while [ "$#" -gt 0 ]; do
  case "$1" in
    --skip-public-probe)
      SKIP_PUBLIC_PROBE=1
      shift
      ;;
    --require-public-probe)
      if [ "$MODE" = "rollback" ]; then
        argument_error "--require-public-probe is only valid for a deploy"
      fi
      REQUIRE_PUBLIC_PROBE=1
      shift
      ;;
    --state-file)
      if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        argument_error "$1 requires a path"
      fi
      STATE_FILE=$2
      shift 2
      ;;
    --env-file)
      if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        argument_error "$1 requires a path"
      fi
      ENV_FILE=$2
      shift 2
      ;;
    --compose-file)
      if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        argument_error "$1 requires a path"
      fi
      COMPOSE_FILE=$2
      shift 2
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    -*)
      argument_error "unknown argument $1"
      ;;
    *)
      if [ "$MODE" = "rollback" ] && [ -z "$TAG" ]; then
        TAG=$1
        shift
      else
        argument_error "unexpected argument $1"
      fi
      ;;
  esac
done

if [ "$SKIP_PUBLIC_PROBE" -eq 1 ] && [ "$REQUIRE_PUBLIC_PROBE" -eq 1 ]; then
  argument_error "--skip-public-probe and --require-public-probe are mutually exclusive"
fi

if [ "$MODE" = "rollback" ] && [ -z "$TAG" ]; then
  argument_error "rollback requires an image tag"
fi

case "$PROBE_ATTEMPTS" in
  '' | *[!0-9]*) fail "RELEASE_PROBE_ATTEMPTS must be a positive integer, got '$PROBE_ATTEMPTS'" ;;
esac
if [ "$PROBE_ATTEMPTS" -lt 1 ]; then
  fail "RELEASE_PROBE_ATTEMPTS must be at least 1"
fi
case "$PROBE_INTERVAL" in
  '' | *[!0-9]*) fail "RELEASE_PROBE_INTERVAL must be a non-negative integer, got '$PROBE_INTERVAL'" ;;
esac

command -v git >/dev/null 2>&1 || fail "git is required"
command -v docker >/dev/null 2>&1 || fail "docker is required"

REPO_ROOT=$(git rev-parse --show-toplevel 2>/dev/null) || true
[ -n "$REPO_ROOT" ] || fail "not inside a git checkout; run this from the repository"
cd "$REPO_ROOT"

ENV_FILE=$(realpath -m -- "$ENV_FILE")
COMPOSE_FILE=$(realpath -m -- "$COMPOSE_FILE")
STATE_FILE=$(realpath -m -- "$STATE_FILE")

[ -r "$ENV_FILE" ] || fail "environment file $ENV_FILE is missing or unreadable"
[ -f "$COMPOSE_FILE" ] || fail "compose file $COMPOSE_FILE is missing"

# Load the environment file exactly as Compose does, so the probe and the state
# use the same domain and token. Values become part of this environment only.
set -a
# shellcheck disable=SC1090
. "$ENV_FILE"
set +a

[ -n "${CURVED_UI_TOKEN:-}" ] || fail "CURVED_UI_TOKEN is not set in $ENV_FILE"
DOMAIN="${CURVED_DOMAIN:-localhost}"

COMPOSE=(docker compose -p "$PROJECT_NAME" --env-file "$ENV_FILE" -f "$COMPOSE_FILE")

# The image build embeds this commit (`curved version`); Compose interpolates
# build.args from this exported environment, and the release state records the
# same full sha.
CURVED_GIT_SHA=$(git rev-parse --verify HEAD 2>/dev/null) \
  || fail "could not resolve HEAD with git rev-parse"
export CURVED_GIT_SHA

write_state() {
  local tag=$1
  local sha=$2
  local dir tmp
  dir=$(dirname -- "$STATE_FILE")
  mkdir -p -- "$dir" || fail "cannot create state directory $dir"
  tmp=$(mktemp "$dir/.release-state.XXXXXX") \
    || fail "cannot create a temporary state file in $dir"
  {
    printf 'tag=%s\n' "$tag"
    printf 'sha=%s\n' "$sha"
    printf 'at=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  } > "$tmp"
  mv -f -- "$tmp" "$STATE_FILE" || fail "cannot write state file $STATE_FILE"
}

# Extract Caddy's internal root CA once per run when ACME is not configured, so
# curl can verify the localhost-style certificate without touching the host
# trust store. The path lands in PROBE_CA_FILE and is empty under ACME.
PROBE_CA_FILE=""

ensure_tmp_dir() {
  if [ -z "$TMP_DIR" ]; then
    TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/curved-release.XXXXXX") \
      || fail "cannot create a temporary directory"
  fi
}

prepare_probe_ca() {
  PROBE_CA_FILE=""
  if [ -n "${ACME_EMAIL:-}" ]; then
    return 0
  fi
  ensure_tmp_dir
  local ca="$TMP_DIR/caddy-root.crt"
  if ! "${COMPOSE[@]}" exec -T caddy \
    cat /data/caddy/pki/authorities/local/root.crt > "$ca" 2>/dev/null; then
    fail "could not extract the Caddy internal root CA from the caddy container"
  fi
  if [ ! -s "$ca" ]; then
    fail "the extracted Caddy internal root CA is empty"
  fi
  PROBE_CA_FILE=$ca
}

# A public certificate only protects anything once browsers are pinned to
# HTTPS, so a 200 from an ACME deployment must also carry HSTS. When
# CURVED_HSTS_MAX_AGE is set the edge must send exactly that max-age. An
# internal CA is a localhost-style deployment, so no HSTS header is required.
check_probe_hsts() {
  local headers=$1
  local hsts
  local age

  hsts=$(grep -i '^strict-transport-security:' "$headers" 2>/dev/null | tail -n 1 | tr -d '\r' || true)
  if [ -z "$hsts" ]; then
    fail "public probe failed: https://${DOMAIN}/api/projects returned 200 but no Strict-Transport-Security header, which public TLS (ACME_EMAIL is set) requires; curved:latest and the release state were left untouched"
  fi
  if [[ "${hsts,,}" =~ max-age=([^;[:space:]]*) ]]; then
    age=${BASH_REMATCH[1]}
  else
    fail "public probe failed: the Strict-Transport-Security header has no max-age directive, which public TLS requires; curved:latest and the release state were left untouched"
  fi
  if [ -n "${CURVED_HSTS_MAX_AGE:-}" ] && [ "$age" != "$CURVED_HSTS_MAX_AGE" ]; then
    fail "public probe failed: Strict-Transport-Security max-age is '$age' but CURVED_HSTS_MAX_AGE is '$CURVED_HSTS_MAX_AGE'; curved:latest and the release state were left untouched"
  fi
}

probe_public_endpoint() {
  local attempt=1
  local status
  local rc=0
  local headers

  prepare_probe_ca
  ensure_tmp_dir
  headers="$TMP_DIR/probe.headers"

  local args=(-sS -o /dev/null -D "$headers" -w '%{http_code}' --max-time 10)
  if [ -n "$PROBE_CA_FILE" ]; then
    args+=(--cacert "$PROBE_CA_FILE")
  fi

  while :; do
    rc=0
    status=$(curl "${args[@]}" \
      -H "Authorization: Bearer ${CURVED_UI_TOKEN}" \
      "https://${DOMAIN}/api/projects" 2>/dev/null) || rc=$?
    if [ "$rc" -eq 0 ] && [ "$status" = "200" ]; then
      if [ -n "${ACME_EMAIL:-}" ]; then
        check_probe_hsts "$headers"
      fi
      return 0
    fi
    if [ "$attempt" -ge "$PROBE_ATTEMPTS" ]; then
      return 1
    fi
    attempt=$((attempt + 1))
    sleep "$PROBE_INTERVAL"
  done
}

# Decide whether this run probes the public endpoint. The first release has no
# state file and no trusted baseline to compare against, so it skips unless the
# operator demands the probe.
probe_gate() {
  if [ "$SKIP_PUBLIC_PROBE" -eq 1 ]; then
    warn "public probe skipped (--skip-public-probe); the release is tagged and recorded anyway"
    return 0
  fi
  if [ ! -f "$STATE_FILE" ] && [ "$REQUIRE_PUBLIC_PROBE" -eq 0 ]; then
    warn "no release state at $STATE_FILE: this is the first release, so the public probe is skipped"
    warn "use --require-public-probe to enforce the HTTPS check on the first release"
    return 0
  fi

  info "probing https://${DOMAIN}/api/projects (up to $PROBE_ATTEMPTS attempts)"
  if probe_public_endpoint; then
    info "public probe ok"
    return 0
  fi
  fail "public probe failed: https://${DOMAIN}/api/projects did not return 200 after $PROBE_ATTEMPTS attempts; curved:latest and the release state were left untouched"
}

deploy() {
  local short
  local image

  short=$(git rev-parse --short HEAD 2>/dev/null) || true
  [ -n "$short" ] || fail "could not resolve HEAD with git rev-parse"
  image="curved:$short"

  info "releasing $image from $REPO_ROOT"

  info "starting the database"
  "${COMPOSE[@]}" up -d --wait --wait-timeout 300 db \
    || fail "the database did not become healthy"

  info "backing up Postgres and the Caddy volumes before the release"
  "$SCRIPT_DIR/backup.sh" pre-deploy --tag "$image" \
    --env-file "$ENV_FILE" --compose-file "$COMPOSE_FILE" \
    --project "$PROJECT_NAME" \
    || fail "the pre-deploy backup failed; no migration, container, image tag, or state change happened"

  info "building $image"
  CURVED_IMAGE="$image" CURVED_GIT_SHA="$CURVED_GIT_SHA" "${COMPOSE[@]}" build app \
    || fail "building $image failed"

  info "applying migrations with $image"
  if ! CURVED_IMAGE="$image" "${COMPOSE[@]}" run --rm --no-deps -T app \
    /curved migrate; then
    printf '%srelease: error: migrations failed; the previous app is still serving, and no container was recreated%s\n' \
      "$RED" "$RESET" >&2
    exit 1
  fi

  info "recreating the app service with $image"
  CURVED_IMAGE="$image" "${COMPOSE[@]}" up -d --no-deps --wait --wait-timeout 600 app \
    || fail "the app container did not become healthy"

  info "reloading caddy"
  "${COMPOSE[@]}" up -d --no-deps caddy \
    || fail "the caddy container did not start"
  "${COMPOSE[@]}" exec -T caddy caddy reload --config /etc/caddy/Caddyfile \
    || fail "caddy did not reload its configuration"

  info "probing the internal health of the app process"
  "${COMPOSE[@]}" exec -T app /curved healthcheck \
    || fail "the app healthcheck failed; no image tag or state change happened"

  probe_gate

  info "tagging curved:latest"
  docker tag "$image" curved:latest || fail "could not tag curved:latest"

  write_state "$image" "$CURVED_GIT_SHA"
  printf 'release: ok %s\n' "$short"
}

rollback() {
  local image=$TAG
  local sha

  case "$image" in
    curved:*) ;;
    *) image="curved:$image" ;;
  esac
  sha=${image#curved:}
  # Prefer the full commit for the state file when the checkout can resolve
  # the tag's short sha; agents accept a 7-40 hex sha either way.
  if ROLLBACK_FULL=$(git rev-parse --verify --quiet "${sha}^{commit}" 2>/dev/null); then
    sha=$ROLLBACK_FULL
  fi

  docker image inspect "$image" >/dev/null 2>&1 \
    || fail "image $image is not present on this host; build or pull it first"

  warn "a rollback only swaps the image; if the newer release applied a migration that is not backward compatible, restore the database instead"
  info "rolling back to $image"

  CURVED_IMAGE="$image" "${COMPOSE[@]}" up -d --no-deps --wait app \
    || fail "the app container did not become healthy"

  "${COMPOSE[@]}" up -d --no-deps caddy \
    || fail "the caddy container did not start"
  "${COMPOSE[@]}" exec -T caddy caddy reload --config /etc/caddy/Caddyfile \
    || fail "caddy did not reload its configuration"

  probe_gate

  write_state "$image" "$sha"
  printf 'release: ok %s\n' "$sha"
}

if [ "$MODE" = "rollback" ]; then
  rollback
else
  deploy
fi
