# Parity harness

The parity harness freezes reference behavior and replays it against the shipped
binary. The test code lives in `test/parity/`; every case drives a real entry
point as a black box (a spawned CLI, an MCP stdio process, or the `curved serve`
HTTP server over a loopback port) instead of calling application functions
directly. Every case runs against Rust: there is no second server and no
mixed-owner replay.

The frozen corpus was recorded from the retired Node implementation before the
Rust cutover (the CLI, HTTP, edge, and SSE corpora) or from the reviewed Rust
implementation (the MCP corpus). It is reference data now: the suite replays it
and never regenerates the CLI corpus.

## Evidence classes

The harness records four kinds of evidence.

| Class | What is driven | What is compared |
|---|---|---|
| CLI transcripts | `runCli` in `test/parity/lib/command.ts` spawns the Rust `curved` binary (default `target/release/curved`, selected by `CURVED_CLI_BIN`) with a fixed argv list, a throwaway `DATABASE_URL`, and a seeded agent token | argv, exit code, and normalized stdout and stderr, stored as exact strings; human output is byte-for-byte after `normalizeRawText` replaces only timestamps, tokens, and session cookies, while `--json` stdout is parsed through `normalizeJsonText` (object and array order preserved, two-space indent, trailing newline) and the resulting string is compared exactly, so field-order changes fail |
| MCP NDJSON | `runMcp` writes JSON-RPC lines to stdio, ends stdin, and splits stdout back into lines | one session record per scenario: the exact input lines, one canonical output line per response, normalized stderr, and the exit code; dynamic values are replaced; only the `tools/list` response has its keys, including the envelope, sorted recursively because that order is not semantic, every other line keeps its order, tool result text payloads keep their order, and error text is byte-for-byte |
| HTTP fixtures | `startServer` runs the real `curved serve` binary on a reserved loopback port, and `captureResponse` records each response; the edge cases run the same binary with `CURVED_WEB_DIST` pointing at a fixture dist, then at a missing dist path; `crates/curved/tests/http_static.rs` pins the same static contract at the binary level | request id, method, path, and auth lane plus status, allowlisted response headers, and the normalized JSON or text body, in request order |
| SSE transcript | `http-sse.test.ts` starts `curved serve` on a throwaway database, signs in with the UI token, seeds a project and an issue through the HTTP API, and reads the stream with a local frame reader instead of `captureResponse` | case id, status, and allowlisted headers plus either the normalized JSON body or the exact `\n\n`-delimited frames, in case order: the two cookie-only 401s, the non-GET and trailing-slash 404s, the exact stream headers, the `ready` frame, and the `issues_changed` frame carrying the bare project id |

Neither the goldens nor the harness replace real SQL: the invariants the product
depends on are enforced in Postgres, so the harness never mocks the database
layer. There is no dual-database differential; the frozen corpus replays the
same contract through the Rust binary.

## Golden layout

Generated goldens live under the `test/parity` tree:

```text
test/parity/
  golden/
    cli.json
    mcp.json
    http-api.json
    http-edge.json
    http-sse.json
  fixtures/cli/comment.md
  lib/
  cli.test.ts
  mcp.test.ts
  http-api.test.ts
  http-edge.test.ts
  http-sse.test.ts
  core.test.ts
  divergences.toml
```

Each golden file is one ordered JSON transcript for one surface: `cli.json`
holds the 36 catalog paths plus every case's argv, exit code, stdout, and
stderr; `mcp.json` holds the per-scenario session records; `http-api.json` and
`http-edge.json` hold the captured response sequence in request order;
`http-sse.json` holds the ordered SSE cases, each with its status, allowlisted
headers, and either the normalized JSON body or the exact stream frames.

The text inside those files is never compared as raw bytes as a whole.
`checkTextGolden` compares a supplied string against the named file exactly.
`checkJsonGolden` canonicalizes only the outer golden container: `stableJsonText`
recursively sorts object keys, writes two-space JSON with one trailing newline,
and the check parses both sides and diffs the values, so key order inside the
container is not contract. Transcript payloads (CLI stdout and stderr, HTTP
bodies, MCP output lines) are stored as strings inside that container and were
normalized before storage; their internal order is preserved, so CLI `--json`
field order and HTTP body field order are still enforced by the exact string
comparison.

A golden file is written only when the generator runs with `PARITY_UPDATE=1`,
and a missing file outside that mode is a failure, not a silent create. The path
helpers in `test/parity/lib/golden.ts` refuse absolute paths and any name that
escapes the golden root.

## Commands

- `npm run parity` replays every case against the Rust implementation: the CLI
  corpus through the `curved` binary, the MCP corpus through the `curved mcp`
  process, and the HTTP corpus, the static edge cases, and the SSE transcript
  through `curved serve`. This is the gate; it never rewrites a file. The
  native static contract is also gated by `crates/curved/tests/http_static.rs`
  under `cargo test`.
- `npm run parity:generate` sets `PARITY_UPDATE=1` for the same run and
  regenerates the MCP golden and the HTTP goldens (including `http-sse.json`)
  from the Rust implementation. The CLI corpus is frozen and the generator
  leaves `test/parity/golden/cli.json` untouched.

Both scripts run `node --test --test-concurrency=1 test/parity/*.test.ts`, so
parity cases share one process order and one database server.

## SSE transcript

`test/parity/http-sse.test.ts` (label `http_sse`) replays the frozen
`http-sse.json` against `curved serve` on one throwaway database.

- The transcript is `{ "version": 1, "cases": [...] }`. Every case carries its
  `id`, `status`, allowlisted `headers`, and either the normalized `body` for a
  JSON response or the exact `frames` array for the stream. Case order is part
  of the contract.
- `sse.unauth` sends no credentials and `sse.bearer-only` sends only
  `Authorization: Bearer <UI token>`; both must return the exact 401
  `not_authenticated` JSON body, because the route authenticates by session
  cookie alone (`EventSource` cannot set headers).
- `sse.non-get` posts to `/api/events` and `sse.trailing-slash` reads
  `/api/events/` with a valid session cookie; both return the exact 404
  `not_found` "route not found" body.
- `sse.stream` signs in with the UI token, creates project `SSE` and one issue
  through the server under test, then opens the stream. It asserts status 200,
  the exact `content-type: text/event-stream; charset=utf-8`,
  `cache-control: no-cache, no-transform`, and `x-accel-buffering: no` values,
  no `content-length`, and no `retry:` directive. The first frame is exactly
  `event: ready\ndata: {}\n\n`. A human comment through the same server then
  produces exactly `event: issues_changed\ndata: <projectId>\n\n` with the bare
  decimal project id. Pings start one interval after ready and repeat every
  25 s, so the case never waits for one: the golden holds no ping or replay
  frame.
- A fresh reset database restarts identities, so the fixed `SSE` key always
  receives project id `1`; the test also asserts the frame id equals the id
  returned by project creation. The frame is recorded verbatim, not normalized.
- The test asserts the stream case read its frames from the server, so a
  mis-selected corpus cannot pass vacuously.

## Throwaway databases

Each scenario group creates a throwaway database on the `TEST_DATABASE_URL`
server (falling back to `DATABASE_URL`), named `curved_parity_<pid>_<epoch>`,
with an optional sanitized label appended. The helpers in
`test/parity/lib/db.ts` refuse to reset or drop any database whose name does not
start with `curved_parity_`, so the default `curved` and `curved_test`
databases are never touched.

- New databases are migrated with the Rust `curved migrate` binary through the
  parity CLI driver (`CURVED_CLI_BIN`, default `target/release/curved`) unless a
  group asks for an empty schema; the `migrate` CLI case does, so it can record
  the first run.
- `resetParityDatabase` truncates every public table except
  `schema_migrations` with `RESTART IDENTITY CASCADE`, so sequences restart and
  the migration ledger stays.
- The group's database is dropped when it finishes, and the caller's failure
  wins over a cleanup failure so an assertion is never masked by a drop error.

Determinism comes from fixed keys and the reset: a case that needs a specific
row starts from an empty schema rather than inheriting another case's state.

## Normalization and shape checks

Only values that are not part of the contract are replaced. `normalizeValue`,
`normalizeJsonText`, and `normalizeRawText` in
`test/parity/lib/normalize.ts` preserve JSON object and array order while
replacing:

| Value | Rule | Shape still asserted |
|---|---|---|
| timestamps | `YYYY-MM-DDTHH:mm:ss.sssZ` becomes `<timestamp>` | ISO-8601 UTC with millisecond precision |
| agent tokens | `crv_` followed by 32 base64url characters becomes `<token>` | prefix and length |
| session nonce | the `curved_session` value becomes `<nonce>` in cookies | 32 base64url characters; cookie attributes stay |
| WebAuthn challenge id | a 32-character base64url `challengeId` becomes `<nonce>` | length |
| WebAuthn challenge | a 32-character base64url `challenge` becomes `<nonce>`; a 43-character base64url `challenge` becomes `<challenge>` | length |
| response headers | lowercased and allowlisted | `content-type`, `cache-control`, `set-cookie`, `location`, and the other contract headers survive; `date`, `content-length`, `connection`, `keep-alive`, and `transfer-encoding` are dropped |

Shape checks are strict: a `crv_` or `curved_session=` value with the wrong
shape is rejected instead of being silently normalized, so a real contract
change cannot hide behind the normalizer. Error codes and messages are never
normalized; `agent_busy`, `illegal_transition`, `forbidden_transition`,
`validation`, `not_found`, `not_authenticated`, and `no_ready_issue` are
asserted literally.

## Divergence allowlist

The checked-in `test/parity/divergences.toml` records intended, reviewed
differences between the frozen recording and the Rust implementation. The
recording came from the retired Node implementation, so these are historical
gaps that the replay preserves rather than new differences. A case not listed
must match exactly; an unlisted difference fails the replay. Each entry names
the surface, the case, the field, the expected (recorded) and actual (Rust)
observations, and the SPEC decision that authorizes it. Observations are exact
strings unless they use the small shape vocabulary (`<empty>`, `<help-output>`,
`<applied-lines>`, `<version-list>`); those classes still pin the direction and
the observable shape. Adding or widening an entry is a reviewed change, never a
local escape hatch, and normalization is not a substitute for an entry. The CLI
replay compares each case and field through this allowlist, and the migration
case replays the `curved migrate` output.

| Surface | Case | Difference | Authority |
|---|---|---|---|
| `cli` | `help-with-invalid-port` | The retired Node CLI validated every server-only variable eagerly, so a bad `PORT` aborted with exit 1 and empty stdout; the Rust CLI validates lazily, so the command or `--help` runs normally | SPEC decision 19 |
| `migration` | `migrate-output` | The retired standalone Node runner printed one `applied <version>` line per file; the merged `curved migrate` prints the comma-joined versions once, or `already up to date` | SPEC decision 7 |

`acceptDifference` accepts only the recorded direction: equal values never need
an entry, and the reverse direction is a failure. The parser loads the TOML
subset once per process and rejects an entry that is missing a required key.

## Binary selectors

The harness runs the current implementation by default and can be pointed at
another build without changing test code:

| Variable | Selects | Default |
|---|---|---|
| `CURVED_CLI_BIN`, `CURVED_CLI_ARGS` | the CLI binary and its leading argv | `target/release/curved` and empty argv |
| `CURVED_MCP_BIN`, `CURVED_MCP_ARGS` | the MCP stdio binary and its leading argv | `target/release/curved` and `["mcp"]` |
| `CURVED_RS_BIN`, `CURVED_RS_ARGS` | the server binary and its leading argv for the HTTP and SSE tests (the acceptance harness points it at its own build) | `CURVED_CLI_BIN` (default `target/release/curved`) and `["serve"]` |

The `*_ARGS` values accept a JSON array of strings or a whitespace-separated
list; an empty value falls back to the default argv. Unset `CURVED_CLI_ARGS`
means empty leading argv, the Rust binary's calling convention, so
`CURVED_CLI_BIN` alone replaces the binary and appends no retired entrypoint
argument. The HTTP and SSE tests start `curved serve` from `CURVED_RS_BIN`
(default `CURVED_CLI_BIN`) with the `serve` subcommand; there is no separate
Node server selector. Child processes receive a minimal environment (process
basics plus `DATABASE_URL`, the Curved tokens and WebAuthn settings, and caller
overrides), and `PORT` is never inherited because the server helper reserves its
own loopback port.

## CI gate and regeneration policy

`.github/workflows/verify.yml` runs a `Parity` job on every push and pull
request to `working` and `main`, with the same Postgres 18 service and
`DATABASE_URL` / `TEST_DATABASE_URL` as the `Verify` job. It installs, builds
`web/dist`, builds the Rust binary with
`cargo build --release --locked --package curved` (the release build embeds that
tree), and runs `npm run parity` with `CURVED_CLI_BIN` pointing at
`target/release/curved`; `deploy` needs all required jobs, so a red replay stops
a promotion merge before it reaches the host. `working` branch protection
requires `Verify`, `Parity`, and `Rust` (see `scripts/configure-github.sh`).

Regeneration follows the same review path as code:

1. Change the contract and the corresponding implementation in one pull request.
2. Run `npm run parity:generate` locally and review the MCP and HTTP golden
   diff. The MCP golden and the HTTP goldens, including `http-sse.json`, are
   recorded from the Rust implementation. The generator is the only writer;
   never edit a golden by hand, and it never rewrites the frozen CLI corpus.
3. Commit the regenerated goldens with the contract change. A golden change
   without a contract change is a defect, not an update.
4. `npm run parity` must pass on the replay before the pull request merges.

The CLI corpus is immutable reference data now that the Node CLI is retired:
the replay against the Rust binary is the whole guard for that surface, and no
generator ships to rewrite `test/parity/golden/cli.json`.
