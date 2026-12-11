# 08 - Migration testing and cutover

Status: planning only. This document fixes the stage sequence, coexistence
mechanics, parity evidence, CI gates, and rollback for replacing the TypeScript
CLI and backend with Rust while `web/src` keeps working against the same API.

It aligns with `06-operations.md` (deployment/Caddy split), `07-rust-architecture.md`
(one `curved` binary, crate boundaries, `xtask arch`), `01-cli-parity.md`
(`CURVED_CLI_BIN`), and `09-frontend-contract.md` (the generated web contract).
Where this document chooses a sequence, it is authoritative; the product contract
stays `AGENTS.md:12-41` and `migrations/`.

## 0. The shippability rule

Every merged milestone leaves `main` releasable. Three rules make that true:

1. **One owner per route.** At any release, every HTTP route is served by exactly
   one process. A route never has two handlers and never has zero.
2. **Fallback is a routing flip.** Until Node is removed, any Rust prefix can be
   sent back to Node by reverting the `deploy/routes.caddy` snippet and reloading
   Caddy. Both processes keep running.
3. **The schema is owned once.** `migrations/*.sql` is the only DDL source. One
   runner applies it per environment per release, under the existing advisory lock
   (`crates/curved-postgres/src/migrate.rs:19,83-111`) and `schema_migrations` ledger
   (`migrate.rs:21-27`).

## 1. Cutover model

### 1.1 Phase A: CLI in one go

| Item | Before | After Phase A |
|---|---|---|
| Command resolution | `npm run cli` / the retired TypeScript CLI module (`package.json:29`) | one `curved` binary; `package.json` `cli` deleted |
| CLI code | `src/adapters/cli/`, `src/composition/cli.ts` | `curved-cli` + composition; TypeScript CLI files deleted |
| Server, MCP | Node | unchanged Node |
| Migrations | Node runner (deleted with B0) | local gates and deployment run `curved migrate`; B0's image carries `/curved` |
| Data | same Postgres, same rows | no migration, no backfill |
| Rollback | - | revert the commit and restore the npm script; no data action |

What "cut over" means for Phase A: the user-facing `curved` command is backed by
the Rust build, all CLI behavior is exercised through it by
`scripts/acceptance.mjs` and CI, and the Node CLI is deleted rather than kept as a
fallback. The binary is one artifact with the existing CLI verbs and exactly six
reserved subcommands: `serve`, `migrate`, `mcp`, `healthcheck`, `version`, and
`hmac` (`07-rust-architecture.md` D1).
`curved version` prints `<semver>+<git-sha>`, and tests select the binary with
`CURVED_CLI_BIN` (`01-cli-parity.md`).

On a clean machine install the binary as `curved`. On this workstation
`~/.local/bin/curved:189-194` is a tunnel/env wrapper; it now execs the Rust
binary for both branches (the MCP branch runs `curved mcp`), so do not overwrite
it. Pointing the CLI branch at the checkout binary
(`target/release/curved` or an installed `curved-bin`) was the Phase A step, and
B6 switched the `mcp` branch from Node to `curved mcp`. [Observed on this
workstation.] The B0 image carries `/curved` at its root, so host token minting is
`docker compose run --rm --no-deps -T app /curved agent add <name>` as in
`06-operations.md`; the workstation binary path remains an alternative for
operators without the image.

`curved migrate` is implemented and conformance-tested in Phase A. Local
`scripts/db.sh` and acceptance drive it in Phase A; at B0 the image carries
`/curved`, so the release migrates with `/curved migrate` in a one-shot
container. Exactly one runner executes per environment; the Node runner is
deleted with B0 and no fallback runner ships.

Phase A exit: `curved` passes the complete golden CLI corpus, the acceptance CLI
leg, and `./scripts/clean-state.sh`; the Node CLI files are gone from `main`.

### 1.2 Phase B: backend endpoint by endpoint

Caddy stays the only public edge. The existing Node server remains `app` (the
default); a second service `app-rs` runs the Rust image with the same env and
database. Caddy matchers send explicit prefixes to `app-rs` and fall back to
`app`. Both processes share `DATABASE_URL`, `CURVED_UI_TOKEN`,
`GITHUB_WEBHOOK_SECRET`, `COOKIE_SECURE`, the WebAuthn config, and `web/dist`;
they share no memory. Session rows, agent tokens, passkey challenges, and claims
live in Postgres, so either process can authenticate a request.

```
Caddy :443
  @rs_features path /api/projects/*/features
  @rs_issues   path /api/issues /api/issues/*
  @rs_ready    path /api/ready
  ...              -> app-rs:4747 (Rust)
  default          -> app:4747     (Node)
```

Route ownership lives in one checked-in snippet, `deploy/routes.caddy`, imported
by `deploy/Caddyfile`. Production sets `APP_UPSTREAM=app:4747` and
`APP_RS_UPSTREAM=app-rs:4747`; the acceptance stack sets both to its local ports.
Matchers are ordered most-specific first (nested features before the broader
projects prefix, `/api/events` before `/api/*`). A flip is a snippet change plus
`caddy reload`; rollback is the previous snippet plus `caddy reload`. The snippet
is the feature flag: there is no extra env toggle, so the deployed route set is
always the commit's route set. Because the Caddyfile is a mounted file,
`release.sh` must run an explicit
`docker compose exec -T caddy caddy reload --config /etc/caddy/Caddyfile` after
`up` (`06-operations.md` §6.2).

`/api/events` has one owner at a time. Either way both processes LISTEN the same
`issues_changed` channel (`migrations/0005_issue_notifications.sql`,
`0012_project_features.sql`), so a writer in one process wakes the subscribers in
the owner. The SPA reconnects every 1 s on error
(`web/src/adapters/realtime.ts:50-61`), so a reconnect that crosses a flip still
lands on a process that sees the same notifications.

Operational surfaces added by the binary: `curved healthcheck` for `app-rs`
(database ping plus listener check at B0, then the authenticated
`GET /api/projects` probe once that route is native), `curved version` for commit
parity, and `curved hmac` for `verify-host.sh` (secret never on argv). Each app
logs the requests it serves; acceptance reads both logs to prove ownership.

At the finish, Caddy's fallback moves to `app-rs`, Node is removed, and `app-rs`
is renamed `app` so the release, restore, and Caddy files keep their names
(`06-operations.md` §6.3).

During the transition one image carries both entrypoints: `app` runs the Node
server, `app-rs` runs `/curved serve`. The image tag `curved:<short>` therefore
identifies both processes for a commit. B11 removes the Node entrypoint and
runtime from the image.

A Rust proxy facade (Rust public, Node upstream) was considered and rejected: it
duplicates Caddy, adds a streaming/raw-body/static proxy to test, and puts the
route table in code. Caddy is already the edge and its split is the operations
plan.

### 1.3 Coexistence checklist

- [ ] Migrations run once, before either app starts, in a one-shot container
      (`deploy/release.sh`). At B0 that command is `/curved migrate`; the Node
      runner is deleted with the B0 image.
- [ ] The Rust runner matches the ledger, lexicographic order, one transaction per
      file, and `pg_advisory_lock(727274)`. The merged `curved migrate` reproduces
      the existing CLI verb's output: `already up to date\n` when nothing applies,
      otherwise the comma-joined applied versions (`v1, v2\n`). The standalone
      Node runner's per-line `applied <version>` output is retired with it.
- [ ] A schema change lands as expand/contract across two releases. No release
      adds a column that only one implementation can read.
- [ ] The Node handler for a native prefix is not edited. If the contract must
      change, it changes in both implementations and in the parity corpus in the
      same PR.
- [ ] Reads and writes of one resource move together; methods of one action are
      never split. A slice is the smallest unit that can be flipped back.
- [ ] The Caddy snippet is the only route-ownership source; no route is listed in
      two matchers, and the default handler catches everything else.
- [ ] Both apps are healthchecked before a matcher flips: `app-rs` and `app` via
      `curved healthcheck` at B0 (database ping plus listener), with `app`'s
      authenticated `/api/projects` probe still proving the Node edge.
- [ ] Any operation that stops the application for a restore stops both writers:
      `deploy/restore.sh` stops `app` and `app-rs` for a production restore, and
      the `--database` drill path leaves both running.
- [ ] The shared contract is one checked-in generated module,
      `web/src/domain/contract.generated.ts`, produced from the Rust domain by
      `cargo xtask contract` and pinned by fixtures on both sides before any
      `src/` file is deleted (`09-frontend-contract.md` §8).
- [ ] Release state records the commit; the image tag and the checked-in Caddy
      snippet prove the deployed code contains the expected routes.

### 1.4 Rollback matrix

| Point | Rollback action | Data/schema impact | Drill |
|---|---|---|---|
| Phase A | Revert commit; restore `package.json` `cli`; point the wrapper back at Node | none | CLI golden corpus rerun |
| B0 (Rust deployed, no public prefix) | Remove the `app-rs` matchers and reload Caddy; or stop `app-rs` | none | `compose-smoke` |
| Any native slice | Revert `deploy/routes.caddy` to the previous commit, `caddy reload`; both apps keep running | none | every slice exit runs this |
| Destructive schema change | Restore the pre-deploy backup (`deploy/restore.sh`, which stops both writers) then roll back the image | database restore | `smoke:backup`, `smoke:release` |
| B-final (Node gone) | Rebuild the last dual-service commit (`git checkout <sha> && ./deploy/release.sh`); the final compose no longer defines the Node `app` | schema must be backward compatible | one release after B-final |

`deploy/release.sh rollback <tag>` recreates containers but does not revert the
mounted Caddy snippet; a routing rollback needs
`git checkout <prev> -- deploy/routes.caddy` (or a revert) plus `caddy reload`
(`06-operations.md` §6.2). B0 and B-final are the two topology points with no
tag-only rollback; rehearse the rebuild path and never couple either to a schema
migration.

## 2. Endpoint-by-endpoint sequence

### 2.1 Standard slice exit criteria

A slice is done only when all of these hold:

1. Every Node test case touching the slice is either ported to a Rust test at the
   same seam or explicitly retired with a reason; no assertion is weakened
   (`ARCH.md:570-579`).
2. The differential corpus (section 3) is identical for status, headers, body,
   error code/message, and final database digest.
3. `npm run acceptance` is green twice: once with the slice on `app-rs`, once with
   the matcher reverted to `app` (the rollback drill).
4. Each process's request log shows the expected owner for every route in the
   slice: 100% `app-rs` in the enabled run, zero `app-rs` in the reverted run.
5. The release is shippable: `verify` green, image builds, and the previous
   Caddy snippet is a one-command rollback.

### 2.2 Slice order

The order below is the authoritative order for the migration. It supersedes the
suggested order in `06-operations.md` §6.2; 06 owns the Caddy/release mechanics,
while this document and `02-http-parity.md` own the sequence.

The order follows `02-http-parity.md` waves with two deviations: MCP is inserted
after the agent flow, and passkeys stay last instead of riding with session.
Reads come first because the read cluster includes `GET /api/me`, which proves
the auth context for humans, agents, and cookies without a write. Session creation
is a write and follows. Writes are clustered by resource. The agent flow
(transition, comments, relations, block/release/claims) is last among writes
because claim correctness depends on `FOR UPDATE SKIP LOCKED` plus the partial
unique index (`migrations/0013_claim_per_project.sql:1-8`). MCP reuses the same
application core after the agent flow. Webhook, SSE, and static are edge
surfaces. Passkeys are last because WebAuthn is the highest-risk crypto surface;
delaying a simple webhook behind passkeys would invert risk for no benefit.

The table is the dependency order, not a mandate to flip every route in a row at
once. A slice may ship as one release or split into smaller releases, as long as
each release is independently rollbackable by reverting its Caddy matchers and
methods of one action never split. `06-operations.md` prefers one prefix per
release; use that granularity when a read cluster is large enough to obscure
which route failed.

| # | Slice | Routes / process | Port tests from | DB paths exercised | Special exit |
|---|---|---|---|---|---|
| B0 | Foundation, no routes | `curved serve`, `curved healthcheck`, `curved migrate` | `crates/curved-testing/tests/migrate.rs`, `test/http.test.ts` helpers | migrations, pool, `schema_migrations` | schema catalog identical to the checked-in golden; no public prefix |
| B1 | Reads | `GET /api/me`, `/projects`, `/projects/:key`, `/projects/:key/features`, `/issues`, `/issues/:key`, `/api/ready`, `/api/passkeys/available` | `test/http.test.ts:162,301,330-846`, `test/projects.test.ts`, `test/feature-http.test.ts:203-251`, `test/issues.test.ts`, `test/agents.test.ts:191-309` | projects, issues, events, labels, relations, features, agents | 404-before-401; `allowedTransitions`; filters; progress/spec exclusions |
| B2 | Session | `POST/DELETE /api/session` | `test/http.test.ts:182-267`, `test/sessions.test.ts` | `auth_sessions` | cookie attributes, 204, revoked row |
| B3 | Project/feature writes | `POST/PATCH/DELETE /projects...`, feature create/move | `test/projects.test.ts:43-446`, `test/http.test.ts:330-597`, `test/feature-http.test.ts:143-327` | projects, issues, events, labels, relations, features; purge setting | delete cascade + key reuse; human-only moves; `issue_events` append-only |
| B4 | Issue writes I | `POST/PATCH /issues`, labels, unblock | `test/issues.test.ts`, `test/labels.test.ts`, `test/specs.test.ts` | issues, issue_events, labels, issue_labels | spec creation/PATCH rules; PATCH rejects `project`; label replacement |
| B5 | Agent flow | transition, comments, relations, block, release, claims | `test/transitions.test.ts`, `test/comments.test.ts`, `test/relations.test.ts`, `test/blocking.test.ts`, `test/agents.test.ts:360-414` | issues, issue_events, issue_relations, agents | actor matrix; `agent_busy`; idempotent relations; 50-run claim race |
| B6 | MCP stdio | `curved mcp`, 12 tools; wrapper `mcp` branch switches | `test/mcp.test.ts`, core suites | agents, projects, issues, events, relations, features | Landed: NDJSON transcript identical; Rust-recorded golden frozen; token errors exact; Node adapter is oracle-only until CRV-50 |
| B7 | Webhook | `POST /webhooks/github` | `test/github.test.ts:211+` | issues, issue_events | Landed: exact-path `POST` only (404 otherwise, before the secret), `503 webhook_not_configured` without a secret and before the body, 1 MiB cap, HMAC over the UTF-8 re-encoding with constant-time compare, replay ignored, `git` actor; Caddy matcher defaults to `app-rs` with `WEBHOOK_UPSTREAM=app:4747` rollback |
| B8 | SSE | `GET /api/events` | `test/sse.test.ts`, `test/event-hub.test.ts` | `LISTEN issues_changed`, triggers | Landed: cookie-only (bearer-only `401 not_authenticated` JSON), exact `text/event-stream; charset=utf-8`, `no-cache, no-transform`, `x-accel-buffering: no` headers with no retry, replay, or content-length, first frame `event: ready\ndata: {}\n\n`, one `event: issues_changed\ndata: <projectId>\n\n` per notification, a ping one interval after ready then every 25 s, one lazy `LISTEN` client per process, unsubscribe on disconnect, fresh `ready` after reconnect; Caddy `@events` matcher defaults to `app-rs` with `EVENTS_UPSTREAM=app:4747` rollback |
| B9 | Static | non-API GET/HEAD | `test/http.test.ts:1670-1716` | `web/dist` | Landed: native handler in `crates/curved-http/src/spa.rs` (decode failure/NUL/backslash/dot segment -> plain-text 404, index fallback, exact MIME/cache/content-length, `503` with `no-store`, HEAD without a body); release builds embed `web/dist` via `crates/curved-http/build.rs`, debug builds and `CURVED_WEB_DIST` read a directory; `crates/curved/tests/http_static.rs`, the Rust static replay in `test/parity/http-edge.test.ts`, the acceptance/browser static assertions, and container smoke prove byte identity; Caddy `@static` matcher defaults to `app-rs` with `STATIC_UPSTREAM=app:4747` rollback |
| B10 | Passkeys | `/api/passkeys*`, `/api/session/passkey*` | `test/passkeys.test.ts` | passkey_credentials, webauthn_challenges, auth_sessions | full browser registration + login; RP-ID binding |
| B11 | Retire Node | fallback to `app-rs`, delete Node service, rename `app-rs` to `app` | remaining Node suites already mapped | none | `src/` deleted; generated contract checked in |

B11 note: `web/src` imports `src/domain/{status,features,keys}.ts` today
(`scripts/check-architecture.mjs:88-100`), and `keys.ts` imports `errors.ts`.
Before deleting the first server file, generate and check in
`web/src/domain/contract.generated.ts` from the Rust domain with
`cargo xtask contract`, update the three web imports to source the shared status,
project status, priority, event-kind, actor-type, feature-status enums and
`PROJECT_KEY_PATTERN` from it, and add the fixtures on both sides described in
`09-frontend-contract.md` §8. There is no hand-copied contract directory. Then
`src/` is deleted entirely; no server tree is kept "just for types".

## 3. Parity harness

### 3.1 Oracles over time

While Node exists, run **live differential** tests: the same scenario against two
throwaway databases, one driven by Node and one by Rust. This catches validation,
SQL, and serialization drift. In parallel, **record golden transcripts** from the
Node implementation and commit them. After B11 the golden files are the only
regression oracle, so they must be generated and reviewed before each Node
handler is frozen.

Use live differential on PRs during the transition and golden replay on every PR
after Node is gone. Do not replace live differential with mocks: the SQL
invariants are the product (`ARCH.md:602`).

### 3.2 Surfaces and comparison

| Surface | Driver | Comparison | Why |
|---|---|---|---|
| CLI | argv list + `DATABASE_URL` / `CURVED_AGENT_TOKEN`, binary from `CURVED_CLI_BIN` | stdout bytes, stderr bytes, exit code | human tables and exit codes are contract (`docs/cli.md:5-13`) |
| CLI `--json` | same | recursively canonical JSON + exit code | key order is not contract |
| HTTP | request list in order | status, selected headers, canonical JSON body, final DB digest | SPA calls `JSON.parse` (`web/src/adapters/api-client.ts:62`) |
| Errors | same corpus | exact `{error:{code,message}}` and status | SPA reads code/message (`api-client.ts:74-78`); tests assert messages |
| MCP | NDJSON JSON-RPC, Rust `curved mcp` | canonical JSON, normalized ids, `tools/list` schema; frozen Rust-recorded transcript | stdio transcript is the agent contract |
| SSE | one stream per owner | cookie-only 401s, non-GET and trailing-slash 404s, the exact three stream headers, the `ready` frame, and one `issues_changed` frame with the bare project id (`test/parity/http-sse.test.ts`); no ping and no replay | `npm run parity` compares bytes and frames, not timing; Rust unit tests pin the 25 s ping (`crates/curved-http/src/sse.rs`) and `npm run smoke:compose` the flip |
| Static | `web/dist` files | SHA-256 of bytes + `content-type` + `cache-control` | assets are immutable (`src/adapters/static/spa.ts:25-29`) |
| Browser | `scripts/acceptance-browser.mjs` | PASS lines and DOM assertions at 390x844 | driver unchanged; only base URL moves |

### 3.3 Normalization rules

Byte-for-byte is required for CLI human output and static files. For structured
surfaces, normalize only values that are not contract:

| Field | Normalization | Must still assert |
|---|---|---|
| timestamps | replace `YYYY-MM-DDTHH:mm:ss.sssZ` with `<ts>` | ISO-8601 UTC shape and millisecond precision |
| date-only fields | compare as `YYYY-MM-DD` | no timezone shift |
| cookie nonce | replace the 32-char base64url value with `<nonce>` | name `curved_session`, `HttpOnly`, `SameSite=Lax`, `Path=/`, `Max-Age=2592000`, `Secure` when configured (`src/adapters/http/auth.ts:8,33-56`) |
| agent token | replace `crv_[A-Za-z0-9_-]+` with `<token>` | prefix, length, one-time display |
| JSON object keys | sort recursively | array order, types, null vs absent |
| `date` / `content-length` / `connection` headers | drop | `content-type`, `cache-control`, `set-cookie`, status |
| request log lines | drop from response diff; parse owner log separately | route and process owner |
| numeric ids | keep when the seed resets sequences; otherwise replace with `<id>` | key/number relationships |

Do not normalize error codes or messages. `agent_busy`, `illegal_transition`,
`forbidden_transition`, `validation`, `not_found`, `not_authenticated`, and
`no_ready_issue` are asserted literally (`src/adapters/http/errors.ts:5-16`).

### 3.4 Databases and fixtures

- Two throwaway databases per scenario, named `curved_parity_<pid>_<epoch>`.
  Refuse any other prefix, mirroring `test/helpers/db.ts:29-33` and the
  acceptance guard (`scripts/acceptance.mjs:3173-3175`).
- Apply migrations with the reference runner, then
  `test/parity/fixtures/<case>.sql`. Fixtures are plain SQL so neither
  implementation is the oracle. Use fixed keys, numbers, and timestamps where
  possible; `TRUNCATE ... RESTART IDENTITY` between replay cases.
- Compare final state with per-table `SELECT ... ORDER BY <pk>` dumps and a
  deterministic digest. Include `schema_migrations`, sequences, and the claim
  columns. Exclude `applied_at` or normalize it.
- Keep the acceptance guard tables (`scripts/acceptance.mjs:22-31`) as a second
  line of defense against writing the default `curved` database.
- The pre-B0 schema comparison is recorded: migrating two empty databases with
  the Node runner and the Rust runner produced identical `schema_migrations`
  version rows and `pg_dump --schema-only` output, and
  `crates/curved-testing/tests/migrate.rs` now pins the catalog against the
  checked-in golden. The SQL files are the same; the runner must not change the
  resulting schema.

### 3.5 Concurrency and race cases

Port these as multi-connection tests, not sequential ones:

- 25 concurrent issue creations allocate distinct sequential keys
  (`test/issues.test.ts:205`).
- Concurrent human moves of one `todo` issue settle one success and one
  `illegal_transition` (`test/transitions.test.ts:392`).
- Claim: N agents against one ready issue produce one winner; a second claim in
  the same project returns `agent_busy`; a claim in another free project succeeds
  (`test/agents.test.ts:360-414`).
- Migration: two runners at once apply each file once
  (`crates/curved-testing/tests/migrate.rs`).

For claim, assert the invariant set, not which agent wins; the winner is
scheduler-dependent.

### 3.6 Browser evidence and the mixed-origin stack

Keep `scripts/acceptance-browser.mjs` unchanged. It drives the built SPA through
`ACCEPTANCE_BASE_URL` and prints `PASS browser:` lines
(`scripts/acceptance.mjs:2978-3043`). Because the browser leg includes passkeys
and session login, it needs one origin that reaches both owners until B10. The
acceptance orchestrator therefore starts three processes for a mixed run: Node
`app`, Rust `app-rs`, and the pinned `caddy:2.10-alpine` Docker image run with
`--network host` and a generated test config that imports
`deploy/routes.caddy`; the browser and HTTP base URLs are Caddy's port, and every
HTTP/SSE/browser request goes through Caddy so routing is exercised. Both apps
receive the same UI token, webhook secret, `CURVED_WEBAUTHN_ORIGINS` for the Caddy
origin, and RP ID; otherwise cookie and passkey flows diverge by port. Wait for
Caddy to answer `/api/projects` (401 without a bearer, 200 with one) before
starting the browser.

The acceptance site is plain `http://localhost:<port>` with `auto_https off` and
no TLS; `localhost` is a secure context, so the WebAuthn leg and the cookie
attributes work unchanged, while browser TLS stays covered by
`scripts/compose-smoke.sh` and `deploy/verify-host.sh`. Docker is already
mandatory for the acceptance Postgres, so the pinned image adds no host
prerequisite, and it matches the version production runs. This is decided:
acceptance uses `caddy:2.10-alpine` through Docker, never a host `CADDY_BIN`. For
a Rust-only final run, start only `app-rs` and point the driver at it. A browser
failure blocks the slice even if the HTTP differential is green.

### 3.7 Proposed commands

```sh
npm run parity:generate        # record the MCP golden from Rust, the HTTP golden from Node (transition only)
npm run parity                 # replay golden CLI + MCP + HTTP against Rust
npm run parity:live            # live dual-database differential
npm run acceptance -- --skip-browser
npm run acceptance              # browser included, mixed stack
```

`parity:generate` is deleted at B11; the golden files stay.

### 3.8 Documented divergences

The differential compares Node and Rust byte-for-byte, so an intended behavior
change would otherwise fail by design. The harness carries a checked-in
allowlist at `test/parity/divergences.toml`: a case not listed must match
exactly, and a listed case may differ only in the direction and field recorded.
Each entry names the surface, the case, the expected Node and Rust observations,
and the SPEC decision that authorizes it. Adding or widening an entry is a
reviewed change, never a local escape hatch; normalization rules (section 3.3)
are not a substitute.

Current entries:

| Surface | Case | Intended divergence | Authority |
|---|---|---|---|
| CLI | every command and `--help` under an invalid server-only env (`PORT`, `COOKIE_SECURE`, WebAuthn values) | Node validates config eagerly and aborts with exit 1 and empty stdout (`src/composition/cli.ts:9` -> `config.ts:137-138`); Rust validates lazily, so the command runs or `--help` prints normally | SPEC decision 19 |
| Migration output | standalone Node runner vs `curved migrate` | The Node runner prints one `applied <version>` line per applied file; `curved migrate` reproduces the CLI verb, printing `already up to date\n` or the comma-joined versions (`v1, v2\n`) | SPEC decision 7 |

The migration entry records the retired standalone Node runner's output; the
merged `curved migrate` matches the existing CLI verb, and deploy and acceptance
never parse the retired per-line output. Any further intended divergence must be
added here in the same PR that introduces it.

## 4. CI plan

### 4.1 Pull requests during the transition

| Job | Runs on | Contents |
|---|---|---|
| `verify-web` | every PR | Node 26, `npm ci`, typecheck (server+web until B11, then web only), `build:web`, `check:docs`, web-only `check:arch`, `npm test` (remaining Node suites; after B11 only the contract and web/tooling tests) |
| `verify-rust` | every PR | Postgres service; `npm ci` + `build:web` first (the release build embeds `web/dist`), then `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask arch`, `cargo xtask contract --check`, `cargo build --release --locked` |
| `parity` | every PR | Postgres service, both builds, golden replay + live differential, acceptance with `--skip-browser` on the current stack (Node-only before B0, mixed Caddy stack after) |
| `browser` | `main`, and PRs labeled `browser` | full acceptance including `acceptance-browser.mjs` |
| `deploy` | `main` only, after the above | existing SSH release; added parity checks below |

The current `verify` job runs typecheck, architecture, docs, tests, and web build
only (`.github/workflows/verify.yml:52-83`) and does not run acceptance. Keep Node
26 and `npm ci` because the SPA, Vite, and the docs checker stay Node
(`06-operations.md` §4.1). Replace the backend half of `npm test` with
`cargo test`; keep the frontend contract test as the one outliving Node test.
The migration adds acceptance to PRs because a route can now be served by either
stack; the browser leg stays off the default PR path for runtime reasons until
the final cutover, then becomes required on `main` at minimum. Either keep one
aggregating required status or mark every new job required; a job that runs but
does not block the merge is not a gate. `deploy` must `needs` every required job.

### 4.2 Caching and services

- `Swatinem/rust-cache@v2` keyed on `Cargo.lock`, workspace `target/`; keep the
  npm cache. Cache `~/.cargo/registry` and `target` separately.
- Keep the Postgres 18 service and the same `DATABASE_URL` /
  `TEST_DATABASE_URL` (`verify.yml:37-50`).
- Use `sqlx` runtime queries, never `query!` macros, so the release build does
  not need a live database or an offline `.sqlx` cache (`07-rust-architecture.md`
  §2).
- Pin the Rust toolchain (`rust-toolchain.toml`, Rust 1.88 per `07`).
- Split `verify` instead of extending one job: the current `verify` has a
  20-minute timeout (`.github/workflows/verify.yml:30`). Give `parity` and
  `browser` their own timeouts and `needs` edges.
- Keep checkout, the main guard, `setup-node`, and `npm ci` as separate steps in
  every job that needs them; the Rust job adds `dtolnay/rust-toolchain` and the
  cache step. Build `web/dist` before any Rust step that embeds it
  (`06-operations.md` §4.1).
- The mixed acceptance stack runs the pinned `caddy:2.10-alpine` image through
  Docker, so `parity` and `browser` need no host Caddy binary or setup action.
  Pin the same version as the production compose stack (`caddy:2.10-alpine`).

### Architecture check

`scripts/check-architecture.mjs` keeps the web rules only; the backend `src/**`
rules are retired with the tree. The Rust fence is `cargo xtask arch` over
`cargo metadata`, asserting the workspace edges in `07-rust-architecture.md`:
domain depends on no internal crate, application depends on domain, adapters
depend on application (+ domain), and only composition may use all. Any
adapter-to-adapter edge, or a postgres import from `curved-http`, fails.

### 4.4 Deploy proves deployed-commit parity

`deploy/release.sh` writes `tag`, `sha`, and `at` atomically, and
`deploy/agent-preflight.sh` compares a local `HEAD` to that `sha`. Add three
post-release checks to the deploy job:

1. Read `/srv/curved/release-state` over SSH and fail unless `sha=` equals
   `${GITHUB_SHA}` (short or full, resolved).
2. Run `docker compose ... exec -T app-rs /curved version` and fail unless its
   embedded commit equals `sha=`.
3. On the host, compare `deploy/routes.caddy` and `deploy/Caddyfile` to
   `git show HEAD:<path>`, and check the `app-rs` image tag is `curved:<short>`.
   A mismatch means Caddy is routing a file or image that is not the deployed
   commit.

The existing public HTTPS probe remains the last gate before `curved:latest`
moves (`docs/operations.md:326-352`). No public owner header is added; the
checked-in snippet plus process logs are enough.

## 5. Gate changes

Any artifact not listed here is unchanged. "Edit" means assertions stay and the
command or fixture changes; nothing is deleted to make a step pass.

The acceptance orchestrator changes in five places: `runCli` uses
`CURVED_CLI_BIN` instead of `process.execPath`
(`scripts/acceptance.mjs:405`); `mcpLeg` spawns `curved mcp` (`:1287`);
`startServer` becomes a stack starter for Node + Rust + Caddy (`:1695`); the
database leg calls `curved migrate` (`:3212`); and the browser base URL becomes
Caddy's port. The throwaway-database guard, digest capture, shutdown order,
palette seed, webhook leg, and browser invocation stay as they are. The
server-ready contract is the exact line
`curved listening on http://127.0.0.1:<port>` (retired TypeScript server module `:39`);
both servers must print their own line, and a test asserts it.

| Artifact | Phase | Fate | Required change / reason |
|---|---|---|---|
| `package.json` `cli` | A | Retire | one `curved` binary replaces it |
| `package.json` `typecheck` | A → B11 | Edit | Keep `tsconfig.web.json`; server config is deleted at B11; Rust uses clippy |
| `package.json` `test` | A → B11 | Edit | Split `test:node` / `test:rust`; keep the frontend contract test |
| `package.json` `check:arch` | A, B11 | Edit | Web-only Node walker plus `cargo xtask arch`; retire backend rules |
| `package.json` `check:docs` | all | Keep | Top-level `docs/*.md` only; nested plan paths are not checked until they exist |
| `package.json` `check` | A → B11 | Edit | Composite reflects `test:node` + `test:rust` + both architecture checks |
| `package.json` `build` | A | Edit | `cargo build --release --locked` + `build:web` |
| `package.json` `db` | A | Edit | `scripts/db.sh` invokes `curved migrate` |
| `package.json` `acceptance` | A, B0 | Edit | Entry builds Rust, starts the mixed stack, runs the new harness |
| `package.json` `migrate` | A | Replace | `curved migrate`; the Node runner is deleted with B0 |
| `package.json` `start` | B11 | Replace | `curved serve` after Node is removed; until then it starts Node |
| `package.json` `mcp` | B6 | Replace | `curved mcp` |
| `package.json` `dev`, `build:web` | all | Keep | Vite/SPA toolchain remains |
| `scripts/init.sh` | A, B0 | Edit | Install/check/build include cargo; start command names the active server(s) |
| `scripts/db.sh` | A | Edit | already invokes `curved migrate` through `CURVED_CLI_BIN` |
| `scripts/acceptance.sh` | A, B0 | Edit | Build Rust and `web/dist`; keep `db.sh --no-migrate`; require Docker for the pinned Caddy image |
| `scripts/acceptance.mjs` | A, B0 | Edit | Binary, MCP, stack starter, migrate, base URL; add owner-log assertions |
| `scripts/acceptance-browser.mjs` | A | Keep | No transport assumptions; only the base URL moves |
| `scripts/clean-state.sh` | A | Keep | Already calls `init.sh` and prunes `target` (`clean-state.sh:36,84-96`); verify the new baseline |
| `scripts/check-architecture.mjs` | A, B11 | Edit | Keep web rules; remove backend rules when `src/` is deleted |
| `scripts/container-smoke.sh` | B0, B11 | Edit | `curved migrate` at `:199`; test `curved healthcheck`; assert the non-root user via `.Config.User`, not `id`; final image has no Node/`src/` |
| `scripts/compose-smoke.sh` | B0 | Edit | Two app services + Caddy split; keep every behavioral assertion and add one `app-rs` and one fallback owner check |
| `scripts/release-smoke.sh` | B0 | Edit | Expected `curved migrate` output at `:296` (`already up to date` or the comma-joined applied versions, never per-line `applied <version>`), `app-rs` start, explicit Caddy reload, rollback of both app services |
| `scripts/backup-smoke.sh` | B0, B11 | Edit | At B0 a production restore asserts stopping `app` and `app-rs`; B11 reverts to `app` after the rename. A drill always leaves the running services up |
| `scripts/webhook-smoke.sh` | all | Keep | Exercises `deploy/webhook.sh` only |
| `scripts/webhook-live.sh` | all | Keep | External behavior; Node usages are JSON parsing in the harness |
| `scripts/agent-smoke.sh` | all | Keep | Deploy helpers only; edit its fixtures only if `agent-preflight.sh` adopts the `curved version` check below |
| `scripts/provision-smoke.sh` | B0 | Keep, verify | Rerun after the Dockerfile/Caddy change; edit only where verifier output changes |
| `scripts/check-main-merge.sh` | all | Keep | Unrelated to the runtime |
| `deploy/agent-preflight.sh` | B11 | Edit (per 06) | Compare `curved version`'s embedded commit to the release state in addition to local `HEAD`; keep the tunnel probe. If not adopted, leave it unchanged |
| `deploy/routes.caddy` | B0-B10 | Edit | One matcher/handle block per slice, most-specific first; the only route table |
| `deploy/Caddyfile` | B0 | Edit | Import `routes.caddy` and replace the existing proxy handles; keep TLS/HSTS/compression/SSE rules |
| `deploy/docker-compose.yml` | B0, B11 | Edit | Add `app-rs` with `APP_RS_UPSTREAM` and a `/curved healthcheck` probe; mount `routes.caddy` into Caddy and pass both upstream env vars; remove Node and rename at B11 |
| `deploy/release.sh` | B0 | Edit | Build the image, migrate with `/curved migrate`, recreate `app` and `app-rs` and wait for the compose healthchecks, bring Caddy up and run `exec -T caddy caddy reload --config /etc/caddy/Caddyfile`, then run `exec -T app /curved healthcheck` and `exec -T app-rs /curved healthcheck`, then the public probe, tag, and state; rollback recreates both app services and reloads |
| `deploy/restore.sh` | B0, B11 | Edit | B0 stops both `app` and `app-rs` for a production restore and keeps both running for a `--database` drill; B11 reverts to `app` after the rename |
| `deploy/verify-host.sh` | B11 | Edit | HMAC via `exec app node -e` (`:1046`) becomes `/curved hmac`; distroless has no Node |
| `Dockerfile` | B0, B11 | Edit | Follow `06-operations.md` §5: Rust builder + web stage; the transition image serves both `app` (Node) and `app-rs` (`/curved`); B11 removes Node and its runtime |
| `.dockerignore`, `.gitignore` | A | Edit | Add `target/`; keep `crates/` in the build context |
| `.github/workflows/verify.yml` | A, B0 | Edit | Add `verify-rust`, `parity`, `browser`; deploy parity checks; keep main guard and deploy order |
| `rotate-ui-token.yml` | all | Keep | Calls `release.sh` and probes `POST /api/session`; the contract is unchanged |

Documentation that must change with the code (not gates, but part of done):
`AGENTS.md` current state and gates, `ARCH.md` layer map/testing policy,
`docs/api.md` HTTP examples and commands, `docs/development.md` commands and
acceptance description, `docs/cli.md` binary name, `docs/operations.md`
image/migrate/release order, `deploy/provisioning.md` migrate snippets,
`skills/curved-cli/SKILL.md` invocation and migrate instructions, and `README.md`
quick start. Verify `skills/curved-api/SKILL.md` carries no Node references; it
should only need verification, not edits.

## 6. Risk register

| Risk | L | I | Mitigation | Evidence |
|---|---|---|---|---|
| Data loss on project delete or restore | L | H | Pre-deploy backup always runs before build; transaction-local `curved.purge_issue_history` only; a production restore stops both writers; no destructive migration in the same release | `test/projects.test.ts:326-446`, `migrations/0010_project_delete.sql:55-77` |
| Divergent status/spec/actor validation | H | H | Port every edge case; differential corpus; DB constraints stay; one owner per route; delete Node only after parity | `test/transitions.test.ts`, `test/specs.test.ts`, `AGENTS.md:12-41` |
| Auth/cookie regression | M | H | Cookie attribute parity; invalid bearer wins over cookie; session hash/expiry exact; both apps read `auth_sessions` | `test/http.test.ts:182-330`, `src/application/sessions.ts:4`, `auth.ts:33-56` |
| WebAuthn parity | H | H | Stateless `curved-webauthn::Engine` behind the port (`07`); replay recorded browser bytes; single-use challenges and RP-ID binding; keep B10 last. `webauthn-rs` 0.5 was rejected: it requires a `Uuid` user id (changing the frozen `user.id` `Y3VydmVkLWh1bWFu`), hardcodes `requireResidentKey(false)`, and its ceremony state cannot fit the frozen 1024-char challenge column; the engine reproduces the option JSON and verifies Ed25519/ES256/RS256/ML-DSA-44 | `test/passkeys.test.ts:165+` |
| SSE split/reconnect | M | M | One owner at a time; both processes LISTEN the same channel; `ready` after subscribe; 25 s ping pinned by Rust unit tests; a fresh connection through the flipped `EVENTS_UPSTREAM` owner gets a fresh `ready` in `npm run smoke:compose` | `test/sse.test.ts:246-348`, `event-hub.ts:129`, `crates/curved-http/src/sse.rs`, `scripts/compose-smoke.sh`, `web/src/adapters/realtime.ts:50-61` |
| Static caching/MIME drift | M | M | SHA-256 assets; exact headers; traversal and 503 cases; Caddy compression unchanged | `test/http.test.ts:1670-1716`, `src/adapters/static/spa.ts:25-100` |
| Claim race | M | H | Same `FOR UPDATE SKIP LOCKED` shape; partial unique index; 50-run multi-agent differential; assert invariants | `migrations/0013_claim_per_project.sql`, `test/agents.test.ts:360-414` |
| Webhook HMAC/raw body | L | H | HMAC over raw bytes before parsing; constant-time compare; 1 MiB cap; replay ignored | `src/adapters/github/signature.ts:6-18`, `test/github.test.ts:211+` |
| Schema drift/two runners | M | H | One runner per environment; same lock/ledger/output; schema-dump conformance recorded before B0; expand/contract only | `crates/curved-postgres/src/migrate.rs`, `crates/curved-testing/tests/migrate.rs` |
| Dual-writer window (Phase A → B6) | H | M | HTTP writes stayed Node until their slice; the CLI unified in Phase A and MCP at B6; no schema change in the window; parity corpus and DB constraints were the guard | section 1.3, `test/issues.test.ts:205` |
| Caddy matcher mistake or unknown-path 404 | M | H | Matchers most-specific first; one snippet; unknown `/api` stays 404 from the default owner; owner-log assertion per slice | `02-http-parity.md` §12, section 2.2 |
| `deploy/routes.caddy` rollback not covered by tag rollback | M | H | Revert `deploy/routes.caddy` explicitly and `caddy reload`; rehearse before each slice; `release.sh` reloads after `up` | `06-operations.md` §6.2 |
| JSON/date serialization drift | M | M | Exact ISO-8601 milliseconds, date-only fields, null vs absent; canonical JSON diff; literal messages | section 3.3 |
| Performance regression in native routes | M | L | Keep the query shapes and counts (the labels listing budget stays), measure p95 on the read slice against Node before flipping, and keep the SSE 1 s bound; the database remains the bottleneck | `test/labels.test.ts` query budget, section 2.1 |
| Browser gate needs a mixed origin | M | M | Acceptance runs the pinned `caddy:2.10-alpine` image over `--network host` with a plain `http://localhost:<port>` site importing `deploy/routes.caddy`; TLS stays gated by compose/verify-host; final run is Rust-only | section 3.6 |
| Shared-contract drift during deletion | M | M | Generate and check in `web/src/domain/contract.generated.ts` and pin with fixtures on both sides before deleting `src/` (`09` §8) | `scripts/check-architecture.mjs:88-100` |
| Node leaves the runtime and host tooling breaks | M | M | Grep the deploy tree for `node` before B11; replace `verify-host.sh:1046`; Node stays only for web build/tests | section 5 |

## 7. Milestones

| Milestone | Exit criteria | Verification |
|---|---|---|
| M0 Plan accepted | This doc and the peer plans reviewed; topology and sequence agreed | review of `docs/rust-rewrite/` |
| M1 Rust core + parity | Domain, application, Postgres core; CLI golden corpus replays | `cargo test --workspace && npm run parity -- --surface cli` |
| M2 Phase A cutover | Binary installed; Node CLI deleted; wrapper CLI branch updated; local gates use `curved migrate` | `cargo build --release --locked && npm run acceptance -- --skip-browser`; `./scripts/clean-state.sh` |
| M3 B0 foundation | `app-rs` deployed with no public prefix; healthcheck/migrate/schema-dump parity; Caddy split rehearsed | `npm run acceptance -- --skip-browser`; `npm run smoke:compose` |
| M4 Reads | Read cluster native; 404-before-401 and projections proven | `npm run parity -- --slice reads`; acceptance on/off |
| M5 Session | Session create/delete native; cookie parity | `npm run parity -- --slice session` |
| M6 Writes | Project/feature and issue writes native | `npm run parity -- --slice writes`; invariants suites |
| M7 Agent flow | Transition, comments, relations, block/release, claims native; race corpus green | `npm run parity -- --slice agent --race 50` |
| M8 MCP | Done (B6): 12 tools native; Rust-recorded transcript frozen; wrapper `mcp` switched | `npm run parity -- --slice mcp`; acceptance |
| M9 Webhook | Done (B7): `curved serve` owns `POST /webhooks/github`; signed/unsigned/replay/merged parity; Node fallback proves via `--webhook-node` and `WEBHOOK_UPSTREAM=app:4747` | `npm run parity -- --slice webhook`; `npm run smoke:webhook` |
| M10 SSE | Done (B8): `curved serve` owns `GET /api/events`; the SSE differential (`test/parity/http-sse.test.ts`) compares the cookie-only 401s, the exact three stream headers, the `ready` frame, and one `issues_changed` frame with the bare project id across Node and Rust, and deliberately does not wait 25 s for a ping and has no replay; ping timing (first ping one full interval after `ready`, then every 25 s) is pinned by the `SSE_PING_INTERVAL` constant and Rust unit tests with paused time (`crates/curved-http/src/sse.rs`); reconnect across a Caddy flip gets a fresh `ready` in the compose-smoke `EVENTS_UPSTREAM` flip leg; Node fallback proves via the Node-events fallback flag and `EVENTS_UPSTREAM=app:4747` | `npm run parity` (differential); `cargo test -p curved-http` (ping timing); `npm run smoke:compose` (flip/reconnect and frames) |
| M11 Static | Done (B9): assets byte-identical; cache, 503, HEAD, and traversal parity; release embed proven by the release-only static test and container smoke | `npm run parity` (static replay); `cargo test -p curved --release --test http_static -- --test-threads=1`; `npm run acceptance` (browser); `npm run smoke:container`; `npm run smoke:compose` |
| M12 Passkeys | Registration/login/removal parity; RP-ID binding | `npm run acceptance` (browser) |
| M13 Retire Node | Fallback to `app-rs`; Node removed; `src/` deleted; generated contract checked in | `npm run check && npm run acceptance`; `smoke:container`, `smoke:compose`, `smoke:release` |
| M14 Documentation | `AGENTS.md`, `ARCH.md`, `docs/api.md`, `docs/development.md`, `docs/cli.md`, `docs/operations.md`, `deploy/provisioning.md`, `skills/curved-cli/SKILL.md`, and `README.md` updated; `skills/curved-api/SKILL.md` verified; no stale Node commands | `npm run check:docs`; repository grep for `src/composition` and `npm run migrate` |

Every milestone also runs `deploy/agent-preflight.sh --host ...` before agents use
the deployed database, so local code and the deployed commit stay identical
(`deploy/agent-preflight.sh:1-20`).

## 8. Open questions

1. **Passkeys.** Decided at B10: `07`'s stateless `curved-webauthn::Engine`
   reproduces `@simplewebauthn` v14 option/response JSON and replays the
   recorded browser bytes; `webauthn-rs` 0.5 was rejected (see the WebAuthn
   risk row in section 6).
2. **Caddy in acceptance (decided before B0).** The mixed stack uses the pinned
   `caddy:2.10-alpine` Docker image over `--network host` with a plain
   `http://localhost:<port>` site (`auto_https off`, no TLS) that imports the
   checked-in `deploy/routes.caddy`; Docker is already required for the
   acceptance Postgres, so there is no host `CADDY_BIN` and no second edge
   version to maintain. Browser TLS stays covered by compose smoke and
   `verify-host`.
3. **MCP timing.** This plan moved MCP after the agent flow (B6). Landed there:
   `curved mcp` is native and its frozen transcript is Rust-recorded; the Node
   adapter remains only as the parity oracle until CRV-50.
4. **B0/B-final rollback drill.** Confirm rebuilding the previous dual-service
   commit is acceptable operationally; otherwise schedule those two releases for
   a maintenance window.
5. **Golden file lifetime.** Decide who regenerates transcripts after deliberate
   contract changes. Recommendation: reviewed artifacts, regenerated only with a
   contract-change PR.
6. **Contract generation timing.** `09` §8 requires the generated
   `web/src/domain/contract.generated.ts` checked in before the first server
   deletion. Confirm the three-import edit is the only SPA source change; no
   other web behavior moves.

## 9. Migration definition of done

- [ ] Every `package.json` script and every `.github/workflows/verify.yml` step is
      retained, edited, replaced, or retired by section 5, with no silent drop.
- [ ] `web/src` behavior is unchanged; the only source edit is the generated
      contract import per `09-frontend-contract.md` §8, and the 390x844 browser
      gate passes against the final Rust-only backend.
- [ ] All product invariants in `AGENTS.md:12-41` are proven at their exterior
      seam by a Rust test that fails without the rule.
- [ ] The golden corpus is committed and replayable without Node.
- [ ] `./scripts/init.sh`, `./scripts/clean-state.sh`, and `npm run acceptance`
      are green from a clean checkout on the final tree.
- [ ] All container, compose, release, backup, webhook, agent, and provisioning
      smokes pass with the final runtime image.
- [ ] The deployed release state, `curved version`, image tag, and Caddy snippet
      all match the deployed commit.
- [ ] A routing rollback and an image/restore rollback have been drilled for the
      current release.
- [ ] `AGENTS.md`, `ARCH.md`, `docs/api.md`, `docs/development.md`, `docs/cli.md`,
      `docs/operations.md`, `deploy/provisioning.md`,
      `skills/curved-cli/SKILL.md`, and `README.md` describe the Rust entry
      points and no longer instruct anyone to run
      `src/composition/*.ts`; `skills/curved-api/SKILL.md` is verified to have
      no Node references.
