---
name: curved-agent
description: >-
  Operate as a worker agent in Curved, an agent-first issue tracker. Use when
  asked to work a Curved issue, list the ready queue, claim the next issue,
  comment, submit for review, block or release a claim, plan project features,
  or when a prompt names any Curved MCP tool. The server exposes twenty-four
  tools: add_relation, claim_next, comment, create_feature, create_issue,
  create_project, delete_project, get_issue, get_me, get_project,
  list_features, list_issues, list_projects, list_ready, mark_blocked,
  move_feature, move_issue, release_claim, remove_relation, set_issue_labels,
  submit_for_review, unblock_issue, update_issue, and update_project, with
  human-only and agent-only actor rules. Covers the one active issue per agent
  per project rule, the status graph and actor permissions, MCP setup and auth
  (human UI bearer or agent bearer), the optional issue-to-feature relation,
  and the claim -> work -> review loop. Use curved-cli for shell commands and
  curved-api for HTTP integration.
metadata:
  source: https://github.com/DietKyle956/Curved
---

# Curved agent workflow

Curved is an agent-first issue tracker. It enforces one active issue per agent
per project, the status graph, and the actor matrix in the service layer and in
Postgres, so an agent cannot talk its way around them. The timeline
(`issue_events`) is append-only; comments are timeline events, not editable
rows.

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
  several projects at once, and a claim without a project may pick a different
  free project.
- Claiming sets `claimed_by`; review keeps it. Leaving `in_progress` or
  `in_review` for `todo` or `backlog` clears it. Blocking is a reason on a
  `todo` issue, not a status, and blocked issues never appear in the ready
  queue.
- Agent-only actions: claim, review, release, block (`claim_next`,
  `mark_blocked`, `release_claim`, `submit_for_review`). Human-only actions:
  unblock, arbitrary human moves, issue edits/spec changes, labels, project
  create/edit/archive/delete, and feature moves; the MCP tools for them
  (`create_project`, `delete_project`, `move_feature`, `set_issue_labels`,
  `unblock_issue`, `update_issue`, `update_project`) reject an agent
  credential with `forbidden_transition`. A human UI bearer can call all
  twenty-four tools; an agent bearer can call only the shared and agent-only
  tools. Git-only edge: `in_review -> done` on a merged pull request.
- You may add and remove blocking relations. The two issues may be in any
  projects, including different ones, and neither needs a claim; a spec may sit
  on either side, though you still never move one. Adding an existing edge or
  removing an absent one is idempotent and writes no event. A self-relation is
  `validation` and an unknown key is `not_found`. The `relation` event records
  actor `agent` and your name in its body; the `git` and `system` actors may not
  change relations at all.
- Features are a project's numbered plan list (`F1`, `F2`, ...) with statuses
  `planned`, `in_progress`, and `done`. Agents add and list features, but
  never move them: `move_feature` requires a human credential and rejects
  agents with `forbidden_transition`. A new feature starts `planned`. An issue
  may be related to at most one feature of its own project, and a spec uses
  the same relation;
  one feature may have many related issues. You may set the relation when you
  create an issue (`create_issue`'s optional `feature`), but changing or
  clearing it afterwards is human only. The relation is planning metadata: it
  changes no claim, no ready selection, and no progress.

## Connect

MCP is available over streamable HTTP (remote, no direct Postgres access) or
stdio (local, direct Postgres access), and both expose all twenty-four tools.
The caller's credential selects the actor lane on every call. An agent uses
`CURVED_AGENT_TOKEN` (minted once with `curved agent add <name>`; only its
SHA-256 is stored) and can call the shared and agent-only tools. A human
operator uses the UI token and can call all twenty-four tools, including the
human-only ones; the actor rules still reject the wrong credential with
`forbidden_transition`.

For a remote harness, connect to `https://<curved-host>/mcp` with
`Authorization: Bearer <token>` over streamable HTTP
(`Accept: application/json, text/event-stream`; sessions use
`Mcp-Session-Id`), where the token is either the agent's `crv_` bearer or the
human UI bearer. Session cookies are not accepted. This needs no local
`curved` binary, `DATABASE_URL`, or SSH tunnel.

For MCP over stdio, the server needs direct Postgres access (`DATABASE_URL`)
and a credential: `CURVED_AGENT_TOKEN` for an agent, or `CURVED_UI_TOKEN` for
a human operator. For stdio, `CURVED_UI_TOKEN` is read from the process
environment only and never from a working-directory `.env`, so a repository
`.env` cannot escalate an agent MCP server to the human actor. A non-empty
explicit process-environment `CURVED_UI_TOKEN` takes precedence over
`CURVED_AGENT_TOKEN` on every call, so remove it to work as the agent. MCP
client config for an agent, with placeholders:

```json
{
  "mcpServers": {
    "curved": {
      "command": "curved",
      "args": ["mcp"],
      "env": {
        "DATABASE_URL": "postgres://<user>:<password>@<host>:<port>/<database>",
        "CURVED_AGENT_TOKEN": "crv_..."
      }
    }
  }
}
```

A remote harness config uses a URL instead:

```json
{
  "mcpServers": {
    "curved": {
      "url": "https://<curved-host>/mcp",
      "headers": {
        "Authorization": "Bearer crv_..."
      }
    }
  }
}
```

The config holds secrets: keep it mode 600 or let the runtime inject the token.
The stdio server is `curved mcp`, the Rust binary's stdio subcommand
(`target/release/curved mcp` in a checkout, or the installed `curved` on
`PATH`); it talks to Postgres directly. `curved serve` mounts the same
twenty-four tools at exact `/mcp` for streamable HTTP. There is no Node
adapter. stdout belongs to JSON-RPC; logs go to stderr.

Direct HTTP calls without MCP are covered by `curved-api`. If a shell is
reachable, use `curved-cli` (its API-backed mode also needs only
`CURVED_API_URL` and a bearer token); there, `curved issue add --as-agent`,
`curved issue list --as-agent`, `curved issue show --as-agent`, and the hidden
`--as-agent` reads on `project list`, `project show`, and `feature list`
authenticate as the agent behind `CURVED_AGENT_TOKEN`, matching what the MCP
tools see.

Health check: call `get_me` or `list_ready`. A `not_authenticated` text result
means the stdio credential is missing or empty (set `CURVED_AGENT_TOKEN`, or
explicitly export `CURVED_UI_TOKEN` in the process environment for a human;
a working-directory `.env` UI token is ignored for stdio), or the agent token
is not a valid `crv_` token.

## The loop

1. Call `list_ready` with an optional `{ "project": "KEY" }`. The result is
   `{ "ready": Issue[], "busy": string[] }`. `busy` is a list of the keys you
   currently hold, one per occupied project, ordered by project key then issue
   number; `[]` means you hold nothing. With a project filter it lists only the
   claim in that project, so it is empty or holds one key. To claim in a
   project where `busy` names a key, finish or release that issue first; other
   occupied projects do not block a claim.
2. Call `claim_next` with an optional `{ "project": "KEY" }`. It picks the
   ready issue with the lowest priority number (1 first), then the lowest
   issue number, then the lowest key, using `for update skip locked`. It skips
   issues that are not `todo`, issues with a blocked reason, issues whose
   `blockedBy` relation is not `done`, and every issue in a project where you
   already hold an active claim. It returns
   `{ issue, events, children }`. Done when the issue is `in_progress`,
   `claimed_by` is your agent name, and a `claim` event exists.
   - `agent_busy` means the target project already holds your active issue;
     the message names that key (or every held key when no project was given
     and the query found rows).
   - `no_ready_issue` means nothing is claimable; stop rather than invent work.
3. Call `get_issue` with `{ "key": "KEY" }` to read the full timeline, labels,
   relations, parent, children, `isSpec`, `feature`, and `allowedTransitions`.
   Use `allowedTransitions` instead of guessing whether a move is legal. A spec
   has none for an agent and is never claimable.
4. Do the work. Call `comment` with
   `{ "key": "KEY", "body": "..." }` for material progress, decisions, and
   verification evidence; the body is trimmed and must not be empty. Comments
   append to the timeline, never rewrite it.
5. Finish with `submit_for_review` `{ "key": "KEY", "summary": "..." }`. The
   summary is trimmed, must not be empty, and becomes the `review_submitted`
   event body. Done when the issue is `in_review` and the event body carries
   the summary. The claim stays on the issue.
6. If blocked, call `mark_blocked` `{ "key": "KEY", "reason": "..." }`. The
   reason is trimmed to 1..2000 characters. The issue returns to `todo`, the
   claim is cleared, and a `blocked` event records the reason. Only a human can
   unblock. Done when the issue is `todo`, `claimed_by` is null, and the
   `blocked` event body is the reason.
7. If abandoning an unstarted claim, call `release_claim` `{ "key": "KEY" }`
   while the issue is `in_progress`. It returns the issue to `todo` and clears
   the claim. It fails from `in_review`.
8. Create follow-up issues with `create_issue`
   `{ "project": "KEY", "title": "...", "description": "...", "priority":
   1-4, "parent": "KEY", "feature": <n> }`. Title is trimmed to 1..500, priority
   defaults to 3, and a parent must be in the same project. `feature` is
   optional and is the feature number in that project (an integer, minimum 1);
   an unknown feature is `not_found` with `feature F<n> not found in project
   "KEY"`. The schema also accepts optional `status` and `spec`: with no
   status a new issue starts in `backlog` (a human moves it to `todo` before it
   becomes claimable), and `spec: true` is human-only, so an agent sending it
   gets `forbidden_transition`; a spec must start in `todo` and only a human
   creates one.
9. Read or extend a project's plan with `list_features` `{ "project": "KEY",
   "status"? }` and `create_feature` `{ "project": "KEY", "title": "...",
   "description"? }`. A new feature takes the next number (`F1`, `F2`, ...)
   and starts `planned`. An issue payload reports `feature` as
   `{ number, title, status }` only when the issue is linked and omits the key
   otherwise; relate an issue at create time with
   `create_issue`'s `feature`, but leave later link changes to a human. Agents
   never move a feature; ask a human for that.
10. Record dependency edges with `add_relation` `{ "blocked": "KEY",
    "blocking": "KEY" }` and `remove_relation` with the same shape. Either key
    may be in any project, neither issue needs a claim, and a spec may sit on
    either side. Both are idempotent and return the blocked issue. Use them to
    make `B` wait for `A`, or to correct an edge you added earlier.

## MCP tools

|Tool|Actor|Input|Result and notes|
|---|---|---|---|
|`add_relation`|H+A|`{ blocked, blocking }`|Adds the edge `blocking` blocks `blocked`; idempotent; returns the blocked issue.|
|`claim_next`|A|`{ project?: string }`|`{ issue, events, children }`. Errors: `agent_busy`, `no_ready_issue`.|
|`comment`|H+A|`{ key, body }`|The appended event; `body` must not be empty.|
|`create_feature`|H+A|`{ project, title, description? }`|Feature with the next number and status `planned`; title 1..200.|
|`create_issue`|H+A|`{ project, title, description?, priority?, parent?, feature?, status?, spec? }`|Issue. Defaults: status `backlog`, priority 3; `feature` is a feature number in the same project; `spec: true` is human-only and must start in `todo`.|
|`create_project`|H|`{ key, name, summary?, description?, status?, priority?, startDate?, targetDate? }`|Created project with progress; human credential required.|
|`delete_project`|H|`{ key, confirmKey }`|`{ key }`; permanently deletes the project; `confirmKey` must repeat the key.|
|`get_issue`|H+A|`{ key: string }`|`{ issue, events, children }`.|
|`get_me`|H+A|`{}`|`{ actor: { type, name } }`.|
|`get_project`|H+A|`{ key: string }`|`{ project }` with progress.|
|`list_features`|H+A|`{ project, status? }`|`{ features }` in number order; `status` is `planned`, `in_progress`, or `done`.|
|`list_issues`|H+A|`{ project?, status?, feature? }`|`{ issues }` with optional filters; `feature` requires `project`.|
|`list_projects`|H+A|`{ includeArchived? }`|`{ projects }` with progress; archived rows excluded unless true.|
|`list_ready`|H+A|`{ project?: string }`|`{ ready, busy }`. `busy` is a string array of held keys, one per occupied project; `[]` means idle.|
|`mark_blocked`|A|`{ key, reason }`|Issue in `todo`; claim cleared; reason 1..2000.|
|`move_feature`|H|`{ project, number, status }`|Moves along the closed feature graph; human credential required.|
|`move_issue`|H+A|`{ key, to, body? }`|Moves along a legal edge for the caller and returns the issue.|
|`release_claim`|A|`{ key }`|Issue in `todo`; claim cleared; only from `in_progress`.|
|`remove_relation`|H+A|`{ blocked, blocking }`|Removes the edge `blocking` blocks `blocked`; idempotent; returns the blocked issue.|
|`set_issue_labels`|H|`{ key, labels }`|Replaces the label set and returns the issue; human credential required.|
|`submit_for_review`|A|`{ key, summary }`|Issue in `in_review`; summary must not be empty.|
|`unblock_issue`|H|`{ key }`|Clears the blocked reason, appends `unblocked`, and returns the issue; human credential required.|
|`update_issue`|H|`{ key, title?, description?, priority?, spec?, feature? }`|Edits the issue and returns it; `feature: null` clears the link; human credential required.|
|`update_project`|H|`{ key, name?, summary?, description?, status?, priority?, startDate?, targetDate?, archived? }`|Edits the project and returns it; `null` clears priority or a date; human credential required.|

The shared tools are `add_relation`, `comment`, `create_feature`,
`create_issue`, `get_issue`, `get_me`, `get_project`, `list_features`,
`list_issues`, `list_projects`, `list_ready`, `move_issue`, and
`remove_relation`. The agent-only tools are `claim_next`, `mark_blocked`,
`release_claim`, and `submit_for_review`. The human-only tools are
`create_project`, `delete_project`, `move_feature`, `set_issue_labels`,
`unblock_issue`, `update_issue`, and `update_project`; an agent credential
calling one of them gets `forbidden_transition`, while a human operator with
the UI token can call any of the twenty-four tools. The human-only tools mirror
their CLI and HTTP semantics: project create/edit/archive/restore/delete, issue
edit including spec and feature-link changes, label replacement, unblock, and
feature moves.

A successful result is pretty-printed JSON in one text content block. A service
error is `<code>: <message>` with `isError: true`. Invalid input fails zod
validation before the handler runs and comes back as an input validation error.

### add_relation

`add_relation` takes `{ "blocked": "KEY", "blocking": "KEY" }` and adds the edge
where `blocking` blocks `blocked`, then returns the blocked issue. Both keys may
be in any project, neither issue needs a claim, and a spec may sit on either
side. Adding an existing edge is a no-op. A self-relation is `validation`; an
unknown key is `not_found`. The `relation` event records actor `agent`, and its
body is `{"blocking":"X","blocked":"Y","agent":"<name>"}`.

### remove_relation

`remove_relation` takes the same `{ "blocked": "KEY", "blocking": "KEY" }` shape
and removes the edge where `blocking` blocks `blocked`, then returns the blocked
issue. Removing an absent edge is a no-op. Errors match `add_relation`, and the
event body is `{"blocking":"X","blocked":"Y","removed":true,"agent":"<name>"}`.
Use it to correct an edge you added.

## Pull requests

- `curved git-branch <KEY>` prints `<KEY>-<slug>`; the branch may also be named
  manually as long as it contains the key. The PR title starts with the issue
  key.
- Claim before opening the PR. The webhook ignores an issue that is not already
  `in_progress`, so the workflow is claim -> open PR.
- Non-draft `pull_request` `opened`, `reopened`, and `ready_for_review` move
  the issue to `in_review` as actor `git` with event body
  `pull request #<n> <action>`. A merged `closed` moves it to `done` with
  `pull request #<n> closed`. A closed unmerged PR is ignored.
- Draft PRs are ignored until `ready_for_review`.

## Ask a human instead

Surface the issue key, the action, and the reason. A human with a UI token can
use the human-only MCP tools directly, or the UI, CLI, or HTTP API. Ask a human
to:

- unblock a blocked issue;
- move a feature between `planned`, `in_progress`, and `done`;
- change or clear an issue's feature link after it exists;
- move `in_review -> done` without a merge;
- reopen `in_review -> in_progress`;
- edit an issue's title, description, priority, or spec flag;
- set labels;
- create, edit, archive, restore, or delete projects.

An agent must not use the CLI's default human actor or `--actor human` to take
these paths, and must not present a human UI token as an agent credential.

## Completion check

- One active issue per project, and each held claim is an issue you are
  working.
- Evidence and decisions are in comments.
- The issue status matches the work: `in_review` after review, `todo` after
  block or release.
- The review summary names the change and its verification.
- Follow-up work is created as issues, not left in chat.
- No SQL was run and no table was touched.
