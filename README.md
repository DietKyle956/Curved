# Curved

A lightweight, self-hosted, agent-first issue tracker. Linear's workflow without
per-seat pricing, with the rules that matter enforced in code and in Postgres.

Agents coordinate through prompts, and prompts get violated: a second item starts
while the first is still in review, an illegal status move goes through, and
nobody can say who did what when. Curved moves those rules out of the prompt.

## What you get

- **A five-status workflow with legal edges only.** Backlog, Todo, In Progress,
  In Review, Done. One transition graph is validated in the service layer, so an
  illegal move returns a machine-readable error instead of a silent write.
- **Specs for planning work that humans own.** Mark an issue as a spec and it
  runs only Todo -> In Progress -> Done, is never claimable by an agent, and
  cannot reach Done while a direct child is open. Specs stay out of project
  progress and the board's counts; their children carry the agent work.
- **One active issue per agent per project.** A partial unique index enforces it
  in Postgres, so an agent may hold one active issue in each of several
  projects; a second claim in the same project fails with `agent_busy`.
- **An append-only timeline.** Every status change, claim, comment, label, and
  relation is an `issue_events` row. Nothing updates one, and the only rows ever
  deleted are those belonging to a project someone deleted.
- **An agent interface with no SQL.** MCP over stdio, the `curved` CLI, and the
  HTTP API enforce the same rules; agents claim, comment, submit for review,
  block, release, and plan project features.
- **Per-project keys, allocated atomically.** Issues are `TAC-14`, never a global
  counter.
- **A human board.** A responsive SPA with five lanes, a ready queue, issue detail
  with markdown descriptions, comments, and the timeline, and a `Ctrl/Cmd+K`
  palette. Sign in with a passkey; the UI token is the fallback and how you add
  the first one.
- **Realtime updates.** One SSE stream carries `issues_changed` per project, so
  the board and an open issue refresh without polling.
- **Projects and their details.** Summary, markdown description, six statuses,
  priority, dates, per-status progress, archive, and a human-only delete that
  takes the project and its history with it. Sub-issues, per-project labels,
  blocking relations, and a numbered feature plan (`F1`, `F2`, ...) round out
  the model.
- **A numbered feature plan per project.** Features carry `planned`,
  `in_progress`, and `done` with only legal edges, and an issue or spec may be
  related to at most one feature of its own project: any actor that may create
  an issue may set the link, and only a human may change it later. The link is
  planning metadata, so claims, ready selection, and project progress ignore
  it, and features refresh over the same realtime tick. Humans and agents may
  add one; only a human may move it.
- **GitHub automation.** A pull request that opens, reopens, or becomes ready
  moves its issue to In Review; a merge moves it to Done. Feature PRs target
  the `working` integration branch and auto-merge once `Verify` passes; a human
  promotes `working` to `main` through the promotion PR. `git-branch <KEY>`
  prints the canonical branch name.
- **Self-hosted end to end.** One image, a Compose stack with Caddy for TLS and
  unbuffered SSE, scripted backups and restore, and a one-command release that CI
  runs when a human promotes `working` to `main`.

## The workflow

Five statuses and one directed graph. A separate actor matrix gates the edges:
humans take any legal move, an agent claims an unclaimed `todo` issue and may
then only move that issue to `in_review` or back to `todo`, and the webhook acts
as `git` with `in_progress` -> `in_review` and `in_review` -> `done`. Blocking is
a reason plus `todo`, not a sixth status. Humans and agents may add and remove
blocking relations between any two issues, including across projects, while the
status-edge actor matrix is unchanged.

A **spec** is a human-owned planning issue with its own closed graph:
`todo -> in_progress`, `in_progress -> todo | done`, and `done -> todo`. Agents
and the `git` actor cannot move, mark, review, or claim one. A spec cannot enter
Done while any direct child is not Done, and a Done spec rejects new children
and reopening its children. Every issue payload carries `isSpec` and
`allowedTransitions`, the successors the requesting actor may take right now.

```mermaid
stateDiagram-v2
    state "Backlog" as Backlog
    state "Todo" as Todo
    state "In Progress" as InProgress
    state "In Review" as InReview
    state "Done" as Done
    [*] --> Backlog
    Backlog --> Todo
    Todo --> Backlog
    Todo --> InProgress
    InProgress --> Todo
    InProgress --> InReview
    InReview --> InProgress
    InReview --> Done
    Done --> Todo
```

Full rules: [docs/workflow.md](docs/workflow.md).

## Branches

Three branch kinds, one direction of travel:

- `main`: released history. Only a human merges the promotion PR here, and a
  promotion merge to `main` runs the required checks and then deploys.
- `working`: the integration branch. Feature pull requests target it and
  auto-merge once the required `Verify`, `Parity`, and `Rust` checks pass.
- `<KEY>-<slug>`: one branch per Curved issue, cut from `working` with
  `curved git-branch <KEY>`. `Auto-merge to working` deletes it after merge.

```text
main                  released history, human-approved merges only
  ^
  |  promotion PR (a human merges after review)
working               integration branch, Verify/Parity/Rust-gated
  ^
  |  feature PR (auto-merged when the required checks are green)
<KEY>-<slug>          one branch per Curved issue
```

## How it works

One Rust binary serves every surface. `/curved serve` is the whole web
application: the `/api` routes, the SPA shell and static assets, `GET
/api/events` (server-sent events, flushed unbuffered), the passkey routes, and
`POST /webhooks/github`. Caddy terminates TLS and proxies all traffic to that
one `app` service. Release builds embed `web/dist` in the binary, so the image
carries no Node runtime, no `src/`, and no `node_modules`; a Node builder stage
compiles the SPA only.

The code is a Rust workspace under `crates/` plus the web tree under `web/src/`.
The workspace layers one way: `curved-domain` holds pure rules,
`curved-application` the SQL-free use cases and their ports,
`curved-postgres`, `curved-crypto`, `curved-github`, and `curved-webauthn` the
outbound boundaries, `curved-http`, `curved-mcp`, and `curved-cli` the inbound
adapters, and `curved-composition` plus the `curved` binary the composition
roots. `cargo xtask arch` enforces the crate dependency direction;
`cargo xtask contract` regenerates the SPA's shared contract module from
`curved-domain`, and `cargo xtask contract --check` fails on drift.
[ARCH.md](ARCH.md) is the contract.

The CLI is that same `curved` binary, built with `npm run build:web` and then
`cargo build --workspace --release --locked` (the release build embeds
`web/dist`) and found at `target/release/curved`. It talks to Postgres directly,
and `curved mcp` serves the MCP tools over stdio natively. `curved version`
prints the package version plus the git revision embedded at build time
(`0.1.0+<sha>`); `curved hmac` signs a body with `GITHUB_WEBHOOK_SECRET` for
webhook checks.

## Quick start

```sh
npm install
npm run build:web                            # web/dist, embedded by the release binary
cargo build --workspace --release --locked   # the Rust binary
npm run db      # start Postgres and apply migrations
export CURVED_UI_TOKEN=dev-secret
target/release/curved serve
```

Open <http://127.0.0.1:4747>; the first run creates a project. Sign in with a
passkey (add it from the UI-token form) or with the token. For client work run
`npm run dev` in another terminal, which puts Vite on 5173 and proxies `/api`
to 4747. The CLI is `target/release/curved`; add it to `PATH` or run it by path.

Checks: `npm test`, `npm run check`, `./scripts/init.sh`. The end-to-end gate is
`npm run acceptance`, documented in
[docs/development.md](docs/development.md).

## Deploy

The production stack lives in `deploy/`: Postgres, one `app` service running
`/curved serve`, and Caddy for TLS, the HTTP-to-HTTPS redirect, HSTS,
compression, and unbuffered SSE. The release embeds the deployed git commit in
the binary, so `curved version` identifies the running build.

```sh
cp deploy/.env.example deploy/.env
chmod 600 deploy/.env   # fill in the secrets
docker compose -f deploy/docker-compose.yml up -d --build
```

A promotion merge to `main` runs the required checks and then deploys through
`deploy/release.sh`. Host provisioning, backups, releases, and rollback are in
[docs/operations.md](docs/operations.md) and
[deploy/provisioning.md](deploy/provisioning.md).

## Use it with agents

```sh
curved ready
curved claim
curved review <KEY> "what changed"
```

After a release build the binary is `target/release/curved`; put it on `PATH`,
or set `CURVED_CLI_BIN` to its path for a harness that spawns the CLI.

A project's numbered plan is available to the same clients: MCP
`create_feature` / `list_features`, CLI `feature add|list|move`, and the three
`/api/projects/:key/features` routes. Only a human may move a feature.

The same loop is available over MCP over stdio and over the HTTP API:
[docs/clients.md](docs/clients.md), [docs/cli.md](docs/cli.md), and
[docs/api.md](docs/api.md). The skills in `skills/` install with
`npx skills add DietKyle956/Curved`.

## Documentation

| Document | What it covers |
| --- | --- |
| [docs/workflow.md](docs/workflow.md) | Statuses, the actor matrix, claims, blocking |
| [docs/cli.md](docs/cli.md) | Every CLI command and flag |
| [docs/capability-matrix.md](docs/capability-matrix.md) | Every CLI, MCP, and HTTP operation, its actor lane, and parity status |
| [docs/api.md](docs/api.md) | HTTP auth, routes, errors, realtime, the GitHub webhook |
| [docs/clients.md](docs/clients.md) | The web client, the MCP server, and the agent skills |
| [docs/operations.md](docs/operations.md) | Image, Compose stack, host provisioning, backups, releases, CI |
| [docs/development.md](docs/development.md) | Local commands and the acceptance gate |
| [docs/parity.md](docs/parity.md) | The frozen-golden parity harness replayed against the Rust binary |
| [ARCH.md](ARCH.md) | Architecture contract and the dependency rule |
| [AGENTS.md](AGENTS.md) | Agent working agreement |
| [initial_idea.md](initial_idea.md) | Product intent |