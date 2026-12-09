# Parity harness

The parity harness freezes the reference behavior for the Rust port described by
the Rust rewrite migration and testing plan. The test code lives in
`test/parity/`; every case drives a real entry point as a black box (a spawned
CLI, an MCP stdio process, the HTTP server over a loopback port, or the
in-process `createApp` handler) instead of calling application functions
directly.

The CLI corpus was recorded from the Node CLI before the Phase A cutover retired
it, and is now frozen reference data replayed against the Rust `curved` binary.
The MCP corpus is now recorded from the Rust implementation (`curved mcp`) and
replayed against it; the HTTP corpus is still generated from Node, so the
goldens stay Node-recorded, but is also replayed with the B1 read cluster, the
B2 session slice, the B3 project and feature write slice, the B4 issue write
slice, the B5 agent flow (issue transition, comments, relations, block, release,
and claim-next), the B7 GitHub webhook (signed deliveries served by Rust,
with the non-POST exact path and the trailing-slash `POST` staying on Node; a
`GET`/`HEAD` of the trailing-slash form belongs to the B9 static slice, see
[Mixed-owner replay](#mixed-owner-replay)), and the B10 passkey routes
(`/api/passkeys*` and `/api/session/passkey*`, with Node the fallback). The B9
static SPA is served
natively for top-level `GET`/`HEAD` outside the API and webhook branches;
`http-edge.test.ts` records the static cases from Node into `http-edge.json`
and then replays the same requests against the real `curved serve` through
`CURVED_WEB_DIST`, first with the fixture build and then with a missing dist,
so the Rust-owned responses must match the frozen golden exactly. The
binary-level contract is also pinned by `crates/curved/tests/http_static.rs`. The SSE stream has a separate
differential: `http-sse.test.ts` records `GET /api/events` from Node into
`http-sse.json` and replays the identical dialogue against Rust in normal mode,
see [SSE differential](#sse-differential). Goldens are reviewed like code and
never hand-written.

## Evidence classes

The harness records four kinds of evidence.

| Class | What is driven | What is compared |
|---|---|---|
| CLI transcripts | `runCli` in `test/parity/lib/command.ts` spawns the Rust `curved` binary (default `target/release/curved`, selected by `CURVED_CLI_BIN`) with a fixed argv list, a throwaway `DATABASE_URL`, and a seeded agent token | argv, exit code, and normalized stdout and stderr, stored as exact strings; human output is byte-for-byte after `normalizeRawText` replaces only timestamps, tokens, and session cookies, while `--json` stdout is parsed through `normalizeJsonText` (object and array order preserved, two-space indent, trailing newline) and the resulting string is compared exactly, so field-order changes fail |
| MCP NDJSON | `runMcp` writes JSON-RPC lines to stdio, ends stdin, and splits stdout back into lines | one session record per scenario: the exact input lines, one canonical output line per response, normalized stderr, and the exit code; dynamic values are replaced; only the `tools/list` response has its keys, including the envelope, sorted recursively because that order is not semantic, every other line keeps its order, tool result text payloads keep their order, and error text is byte-for-byte |
| HTTP fixtures | the `http` API cases use `startServer` to run the real server on a reserved loopback port, plus a second Rust server for the mixed-owner replay; the `http` edge cases call `createApp` in-process against a temporary `web/dist`, and `captureResponse` records each response. The B9 static cases are shared between the Node capture and a second `http edge static golden from rust` test that starts the real `curved serve` with `CURVED_WEB_DIST` pointing at the same fixture dist, then at a missing dist path; `crates/curved/tests/http_static.rs` pins the same contract at the binary level | request id, method, path, and auth lane plus status, allowlisted response headers, and the normalized JSON or text body, in request order |
| SSE transcript | `http-sse.test.ts` starts the Node oracle and, outside `PARITY_UPDATE=1`, the Rust server on the same throwaway database, signs in with the UI token, seeds a project and an issue through the HTTP API, and reads the stream with a local frame reader instead of `captureResponse` | case id, status, and allowlisted headers plus either the normalized JSON body or the exact `\n\n`-delimited frames, in case order: the two cookie-only 401s, the non-GET and trailing-slash 404s, the exact stream headers, the `ready` frame, and the `issues_changed` frame carrying the bare project id |

The golden classes are the guard. The dual-database differential retired with
the Node CLI in Phase A, and the frozen CLI corpus replays the same contract
through the Rust binary. Neither replaces real SQL: the invariants the product
depends on are enforced in Postgres, so the harness never mocks the database
layer.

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

- `npm run parity` replays every case against the current implementation: the
  CLI corpus through the Rust binary, the MCP corpus through the Rust `curved
  mcp` process, the HTTP corpus through Node, the HTTP read, session,
  project/feature write, issue write, agent-flow, passkey, and GitHub webhook
  slices through the mixed-owner replay, the static SPA cases through the
  `http-edge.test.ts` Rust replay, and the SSE differential through both the
  Node oracle and the Rust server. This is the gate; it never rewrites a file.
  The native static adapter is also gated separately by
  `crates/curved/tests/http_static.rs` under `cargo test`.
- `npm run parity:generate` sets `PARITY_UPDATE=1` for the same run and
  regenerates the HTTP goldens (including `http-sse.json`) from the Node oracle
  and the MCP golden from the Rust implementation; the mixed-owner replay and
  the Rust half of the SSE differential are skipped in that mode because the
  HTTP goldens are recorded from Node only. The CLI corpus is frozen and the
  generator leaves `test/parity/golden/cli.json` untouched; the generator is
  deleted once Node is retired.

Both scripts run `node --test --test-concurrency=1 test/parity/*.test.ts`, so
parity cases share one process order and one database server.

## Mixed-owner replay

The HTTP corpus has a second scenario in the same file,
`http-api.test.ts` (`http api mixed-owner parity`, label
`http_api_mixed_owner`), that replays the same frozen `http-api.json` dialogue
against a mixed-owner stack. It is on by default in `npm run parity`; only
`PARITY_UPDATE=1` skips it, because the goldens are recorded from the Node
oracle alone.

- One throwaway database. The Node server owns every request the Caddy matchers
  do not claim and the rest of the dialogue; the Rust server, started with
  `rustServerCommand()` (the `curved serve` argv), owns the corpus's ids for the
  `@reads` paths (`/api/me`, `/api/ready`, `/api/projects`,
  `/api/projects/*`, `/api/issues`, and `/api/issues/*`), for
  the `@session` matcher, which is `POST` and `DELETE` on exactly
  `/api/session` with no prefix match, for the `@passkeys` and
  `@passkey_session` matchers, which claim every method on `/api/passkeys*`
  and `/api/session/passkey*`, for the `@writes` matcher, which is `POST` on
  exactly `/api/projects` plus `POST`, `PATCH`, and `DELETE` under
  `/api/projects/*`, and for the issue
  write and agent-flow matchers below; GET on those paths still matches
  `@reads`, so the project, feature, and issue reads keep the B1 owner. The
  `@webhook` matcher is separate: only `POST` on exactly `/webhooks/github` goes
  to Rust; every other method and the trailing-slash form stay on Node. Rust ids
  go to Rust and every other id to Node, so a write in the dialogue is
  immediately visible to the native reads through the shared database.
- The B4 issue writes follow the same rule: `@issue_create` is `POST` on
  exactly `/api/issues`, `@issue_patch` is `PATCH` on
  `^/api/issues/[^/]+$`, and `@issue_actions` is `POST` on
  `^/api/issues/[^/]+/(labels|unblock)$`; all three go to `ISSUES_UPSTREAM`.
  The matchers are exact, so the transition, comments, relations, block, and
  release actions belong to the B5 agent flow below, and a path with more
  segments or any other method stays with the Node fallback; GET on the issue
  paths still matches `@reads`, so issue reads keep the B1 owner.
- The B5 agent flow follows the same rule: `@agent_flow` is `POST` on
  `^/api/issues/[^/]+/(transition|comments|relations|block|release)$`,
  `@agent_flow_delete` is `DELETE` on
  `^/api/issues/[^/]+/relations/[^/]+$`, and `@claims` is `POST` on
  exactly `/api/claims/next`; all three go to `AGENT_UPSTREAM`. These matchers
  are exact too, so a deeper path, the `labels` and `unblock` actions (which
  belong to the B4 issue writes), any other method, and GET on the issue paths
  keep their earlier owner; the claim route is a single literal path, so a
  deeper `/api/claims/...` path also stays on Node.
- The dialogue records the session slice end to end: a wrong-token
  `POST /api/session` that returns 401 and sets no cookie, the successful login,
  and at the very end the logout that clears the cookie plus a post-logout
  `GET /api/me` that is rejected, proving the session row is gone. The
  mixed-owner run sends the corpus's POST and DELETE `/api/session` ids to Rust
  and the post-logout read id to Rust with them.
- The write cluster covers the project and feature dialogue: project create
  including the duplicate-key conflict, the empty and key-rejecting patches, an
  explicit null field versus an absent one, archive followed by restore, delete
  with the wrong confirmKey and the second delete, feature create numbering per
  project with the planned default, the human-only move with its agent
  rejection, the closed-graph legal and illegal moves, and the 404 path edges
  for an extra segment and a non-numeric or zero feature number. Each request
  goes through the same `call`/`rawCall` helpers and auth lanes as the Node-only
  recording, so a project or feature write takes the Rust path and the
  responses still compare against the Node golden.
- The issue write dialogue exercises the four B4 routes end to end: create by
  human and by agent plus the spec rejection and the missing title, the human
  title patch with the project-change and agent rejections, the human label
  replacement with the agent rejection, and the unblock agent rejection
  followed by the human success. Those exchanges are served by Rust, and the
  issue reads that follow the writes (`GET /api/issues/TAC-0004`,
  `GET /api/issues/NOPE-1`) keep the B1 owner.
- The agent-flow dialogue carries the B5 exchanges in the same replay: the
  human comment and its blank-body rejection, the relation add, idempotent add,
  remove, idempotent remove, and self-edge rejection, the five claim-next
  exchanges (first, busy, second, third, and no-ready), the block human
  rejection and agent success, the agent and human transitions plus the legal
  and illegal status moves, and the release human rejection and agent success.
  Every one of them is served by Rust, so the `@agent_flow`,
  `@agent_flow_delete`, and `@claims` matchers are exercised on both their POST
  and DELETE shapes.
- The B7 GitHub webhook slice follows the same rule: `POST /webhooks/github` is
  Rust-owned by the `@webhook` matcher on the exact path, which routes to
  `WEBHOOK_UPSTREAM` (default `app-rs:4747`); the mixed-owner replay keeps the
  trailing-slash `/webhooks/github/` and the non-POST form on Node because it
  models only the API matchers, while the deployed table gives a `GET`/`HEAD` of
  the trailing-slash form to the B9 static slice and keeps its `POST` on Node.
  The non-POST exact path stays on Node too, because the webhook matcher is
  method-scoped; Rust's own non-POST route 404 is covered directly in
  `crates/curved/tests/http_webhook.rs`, and `--webhook-node` (or
  `WEBHOOK_UPSTREAM=app:4747`) reverts the slice to the Node fallback. The
  dialogue sends an unsigned and a wrong-signature delivery (401), a correctly
  signed malformed body (400), an ignored push event and an ignored draft pull
  request, an opened non-draft that moves In Progress -> In Review as the git
  actor, its replay that is ignored and appends no event, and a closed merged
  pull request that moves In Review -> Done, following each move with
  `GET /api/issues/TAC-4` to prove the status and event history; the final
  `GET /webhooks/github` exercises the Node-owned non-POST route-not-found 404
  (the same constant body Rust returns for a non-POST request).
- The B10 passkey slice routes every method on `/api/passkeys` and
  `/api/passkeys/*` plus `/api/session/passkey` and `/api/session/passkey/*`
  to `PASSKEYS_UPSTREAM` (default `app-rs:4747`), and `--passkeys-node` (or
  `PASSKEYS_UPSTREAM=app:4747`) reverts it to the Node fallback. The dialogue
  sends the corpus's passkey ids to Rust: availability, the authenticated list,
  registration options and completion, deletion, and both login routes; the
  mixed-owner run counts those ids so every passkey request in the dialogue
  was served by the Rust server.
- Each response is captured exactly as in the all-Node scenario, and the whole
  ordered dialogue is compared against the one frozen `http-api.json`. The
  replay adds no golden and no divergence entry; a response that differs from
  the Node recording fails the same golden check. The scenario asserts at least
  one request took the Rust path, so a mis-selected corpus cannot pass
  vacously, and it counts the issue-write, agent-flow, and passkey ids to
  assert every one of them was served by the Rust server, and the webhook ids
  to assert every webhook POST reached Rust while only the non-POST route 404
  stayed on Node. The `http-api.json` golden itself stays Node-recorded:
  `npm run parity:generate` records the issue writes, the agent flow, the
  passkey dialogue, and the webhook dialogue from the Node oracle like every
  other HTTP step, and the mixed-owner replay only changes which server answers.

The static slice is not part of that mixed dialogue: its Node-recorded cases are
replayed against the real Rust server in `http-edge.test.ts` (`http edge static
golden from rust`), and its route ownership plus rollback direction are proven
by the acceptance stack below.

The B1, B2, B3, B4, B5, B7, B8, B9, and B10 edges themselves are proven
outside the parity harness, because the goldens describe responses, not which
process answered. The mixed-owner acceptance stack (`scripts/acceptance.mjs`)
starts Node, `app-rs`, and the pinned Caddy image with `deploy/routes.caddy`
and sends every HTTP leg through Caddy, with the read paths, the POST/DELETE
session routes, the project and feature writes, the issue
create/patch/label/unblock writes, the B5 agent flow, the B7 GitHub webhook, the
B8 event stream, the B9 SPA shell and static assets, and the B10 passkey routes
on `app-rs` by default. `scripts/acceptance.sh`
runs the gate once per matcher direction by default: the caller's flags (the
default route table), then `--session-node --skip-browser`, then
`--writes-node --skip-browser`, then `--issues-node --skip-browser`, then
`--agent-node --skip-browser`, then `--webhook-node --skip-browser`, then
`--events-node --skip-browser`, then `--static-node --skip-browser`, then
`--reads-node --skip-browser`, then `--passkeys-node --skip-browser`, so each
matcher's rollback direction is checked
in on its own; passing `--reads-node`, `--session-node`, `--writes-node`,
`--issues-node`, `--agent-node`, `--webhook-node`, `--events-node`,
`--static-node`, `--passkeys-node`, `READS_UPSTREAM`, `SESSION_UPSTREAM`,
`WRITES_UPSTREAM`, `ISSUES_UPSTREAM`, `AGENT_UPSTREAM`, `WEBHOOK_UPSTREAM`,
`EVENTS_UPSTREAM`, `STATIC_UPSTREAM`, or `PASSKEYS_UPSTREAM` selects a single
direction.
Ownership is asserted from the per-process request log, not from a header: with
`CURVED_REQUEST_LOG=1` each app prints `<METHOD> <path> <status>`, and for every
read family in the matcher (`/api/me`, project detail, features, issue list,
issue detail, `/api/ready`), the session route's
`POST /api/session` and `DELETE /api/session` lines, the write cluster's
project create/patch/archive/delete and feature create/move families (including
the agent 403, the illegal 409, and the malformed-number 404), the issue
write families' create, PATCH (including the agent 403), label set/clear
(including the agent 403), and unblock success/400 families, the agent-flow
families' transition, comment, relation add/remove, block, release, and
claim-next lines, the passkey families' availability read, listing,
registration options, registration completion, deletion, login options, and
login completion lines (owned by `app-rs` by default, `app` under
`--passkeys-node`), the webhook families' signed 200 and unsigned 401 lines
on `/webhooks/github` (owned by `app-rs` by default, `app` under
`--webhook-node`), the event-stream `GET /api/events 401` probe line (owned by
`app-rs` by default, `app` under `--events-node`), and the static `GET / 200`
line (owned by `app-rs` by default, `app` under `--static-node`) while the
non-POST `GET /webhooks/github 404` and the
trailing-slash `POST /webhooks/github/ 404` stay in `app`, the gate requires
the exact line in the owning app's log within 5s and never in the other's, plus
a direct probe to the Rust port that appears only in `app-rs`'s log. The
project list is excluded because the Node healthcheck polls it.
`npm run smoke:compose` makes the same assertions from the deployed compose
logs for `/api/me`, project detail, `/api/ready`, and issue detail, plus the
session route's
`POST /api/session 200` and `DELETE /api/session 204` lines (the logout probe is
also checked for a 204, an empty body, and the cleared `curved_session` cookie),
the issue write families `POST /api/issues 201`, `PATCH /api/issues/SMK-1 200`,
and `POST /api/issues/SMK-1/labels 200`, the agent-flow lines
`POST /api/issues/SMK-1/transition 200`,
`POST /api/issues/SMK-1/relations 200`,
`DELETE /api/issues/SMK-1/relations/SMK-2 200`,
`POST /api/issues/SMK-1/comments 201`, and the human-rejected
`POST /api/issues/SMK-1/block 403`, `POST /api/issues/SMK-1/release 403`, and
`POST /api/claims/next 403` probes, the passkey probe lines
`GET /api/passkeys/available 200`, `GET /api/passkeys 401`,
`POST /api/passkeys/options 401`, `POST /api/passkeys 401`,
`DELETE /api/passkeys/smoke-missing 401`,
`POST /api/session/passkey/options 400`, and
`POST /api/session/passkey 401` in the `PASSKEYS_UPSTREAM` owner only, the
webhook leg's
`POST /webhooks/github 200` and `POST /webhooks/github 401` lines in `app-rs`
plus the trailing-slash `POST /webhooks/github/ 404` in `app`, the static
`GET / 200` line in the `STATIC_UPSTREAM` owner only, and the direct
owner probe only in `app-rs`.

## SSE differential

`test/parity/http-sse.test.ts` (label `http_sse`) freezes `GET /api/events`
against one throwaway database. `PARITY_UPDATE=1` records the transcript from
the Node oracle; normal mode runs the identical dialogue against Node and the
Rust server and compares each transcript with the one `http-sse.json`.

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
- In normal mode both runs reset the same database and the same golden is
  checked twice; a mismatch names the server (`node differs from
  http-sse.json`). The test asserts the stream case read its frames from each
  server, so a mis-selected corpus cannot pass vacuously. `PARITY_UPDATE=1`
  records from Node only and skips the Rust run.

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
differences between the Node reference and the Rust port. A case not listed
must match exactly; an unlisted difference fails the replay. Each entry names
the surface, the case, the field, the expected (Node) and actual (Rust)
observations, and the SPEC decision that authorizes it. Observations are exact
strings unless they use the small shape vocabulary (`<empty>`, `<help-output>`,
`<applied-lines>`, `<version-list>`); those classes still pin the direction and
the observable shape. Adding or widening an entry is a reviewed change, never a
local escape hatch, and normalization is not a substitute for an entry. The CLI
replay compares each case and field through this allowlist, and the migration
case replays the `curved migrate` output.

| Surface | Case | Difference | Authority |
|---|---|---|---|
| `cli` | `help-with-invalid-port` | The Node CLI validates every server-only variable eagerly, so a bad `PORT` aborts with exit 1 and empty stdout; the Rust CLI validates lazily, so the command or `--help` runs normally | SPEC decision 19 |
| `migration` | `migrate-output` | The standalone Node runner prints one `applied <version>` line per file; the merged `curved migrate` prints the comma-joined versions once, or `already up to date` | SPEC decision 7 |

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
| `CURVED_SERVER_BIN`, `CURVED_SERVER_ARGS` | the HTTP server binary and its leading argv | `node` and `src/composition/server.ts` |
| `CURVED_RS_BIN`, `CURVED_RS_ARGS` | the Rust server used by the mixed-owner replay, the static replay, and the SSE differential, and its leading argv | `CURVED_CLI_BIN` (default `target/release/curved`) and `serve` |

The `*_ARGS` values accept a JSON array of strings or a whitespace-separated
list; an empty value falls back to the default argv. Unset `CURVED_CLI_ARGS`
means empty leading argv, the Rust binary's calling convention, so
`CURVED_CLI_BIN` alone replaces the binary and appends no retired entrypoint
argument. The MCP selector now defaults to the Rust binary (`["mcp"]`); set
`CURVED_MCP_BIN=node` and `CURVED_MCP_ARGS='["src/composition/mcp.ts"]'` to
replay against the legacy Node oracle until CRV-50 retires it. The Node server
selector stays on its Node default for the Node-recorded corpus; the
mixed-owner replay, the static replay, and the SSE differential always start
the Rust server through `CURVED_RS_BIN`/`CURVED_RS_ARGS`. Child
processes receive a minimal environment (process basics plus `DATABASE_URL`, the
Curved tokens and WebAuthn settings, and caller overrides), and `PORT` is never
inherited because the server helper reserves its own loopback port.

## CI gate and regeneration policy

`.github/workflows/verify.yml` runs a `Parity` job on every push and pull
request to `working` and `main`, with the same Postgres 18 service and
`DATABASE_URL` / `TEST_DATABASE_URL` as the `Verify` job. It installs, builds
`web/dist`, builds the Rust CLI with
`cargo build --release --locked --package curved` (the release build embeds that
tree), and runs `npm run parity` with `CURVED_CLI_BIN` pointing at
`target/release/curved`; `deploy` needs both jobs, so a red replay stops a
promotion merge before it reaches the host. `working` branch protection requires
both `Verify` and `Parity` (see `scripts/configure-github.sh`).

Regeneration follows the same review path as code. The MCP golden is recorded
from the Rust implementation now that B6 landed; the HTTP corpus still comes
from Node:

1. Change the contract and the corresponding implementation in one pull request.
2. Run `npm run parity:generate` locally and review the MCP and HTTP golden
   diff. The MCP golden is recorded from the Rust `curved mcp` process; the
   HTTP goldens, including `http-sse.json`, still come from the Node oracle
   (the SSE differential skips its Rust half in that mode). The generator is
   the only writer; never edit a golden by hand, and it never rewrites the
   frozen CLI corpus.
3. Commit the regenerated goldens with the contract change. A golden change
   without a contract change is a defect, not an update.
4. `npm run parity` must pass on the replay before the pull request merges.

The CLI goldens are immutable reference data now that the Node CLI is retired:
the replay against the Rust binary is the whole guard for that surface, and no
generator ships to rewrite `test/parity/golden/cli.json`. The MCP corpus is
frozen to the reviewed Rust-recorded transcript and replayed against the Rust
implementation; the HTTP corpus freezes the same way once its Phase B slices
land.
