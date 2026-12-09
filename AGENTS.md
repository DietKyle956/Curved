# AGENTS.md

`curved`: a lightweight, agent-first issue tracker (a Linear the agents can drive).
Read this file and `initial_idea.md` before writing code.

## Product constraints (hard)

The value is the state machine and the API, not the UI. Enforce these in code, never
in prompts:

- Statuses: Backlog -> Todo -> In Progress -> In Review -> Done. Legal transitions are
  validated in the service layer; illegal ones return an error, not a silent write.
- Specs are human-only planning containers (`issues.is_spec`). A spec runs
  Todo -> In Progress -> Done, with `in_progress -> todo` and `done -> todo`;
  Backlog and In Review are closed to it. Agents and the git actor may not
  create, mark, move, review, or claim a spec, and `list_ready`/`claim_next`
  exclude them. A spec cannot enter Done while any direct child is not Done;
  adding a child to a Done spec and reopening a child of a Done spec are
  rejected. Specs are excluded from project progress and board counts.
- One active issue per agent per project (`in_progress` or `in_review`),
  enforced by a partial unique index. An agent may hold one active issue in
  each of several projects; a second claim in a project where it already holds
  one fails with `agent_busy` until that issue is done or released.
- `issue_events` is append-only status history: no code path updates a row, and
  the only DELETE is the one that removes a whole project with its issues.
- Agents use the tool interface only (`list_ready`, `claim_next`, `comment`,
  `submit_for_review`, `mark_blocked`, plus `create_feature` and
  `list_features` for the plan and `add_relation`/`remove_relation` for the
  dependency graph). No agent writes SQL or touches tables.
- Humans and agents may add and remove blocking relations between any two
  existing issues in any projects, with no claim required and a spec allowed on
  either side; `git` and `system` may not. Adding an existing edge or removing
  an absent one is idempotent, and an agent's `relation` event body carries its
  name.
- Per-project sequential IDs (`TAC-014` style), assigned atomically.
- Projects are human-managed: a project key never changes, archive is the
  reversible stop, and delete permanently removes the project with its issues,
  timeline, labels, relations, and numbered features. Delete is human only,
  requires the caller to repeat the key, and has no restore.
- A project carries a numbered feature plan (`F1`, `F2`, ...) with its own
  closed graph: `planned -> in_progress`, `in_progress -> planned | done`, and
  `done -> in_progress`. Humans and agents may add features; only a human may
  move one. Features are independent of issues, claims, and project progress.

## Startup workflow

1. `pwd` to confirm the repo root.
2. `./scripts/init.sh` to see the last ten commits and prove the baseline; it
   builds the Rust `curved` binary before the database step.
3. `curved ready` to choose the next work item.
4. If the baseline is red, fix that before adding features.

## Branch and merge workflow

`main` is the released history. `working` is the integration branch. All work
lands through pull requests, and a human is the only actor that promotes
`working` into `main`.

The loop for every task:

1. Branch from `working`, never from `main`, and never commit directly to
   `working`: `git switch working && git pull --ff-only && git switch -c <KEY>-<slug>`.
   `curved git-branch <KEY>` prints the same `<KEY>-<slug>` shape.
2. Do the work, committing in focused steps. Keep `./scripts/init.sh` green.
3. Push the feature branch: `git push -u origin <KEY>-<slug>`.
4. Open the pull request against `working`:
   `gh pr create --base working --head <KEY>-<slug>`. The PR body is generated
   with the `pr` skill; this is not optional.
5. CI's required checks are `Verify`, `Parity`, and `Rust`, which run on every
   push and pull request targeting `working` or `main`.
6. The `Auto-merge to working` workflow waits for the required checks, merges
   the feature PR with a merge commit, opens the `working` -> `main` promotion
   PR in the same run, and deletes the feature branch. Do not merge feature PRs
   by hand, and do not use GitHub native auto-merge: repository-level
   auto-merge is disabled, so `gh pr merge --auto` is not the path.
7. The promotion PR (`working` -> `main`) is the human gate: never merge it,
   never approve it, never enable auto-merge on it. If it is missing after a
   merge, run `gh workflow run promote.yml --ref working`.
8. Record evidence on the Curved issue. The GitHub webhook normally moves the
   issue to In Review when the PR opens and to Done when the feature PR merges
   into `working`; if it already did, do not force an illegal transition.

```text
main                  released history, human-approved merges only
  ^
  |  promotion PR (a human merges after review)
working               integration branch, Verify/Parity/Rust-gated
  ^
  |  feature PR (auto-merged when the required checks are green)
<KEY>-<slug>          one branch per Curved issue
```

## Current state

- Runtime: the Rust `curved` binary (built at `target/release/curved` and selected by `CURVED_CLI_BIN`, or installed as `curved`) drives projects, features, issues, comments, transitions, blocking, and claims; the TypeScript CLI is retired. `curved mcp` serves the twelve MCP tools over stdio natively from that binary, reading `DATABASE_URL` (default `postgres://curved:curved@127.0.0.1:55432/curved`) and `CURVED_AGENT_TOKEN` and exiting 0 on stdin EOF or a signal; the Node MCP adapter remains only as the legacy parity oracle until CRV-50 retires Node. The HTTP API (`npm start`, `PORT` default 4747) still runs on Node and owns the remaining routes outside the slices below; the Rust `curved serve` process (`app-rs`, same image and environment) serves the HTTP read cluster, session create/delete, the project and feature writes, the issue create/patch/label-replacement/unblock writes, the B5 agent flow (issue transition/comments/relations/block/release and claim-next), the B7 webhook (`POST /webhooks/github`), the B8 event stream (`GET /api/events`), the B9 static SPA (every top-level `GET`/`HEAD` outside `/api`, `/api/*`, and the exact `/webhooks/github`), and the B10 passkey routes (`/api/passkeys*` and `/api/session/passkey*`) behind Caddy. A release `curved` embeds `web/dist` at compile time, so a release build without it fails; debug builds read `CURVED_WEB_DIST` or `web/dist` under the cwd, and `CURVED_WEB_DIST` overrides either default with a directory. `deploy/routes.caddy` sends GET `/api/me`, `/api/ready`, `/api/projects`, `/api/projects/*`, `/api/issues`, and `/api/issues/*` to `READS_UPSTREAM` (default `app-rs:4747`), `POST` and `DELETE /api/session` to `SESSION_UPSTREAM` (default `app-rs:4747`), `POST` on `/api/projects` plus `POST`, `PATCH`, and `DELETE` under `/api/projects/*` to `WRITES_UPSTREAM` (default `app-rs:4747`), `POST /api/issues`, `PATCH /api/issues/<key>`, and `POST /api/issues/<key>/labels` plus `POST /api/issues/<key>/unblock` to `ISSUES_UPSTREAM` (default `app-rs:4747`), `POST` on `/api/issues/<key>/transition`, `/comments`, `/relations`, `/block`, and `/release` plus `DELETE` on `/api/issues/<key>/relations/<blocking>` and `POST /api/claims/next` to `AGENT_UPSTREAM` (default `app-rs:4747`), `GET /api/events` to `EVENTS_UPSTREAM` (default `app-rs:4747`), `POST /webhooks/github` to `WEBHOOK_UPSTREAM` (default `app-rs:4747`), every method on `/api/passkeys` and `/api/passkeys/*` plus `/api/session/passkey` and `/api/session/passkey/*` to `PASSKEYS_UPSTREAM` (default `app-rs:4747`), every top-level `GET`/`HEAD` outside `/api`, `/api/*`, and the exact `/webhooks/github` to `STATIC_UPSTREAM` (default `app-rs:4747`), and every other request to `APP_UPSTREAM` (Node), so no write matcher claims a read, and the routes outside those matchers stay with Node; setting `READS_UPSTREAM=app:4747`, `SESSION_UPSTREAM=app:4747`, `WRITES_UPSTREAM=app:4747`, `ISSUES_UPSTREAM=app:4747`, `AGENT_UPSTREAM=app:4747`, `WEBHOOK_UPSTREAM=app:4747`, `EVENTS_UPSTREAM=app:4747`, `STATIC_UPSTREAM=app:4747`, or `PASSKEYS_UPSTREAM=app:4747` and recreating Caddy returns that slice to Node without a snippet edit.
- Operations: a multi-stage Docker image (the Node runtime plus the static musl `/curved` with the SPA embedded in release builds) and a four-service production compose stack (`db`, Node `app`, Rust `app-rs`, Caddy) behind Caddy TLS; `deploy/release.sh` runs the pre-deploy backup and release order, with `deploy/backup.sh` and `deploy/restore.sh` for recovery; the keepalive timer, the agent tunnel, and deployed-commit parity are documented in `deploy/provisioning.md` and `docs/operations.md`.
- Model: the domain layer enforces the status machine and actor matrix, the human-only spec graph and its Done/hierarchy guards, one active issue per agent per project (partial unique index), an append-only `issue_events` timeline whose rows leave only with a deleted project, per-project sequential keys, labels, and blocking relations; each project also owns a numbered feature plan (`F1`, `F2`, ...) with a closed `planned` / `in_progress` / `done` graph that humans and agents may populate and only humans may move; projects are human-managed with archive as the reversible stop and delete as the irreversible one; agents act only through the tool interface; blocked issues are absent from ready and unclaimable, and specs are absent from ready and progress counts.
- Auth: humans use the UI bearer or an opaque `curved_session` cookie, including passkey login; agents present `crv_` bearer tokens. `POST /webhooks/github` verifies `x-hub-signature-256`, then moves pull requests to In Review and merged pull requests to Done as the `git` actor; `git-branch` prints the issue branch.
- Architecture: `ARCH.md` holds `src/domain` -> `src/application` -> `src/adapters` -> `src/composition` under a one-way dependency rule enforced by `scripts/check-architecture.mjs`; the CLI lives in the Rust workspace (`crates/curved-cli` plus composition), and the web tree mirrors the layering as `domain`, `application`, `adapters`, and `ui` with a single `main.tsx` root.
- Rust core: one `curved` binary serves every CLI path and dispatches six reserved subcommands (`serve`, `migrate`, `mcp`, `healthcheck`, `version`, `hmac`) before CLI parsing; `version`, `hmac`, `healthcheck`, `migrate`, and the CLI verbs are implemented, `serve` now serves the B1 read cluster, the B2 session create/delete routes, the B3 project and feature write routes, the B4 issue create, patch, label replacement, and unblock routes, the B5 issue transition, comments, relations, block, release, and claim-next routes, the B7 webhook route, the B8 event stream, the B9 static SPA for top-level `GET`/`HEAD` outside the API and webhook branches, and the B10 passkey routes (`/api/passkeys*` and `/api/session/passkey*`) behind the Caddy matchers, and `mcp` serves the twelve tools natively. `curved-domain` holds the status/spec/feature graphs, actor matrix, claim policy, keys, validation, and error codes; `curved-application` holds the object-safe ports, transaction surface, read model, and use cases; `curved-postgres` holds the pool/transaction store, every repository, the LISTEN hub, and the embedded migration runner over the frozen thirteen SQL files and the text `schema_migrations` ledger; `curved-crypto` holds the token codec. `cargo xtask arch` enforces the crate matrix from `cargo metadata` against failing fixture crates; Node still runs the HTTP routes the read, session, write, issue write, agent-flow, webhook, event, static, and passkey matchers do not claim, and its MCP adapter survives only as the parity oracle.
- Gates: `./scripts/init.sh` runs the baseline (install, Rust build with `web/dist` built first, database, check, build) and prints the last ten commits; `npm run parity` replays the frozen CLI goldens through the Rust `curved` binary, the MCP golden through Rust `curved mcp`, the HTTP goldens through Node, and the HTTP read, session, project/feature write, issue write, agent-flow, passkey, webhook, and event slices through the mixed-owner replay (Node writes the rest of the dialogue, Rust serves the read cluster, session create/delete, the project and feature writes, issue create/patch/labels/unblock, the agent transition/comments/relations/block/release/claim-next exchanges, the passkey routes with Node the fallback, the `POST /webhooks/github` webhook exchange, the same `http-api.json` golden, and the SSE differential: the `ready` frame, one `issues_changed` frame, and exact headers against the Node stream), the static SPA edge cases through the `http-edge.test.ts` Rust replay, with the binary-level contract also pinned by `crates/curved/tests/http_static.rs`, and parity is a required CI check alongside `Verify` and `Rust`; the Rust workspace gates are `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask arch`, `cargo xtask contract --check`, `cargo test --workspace -- --test-threads=1`, and `cargo build --workspace --release`; `scripts/init.sh`, the `Rust` CI job, and `scripts/acceptance.sh` build `web/dist` before the release Rust build because it is embedded; `npm run acceptance -- --events-node` (or `EVENTS_UPSTREAM=app:4747`) proves the event-stream rollback direction, `npm run acceptance -- --static-node` (or `STATIC_UPSTREAM=app:4747`) proves the static rollback direction, and `npm run acceptance -- --passkeys-node` (or `PASSKEYS_UPSTREAM=app:4747`) proves the passkey rollback direction; this file carries no numbers.
- Next work: `curved ready`. The passkey routes are native Rust behind `PASSKEYS_UPSTREAM` (default `app-rs:4747`), with `PASSKEYS_UPSTREAM=app:4747` returning them to Node; the Rust port is otherwise validated slice by slice against the frozen corpus in `test/parity/`; see `docs/parity.md`.

## Directory page

| Path | Role |
|---|---|
| `README.md` | Public overview: what Curved is, its invariants, a quick start, and the documentation index. |
| `docs/` | In-depth guides: `workflow.md`, `cli.md`, `api.md`, `capability-matrix.md`, `clients.md`, `operations.md`, `development.md`, `parity.md`. |
| `initial_idea.md` | Product intent and the design sketch. Source of truth for scope. |
| `ARCH.md` | Architecture contract: layer map, one-way dependency rule, rule ownership, ports and transactions, error translation, testing policy, review checklist. |
| `AGENTS.md` | This file: constraints and startup path. |
| `Dockerfile` | Multi-stage production image: a `node:26-slim` web stage builds `web/dist`, a Rust stage copies that `web/dist` and builds the static musl `/curved` for `TARGETARCH` with the SPA embedded in the release binary (no TLS client crate: Caddy terminates TLS and the pool connects inside the compose network), and the `node:26-slim` runtime carries the Node server plus `/curved` as `USER node` with `CMD ["/curved","serve"]` and no `ENTRYPOINT`. |
| `.dockerignore` | Build-context exclusions for the image build. |
| `Cargo.toml` | Rust workspace root: the ten library crates, the one `curved` binary, the testing crate, and xtask, plus the pinned `[workspace.dependencies]` table and workspace lints. |
| `rust-toolchain.toml` | Stable toolchain with `rustfmt` and `clippy`, matching CI. |
| `.cargo/config.toml` | Cargo alias `xtask = "run --quiet --package xtask --"`. |
| `crates/` | Rust workspace members (`curved-domain` through `curved-composition`, plus `curved-testing`) and the `curved` binary crate; `curved-http` carries the axum app and the native static SPA (`crates/curved-http/src/spa.rs`, with `crates/curved-http/build.rs` embedding `web/dist` into release builds); each manifest declares its internal edges. |
| `xtask/` | `publish = false` helper crate: the `arch` boundary gate over `cargo metadata`, its failing fixture crates, and the gate tests; the `contract` subcommand regenerates `web/src/domain/contract.generated.ts` from `curved-domain`, and `cargo xtask contract --check` fails on any drift from the checked-in module. |
| `deploy/` | Production compose stack (`docker-compose.yml`: `db`, Node `app`, Rust `app-rs`, Caddy), the Caddy TLS config (internal CA locally, ACME with optional HSTS, gzip/zstd except SSE, `/api/events` flushed, importing `routes.caddy` for the read, session, write, issue write, agent-flow, webhook, event, static, and passkey matchers), the environment template, and `release.sh` (pre-deploy backup, build, `/curved migrate`, recreate both app services, explicit Caddy reload, both internal healthchecks, authenticated probe with the HSTS rule under ACME, latest tag, atomic state, rollback); app services are compose-network only, Caddy publishes the HTTP/HTTPS ports, and Postgres binds loopback. |
| `deploy/backup.sh` | Backup writer: atomically publishes a private `<kind>/<timestamp>` set with a `pg_dump` custom dump, the Caddy data and config archives, `manifest.txt`, and `SHA256SUMS`; `flock`, relative `latest` symlink, retention per kind, `nightly` and `pre-deploy` kinds. |
| `deploy/restore.sh` | Restore path: checksum-verified Postgres restore into the production database (stops both `app` and `app-rs`, leaves both stopped) or a `--database` drill that stops neither, plus Caddy volume restore; requires `--yes`. |
| `deploy/keepalive.sh` | Always Free keepalive: one core at `nice 19` for ten minutes hourly (`taskset` on core 0 when present, 600 second default, timeout exits counted as success), installed as `/usr/local/bin/curved-keepalive` and driven by `curved-keepalive.timer`. |
| `deploy/agent-tunnel.sh` | Agent tunnel: forwards local `55433` to host `127.0.0.1:55432` by default, refuses `55432` to protect local development, and uses strict SSH options. |
| `deploy/agent-preflight.sh` | Agent preflight: compares local `HEAD` to the deployed release sha in the host `/srv/curved/release-state`, which is the promoted `main` commit, and with `--require-tunnel` probes the forward. |
| `deploy/provisioning.md` | OCI console runbook: topology, security list, reserved IPv4, DNS-only record, bootstrap and verifier commands, Docker data root and mount gate, reboot persistence, the public ACME/HSTS edge and webhook evidence, capacity fallback, access boundary, storage, releases and rollback, backups and restore, the keepalive and the rebuild-after-reclamation runbook (section 18), agent access and deployed-commit parity (section 19), public product acceptance including the empty-token and first-run checks (section 20), troubleshooting. |
| `deploy/bootstrap-host.sh` | Idempotent Ubuntu 24.04 host bootstrap: Docker install, Docker data root on the data volume with the mount dependency, log rotation and prune timer, 0700 backup directory with the daily backup timer and one initial nightly set, hourly keepalive units and `/usr/local/bin/curved-keepalive`, key-only `deploy` user and sshd drop-in, ext4 data volume and UUID fstab entry, checkout, mode-600 env, compose up. |
| `deploy/verify-host.sh` | Read-only host verifier: OS, deploy account, sshd policy, ext4 mount, 150 GB storage, Docker data root, daemon config, mount dependency and prune timer, keepalive timer and script, backup directory, timer, freshness and integrity, env, checkout, listener allowlist, stack health, `tls-certificate`, `http-redirect`, `hsts`, `compression`, `caddy-issuance`, the 200/401 HTTPS API, and the webhook signature check (unsigned `401`, signed unknown-key `200`). |
| `deploy/webhook.sh` | Creates or updates the GitHub `pull_request` webhook for the deployed host (default `https://$CURVED_DOMAIN/webhooks/github`), always PATCHing an existing same-URL hook so the secret is reapplied; `--repo`, `--url`, `--env-file`, `--dry-run`. |
| `.github/workflows/verify.yml` | CI gate: push and pull requests to `working` and `main` plus manual dispatch, Postgres 18 service, typecheck, architecture check, docs check, tests, web build; the `Parity` job replays the frozen Node goldens over the same Postgres service and env; the `Rust` job runs `cargo fmt`, `clippy`, `cargo xtask arch`, the `cargo xtask contract --check` web-contract drift gate, `cargo test`, builds `web/dist`, and runs a release build that embeds it; only on `main`, the `deploy` job (`needs: [verify, parity, rust]`) SSHes with the `DEPLOY_*` secrets and runs `deploy/release.sh`, so a feature PR to `working` never deploys. |
| `.github/workflows/auto-merge.yml` | Auto-merge to `working`: on a non-draft `working` pull request from this repository, waits for the required `Verify`, `Parity`, and `Rust` checks, re-checks the head sha so a newer push wins, merges with a merge commit, runs `scripts/open-promotion-pr.sh main working` in the same run, and deletes the feature branch; concurrency group `auto-merge-<PR>`. |
| `.github/workflows/promote.yml` | Promotion trigger: a push to `working` or a manual dispatch runs `scripts/open-promotion-pr.sh main working` to open or refresh the `working` -> `main` PR, which a human merges. Bot pushes do not start workflows, so auto-merge calls the script directly. |
| `.github/workflows/rotate-ui-token.yml` | Manual `workflow_dispatch` token recovery: validates the `DEPLOY_*` and `CURVED_UI_TOKEN` secrets, pipes the token over stdin to `deploy@$DEPLOY_HOST`, atomically rewrites the mode-600 env line with backup and release re-run on failure, runs `deploy/release.sh`, and proves a 200 from `POST /api/session`. Concurrency group `rotate-ui-token`. |
| `src/domain/` | Pure rules and types: status, project-status, and transition contract, `spec.ts` (spec graph, sealed-spec and unfinished-child predicates), `features.ts` (feature statuses and their closed graph), actor matrix, claim and move policy, validation (including feature title, description, status, and number), key parsing, domain errors, shared record types. |
| `src/application/` | Ports (`ports.ts`) and the full SQL-free use-case set: `projects.ts` (create, list, get, update, and delete projects with progress), `issues.ts` with `issue-read-model.ts`, `features.ts` (create, list, and human-only move of a project's numbered features), `agents.ts`, `queue.ts`, `blocking.ts`, `comments.ts`, `labels.ts`, `relations.ts`, `github.ts`, `sessions.ts` (opaque session creation and deletion, and `SESSION_MAX_AGE_SECONDS`), and `passkeys.ts` (availability, listing, registration, and login options). |
| `src/adapters/` | Adapters. Inbound: `http/` (router including the feature routes, auth, error mapping, request/response transport, webhook), `mcp/` (the twelve tools; legacy parity oracle only since B6, not a product entrypoint), `github/` (signature and payload), `sse/`, `static/` (the legacy Node SPA server, now the parity reference and the `STATIC_UPSTREAM=app:4747` owner). Outbound: `postgres/` (`pool.ts`, `event-hub.ts`, `ports.ts` binding the pool and transactions, plus `repositories/`: projects, features, issues, issue events, issue meta, agents, labels, relations, passkeys, auth sessions, and passkey challenges), `token-codec.ts`, `timing-safe.ts`. The inbound CLI adapter lived here until the Phase A cutover deleted it; the Rust binary owns CLI argv and output now. |
| `src/composition/` | Node composition roots: `config.ts` (`loadConfig`, including WebAuthn origins and RP ID resolution), `server.ts` (HTTP entry, requires `CURVED_UI_TOKEN`, owns the event hub and shutdown), and `mcp.ts` (legacy MCP parity oracle until CRV-50; `curved mcp` is the entrypoint). The CLI and migration composition roots were deleted in the Phase A/B0 cutover and live in the Rust workspace. |
| `web/src/domain/` | Pure client domain: `types.ts` (contract types including `Project` with progress, `ProjectFeature`, `NewProjectInput`, `ProjectPatch`, `NewIssueInput`, `NewFeatureInput`, toast types), `presentation.ts` (label/tone maps, project status label/tone maps, feature status label/tone maps, progress percent, and formatting helpers), `routes.ts` (`Route`, `parseRoute`, and the path builders, including `projectsPath()` and `overviewPath()`), `project-key.ts` (`isProjectKey`, the single project-key validator both project creation surfaces use), `markdown.ts` (a React-free safe markdown parser and `isSafeMarkdownHref`). The checked-in generated contract module `contract.generated.ts` carries the shared status, project-status, feature-status, priority, event-kind, and actor-type enums plus `PROJECT_KEY_PATTERN`, and `contract.fixtures.json` pins it from both sides: the Rust contract test asserts `curved-domain` against the fixture and the web test asserts the generated module against it. |
| `web/src/application/` | Client ports and orchestration: `errors.ts` (`ApplicationError` and its guards), `ports.ts` (`ApiPort` including project create, detail, update, archive, and restore, feature list, create, and move, plus passkey availability, listing, registration, login, and removal, `RealtimePort`, `NavigationPort`, `PasskeyPort`), `workspace.ts` (`useWorkspace` and its types, including the `projectDialog` state, project actions, feature state and actions, and passkey state). React hooks allowed; no JSX, no `fetch`, no `EventSource`, no history writes, no credential API. |
| `web/src/adapters/` | Transport adapters: `api-client.ts` (`createApiClient`), `realtime.ts` (`useIssuesChanged`, `realtime`), `history.ts` (`useHistoryRouter`, `NAVIGATE_EVENT`), `passkeys.ts` (`createPasskeysAdapter(): PasskeyPort` over `@simplewebauthn/browser` for support, registration, and authentication). |
| `web/src/ui/` | React and styles only: `AppView.tsx`, `Boot.tsx`, `PasskeysDialog.tsx`, `ProjectsPage.tsx`, `ProjectOverview.tsx`, `ProjectDialog.tsx`, `ProjectStatusChip.tsx`, `FeatureDialog.tsx`, `Markdown.tsx` (renders a parsed markdown AST with React elements), `MarkdownField.tsx` (a description textarea with a preview toggle), and the shell, board (spec badge, spec-free counts), queue, detail (spec toggle, three-edge control, Done guard), dialog, palette, sign-in (passkey button plus the UI-token divider), setup, toast, and primitive components (including the feature status chip) plus `styles.css`. Descriptions and comment bodies render as markdown through `Markdown.tsx`, with no raw HTML. The project overview carries the Features section (done/total count, add dialog, status chip, only legal move buttons). No transport imports. |
| `web/src/main.tsx` | Composition root: creates the API client and passkey adapter, calls the history and realtime adapters, injects all four ports into `useWorkspace`, renders `AppView`. |
| `web/` | Vite + React SPA around `web/src/`. `npm run build` writes `web/dist`; `npm start` serves it; `npm run dev` proxies `/api` to 4747. |
| `skills/` | Three public installer-facing agent skills (`curved-agent`, `curved-cli`, `curved-api`) for using Curved over MCP, the CLI, and HTTP; installed with `npx skills add DietKyle956/Curved`. |
| `test/parity/` | Frozen-oracle harness for the Rust port: `lib/` holds the throwaway-database helpers (`curved_parity_<pid>_<epoch>`), process drivers for the Rust CLI (default `target/release/curved`), the Rust `mcp` process, and the Node HTTP server, normalization plus shape checks, golden read/write, and the divergence parser; `core.test.ts` covers the harness itself; `golden/` holds the transcripts and fixtures, including the frozen CLI corpus; `divergences.toml` is the reviewed allowlist of intended Node/Rust differences. See `docs/parity.md`. |
| `scripts/init.sh` | Baseline runner: prints the last ten commits, then install, Rust build (after `npm run build:web`, because the release binary embeds `web/dist`), database, check, build. The database step migrates through the Rust CLI at `target/release/curved`, selected by `CURVED_CLI_BIN`. `--no-install` skips install and the gh lookup. |
| `scripts/open-promotion-pr.sh` | Open or refresh the `working` -> `main` promotion PR (`[base] [head]`, default `main`/`working`): no-op when one is already open or `working` is not ahead, otherwise `gh pr create` with a commit list; idempotent when a concurrent run wins. Used by `promote.yml` and `auto-merge.yml`. |
| `scripts/configure-github.sh` | Idempotent repository setup (`--dry-run`, `--help`; `GH_REPO` overrides the checkout's repo): requires an existing `working` (never creates it), sets the Actions token to read-only and allows Actions to create and approve pull requests, merge commits only with squash/rebase off, delete-branch-on-merge, native auto-merge off, and branch protection (`working` requires `Verify`, `Parity`, and `Rust`, non-strict; `main` has no required checks; both block force pushes and deletion). |
| `scripts/check-architecture.mjs` | Import-direction check over `src/**/*.ts` and `web/src/**/*.ts(x)`; exits 1 on any violation. |
| `scripts/agent-smoke.sh` | Agent gate (`npm run smoke:agent`): stub `ssh` and a throwaway git fixture over the two deploy helpers, covering the 55432 refusal, strict SSH options, local/deployed parity, and the tunnel probe with no Docker, database, or network. |
| `scripts/clean-state.sh` | End-of-session gate. Idempotent, writes nothing. |
| `scripts/acceptance.sh` | Acceptance entry: exports `CURVED_CLI_BIN` (default `target/release/curved`), builds the web app into `web/dist`, builds the Rust CLI and server (which embeds it), runs `bash scripts/db.sh --no-migrate`, then runs `scripts/acceptance.mjs` with the caller's flags; the static rollback leg is `--static-node`.
| `scripts/acceptance.mjs` | End-to-end gate over a throwaway database: CLI through the Rust binary selected by `CURVED_CLI_BIN` (including project add/list/show/edit/archive/restore and the spec Done guard), MCP, server, HTTP plus SSE (including project detail, `PATCH`, and archive), webhook, palette seed (plus a spec and open child), static shell/HEAD/asset headers and bytes with their owner, browser (including the 390 px projects page, project creation at 0%, the status edit, and the spec badge/Done guard); drops the database and fails if the default `curved` rows changed. `--skip-browser`, `--keep`, and `--static-node` (or `STATIC_UPSTREAM=app:4747`) for the static rollback direction. |
| `scripts/acceptance-browser.mjs` | Dependency-free Chromium/CDP driver at 390x844 over the built SPA; writes run-scoped screenshots under the system temp dir. `CHROMIUM_BIN` overrides the binary search. |
| `scripts/container-smoke.sh` | Container contract gate: starts the local DB, builds `curved:container-smoke`, and asserts the SPA shell, `401`/`200` on `/api/projects`, `already up to date` from the in-image migrate, a non-root uid, the absent paths, and that the image's default `/curved serve` serves the embedded SPA byte-for-byte with the immutable asset cache. `--platform`, `--build-only`, `--keep`. |
| `scripts/compose-smoke.sh` | Production compose gate: throwaway project and env, HTTPS through Caddy's internal CA, the HTTP 308 redirect, the HSTS toggle (absent by default, `max-age=31536000` after enabling), gzip on the JS asset, SPA/API/ready/detail assertions, `GET / 200` in the `STATIC_UPSTREAM` owner, SSE `ready` and `issues_changed` within 5s, unsigned webhook 401, the bind/port checks, and a real nightly backup restored into a throwaway database plus a Caddy volume restore. |
| `scripts/backup-smoke.sh` | Backup and restore gate (`npm run smoke:backup`): stub Docker over the real scripts; set layout, manifest keys, checksums, retention, failure isolation, pre-deploy Caddy skip, `--yes` refusal, checksum tamper, drill versus production restore, and Caddy restore ordering. |
| `scripts/provision-smoke.sh` | Provisioning gate: runs the bootstrap and verifier in a disposable Ubuntu 24.04 container with PATH stubs; fresh and idempotent bootstrap, Docker data-root migration, daemon config, mount dependency, prune timer, keepalive unit/script/idempotent reinstall, backup directory and units, one initial nightly set, container recreation, verifier positive, the `--acme-email` public mode (certificate, redirect, HSTS, compression, ACME issuance), the public negatives (unverified certificate, missing HSTS, HTTP 200 instead of a redirect, missing ACME marker, internal HSTS, unsigned webhook answering 200), wrong-root, disabled prune and keepalive timers, missing/stale/corrupt backup, and inactive backup-timer negatives, and public-5432 and password-auth negatives. |
| `scripts/release-smoke.sh` | Release gate (`npm run smoke:release`): asserts `deploy/release.sh` release order including the pre-deploy backup before build and migration, the pre-deploy backup failure isolation, the first-release probe rule, the probe skip and require flags, the migration-failure exit before any recreate or tag, the public probe's HSTS requirement (matching max-age passes; a missing header or mismatched max-age is fatal and leaves latest and state untouched), and rollback without a backup. |
| `scripts/webhook-smoke.sh` | Webhook gate (`npm run smoke:webhook`): exercises `deploy/webhook.sh` against a stub `gh`; create and update paths (including a hook response without `config.secret`), the dry run, missing secret, localhost guard, and secret secrecy in output and argv. |
| `scripts/webhook-live.sh` | Live webhook drill (`npm run smoke:webhook:live`): opens a real pull request on a throwaway base branch in a real repository, lets GitHub deliver the hook to the deployed app and Postgres, asserts the issue timeline and status transitions, merges, then closes the pull request, deletes the branches and worktree, and archives the drill project; needs `gh` auth, the Curved tunnel, and network, and is not part of CI. |
| `.codegraph/` | Local index, gitignored. Refresh with `codegraph sync`. |

## Working rules

- One work item at a time; keep the tree restartable from `./scripts/init.sh`.
- Prefer boring, explicit code over abstraction. Type the boundaries.
- Do not silently relax a verification rule mid-implementation.
- Record durable state on the issue or in the owning doc (`ARCH.md`, `docs/`), not in chat.
- Work on an issue branch cut from `working`, never `main` or `working`
  directly: `curved git-branch <KEY>` prints it, the branch contains the key,
  and the PR title starts with `<KEY>`. Push the branch and open a PR with
  `gh pr create --base working`; CI (`Verify`, `Parity`, and `Rust`) runs on the PR.
  Do not merge the feature PR by hand and do not enable GitHub native
  auto-merge (disabled): the `Auto-merge to working` workflow merges it with a
  merge commit once the required checks are green. Do not push to `main`
  directly: `.githooks/pre-push` refuses it
  (`scripts/init.sh` sets `core.hooksPath`), and `Verify` fails a non-merge
  commit on `main` through `scripts/check-main-merge.sh`. A deliberate
  administrative push may use `git push --no-verify`; CI still checks the
  result. A work item is complete once its feature PR is merged into `working`
  through CI and auto-merge and the `working` -> `main` promotion PR is open
  for human review; the promotion merge to `main` deploys.

## Definition of done

- Behavior implemented and exercised through its real entry point (HTTP route, MCP
  tool, or UI), not only a unit test.
- The state-machine or permission invariant the change touches is proven by a test
  that would fail without the change.
- `./scripts/init.sh` green, `./scripts/clean-state.sh` green.
- `npm run parity` green; the CLI corpus is frozen and replayed against the Rust
  binary. An intentional MCP or HTTP contract change regenerates those goldens
  with `npm run parity:generate` and commits them in the same reviewed pull
  request. Goldens are never hand-edited.
- `npm run acceptance` green before the item is reported done.
- The Rust workspace gates listed under Current state are green.
- The feature PR is merged into `working` through CI (`Verify`, `Parity`, and `Rust`) and auto-merge,
  and the `working` -> `main` promotion PR is open for human review.
- Any durable decision, risk, or follow-up is recorded on the issue or in the owning doc.

## End of session

1. Note unresolved risk or blockers explicitly on the issue.
2. Run `./scripts/clean-state.sh`.
3. Commit the work and push the issue branch; let `Auto-merge to working` land
   it once `Verify`, `Parity`, and `Rust` are green. Confirm the `working` -> `main` promotion PR
   exists (`gh workflow run promote.yml --ref working` if it is missing), and
   never merge that promotion PR: a human does.
