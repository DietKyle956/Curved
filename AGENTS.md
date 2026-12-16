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
- Agents use the tracker tool interface only, through MCP, the CLI, or HTTP.
  The MCP surface exposes all twenty-four tools; an agent credential may call
  the shared and agent-only tools, while human-only tools reject it with
  `forbidden_transition`. No agent writes SQL or touches tables.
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
  move one. An issue may be related to at most one feature of its own project,
  and a spec uses the same relation; one feature may have many related issues
  and specs. Any actor that may create an issue may set the relation on create;
  changing or clearing it later is human only. The relation is planning
  metadata: it changes no claim, no ready selection, and no project progress.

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

- Runtime: the Rust `curved` binary (built at `target/release/curved` and selected by `CURVED_CLI_BIN`, or installed as `curved`) is the only runtime. It drives projects, features, issues, comments, transitions, blocking, and claims; `curved mcp` serves the twenty-four MCP tools over stdio, reading `DATABASE_URL` (default `postgres://curved:curved@127.0.0.1:55432/curved`), `CURVED_UI_TOKEN`, and `CURVED_AGENT_TOKEN` (a non-empty explicit process-environment `CURVED_UI_TOKEN` authenticates as the human actor and takes precedence over `CURVED_AGENT_TOKEN`, while for stdio `CURVED_UI_TOKEN` is read from the process environment only and never from a working-directory `.env`, so a repository `.env` cannot escalate an agent MCP server to the human actor; otherwise the agent token is resolved per call); `curved serve` is the whole web application, serving every `/api` route, the SPA shell and static assets, `GET /api/events` with unbuffered frames, the passkey routes, `POST /webhooks/github`, and the MCP streamable HTTP endpoint at `/mcp` on `PORT` (default 4747). Caddy proxies all traffic to that one `app` service. A release `curved` embeds `web/dist` at compile time, so a release build without it fails; debug builds read `CURVED_WEB_DIST` or `web/dist` under the cwd, and `CURVED_WEB_DIST` overrides either default with a directory. `curved version` prints `0.1.0+<git sha>` with the revision baked in at build time, and `curved hmac` signs stdin with `GITHUB_WEBHOOK_SECRET`. There is no Node server, no `src/` tree, and no `node_modules` in the image.
- Operations: a multi-stage Docker image (a `node:26-slim` builder compiles `web/dist`; a Rust builder produces the static musl `/curved` with the SPA embedded; a `debian:bookworm-slim` runtime copies only `/curved` and CA certificates and runs as numeric non-root uid 10001) and a three-service production compose stack (`db`, `app`, Caddy) behind Caddy TLS; `deploy/release.sh` builds with `--build-arg CURVED_GIT_SHA=<sha>`, runs the pre-deploy backup and release order over the single `app` service, with `deploy/backup.sh` and `deploy/restore.sh` for recovery; the keepalive timer, the agent tunnel, deployed-commit parity (state file plus the container's embedded `curved version` sha), and the `/curved hmac` webhook check are documented in `deploy/provisioning.md` and `docs/operations.md`.
- Model: the domain layer enforces the status machine and actor matrix, the human-only spec graph and its Done/hierarchy guards, one active issue per agent per project (partial unique index), an append-only `issue_events` timeline whose rows leave only with a deleted project, per-project sequential keys, labels, and blocking relations; each project also owns a numbered feature plan (`F1`, `F2`, ...) with a closed `planned` / `in_progress` / `done` graph that humans and agents may populate and only humans may move, and an issue may relate to at most one feature of its own project (set on create by whoever creates the issue, later human only); projects are human-managed with archive as the reversible stop and delete as the irreversible one; agents act only through the tool interface; blocked issues are absent from ready and unclaimable, and specs are absent from ready and progress counts.
- Auth: humans use the UI bearer or an opaque `curved_session` cookie, including passkey login; agents present `crv_` bearer tokens. `/mcp` accepts the human UI bearer or an agent bearer (never the session cookie), and stdio MCP resolves a non-empty `CURVED_UI_TOKEN` from the process environment only (never from a working-directory `.env`) as human before falling back to `CURVED_AGENT_TOKEN`, so a repository `.env` cannot escalate an agent MCP server to the human actor. Actor rules stay enforced per tool: human-only tools reject agents and agent-only tools reject humans with `forbidden_transition`. `POST /webhooks/github` verifies `x-hub-signature-256`, then moves pull requests to In Review and merged pull requests to Done as the `git` actor; `git-branch` prints the issue branch.
- Architecture: `ARCH.md` holds the Rust workspace layering (`curved-domain` -> `curved-application` -> outbound and inbound adapter crates -> `curved-composition` plus the `curved` binary) under a one-way crate dependency rule enforced by `cargo xtask arch` over `cargo metadata`; the web tree under `web/src/` layers as `domain`, `application`, `adapters`, and `ui` with a single `main.tsx` root, and `cargo xtask contract` regenerates `web/src/domain/contract.generated.ts` from `curved-domain` with `--check` as the drift gate. There is no TypeScript server tree.
- Rust core: one `curved` binary serves every CLI path and dispatches six reserved subcommands (`serve`, `migrate`, `mcp`, `healthcheck`, `version`, `hmac`) before CLI parsing; `serve` owns every public route (the `/api` surface, the SPA and static assets, the event stream, the passkey routes, the GitHub webhook, and `/mcp`), and `mcp` serves the twenty-four tools natively. `curved-domain` holds the status/spec/feature graphs, actor matrix, claim policy, keys, validation, and error codes; `curved-application` holds the object-safe ports, transaction surface, read model, and use cases; `curved-postgres` holds the pool/transaction store, every repository, the LISTEN hub, and the embedded migration runner over the frozen fourteen SQL files and the text `schema_migrations` ledger; `curved-http`, `curved-mcp`, `curved-cli`, and `curved-webauthn` are the inbound and protocol boundaries; `curved-crypto` holds the token codec and constant-time compare. `cargo xtask arch` enforces the crate matrix against failing fixture crates.
- Gates: `./scripts/init.sh` runs the baseline (install, Rust build with `web/dist` built first, database, check, build) and prints the last ten commits; `npm run parity` replays the frozen goldens in `test/parity/golden/` (CLI, MCP, HTTP, edge, and SSE) against the Rust binary only, with no second server and no mixed-owner replay, and parity is a required CI check alongside `Verify` and `Rust`; the Rust workspace gates are `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask arch`, `cargo xtask contract --check`, `cargo test --workspace -- --test-threads=1`, and `cargo build --workspace --release`; `scripts/init.sh`, the `Rust` CI job, and `scripts/acceptance.sh` build `web/dist` before the release Rust build because it is embedded; `npm run acceptance` starts one `curved serve` behind the pinned Caddy image and exercises CLI, MCP, HTTP, SSE, webhook, passkey, and browser legs over it; this file carries no numbers.
- Next work: `curved ready`. The Rust port is complete and validated against the frozen corpus in `test/parity/`; see `docs/parity.md`.

## Directory page

| Path | Role |
|---|---|
| `README.md` | Public overview: what Curved is, its invariants, a quick start, and the documentation index. |
| `docs/` | In-depth guides: `workflow.md`, `cli.md`, `api.md`, `capability-matrix.md`, `clients.md`, `operations.md`, `development.md`, `parity.md`. |
| `initial_idea.md` | Product intent and the design sketch. Source of truth for scope. |
| `ARCH.md` | Architecture contract: layer map, one-way dependency rule, rule ownership, ports and transactions, error translation, testing policy, review checklist. |
| `AGENTS.md` | This file: constraints and startup path. |
| `Dockerfile` | Multi-stage production image: a `node:26-slim` web stage runs `npm ci` and `npm run build:web`, a Rust stage copies that `web/dist` and builds the static musl `/curved` for `TARGETARCH` with the SPA embedded in the release binary and `CURVED_GIT_SHA` baked in as a build arg (no TLS client crate: Caddy terminates TLS and the pool connects inside the compose network), and the `debian:bookworm-slim` runtime copies only `/curved` and CA certificates, runs as numeric non-root uid 10001, exposes 4747, uses `CMD ["/curved","serve"]` and no `ENTRYPOINT`, and contains no Node runtime, `src/`, `node_modules`, `web/dist`, or migrations. |
| `.dockerignore` | Build-context exclusions for the image build. |
| `Cargo.toml` | Rust workspace root: the ten library crates, the one `curved` binary, the testing crate, and xtask, plus the pinned `[workspace.dependencies]` table and workspace lints. |
| `rust-toolchain.toml` | Stable toolchain with `rustfmt` and `clippy`, matching CI. |
| `.cargo/config.toml` | Cargo alias `xtask = "run --quiet --package xtask --"`. |
| `crates/` | Rust workspace members (`curved-domain` through `curved-composition`, plus `curved-testing`) and the `curved` binary crate; `curved-http` carries the axum app and the native static SPA (`crates/curved-http/src/spa.rs`, with `crates/curved-http/build.rs` embedding `web/dist` into release builds); each manifest declares its internal edges. |
| `xtask/` | `publish = false` helper crate: the `arch` boundary gate over `cargo metadata`, its failing fixture crates, and the gate tests; the `contract` subcommand regenerates `web/src/domain/contract.generated.ts` from `curved-domain`, and `cargo xtask contract --check` fails on any drift from the checked-in module. |
| `deploy/` | Production compose stack (`docker-compose.yml`: `db`, `app`, Caddy), the Caddy TLS config (internal CA locally, ACME with optional HSTS, gzip/zstd except SSE, and `flush_interval -1` on the SSE route), the environment template, and `release.sh` (pre-deploy backup, build with `--build-arg CURVED_GIT_SHA`, `/curved migrate`, recreate `app`, explicit Caddy reload, the internal healthcheck, authenticated probe with the HSTS rule under ACME, latest tag, atomic state, rollback); Caddy sends all traffic to `app:4747`, `app` is compose-network only, Caddy publishes the HTTP/HTTPS ports, and Postgres binds loopback. |
| `deploy/backup.sh` | Backup writer: atomically publishes a private `<kind>/<timestamp>` set with a `pg_dump` custom dump, the Caddy data and config archives, `manifest.txt`, and `SHA256SUMS`; `flock`, relative `latest` symlink, retention per kind, `nightly` and `pre-deploy` kinds. |
| `deploy/restore.sh` | Restore path: checksum-verified Postgres restore into the production database (stops `app` and leaves it stopped) or a `--database` drill that leaves it running, plus Caddy volume restore; requires `--yes`. |
| `deploy/keepalive.sh` | Always Free keepalive: one core at `nice 19` for ten minutes hourly (`taskset` on core 0 when present, 600 second default, timeout exits counted as success), installed as `/usr/local/bin/curved-keepalive` and driven by `curved-keepalive.timer`. |
| `deploy/agent-tunnel.sh` | Agent tunnel: forwards local `55433` to host `127.0.0.1:55432` by default, refuses `55432` to protect local development, and uses strict SSH options. |
| `deploy/agent-preflight.sh` | Agent preflight: compares local `HEAD` to the deployed release sha in the host `/srv/curved/release-state` and to the sha embedded in the running container's `curved version`, and with `--require-tunnel` probes the forward. |
| `deploy/provisioning.md` | OCI console runbook: topology, security list, reserved IPv4, DNS-only record, bootstrap and verifier commands, Docker data root and mount gate, reboot persistence, the public ACME/HSTS edge and webhook evidence, capacity fallback, access boundary, storage, releases and rollback, backups and restore, the keepalive and the rebuild-after-reclamation runbook (section 18), agent access and deployed-commit parity (section 19), public product acceptance including the empty-token and first-run checks (section 20), troubleshooting. |
| `deploy/bootstrap-host.sh` | Idempotent Ubuntu 24.04 host bootstrap: Docker install, Docker data root on the data volume with the mount dependency, log rotation and prune timer, 0700 backup directory with the daily backup timer and one initial nightly set, hourly keepalive units and `/usr/local/bin/curved-keepalive`, key-only `deploy` user and sshd drop-in, ext4 data volume and UUID fstab entry, checkout, mode-600 env, compose up. |
| `deploy/verify-host.sh` | Read-only host verifier: OS, deploy account, sshd policy, ext4 mount, 150 GB storage, Docker data root, daemon config, mount dependency and prune timer, keepalive timer and script, backup directory, timer, freshness and integrity, env, checkout, listener allowlist, stack health, `tls-certificate`, `http-redirect`, `hsts`, `compression`, `caddy-issuance`, the 200/401 HTTPS API, and the webhook signature check (`/curved hmac` inside the container: unsigned `401`, signed unknown-key `200`). |
| `deploy/webhook.sh` | Creates or updates the GitHub `pull_request` webhook for the deployed host (default `https://$CURVED_DOMAIN/webhooks/github`), always PATCHing an existing same-URL hook so the secret is reapplied; `--repo`, `--url`, `--env-file`, `--dry-run`. |
| `.github/workflows/verify.yml` | CI gate: push and pull requests to `working` and `main` plus manual dispatch, Postgres 18 service, the web typecheck, the web architecture check, the docs check, tests, and web build (Node remains only the SPA and web-test toolchain); the `Parity` job replays the frozen goldens against the Rust binary over the same Postgres service and env; the `Rust` job runs `cargo fmt`, `clippy`, `cargo xtask arch`, the `cargo xtask contract --check` web-contract drift gate, `cargo test`, builds `web/dist`, and runs a release build that embeds it; only on `main`, the `deploy` job (`needs: [verify, parity, rust]`) SSHes with the `DEPLOY_*` secrets and runs `deploy/release.sh`, so a feature PR to `working` never deploys. |
| `.github/workflows/auto-merge.yml` | Auto-merge to `working`: on a non-draft `working` pull request from this repository, waits for the required `Verify`, `Parity`, and `Rust` checks, re-checks the head sha so a newer push wins, merges with a merge commit, runs `scripts/open-promotion-pr.sh main working` in the same run, and deletes the feature branch; concurrency group `auto-merge-<PR>`. |
| `.github/workflows/promote.yml` | Promotion trigger: a push to `working` or a manual dispatch runs `scripts/open-promotion-pr.sh main working` to open or refresh the `working` -> `main` PR, which a human merges. Bot pushes do not start workflows, so auto-merge calls the script directly. |
| `.github/workflows/rotate-ui-token.yml` | Manual `workflow_dispatch` token recovery: validates the `DEPLOY_*` and `CURVED_UI_TOKEN` secrets, pipes the token over stdin to `deploy@$DEPLOY_HOST`, atomically rewrites the mode-600 env line with backup and release re-run on failure, runs `deploy/release.sh`, and proves a 200 from `POST /api/session`. Concurrency group `rotate-ui-token`. |
| `web/src/domain/` | Pure client domain: `types.ts` (contract types including `Project` with progress, `ProjectFeature`, `NewProjectInput`, `ProjectPatch`, `NewIssueInput`, `NewFeatureInput`, toast types), `presentation.ts` (label/tone maps, project status label/tone maps, feature status label/tone maps, progress percent, and formatting helpers), `routes.ts` (`Route`, `parseRoute`, and the path builders, including `projectsPath()` and `overviewPath()`), `project-key.ts` (`isProjectKey`, the single project-key validator both project creation surfaces use), `markdown.ts` (a React-free safe markdown parser and `isSafeMarkdownHref`). The checked-in generated contract module `contract.generated.ts` carries the shared status, project-status, feature-status, priority, event-kind, and actor-type enums plus `PROJECT_KEY_PATTERN`, and `contract.fixtures.json` pins it from both sides: the Rust contract test asserts `curved-domain` against the fixture and the web test asserts the generated module against it. |
| `web/src/application/` | Client ports and orchestration: `errors.ts` (`ApplicationError` and its guards), `ports.ts` (`ApiPort` including project create, detail, update, archive, and restore, feature list, create, and move, plus passkey availability, listing, registration, login, and removal, `RealtimePort`, `NavigationPort`, `PasskeyPort`), `workspace.ts` (`useWorkspace` and its types, including the `projectDialog` state, project actions, feature state and actions, and passkey state). React hooks allowed; no JSX, no `fetch`, no `EventSource`, no history writes, no credential API. |
| `web/src/adapters/` | Transport adapters: `api-client.ts` (`createApiClient`), `realtime.ts` (`useIssuesChanged`, `realtime`), `history.ts` (`useHistoryRouter`, `NAVIGATE_EVENT`), `passkeys.ts` (`createPasskeysAdapter(): PasskeyPort` over `@simplewebauthn/browser` for support, registration, and authentication). |
| `web/src/ui/` | React and styles only: `AppView.tsx`, `Boot.tsx`, `PasskeysDialog.tsx`, `ProjectsPage.tsx`, `ProjectOverview.tsx`, `ProjectDialog.tsx`, `ProjectStatusChip.tsx`, `FeatureDialog.tsx`, `Markdown.tsx` (renders a parsed markdown AST with React elements), `MarkdownField.tsx` (a description textarea with a preview toggle), and the shell, board (spec badge, spec-free counts), queue, detail (spec toggle, three-edge control, Done guard), dialog, palette, sign-in (passkey button plus the UI-token divider), setup, toast, and primitive components (including the feature status chip) plus `styles.css`. Descriptions and comment bodies render as markdown through `Markdown.tsx`, with no raw HTML. The project overview carries the Features section (done/total count, add dialog, status chip, only legal move buttons). No transport imports. |
| `web/src/main.tsx` | Composition root: creates the API client and passkey adapter, calls the history and realtime adapters, injects all four ports into `useWorkspace`, renders `AppView`. |
| `web/` | Vite + React SPA around `web/src/`. `npm run build` writes `web/dist`, which the release binary embeds; `target/release/curved serve` serves it; `npm run dev` proxies `/api` to 4747. |
| `skills/` | Three public installer-facing agent skills (`curved-agent`, `curved-cli`, `curved-api`) for using Curved over MCP, the CLI, and HTTP; installed with `npx skills add DietKyle956/Curved`. |
| `test/parity/` | Frozen-golden harness: `lib/` holds the throwaway-database helpers (`curved_parity_<pid>_<epoch>`), process drivers for the Rust CLI (default `target/release/curved`), the Rust `mcp` process, and the Rust `serve` server, normalization plus shape checks, golden read/write, and the divergence parser; `core.test.ts` covers the harness itself; `golden/` holds the transcripts and fixtures, including the frozen CLI corpus; `divergences.toml` is the reviewed allowlist of intended differences. Every test replays a frozen golden through Rust. See `docs/parity.md`. |
| `scripts/init.sh` | Baseline runner: prints the last ten commits, then install, Rust build (after `npm run build:web`, because the release binary embeds `web/dist`), database, check, build. The database step migrates through the Rust CLI at `target/release/curved`, selected by `CURVED_CLI_BIN`. `--no-install` skips install and the gh lookup. |
| `scripts/open-promotion-pr.sh` | Open or refresh the `working` -> `main` promotion PR (`[base] [head]`, default `main`/`working`): no-op when one is already open or `working` is not ahead, otherwise `gh pr create` with a commit list; idempotent when a concurrent run wins. Used by `promote.yml` and `auto-merge.yml`. |
| `scripts/configure-github.sh` | Idempotent repository setup (`--dry-run`, `--help`; `GH_REPO` overrides the checkout's repo): requires an existing `working` (never creates it), sets the Actions token to read-only and allows Actions to create and approve pull requests, merge commits only with squash/rebase off, delete-branch-on-merge, native auto-merge off, and branch protection (`working` requires `Verify`, `Parity`, and `Rust`, non-strict; `main` has no required checks; both block force pushes and deletion). |
| `scripts/check-architecture.mjs` | Web import-direction and contract-declaration check over `web/src/**/*.ts(x)` (the backend rules moved to `cargo xtask arch`); exits 1 on any violation. |
| `scripts/agent-smoke.sh` | Agent gate (`npm run smoke:agent`): stub `ssh` and a throwaway git fixture over the two deploy helpers, covering the 55432 refusal, strict SSH options, local/deployed parity, and the tunnel probe with no Docker, database, or network. |
| `scripts/clean-state.sh` | End-of-session gate. Idempotent, writes nothing. |
| `scripts/acceptance.sh` | Acceptance entry: exports `CURVED_CLI_BIN` (default `target/release/curved`), builds the web app into `web/dist`, builds the Rust binary (which embeds it), runs `bash scripts/db.sh --no-migrate`, then runs `scripts/acceptance.mjs` once with the caller's flags.
| `scripts/acceptance.mjs` | End-to-end gate over a throwaway database: starts one `curved serve` behind the pinned Caddy image, and drives CLI through the Rust binary selected by `CURVED_CLI_BIN` (including project add/list/show/edit/archive/restore and the spec Done guard), MCP, HTTP plus SSE (including project detail, `PATCH`, and archive), webhook, palette seed (plus a spec and open child), static shell/HEAD/asset headers and bytes, and browser (including the 390 px projects page, project creation at 0%, the status edit, and the spec badge/Done guard); drops the database and fails if the default `curved` rows changed. `--skip-browser` and `--keep` are the only flags. |
| `scripts/acceptance-browser.mjs` | Dependency-free Chromium/CDP driver at 390x844 over the built SPA; writes run-scoped screenshots under the system temp dir. `CHROMIUM_BIN` overrides the binary search. |
| `scripts/container-smoke.sh` | Container contract gate: starts the local DB, builds `curved:container-smoke`, and asserts the SPA shell, `401`/`200` on `/api/projects`, `already up to date` from the in-image migrate, a non-root uid, the absent paths, and that the image's default `/curved serve` serves the embedded SPA byte-for-byte with the immutable asset cache. `--platform`, `--build-only`, `--keep`. |
| `scripts/compose-smoke.sh` | Production compose gate: throwaway project and env, HTTPS through Caddy's internal CA, the HTTP 308 redirect, the HSTS toggle (absent by default, `max-age=31536000` after enabling), gzip on the JS asset, SPA/API/ready/detail assertions, SSE `ready` and `issues_changed` within 5s, unsigned webhook 401, the bind/port checks, the single `app` service healthy with no published host port, and a real nightly backup restored into a throwaway database plus a Caddy volume restore. |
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
