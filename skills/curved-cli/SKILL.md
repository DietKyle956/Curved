---
name: curved-cli
description: >-
  Run the Curved issue tracker from a shell. Use for any Curved CLI command:
  project add/list/show/edit/archive/restore/delete, feature
  add/list/move, issue add/list/show/edit/label/comment/move/block/unblock,
  relate/unrelate, agent add, ready, claim, review, release, and git-branch,
  including --json output, the hidden --as-agent reads on project list/show
  and feature list, and the DATABASE_URL, CURVED_API_URL, CURVED_UI_TOKEN,
  and CURVED_AGENT_TOKEN setup. For the agent work loop and MCP tools use
  curved-agent; for HTTP use curved-api.
metadata:
  source: https://github.com/DietKyle956/Curved
---

# Curved CLI

The CLI enforces the same rules as MCP and HTTP. By default it talks to
Postgres directly; setting a non-empty `CURVED_API_URL` switches every
data-backed command to the HTTP API instead and never opens Postgres. It never
runs SQL itself. For the agent work loop and MCP tools use `curved-agent`; for
direct HTTP use `curved-api`; the capability matrix at
https://github.com/DietKyle956/Curved/blob/main/docs/capability-matrix.md maps
each capability to its surface.

## Curved's rules

- Statuses: `backlog`, `todo`, `in_progress`, `in_review`, `done`.
- Legal edges: `backlog -> todo`; `todo -> backlog | in_progress`;
  `in_progress -> todo | in_review`; `in_review -> done | in_progress`;
  `done -> todo`.
- Agents may take only `todo -> in_progress` (claim an unclaimed issue),
  `in_progress -> in_review`, and `in_progress -> todo` on their own claim.
  Every other edge belongs to a human or to git.
- Specs are human-only planning issues (`isSpec`). A spec allows only
  `todo -> in_progress`, `in_progress -> todo | done`, and `done -> todo`;
  agents and git cannot create, mark, move, review, or claim one. A spec cannot
  enter Done while a direct child is not Done, a Done spec rejects new children,
  and a child of a Done spec cannot be reopened. Specs never appear in
  `list_ready`/`claim_next`, project progress, or board counts.
- One active issue per agent per project: an issue in `in_progress` or
  `in_review` claimed by you blocks a second claim in the same project with
  `agent_busy` naming the held key. You may hold one active issue in each of
  several projects at once, and `claim` without a project may pick a different
  free project.
- Features are a project's numbered plan (`F1`, `F2`, ...) with statuses
  `planned`, `in_progress`, and `done`. Legal edges: `planned -> in_progress`,
  `in_progress -> planned | done`, and `done -> in_progress`. Any actor may add
  one (`--as-agent` attributes it to the token's agent); only a human may move
  one. An issue may be related to at most one feature of its own project, and a
  spec uses the same relation; one feature may have many related issues. Any
  actor that may create an issue may set it with `issue add --feature`, and
  changing or clearing it later is human only (`issue edit --feature`). The
  relation is planning metadata: it changes no claim, no ready selection, and no
  progress, and deleting a project removes its features.
- Claiming sets `claimed_by`; review keeps it. Leaving `in_progress` or
  `in_review` for `todo` or `backlog` clears it. Blocking is a reason on a
  `todo` issue, not a status, and blocked issues never appear in the ready
  queue.
- Agent-only actions: claim, review, release, block. Human-only actions:
  unblock, arbitrary moves, issue edits, labels, project create/edit/archive,
  and project delete. `--as-agent` on `issue add`, `issue list`, `issue show`,
  `feature add`, `issue comment`, `issue relate`, and `issue unrelate` sets
  agent attribution or context, and the hidden `--as-agent` read flag on
  `project list`, `project show`, and `feature list` authenticates the read as
  the agent; it does not let an agent edit or label an issue. Git-only edge:
  `in_review -> done` on a merged pull request.
- Humans and agents may add and remove blocking relations between any two
  existing issues in any project, including different projects. Neither issue
  needs a claim, and a spec may sit on either side, though agents never move
  one; `git` and `system` are rejected with `forbidden_transition`. Adding an
  existing edge or removing an absent one is idempotent; a self-relation is
  `validation` and an unknown key is `not_found`. The `relation` event records
  the real actor type, and an agent's body adds its name.

## Setup

- A checkout of the Curved repository and the Rust `curved` binary, built with
  `npm run build:web` first and then
  `cargo build --workspace --release --locked` (the release build embeds
  `web/dist`). The binary is `target/release/curved`; put it on `PATH` or invoke
  it by path.
- Database-backed commands read `DATABASE_URL`, for example
  `postgres://<user>:<password>@<host>:<port>/<database>`; when it is unset the
  binary falls back to the local development database. `curved version` and
  `curved hmac` never read the database and need no `DATABASE_URL`. The
  database must be reachable from the machine running the CLI: local Compose
  (`npm run db`) or an operator-provided route. Never assume a public Postgres
  port.
- Remote mode: set `CURVED_API_URL` to the API base (`https://<curved-host>` or
  `https://<curved-host>/api`; `/api` is appended when missing). No database
  connection or SSH tunnel is needed. Human commands use
  `CURVED_UI_TOKEN`; agent commands and `--as-agent` use
  `CURVED_AGENT_TOKEN`. Explicit `--actor agent --agent <name>` requires the
  agent token to match that name, and `git`/`system` actors cannot authenticate
  over HTTP. `agent add` is local-only in remote mode; `migrate` stays local.
  A missing UI token exits 1 with `not_authenticated: no UI token: set
  CURVED_UI_TOKEN to use human commands with CURVED_API_URL`.
- `ready`, `claim`, `review`, `release`, `issue block`, `feature add
  --as-agent`, `issue add`/`issue list`/`issue show` with `--as-agent`,
  `issue relate`/`issue unrelate` with `--as-agent`, and the hidden
  `--as-agent` reads on `project list`, `project show`, and `feature list`
  need `CURVED_AGENT_TOKEN` set to a `crv_` token minted by `curved agent add
  <name>`. Only the hash is stored, so the token is shown once. A missing or
  blank token exits 1 with `not_authenticated`.
- Commands below use `curved`. `CURVED_CLI_BIN` points a harness that spawns the
  CLI at the binary, and `CURVED_CLI_ARGS` supplies its leading argv;
  `curved version` prints the package version plus the commit baked at build
  time.
- Usage errors exit 2 with the top-level usage on stderr, except `curved hmac`,
  whose unexpected-argument error is one `curved hmac: <message>` line with no
  usage block. Service errors exit 1 with `code: message` on stderr; success
  exits 0. Every catalogued command, `migrate` included, accepts
  `-h`/`--help` and exits 0, discarding unknown options beside the flag. The
  binary-only words (`serve`, `mcp`, `healthcheck`, `version`, `hmac`) reject
  it: `curved serve --help` and `curved help serve` exit 2 with `unknown
  command "serve"` plus the top-level usage. Help text is frozen to the parity
  goldens, so the `--feature` flags on `issue add`, `issue edit`, and `issue
  list`, the `--parent` flag on `issue edit`, and the hidden `--as-agent` read
  flag on `project list`, `project show`, and `feature list` are documented in
  this skill and `docs/cli.md`, not in `--help`.
- `--json` is position-independent: it may appear before or after the command
  word, except after `curved hmac`, which rejects it. It prints JSON on stdout;
  `project list` prints an array, `project show`, `feature move`, `agent add`,
  `ready`, `claim`, `review`, and `release` print objects, and `migrate --json`
  prints the applied-version array.

## Projects (human actor)

- `project add <KEY> <name...> [--summary <text>] [--description <text>]
  [--status <status>] [--priority <1-4>] [--start <date>] [--target <date>]`
  creates a project. The name is positional, not `--name`. The key matches
  `^[A-Z][A-Z0-9]{1,9}$` and never changes. Status defaults to `planned`;
  priority, start, and target default to empty. Summary is at most 255
  characters; description is at most 20000; dates are strict `YYYY-MM-DD` and
  must be real calendar dates.
- `project list [--all] [--as-agent]` lists active projects ordered by key;
  `--all` includes archived. Row columns are tab-separated:
  `key name status priority done/total target archived`, with `-` for an empty
  priority or target and `no`/`yes` for archived. The hidden `--as-agent` flag
  authenticates the read as the agent behind `CURVED_AGENT_TOKEN` (remote mode
  sends the agent bearer; local mode resolves the token against Postgres).
- `project show <KEY> [--as-agent]` prints `key` and `name` on the first line,
  then `status`, `priority`, `start`, `target`, `progress`, `archived`,
  `summary`, and `description` lines. The hidden `--as-agent` flag
  authenticates the read as the agent behind `CURVED_AGENT_TOKEN`.
- `project edit <KEY> [--name <name>] [--summary <text>]
  [--description <text>] [--status <status>] [--priority <1-4|none>]
  [--start <date|none>] [--target <date|none>]`. `none` clears priority or a
  date. Any of the six project statuses is legal at any time.
- `project archive <KEY>` sets `archived_at`; `project restore <KEY>` clears
  it, so archived projects stay readable and their issues stay writable.
- `project delete <KEY> --yes` deletes a project permanently with its issues,
  timeline events, labels, and blocking relations. `--yes` is required, the key
  is printed back, and there is no restore; the freed key can be created again.

## Features

A project's numbered plan, `F1`, `F2`, ... with numbers assigned per project.

- `feature add <PROJECT> <title...> [--description <text>] [--as-agent]` adds
  the next feature in `planned` and prints `created feature F<n> (<title>)`.
  The title is trimmed to 1..200; the description is markdown text up to 20000
  characters. Without `--as-agent` the default human actor is used;
  `--as-agent` attributes the create to the agent behind
  `CURVED_AGENT_TOKEN`.
- `feature list <PROJECT> [--status planned|in_progress|done] [--as-agent]`
  prints one tab-separated row per feature in number order: `F<n>`, status,
  title. The hidden `--as-agent` flag authenticates the read as the agent
  behind `CURVED_AGENT_TOKEN`.
- `feature move <PROJECT> <number> <status>` moves a feature along
  `planned -> in_progress`, `in_progress -> planned | done`, and
  `done -> in_progress`, then prints `moved F<n> to <status>`. It is
  human-only: there is no actor flag, and an edge outside the graph fails with
  `illegal_transition`.

Features are planning metadata: an issue may relate to at most one feature of
its own project, set with `issue add --feature` and changed or cleared only by a
human with `issue edit --feature`, and the link never affects claims, ready
selection, or progress. `--json` prints the created feature object, the feature
array, or the moved feature, respectively.

## Issues

- `issue add <PROJECT> <title...> [--description <text>] [--priority <1-4>]
  [--status <status>] [--parent <KEY>] [--spec] [--feature <F<n>|n>]
  [--as-agent]` creates an issue. Title is trimmed to 1..500; status defaults to
  `backlog`; priority defaults to 3; `--status todo` is what makes an issue
  claimable; a parent must be in the same project. `--spec` is human-only,
  starts in `todo`, and rejects any other explicit status. `--feature` relates
  the issue to feature `F<n>` in the same project; a bad value is the usage error
  `--feature expects F<n>, got "<raw>"` (exit 2), and an unknown feature is
  `not_found` with `feature F<n> not found in project "<KEY>"`. `--as-agent`
  creates it as actor `agent` behind `CURVED_AGENT_TOKEN`, matching MCP's
  `create_issue`, so the new issue's transitions are agent-relative; `--spec
  --as-agent` is `forbidden_transition`.
- `issue edit <KEY> [--title <text>] [--description <text>]
  [--priority <1-4>] [--feature <F<n>|n|none>] [--parent <KEY|none>]
  [--actor <agent|human|git|system>] [--agent <name>]` edits title, description,
  priority, the related feature, or the parent; humans only. At least one field
  flag is required, or the command exits 1 with
  `validation: at least one of title, description, priority, spec, feature, or
  parent is required` (`--feature` alone also satisfies the rule). `--feature none`
  clears the link and a number sets it; the change appends one `feature` event
  (`linked to F<n>` or `unlinked`), while repeating the current link writes no
  event, and a bad value is the usage error `--feature expects F<n>, got
  "<raw>"` (exit 2). `--parent <KEY>` sets the parent and `--parent none` clears
  it, while omitting `--parent` leaves it unchanged; the service parses the key
  and enforces the hierarchy guards, so malformed or unknown keys,
  cross-project parents, self-parents, descendants or cycles, and done-spec
  parents fail with `validation` or `not_found` and no write. The project
  cannot change and `--project` is an unknown option (exit 2). The edit appends
  no other timeline event and prints `updated issue <KEY>`; `--json` prints the
  issue.
- `issue label <KEY> [label...] [--actor <agent|human|git|system>]
  [--agent <name>]` replaces the issue's whole label set; humans only. Each
  positional after the key is one label, and no labels clears the set. Labels
  are trimmed, deduplicated, and sorted, and the write appends exactly one
  `labels` event. It prints `set labels on <KEY>: <labels joined by ", ">`, or
  `set labels on <KEY>: -` when clearing; `--json` prints the issue. An agent
  or other non-human actor is rejected with `forbidden_transition`.
- `issue list [PROJECT] [--status <status>] [--feature <F<n>|n>]
  [--as-agent]` prints tab-separated `key status priority title
  blocked_reason spec`, with `-` for no reason or not a spec, optionally scoped
  to one project and filtered to one status or one related feature. `--feature`
  requires the `PROJECT` positional, or the command exits 2 with
  `--feature requires a project`; an unknown feature is `not_found`. An invalid
  status exits 1 with `validation: issue status ...`; an unknown project whose
  result is empty exits 1 with `not_found`. `--as-agent` reads as actor
  `agent`, so caller-relative data is agent-relative.
- `issue show <KEY> [--as-agent]` prints `key`, `status`, `spec`, `priority`,
  `title`, `description`, `parent`, `feature` (only when linked), `children`
  and one indented row per child, `labels`, `blocks`, `blocked_by`,
  `blocked_reason`, `claimed_by`, `created_at`, `updated_at`, then `timeline:`
  and one row per event as `id kind actor_type created_at body` with `-` for a
  null body. The feature line reads `feature: F<n> <title>` and is absent for
  an unlinked issue. `--as-agent` reads as
  actor `agent` under the token's name, so `allowedTransitions` are
  agent-relative; a missing or blank token is `not_authenticated`.
- `issue spec <KEY>` marks a human-owned spec; a Backlog issue normalizes to
  Todo in the same transaction, and an In Review issue must move first.
- `issue unspec <KEY>` clears the spec flag and leaves status unchanged.
- `issue comment <KEY> ( <body...> | --body-file <path> ) [--as-agent | --actor
  <agent|human|git|system> [--agent <name>]]` appends a comment event. The
  default actor is `human`; the body is trimmed and must not be empty.
  `--body-file` reads the body from a file, for multi-line bodies and plans
  that do not fit safely in argv. `--as-agent` attributes the comment to the
  agent behind `CURVED_AGENT_TOKEN` and cannot be combined with
  `--actor`/`--agent`.
- `issue move <KEY> <status> [--body <text>] [--actor <agent|human|git|system>]
  [--agent <name>]` takes only a legal edge and only an edge the actor may
  take. The default actor is `human`; an agent actor may take only the three
  agent edges and only on its own claim. An agent move to `in_progress` in a
  project where that agent already holds an active issue fails with
  `agent_busy`. A spec takes only the three spec edges
  and only from a human; its Done edge is rejected while a direct child is
  open.
- `issue block <KEY> <reason...>` is agent-only and needs
  `CURVED_AGENT_TOKEN`. It requires the caller's `in_progress` claim; the
  trimmed reason is 1..2000; the issue returns to `todo`, the claim clears, and
  a `blocked` event is appended.
- `issue unblock <KEY> [--actor ...] [--agent ...]` is human-only; it clears
  the reason and appends `unblocked`, leaving status and claim untouched.
- `issue relate <BLOCKED> <BLOCKING> [--as-agent | --actor
  <agent|human|git|system> [--agent <name>]]` adds the edge where `BLOCKING`
  blocks `BLOCKED` and prints `added relation: <BLOCKING> blocks <BLOCKED>`.
  Either key may be in any project; no claim is required, and a spec may sit on
  either side. Adding an existing edge prints the same line and writes no
  event. A self-relation is `validation`; an unknown key is `not_found`. The
  default actor is human; `--as-agent` attributes the change to the agent behind
  `CURVED_AGENT_TOKEN` and records its name in the `relation` event body, and
  cannot be combined with `--actor`/`--agent`. `--json` prints the blocked
  issue.
- `issue unrelate <BLOCKED> <BLOCKING> [--as-agent | --actor ... [--agent
  ...]]` removes that edge and prints `removed relation: <BLOCKING> blocks
  <BLOCKED>`. Removing an absent edge is a no-op with the same output. Actor
  flags and errors match `issue relate`; `--json` prints the blocked issue.

The CLI does not authenticate the human actor. Never pass `--actor human` to
take a status edge the agent matrix forbids.

## Agent commands

- `agent add <name>` prints `created agent <name>` and
  `token: crv_...` once; only the SHA-256 hash is stored. The name is trimmed
  to 1..100 characters. `--json` includes `token`.
- `ready [PROJECT] [--human]` prints ready rows as
  `key priority status title`, then `busy: <keys|->`. Idle prints
  `busy: -`; several held keys print comma-separated, ordered by project key
  then issue number. With a project the line shows only that project's claim,
  if any. `--human` lists without an agent token and reports `busy: -`.
- `claim [PROJECT]` claims the next ready issue; errors are `agent_busy` and
  `no_ready_issue`. `agent_busy` means the target project already holds your
  active issue and the message names it; a project you do not hold stays
  claimable, and without a project `claim` may pick any free project.
- `review <KEY> <summary...>` submits the caller's `in_progress` claim for
  review; the summary is non-empty and becomes the review event body.
- `release <KEY>` returns the caller's `in_progress` claim to `todo` and clears
  the claim.

## Git branch

`git-branch <KEY> [--json]` prints `<KEY>-<slug>`. The slug is the lowercased
title with every run of non-alphanumeric characters replaced by `-`, leading
hyphens removed, truncated to 60 characters, and trailing hyphens removed; an
empty slug leaves the key alone.

## Binary subcommands

The binary also carries six reserved words:

- `migrate` applies pending migrations, prints the comma-joined versions once or
  `already up to date`, and reads `DATABASE_URL`; `--json` prints the version
  array instead.
- `serve` runs the HTTP server on `PORT` (default 4747), including the
  streamable HTTP MCP endpoint at `/mcp` (human UI bearer or agent bearer), and
  requires `CURVED_UI_TOKEN`; it reads `DATABASE_URL` and never migrates, so
  run `curved migrate` first.
- `mcp` serves the twenty-four MCP tools over JSON-RPC stdio; it reads
  `DATABASE_URL` and `CURVED_AGENT_TOKEN` from the environment (with
  working-directory `.env` fallback) and `CURVED_UI_TOKEN` from the process
  environment only, never from a working-directory `.env`, so a repository
  `.env` cannot escalate an agent MCP server to the human actor. A non-empty
  explicit UI token authenticates as the human actor and takes precedence over
  `CURVED_AGENT_TOKEN`; otherwise the agent token is resolved per call. It
  exits 0 on stdin EOF or a signal.
- `healthcheck` pings Postgres through `DATABASE_URL` and connects to the local
  listener on `PORT`; it needs no UI token and exits nonzero on either failure.
- `version` prints `0.1.0+<sha>`, the package version plus the build-time
  revision; it never reads the database.
- `hmac` signs the bytes on stdin with `GITHUB_WEBHOOK_SECRET` and prints
  `sha256=<hex>`; it never reads the database and rejects any argument with
  exit 2.

## Errors and fixes

|Code|Fix|
|---|---|
|`not_authenticated`|Set `CURVED_AGENT_TOKEN` to a valid `crv_` token.|
|`agent_busy`|Finish or release the named active issue in that project first; other projects stay claimable.|
|`no_ready_issue`|Nothing is claimable; stop or create work.|
|`illegal_transition`|The requested edge is not legal from the current status.|
|`forbidden_transition`|The edge is legal, but this actor or claim may not take it.|
|`not_found`|The project, issue, parent, or feature number does not exist.|
|`validation`|Check the key, title, priority, date, or length.|
|`duplicate`|The agent name or project key already exists.|

## Completion check

- The correct actor is used and the token is set for agent verbs.
- The requested status move is legal from the current status.
- Feature moves are left to a human; an agent session stops after
  `feature add --as-agent`. An issue's feature link may be set on
  `issue add --feature` and changed or cleared only by a human.
- `--json` is used when another program parses the output.
- The actual command output was inspected, not assumed.
