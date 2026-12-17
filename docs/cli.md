# CLI

The CLI is the `curved` binary. In this checkout it is built at
`target/release/curved`; on a machine with it installed, plain `curved` resolves
on `PATH`. The binary is the Rust implementation; the former TypeScript CLI is
retired, and the same binary also carries the reserved `serve`, `migrate`, `mcp`,
`healthcheck`, `version`, and `hmac` subcommands. By default the CLI talks to
Postgres directly; setting `CURVED_API_URL` switches it to its API-backed remote
mode (see [Remote mode](#remote-mode)). Commands run as the human actor unless
noted; agent commands read `CURVED_AGENT_TOKEN` and never fall back to the human
actor. Exit codes are 0 for success and no-ops, 1 for service and general errors
printed as `<code>: <message>`, and 2 for usage errors with the top-level usage on
stderr. `curved hmac` is the one usage error that prints a single
`curved hmac: <message>` line with no usage block.

## Selecting the binary

Local gates and the parity harness run `target/release/curved` by default. Set
`CURVED_CLI_BIN` to point them at another build, such as an installed binary under
`~/.local/bin`; the value is the executable path and contributes no leading
argument. `CURVED_CLI_ARGS` overrides that empty leading argv for a wrapper that
needs extra words before the command. Build the binary with `npm run build:web`
first, then `cargo build --workspace --release --locked`; the release build
embeds `web/dist`.

## Help

Every catalogued command and its subcommands (including `migrate`) accept
`--help` (or `-h`) and exit 0: `curved claim --help` prints claim's synopsis,
positional arguments, and flags. The deepest recognised command wins, so
`curved issue move --help` and `curved help issue move` both describe
`issue move`; positionals before the flag are ignored. Both forms print the same
listing, so `curved issue comment --help` documents its `--body-file` and
`--as-agent` flags. Help text is frozen to the parity goldens, so the newer
`--feature` flags on `issue add`, `issue edit`, and `issue list`, the `--parent`
flag on `issue edit`, and the hidden `--as-agent` read flag on `project list`,
`project show`, and `feature list` are documented here and in the skills rather
than in `--help`.

The binary-only `serve`, `mcp`, `healthcheck`, `version`, and `hmac` words are
dispatched before help resolution, so `curved serve --help` and
`curved help serve` exit 2 with `unknown command "serve"` plus the top-level
usage. An unknown option is discarded when `--help` is present, so
`curved claim --bogus --help` prints claim's help and exits 0; without `--help`
the commands differ, for example `curved claim --bogus` fails with the top-level
usage and exit 2 while `curved migrate --bogus` ignores the stray option. Unknown
command names still fail. Bare `curved help`, `curved --help`, and `curved -h`
print the top-level usage.

## Global options

- `--json` - print machine-readable JSON on stdout. The flag is
  position-independent and accepted on every command, before or after the command
  word, whether or not that command has a JSON form, except after `curved hmac`,
  which takes no arguments and rejects it with `curved hmac: unexpected
  argument`. `curved migrate --json` prints a JSON array of the applied versions,
  or `[]` when nothing was pending.
- `-h`, `--help` - print help for the resolved command and exit 0.

## Remote mode

A non-empty `CURVED_API_URL` selects the HTTP API backend instead of direct
Postgres access. The value is the server base URL, either `https://host` or
`https://host/api` (a trailing slash is ignored, and `/api` is appended when
missing); it must be an `http` or `https` URL with a host and no query or
fragment. Remote mode never opens a Postgres connection and needs no local
database or SSH tunnel. When `CURVED_API_URL` is unset or empty, local mode is
unchanged and the CLI talks to Postgres directly via `DATABASE_URL`.

- Human commands authenticate with `CURVED_UI_TOKEN` as a bearer token. A
  missing or blank token fails with
  `not_authenticated: no UI token: set CURVED_UI_TOKEN to use human commands with CURVED_API_URL`.
- Agent commands and commands using `--as-agent` authenticate with
  `CURVED_AGENT_TOKEN`; a missing or blank token keeps the existing
  `not_authenticated: no agent token: create an agent with "curved agent add <name>" and set CURVED_AGENT_TOKEN to its token`
  error. This includes the hidden `--as-agent` read flags on `project list`,
  `project show`, and `feature list`, which send the agent bearer in remote
  mode (and resolve the token directly against Postgres in local mode).
- An explicit `--actor agent --agent <name>` verifies through `GET /api/me`
  that `CURVED_AGENT_TOKEN` authenticates as that agent, failing with
  `not_authenticated` if the name differs. Human and agent tokens cannot
  substitute for each other: a UI token does not authenticate agent-only
  operations, the CLI checks that `CURVED_UI_TOKEN` authenticates as the human
  actor, and agent tokens fail when a human token is required.
- The `git` and `system` actors cannot authenticate over HTTP; selecting either
  explicitly fails with `not_authenticated`, because the HTTP API accepts only
  human and agent bearers.
- `curved agent add` is local-only in remote mode and fails with
  `remote mode: agent add is local-only; unset CURVED_API_URL and run it against the database`.
- `curved migrate` remains a local operational command: it reads `DATABASE_URL`
  and applies migrations directly to Postgres, independent of
  `CURVED_API_URL`.
- `curved git-branch` works remotely by reading the issue with
  `GET /api/issues/:key` and computing the branch locally; it uses
  `CURVED_UI_TOKEN` when a UI token is present, otherwise
  `CURVED_AGENT_TOKEN`.
- `curved review` submits through `POST /api/issues/:key/review` with the
  agent bearer, which retains the claim and appends a `review_submitted` event.

## Commands

- `curved migrate` - apply pending migrations and print the applied versions as
  one comma-separated line, or `already up to date` when nothing was pending.
  Always local, even when `CURVED_API_URL` is set.
- `curved serve` - run the HTTP server on `PORT` (default 4747): every `/api`
  route, the SPA and static assets, `GET /api/events`, the passkey routes,
  `POST /webhooks/github`, and the MCP streamable HTTP endpoint at `/mcp`
  (`POST`, `GET`, and `DELETE`, authenticated with the human UI bearer or an
  agent bearer token). It requires `CURVED_UI_TOKEN` and never migrates.
- `curved mcp` - serve the twenty-four MCP tools over JSON-RPC stdio; reads
  `DATABASE_URL` and `CURVED_AGENT_TOKEN` from the environment (with
  working-directory `.env` fallback) and `CURVED_UI_TOKEN` from the process
  environment only, never from a working-directory `.env`, so a repository
  `.env` cannot escalate an agent MCP server to the human actor. A non-empty
  explicit UI token authenticates as the human actor and takes precedence over
  `CURVED_AGENT_TOKEN`; otherwise the agent token is resolved per call. It
  exits 0 on stdin EOF or a signal.
- `curved healthcheck` - ping Postgres and connect to the local listener; needs
  no UI token and exits nonzero on either failure.
- `curved version` - print the package version and the git revision embedded at
  build time, `0.1.0+<sha>`.
- `curved hmac` - sign the bytes on stdin with `GITHUB_WEBHOOK_SECRET` and print
  `sha256=<hex>`, the value of the `x-hub-signature-256` header.
- `curved project add <KEY> <name...> [--summary <text>]
  [--description <text>] [--status <status>] [--priority <1-4>] [--start <date>]
  [--target <date>]` - create a project; status defaults to `planned`.
- `curved project list [--all] [--as-agent]` - list active projects, or all
  with `--all`; columns are key, name, status, priority (or `-`), done/total
  progress, target date (or `-`), and `no`/`yes` for archived. The hidden
  `--as-agent` flag authenticates the read as the agent behind
  `CURVED_AGENT_TOKEN` instead of the human actor.
- `curved project show <KEY> [--as-agent]` - print the project with its summary,
  description, dates, progress, and archive state; `--json` prints the project
  with progress. The hidden `--as-agent` flag authenticates the read as the
  agent behind `CURVED_AGENT_TOKEN`.
- `curved project edit <KEY> [--name <name>] [--summary <text>]
  [--description <text>] [--status <status>] [--priority <1-4|none>]
  [--start <date|none>] [--target <date|none>]` - edit a project; `none` clears
  the priority or a date.
- `curved project archive <KEY>` - archive a project; it stays readable and its
  issues stay writable. Archive is reversible.
- `curved project restore <KEY>` - restore an archived project.
- `curved project delete <KEY> --yes` - delete a project permanently, with its
  issues, timeline events, labels, and blocking relations; `--yes` is required
  and there is no restore, and the freed key can be reused.
- `curved issue add <PROJECT> <title...> [--description <text>]
  [--priority <1-4>] [--status <status>] [--parent <KEY>] [--spec]
  [--feature <F<n>|n>] [--as-agent]`
  - create an issue; keys are assigned atomically. `--spec` creates a
  human-owned spec in `todo`; any other explicit status is rejected. `--feature`
  relates the new issue to feature `F<n>` in the same project, and a bad value is
  the usage error `--feature expects F<n>, got "<raw>"` (exit 2); an unknown
  feature is `not_found` with `feature F<n> not found in project "<KEY>"`.
  `--as-agent` creates the issue as actor `agent` behind `CURVED_AGENT_TOKEN`,
  the same attribution as MCP's `create_issue`, so the new issue's
  `allowedTransitions` are agent-relative; `--spec` with `--as-agent` is
  `forbidden_transition`.
- `curved issue edit <KEY> [--title <text>] [--description <text>]
  [--priority <1-4>] [--feature <F<n>|n|none>] [--parent <KEY|none>]
  [--actor <type>] [--agent <name>]` - edit an issue's title, description,
  priority, related feature, or parent; humans only. At least one field flag is
  required, otherwise the command exits 1 with
  `validation: at least one of title, description, priority, spec, feature, or
  parent is required`. `--feature` alone also satisfies the rule. `--feature none`
  clears the link and a number sets it, appending one `feature` event
  (`linked to F<n>` or `unlinked`); repeating the current link writes no event.
  A bad value is the usage error `--feature expects F<n>, got "<raw>"` (exit
  2). `--parent <KEY>` sets the parent and `--parent none` clears it; omitting
  `--parent` leaves the parent unchanged. The service parses the key and
  enforces the hierarchy guards (malformed or unknown keys, cross-project
  parents, self-parents, descendants or cycles, and done-spec parents fail with
  `validation` or `not_found` and no write). The project cannot change, and
  `--project` is an unknown option (exit 2). Title, description, priority, and
  parent edits append no timeline event. Prints
  `updated issue <KEY>`; `--json` prints the issue.
- `curved issue label <KEY> [label...] [--actor <type>] [--agent <name>]` -
  replace the issue's label set; humans only. Each positional after the key is
  one label; with no labels the set is cleared. Labels are trimmed,
  deduplicated, and sorted, and the write appends exactly one `labels` event.
  Prints `set labels on <KEY>: <labels joined by ", ">` (or the same line ending
  in `-` for the empty set); `--json` prints the issue. A non-human actor such
  as `--actor agent --agent <name>` is rejected with `forbidden_transition`.
- `curved issue list [PROJECT] [--status <status>] [--feature <F<n>|n>]
  [--as-agent]` - list issues, optionally scoped to one project and filtered to
  one status or one related feature; the fifth column is the blocked reason or
  `-`, and the sixth is `spec` or `-`. `--feature` takes `F<n>` or `n` and
  needs the `PROJECT` positional, otherwise it is the usage error `--feature
  requires a project` (exit 2); an unknown feature is `not_found`. An invalid
  status exits 1 with `validation: issue status ...`, and an unknown project
  whose result is empty exits 1 with `not_found`. `--as-agent` resolves
  `CURVED_AGENT_TOKEN` and loads each row for actor `agent`, so
  caller-relative data such as transitions is agent-relative.
- `curved issue show <KEY> [--as-agent]` - print the issue, its `spec` flag, and
  its timeline in ascending event order, plus its `labels`, `blocks`, and
  `blocked_by`. A `feature: F<n> <title>` line follows `parent` only when the
  issue is related to a feature; an unlinked issue prints no feature line.
  `--as-agent` resolves `CURVED_AGENT_TOKEN` and reads
  the issue as actor `agent` under that agent's name, so its
  `allowedTransitions` are agent-relative. `--json` prints the issue with its
  events and children, as before.
- `curved issue spec <KEY>` - mark a human-owned spec; a Backlog issue moves to
  Todo in the same transaction, and In Review must move first.
- `curved issue unspec <KEY>` - clear the spec flag and leave the status
  unchanged.
- `curved issue comment <KEY> ( <body...> | --body-file <path> )
  [--as-agent | --actor <type> [--agent <name>]]` - append a comment event to
  the timeline. `--body-file` reads the body from a file, for multi-line bodies
  and plans that do not fit safely in argv; the body is trimmed and must not be
  empty. `--as-agent` attributes the comment to the agent behind
  `CURVED_AGENT_TOKEN` and cannot be combined with `--actor`/`--agent`.
- `curved issue move <KEY> <status> [--body <text>] [--actor <type>]
  [--agent <name>]` - move an issue along a legal edge for the given actor. A
  spec allows only `todo -> in_progress`, `in_progress -> todo | done`, and
  `done -> todo`, for humans; it cannot enter Done while a direct child is open.
- `curved issue block <KEY> <reason...>` - block a claimed issue with a reason;
  returns it to `todo`, clears the claim, and appends a `blocked` event; requires
  `CURVED_AGENT_TOKEN`.
- `curved issue unblock <KEY> [--actor <type>] [--agent <name>]` - clear a
  blocked issue's reason and append an `unblocked` event; humans only.
- `curved issue relate <BLOCKED> <BLOCKING>
  [--as-agent | --actor <type> [--agent <name>]]` - add a blocking relation and
  print `added relation: <BLOCKING> blocks <BLOCKED>`. Either key may be in any
  project, including different projects; neither issue needs a claim, and a spec
  may sit on either side. Adding an existing edge changes nothing and prints the
  same line. `git` and `system` are rejected with `forbidden_transition`; a
  self-relation is `validation` and an unknown key is `not_found`. The default
  actor is human; `--as-agent` records the agent behind `CURVED_AGENT_TOKEN` and
  its name in the `relation` event body, and cannot be combined with
  `--actor`/`--agent`. `--json` prints the blocked issue.
- `curved issue unrelate <BLOCKED> <BLOCKING>
  [--as-agent | --actor <type> [--agent <name>]]` - remove a blocking relation
  and print `removed relation: <BLOCKING> blocks <BLOCKED>`. Removing an absent
  edge is a no-op with the same output. Actor flags, scope, and errors match
  `issue relate`; `--json` prints the blocked issue.
- `curved feature add <PROJECT> <title...> [--description <text>] [--as-agent]`
  - add the next numbered feature in `planned` and print
  `created feature F<n> (<title>)`; each project numbers its own list.
  `--as-agent` records the agent behind `CURVED_AGENT_TOKEN` as the creator;
  without it the command runs as the human actor.
- `curved feature list <PROJECT> [--status <planned|in_progress|done>]
  [--as-agent]` - list a project's features in number order; each row is
  `F<n>`, status, and title. `--json` prints the feature array. The hidden
  `--as-agent` flag authenticates the read as the agent behind
  `CURVED_AGENT_TOKEN` instead of the human actor.
- `curved feature move <PROJECT> <number> <status>` - move a feature along a
  legal edge (`planned` <-> `in_progress` <-> `done`) and print
  `moved F<n> to <status>`; humans only.
- `curved agent add <name>` - create an agent; prints its `crv_` token once, and
  only the SHA-256 hash is stored.
- `curved ready [PROJECT] [--human]` - list unblocked `todo` issues by priority
  then number, with the caller's busy keys (`-` or a comma-separated list, one
  per project where it holds an active issue); requires `CURVED_AGENT_TOKEN`
  unless `--human` is passed.
- `curved claim [PROJECT]` - claim the next ready issue with
  `for update skip locked`, skipping projects where the agent already holds an
  active issue, so it can claim in another free project; requires
  `CURVED_AGENT_TOKEN`.
- `curved review <KEY> <summary...>` - submit a claimed issue for review;
  requires `CURVED_AGENT_TOKEN`.
- `curved release <KEY>` - return a claimed issue to `todo`; requires
  `CURVED_AGENT_TOKEN`.
- `curved git-branch <KEY>` - print the branch name for an issue, the canonical
  key plus a slug of its title; `--json` prints
  `{ "key": ..., "branch": ... }`. In remote mode it reads the issue through
  `GET /api/issues/:key` using `CURVED_UI_TOKEN` if present, otherwise
  `CURVED_AGENT_TOKEN`.
- `curved help [<command>...]` - print the top-level usage, or help for one
  command path such as `help issue move`.

`--as-agent` is available on `issue add`, `issue list`, `issue show`, `issue
comment`, `issue relate`, `issue unrelate`, and `feature add`, plus the hidden
read flags on `project list`, `project show`, and `feature list`. It reads
`CURVED_AGENT_TOKEN` through the same helper as the agent-only commands and
never falls back to the human actor; a missing or blank token exits 1 with
`not_authenticated`. In remote mode it sends the agent bearer; in local mode
it resolves the token directly against Postgres. For `issue add` the create is
attributed to actor `agent` without a name, matching MCP's `create_issue`. For
`issue list` and `issue show` the read context is `{ actor: "agent", agent }`,
so caller-relative data such as `allowedTransitions` is agent-relative; the
project and feature read flags likewise authenticate as the token's agent. On
`issue comment`, `issue relate`, and `issue unrelate`, which also take
`--actor`/`--agent`, `--as-agent` cannot be combined with them. The hidden
project and feature read flags are omitted from `--help` because help text is
frozen.

`--actor` accepts `agent`, `human`, `git`, or `system`; actor defaults and the
legal status edges are enforced by the application layer.

## See also

The [capability matrix](capability-matrix.md) records every CLI, MCP, and HTTP
operation and which rows are human-only or agent-only.
