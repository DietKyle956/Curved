# Architecture contract

Where code lives in `curved`, what may import what, and which module owns each
rule. Read this before adding a module or moving one.

The server is one Rust workspace under `crates/` plus the `curved` binary; the
client is the Vite/React tree under `web/src/`. There is no TypeScript server
tree. The product constraints themselves (status machine, one active claim per
agent per project, append-only history) are in `AGENTS.md` and
`initial_idea.md`; this file is about where their implementation lives.

The layout below is the end state after CRV-50 retired the Node service. The
historical migration that produced it is recorded in section 9 and marked as
history; nothing in sections 1-8 describes future work.

## 1. Layers and the dependency rule

Dependencies point inward. Always.

```
inbound adapters  ->  application  ->  domain
outbound adapters ->  application  ->  domain
composition roots ->  adapters + application + domain
```

| Layer | Owns | Home |
|---|---|---|
| Domain | Pure rules and types: status contract, transition graph, actor matrix, claim and move policy, validation, key parsing, feature status graph, spec graph, domain errors, shared record types | `crates/curved-domain` (`status.rs`, `transition.rs`, `actors.rs`, `claim.rs`, `move_policy.rs`, `validation.rs`, `keys.rs`, `features.rs`, `spec.rs`, `error.rs`, `types.rs`) |
| Application | Use cases, object-safe ports, transaction boundaries, authorization sequencing, the shared actor/auth context, error translation policy, the issue read model, the `EventHub` port | `crates/curved-application` (`auth.rs`, `ports.rs`, `read_model.rs`, `error.rs`, `use_cases/`: `projects.rs`, `issues.rs`, `features.rs`, `agents.rs`, `queue.rs`, `blocking.rs`, `comments.rs`, `labels.rs`, `relations.rs`, `github.rs`, `sessions.rs`, `passkeys.rs`) |
| Outbound adapters | Implement ports: Postgres repositories and the transaction store, the LISTEN event hub, the token codec, constant-time comparison, credential resolution, the GitHub signature check, the WebAuthn engine | `crates/curved-postgres` (`db.rs`, `bind.rs`, `event_hub.rs`, `migrate.rs`, `repositories/`), `crates/curved-crypto` (`token_codec.rs`, `constant_time.rs`, `credentials.rs`), `crates/curved-github` (`signature.rs`), `crates/curved-webauthn` |
| Inbound adapters | Translate external formats: the axum router, cookies and auth, error response mapping, the webhook route, the SSE handler, the embedded SPA, MCP tool schemas and results over stdio or streamable HTTP, CLI argv/help/output and its local/remote data backend | `crates/curved-http` (`app.rs`, `auth.rs`, `body.rs`, `error.rs`, `webhook.rs`, `sse.rs`, `spa.rs`, `routes/`), `crates/curved-mcp` (`server.rs`, `handlers.rs`, `transport.rs`, `http.rs`, `validate.rs`, `specs.rs`), `crates/curved-cli` (`backend.rs`, `api.rs`, `commands/`, `help.rs`, `output.rs`, `error.rs`) |
| Composition roots | Read environment, create the pool and the event hub, construct adapters, wire ports into use cases, own shutdown | `crates/curved-composition` (`config.rs`, `serve.rs`, `mcp.rs`, `cli.rs`, `migrate.rs`, `hmac.rs`, `healthcheck.rs`, `version.rs`); `crates/curved/src/main.rs` dispatches the subcommands |

Workspace layout:

```
crates/
  curved-domain/          status  transition  actors  claim  move_policy
                          validation  keys  features  spec  error  types
  curved-application/     auth  ports  read_model  error  use_cases/*
  curved-crypto/          token_codec  constant_time  credentials
  curved-github/          signature
  curved-webauthn/        engine (Ed25519, ES256, RS256, ML-DSA-44)
  curved-postgres/        db  bind  event_hub  migrate  repositories/*
  curved-http/            app  auth  body  error  webhook  sse  spa  routes/*
  curved-mcp/             server  handlers  transport  http  validate  specs
  curved-cli/             backend  api  commands/*  help  output  error
  curved-composition/     config  serve  mcp  cli  migrate  hmac  healthcheck  version
  curved-testing/         test support over a real Postgres
  curved/                 main.rs (subcommand dispatch)
xtask/                    arch, contract
web/src/                  domain  application  adapters  ui  main.tsx
```

Adjacent transfers are disambiguated explicitly:

- `crates/curved-http/src/app.rs` is the dispatcher. It calls the webhook
  handler, the SSE handler, and the SPA handler directly; that is the only
  sanctioned inbound-adapter-to-adapter direction. No other adapter imports a
  peer adapter. It mounts an injected streamable HTTP service at exact `/mcp`
  through `create_app_with_mcp`, guarded by the human-UI-or-agent bearer check
  (`auth::resolve_mcp_bearer`), which attaches the shared `AuthContext` to the
  request extensions before forwarding, before the SPA fallback; `curved-http`
  never imports `curved-mcp`. The composition root builds
  `curved_mcp::http_service`
  and injects it. `POST /api/issues/:key/review` lives in
  `crates/curved-http/src/routes/issues.rs` as the agent-only
  `submit_for_review` route, separate from the generic transition route.
- `crates/curved-cli/src/backend.rs` defines the transport-neutral `CliBackend`
  trait and `LocalBackend` over the application ports.
  `crates/curved-cli/src/api.rs` implements `RemoteBackend` with `reqwest`,
  translating commands to HTTP API calls and selecting the human or agent
  bearer (verifying an explicit agent name via `/api/me`).
  `crates/curved-composition/src/cli.rs` selects remote when `CURVED_API_URL`
  is non-empty and never opens Postgres; otherwise it constructs `LocalBackend`
  over `PgPorts`.
- `crates/curved-mcp/src/http.rs` wraps rmcp's `StreamableHttpService` into an
  axum-compatible service for `curved serve`; it reads each request's bearer
  from the injected request parts, uses session ids, and takes an allowed-host
  list. `crates/curved-composition/src/config.rs` derives `mcp_allowed_hosts`
  from loopback hosts plus the configured WebAuthn origin hosts and explicit RP
  ID.
- Schema setup is not in the HTTP tree. `crates/curved-postgres/src/migrate.rs`
  owns the embedded migration runner, the `schema_migrations` ledger SQL, and
  `MIGRATION_LOCK_KEY` (727274); `crates/curved-composition/src/migrate.rs` is
  the `curved migrate` entrypoint. Releases run it once in a one-shot container
  before `app` restarts.
- `crates/curved-postgres/src/bind.rs` owns the per-transaction port binding
  factory (`PgPorts`); `crates/curved-postgres/src/db.rs` owns the pool and the
  pg error helpers. Nothing above the adapter names a SQL type.

### Composition root rule

A composition root is the only place allowed to:

- read environment configuration (`Config::from_env`, `.env`, `std::env`);
- create the database pool and any long-lived client (the hub's `LISTEN`
  client);
- construct adapters and pass ports into use cases;
- own shutdown and signal handling.

A composition root contains no business rules: no validation beyond refusing to
start with a missing required secret, no status logic, no SQL, no error
translation. `crates/curved-composition/src/serve.rs` reads config, requires
`CURVED_UI_TOKEN`, and shuts down in order: its signal future closes the hub,
which ends open SSE streams by dropping their subscriber senders, before
`curved_http::serve` drains, and `PgPorts::close` closes the hub again
(idempotently) ahead of the pool. `crates/curved-composition/src/mcp.rs` owns
its pool the same way; the CLI root (`cli.rs`) selects `LocalBackend` or
`RemoteBackend` from `CURVED_API_URL` and only touches Postgres in local mode,
and the one-shot subcommands (`migrate`, `hmac`, `healthcheck`, `version`) live
beside it. `serve.rs` also constructs the MCP streamable HTTP service with
`config.mcp_allowed_hosts` and passes it to `curved_http::create_app_with_mcp`.

### Inventory maintenance

This file is the inventory, not a snapshot. Adding, removing, renaming, or
moving any file under `crates/*/src/` or `web/src/`, or adding or removing a
member of a port in `crates/curved-application/src/ports.rs`, updates the
matching layer table row, the tree, the ports prose, the repository inventory,
and the transaction snippet in the same change. A change that leaves one of
those lists stale is incomplete.

## 2. Where the rules live, and no second copy

Each rule has exactly one owning module. The table names the owner and the only
mirror that is allowed.

| Rule | Owner | Allowed mirror |
|---|---|---|
| Status, priority, event-kind, and actor-type contract; `Status`, `Priority`, `ActorType`, parsing | `crates/curved-domain/src/status.rs` | Postgres CHECK constraints |
| Legal transition graph `TRANSITIONS` / `is_legal_transition` | `crates/curved-domain/src/transition.rs` | None |
| Spec status graph and sealed-spec / unfinished-child predicates | `crates/curved-domain/src/spec.rs` | None |
| Feature status graph and `allowed_feature_transitions` | `crates/curved-domain/src/features.rs` | Postgres CHECK constraint `project_features_status_valid` |
| Actor matrix `ACTOR_TRANSITIONS`, `SPEC_ACTOR_TRANSITIONS`, `actor_may_transition` | `crates/curved-domain/src/actors.rs` | None |
| Actor-context resolution and whether an agent owns the active claim | `crates/curved-domain/src/actors.rs` | None |
| Shared domain types (`Issue`, `Project`, `Feature`, `IssueFeature`, `Agent`, `IssueEvent`, `IssueMeta`, `IssueRelations`) | `crates/curved-domain/src/types.rs` | None |
| `allowed_transitions` / `TransitionContext` | `crates/curved-domain/src/actors.rs` | None; the SPA reads `allowedTransitions` from the payload and never recomputes it |
| Move authority (`may_move`) | `crates/curved-domain/src/move_policy.rs` | None |
| Relation authority (`may_change_relations`) | `crates/curved-domain/src/actors.rs` | None |
| Issue-to-feature relation (at most one feature of the same project per issue), `validate_feature_number` | `crates/curved-application/src/use_cases/issues.rs` and `crates/curved-domain/src/validation.rs` | composite foreign key `issues_feature_fkey` and index `issues_feature_id_idx` in `migrations/0014_issue_features.sql` |
| Claim-column policy (`next_claimed_by`) | `crates/curved-domain/src/claim.rs` | None |
| One active issue per agent per project (the fence) | `crates/curved-domain/src/claim.rs` states the policy; the use case maps the conflict | partial unique index `issues_one_active_claim_per_agent_project` (`migrations/0013_claim_per_project.sql`), the translation to `ActiveClaimConflict` in `crates/curved-postgres/src/repositories/issues.rs`, and its mapping in the issue and queue use cases |
| Validation: project key and name, issue title/priority/status, label normalization, block reason, agent name, and their max lengths | `crates/curved-domain/src/validation.rs` | Postgres CHECK constraints; adapter shape checks; the web pre-filter `isProjectKey` (`web/src/domain/project-key.ts`) |
| Key parsing and normalization (`parse_issue_key`, `issue_key_from_text`, `branch_name_for_issue`) | `crates/curved-domain/src/keys.rs` | None |
| Domain errors (`ServiceError`, error codes) | `crates/curved-domain/src/error.rs` | None; HTTP status mapping is adapter-only, in `crates/curved-http/src/error.rs` |
| Issue read model | `crates/curved-application/src/read_model.rs` | None |

### No second copy

- Exactly one module may define each value, function, regex, transition list,
  actor matrix, default, or error code above. Every other layer imports it.
- A second copy is forbidden, not discouraged. That includes a literal status
  array in an adapter, a second `^[A-Z][A-Z0-9]{1,9}` regex, a copied edge
  list, a recomputed `allowed_transitions` in the SPA, or a second
  `ServiceError`-like type.
- Adapter pre-filters may restate a numeric bound to produce a fast,
  well-shaped error at the edge. They may not restate a pattern: an adapter
  that needs a key or name format calls the domain function.
- The web's shared contract is generated from Rust: `cargo xtask contract`
  emits the checked-in `web/src/domain/contract.generated.ts` from
  `curved-domain`, and `cargo xtask contract --check` fails on drift. No web
  module may declare those symbols itself (section 8).

### How legitimate mirrors are bounded

- **Postgres.** CHECK constraints and indexes cannot import Rust, so they
  restate domain values physically (`projects_key_format`,
  `issues_status_valid`, `issue_events_kind_valid`, the partial unique claim
  index, `labels_name_length`, `issue_relations_not_self`, and the rest). They
  are a storage-level backstop, never a second implementation; a value change
  lands in the domain module and the matching migration in the same commit.
- **Web.** The SPA imports only the generated contract module for the shared
  enums and `PROJECT_KEY_PATTERN`. Presentation maps (labels, tones) are display
  data, not a copy of the contract, and are allowed in the web domain.
- Anything outside those cases (a hand-maintained enum copy, a second
  transition table, a duplicated authority check) is a defect.

## 3. Ports and transactions

Ports are declared in `crates/curved-application/src/ports.rs` and implemented
in `crates/curved-postgres`. Every resource port exists: projects, features,
issues, events, meta, agents, labels, relations, tokens, passkeys, sessions,
and challenges. The Postgres executor, pool, and pg error helpers live in
`crates/curved-postgres/src/db.rs`; repositories take a `Db` executor from it.

- One ports module. It also declares the port-level `ActiveClaimConflict`
  error alongside `Ports` and `TransactionPorts`; every port it declares is
  implemented.
- Naming convention: `<Noun>Repository` for persistence, `TokenCodec` for token
  mint/hash, `EventHub` for the LISTEN fan-out, `WebAuthnEngine` for the
  ceremony engine. No `Service`, `Gateway`, `Provider`, or `Manager` suffix.
- A `Ports` aggregate exposes the repositories plus `transaction(fn)`. The
  callback receives `TransactionPorts`: the same repositories bound to the
  transaction, with no `transaction` member, so a nested call cannot compile.
- Repository bindings: `PgPorts::bind` in `crates/curved-postgres/src/bind.rs`
  binds the repositories to a given executor, and the composition root delegates
  to it, binding to the pool or, inside `transaction(fn)`, to the transaction's
  connection. The `EventHub` is not created there: only the composition root
  knows the database URL for its own `LISTEN` client.

Transactions:

- Repositories obtained from `TransactionPorts` are bound to that transaction's
  connection. Only flat transactions exist: no savepoints, no nested
  `transaction` call. A use case that needs two writes composes them at one
  level.
- Order before the transaction: parse and validate input and resolve actor
  context. The status, authority, and ownership checks run on the locked row
  inside the transaction. `move_issue` follows this: validation and context
  resolution first, then lock, check, write, append event, and reload inside
  `ports.transaction`; when an agent takes an issue to `in_progress` it takes
  the per-agent claim advisory lock before any row lock.
- The canonical order inside the transaction - lock the row, check status and
  authority again on the locked row, write, append the event, reload the issue
  through the read model, commit - applies to move, submit for review, release
  claim, claim next, block, and unblock.
- Spec guards order their locks parent then child. Marking a spec locks the
  issue row and appends `spec` before a backlog normalization's `status` event.
- The issue read model presents an issue from its stored record, the resolved
  actor context, and its meta, and computes `allowed_transitions` from the
  domain machine. Derived fields are never persisted.

SQL invariants preserved literally:

| Invariant | Where it lives |
|---|---|
| Per-project key allocation via a counter CTE | `crates/curved-postgres/src/repositories/issues.rs` (`create`) |
| Row lock by key, locking only the issue row | `crates/curved-postgres/src/repositories/issues.rs` (`lock_by_key`) |
| Candidate selection with `for update of i skip locked` | `crates/curved-postgres/src/repositories/issues.rs` (`lock_claim_candidate`) |
| Advisory lock keyed by agent | `crates/curved-postgres/src/repositories/agents.rs` (`acquire_claim_lock`) |
| Migration lock `pg_advisory_lock(727274)` | `crates/curved-postgres/src/migrate.rs` (`MIGRATION_LOCK_KEY`) |
| Claim fence unique partial index | `migrations/0013_claim_per_project.sql` |
| Issue-feature link stays inside one project | `migrations/0014_issue_features.sql` (composite foreign key `issues_feature_fkey`, index `issues_feature_id_idx`, and the `feature` event kind in `issue_events_kind_valid`) |
| Meta batching: at most two statements | `crates/curved-postgres/src/repositories/issue_meta.rs` |
| Append-only events trigger | `migrations/0002_issues.sql`, widened in `0010_project_delete.sql` |
| Project delete cascade | `migrations/0010_project_delete.sql`, plus the feature foreign key in `0012_project_features.sql` |
| Change notifications on issue and feature writes | `migrations/0005_issue_notifications.sql` and `0012_project_features.sql`, consumed by `crates/curved-postgres/src/event_hub.rs` |

## 4. Error translation policy

1. Domain failures are `ServiceError` carrying a stable error code
   (`crates/curved-domain/src/error.rs`). The only other error type that
   crosses a port is the port-level `ActiveClaimConflict`.
2. Each foreign error is translated once per crossing: adapters translate
   persistence and transport errors, use cases translate port errors
   (`ActiveClaimConflict` -> `agent_busy`), and adapters render transport
   responses. Translation happens at the boundary that produced the foreign
   error, never deeper.
3. The Postgres adapter maps SQLSTATE `23505` to `duplicate` where the use case
   treats the unique violation as a duplicate (project key, agent name). It maps
   a violation of the claim fence to `ActiveClaimConflict`.
4. The use case converts `ActiveClaimConflict` into `agent_busy`, naming the
   agent's held key(s) in the affected project.
5. No sqlx type, pg error helper, or constraint-name string is used by
   production code outside `crates/curved-postgres`.
6. HTTP status mapping lives only in the HTTP adapter
   (`crates/curved-http/src/error.rs`).
7. Rendering per transport: HTTP returns `{ error: { code, message } }`; MCP
   returns an `isError` text result `"<code>: <message>"`; the CLI and the
   one-shot subcommands write `"<code>: <message>"` to stderr with exit code 1,
   while argv misuse is exit code 2.
8. Validation split. The adapter validates transport shape only: JSON object,
   declared field types, array-of-string, `Content-Type: application/json`, the
   1 MiB body cap, cookie/bearer presence, and webhook signature. The domain
   validates business rules. Adapter checks are pre-filters; the domain check
   remains authoritative.
9. Error codes and messages are API. Changing a message is a behavior change and
   needs the test or golden that pins it updated in the same commit.

HTTP status table (`crates/curved-http/src/error.rs`):

| Error code | HTTP status |
|---|---|
| `validation` | 400 |
| `not_authenticated` | 401 |
| `forbidden_transition` | 403 |
| `not_found` | 404 |
| `illegal_transition` | 409 |
| `agent_busy` | 409 |
| `no_ready_issue` | 409 |
| `duplicate` | 409 |
| `webhook_not_configured` | 503 |
| any non-`ServiceError` | 500, body `internal` |

## 5. Web layering

The web client is layered: four layers importing one way,
`ui -> application -> domain` and
`adapters -> application ports and errors + domain`, plus the composition
entrypoint. `web/src/main.tsx` is the only module that imports both `ui` and
`application`, and the only one that wires adapters: it creates the fetch
client and the passkeys adapter, calls the history router hook, uses the
realtime adapter, injects the four ports into `useWorkspace`, and renders
`AppView`.

| Layer | Owns | Forbidden | Home |
|---|---|---|---|
| Domain | `Issue`, `Project`, `ProjectFeature`, `IssueEvent`, `ReadyQueue`, `Actor`, `IssueTimeline`, `ProjectList`, `NewIssueInput`, `NewFeatureInput`, `ToastKind`, and `ToastItem` types; status/priority/event label and tone maps; feature status maps; `STATUS_ORDER`; formatting and filtering rules; pure route parsing and path builders; a safe markdown parser; `isProjectKey`; imports the generated contract module and redeclares no shared enum or key pattern | React, backend modules, adapters, application | `web/src/domain/` (`types.ts`, `presentation.ts`, `routes.ts`, `project-key.ts`, `markdown.ts`, `contract.generated.ts`, `contract.fixtures.json`) |
| Application | `ApiPort`, `RealtimePort`, `NavigationPort`, `PasskeyPort`, `ApplicationError`, and `useWorkspace` orchestration (auth and session state, project selection, issue/ready/timeline loading, refresh and tick handling, action execution with error mapping, the Ctrl/Cmd+K listener) | Adapters, UI, JSX, `fetch`, `EventSource`, history writes, backend modules; React hooks are allowed | `web/src/application/` (`ports.ts`, `errors.ts`, `workspace.ts`) |
| Adapters | `createApiClient(): ApiPort` over `fetch`; `useIssuesChanged` and `realtime: RealtimePort` over one `EventSource`; `useHistoryRouter(): NavigationPort`; `createPasskeysAdapter(): PasskeyPort` over `@simplewebauthn/browser` | UI, domain I/O; application modules other than `ports.ts` and `errors.ts` | `web/src/adapters/` (`api-client.ts`, `realtime.ts`, `history.ts`, `passkeys.ts`) |
| UI | React components and styles only; receives data and callbacks | `fetch`, `EventSource`, `history`, adapters, domain I/O | `web/src/ui/` |
| Composition | Mount the app: wire the adapters, call the history hook and use the realtime adapter, inject the four ports into `useWorkspace`, render `AppView` | Business rules, transport, domain I/O | `web/src/main.tsx` |

Adapters translate transport into the application vocabulary: `api-client.ts`
turns a network failure into `ApplicationError(0, "network", ...)` and a non-ok
response into `ApplicationError(status, code, message)`; `realtime.ts` filters
`issues_changed` frames by project id and reconnects after 1s; `history.ts` owns
`pushState`/`replaceState` and `popstate` and dispatches a `navigate`
`CustomEvent`. The paths, verbs, and bodies the client sends are unchanged.

Rules:

- UI components receive data and callbacks. They do not call `fetch`,
  `EventSource`, `window.history`, or any module that does.
- Orchestration lives in application. A component may own local presentation
  state; it must not own loading, refresh, or auth sequencing.
- Route parsing and path building are pure domain functions. History writes and
  `popstate` listeners are the history adapter.
- One ports module: `web/src/application/ports.ts`. An adapter implements a
  port; application code depends on the interface only.

## 6. Testing policy

Tests prove exterior behavior. They call the seam an end user or agent hits, not
a private function, not SQL text, not the module graph.

- Rust unit and integration tests run with `cargo test --workspace`. Domain
  rules are tested in `curved-domain`; use cases run against a real Postgres
  through `crates/curved-testing` (`open_test_database`); the HTTP routes run
  through the axum app; the binary-level contracts (static serving, webhook,
  subcommands, migrations) live in `crates/curved/tests/`.
- The parity harness in `test/parity/` is a black-box gate at the binary and
  HTTP seams: it replays frozen goldens against the Rust `curved` binary, the
  `curved mcp` stdio process, and `curved serve`, and is run by `npm run parity`
  (the `Parity` CI job), not inside `npm test`. It never mocks SQL and never
  re-implements a domain rule. See `docs/parity.md`.
- Do not replace the real database with a mock. The SQL invariants are the
  product.
- Every new rule (a new edge, a new fence, a new claim rule) needs a test at the
  seam an agent or human actually uses, which fails without the change.
- Web testing: there is no unit test framework for the SPA. Current evidence is
  the web typecheck, the web architecture and contract checks, the build, and
  the browser acceptance leg. When a web runner is added, the pure web domain
  (status maps, filters, sorting, route parsing) is the first place to test.

## 7. Review checklist

For a new module or a moved one:

- [ ] Which layer is this? Does its crate (or web directory) match the layer
      map in section 1 or 5?
- [ ] Does it import only inward (domain imports nothing; application imports
      domain and ports; adapters import domain and application; composition may
      import every inward layer)? This is machine-checked by `cargo xtask arch`
      and the web check; review what the checks cannot see.
- [ ] Is any rule from section 2 duplicated here: an enum, a regex, a transition
      edge, an authority check, a default?
- [ ] Are foreign errors translated exactly once, at this boundary, with no SQL
      shape leaking inward?
- [ ] Is the transaction boundary right? Multi-statement or lock-dependent work
      in one flat transaction, ordered lock -> check -> write -> append event ->
      reload.
- [ ] Is the new behavior proven at an exterior seam, and does the proof fail
      without the change?
- [ ] Is the web component presentational: data in props, callbacks out, no
      `fetch`, `EventSource`, or `history`?
- [ ] Is this a second convention (a new suffix, a new error type, a new ports
      module, a new SQL helper) where one already exists?
- [ ] Does the change add, remove, rename, or move a file or a port member? Then
      this file's tables, tree, ports prose, repository inventory, and
      transaction snippet are updated in the same change.

## 8. Enforcement

`./scripts/init.sh` runs install, the Rust build (after `npm run build:web`),
database, check, then build; `--no-install` skips only install.
`./scripts/clean-state.sh` is the end-of-session gate. The local checks are:

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo xtask arch`
- `cargo xtask contract --check`
- `cargo test --workspace -- --test-threads=1`
- `npm run check` (web typecheck, web architecture and contract-declaration
  check, docs check, tests)

### Workspace dependency gate

`cargo xtask arch` loads `cargo metadata --no-deps` and validates every
workspace member's declared dependencies against a table in `xtask/src/arch.rs`.
The matrix is one-way:

| Crate | May depend on (internal) |
|---|---|
| `curved-domain` | nothing |
| `curved-application` | `curved-domain` |
| `curved-crypto` | `curved-application` |
| `curved-webauthn` | `curved-application`, `curved-domain` |
| `curved-github` | `curved-domain`, `curved-crypto` |
| `curved-postgres` | `curved-application`, `curved-domain` |
| `curved-http` | `curved-application`, `curved-domain`, `curved-crypto`, `curved-github` |
| `curved-mcp` | `curved-application`, `curved-crypto`, `curved-domain` |
| `curved-cli` | `curved-application`, `curved-domain` |
| `curved-composition` | every inward crate |
| `curved` | `curved-composition`, `curved-testing` |
| `curved-testing` | `curved-domain`, `curved-application`, `curved-crypto`, `curved-postgres` |
| `xtask` | `curved-domain` |

The delivery adapters keep their edges inbound: `curved-http` still does not
import `curved-mcp` (it receives a generic service at `/mcp`), `curved-mcp`
uses axum/rmcp/tower and `curved-crypto` for credential resolution without
importing `curved-http`, and `curved-cli` adds the external `reqwest`
dependency while keeping its internal edges to `curved-application` and
`curved-domain`.

External crates are allowlisted per member in the same table. The check also
requires every expected member to be present. Failing fixture workspaces under
`xtask/fixtures/` (domain depends on application, domain depends on tokio,
application depends on postgres, http depends on postgres, postgres depends on
http, mcp depends on cli, an incomplete workspace) prove each violation is
caught.

### Web check

`npm run check:arch` runs `node scripts/check-architecture.mjs`, which walks
`web/src/**/*.ts(x)` and applies these rules:

| Rule | Applies to | Forbids |
|---|---|---|
| `web-domain-layer` | `web/src/domain/**` | `react`, `react-dom`, web adapters, web application, web ui |
| `web-application-layer` | `web/src/application/**` | web adapters, web ui |
| `web-ui-layer` | `web/src/ui/**` | web adapters |
| `web-adapter-layer` | `web/src/adapters/**` | web ui |
| `web-backend-import` | all of `web/src/**` | any relative import that resolves outside `web/` |
| `web-contract-declaration` | all of `web/src/**` outside `web/src/domain/contract.generated.ts` | declarations of the shared contract symbols |

It prints one line per violation and exits 1; on success it prints
`architecture: ok (<N> files)`.

### Contract gate

`cargo xtask contract` renders `web/src/domain/contract.generated.ts` from
`curved-domain`; `cargo xtask contract --check` compares the checked-in module
byte-for-byte and fails on drift. The generated module is the single source of
the shared status, project-status, feature-status, priority, event-kind, and
actor-type literals plus `PROJECT_KEY_PATTERN`; `contract.fixtures.json` pins it
from both sides.

Two limits worth stating rather than hiding:

- The web declaration scan covers only the listed shared contract symbols; a
  duplicated rule outside that vocabulary stays a review item.
- Browser globals (`fetch`, `EventSource`, `history`) are not imports, so the
  "UI receives data and callbacks" rule is enforced by review until a lint rule
  covers them.

## 9. Historical migration record

This section records the completed workspace migration that produced the layout
above. It is history, not current state, and it is kept so a later change can
tell why the tree looks the way it does.

- The TypeScript server tree was ported crate by crate into `crates/`, with
  public behavior pinned against frozen goldens at every step. The Node server
  tree and its MCP adapter were deleted at CRV-50, together with the dual-app
  split and the per-slice routing switch; `curved serve` now owns every route.
- The Rust workspace's own final shape was checked by the completion gates
  (LAS-169 to LAS-176) for the earlier TypeScript layering, and by
  `cargo xtask arch` for the crate matrix after the port.
- Every error code and message, HTTP status, and payload shape was preserved
  across the port; the frozen parity corpus is the evidence.

## 10. Verification record (LAS-176)

LAS-176 closed the TypeScript layering refactor on 2026-11-17. It re-ran the
baseline and clean-state gates and repeated the entry-point smokes; this section
records what was proven at that time. No gate failed and no product behavior
changed. It describes the historical TypeScript tree, which CRV-50 later
replaced with the Rust workspace.

### Static boundary proof

- `src/domain/` held 11 files importing only sibling domain modules: zero bare
  or package specifiers.
- `src/application/` held 14 files importing only domain and its own ports.
- All 12 old-layer paths were absent, with no re-export shims.
- The nine rules in `scripts/check-architecture.mjs` matched the then-current
  tree and reported `architecture: ok (94 files)`.

### Behavior audit

The audit covered `899e62f..c97af0f` and found no unrecorded product behavior
difference. The only deltas were test wiring and imports, three semantically
identical test expressions, one architecture fixture rename, one user-visible
MCP hint path (later pointed at `curved agent add <name>`), entrypoint command
moves, and internal seam changes to `createApp` and the web history hook.

### Runtime evidence

Each smoke ran against a throwaway `curved_test_*e2e176*` database, dropped
afterward. CLI, MCP over stdio, HTTP and SSE in Chromium at 1440x900 and
390x844, reconnect, and the webhook through the HTTP app all behaved as
documented. The full evidence list is preserved in the repository history of
this file.

### Known limits

- The architecture check is path- and specifier-based: it cannot see a
  duplicated rule or literal.
- There is no frontend test runner, so web formatting, filtering, and route
  parsing still have no automated proof.
- The browser smoke is the acceptance gate's browser leg, not a unit test.
