# Workflow

## Statuses

Legal moves are the edges of one graph: `backlog` -> `todo`; `todo` <-> `backlog`
and `todo` <-> `in_progress`; `in_progress` <-> `todo`
and `in_progress` <-> `in_review`; `in_review` <-> `in_progress` and `in_review` ->
`done`; `done` -> `todo`. A separate actor matrix gates which of those edges each
actor type may take: `human` may take any legal edge; `agent` may claim an unclaimed
`todo` issue by moving it to `in_progress` with a named agent, and after that may
only take `in_progress` -> `in_review` or `in_progress` -> `todo` on an issue it
owns; `git` may take `in_progress` -> `in_review` and `in_review` -> `done`. The
claim column is set when an agent claims an issue into `in_progress`, kept for
`in_review` and `done`, and cleared when the issue moves to `todo` or `backlog`.
Every issue payload carries `allowedTransitions`: the successors the requesting
actor may take right now.

## Specs

A spec is a planning container for a group of child issues, marked by the human
owner (`issues.is_spec`). It uses a closed three-status graph:
`todo -> in_progress`, `in_progress -> todo` and `in_progress -> done`, and
`done -> todo`. Backlog and In Review are closed to a spec for every actor, and
agents and the `git` actor cannot move, review, or claim a spec at all.

Creation (`spec: true` / `--spec`) is human-only and starts in `todo`; any other
explicit status is a validation error. Marking an existing issue is human-only:
from `todo`, `in_progress`, or `done` the status is kept, from `backlog` it
normalizes to `todo` in the same transaction, and from `in_review` the request
is rejected. Marking a Done issue keeps it Done; any child that is not Done can
still be worked on, but it cannot be reopened until the spec is unmarked. Unmarking is reversible and leaves the status alone. Both mark and
unmark append a `spec` event; the backlog normalization appends its own `status`
event after it.

A spec can enter Done only when every direct child is `done` (zero children is
allowed). A Done spec rejects a new child, and a child of a Done spec cannot be
reopened to `todo`. Specs are absent from `list_ready`/`claim_next`, from
project `progress`/`byStatus`, and from the board's status counts, though a spec
card still renders in its real column. The GitHub webhook acknowledges a spec
pull request with `200` and records nothing.

## Features

A feature is an entry in a project's numbered plan: `F1`, `F2`, ... with numbers
allocated per project at creation. Features sit beside the issue workflow, not
inside it: they carry no claim, never appear in `ready` or on the board, and do
not contribute to project progress. An issue may be related to at most one
feature of its own project, and a spec uses the same relation; one feature may
have many related issues. The link is planning metadata, set on create by any
actor that may create the issue and changed or cleared later only by a human,
and it changes nothing else. A feature's statuses are `planned`, `in_progress`,
and `done`, with one closed graph: `planned -> in_progress`,
`in_progress -> planned | done`, and `done -> in_progress`.

Humans and agents may both create a feature (an agent uses `create_feature` or
`feature add --as-agent`); `git` and `system` may not. Only a human may move one.
Moves are available from the UI, `curved feature move`, and
`PATCH /api/projects/:key/features/:number`; there is no MCP move tool. Deleting
a project removes its features with it. Inserts and status updates publish the
existing `issues_changed` tick for the project, so open clients refresh their
feature list without polling.

## Blocking relations

A blocking relation is a directed edge: when `A` blocks `B`, `B` cannot enter
the ready queue or be claimed until `A` is `done`. Humans and agents may add and
remove one; `git` and `system` are rejected with `forbidden_transition`. Scope is
any two existing issues in any project, including between different projects,
and neither issue needs to be claimed. A spec may sit on either side of an edge;
agents still never move a spec. Adding an existing edge or removing an absent one
is idempotent and writes no event, a self-relation is `validation`, and an
unknown key is `not_found`.

Each change appends a `relation` event with the real actor type and a body of
`{"blocking":"X","blocked":"Y"}`, plus `"removed":true` on a removal. When an
agent makes the change the body also carries `"agent":"<name>"`. Human bodies are
unchanged. `ready` and `claim` exclude an issue while any blocker is not `done`.

## Agents and claims

Agent identities live in an `agents` table. `agent add <name>` mints a `crv_`
token, prints it once, and stores only its SHA-256 hash. Agent commands
authenticate with `CURVED_AGENT_TOKEN` and fail with `not_authenticated` when it
is absent or invalid. `ready` lists unblocked `todo` issues in non-archived
projects ordered by priority then number, together with the caller's busy keys,
one per project where it holds an active issue. `claim` takes one issue with
`for update skip locked`, skipping projects where the agent already holds an
active issue, and writes a `claim` event; `review` writes `review_submitted`;
`release` returns the issue to `todo`. The partial unique index
`issues_one_active_claim_per_agent_project` fences one active issue
(`in_progress` or `in_review`) per agent per project: an agent may hold one in
each of several projects, and the service maps a second claim in the same
project to `agent_busy`. Another agent's claimed issue
is off limits for transitions and comments.

## Blocking

Blocking is a reason plus `todo`, not a sixth status. The owning agent blocks a
claimed issue with a reason of 1 to 2000 characters; blocking returns the issue
to `todo`, clears the claim, stores the reason in `blocked_reason`, and appends a
`blocked` event to the timeline. Only a human may unblock: that clears the reason
and appends an `unblocked` event, leaving status and claim untouched. A blocked
issue is absent from `ready` and cannot be claimed until it is unblocked.
