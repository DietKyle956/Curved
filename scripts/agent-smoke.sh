#!/usr/bin/env bash
# Agent gate: exercise deploy/agent-tunnel.sh and deploy/agent-preflight.sh
# against a stub ssh and a throwaway git fixture, so no Docker, database, or
# network is touched beyond a loopback listener (python3 -m http.server or a
# keep-open nc). Covers the 55432 refusal, the strict SSH option set, the
# local/deployed parity comparison, the embedded `curved version` commit
# check (match and mismatch), the recovery text, malformed and missing state,
# an unreadable state, the tunnel probe, and the --dry-run paths that must not
# contact SSH.
#
# Stub ssh knobs, set in the environment of a scenario:
#   STUB_SSH_LOG   file the stub appends its argv to
#   STUB_STATE     file whose contents the stub prints when argv contains cat
#   STUB_VERSION   `curved version` output when argv runs /curved version
#   STUB_SSH_EXIT  when set, the stub exits with this code instead
#
# Each assertion prints a PASS line; the first failure prints
# `agent-smoke: FAIL <reason>` and exits 1.
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
TUNNEL="$ROOT_DIR/deploy/agent-tunnel.sh"
PREFLIGHT="$ROOT_DIR/deploy/agent-preflight.sh"
STATE_PATH="/srv/curved/release-state"

TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/curved-agent-smoke.XXXXXX")
LISTENER_PID=""
cleanup() {
  if [ -n "$LISTENER_PID" ]; then
    kill "$LISTENER_PID" 2>/dev/null || true
    wait "$LISTENER_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

CHECKS=0
fail() {
  printf 'agent-smoke: FAIL %s\n' "${1:-unknown failure}" >&2
  exit 1
}

pass() {
  CHECKS=$((CHECKS + 1))
  printf 'PASS %s\n' "$1"
}

# --- Helpers parse and are executable -------------------------------------
for script in "$TUNNEL" "$PREFLIGHT"; do
  [ -f "$script" ] || fail "$script is missing"
  [ -x "$script" ] || fail "$script is not executable"
  bash -n "$script" || fail "$script does not parse (bash -n)"
done
pass "deploy/agent-tunnel.sh and deploy/agent-preflight.sh are executable and parse under bash -n"

# --- Stub ssh and fixture git repository -----------------------------------
STUB_DIR="$TMP_DIR/bin"
mkdir -p "$STUB_DIR" "$TMP_DIR/out"
STUB_SSH_LOG="$TMP_DIR/ssh.log"
: > "$STUB_SSH_LOG"

cat > "$STUB_DIR/ssh" <<'STUB'
#!/usr/bin/env bash
# Never touches the network. Logs argv and answers a `cat` request from the
# state fixture, or prints STUB_VERSION for a `/curved version` probe, or
# exits with the requested code.
printf '%s\n' "$*" >> "$STUB_SSH_LOG"
if [ -n "${STUB_SSH_EXIT:-}" ]; then
  printf 'ssh: stub exiting %s\n' "$STUB_SSH_EXIT" >&2
  exit "$STUB_SSH_EXIT"
fi
has_cat=0
has_version=0
prev=""
for arg in "$@"; do
  case "$arg" in
    cat) has_cat=1 ;;
    *"/curved version"*) has_version=1 ;;
  esac
  if [ "$prev" = /curved ] && [ "$arg" = version ]; then
    has_version=1
  fi
  prev=$arg
done
if [ "$has_cat" -eq 1 ] && [ -n "${STUB_STATE:-}" ] && [ -f "$STUB_STATE" ]; then
  cat -- "$STUB_STATE"
fi
if [ "$has_version" -eq 1 ]; then
  printf '%s\n' "${STUB_VERSION:-}"
fi
exit 0
STUB
chmod +x "$STUB_DIR/ssh"

export PATH="$STUB_DIR:$PATH"
export STUB_SSH_LOG

FIXTURE="$TMP_DIR/repo"
mkdir -p "$FIXTURE"
git -C "$FIXTURE" init -q -b main
printf 'one\n' > "$FIXTURE/file.txt"
git -C "$FIXTURE" -c user.name=smoke -c user.email=smoke@example.invalid \
  add file.txt
git -C "$FIXTURE" -c user.name=smoke -c user.email=smoke@example.invalid \
  commit -q -m one
FIRST_FULL=$(git -C "$FIXTURE" rev-parse HEAD) || fail "could not resolve the fixture HEAD"
FIRST_SHORT=$(git -C "$FIXTURE" rev-parse --short HEAD) \
  || fail "could not resolve the fixture short HEAD"
# The image embeds the deployed commit; the stub reports it until a scenario
# overrides STUB_VERSION.
STUB_VERSION="0.1.0+$FIRST_SHORT"
export STUB_VERSION

RUN_OUT=""
RUN_RC=0
run() {
  RUN_RC=0
  RUN_OUT=$("$@" 2>&1) || RUN_RC=$?
}

out_has() {
  local needle=$1 label=$2
  case "$RUN_OUT" in
    *"$needle"*) ;;
    *)
      fail "$label: output does not contain '$needle'; got: $RUN_OUT"
      ;;
  esac
}

write_state() {
  local sha=$1 file=$2
  printf 'tag=curved:%s\nsha=%s\nat=2026-01-01T00:00:00Z\n' "$sha" "$sha" > "$file"
}

# --- Preflight parity ------------------------------------------------------
PARITY_STATE="$TMP_DIR/state-parity"
write_state "$FIRST_SHORT" "$PARITY_STATE"
export STUB_STATE="$PARITY_STATE"
unset STUB_SSH_EXIT || true
: > "$STUB_SSH_LOG"

run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -eq 0 ] || fail "preflight parity exited $RUN_RC: $RUN_OUT"
out_has "agent-preflight: ok" "preflight parity"
out_has "$FIRST_SHORT" "preflight parity"
grep -qF -- "cat -- $STATE_PATH" "$STUB_SSH_LOG" \
  || fail "preflight did not read $STATE_PATH over ssh"
pass "preflight passes when the deployed sha equals HEAD and prints agent-preflight: ok"

# --- Preflight mismatch (a second commit is now HEAD) ----------------------
printf 'two\n' > "$FIXTURE/file.txt"
git -C "$FIXTURE" -c user.name=smoke -c user.email=smoke@example.invalid \
  commit -q -am two
SECOND_FULL=$(git -C "$FIXTURE" rev-parse HEAD) || fail "could not resolve the second HEAD"
SECOND_SHORT=$(git -C "$FIXTURE" rev-parse --short HEAD) \
  || fail "could not resolve the second short HEAD"

run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -ne 0 ] || fail "preflight passed with mismatched local and deployed revisions"
out_has "local and deployed revisions differ" "preflight mismatch"
out_has "$SECOND_FULL" "preflight mismatch"
out_has "$FIRST_FULL" "preflight mismatch"
out_has "git fetch origin && git checkout" "preflight mismatch"
pass "preflight fails on a mismatch, prints both revisions and the recovery command"

# --- Preflight deployed sha absent from the checkout -----------------------
ABSENT_SHA="0123456789abcdef0123456789abcdef01234567"
ABSENT_STATE="$TMP_DIR/state-absent"
printf 'tag=curved:abc\nsha=%s\n' "$ABSENT_SHA" > "$ABSENT_STATE"
export STUB_STATE="$ABSENT_STATE"

run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -ne 0 ] || fail "preflight passed for a deployed sha absent from the checkout"
out_has "the checkout does not contain deployed $ABSENT_SHA" "preflight absent sha"
out_has "git fetch origin && git checkout" "preflight absent sha"
pass "preflight fails when the deployed sha is absent and says the checkout does not contain it"

# --- Preflight empty state -------------------------------------------------
EMPTY_STATE="$TMP_DIR/state-empty"
printf 'tag=curved:abc\n' > "$EMPTY_STATE"
export STUB_STATE="$EMPTY_STATE"

run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -ne 0 ] || fail "preflight passed with an empty state file"
out_has "has no sha= line" "preflight empty state"
pass "preflight fails on an empty state with a missing sha message"

# --- Preflight malformed sha ----------------------------------------------
NOTHEX_STATE="$TMP_DIR/state-nothex"
printf 'tag=curved:abc\nsha=nothex\n' > "$NOTHEX_STATE"
export STUB_STATE="$NOTHEX_STATE"

run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -ne 0 ] || fail "preflight passed with sha=nothex"
out_has "malformed sha" "preflight malformed sha"
pass "preflight rejects sha=nothex as malformed"

# --- Preflight unreadable state -------------------------------------------
export STUB_STATE="$PARITY_STATE"
export STUB_SSH_EXIT=255

run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -ne 0 ] || fail "preflight passed when ssh could not read the state"
out_has "could not read $STATE_PATH" "preflight unreadable state"
pass "preflight fails when ssh cannot read the state"

unset STUB_SSH_EXIT || true
export STUB_STATE="$TMP_DIR/state-current"

# --- Loopback TCP fixtures (no Node) --------------------------------------
# A failed loopback connect is the free-port probe. The live listener is
# `python3 -m http.server` when available, else a keep-open nc; both are
# host tools, so this gate never needs Node.
port_is_open() {
  (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null
}

wait_for_port() {
  local port=$1 tries=0
  while [ "$tries" -lt 200 ]; do
    if port_is_open "$port"; then
      return 0
    fi
    tries=$((tries + 1))
    sleep 0.05
  done
  return 1
}

pick_free_port() {
  local port tries=0
  while [ "$tries" -lt 200 ]; do
    port=$(((RANDOM % 20000) + 40000))
    tries=$((tries + 1))
    case "$port" in
      55432 | 55433) continue ;;
    esac
    if ! port_is_open "$port"; then
      printf '%s\n' "$port"
      return 0
    fi
  done
  return 1
}

FREE_PORT=$(pick_free_port) || fail "could not select a free loopback port"
case "$FREE_PORT" in
  '' | *[!0-9]*) fail "the free port fixture produced '$FREE_PORT'" ;;
esac
[ "$FREE_PORT" -ne 55432 ] || fail "the free port fixture landed on 55432"
[ "$FREE_PORT" -ne 55433 ] || fail "the free port fixture landed on 55433"

# The current checkout HEAD is the second commit, so a passing state uses it.
write_state "$SECOND_SHORT" "$STUB_STATE"
STUB_VERSION="0.1.0+$SECOND_SHORT"
export STUB_VERSION

# --- Preflight --require-tunnel with no listener --------------------------
run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH" \
  --require-tunnel --local-port "$FREE_PORT"
[ "$RUN_RC" -ne 0 ] || fail "preflight --require-tunnel passed with no listener on $FREE_PORT"
out_has "nothing is listening on 127.0.0.1:$FREE_PORT" "preflight missing tunnel"
out_has "deploy/agent-tunnel.sh" "preflight missing tunnel"
pass "preflight --require-tunnel fails when nothing listens and names deploy/agent-tunnel.sh"

# --- Preflight --require-tunnel against a real loopback listener ----------
LISTENER_PORT=$(pick_free_port) || fail "could not select a listener port"
case "$LISTENER_PORT" in
  '' | *[!0-9]*) fail "the listener fixture produced '$LISTENER_PORT'" ;;
esac
if command -v python3 >/dev/null 2>&1; then
  python3 -m http.server "$LISTENER_PORT" --bind 127.0.0.1 \
    --directory "$TMP_DIR" >/dev/null 2>&1 &
elif command -v nc >/dev/null 2>&1; then
  nc -lk 127.0.0.1 "$LISTENER_PORT" >/dev/null 2>&1 &
else
  fail "no dependency-free TCP listener (python3 or nc) is available"
fi
LISTENER_PID=$!
wait_for_port "$LISTENER_PORT" \
  || fail "the loopback listener did not accept connections on 127.0.0.1:$LISTENER_PORT"

run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH" \
  --require-tunnel --local-port "$LISTENER_PORT"
[ "$RUN_RC" -eq 0 ] || fail "preflight --require-tunnel failed against a live listener: $RUN_OUT"
out_has "agent-preflight: ok" "preflight live tunnel"

kill "$LISTENER_PID" 2>/dev/null || true
wait "$LISTENER_PID" 2>/dev/null || true
LISTENER_PID=""
pass "preflight --require-tunnel passes against a live loopback listener"

# --- Preflight embedded commit check --------------------------------------
# The deployed state matches HEAD here, so only the image's embedded commit
# differs: preflight must fail with the check-failed exit code (1).
: > "$STUB_SSH_LOG"
STUB_VERSION="0.1.0+$FIRST_SHORT"
export STUB_VERSION
run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -eq 1 ] \
  || fail "preflight exited $RUN_RC when the embedded commit differs, expected 1: $RUN_OUT"
grep -qF -- 'exec -T app /curved version' "$STUB_SSH_LOG" \
  || fail "preflight did not run /curved version in the app container"
out_has "agent-preflight: error:" "preflight embedded mismatch"
out_has "the running image was built from a different commit" "preflight embedded mismatch"
pass "preflight fails when the image's embedded commit differs from the release state"

STUB_VERSION="0.1.0+$SECOND_SHORT"
export STUB_VERSION
: > "$STUB_SSH_LOG"
run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH"
[ "$RUN_RC" -eq 0 ] \
  || fail "preflight exited $RUN_RC when the embedded commit matches: $RUN_OUT"
out_has "agent-preflight: ok" "preflight embedded match"
grep -qF -- 'exec -T app /curved version' "$STUB_SSH_LOG" \
  || fail "preflight did not run /curved version in the app container"
pass "preflight passes when the image's embedded commit matches the release state"

# --- Preflight refuses the local development port -------------------------
run "$PREFLIGHT" --host host --local-port 55432
[ "$RUN_RC" -eq 2 ] || fail "preflight --local-port 55432 exited $RUN_RC, expected 2"
out_has "local development" "preflight 55432 refusal"
pass "preflight --local-port 55432 exits 2 and names local development"

# --- Preflight --dry-run never invokes ssh --------------------------------
: > "$STUB_SSH_LOG"
run "$PREFLIGHT" --host host --checkout "$FIXTURE" --state-path "$STATE_PATH" \
  --dry-run
[ "$RUN_RC" -eq 0 ] || fail "preflight --dry-run exited $RUN_RC: $RUN_OUT"
[ ! -s "$STUB_SSH_LOG" ] || fail "preflight --dry-run invoked ssh"
out_has "$STATE_PATH" "preflight dry-run"
pass "preflight --dry-run does not invoke ssh and names the state path"

# --- Tunnel --dry-run defaults -------------------------------------------
run "$TUNNEL" --host host --dry-run
[ "$RUN_RC" -eq 0 ] || fail "tunnel default --dry-run exited $RUN_RC: $RUN_OUT"
out_has "ssh -N -T" "tunnel defaults"
out_has "-L 127.0.0.1:55433:127.0.0.1:55432" "tunnel defaults"
out_has "BatchMode=yes" "tunnel defaults"
out_has "ExitOnForwardFailure=yes" "tunnel defaults"
out_has "IdentitiesOnly=yes" "tunnel defaults"
out_has "StrictHostKeyChecking=yes" "tunnel defaults"
out_has "deploy@host" "tunnel defaults"
pass "tunnel --dry-run defaults carry the strict options and the 55433->55432 forward"

# --- Tunnel refuses the local development port ---------------------------
run "$TUNNEL" --host host --local-port 55432 --dry-run
[ "$RUN_RC" -eq 2 ] || fail "tunnel --local-port 55432 exited $RUN_RC, expected 2"
out_has "local development" "tunnel 55432 refusal"
pass "tunnel --local-port 55432 exits 2 with a local development message"

# --- Tunnel refuses equal local and remote ports --------------------------
run "$TUNNEL" --host host --local-port 5555 --remote-port 5555 --dry-run
[ "$RUN_RC" -eq 2 ] || fail "tunnel with equal ports exited $RUN_RC, expected 2"
out_has "must differ" "tunnel equal ports"
pass "tunnel with equal local and remote ports exits 2"

# --- Tunnel custom options ----------------------------------------------
run "$TUNNEL" --host host --user alice --identity /tmp/k \
  --known-hosts /tmp/kh --local-port 5555 --remote-port 55432 --dry-run
[ "$RUN_RC" -eq 0 ] || fail "tunnel custom --dry-run exited $RUN_RC: $RUN_OUT"
out_has "-i /tmp/k" "tunnel custom"
out_has "UserKnownHostsFile=/tmp/kh" "tunnel custom"
out_has "-L 127.0.0.1:5555:127.0.0.1:55432" "tunnel custom"
out_has "alice@host" "tunnel custom"
pass "tunnel --dry-run honors --user, --identity, --known-hosts, and both ports"

# --- Tunnel requires a host ---------------------------------------------
run "$TUNNEL" --dry-run
[ "$RUN_RC" -eq 2 ] || fail "tunnel without a host exited $RUN_RC, expected 2"
out_has "--host or CURVED_DEPLOY_HOST is required" "tunnel missing host"
pass "tunnel without a host exits 2"

printf 'agent-smoke: ok (%s checks)\n' "$CHECKS"
