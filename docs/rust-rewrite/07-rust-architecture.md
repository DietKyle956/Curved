# 07 - Rust architecture: workspace, crates, and boundaries

Status: the scaffold exists as the `curved` workspace (ten library crates, the
one binary, `curved-testing`, and `xtask`) and the `rust` CI gate runs;
`ARCH.md` remains the language-neutral behavior contract until cutover. Nothing
here changes a status edge, actor rule, SQL invariant, error code, message,
HTTP body, SSE frame, CLI/help text, or MCP tool shape.

## 0. Decisions

| # | Decision | Choice |
|---|---|---|
| D1 | Process | One `curved` binary: existing CLI verbs, with six reserved subcommands `serve`, `migrate`, `mcp`, `healthcheck`, `version`, `hmac` |
| D2 | Workspace | Ten library crates, one binary, `curved-testing`, `xtask` |
| D3 | Fence | Cargo graph plus `cargo xtask arch` over `cargo metadata`; no backward edge compiles or passes CI |
| D4 | Persistence | `sqlx` 0.8 runtime queries; existing SQL text, migration ledger, advisory lock preserved |
| D5 | Ports | `#[async_trait]` object-safe traits in `curved-application`; concrete `Ports` wired by composition |
| D6 | HTTP | `axum` server and layers; one manual `/api` dispatcher ported from `app.ts` to preserve 404/405 and path semantics |
| D7 | SSE | Custom stream logic with the exact pinned frames, no keep-alive comments; `axum::response::sse::Sse` may wrap it only if the three exact headers (`text/event-stream; charset=utf-8`, `no-cache, no-transform`, `x-accel-buffering: no`) and frame bytes are preserved |
| D8 | WebAuthn | stateless `curved-webauthn::Engine` behind an application `WebAuthnEngine` port |
| D9 | SPA contract | Rust domain is the source of truth; `xtask contract` emits `web/src/domain/contract.generated.ts` |

## 1. Workspace

```text
Cargo.toml              resolver = "3", edition = "2024", rust-version = "1.88"
rust-toolchain.toml     stable + rustfmt, clippy
crates/
  curved-domain/        pure rules, records; external deps: serde only
  curved-application/   ports, use cases, read model
  curved-crypto/        TokenCodec, constant-time compare, nonces
  curved-webauthn/      stateless WebAuthn engine
  curved-github/        signature + payload
  curved-postgres/      Db, transactions, repositories, migrator, LISTEN hub
  curved-http/          axum app, auth, errors, webhook, SSE, static
  curved-mcp/           rmcp stdio server, 12 tools
  curved-cli/           parser, help, table/JSON output
  curved-composition/   config, entrypoints (serve/migrate/mcp/healthcheck/version/hmac/CLI), shutdown
  curved-testing/       publish = false; TestDb, fixtures
  curved/               [[bin]] name = "curved"; dispatch only
xtask/                  arch + contract checks; publish = false
```

| Crate | Owns | Internal deps | Key externals |
|---|---|---|---|
| `curved-domain` | `status`, `transition`, `actors`, `claim`, `move-policy`, `spec`, `features`, `validation`, `keys`, `errors`, `types` | none | `serde` |
| `curved-application` | ports, record structs, use cases, read model, `PortError` | domain | `async-trait`, `chrono`, `serde_json` |
| `curved-crypto` | `Sha256TokenCodec`, `constant_time_eq`, nonces | application | `async-trait`, `base64`, `getrandom`, `hex`, `sha2`, `subtle` |
| `curved-webauthn` | `WebAuthnEngine` implementation, option/state JSON | application | `async-trait`, `base64`, `serde_json`, `sha2`, `ed25519-dalek`, `p256`, `rsa`, `ml-dsa`, `ciborium` |
| `curved-github` | signature verify, raw body, JSON parse | domain, crypto | `hmac`, `sha2`, `hex`, `serde_json` |
| `curved-postgres` | `PgPool`, `Db`, transaction factory, repositories, migrator, `PgEventHub` | application, domain | `async-trait`, `chrono`, `sqlx`, `tokio`, `thiserror` |
| `curved-http` | dispatcher, auth/cookies, errors, webhook, SSE, static | application, domain, crypto, github | `axum`, `http-body-util`, `serde`, `serde_json`, `tokio`, `tokio-util`, `tower`, `tower-http`, `tracing`, `percent-encoding` |
| `curved-mcp` | `rmcp` server, raw schema literals, 12 tools | application, domain | `rmcp`, `serde`, `serde_json`, `tokio`, `tracing` |
| `curved-cli` | parser, static help, output | application, domain | `serde`, `serde_json`, `tokio` |
| `curved-composition` | `Config`, wiring, shutdown, entrypoints | all adapters | `dotenvy`, `tokio`, `tracing-subscriber`, `thiserror` |
| `curved` (bin) | argv dispatch | composition | `anyhow`, `tokio` |

D1 rationale: `migrate` is already a CLI verb (`src/adapters/cli/help.ts:55-62`),
so `serve`, `mcp`, `healthcheck`, `version`, and `hmac` are additive; dispatch
happens before CLI parsing so MCP stdio never sees parser output. Rejected: three
binaries (duplicate config, pool,
tracing, shutdown) and one crate with modules (Cargo cannot forbid a backward
module import). Workspace lints: `unsafe_code = "forbid"`, clippy `all = "warn"`,
deny `dbg_macro`, `todo`, `unimplemented`.

## 2. Dependencies

Major pins; exact patches resolved once and locked. MSRV floor 1.88 (edition 2024); CI uses stable.

| Crate | Version | Used by | Purpose | Rejected |
|---|---|---|---|---|
| `tokio` | 1 | server crates, bin | runtime, signals, sync, process | `async-std` (ecosystem) |
| `axum` | 0.8 | http | server, request/response, body | `actix-web` (runtime lock-in), `poem`, raw `hyper` |
| `tower` | 0.5 | http, tests | `oneshot`, middleware | none |
| `tower-http` | 0.6 | http | `TraceLayer`, timeout | `RequestBodyLimitLayer` (1 MiB overrun must stay 400 `validation`, not 413) |
| `sqlx` | 0.8 | postgres, testing | pool, transactions, `FromRow`, `PgListener` | `tokio-postgres` + `deadpool`, `diesel` |
| `serde`, `serde_json` | 1 | domain, adapters | derives, JSON bodies, tool results | `simd-json` |
| `thiserror` | 2 | postgres, composition | typed adapter/config errors | `anyhow` in libraries |
| `anyhow` | 1 | bin only | top-level reporting | `anyhow` in core crates |
| `tracing`, `tracing-subscriber` | 0.1 / 0.3 | http, mcp, composition | fields, spans, `RUST_LOG` | `log` + `env_logger` |
| `rmcp` | `=3.12.1` | mcp | MCP stdio server with `default-features = false` and the `server` feature; tools registered explicitly, no router macro | hand-written JSON-RPC |
| `ed25519-dalek`, `p256`, `rsa`, `ml-dsa`, `ciborium` | 2 / 0.13 / 0.9 / 0.1 / 0.2 | webauthn | stateless `curved-webauthn::Engine`: COSE key parsing, signature verification, CBOR | `webauthn-rs` 0.5 (requires a `Uuid` user id, hardcodes `requireResidentKey(false)`, ceremony state exceeds the 1024-char challenge column) |
| `sha2`, `hmac`, `subtle` | 0.10 / 0.12 / 2.6 | crypto, github | SHA-256, HMAC, constant-time eq | `ring` (larger API), manual compare (timing leak) |
| `base64`, `hex`, `getrandom` | 0.22 / 0.4 / 0.3 | crypto, webauthn | token/nonce encoding, hex hashes, CSPRNG | `data-encoding`, `rand` |
| `chrono` | 0.4 | application, postgres | sessions, expiry, timestamps | `time` 0.3 (JS ISO formatting friction) |
| `async-trait` | 0.1 | application, adapters | object-safe async traits | native AFIT (not dyn-compatible), `dynosaur` |
| `tokio-util`, `dotenvy`, `percent-encoding` | 0.7 / 0.15 / 2.3 | http, composition | cancellation, `.env`, segment decode | manual watch/parser/decoder |
| test stack | `insta` 1, `assert_cmd` 2, `predicates` 3, `reqwest` 0.12, `tempfile` 3, `cargo_metadata` 0.20 | tests, xtask | snapshots, spawned CLI, live SSE, fixtures, metadata | `wiremock` (no outbound HTTP), `axum-test` (tower `oneshot` suffices) |

Explicit non-dependencies: `uuid` (identity columns are Postgres integers),
`cookie`/`axum-extra` (frozen `Set-Cookie` attribute order is API; port
`src/adapters/http/auth.ts:30-52`), `proptest` (no new property tests),
`schemars` (tool input schemas are raw JSON literals; derived schemas change the
pinned `$schema` key, capture-group patterns, and validation messages, so
schema derivation is rejected).
`sqlx` uses `default-features = false` plus `postgres`, `runtime-tokio`,
`chrono`, `macros` (for `FromRow` only). `query!` macros are forbidden: the
schema is applied at runtime and an offline `.sqlx` cache would be a second
schema contract. Runtime `query_as` keeps SQL text identical and binds safe.

## 3. TypeScript to Rust module map

Every file under `src/` has one home. `{a,b}` means one Rust module per name;
splits stay inside the named crate.

### 3.1 Domain -> `curved-domain`

All eleven files map 1:1 to `status.rs`, `transition.rs`, `actors.rs`,
`claim.rs`, `move_policy.rs`, `spec.rs`, `features.rs`, `validation.rs`,
`keys.rs`, `error.rs`, `types.rs`. `types.ts` keeps timestamps/dates as `String`
(already ISO), so `chrono` stays out of the domain and JSON matches exactly;
field order mirrors the interfaces. `errors.ts` becomes
`error.rs` (`ErrorCode`, `ServiceError`; codes exactly `src/domain/errors.ts:1-11`).

### 3.2 Application -> `curved-application`

`ports.ts -> ports.rs` (all repository traits, `TokenCodec`, `EventHub`,
`WebAuthnEngine`, `TransactionFactory`, `TransactionPorts`, `Ports`,
`PortError`); `issue-read-model.ts -> read_model.rs`. The other twelve map 1:1
under `use_cases/`: `projects`, `issues`, `features`, `agents`, `queue`,
`blocking`, `comments`, `labels`, `relations`, `github`, `sessions`,
`passkeys`. Passkey crypto leaves the use case behind the `WebAuthnEngine` port;
orchestration, one-shot challenge consumption, and session creation stay.

### 3.3 Adapters

| TS file(s) | Rust home | Notes |
|---|---|---|
| `postgres/pool.ts` | `curved-postgres::db` | pool, `Db` guard, SQLSTATE/constraint helpers |
| `postgres/ports.ts` | `::bind` | binds pool or transaction; composition adds `TokenCodec` |
| `postgres/migrate.ts` | `::migrate` | ledger, `MIGRATION_LOCK_KEY = 727274`; `curved migrate` prints `already up to date` or the comma-joined applied versions |
| `postgres/event-hub.ts` | `::event_hub` | `PgListener`, one client, 1s reconnect/end timeout |
| `postgres/repositories/{projects,features,issues,issue-events,issue-meta,agents,labels,relations,passkeys,passkey-challenges,auth-sessions}.ts` | `::repositories::{projects,features,issues,issue_events,issue_meta,agents,labels,relations,passkeys,passkey_challenges,auth_sessions}` | keep counter CTE, `for update of i`, `skip locked`, claim-fence translation, two-statement meta, `start_date::text` casts (`projects.ts:10-13`) |
| `token-codec.ts`, `timing-safe.ts` | `curved-crypto::{token_codec,constant_time}` | `crv_` + 24 bytes base64url; SHA-256 hex; 24-byte nonce |
| `github/signature.ts`, `github/payload.ts` | `curved-github::{signature,payload}` | HMAC-SHA256; 1 MiB cap; JSON parse errors are `validation` |
| `http/app.ts` | `curved-http::app` + `routes/` | split by resource (`identity`, `projects`, `features`, `issues`, `queue`); manual dispatch from `app.ts:312-780` |
| `http/transport.ts` | deleted | Node bridge; axum/hyper replaces it |
| `http/{auth,errors,webhook}.ts` | `curved-http::{auth,error,webhook}` | exact cookies, error body/status table, signature-before-parse, 503 |
| `sse/stream.ts` | `curved-http::sse` | `event: ready`, `event: issues_changed`, `event: ping` (`stream.ts:6-7`) |
| `static/spa.ts` | `curved-http::static_files` | MIME map, immutable `assets/`, SPA fallback, missing-build message |
| `mcp/{server,tools}.ts` | `curved-mcp::{server,specs,validate,handlers,transport}` | `server.rs` (ServerHandler + lifecycle), `specs.rs` (raw JSON literal input schemas), `validate.rs` (zod-compatible argument validation), `handlers.rs` (dispatch to the shared use cases), `transport.rs` (filtered NDJSON stdio); 12 exact names/descriptions; `code: message` errors |
| `cli/cli.ts` | `curved-cli::cli` + `commands/` | dispatch, exit 1 vs 2, `--json`, tables |
| `cli/help.ts` | `curved-cli::help` | single help source for `help`/`--help` |

SSE and static are modules inside `curved-http`, not crates: `http` is their
only sanctioned importer (`ARCH.md:87-92`), and Rust module privacy is stricter
than the TS peer-adapter rule.

### 3.4 Composition and binary

| TS file | Rust home |
|---|---|
| `composition/config.ts` | `curved-composition::config` |
| the retired TypeScript server module | `curved-composition::serve` + `curved/src/main.rs` |
| `composition/cli.ts` | `curved-composition::cli` + `curved-cli::run` |
| `composition/mcp.ts` | `curved-composition::mcp` |
| `composition/migrate.ts` | `curved-composition::migrate` |

### Tests and web mapping

Domain -> crate unit tests; use-case/SQL/invariant -> crate `tests/` with
`curved-testing` (real Postgres); HTTP/GitHub -> `curved-http/tests`; SSE/hub ->
real LISTEN; CLI -> `assert_cmd`; MCP -> spawned stdio; migrations -> `tempfile`.
`test/architecture.test.ts` -> `xtask` fixture crates. `markdown.test.ts` and
`project-key.test.ts` keep a web-only Node runner; `section-index.test.ts` is
deleted with the `app.ts` comments; `server-entry.test.ts` becomes a bin smoke
test; `skills.test.ts` stays a docs gate; `test/helpers/db.ts` ->
`curved-testing::TestDb` with the same `curved_test` guard.

## 4. Cross-cutting design
### 4.1 Error taxonomy

| Boundary | Type | Translation |
|---|---|---|
| Domain | `ServiceError { code: ErrorCode, message: String }` | created by domain/use cases; `Display` is the message |
| Application port | `PortError::{ActiveClaimConflict, Duplicate, Backend(Box<dyn Error + Send + Sync>)}` | only foreign error crossing a port; use cases map conflict -> `agent_busy` and duplicate -> `duplicate` |
| Postgres | `DbError { source: sqlx::Error }` + `sqlstate()`/`constraint()` | stays in `curved-postgres`; repository maps `23505` per constraint |
| HTTP | `HttpError::{Service, Internal}` -> `IntoResponse` | `{error:{code,message}}`, status table from `src/adapters/http/errors.ts:5-15`; internal -> 500 `internal` |
| MCP | `run_tool` catches `ServiceError` | `isError` text `"<code>: <message>"` |
| CLI | `CliError::{Usage, Service{code,message}, Other}` | usage block, exit 2; `code: message` stderr, exit 1; other failures verbatim, exit 1 |
| Composition | `anyhow` at `main` only | stderr, exit 1 |

SQLSTATE strings and constraint names never leave `curved-postgres`. Validation
splits exactly as today: adapters check transport shape and the 1 MiB cap;
domain re-validates business rules. Adapter messages are ported verbatim.

### 4.2 Ports, transactions, async traits

- Port traits use `#[async_trait]` with `Send + Sync`, so `Arc<dyn Trait>` works.
  Native AFIT is rejected: not dyn-compatible, and generic propagation through
  every use case and adapter buys nothing.
- `Ports` is a concrete, cloneable struct of `Arc<dyn ...>` plus
  `Arc<dyn TransactionFactory>`. `Ports::transaction` keeps the TS closure shape.
  Its only type erasure is local: the result is boxed as `Box<dyn Any + Send>`
  and downcast to `R: Send + 'static`; all use-case results are owned structs,
  and `BoxFuture` is a local alias (no `futures` crate).
- `TransactionPorts` has the same members minus `transaction`, so a nested
  transaction cannot type-check (same rule as `ARCH.md:357-365`).
- `PgTransactionFactory` runs one flat transaction, binds repositories to its
  connection, then commits or rolls back. Repositories get a connection through
  `Db::conn()`, an enum guard over `PoolConnection` or a mutex-held transaction
  connection. Calls inside a transaction are sequential, as the TS use cases
  already are. A `Drop` path issues `ROLLBACK` on cancellation; tests prove
  commit, error rollback, and a dropped future.

```rust
// Illustrative only.
#[async_trait]
pub trait TransactionFactory: Send + Sync {
    async fn run(
        &self,
        f: Box<dyn for<'a> FnOnce(&'a TransactionPorts)
            -> BoxFuture<'a, Result<Box<dyn Any + Send>, PortError>> + Send>,
    ) -> Result<Box<dyn Any + Send>, PortError>;
}
```

### 4.3 Config

`Config` mirrors `src/composition/config.ts:5-13`: database and test database
URLs, port 4747, UI token, webhook secret, agent token, cookie-secure, WebAuthn
RP ID/origins. Defaults and parse-error text are ported verbatim; `.env` loads
without overriding real env. Only composition reads config.

### 4.4 Tracing and process output

`tracing-subscriber` writes to **stderr** only; stdout carries CLI output,
`curved migrate` output, the exact readiness line
`curved listening on http://127.0.0.1:<port>`, MCP protocol, and - only when
`CURVED_REQUEST_LOG=1` - one plain `<METHOD> <path-without-query> <status>` line
per finished request. Both the Node server and `/curved serve` write that same
gated line, which the acceptance and compose gates read to prove route
ownership; it is off by default. A stray stdout write corrupts MCP stdio.
Fields: HTTP `method,path,status,latency_ms,actor_type,
actor,error_code`; use cases `issue_key,project_key,from_status,to_status,
actor_type,agent,error_code`; Postgres `db.system,db.operation,db.rows_affected`;
MCP `tool,agent,is_error`; CLI `command,agent,exit_code`. Never log secrets,
cookies, signatures, bodies, or passkeys. `RUST_LOG` defaults to `info` for
`curved`, `warn` for `tower_http`.

### 4.5 Cancellation and shutdown

`serve` uses one `CancellationToken`: on SIGINT/SIGTERM close the hub, cancel
the token, await `axum::serve` with graceful shutdown (10s bound), then close the
pool, matching the retired TypeScript server module `:47-75`. SSE streams select on the
token and end. `mcp` closes on stdin EOF or signal, then the pool; `cli` closes
its one pool per invocation. The hub owns one LISTEN task; a lagging SSE consumer
drops frames with a warning rather than blocking publishers.

### 4.6 Testing seams

| Seam | Real or fake |
|---|---|
| Domain rules | pure unit tests, no DB |
| Use cases and SQL invariants | real Postgres via `curved-testing`; no mocks for trigger, partial index, locks |
| HTTP routes | `Router::oneshot`, real DB; fake hub/WebAuthn only where irrelevant |
| SSE / event hub | live server + `reqwest`, real LISTEN |
| CLI / MCP / migrations | spawn the real binary or stdio child; `tempfile` SQL dirs and concurrent runners on real Postgres |
| WebAuthn | fake engine; one recorded ceremony vector; browser acceptance for the real ceremony |
| Architecture | `xtask` fixture crates |

Port the whole existing suite with `--test-threads=1` or a database per test;
preserve the `curved_test` name guard and drop throwaway databases either way.

## 5. Enforcement

### 5.1 Cargo graph and `xtask arch`

Cargo is the primary fence: `curved-domain` declares no workspace dependency and
an adapter cannot name an undeclared crate. Cargo catches cycles but not a
declared backward edge, so `cargo xtask arch` reads
`cargo metadata --no-deps --format-version 1` and fails when (a) a workspace
dependency is outside the section 1 matrix (e.g. application -> postgres), (b)
an external dependency is outside the allowlist (`tokio` in domain, `axum` in
application), or (c) the binary depends on anything but composition, or an
adapter depends on composition, the binary, or a peer outside `http -> github`.
`crypto` is the shared leaf utility any adapter may use, the equivalent of the
root-level `src/adapters/*.ts` escape hatch (`ARCH.md:689-691`). Fixture crates
must fail for domain -> application, application -> postgres, postgres -> http,
http -> postgres, mcp -> cli, and domain + `tokio`, replacing the seven failing
trees in `test/architecture.test.ts`. The checker also fails closed when any
required member crate (the ten library crates, `curved-testing`, `curved`, and
`xtask`) is missing from `cargo metadata`, so deleting a member cannot make
forbidden edges unverifiable.

### 5.2 CI

The `rust` job in `.github/workflows/verify.yml` runs `cargo fmt --all
--check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask
arch`, `cargo test --workspace -- --test-threads=1`, and `cargo build
--workspace --release`; it builds `web/dist` first because the release build
embeds it. DB-backed tests run against a
`postgres:18-alpine` service on `55432` with the same `DATABASE_URL` and
`TEST_DATABASE_URL` pair the `verify` job uses. The `rust` job also runs `cargo
xtask contract --check`, the drift gate over the generated web contract.
`cargo deny check advisories bans licenses sources` lands with the
dependency-policy slice and is not running today. Keep the web job: `npm ci`,
web typecheck, `npm run build:web`, updated web-only
`scripts/check-architecture.mjs`, web-only Node tests.

### 5.3 Web boundary

The SPA imports no backend module: `web/src/domain/types.ts`,
`presentation.ts`, and `project-key.ts` now import
`web/src/domain/contract.generated.ts`, the checked-in module `cargo xtask
contract` emits from the domain with the shared status, project status,
priority, event-kind, actor-type, feature-status enums and
`PROJECT_KEY_PATTERN`. Rust is the source of truth; `project-key.ts` keeps
`isProjectKey` and sources the pattern from the generated module. The file is
checked in so Vite and the Docker web stage need no Rust toolchain; `--check`
fails on any drift. API payload types stay hand-written in
`web/src/domain/types.ts` and are pinned by HTTP tests; full schema generation is
out of scope. `scripts/check-architecture.mjs` keeps the `web-backend-import`
rule name and tightens it to forbid every backend `src/` module (no
exceptions), leaving the generated contract as the only declaration site for the
shared enums and key pattern. The same checker also rejects a redeclaration of
those shared symbols outside the generated module (rule
`web-contract-declaration`).

### 5.4 Scaffolded operational subcommand contracts

The scaffold ships the `curved` binary with dispatch before any CLI parsing: the
first token selects one of the six reserved subcommands, so MCP stdio never sees
parser output. Three subcommands are implemented and three are typed shells.

- `version`: prints `<semver>+<git-sha>\n` and exits 0. The semver comes from
  `CARGO_PKG_VERSION` (currently `0.1.0`); the git sha is baked by a build
  script with `CURVED_GIT_SHA` as an override, then `git rev-parse HEAD` from
  the crate directory, then `unknown` (7-40 lowercase hex or `unknown`).
- `hmac`: reads the message bytes from stdin and the secret from
  `GITHUB_WEBHOOK_SECRET`, then writes `sha256=<lowercase hex>\n` and exits 0.
  A blank or missing secret prints
  `curved hmac: GITHUB_WEBHOOK_SECRET is not set` to stderr and exits 1 with an
  empty stdout. Any argument prints `curved hmac: unexpected argument` to
  stderr and exits 2. Known vector: secret `secret`, message `hello` ->
  `sha256=88aab3ede8d3adf94d26ab90d3bafd4a2083070c3bcce9c014ee04a443847c0b`.
- `healthcheck`: reads `PORT` (default 4747, must parse 1-65535) and
  `CURVED_UI_TOKEN` (non-empty, no CR/LF), sends
  `GET http://127.0.0.1:<port>/api/projects` with
  `Authorization: Bearer <token>` and a 3s connect/read/write timeout. Exit 0
  only on a 2xx status, otherwise a stderr diagnostic and exit 1. A missing
  token fails closed with exit 1 and no network I/O.
- `serve`, `migrate`, `mcp`: typed shells. Each prints
  `curved <name>: not implemented yet\n` to stderr and exits 1.
- Any other first token falls through to the CLI stub, which prints
  `curved: the Rust CLI is not implemented yet\n` to stderr and exits 1.

Pin policy: the full intended external dependency set lives once in
`[workspace.dependencies]` in the root `Cargo.toml`. A crate opts in with
`{ workspace = true }` only when its code needs the dependency now, so the
scaffold compiles no unused heavy adapter.

## 6. Scaffold order

1. Root manifest, toolchain, `deny.toml`, xtask skeleton; `curved-domain` (all
   eleven modules + tests) and `curved-testing` (DBs, migrations, fixtures).
2. `curved-application` ports/use cases, each test against real Postgres, then
   `curved-postgres` (`Db`, transaction factory, repositories, migrator, hub).
3. `xtask contract`, generate the web contract, switch the three imports; then
   `curved-crypto`, `curved-github`, `curved-webauthn`.
4. `curved-cli` + `curved migrate`, proving CLI parity first.
5. `curved-http` in slices (identity, projects/features, issues/queue, webhook,
   SSE, static), then `curved-mcp`, `curved-composition`, and the binary.
6. Cutover: delete `src/`, `tsconfig.server.json`, server deps, and Node
   entrypoints; update `package.json`, `Dockerfile`, deploy scripts,
   `scripts/acceptance.mjs`, and CI in the same change.

## 7. Non-goals

- No behavior change: no new edge, actor or claim rule, spec guard, feature
  graph, endpoint, field, error code, or message; no schema redesign, new
  migration, or `sqlx::migrate` (the custom ledger and lock stay).
- No SPA redesign; the only web edits are the three contract import paths.
- No new auth method, outbound HTTP, telemetry, API version prefix, OpenAPI,
  multi-binary split, service extraction, or mocked database for policy tests.

## 8. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| SPA imports `src/domain/*.ts`; `src/` disappears | High: build break or contract drift | Generated checked-in contract, `--check` in CI, three import edits, updated arch check |
| WebAuthn option/response JSON differs from `@simplewebauthn/browser` 14 | High: passkeys break | `WebAuthnEngine` port; recorded ceremony vector; browser acceptance; verify option shape and `deviceType`/`backedUp` mapping (`src/application/passkeys.ts:114-179`) |
| Serialized challenge state can exceed the 1024-char check (`migrations/0006_passkeys.sql:47-48`) | High: insert failure with many credentials | Measure at scaffold; store portable state only if it fits; fail closed; no schema change |
| `rmcp` pre-1.0 schema/validation wording drift | Medium: MCP contract mismatch | Exact pin; port `test/mcp.test.ts`; `insta` pins names, descriptions, schemas, error text |
| CLI help/usage text pinned (`test/cli.test.ts:396-470`) | Medium: tokenizer drift | Keep `help.rs`; literal tokenizer port; map errors to existing messages; snapshots |
| HTTP 404/405, trailing slash, empty key, 1 MiB body | Medium: API drift | Manual dispatcher; no body-limit layer; port every HTTP assertion |
| Cancellation leaks a transaction; `sqlx` maps `int8`/`timestamptz`/`date::text`/`bytea`/`text[]` differently | Medium: leak or JSON drift | Commit/rollback guard, `Drop` rollback, cancelled-future and golden JSON tests; preserve `::int`/`::text` and ISO millis via `chrono` |
| Allowlist rots or MCP writes stdout | Medium/High | `xtask arch` fails closed; logs stderr only; process-output tests |

Biggest risk: the SPA contract, the one consumer that cannot be recompiled
against Rust. The generator plus byte-exact `--check` is the fence.

## 9. Verify at scaffold

- Whether `sqlx` 0.8 gives an owned/`'static` transaction for the mutex; if not, use the explicit BEGIN/COMMIT guard with the `Drop` rollback.
- The engine's registration-result fields (transports, backup-eligible/backup-state
  flags) against recorded browser bytes.
- `rmcp` pin (no `schemars`): the 12 tool input schemas are raw JSON literals
  compared byte-for-byte against `tools/list`; record any MCP input-validation
  wording delta from the zod SDK before declaring the port complete.
- The literal tokenizer expresses `name...`, `--body-file` exclusivity, and `--priority none` without changing pinned messages.
