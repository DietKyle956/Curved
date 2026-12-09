# Architecture contract

Where code lives in `curved`, what may import what, and which module owns each
rule. Read this before adding a module or moving one.

The migration in section 3 is complete: all seven steps are done, ending with
web layering (LAS-175), the import-direction gate (LAS-174), and the completion
gate (LAS-176). `src/` and `web/src/` are both in their final layouts: every
path named below as a home exists today, and section 9's check enforces the
import rules on it. LAS-176 closed the refactor on 2026-11-17 by re-running the
baseline and clean-state gates, the test suite, the architecture check, and
real entry-point smoke tests, with no observable product behavior
change; section 10 records that evidence. No path or layer in this file is
described as future work.

The product constraints themselves (status machine, one active claim per agent
per project, append-only history) are in `AGENTS.md` and `initial_idea.md`. This file is about
where their implementation lives.

B1/B2/B3/B4/B5/B7/B8/B9/B10 transition state: the production stack runs two backend
processes from one image while route ownership moves to Rust. Route ownership
lives in the single checked-in `deploy/routes.caddy` snippet imported by
`deploy/Caddyfile`. The B1 matcher (`@reads`) sends GET `/api/me`,
`/api/ready`, `/api/projects`, `/api/projects/*`,
`/api/issues`, and `/api/issues/*` to `{$READS_UPSTREAM:app-rs:4747}`. B2 adds
the `@session` matcher, which sends `POST /api/session` and
`DELETE /api/session` to `{$SESSION_UPSTREAM:app-rs:4747}`. B3 adds the
`@writes` matcher, which sends `POST` on exactly `/api/projects` and `POST`,
`PATCH`, and `DELETE` under `/api/projects/*` to
`{$WRITES_UPSTREAM:app-rs:4747}`; GET on those paths still matches `@reads`, so
the project and feature reads keep the B1 owner. B4 adds three matchers for
issue writes: `@issue_create` (`POST /api/issues`), `@issue_patch` (`PATCH` on
the single segment `/api/issues/*`), and `@issue_actions` (`POST
/api/issues/*/labels` and `POST /api/issues/*/unblock`), all to
`{$ISSUES_UPSTREAM:app-rs:4747}`, so issue create, patch, label replacement,
and unblock are native. B5 adds the agent flow: `@agent_flow` sends `POST` on
`/api/issues/*/transition`, `/api/issues/*/comments`,
`/api/issues/*/relations`, `/api/issues/*/block`, and `/api/issues/*/release`,
`@agent_flow_delete` sends `DELETE` on `/api/issues/*/relations/*`, and
`@claims` sends `POST /api/claims/next`, all to
`{$AGENT_UPSTREAM:app-rs:4747}`, so transition, comments, relation add/remove,
block, release, and claim-next are native. B7 adds the `@webhook` matcher, which
sends `POST` on exactly `/webhooks/github` to
`{$WEBHOOK_UPSTREAM:app-rs:4747}`, so the GitHub webhook is native while every
other method on that path keeps the fallback owner; the trailing-slash form
`/webhooks/github/` is not the webhook route, so its `POST` keeps the fallback
and its `GET`/`HEAD` belongs to the B9 static slice. B8 adds the `@events`
matcher, which sends `GET` on exactly
`/api/events` to `{$EVENTS_UPSTREAM:app-rs:4747}` with `flush_interval -1`, so
the server-sent event stream is native while every other method on that path
keeps the fallback owner; the trailing-slash form `/api/events/` is not the
event route, so its `GET`/`HEAD` belongs to the B9 static slice. B9 adds the
`@static` matcher, which sends `GET` and `HEAD` on every path outside `/api`,
`/api/*`, and the exact `/webhooks/github` to
`{$STATIC_UPSTREAM:app-rs:4747}`, so the SPA shell and static assets are native,
served by `crates/curved-http/src/spa.rs` from `CURVED_WEB_DIST`, a debug-build
`web/dist`, or the `web/dist` embedded in a release build by
`crates/curved-http/build.rs`. B10 adds two matchers for the passkey surface:
`@passkeys` sends every method on `/api/passkeys` and `/api/passkeys/*` to
`{$PASSKEYS_UPSTREAM:app-rs:4747}`, and `@passkey_session` sends every method on
`/api/session/passkey` and `/api/session/passkey/*` to the same upstream, so the
passkey routes are native while the bare fallback keeps everything else. Both
matchers precede `@reads` and `@session`, so the availability read no longer
falls into the read cluster and the nested session paths do not fall into the
exact-path session matcher. The Rust dispatcher owns the method and shape 404s,
so routing each whole resource is intentional. The engine is a stateless
`curved_webauthn::Engine` implementing the `WebAuthnEngine` port: it generates
the frozen options JSON and verifies Ed25519, ES256, RS256, and ML-DSA-44
responses with `ed25519-dalek`, `p256`, `rsa`, `ml-dsa`, and `ciborium`.
Registration accepts `none` and packed self-attestation (no `x5c` or
`ecdaaKeyId`) and rejects every other format, because the options request
attestation `none`.
`webauthn-rs` is rejected because it requires a `Uuid` user id (which would
change the frozen `user.id` `Y3VydmVkLWh1bWFu`), hardcodes
`requireResidentKey(false)`, and serializes ceremony state (notably every
allowed credential in `AuthenticationState`) that would exceed the frozen
1024-character `webauthn_challenges.challenge` column. The bare fallback sends
everything else to `{$APP_UPSTREAM:app:4747}`: Node owns only the routes no
matcher claims. The native side is the
`curved-http` crate: `crates/curved-http/src/app.rs` is the dispatcher, and the
project, feature, issue write, and agent-flow handlers live in
`crates/curved-http/src/routes/projects.rs`,
`crates/curved-http/src/routes/features.rs`,
`crates/curved-http/src/routes/issues.rs`, and
`crates/curved-http/src/routes/claims.rs` beside the B1 read modules, with the
passkey handlers in `crates/curved-http/src/routes/passkeys.rs` and the engine
in `crates/curved-webauthn`, the webhook handler in
`crates/curved-http/src/webhook.rs`, and the event stream
handler in `crates/curved-http/src/sse.rs`, which subscribes through the
`PgEventHub` wired in `crates/curved-composition/src/lib.rs`;
`crates/curved-composition/src/serve.rs` is the `curved serve` entrypoint. A
slice rollback is an upstream change plus a Caddy recreate, independently per
slice: `READS_UPSTREAM=app:4747` reverts reads, `SESSION_UPSTREAM=app:4747`
reverts session create and logout, `WRITES_UPSTREAM=app:4747` reverts
project and feature writes, `ISSUES_UPSTREAM=app:4747` reverts issue create,
patch, label replacement, and unblock, `AGENT_UPSTREAM=app:4747` reverts the
agent flow, `WEBHOOK_UPSTREAM=app:4747` reverts the GitHub webhook,
`EVENTS_UPSTREAM=app:4747` reverts the event stream,
`STATIC_UPSTREAM=app:4747` reverts the SPA shell and static assets, and
`PASSKEYS_UPSTREAM=app:4747` reverts the passkey routes, each in the
environment or `deploy/.env`.
Schema setup belongs to the Rust workspace:
`crates/curved-postgres/src/migrate.rs` owns the embedded runner, the
`schema_migrations` ledger SQL, and `MIGRATION_LOCK_KEY`, and
`crates/curved-composition/src/migrate.rs` is the `curved migrate` entrypoint.
Releases run it once in a one-shot container before either app service restarts
(`deploy/release.sh`), so the deleted Node runner and its entrypoint
(`src/adapters/postgres/migrate.ts`, `src/composition/migrate.ts`) are not on
any deployment path. The layering rules below are unchanged and still govern
the Node tree until each route's cutover slice moves it to Rust.

## 1. Layers and the dependency rule

Dependencies point inward. Always.

```
inbound adapters  ->  application  ->  domain
outbound adapters ->  application  ->  domain
composition roots ->  adapters + application + domain
```

| Layer | Owns | May import | Home |
|---|---|---|---|
| Domain | Pure rules and types: status contract, transition graph, actor matrix, claim policy, validation, key parsing, feature status graph, domain errors, shared record types | Nothing but TypeScript and other domain modules | `src/domain/` (`status.ts`, `transition.ts`, `actors.ts`, `claim.ts`, `move-policy.ts`, `validation.ts`, `keys.ts`, `features.ts`, `errors.ts`, `types.ts`, `spec.ts`) |
| Application | Use cases, ports, transaction boundaries, authorization sequencing, error translation policy, the issue read model, the `EventHub` port | Domain and its own ports | `src/application/` (`ports.ts`, `projects.ts`, `issues.ts`, `issue-read-model.ts`, `features.ts`, `agents.ts`, `queue.ts`, `blocking.ts`, `comments.ts`, `labels.ts`, `relations.ts`, `github.ts`, `sessions.ts`, `passkeys.ts`) |
| Outbound adapters | Implement ports: Postgres repositories, the pool and pg error helpers, the LISTEN event hub, token codec, constant-time comparison | Domain; application (ports and use cases) | `src/adapters/postgres/` (`ports.ts`, `pool.ts`, `event-hub.ts`, `repositories/`: `projects.ts`, `features.ts`, `issues.ts`, `issue-events.ts`, `issue-meta.ts`, `agents.ts`, `labels.ts`, `relations.ts`, `passkeys.ts`, `passkey-challenges.ts`, `auth-sessions.ts`), `src/adapters/token-codec.ts`, `src/adapters/timing-safe.ts` |
| Inbound adapters | Translate external formats: HTTP routing plus cookies, the Node request/response bridge, MCP schemas plus results (legacy parity oracle since B6; the product MCP server is Rust), GitHub signature verification, SSE frames, static SPA files | Domain; application (ports and use cases); sanctioned peer adapters only | `src/adapters/http/` (`app.ts`, `transport.ts`, `auth.ts`, `errors.ts`, `webhook.ts`), `src/adapters/mcp/` (`server.ts`, `tools.ts`), `src/adapters/github/` (`signature.ts`, `payload.ts`), `src/adapters/sse/stream.ts`, `src/adapters/static/spa.ts` |
| Composition roots | Read environment, create the pool and the event hub, construct adapters, wire ports into use cases, own shutdown | Everything inward | `src/composition/` (`config.ts`, `server.ts`, `mcp.ts`) |

Server tree:

```
src/
  domain/                 status.ts  transition.ts  actors.ts  claim.ts
                          move-policy.ts  validation.ts  keys.ts  features.ts
                          errors.ts  types.ts  spec.ts
  application/
    ports.ts              ProjectRepository, IssueRepository,
                          IssueEventRepository, FeatureRepository,
                          IssueMetaRepository, AgentRepository,
                          LabelRepository, RelationRepository, TokenCodec,
                          AuthSessionRepository,
                          WebAuthnChallengeRepository, PasskeyRepository,
                          EventHub, Ports, TransactionPorts,
                          ActiveClaimConflict
    projects.ts  issues.ts  issue-read-model.ts  features.ts  agents.ts
    queue.ts  comments.ts  blocking.ts  labels.ts  relations.ts  github.ts
    sessions.ts  passkeys.ts
  adapters/
    postgres/             ports.ts  pool.ts  event-hub.ts
                          repositories/*.ts
    token-codec.ts        timing-safe.ts
    http/                 app.ts  transport.ts  auth.ts  errors.ts
                          webhook.ts
    mcp/                  server.ts  tools.ts
    github/               signature.ts  payload.ts
    sse/                  stream.ts
    static/               spa.ts
  composition/            config.ts  server.ts  mcp.ts
```

Adjacent transfers are disambiguated explicitly:

- `src/adapters/http/transport.ts` owns the Node request/response bridge
  (`toRequest`, `writeResponse`, `streamEventStream`) plus
  `createNodeServer(app)`; `src/composition/server.ts` only wires it.
- Schema setup is not in this tree. `crates/curved-postgres/src/migrate.rs`
  owns the embedded migration runner, the `schema_migrations` ledger SQL, and
  `MIGRATION_LOCK_KEY` (727274), and `crates/curved-composition/src/migrate.rs`
  is the `curved migrate` entrypoint. It never reads the HTTP config. The Node
  runner and its entrypoint were deleted at B0, and `deploy/release.sh` runs
  `/curved migrate` once in a one-shot `app` container before either app
  service restarts.
- `src/adapters/postgres/ports.ts` owns the `bindPorts` per-transaction factory
  and the `createPorts` aggregate factory; `src/adapters/postgres/pool.ts` owns
  the pool, `Db`/`Database`/`createDatabase`, and `pgErrorCode`/
  `pgErrorConstraint`.

The split between inbound HTTP and GitHub/SSE/static adapters is about format
ownership, not process boundaries: `src/adapters/http/app.ts` calls
`handleGithubWebhook`, `createEventStreamResponse`, and `serveSpa` directly. That
call is the only sanctioned adapter-to-adapter direction; the set is exactly
`http` -> `github`, `sse`, `static`. No adapter may import any other peer
adapter; the HTTP layer never reaches into Postgres, MCP, or the Rust CLI. Root-level
`src/adapters/*.ts` files (`token-codec.ts`, `timing-safe.ts`) are shared
utilities, not adapters: any adapter may import them.

### Composition root rule

A composition root is the only place allowed to:

- read environment configuration (`loadConfig`, `.env`, `process.env`);
- create the database pool and any long-lived client (the hub's `LISTEN`
  client);
- construct adapters and pass ports into use cases;
- own shutdown and signal handling (`SIGINT`/`SIGTERM`, `hub.close()`,
  `server.close()`, `db.close()`).

A composition root contains no business rules: no validation beyond refusing to
start with a missing required secret, no status logic, no SQL, no error
translation. `src/composition/server.ts` reads config, requires
`CURVED_UI_TOKEN`, and shuts down in that order: hub, then server, then pool.
The Rust `curved serve` root (`crates/curved-composition/src/serve.rs`) keeps
the same order: its signal future closes the hub, which ends open SSE streams
by dropping their subscriber senders, before `curved_http::serve` drains, and
`PgPorts::close` then closes the hub again (idempotently) ahead of the pool.
`src/composition/mcp.ts` opens and closes its own pool but is the legacy parity
oracle only since B6; the product `mcp` subcommand lives in the Rust workspace
(`crates/curved-composition/src/mcp.rs`) and owns its pool the same way, as does
the CLI composition root (`crates/curved-composition/`). `src/composition/config.ts` holds `loadConfig`; it is imported
by the composition entrypoints and by the `test/` helper, never by an adapter or
use case.

### Inventory maintenance

This file is the inventory, not a snapshot. Adding, removing, renaming, or
moving any file under `src/` or `web/src/`, or adding or removing a member of a
port in `src/application/ports.ts`, updates the matching layer table row, the
server or web tree, the ports prose, the repository inventory, and the
`TransactionPorts` snippet in the same change. A change that leaves one of
those lists stale is incomplete.

## 2. Where the rules live, and no second copy

Each rule has exactly one owning module. The table names the owner and the only
mirror that is allowed. Since step 2, and through LAS-174, each domain rule is
defined once, at the path shown; the deleted `src/services/` left no second
definition anywhere.

| Rule | Owner | Allowed mirror |
|---|---|---|
| Status, priority, event-kind, and actor-type contract; `isStatus`, `isPriority`, `isActorType`; `DEFAULT_STATUS`, `DEFAULT_PRIORITY` | `src/domain/status.ts` | Postgres CHECK constraints |
| Legal transition graph `TRANSITIONS`, `LEGAL_EDGES`, `isLegalTransition` | `src/domain/transition.ts` | None |
| Spec status graph `SPEC_TRANSITIONS`, sealed-spec and unfinished-child predicates | `src/domain/spec.ts` | None |
| Feature status graph `FEATURE_TRANSITIONS`, `isLegalFeatureTransition`, `allowedFeatureTransitions` | `src/domain/features.ts` | Postgres CHECK constraint `project_features_status_valid` |
| Actor matrix `ACTOR_TRANSITIONS`, `SPEC_ACTOR_TRANSITIONS`, `actorMayTransition` | `src/domain/actors.ts` | None |
| Actor-context resolution: `resolveContext`, `validateActor`, deriving whether an agent owns the active claim | `src/domain/actors.ts` | None |
| Shared domain types `Issue`, `Project`, `Feature`, `Agent`, `CreatedAgent`, `IssueEvent`, `IssueMeta`, `IssueRelations`, `emptyMeta` | `src/domain/types.ts` | None |
| `allowedTransitions` and `TransitionContext` | `src/domain/actors.ts` | None; the SPA reads `allowedTransitions` from the payload and never recomputes it |
| Move authority (`mayMove`) | `src/domain/move-policy.ts` | None |
| Relation authority (`mayChangeRelations`: human and agent) | `src/domain/actors.ts` | None |
| Claim-column policy (`nextClaimedBy`: clear on `todo`/`backlog`, set by an agent claim, keep otherwise) | `src/domain/claim.ts` | None |
| One active issue per agent per project (the fence) | `src/domain/claim.ts` states the policy; the use case maps the conflict | partial unique index `issues_one_active_claim_per_agent_project` (`migrations/0013_claim_per_project.sql`), plus the translation to `ActiveClaimConflict` in `src/adapters/postgres/repositories/issues.ts`, its mapping in `src/application/issues.ts`, and the mapping in `src/application/queue.ts` |
| Validation: project key and name, issue title/priority/status, label normalization, block reason, agent name, and their max-length constants | `src/domain/validation.ts` | Postgres CHECK constraints; adapter shape checks; the web pre-filter `isProjectKey` (`web/src/domain/project-key.ts`) |
| Key parsing and normalization: `parseIssueKey`, `issueKeyFromText`, `branchNameForIssue` | `src/domain/keys.ts` | None; adapter regexes must import these |
| Domain errors `ServiceError`, `ERROR_CODES` | `src/domain/errors.ts` | None; HTTP status mapping is adapter-only, in `src/adapters/http/errors.ts` |
| Issue read model: project a stored row plus actor context plus meta, derive `allowedTransitions` | `src/application/issue-read-model.ts` (`toIssue`, `hydrateIssue`) | None |

`allowedTransitions` and `TransitionContext` live in `src/domain/actors.ts`, next
to the actor matrix they are built from, so `src/domain/transition.ts` never
imports the matrix; that keeps the domain import graph acyclic.

### No second copy

- Exactly one module may define each value, function, regex, transition list,
  actor matrix, default, or error code above. Every other layer imports it.
- A second copy is forbidden, not discouraged. That includes a literal
  `STATUSES` array in an adapter, a second `^[A-Z][A-Z0-9]{1,9}` regex, a copied
  edge list, a recomputed `allowedTransitions` in the SPA, or a second
  `ServiceError`-like class.
- Duplicates LAS-169 deleted, recorded so they do not return:
  `PROJECT_KEY_PATTERN` and `ISSUE_KEY_PATTERN` in what is now
  `src/adapters/mcp/tools.ts` (zod schemas),
  `ISSUE_KEY_PATTERN`/`PROJECT_KEY_PATTERN` in the deleted
  `src/services/issues.ts`, `KEY_PATTERN` in the deleted
  `src/services/projects.ts`, and `ISSUE_KEY_IN_TEXT` in the deleted
  `src/services/github.ts` (its use case is now `src/application/github.ts`,
  which imports `issueKeyFromText`). The web-side `KEY_PATTERN` copies in
  `web/src/ui/ProjectSetup.tsx` and `web/src/ui/ProjectDialog.tsx` are gone
  too: the web imports `PROJECT_KEY_PATTERN` through
  `web/src/domain/project-key.ts` (`isProjectKey`), which sources it from
  `web/src/domain/contract.generated.ts`. A future adapter that needs a key
  format imports the generated contract module and never declares its own.

### How legitimate mirrors are bounded

- **Postgres.** CHECK constraints and indexes cannot import TypeScript, so they
  restate domain values physically, for example `projects_key_format`,
  `issues_key_format`, `issues_status_valid`, `issues_priority_valid`,
  `issues_blocked_reason_length`, `projects_name_length`, `issues_title_length`
  (`migrations/0001_projects.sql`, `0002_issues.sql`), `issue_events_kind_valid`
  (`0002`, widened in `0003` to add `review_submitted`), `issue_events_actor_valid`
  (`0002`, never altered), `agents_name_length`,
  `agents_token_hash_format`, the partial unique claim index `0013` (which
  replaces the `0003` index),
  `labels_name_length` (`0004`), and `issue_relations_not_self` (`0004`).
  These are a storage-level backstop, never a second implementation. The domain
  module is the source of truth; a value change lands in the domain module and
  the matching migration in the same commit.
- **Web.** Rust is the source of truth for the shared contract: `cargo xtask
  contract` emits the checked-in `web/src/domain/contract.generated.ts`, and the
  SPA imports only that module for the shared enums (status, project status,
  feature status, priority, event kind, actor type) and `PROJECT_KEY_PATTERN`.
  Presentation maps (`STATUS_LABEL`, `STATUS_TONE`, `PRIORITY_LABEL`,
  `EVENT_LABEL`) are display data, not a copy of the contract, and are allowed
  in the web domain. `cargo xtask contract --check` fails on drift between the
  generated module and `curved-domain`. No web module may import the backend
  tree.
- **Adapter pre-filters.** MCP zod schemas and HTTP field checks may restate a
  numeric bound to produce a fast, well-shaped error at the edge. They may not
  restate a pattern: a zod schema or adapter check that needs a key or name
  format imports the domain regex constant. They are pre-filters either way: the
  domain re-validates, and the adapter must call the domain function rather than
  own a competing regex.
- Anything outside those three cases (a hand-maintained enum copy, a second
  transition table, a duplicated authority check) is a defect, not a mirror.

## 3. Current state and migration path

All seven steps are done. The pure rules live in `src/domain/`, every resource
runs through application use cases over ports, the inbound adapters and
composition roots are in place, and `web/src` is layered. `src/services/`,
`src/db.ts`, `src/config.ts`, `src/migrate.ts`, `src/server.ts`, `src/cli.ts`,
`src/http/`, `src/mcp/`, `web/src/app.tsx`, `web/src/lib/`, and
`web/src/components/` no longer exist, with no re-export shims.

Completed path mapping:

| Deleted path | Replaced by |
|---|---|
| `src/db.ts` | `src/adapters/postgres/pool.ts` (pool, transactions, `pgErrorCode`, `pgErrorConstraint`) plus `src/adapters/postgres/ports.ts` |
| `src/config.ts` | `src/composition/config.ts` (`loadConfig`, `Config`) |
| `src/migrate.ts` | `crates/curved-postgres/src/migrate.rs` (runner, ledger SQL, lock) plus `crates/curved-composition/src/migrate.rs` (entrypoint); the intermediate `src/adapters/postgres/migrate.ts` and `src/composition/migrate.ts` were deleted at B0 |
| `src/server.ts` | `src/composition/server.ts` plus `src/adapters/http/transport.ts` |
| `src/cli.ts` | `crates/curved-cli/` (argv parsing, help, output) plus `crates/curved-composition/`; the TypeScript CLI the mapping first named was deleted in the Phase A cutover |
| `src/mcp/` | `src/adapters/mcp/` plus `src/composition/mcp.ts` (legacy parity oracle); the product `mcp` subcommand is `crates/curved-composition/src/mcp.rs` plus `crates/curved-mcp/` |
| `src/http/` | `src/adapters/http/`, the signature and payload split into `src/adapters/github/`, frames and SPA serving into `src/adapters/sse/` and `src/adapters/static/`, and the hub's `pg.Client` into `src/adapters/postgres/event-hub.ts` |
| `src/services/` | `src/application/` (use cases) plus `src/adapters/postgres/repositories/` (SQL), landed in LAS-170 to LAS-173 |
| old root error module | `src/domain/errors.ts` plus the HTTP mapping in `src/adapters/http/errors.ts` |
| old shared status module | split into `src/domain/status.ts`, `src/domain/transition.ts`, and `src/domain/actors.ts` |

The migration was expand-contract, one step per work item:

| Step | Work | Exit criterion |
|---|---|---|
| 1. Codify | Done: this file, a rule inventory, the existing suite green | Met: every rule in section 2 has one named owner |
| 2. Extract domain | Done (LAS-169, 2026-11-17): created `src/domain/`, moved the pure rules, made the services import them | Met: no domain rule remained defined outside `src/domain/`; tests changed only their import paths |
| 3. Ports and Postgres | Done (LAS-170 to LAS-173, 2026-11-17): ports module, project, issue, agent, label, and relation repositories, the issue read model, and every resource use case; `src/services/` deleted | Met: every resource sits behind ports and `createApp` takes no `db`; the last item, event-hub construction, moved to `src/composition/server.ts` in step 4 (LAS-174) |
| 4. Rewire inbound adapters, delete old modules | Done (LAS-174, 2026-11-17): HTTP, MCP, CLI, GitHub, SSE, static moved under `src/adapters/`; `src/composition/` added; `src/db.ts`, `src/config.ts`, `src/migrate.ts`, `src/server.ts`, `src/cli.ts`, `src/http/`, and `src/mcp/` deleted; event-hub construction moved to `src/composition/server.ts` | Met: no import of a deleted path; behavior unchanged; the suite green |
| 5. Web layering | Done (LAS-175, 2026-11-17): `web/src` split into `domain/`, `application/`, `adapters/`, and `ui/`; orchestration moved out of `app.tsx` into `web/src/application/workspace.ts`; `api` imports removed from components; `web/src/app.tsx`, `web/src/lib/`, `web/src/components/`, and `web/src/styles.css` deleted | Met: typecheck and build green; components import no transport; no module imports `web/src/lib/`; the test suite green; browser pass at 390x844 and desktop |
| 6. Completion gate | Done (LAS-174, 2026-11-17): `scripts/check-architecture.mjs` and `npm run check:arch`, wired into `npm run check`, with five failing fixture trees | Met: `npm run check` green with no undocumented exception |
| 7. Completion gate | Done (LAS-176, 2026-11-17): baseline and clean-state gates, the test suite and the architecture check, CLI, MCP stdio with a real agent token, HTTP+SSE in Chromium at 1440x900 and 390x844 with cross-tab updates and reconnect, the GitHub webhook through the HTTP app, and the built SPA served by the HTTP process | Met: every acceptance item verified; no unrecorded behavior difference |

Step 4's rewiring was mechanical: adapter import paths changed, `createApp`
takes `{ ports, events, uiToken, ... }` where `events` is an injected
`EventHub`, tests create a real hub and close it, and CLI/MCP spawns targeted the
composition roots. No assertion changed. The only user-visible text change then
was the MCP "no agent token" hint, which named the then-current CLI entrypoint;
the Phase A cutover later pointed that hint at `curved agent add <name>`, and no
test pinned either path.

Rules that hold for every move, and for every change after them:

- A refactor never changes behavior. Public function names and input shapes
  stay where callers and tests depend on them; error codes and messages stay
  identical; HTTP bodies and statuses stay identical.
- No re-export shims and no dual conventions. A transitional re-export is
  allowed only inside the single work item that moves a symbol, and it is
  deleted before that work item ends. There is one spelling per path and one
  convention per concern. A module importing both an old and a new location is a
  defect.

## 4. Ports and transactions

Ports are declared in `src/application/ports.ts` and implemented in
`src/adapters/postgres/`. Every resource port exists: projects, features,
issues, events, meta, agents, labels, relations, tokens, passkeys, sessions,
and challenges. The Postgres executor, pool, and pg error helpers live in
`src/adapters/postgres/pool.ts`; repositories take a `Db` executor from it.
`src/application/ports.ts` also declares `EventHub` (`subscribe`, `stats`,
`close`): it is not part of `Ports` or `TransactionPorts`,
`src/adapters/postgres/event-hub.ts` implements it, and
`src/composition/server.ts` creates it, injects it into `createApp`, and closes
it during shutdown before the server and the pool.

- One ports module: `src/application/ports.ts`. It also declares the port-level
  `ActiveClaimConflict` error, alongside `Ports` and `TransactionPorts`; every
  port it declares is implemented.
- Naming convention: `<Noun>Repository` for persistence, `TokenCodec` for token
  mint/hash, `EventHub` for the LISTEN fan-out. No `Service`, `Gateway`,
  `Provider`, or `Manager` suffix.
- A `Ports` aggregate exposes the repositories plus `transaction(fn)`. The
  callback receives `TransactionPorts`: the same repositories bound to the
  transaction, with no `transaction` member, so a nested call cannot type-check:

```ts
interface TransactionPorts {
  projects: ProjectRepository;
  issues: IssueRepository;
  features: FeatureRepository;
  events: IssueEventRepository;
  meta: IssueMetaRepository;
  agents: AgentRepository;
  labels: LabelRepository;
  relations: RelationRepository;
  tokens: TokenCodec;
  passkeys: PasskeyRepository;
  sessions: AuthSessionRepository;
  challenges: WebAuthnChallengeRepository;
}

interface Ports extends TransactionPorts {
  transaction<T>(fn: (ports: TransactionPorts) => Promise<T>): Promise<T>;
}
```

Repository bindings: `bindPorts(db)` in `src/adapters/postgres/ports.ts` binds
the repositories to a given executor, and `createPorts(database)` delegates to
it, binding to the pool or, inside `transaction(fn)`, to the transaction's
connection. With no `transaction` member on `TransactionPorts`, a nested
transaction cannot type-check. The `EventHub` is not created there: only the
composition root knows the database URL for its own `LISTEN` client.

The landed ports are `ProjectRepository` (create, list, findByKey,
findWithProgressByKey, update, delete),
`FeatureRepository` (create with atomic per-project numbering, list,
lockByNumber, updateStatus),
`IssueRepository` (create with allocation, findById, findByKey, listChildren,
lockByKey, list, updateFields, updateSpec, updateStatus, block, unblock,
lockClaimCandidate, findActiveClaims, listReady), `IssueEventRepository`
(append, list), `IssueMetaRepository` (loadForIds), `AgentRepository` (create,
findByTokenHash, findByName, acquireClaimLock), `LabelRepository` (replace),
`RelationRepository` (add, remove), `TokenCodec` (mint, hash, mintNonce),
`EventHub` (subscribe, stats, close), `AuthSessionRepository` (create,
findByTokenHash, deleteByTokenHash, deleteExpired),
`WebAuthnChallengeRepository` (create, consume, deleteExpired), and
`PasskeyRepository` (create, list, count, listForRpId, countForRpId, findById,
updateCounter, delete).

Repository inventories:

| Repository | Operations |
|---|---|
| `ProjectRepository` | create (duplicate-key translation), list ordered by key, find by key, find with progress by key, update mutable fields including the archived flag, delete the project and every row it owns (false when the key is unknown) |
| `FeatureRepository` | create with atomic per-project numbering (project row lock, then `max(number) + 1`), list ordered by number with an optional status filter, lock by number, update status |
| `IssueRepository` | create with atomic per-project number allocation and the spec flag; find by id; find by key; list direct children ascending by number; lock by key; list with project and status filters ordered by project then number; update mutable fields; update the spec flag; update status and claim column; block in one statement (status `todo`, claim cleared, reason recorded); unblock in one statement (reason cleared, status and claim untouched); lock the next claim candidate with `for update ... skip locked`, excluding projects where the agent already holds a claim; find an agent's active claims with their project keys; list ready issues with blocker filtering and priority/number ordering |
| `AgentRepository` | create (duplicate-name translation), find by token hash, find by name, per-agent advisory claim lock (`acquireClaimLock`) |
| `IssueEventRepository` | append one row and return it; list by issue ordered by id |
| `IssueMetaRepository` | batch-load label names and relations for a set of issue ids in at most two statements |
| `LabelRepository` | replace an issue's label set, scoped to its project (upsert the project's labels by name, then replace the set) |
| `RelationRepository` | add a blocking edge idempotently, returning true only when a row was created; remove a blocking edge, returning true only when a row was removed |
| `TokenCodec` | mint a fresh agent token; hash a presented token for lookup; mint an unprefixed opaque base64url nonce for cookies and challenge ids |
| `AuthSessionRepository` | create a session row (token hash, method, credential id, expiry); find by token hash, never returning expired rows; delete by token hash; delete expired rows |
| `WebAuthnChallengeRepository` | create a challenge (id, challenge, kind, expiry); consume atomically by id and kind, returning the challenge or null when the row is unknown, of another kind, or expired; delete expired rows |
| `PasskeyRepository` | create a credential (duplicate id becomes `duplicate`); list every credential; count every credential; list and count credentials for an RP ID; find by id; update the counter and stamp `lastUsedAt` in one statement; delete, returning true when a row was removed |
| `EventHub` | subscribe a listener and return its release; report subscriber and client counts; close the `LISTEN` client |

Transactions:

- Repositories obtained from `TransactionPorts` are bound to that transaction's
  connection. Only flat transactions exist: no savepoints, no nested
  `transaction` call. A use case that needs two writes composes them at one
  level.
- Order before the transaction: parse and validate input and resolve actor
  context. The status, authority, and ownership checks run on the locked row
  inside the transaction. `moveIssue` follows this: validation and context
  resolution first, then lock, check, write, append event, and reload inside
  `ports.transaction`; when the move is an agent taking an issue to
  `in_progress` it takes the per-agent claim advisory lock before any row lock,
  so concurrent claims by one agent serialize the same way `claimNext` does.
- The canonical order inside the transaction - lock the row, check status and
  authority again on the locked row, write, append the event, reload the issue
  through the read model, commit - applies to the status- and claim-changing use
  cases: move, submit for review, release claim, claim next, block, unblock.
  `moveIssue` runs it in `src/application/issues.ts`; `submitForReview`,
  `releaseClaim`, `blockIssue`, and `unblockIssue` follow it in
  `src/application/queue.ts` and `src/application/blocking.ts`; and `claimNext`
  in `src/application/queue.ts` runs it in the same shape: `acquireClaimLock`,
  then `lockClaimCandidate` (which skips projects where the agent already holds
  an active issue), then the claim write, event append, and reload.
- Spec guards order their locks parent then child: a child creation locks the
  parent before the insert, a child `done -> todo` locks the parent before the
  child, and a spec `-> done` locks the spec before reading its children. Marking
  a spec locks the issue row and appends `spec` before a backlog normalization's
  `status` event.
- The other multi-statement use cases take no row lock: create issue runs the
  counter CTE and the insert in one transaction inside `IssueRepository.create`;
  update issue writes through the port and reloads; comment wraps a single event
  append through `IssueEventRepository`; set labels finds the issue inside a
  transaction, replaces the rows, and appends one `labels` event; and add
  relation resolves both issues before the transaction, inserts idempotently,
  and appends a `relation` event only when a row was created.
- Agent creation is a single insert (`createAgent` in
  `src/application/agents.ts` through `AgentRepository.create`, no explicit
  transaction). It becomes transactional only if token mint and insert must
  commit together.
- The issue read model presents an issue from its stored record, the resolved
  actor context, and its meta, and computes `allowedTransitions` from the domain
  machine. Derived fields are never persisted: there is no
  `allowed_transitions` column, and `labels`/`relations` stay in their own
  tables.

SQL invariants preserved literally:

| Invariant | Where it lives |
|---|---|
| Per-project key allocation via a counter CTE (`update projects set next_number = next_number + 1 ... insert into issues ...`) | `IssueRepository.create` in `src/adapters/postgres/repositories/issues.ts` |
| Row lock by key (`select i.id, i.key, p.key as project_key, i.status, i.is_spec, i.claimed_by, i.blocked_reason from issues i join projects p on p.id = i.project_id where i.key = $1 for update of i`), locking only the issue row (`of i`) | `IssueRepository.lockByKey` in `src/adapters/postgres/repositories/issues.ts`, used by `moveIssue`, `submitForReview`, `releaseClaim`, `blockIssue`, and `unblockIssue` |
| Candidate selection with `for update of i skip locked` | `IssueRepository.lockClaimCandidate` in `src/adapters/postgres/repositories/issues.ts`, called by `claimNext` in `src/application/queue.ts` |
| Advisory lock keyed by agent: `pg_advisory_xact_lock(727275, hashtext($1))` | `AgentRepository.acquireClaimLock` in `src/adapters/postgres/repositories/agents.ts`, called by `claimNext` in `src/application/queue.ts` |
| Migration lock: `pg_advisory_lock(727274)` shared by every runner against one database | `crates/curved-postgres/src/migrate.rs` (`MIGRATION_LOCK_KEY`) |
| Claim fence: unique partial index `issues_one_active_claim_per_agent_project` on `(claimed_by, project_id)` where `status in (in_progress, in_review)` and `claimed_by is not null` | `migrations/0013_claim_per_project.sql`, which drops `issues_one_active_claim_per_agent` from `migrations/0003_agents.sql` |
| Meta batching: at most two statements, one for labels and one for relations | `IssueMetaRepository.loadForIds` in `src/adapters/postgres/repositories/issue-meta.ts` |
| Listing budget: one row query plus those two meta statements for a non-empty page | `listIssues` in `src/application/issues.ts`; the empty-project existence check is a separate fallback, not part of the hot path |
| Append-only events: trigger `issue_events_append_only` rejects UPDATE with SQLSTATE 23001, and DELETE unless the transaction sets `curved.purge_issue_history` to `on` | `migrations/0002_issues.sql`, widened in `0010_project_delete.sql`; only `ProjectRepository.delete` sets the flag, transaction-locally, from `deleteProject` |
| Project delete cascade: `projects` owns `issues`, `labels`, events, label links, relations, and features through `on delete cascade` | `migrations/0010_project_delete.sql`, plus the feature foreign key declared in `migrations/0012_project_features.sql`; one `delete from projects where key = $1` in `src/adapters/postgres/repositories/projects.ts` |
| Change notifications: `pg_notify('issues_changed', project_id)` from triggers on issue insert/update, event insert, and feature insert/update | `migrations/0005_issue_notifications.sql` for issues and `migrations/0012_project_features.sql` for features; consumed by `src/adapters/postgres/event-hub.ts` (`ISSUES_CHANGED_CHANNEL`, one lazily opened `pg.Client` per hub, reconnect once after 1s while subscribers remain) |

## 5. Error translation policy

1. Domain failures are `ServiceError` carrying a stable `ERROR_CODES` code
   (`src/domain/errors.ts`). The only other error type that crosses a port is
   the port-level `ActiveClaimConflict`.
2. Each foreign error is translated once per crossing: adapters translate
   persistence and transport errors, use cases translate port errors
   (`ActiveClaimConflict` -> `agent_busy`), and adapters render transport
   responses. Translation happens at the boundary that produced the foreign
   error, never deeper.
3. The Postgres adapter maps SQLSTATE `23505` to `duplicate` where the use case
   treats the unique violation as a duplicate (project key, agent name). It maps
   a violation of `issues_one_active_claim_per_agent_project` to the port-level
   `ActiveClaimConflict` error. Project-key duplicate translation is implemented
   in `src/adapters/postgres/repositories/projects.ts`, agent-name translation
   in `src/adapters/postgres/repositories/agents.ts`, and the fence translation
   in `src/adapters/postgres/repositories/issues.ts`.
4. The use case converts `ActiveClaimConflict` into `agent_busy`, naming the
   agent's held key(s) in the affected project. `moveIssue` and `claimNext` do
   this by re-reading the agent's active claims after the failure, scoped to the
   locked issue's or candidate's project.
5. No pg type, `pgErrorCode`, `pgErrorConstraint`, or constraint-name string is
   used by production code outside `src/adapters/postgres/`. Both helpers are
   declared in `src/adapters/postgres/pool.ts`; `pgErrorConstraint` is imported
   only by `src/adapters/postgres/repositories/issues.ts`, and `pgErrorCode`
   only by `src/adapters/postgres/repositories/projects.ts` and
   `src/adapters/postgres/repositories/agents.ts`. Tests import both from
   `src/adapters/postgres/pool.ts`.
6. HTTP status mapping lives only in the HTTP adapter: `httpStatusFor` and
   `HTTP_STATUS` are in `src/adapters/http/errors.ts`, which
   `src/adapters/http/app.ts` imports, alongside `errorBody`.
7. Rendering per transport: HTTP returns `{ error: { code, message } }`; MCP
   returns an `isError` text result `"<code>: <message>"` (`errorResult` in
   `src/adapters/mcp/tools.ts`); the CLI writes `"<code>: <message>"` to stderr
   with exit code 1, while argv misuse is exit code 2
   (`crates/curved-cli/src/error.rs`). `curved migrate` prints the migration
   runner's `ServiceError` as `"<code>: <message>"` and sets exit code 1; it does
   no translation of its own.
8. Validation split. The adapter validates transport shape only: JSON object,
   declared field types, array-of-string, `Content-Type: application/json`, the
   1 MiB body cap, cookie/bearer presence, and webhook signature. The domain
   validates business rules: key formats, title and name lengths, priority
   range, status membership, label normalization, block reason, agent name,
   transition legality, and authority. Adapter checks are pre-filters; the
   domain check remains authoritative even when the adapter already checked.
9. Error codes and messages are API. Changing a message is a behavior change and
   needs the test that pins it updated in the same commit. The refactor kept
   every code and message; the one intentional text change was the MCP "no agent
   token" hint path, and no test pinned the old path.

HTTP status table (`HTTP_STATUS` in `src/adapters/http/errors.ts`):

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

## 6. Web layering

The web client is layered: four layers importing one way,
`ui -> application -> domain` and
`adapters -> application ports and errors + domain`, plus the composition
entrypoint. `web/src/main.tsx` is the only module that imports both `ui` and
`application`, and the only one that wires adapters: it creates the fetch
client and the passkeys adapter, calls the history router hook, uses the
realtime adapter, injects the four ports into `useWorkspace`, and renders
`AppView`. `ui` is imported only by that
entrypoint and by other ui modules. `web/src/app.tsx`, `web/src/lib/`, and
`web/src/components/` are deleted with no shims; the old 786-line `app.tsx`
became `web/src/application/workspace.ts` (orchestration) plus
`web/src/ui/AppView.tsx` (rendering).

| Layer | Owns | Forbidden | Home |
|---|---|---|---|
| Domain | `Issue`, `Project`, `ProjectFeature`, `IssueEvent`, `ReadyQueue`, `Actor`, `IssueTimeline`, `ProjectList`, `NewIssueInput`, `NewFeatureInput`, `ToastKind`, and `ToastItem` types; status/priority/event label and tone maps; feature status label/tone maps; `STATUS_ORDER`; formatting and filtering rules (`initials`, `matchesQuery`, `sortForColumn`, `countByStatus`, `relativeTime`, `absoluteTime`, `eventDetail`); pure route parsing and path builders; a safe markdown parser (`parseMarkdown`, `isSafeMarkdownHref`) that emits a typed block and inline AST; `isProjectKey`, the single project-key validator both creation surfaces use; imports the checked-in generated contract module (`contract.generated.ts`) and redeclares no shared enum or key pattern | React, network APIs (`fetch`, `EventSource`), `history`/`window`, adapters, application, UI, browser storage, any backend module | `web/src/domain/` (`contract.generated.ts`, `contract.fixtures.json`, `types.ts`, `presentation.ts`, `routes.ts`, `project-key.ts`, `markdown.ts`) |
| Application | `ApiPort`, `RealtimePort`, `NavigationPort`, `PasskeyPort`, and `IssuesChangedOptions`; `ApplicationError` and its guards; `useWorkspace` orchestration: auth and session state, project selection, issue/ready/timeline loading, refresh and tick handling, action execution with error mapping, the Ctrl/Cmd+K listener | Adapters, UI, JSX or components, `fetch`, `EventSource`, history writes, backend modules. It may import React hooks (`react` state, effect, memo, callback) but renders nothing | `web/src/application/` (`ports.ts`, `errors.ts`, `workspace.ts`) |
| Adapters | `createApiClient(): ApiPort` over `fetch`; `useIssuesChanged` and `realtime: RealtimePort` over one `EventSource`; `useHistoryRouter(): NavigationPort` over `pushState`/`replaceState`/`popstate`; `createPasskeysAdapter(): PasskeyPort` over `@simplewebauthn/browser` (WebAuthn registration and sign-in ceremonies) | UI, domain I/O; application modules other than `ports.ts` and `errors.ts` | `web/src/adapters/` (`api-client.ts`, `realtime.ts`, `history.ts`, `passkeys.ts`) |
| UI | React components and styles only; receives data and callbacks; `ProjectOverview.tsx` renders the project overview, including the numbered Features section, `FeatureDialog.tsx` creates a feature, `Markdown.tsx` renders a parsed markdown AST with React elements, and `MarkdownField.tsx` is a description textarea with a preview toggle | `fetch`, `EventSource`, `history`, adapters, domain I/O | `web/src/ui/` (`AppView.tsx`, `Board.tsx`, `Boot.tsx`, `CommandPalette.tsx`, `DeleteProjectDialog.tsx`, `Dialog.tsx`, `FeatureDialog.tsx`, `IssueDetail.tsx`, `Markdown.tsx`, `MarkdownField.tsx`, `Modal.tsx`, `NewIssueDialog.tsx`, `PasskeysDialog.tsx`, `ProjectDialog.tsx`, `ProjectOverview.tsx`, `ProjectSetup.tsx`, `ProjectsPage.tsx`, `Queue.tsx`, `RelationSelect.tsx`, `RelationsDialog.tsx`, `Shell.tsx`, `SignIn.tsx`, `Toasts.tsx`, `ui.tsx`, `styles.css`) |
| Composition | Mount the app: wire the adapters, call the history hook and use the realtime adapter, inject the four ports into `useWorkspace`, render `AppView` | Business rules, transport, domain I/O | `web/src/main.tsx` |

Adapters translate transport into the application vocabulary: `api-client.ts`
turns a network failure into `ApplicationError(0, "network", ...)` and a non-ok
response into `ApplicationError(status, code, message)`; `realtime.ts` filters
`issues_changed` frames by project id and reconnects after 1s; `history.ts` owns
`pushState`/`replaceState` and `popstate`, holds the parsed route in state, and
mirrors the latest route in a ref so `NavigationPort.route` is a call-time getter
of the route already applied to the address bar: an async continuation that
resumes before React commits still reads the applied route. It dispatches a
`navigate` `CustomEvent` on every change, exposing only `NavigationPort`. The
paths, verbs, and bodies the client sends are unchanged from before the split.

Rules:

- UI components receive data and callbacks. They do not call `fetch`,
  `EventSource`, `window.history`, or any module that does, and no component
  imports an adapter module.
- Orchestration lives in application. A component may own local presentation
  state (an open dialog, a draft string); it must not own loading, refresh, or
  auth sequencing.
- Route parsing and path building are pure domain functions. History writes and
  `popstate` listeners are the history adapter.
- One ports module: `web/src/application/ports.ts`. An adapter implements a
  port; application code depends on the interface only.

Web tree:

```
web/src/
  domain/       contract.generated.ts  contract.fixtures.json
                types.ts  presentation.ts  routes.ts  project-key.ts
                markdown.ts
  application/  ports.ts  errors.ts  workspace.ts
  adapters/     api-client.ts  realtime.ts  history.ts  passkeys.ts
  ui/           AppView.tsx  Board.tsx  Boot.tsx  CommandPalette.tsx
                DeleteProjectDialog.tsx  Dialog.tsx  FeatureDialog.tsx
                IssueDetail.tsx  Markdown.tsx  MarkdownField.tsx
                Modal.tsx  NewIssueDialog.tsx  PasskeysDialog.tsx
                ProjectDialog.tsx  ProjectOverview.tsx
                ProjectSetup.tsx  ProjectsPage.tsx  Queue.tsx
                RelationSelect.tsx  RelationsDialog.tsx  Shell.tsx
                SignIn.tsx  Toasts.tsx  ui.tsx  styles.css
  main.tsx      composition entrypoint: only module importing both application and ui
```

### Comparison with the reference client

`/home/dietkyle/projects/contract-iq/apps/frontend/src` is a prototype, not a
model implementation: many files start with `// @ts-nocheck`, data is mocked, and
several views call transport hooks directly. It is used here only to make the
mapping concrete. The path is machine-local and the comparison is illustrative;
the repository has no dependency on it.

| Reference directory | What it holds | Curved layer | What the example lacks |
|---|---|---|---|
| `api/` (`client.ts`, `endpoints.ts`, `hooks.ts`, `auth.ts`) | `fetch` wrapper, TanStack Query hooks, auth headers from `localStorage` | Adapters (client) plus application (orchestration behind ports) | No port boundary; hooks are called straight from views; errors collapse to a generic `Error`, so no stable code reaches the UI |
| `components/` | Presentational primitives (badge, button, card, sidebar) | UI | `@ts-nocheck`, no data/callback contract, no separation from page logic |
| `design-system/` | CSS tokens and global styles | UI styling | Tokens only; no component behavior |
| `data/` (`mock.ts`) | Fixture records exported as production code | No counterpart | No domain types; fixtures live in the app tree |
| `lib/` (`cn`, `formatCurrency`, `daysUntil`) | Pure formatting helpers | Web domain | No status contract, no route parsing, no filtering rules |
| `routes/` and `views/` | Page components; views import `api/hooks` | UI pages | Transport inside views; `currentView` navigation comes from state, not a parsed URL |
| `stores/` (zustand) | `sidebarOpen`, `currentView` | Application/UI state | Navigation state in a store instead of route parsing |
| `__tests__/` | Smoke tests | Web domain tests (no web runner yet) | Covered by neither layer definition nor a port |

## 7. Testing policy

Tests prove exterior behavior. They call the seam an end user or agent hits, not
a private function, not SQL text, not the module graph.

The Rust migration adds a parity gate beside those suites. The harness in
`test/parity/` is black-box at the binary and HTTP seams: it spawns the Rust
`curved` binary selected by `CURVED_CLI_BIN`, the Rust `curved mcp` stdio
process, and the Node HTTP server, and compares what they emit against
checked-in goldens; the CLI and MCP goldens are frozen (the MCP transcript is
recorded from the reviewed Rust implementation), and the HTTP golden is still
recorded from Node until that slice moves. It runs as `npm run parity` (the
`Parity` CI job), not inside `npm test`, because the existing unit and
integration suites remain the regression contract for the in-process seams and
for behavior that is not a wire format. The harness never mocks SQL, never
re-implements a domain rule, and its CLI goldens are frozen now that the Node
CLI is retired.

The existing suites are the regression contract: the tests under `test/`, run by
`npm test`
(`node --test --test-concurrency=1 test/*.test.ts`).
They need the Postgres from `docker compose` on port 55432: `bash scripts/db.sh`
bootstraps it, and `test/helpers/db.ts` refuses any database whose name does not
start with `curved_test`.

The migration may update imports and setup in those files; it may not weaken an
assertion or delete a case to make a move pass. If a rule moves, its test moves
with it and keeps asserting the same code, message, or state.

| Seam | Files | What it proves |
|---|---|---|
| Feature domain contract in isolation | `test/feature-domain.test.ts` imports the domain modules directly (`features.ts`, `validation.ts`, `types.ts`, `errors.ts`), with no database and no app | The three status names and the `planned` default, every legal edge and every other edge illegal, `isFeatureStatus` and `validateFeatureStatus`, title/description/number validation boundaries, and the record's contract fields |
| Application use cases against a real Postgres test database | `test/transitions.test.ts`, `test/issues.test.ts`, `test/agents.test.ts` (claim and queue cases), `test/blocking.test.ts`, `test/comments.test.ts`, `test/labels.test.ts`, `test/relations.test.ts`, `test/events.test.ts`, `test/specs.test.ts`, `test/projects.test.ts` (use cases, plus the transaction-scoped ports commit/rollback and repository find-by-key cases), `test/feature-use-cases.test.ts` and `test/feature-persistence.test.ts` (feature use cases and their repository, notification, and cascade proofs); setup via `openTestDatabase` in `test/helpers/db.ts` | Transition graph and actor authority, spec creation/marking/guards and queue exclusion, claim fence, claim-column transitions, event appends, error codes and messages, per-project feature numbering (including concurrent creates), listing order and status filter, the feature status graph with human-only moves, and feature rows dying with their project |
| HTTP routes against the built app | `test/http.test.ts` constructs `createApp` with ports and a real `createEventHub` instance (closed in teardown) and calls `app.handle` with real `Request` objects; its SPA fallback cases construct their own `createApp` with a fixture `webDistDir`. `test/feature-http.test.ts` drives the feature routes through `createApp` the same way. `test/github.test.ts` also belongs here: it creates a hub and drives webhook cases through `createApp`; only its three pure-helper cases and the use case guard case that bypasses HTTP do not | Status codes, auth (UI bearer, session cookie, `crv_` agent bearer), payload shapes, no-CORS and JSON rules, SPA serving and 503, webhook signature and event mapping, feature create/list/move with the human/agent split and the 404/409 rules |
| SSE and the event hub | `test/sse.test.ts` and `test/event-hub.test.ts` for the Node reference, plus the Rust handler in `crates/curved-http/src/sse.rs` and the differential in `npm run parity`; `crates/curved-postgres/src/event_hub.rs` runs the real hub against Postgres | `ready`/`issues_changed`/`ping` frames and exact headers, cookie-only stream auth, one LISTEN client shared by subscribers, subscription release on cancel, and feature insert/update notifications reaching the same channel (proven by `test/feature-persistence.test.ts`) |
| Spawned CLI | `test/parity/cli.test.ts` replays the frozen golden corpus through the Rust `curved` binary selected by `CURVED_CLI_BIN` (default `target/release/curved`) as a child process | argv parsing, output, exit codes, agent token handling |
| Spawned MCP stdio process | `test/parity/mcp.test.ts` replays the frozen transcript through the Rust `curved mcp` process selected by `CURVED_MCP_BIN`/`CURVED_MCP_ARGS` (default `target/release/curved` + `["mcp"]`); `test/mcp.test.ts` still runs the legacy Node adapter (`src/composition/mcp.ts`) through `StdioClientTransport` until CRV-50 | Tool schemas, agent resolution from `CURVED_AGENT_TOKEN`, results and error results |
| Raw-SQL invariant proofs | `test/events.test.ts` and `test/comments.test.ts` assert SQLSTATE `23001` on UPDATE and DELETE of `issue_events`; `test/projects.test.ts` proves the same DELETE still fails outside the project-delete path; `crates/curved-testing/tests/migrate.rs` proves the embedded runner applies each file once and the schema catalog matches the checked-in golden | Database-enforced invariants that no TypeScript test can prove |
| Import direction | `test/architecture.test.ts` spawns `scripts/check-architecture.mjs` | The repository passes the nine import rules and the contract-declaration rule; seven fixture trees fail: application -> adapter, domain -> `pg`, web ui -> adapter, web application -> adapter, web domain -> a backend module (a general one and the backend project key contract), and a shared-symbol redeclaration (section 9). This is a gate, not behavior coverage |

Additional rules:

- No new implementation-detail tests: do not assert that a helper exists, that a
  function has a particular statement count, or that a module imports another
  module. `npm run check:arch` covers import direction (section 9); it is not a
  substitute for a behavior test. The one named exception is the existing
  query-budget assertion in `test/labels.test.ts` (three statements for a
  listing page, SQL text filtered for `issue_labels` and `issue_relations`): the
  budget is part of the contract, so it stays and must not be weakened, but it
  is not a substitute for behavior coverage.
- Do not replace the real database with a mock. The SQL invariants are the
  product.
- Every new rule (a new edge, a new fence, a new claim rule) needs a test at the
  seam an agent or human actually uses, which fails without the change.

Web testing today: there is no unit test framework for the SPA (no web test
script, no DOM test runner). Current evidence, re-run by LAS-176 from a clean
state, is `npm run check` (typecheck, architecture check, and the tests),
`npm run build` (`npm run typecheck` then `npm run build:web`, a `vite build`),
and a browser pass at 390x844 and desktop, which LAS-175 performed and LAS-176
repeated: both viewports, sign-out and sign-in with rejected and accepted
tokens, first-run project setup on a fresh database, board, ready queue, issue
detail transition and comment, Ctrl/Cmd+K palette, cross-tab SSE refresh, and a
server-restart reconnect, with no console errors. This is a known constraint:
web formatting, filtering, and route parsing have no automated proof today. When
a web runner is added, the pure web domain (status maps, filters, sorting,
route parsing) is the first place to test, not component snapshots.

## 8. Review checklist

For a new module or a moved one:

- [ ] Which layer is this? Does its path match the layer map in section 1
      (server) or section 6 (web)?
- [ ] Does it import only inward (domain imports nothing; application imports
      domain and ports; adapters import domain, application ports and use cases,
      and only the sanctioned peer set `http` -> `github`, `sse`, `static`)?
      This is machine-checked by `npm run check:arch`; review the cases the
      check cannot see.
- [ ] Is any rule from section 2 duplicated here: an enum, a regex, a transition
      edge, an authority check, a default?
- [ ] Are foreign errors translated exactly once, at this boundary, with no pg
      shape leaking inward?
- [ ] Is the transaction boundary right? N/A when the use case takes no row lock;
      otherwise multi-statement or lock-dependent work in one transaction, flat,
      ordered lock -> check -> write -> append event -> reload.
- [ ] Is the new behavior proven at an exterior seam in `test/`, and does the
      proof fail without the change?
- [ ] Is the web component presentational: data in props, callbacks out, no
      `fetch`, `EventSource`, or `history`?
- [ ] Is this a second convention (a new suffix, a new error class, a new ports
      module, a new SQL helper) where one already exists?
- [ ] Does the change keep `npm run check` green without weakening an assertion?
- [ ] Does the web file sit in the layer its path names (`domain`, `application`,
      `adapters`, `ui`), with ports declared in `application/ports.ts` and
      components free of transport (`fetch`, `EventSource`, `history`, adapter
      modules)?
- [ ] Does the change add, remove, rename, or move a file or a port member? Then
      this file's layer table, trees, ports prose, repository inventory, and
      `TransactionPorts` snippet are updated in the same change.

## 9. Enforcement

`npm run check` is the normal gate. It runs `npm run typecheck` (server and web
configs), `npm run check:arch`, `npm run check:docs`, and `npm test`.
`./scripts/init.sh` runs install, database (`bash scripts/db.sh`), check, then
build; `--no-install` skips only install. `./scripts/clean-state.sh` is the
end-of-session gate.

`npm run check:arch` runs `node scripts/check-architecture.mjs`: plain Node ESM,
no dependencies. It walks `src/**/*.ts` and `web/src/**/*.ts(x)` (skipping
`node_modules`, `dist`, and `test`), extracts static imports, side-effect
imports, dynamic imports, and `require` specifiers, resolves relative paths
against the repository root, and applies nine import rules plus one
source-content rule:

| Rule | Applies to | Forbids |
|---|---|---|
| `domain-boundary` | `src/domain/**` | `src/application/**`, `src/adapters/**`, `src/composition/**`, `pg`, `node:*`, `react`, `react-dom` |
| `application-boundary` | `src/application/**` | `src/adapters/**`, `src/composition/**`, `pg`, `node:*`, `react`, `react-dom` |
| `adapter-boundary` | `src/adapters/**` | `src/composition/**`, and any other adapter directory outside the sanctioned set `http` -> `github`, `sse`, `static` |
| `pg-import` | all of `src/**` outside `src/adapters/postgres/**` | `pg` |
| `web-backend-import` | `web/src/**` | every backend module (no exceptions) |
| `web-domain-layer` | `web/src/domain/**` | `react`, `react-dom`, web adapters, web application, web ui |
| `web-application-layer` | `web/src/application/**` | web adapters, web ui |
| `web-ui-layer` | `web/src/ui/**` | web adapters |
| `web-adapter-layer` | `web/src/adapters/**` | web ui |
| `web-contract-declaration` | all of `web/src/**` outside `web/src/domain/contract.generated.ts` | declarations of the shared contract symbols `STATUSES`, `PROJECT_STATUSES`, `FEATURE_STATUSES`, `EVENT_KINDS`, `ACTOR_TYPES`, `PRIORITIES`, `PROJECT_KEY_PATTERN`, `Status`, `ProjectStatus`, `FeatureStatus`, `EventKind`, `ActorType`, `Priority` |

Root-level `src/adapters/*.ts` files have no adapter subdirectory, so
`adapter-boundary` permits any adapter to import them; that is the shared-utility
escape hatch in section 1. The four web layer rules apply to the landed
`web/src/{domain,application,adapters,ui}` directories.

It prints one line per violation, `path: forbidden import "specifier" (rule)`
for an import rule or `path: redeclares contract symbol "SYMBOL"
(web-contract-declaration)` for a redeclaration, and exits 1; on success it
prints `architecture: ok (<N> files)` and exits 0; a bad argument exits 2.
`--root <dir>` points the walker at another tree, which is how
`test/architecture.test.ts` runs it: one case proves the real repository
passes, and seven fixture trees prove a violation fails for application ->
adapter, domain -> `pg`, web ui -> web adapter, web application -> web adapter,
web domain -> a backend module, both a general one (`web/src/domain/bad.ts`
importing `src/application/ports.ts`) and the project key contract
(`web/src/domain/bad-key.ts` importing `src/domain/keys.ts`), and a
redeclaration of a shared symbol (`web/src/domain/redeclare.ts` declaring
`Status`); a further fixture (`web/src/domain/reexport.ts`) proves a type-only
re-export of a contract symbol is allowed.

The `pg` rule is scoped to production code under `src/**`; `test/` is outside
the walk. The test tree's pg-error assertions import `pgErrorCode` and
`pgErrorConstraint` from `src/adapters/postgres/pool.ts`, and the event suites
keep their raw SQLSTATE assertions.

Composition roots are exempt by construction: `src/composition/**` may import any
inward layer, and that is the only place allowed to read `process.env` and
construct a pool. No dual-role file remains on either side: every backend file
sits in exactly one layer, and every file under `web/src/` sits in its layer,
with `web/src/main.tsx` as the only web composition module.

Two limits worth stating rather than hiding:

- The declaration scan covers only the listed shared contract symbols; a
  duplicated rule outside that vocabulary (another enum, a second regex) stays
  a review item. Import direction and declarations are complementary checks, so
  neither substitutes for the other.
- Browser globals (`fetch`, `EventSource`, `history`) are not imports, so the
  "UI receives data and callbacks" rule is enforced by review and by the web
  application ports until a lint rule covers them. The specifier scan is also
  text-based: a computed `import()` or `require()` target is not seen.

## 10. Verification record (LAS-176)

LAS-176 closed the refactor on 2026-11-17. It re-ran the baseline and
clean-state gates and repeated the entry-point smokes; this section records what
was proven, so a later change can tell evidence from assumption. No gate failed
and no product behavior changed.

### Static boundary proof

- `src/domain/` holds 11 files importing only sibling domain modules: zero bare
  or package specifiers.
- `src/application/` holds 14 files importing only `../domain/*.ts`,
  `./ports.ts`, and its own use-case modules. No `pg`, `node:*`, `react`,
  crypto, adapter, composition, or `process.env` reference appears there.
- All 12 old-layer paths are absent: `src/services/`, `src/db.ts`,
  `src/config.ts`, `src/migrate.ts`, `src/server.ts`, `src/cli.ts`,
  `src/http/`, `src/mcp/`, `web/src/app.tsx`, `web/src/lib/`,
  `web/src/components/`, and `web/src/styles.css`. No `export ... from`
  re-export shim exists anywhere in `src/` or `web/src/`.
- The nine rules in `scripts/check-architecture.mjs` match section 9, every
  file under the walked trees falls in a layer, and the check reports
  `architecture: ok (94 files)` on the current tree.

### Behavior audit

The audit covered `899e62f..c97af0f`, where `899e62f` is the commit before
LAS-169 and `b079662` is the LAS-169 commit itself. It found no unrecorded
product behavior difference. The only deltas:

- Test wiring and imports: `testDb.db` -> `testDb.ports`, `createApp` options,
  spawn paths, and helper calls.
- Three semantically identical test expressions: `hashAgentToken` ->
  `createTokenCodec().hash`, the rollback test using the transaction handle it
  was testing, and the missing-build test de-wrapped because `App.close` is
  gone.
- The architecture suite's fixture rename `web/src/lib` -> `web/src/domain`
  and one new architecture case, taking the suite from 189 to 195 tests.
- One user-visible text change: the MCP blank-token hint named the then-current
  CLI entrypoint. The Phase A cutover later pointed it at
  `curved agent add <name>`, and no test pinned either path.
- Entrypoint commands moved to `src/composition/*` in `package.json` and
  `scripts/db.sh` at LAS-176; the Phase A cutover then replaced the CLI
  entrypoint with the Rust binary while `mcp` and the HTTP server stay Node.
- Internal seams: `createApp` takes an injected `EventHub` and has no
  `close()`; the web history hook memoizes route and navigate.

### Runtime evidence

Each smoke ran against a throwaway `curved_test_*e2e176*` database, dropped
afterward. No repository file was edited and no listener was left behind.

- CLI on a fresh database: `project add`, `project list`, `issue add`,
  `issue list`, `issue show`, `issue move`, and `agent add --json` (which
  minted a `crv_` token) all produced the documented output.
- MCP over stdio with that real token: `tools/list` returned exactly the
  documented tool set; `list_ready`, `claim_next` (claiming the issue and naming the agent),
  a second `claim_next` returning `agent_busy` with the active key, `comment`,
  `submit_for_review` (which kept the claim), `get_issue`, `claim_next` while
  in review returning `agent_busy`, `release_claim` from in review returning
  `illegal_transition`, a human move to done, `claim_next` claiming the next
  issue, `mark_blocked`, and `create_issue` all behaved as documented; a bogus
  token returned `not_authenticated: agent token is not valid`.
- HTTP and SSE in Chromium at 1440x900 and 390x844: `/` served the built SPA
  with CSS, JS, and fonts at 200; a wrong UI token was rejected inline and the
  real token set the HttpOnly `curved_session` cookie; first-run setup created
  the project with a toast; `/new` created an issue and the board showed all
  five lanes with counts; a CLI-created issue appeared in both tabs without a
  reload over one `EventSource` and one navigation entry; the queue showed
  READY 1 / IN FLIGHT 1; the issue deep link rendered its timeline and accepted
  a UI comment; Ctrl/Cmd+K searched and navigated; the phone tab showed the
  five status tabs at 44x78 px with counts and no horizontal overflow. The
  first SSE frame was `event: ready`.
- Reconnect: with the server stopped, both tabs recorded `EventSource` errors
  and `readyState=2`; after restart the adapter reconnected (a new stream,
  `readyState=1`, `ready` within about 5 ms of the port accepting connections,
  inside the 1 s retry), and a new CLI comment and issue appeared in both tabs
  without a reload. Clean loads produced 0 console entries and 0 page errors.
- Webhook through the HTTP app: a valid signed `opened` pull request moved an
  in-progress issue to in review with exactly one `git` status event; replay
  was ignored with `{"ok":true,"ignored":true}` and no second event; wrong and
  missing signatures returned 401 `not_authenticated`; an unknown key, an
  `opened` PR for a todo issue, `push`, and an unmerged closed PR were ignored
  with 200; malformed JSON with a valid signature returned 400 `validation`; a
  merged closed PR moved in review to done; `GET /webhooks/github` returned
  404; a server started without `GITHUB_WEBHOOK_SECRET` returned 503
  `webhook_not_configured` and left data untouched.
- Unknown `/api` paths returned JSON 404, not HTML.

### Intentional deviations

- Fixed warm near-black palette, no light mode, and self-hosted fonts (LAS-152)
  remain. They are recorded product decisions; the refactor did not revisit
  them.
- The MCP blank-token hint now names `curved agent add <name>`, matching the
  Rust binary that serves the CLI (CRV-37); the composition entrypoint it named
  at LAS-176 is gone, and no test or documented contract pins the string.
- HTTP, MCP, and CLI error codes and messages are otherwise unchanged;
  rendering stays `"<code>: <message>"` per section 5.
- `createApp` takes an injected `EventHub` and exposes no `close()`; the tests
  own hub lifetime. The HTTP surface and payloads are unchanged.

### Known limits

- The architecture check is path- and specifier-based: it cannot see a
  duplicated rule or literal, a computed `import()`/`require()` target, or a
  browser global used directly.
- There is no frontend test runner, so web formatting, filtering, and route
  parsing still have no automated proof.
- The browser smoke is manual and was run twice (LAS-175, LAS-176); it is not a
  CI job.
