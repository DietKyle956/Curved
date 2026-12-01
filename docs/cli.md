# CLI

The CLI is the shell entry point `node src/composition/cli.ts`, also available as
`npm run cli`. Commands run as the human actor unless noted; agent commands read
`CURVED_AGENT_TOKEN` and never fall back to the human actor. Errors print
`<code>: <message>` and exit 1; usage errors exit 2 and print the top-level
usage.

## Help

Every command and subcommand accepts `--help` (or `-h`): `curved claim --help`
prints claim's synopsis, positional arguments, and flags, then exits 0. The
deepest recognised command wins, so `curved issue move --help` and
`curved help issue move` both describe `issue move`; positionals before the flag
are ignored. Both forms print the same listing, so `curved issue comment --help`
documents its `--body-file` and `--as-agent` flags. Unknown option names still
fail with the top-level usage and exit 2, and unknown command names still fail.
Bare `curved help`, `curved --help`, and `curved -h` print the top-level usage.

## Global options

- `--json` - print machine-readable JSON on stdout where a command supports it.
- `-h`, `--help` - print help for the resolved command and exit 0.

## Commands

- `node src/composition/cli.ts migrate` - apply pending migrations and print the
  applied names.
- `node src/composition/cli.ts project add <KEY> <name...> [--summary <text>]
  [--description <text>] [--status <status>] [--priority <1-4>] [--start <date>]
  [--target <date>]` - create a project; status defaults to `planned`.
- `node src/composition/cli.ts project list [--all]` - list active projects, or
  all with `--all`; columns are key, name, status, priority (or `-`),
  done/total progress, target date (or `-`), and `no`/`yes` for archived.
- `node src/composition/cli.ts project show <KEY>` - print the project with its
  summary, description, dates, progress, and archive state; `--json` prints the
  project with progress.
- `node src/composition/cli.ts project edit <KEY> [--name <name>]
  [--summary <text>] [--description <text>] [--status <status>]
  [--priority <1-4|none>] [--start <date|none>] [--target <date|none>]` - edit a
  project; `none` clears the priority or a date.
- `node src/composition/cli.ts project archive <KEY>` - archive a project; it
  stays readable and its issues stay writable. Archive is reversible.
- `node src/composition/cli.ts project restore <KEY>` - restore an archived
  project.
- `node src/composition/cli.ts project delete <KEY> --yes` - delete a project
  permanently, with its issues, timeline events, labels, and blocking relations;
  `--yes` is required and there is no restore, and the freed key can be reused.
- `node src/composition/cli.ts issue add <PROJECT> <title...>
  [--description <text>] [--priority <1-4>] [--status <status>] [--parent <KEY>]
  [--spec]` - create an issue; keys are assigned atomically. `--spec` creates a
  human-owned spec in `todo`; any other explicit status is rejected.
- `node src/composition/cli.ts issue list [PROJECT]` - list issues, optionally
  scoped to one project; the fifth column is the blocked reason or `-`, and the
  sixth is `spec` or `-`.
- `node src/composition/cli.ts issue show <KEY>` - print the issue, its `spec`
  flag, and its timeline in ascending event order, plus its `labels`, `blocks`,
  and `blocked_by`.
- `node src/composition/cli.ts issue spec <KEY>` - mark a human-owned spec; a
  Backlog issue moves to Todo in the same transaction, and In Review must move
  first.
- `node src/composition/cli.ts issue unspec <KEY>` - clear the spec flag and
  leave the status unchanged.
- `node src/composition/cli.ts issue comment <KEY> ( <body...> |
  --body-file <path> ) [--as-agent | --actor <type> [--agent <name>]]` - append
  a comment event to the timeline. `--body-file` reads the body from a file,
  for multi-line bodies and plans that do not fit safely in argv; the body is
  trimmed and must not be empty. `--as-agent` attributes the comment to the
  agent behind `CURVED_AGENT_TOKEN` and cannot be combined with
  `--actor`/`--agent`.
- `node src/composition/cli.ts issue move <KEY> <status> [--body <text>]
  [--actor <type>] [--agent <name>]` - move an issue along a legal edge for the
  given actor. A spec allows only `todo -> in_progress`, `in_progress -> todo |
  done`, and `done -> todo`, for humans; it cannot enter Done while a direct
  child is open.
- `node src/composition/cli.ts issue block <KEY> <reason...>` - block a claimed
  issue with a reason; returns it to `todo`, clears the claim, and appends a
  `blocked` event; requires `CURVED_AGENT_TOKEN`.
- `node src/composition/cli.ts issue unblock <KEY> [--actor <type>]
  [--agent <name>]` - clear a blocked issue's reason and append an `unblocked`
  event; humans only.
- `node src/composition/cli.ts issue relate <BLOCKED> <BLOCKING>
  [--as-agent | --actor <type> [--agent <name>]]` - add a blocking relation and
  print `added relation: <BLOCKING> blocks <BLOCKED>`. Either key may be in any
  project, including different projects; neither issue needs a claim, and a spec
  may sit on either side. Adding an existing edge changes nothing and prints the
  same line. `git` and `system` are rejected with `forbidden_transition`; a
  self-relation is `validation` and an unknown key is `not_found`. The default
  actor is human; `--as-agent` records the agent behind
  `CURVED_AGENT_TOKEN` and its name in the `relation` event body, and cannot be
  combined with `--actor`/`--agent`. `--json` prints the blocked issue.
- `node src/composition/cli.ts issue unrelate <BLOCKED> <BLOCKING>
  [--as-agent | --actor <type> [--agent <name>]]` - remove a blocking relation
  and print `removed relation: <BLOCKING> blocks <BLOCKED>`. Removing an absent
  edge is a no-op with the same output. Actor flags, scope, and errors match
  `issue relate`; `--json` prints the blocked issue.
- `node src/composition/cli.ts feature add <PROJECT> <title...>
  [--description <text>] [--as-agent]` - add the next numbered feature in
  `planned` and print `created feature F<n> (<title>)`; each project numbers its
  own list. `--as-agent` records the agent behind `CURVED_AGENT_TOKEN` as the
  creator; without it the command runs as the human actor.
- `node src/composition/cli.ts feature list <PROJECT>
  [--status <planned|in_progress|done>]` - list a project's features in number
  order; each row is `F<n>`, status, and title. `--json` prints the feature
  array.
- `node src/composition/cli.ts feature move <PROJECT> <number> <status>` - move
  a feature along a legal edge (`planned` <-> `in_progress` <-> `done`) and
  print `moved F<n> to <status>`; humans only.
- `node src/composition/cli.ts agent add <name>` - create an agent; prints its
  `crv_` token once, and only the SHA-256 hash is stored.
- `node src/composition/cli.ts ready [PROJECT] [--human]` - list unblocked
  `todo` issues by priority then number, with the caller's busy keys (`-` or a
  comma-separated list, one per project where it holds an active issue);
  requires `CURVED_AGENT_TOKEN` unless `--human` is passed.
- `node src/composition/cli.ts claim [PROJECT]` - claim the next ready issue
  with `for update skip locked`, skipping projects where the agent already
  holds an active issue, so it can claim in another free project; requires
  `CURVED_AGENT_TOKEN`.
- `node src/composition/cli.ts review <KEY> <summary...>` - submit a claimed
  issue for review; requires `CURVED_AGENT_TOKEN`.
- `node src/composition/cli.ts release <KEY>` - return a claimed issue to
  `todo`; requires `CURVED_AGENT_TOKEN`.
- `node src/composition/cli.ts git-branch <KEY>` - print the branch name for an
  issue, the canonical key plus a slug of its title; `--json` prints
  `{ "key": ..., "branch": ... }`.
- `node src/composition/cli.ts help [<command>...]` - print the top-level usage,
  or help for one command path such as `help issue move`.

`--actor` accepts `agent`, `human`, `git`, or `system`; actor defaults and the
legal status edges are enforced by the application layer.
