---
name: curved-api
description: >-
  Call the Curved HTTP API from an agent or integration. Use when a prompt
  mentions Curved endpoints, curl, an agent crv_ bearer token, GET /api/ready,
  POST /api/claims/next, issue transitions, project features, comments, SSE
  /api/events, or the { error: { code, message } } response shape. Covers
  authentication, the tracker routes and payloads, human-only routes, HTTP
  status mapping, and live updates. For MCP use curved-agent; for shell use
  curved-cli.
metadata:
  source: https://github.com/DietKyle956/Curved
---

# Curved HTTP API

The HTTP API serves the SPA, the API, and the SSE stream from one process. It is
the remote option when neither MCP nor the CLI can reach Postgres. There is no
CORS: browser clients run on the same origin.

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
  several projects at once, and `POST /api/claims/next` without a project may
  pick a different free project.
- Features are a project's numbered plan (`F1`, `F2`, ...) with statuses
  `planned`, `in_progress`, and `done`. Legal edges: `planned -> in_progress`,
  `in_progress -> planned | done`, and `done -> in_progress`. Any authenticated
  actor may create and list features; only a human may move one. An issue may
  be related to at most one feature of its own project, and a spec uses the same
  relation; one feature may have many related issues. Any actor that may create
  an issue may set the relation on `POST /api/issues`; changing or clearing it
  later (`PATCH /api/issues/:key`) is human only. The relation is planning
  metadata: it changes no claim, no ready selection, and no progress, and
  deleting a project removes its features.
- Claiming sets `claimed_by`; review keeps it. Leaving `in_progress` or
  `in_review` for `todo` or `backlog` clears it. Blocking is a reason on a
  `todo` issue, not a status, and blocked issues never appear in the ready
  queue.
- Agent-only actions: claim, review, release, block. Human-only actions:
  unblock, arbitrary moves, issue edits, labels, project create/edit/archive,
  and project delete. Git-only edge: `in_review -> done` on a merged pull
  request.
- Humans and agents may add and remove blocking relations between any two
  existing issues in any project, including different projects. Neither issue
  needs a claim, and a spec may sit on either side, though agents never move
  one. Adding an existing edge or removing an absent one is idempotent and
  writes no event; a self-relation is `validation` and an unknown key is
  `not_found`. The `relation` event records the real `actorType`, and an
  agent's body adds `"agent": "<name>"` to the human body.

## Connect

- `CURVED_BASE_URL` is the operator's base URL without a trailing slash, for
  example `https://<your-curved-host>`. `CURVED_AGENT_TOKEN` is a `crv_` token
  minted with `curved agent add <name>`.
- Send `Authorization: Bearer <token>`. The UI token authenticates a human;
  any other bearer is looked up as an agent token; an invalid bearer is `401`
  even when a valid session cookie is also present. The MCP streamable HTTP
  endpoint at `/mcp` accepts the same two bearer lanes (human UI token or agent
  `crv_` token) on `POST`, `GET`, and `DELETE`, never the session cookie; an
  agent bearer can call the shared and agent-only tools, while human-only tools
  reject it with `403 forbidden_transition`.
- Mutating requests with a body must send `Content-Type: application/json`. An
  empty body reads as `{}`.
- `GET /api/me` returns
  `{ "actor": { "type": "human" | "agent", "name": string | null } }`.

## Work loop over HTTP

All examples use:

```sh
export CURVED_BASE_URL='https://<your-curved-host>'
export CURVED_AGENT_TOKEN='crv_...'
AUTH="Authorization: Bearer $CURVED_AGENT_TOKEN"
```

1. Ready:

   ```sh
   curl -sS "$CURVED_BASE_URL/api/ready" -H "$AUTH"
   ```

   Optional `?project=KEY`. Returns `{ ready, busy }` with the same selection
   rules as `curved-agent`; `busy` is a string array of held keys, one per
   occupied project, empty when idle or when the reader is human, and
   script-friendly: `jq -e '.busy | length == 0'`.

2. Claim:

   ```sh
   curl -sS -X POST "$CURVED_BASE_URL/api/claims/next" \
     -H "$AUTH" -H 'Content-Type: application/json' -d '{}'
   ```

   Optional `?project=KEY`. Returns `201 { issue }`. Errors:
   `409 agent_busy` when that project already holds your active issue (the
   message names the key), `409 no_ready_issue`. Without a project the claim
   may pick any project you do not already hold.

3. Read:

   ```sh
   curl -sS "$CURVED_BASE_URL/api/issues/KEY" -H "$AUTH"
   ```

   Returns `{ issue, events, children }`; `issue.feature` is
   `{ number, title, status }` when the issue is linked, and the key is
   absent when it is not.

4. Comment:

   ```sh
   curl -sS -X POST "$CURVED_BASE_URL/api/issues/KEY/comments" \
     -H "$AUTH" -H 'Content-Type: application/json' \
     -d '{"body":"Implemented and tested."}'
   ```

   Returns `201 { event }`.

5. Review:

   ```sh
   curl -sS -X POST "$CURVED_BASE_URL/api/issues/KEY/transition" \
     -H "$AUTH" -H 'Content-Type: application/json' \
     -d '{"to":"in_review","body":"Summary of the change and its verification."}'
   ```

   Returns `{ issue }`. This records a `status` event. MCP
   `submit_for_review` records a `review_submitted` event instead, so the two
   transports differ only in event kind.

6. Block:

   ```sh
   curl -sS -X POST "$CURVED_BASE_URL/api/issues/KEY/block" \
     -H "$AUTH" -H 'Content-Type: application/json' \
     -d '{"reason":"Waiting for the staging credentials."}'
   ```

   Agent only. Reason 1..2000. The issue returns to `todo` and the claim
   clears.

7. Release:

   ```sh
   curl -sS -X POST "$CURVED_BASE_URL/api/issues/KEY/release" \
     -H "$AUTH" -H 'Content-Type: application/json' -d '{}'
   ```

   Agent only, from `in_progress`. Returns `{ issue }`.

8. Create:

   ```sh
   curl -sS -X POST "$CURVED_BASE_URL/api/issues" \
     -H "$AUTH" -H 'Content-Type: application/json' \
     -d '{"project":"KEY","title":"Follow-up","priority":2,"feature":3}'
   ```

   Returns `201 { issue }`. Defaults: status `backlog`, priority 3, no parent.
   A parent must be in the same project. `spec: true` is human-only, forces
   `todo`, and rejects any other explicit status. `feature` is optional and is
   the numeric feature number in the same project; an unknown one is
   `404 not_found` with `feature F<n> not found in project "KEY"`, and a bad
   value is `400 validation feature number must be a positive integer, got
   "<raw>"`. Only a human changes the link later, with
   `PATCH /api/issues/KEY` and `{"feature": 4}` or `{"feature": null}` to
   clear it, after which the returned issue omits the `feature` key; the change
   appends one `feature` event whose body is `linked to F4` or `unlinked`.

9. Plan features (any authenticated actor may create and list):

   ```sh
   curl -sS "$CURVED_BASE_URL/api/projects/KEY/features" -H "$AUTH"
   curl -sS -X POST "$CURVED_BASE_URL/api/projects/KEY/features" \
     -H "$AUTH" -H 'Content-Type: application/json' \
     -d '{"title":"Named workspaces","description":"One workspace per repo."}'
   ```

   List optionally filters with `?status=planned|in_progress|done` and returns
   `{ features }`; create returns `201 { feature }` numbered `F<n>`.
   `title` is 1..200 characters; `description` is up to 20,000.
   Moving is human-only, so an agent stops here and asks a human:

   ```sh
   curl -sS -X PATCH "$CURVED_BASE_URL/api/projects/KEY/features/1" \
     -H "$AUTH" -H 'Content-Type: application/json' -d '{"status":"in_progress"}'
   ```

   Returns `{ feature }`. An agent move is `403 forbidden_transition`; an edge
   outside the graph is `409 illegal_transition`.
   List the issues related to one feature with
   `GET /api/issues?project=KEY&feature=1` (the number is read as base 10);
   `feature` without `project` is `400 validation feature filter requires
   project`, a non-number is
   `400 validation feature number must be a positive integer, got "<raw>"`, and
   an unknown feature is `404 not_found`.

## Route table

|Method and path|Actor|Body and result|
|---|---|---|
|`GET /api/me`|human or agent|`{ actor }`|
|`POST /api/session`|none|`{ token }` carrying the UI token sets the session cookie -> `{ actor }`|
|`DELETE /api/session`|human or agent|`204`; deletes the session row and clears the cookie|
|`GET /api/passkeys/available`|none|`{ available, otherDomain }`; `cache-control: no-store`|
|`GET /api/passkeys`|human|`{ passkeys }`, each with `rpId` and `usable`|
|`POST /api/passkeys/options`|human|registration options|
|`POST /api/passkeys`|human|`201 { passkey }`|
|`DELETE /api/passkeys/:id`|human|`204`|
|`POST /api/session/passkey/options`|none|login options|
|`POST /api/session/passkey`|none|`{ actor }` plus the session cookie|
|`GET /api/projects`|human or agent|`{ projects }` with progress; `?includeArchived=true` adds archived rows|
|`POST /api/projects`|human|`{ key, name, summary?, description?, status?, priority?, startDate?, targetDate? }` -> `201 { project }`|
|`GET /api/projects/:key`|human or agent|`{ project }` with progress|
|`PATCH /api/projects/:key`|human|`{ name?, summary?, description?, status?, priority?, startDate?, targetDate?, archived? }` -> `{ project }`; `null` clears priority or a date; `key` is rejected|
|`DELETE /api/projects/:key`|human|`{ confirmKey }` must repeat the key -> `204`; deletes the project with its issues, events, labels, relations, and features; no restore|
|`GET /api/projects/:key/features`|human or agent|`{ features }` in number order; `?status=planned\|in_progress\|done`|
|`POST /api/projects/:key/features`|human or agent|`{ title, description? }` -> `201 { feature }`|
|`PATCH /api/projects/:key/features/:number`|human|`{ status }` -> `{ feature }`; only along the closed graph|
|`GET /api/issues`|human or agent|`{ issues }`; filters `?project=`, `?status=`, and `?feature=` (which requires `?project=`)|
|`POST /api/issues`|human or agent|`{ project, title, description?, priority?, status?, parent?, spec?, feature? }` -> `201 { issue }`; `spec: true` is human-only and forces `todo`|
|`GET /api/issues/:key`|human or agent|`{ issue, events, children }`|
|`PATCH /api/issues/:key`|human|`{ title?, description?, priority?, spec?, feature? }` -> `{ issue }`; `feature: null` clears the link and the issue then omits the key, a changed link appends a `feature` event, and `project` is rejected|
|`POST /api/issues/:key/transition`|human or agent|`{ to, body? }` -> `{ issue }`|
|`POST /api/issues/:key/comments`|human or agent|`{ body }` -> `201 { event }`|
|`POST /api/issues/:key/block`|agent|`{ reason }` -> `{ issue }`|
|`POST /api/issues/:key/unblock`|human|`{}` -> `{ issue }`|
|`POST /api/issues/:key/release`|agent|`{}` -> `{ issue }`|
|`POST /api/issues/:key/labels`|human|`{ labels }` replaces the set -> `{ issue }`|
|`POST /api/issues/:key/relations`|human or agent|`{ blocking }`; `:key` is the blocked issue -> `{ issue }`; idempotent|
|`DELETE /api/issues/:key/relations/:blocking`|human or agent|`{ issue }`; idempotent|
|`GET /api/ready`|human or agent|`{ ready, busy }` with `busy` a string array; `?project=`|
|`POST /api/claims/next`|agent|`201 { issue }`; `?project=`|
|`GET /api/events`|session cookie only|`text/event-stream`|
|`POST /webhooks/github`|git|outside `/api`; the `x-hub-signature-256` HMAC of the raw body is required; `{"ok":true}` when an issue moved, `{"ok":true,"ignored":true}` otherwise|

The session and passkey routes exist for human sign-in and are never needed
with a `crv_` bearer. Only `GET /api/passkeys/available` and the
`POST /api/session/passkey*` pair are unauthenticated; every other passkey
route accepts the UI bearer or the session cookie.

## Payloads

- Issue fields: `id`, `key`, `projectId`, `projectKey`, `number`, `title`,
  `description`, `status`, `isSpec`, `allowedTransitions`, `priority`, `parentId`,
  `parentKey`, `blockedReason`, `claimedBy`, `labels`, `relations` with
  `blocks` and `blockedBy`, `feature` with `{ number, title, status }` when the
  issue is linked (the key is absent otherwise), `createdAt`, `updatedAt`.
  `allowedTransitions` is computed for the caller; use it.
- Event fields: `id`, `issueId`, `kind`, `actorType`, `fromStatus`, `toStatus`,
  `body`, `createdAt`. Kinds: `created`, `status`, `comment`, `claim`,
  `release`, `review_submitted`, `blocked`, `unblocked`, `labels`, `relation`,
  `spec`, `feature`. A `feature` event is written by a human link change; its
  body is `linked to F<n>` or `unlinked`.
- Project fields: `id`, `key`, `name`, `summary`, `description`, `status`,
  `priority`, `startDate`, `targetDate`, `archivedAt`, `nextNumber`,
  `createdAt`, `updatedAt`, plus `progress` `{ total, done, byStatus }`.
- Feature fields: `id`, `projectId`, `projectKey`, `number`, `title`,
  `description`, `status` (`planned` | `in_progress` | `done`),
  `allowedTransitions`, `createdAt`, `updatedAt`.
- Ready queue: `{ ready: Issue[], busy: string[] }`. `busy` holds one key per
  occupied project, ordered by project key then issue number; with `?project=`
  it holds at most that project's key, and `[]` means idle.

## Errors

The body is `{ "error": { "code": "...", "message": "..." } }`.

|HTTP|Code|
|---|---|
|400|`validation`|
|401|`not_authenticated`|
|403|`forbidden_transition`|
|404|`not_found`|
|409|`illegal_transition`, `agent_busy`, `no_ready_issue`, `duplicate`|
|503|`webhook_not_configured`|
|500|`internal`|

## Live updates (SSE)

- `GET /api/events` authenticates by the `curved_session` cookie only, because
  `EventSource` cannot set headers. A bearer-only request is `401`.
- Events: `ready` on connect; `issues_changed` with the numeric project id as
  `data`; `ping` every 25 seconds. Reconnect after 1 second.
- Filter `issues_changed` by project id. There is no CORS.

## Ask a human instead

Ask a human to use the routes that reject agents: `PATCH` on a project or
issue, feature moves, `DELETE` on a project, labels, unblock, a change or clear
of an issue's feature link, and any transition outside the agent matrix. Surface
the issue key, the action, and the reason.

## Completion check

- The bearer is set and the correct token lane is used.
- Mutating requests send `Content-Type: application/json`.
- The next status comes from `allowedTransitions`, not a guess.
- Errors are read from `{ error: { code, message } }`, not from a bare status.
