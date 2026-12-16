---
name: curved-agent
description: >-
  Operate as a worker agent in Curved, an agent-first issue tracker. Use when
  asked to work a Curved issue, list the ready queue, claim the next issue,
  comment, submit for review, block or release a claim, add or list project
  features, or when a prompt names the Curved MCP tools (list_ready, claim_next,
  get_issue, create_issue, create_feature, list_features, add_relation,
  remove_relation, comment, submit_for_review, mark_blocked, release_claim).
  Covers the one active issue per agent per project rule, the status graph and
  actor permissions, MCP setup, the optional issue-to-feature relation on
  create_issue, and the claim -> work -> review loop. Use
  curved-cli for shell commands and curved-api for HTTP integration.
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
- Agent-only actions: claim, review, release, block. Human-only actions:
  unblock, arbitrary moves, issue edits, labels, project create/edit/archive,
  and project delete. Git-only edge: `in_review -> done` on a merged pull
  request.
- You may add and remove blocking relations. The two issues may be in any
  projects, including different ones, and neither needs a claim; a spec may sit
  on either side, though you still never move one. Adding an existing edge or
  removing an absent one is idempotent and writes no event. A self-relation is
  `validation` and an unknown key is `not_found`. The `relation` event records
  actor `agent` and your name in its body; the `git` and `system` actors may not
  change relations at all.
- Features are a project's numbered plan list (`F1`, `F2`, ...) with statuses
  `planned`, `in_progress`, and `done`. Agents add and list features, but
  never move them: every feature move is human-only and there is no
  `move_feature` tool. A new feature starts `planned`. An issue may be related
  to at most one feature of its own project, and a spec uses the same relation;
  one feature may have many related issues. You may set the relation when you
  create an issue (`create_issue`'s optional `feature`), but changing or
  clearing it afterwards is human only. The relation is planning metadata: it
  changes no claim, no ready selection, and no progress.

## Connect

MCP is available over streamable HTTP (remote, no direct Postgres access) or
stdio (local, direct Postgres access). Both authenticate as the agent behind
`CURVED_AGENT_TOKEN`; the token is minted once with `curved agent add <name>`
and only its SHA-256 is stored.

For a remote harness, connect to `https://<curved-host>/mcp` with
`Authorization: Bearer <CURVED_AGENT_TOKEN>` over streamable HTTP
(`Accept: application/json, text/event-stream`; sessions use
`Mcp-Session-Id`). This needs no local `curved` binary, `DATABASE_URL`, or SSH
tunnel. UI tokens are rejected on `/mcp`; only an agent bearer is accepted.

For MCP over stdio, the server needs direct Postgres access (`DATABASE_URL`)
and `CURVED_AGENT_TOKEN`. MCP client config, with placeholders:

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
`PATH`); it talks to Postgres directly. `curved serve` mounts the same twelve
tools at exact `/mcp` for streamable HTTP. There is no Node adapter. stdout
belongs to JSON-RPC; logs go to stderr.

Direct HTTP calls without MCP are covered by `curved-api`. If a shell is
reachable, use `curved-cli` (its API-backed mode also needs only
`CURVED_API_URL` and a bearer token); there, `curved issue add --as-agent`,
`curved issue list --as-agent`, and `curved issue show --as-agent` attribute
the create to actor `agent` and make caller-relative data such as
`allowedTransitions` agent-relative, matching what the MCP tools see.

Health check: call `list_ready`. A `not_authenticated` text result means
`CURVED_AGENT_TOKEN` is missing, empty, or not a `crv_` agent token.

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
   "KEY"`. MCP cannot set status or the spec flag, so a new issue starts in
   `backlog`; a human moves it to `todo` before it becomes claimable, and only
   a human creates a spec.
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

|Tool|Input|Result and notes|
|---|---|---|
|`list_ready`|`{ project?: string }`|`{ ready, busy }`. `busy` is a string array of held keys, one per occupied project; `[]` means idle.|
|`claim_next`|`{ project?: string }`|`{ issue, events, children }`. Errors: `agent_busy`, `no_ready_issue`.|
|`get_issue`|`{ key: string }`|`{ issue, events, children }`.|
|`create_issue`|`{ project, title, description?, priority?, parent?, feature? }`|Issue. Defaults: status `backlog`, priority 3; `feature` is a feature number in the same project; no spec field, so agents cannot create a spec.|
|`create_feature`|`{ project, title, description? }`|Feature with the next number and status `planned`; title 1..200.|
|`add_relation`|`{ blocked, blocking }`|Adds the edge `blocking` blocks `blocked`; idempotent; returns the blocked issue.|
|`remove_relation`|`{ blocked, blocking }`|Removes the edge `blocking` blocks `blocked`; idempotent; returns the blocked issue.|
|`list_features`|`{ project, status? }`|`{ features }` in number order; `status` is `planned`, `in_progress`, or `done`.|
|`comment`|`{ key, body }`|The appended event; `body` must not be empty.|
|`submit_for_review`|`{ key, summary }`|Issue in `in_review`; summary must not be empty.|
|`mark_blocked`|`{ key, reason }`|Issue in `todo`; claim cleared; reason 1..2000.|
|`release_claim`|`{ key }`|Issue in `todo`; claim cleared; only from `in_progress`.|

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

Surface the issue key, the action, and the reason. Ask a human to:

- unblock a blocked issue;
- move a feature between `planned`, `in_progress`, and `done`;
- change or clear an issue's feature link after it exists;
- move `in_review -> done` without a merge;
- reopen `in_review -> in_progress`;
- edit an issue's title, description, or priority;
- set labels;
- create, edit, archive, or restore projects.

An agent must not use the CLI's default human actor or `--actor human` to take
these paths.

## Completion check

- One active issue per project, and each held claim is an issue you are
  working.
- Evidence and decisions are in comments.
- The issue status matches the work: `in_review` after review, `todo` after
  block or release.
- The review summary names the change and its verification.
- Follow-up work is created as issues, not left in chat.
- No SQL was run and no table was touched.
