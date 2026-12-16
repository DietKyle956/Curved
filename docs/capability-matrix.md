# Capability matrix

Every operation Curved exposes, mapped across the three client surfaces: the
CLI (direct Postgres locally, HTTP API when `CURVED_API_URL` is set), the
twelve-tool MCP server (stdio and streamable HTTP at `/mcp`), and the HTTP API.
The first column of each table is machine-checked against its source of truth by
`test/capability-matrix.test.ts`: the frozen CLI catalog in
`test/parity/golden/cli.json`, the tool registrations in
`crates/curved-mcp/src/server.rs`, and the route table in `docs/api.md`. Adding,
removing, or renaming an operation without updating this file fails the test.

The actor marks name the lane an operation serves. CLI commands default to the
human actor unless they accept `--as-agent` or read `CURVED_AGENT_TOKEN`, as the
"What it does" column notes.

| Mark | Meaning |
| --- | --- |
| H | Human only |
| A | Agent only, authenticated by `CURVED_AGENT_TOKEN` |
| H+A | Human or agent |
| Git | GitHub webhook delivery, HMAC-signed |
| Public | Unauthenticated |
| Session | Human browser cookie, or the UI token that mints it |
| CLI | Local operational command or client-side computation with no dedicated HTTP or MCP operation |

## CLI commands

| Command | Actor | What it does | HTTP counterpart | MCP counterpart |
| --- | --- | --- | --- | --- |
| `migrate` | CLI | Applies pending migrations and prints their names. | - | - |
| `project add` | H | Creates a project with status, priority, dates, summary, and description. | `POST /api/projects` | - |
| `project list` | H+A | Lists active projects, or all with `--all`, with progress and archive state. | `GET /api/projects` | - |
| `project show` | H+A | Prints one project with summary, description, dates, progress, and archive state. | `GET /api/projects/:key` | - |
| `project edit` | H | Edits project fields; `none` clears the priority or a date. | `PATCH /api/projects/:key` | - |
| `project archive` | H | Archives a project; it stays readable and its issues stay writable. | `PATCH /api/projects/:key` | - |
| `project restore` | H | Restores an archived project. | `PATCH /api/projects/:key` | - |
| `project delete` | H | Permanently deletes a project and its issues, events, labels, relations, and features; requires `--yes`. | `DELETE /api/projects/:key` | - |
| `issue add` | H+A | Creates an issue; `--spec` creates a human-owned spec in Todo, `--feature` relates it to a feature in the same project, and `--as-agent` creates as the token's agent. | `POST /api/issues` | `create_issue` |
| `issue edit` | H | Edits title, description, priority, or the related feature; a title, description, or priority edit appends no event, while a changed feature link appends one `feature` event. | `PATCH /api/issues/:key` | - |
| `issue list` | H+A | Lists issues with the blocked reason and spec flag; `--status` and `--feature` filter, the latter requiring a project; `--as-agent` makes transitions agent-relative. | `GET /api/issues` | - |
| `issue label` | H | Replaces the label set; labels are trimmed, deduped, and sorted, and one `labels` event is appended. | `POST /api/issues/:key/labels` | - |
| `issue comment` | H+A | Appends a comment event; `--body-file` reads the body from a file and `--as-agent` attributes it to the token's agent. | `POST /api/issues/:key/comments` | `comment` |
| `issue block` | A | Blocks a claimed issue with a reason, returns it to Todo, clears the claim, and appends a `blocked` event. | `POST /api/issues/:key/block` | `mark_blocked` |
| `issue unblock` | H | Clears a blocked issue's reason and appends an `unblocked` event. | `POST /api/issues/:key/unblock` | - |
| `issue relate` | H+A | Adds a blocking relation in either direction, across projects, idempotently, and prints the edge. | `POST /api/issues/:key/relations` | `add_relation` |
| `issue unrelate` | H+A | Removes a blocking relation idempotently and prints the edge. | `DELETE /api/issues/:key/relations/:blocking` | `remove_relation` |
| `issue spec` | H | Marks a human-owned spec; a Backlog issue moves to Todo in the same transaction. | `PATCH /api/issues/:key` | - |
| `issue unspec` | H | Clears the spec flag and leaves the status unchanged. | `PATCH /api/issues/:key` | - |
| `issue show` | H+A | Prints the issue, its spec flag, related feature, labels, relations, and timeline; `--as-agent` makes transitions agent-relative. | `GET /api/issues/:key` | `get_issue` |
| `issue move` | H+A | Moves an issue along a legal edge for the given actor. | `POST /api/issues/:key/transition` | - |
| `feature add` | H+A | Adds the next numbered feature in Planned; `--as-agent` records the token's agent as creator. | `POST /api/projects/:key/features` | `create_feature` |
| `feature list` | H+A | Lists a project's features in number order, optionally filtered by status. | `GET /api/projects/:key/features` | `list_features` |
| `feature move` | H | Moves a feature along the closed Planned, In Progress, Done graph. | `PATCH /api/projects/:key/features/:number` | - |
| `agent add` | CLI | Creates an agent, prints its `crv_` token once, and stores only the SHA-256 hash. | - | - |
| `ready` | H+A | Lists unblocked Todo issues by priority then number with the caller's busy keys; requires a token unless `--human` is passed. | `GET /api/ready` | `list_ready` |
| `claim` | A | Claims the next ready issue, skipping projects where the agent already holds an active issue. | `POST /api/claims/next` | `claim_next` |
| `review` | A | Submits a claimed issue for review. | `POST /api/issues/:key/review` | `submit_for_review` |
| `release` | A | Returns a claimed issue to Todo and clears the claim. | `POST /api/issues/:key/release` | `release_claim` |
| `git-branch` | CLI | Prints the branch name for an issue, the canonical key plus a slug of its title; remote mode reads the issue and computes the name locally. | `GET /api/issues/:key` | - |
| `help` | CLI | Prints the top-level usage, or help for one command path. | - | - |

## MCP tools

All twelve tools authenticate as an agent and call the same service layer as the
CLI and HTTP API.

| Tool | Actor | What it does | HTTP counterpart | CLI counterpart |
| --- | --- | --- | --- | --- |
| `add_relation` | A | Adds the edge where `blocking` blocks `blocked`, idempotently, and returns the blocked issue. | `POST /api/issues/:key/relations` | `issue relate` |
| `claim_next` | A | Claims the next ready issue, skipping projects where the agent already holds an active issue, and returns the issue with events and children. | `POST /api/claims/next` | `claim` |
| `comment` | A | Appends a comment event and returns it. | `POST /api/issues/:key/comments` | `issue comment` |
| `create_feature` | A | Creates the next numbered feature in the project and returns it. | `POST /api/projects/:key/features` | `feature add` |
| `create_issue` | A | Creates an issue in the project, optionally related to one of its features, and returns it. | `POST /api/issues` | `issue add` |
| `get_issue` | A | Returns the issue with its events and children. | `GET /api/issues/:key` | `issue show` |
| `list_features` | A | Returns the project's features in number order, optionally filtered by status. | `GET /api/projects/:key/features` | `feature list` |
| `list_ready` | A | Returns the ready queue and the agent's busy keys, optionally scoped to one project. | `GET /api/ready` | `ready` |
| `mark_blocked` | A | Returns the issue to Todo, clears the claim, and returns it. | `POST /api/issues/:key/block` | `issue block` |
| `release_claim` | A | Returns the issue to Todo, clears the claim, and returns it. | `POST /api/issues/:key/release` | `release` |
| `remove_relation` | A | Removes the edge where `blocking` blocks `blocked`, idempotently, and returns the blocked issue. | `DELETE /api/issues/:key/relations/:blocking` | `issue unrelate` |
| `submit_for_review` | A | Submits the issue for review and returns it. | `POST /api/issues/:key/review` | `review` |

## HTTP routes

| Route | Actor | What it does | CLI counterpart | MCP counterpart |
| --- | --- | --- | --- | --- |
| `GET /api/me` | H+A | Returns the caller's `{ actor }`. | - | - |
| `POST /api/session` | Session | Exchanges the UI token in the body for a session cookie and returns `{ actor }`. | - | - |
| `DELETE /api/session` | H+A | Deletes the session row, clears the cookie, and returns 204. | - | - |
| `GET /api/passkeys/available` | Public | Reports whether passkeys are available and whether the passkey lives on another domain. Served by `curved serve`. | - | - |
| `GET /api/passkeys` | H | Lists the human's registered passkeys. Served by `curved serve`. | - | - |
| `POST /api/passkeys/options` | H | Returns WebAuthn registration options. Served by `curved serve`. | - | - |
| `POST /api/passkeys` | H | Completes passkey registration and returns `201 { passkey }`. Served by `curved serve`. | - | - |
| `DELETE /api/passkeys/:id` | H | Deletes one passkey and returns 204. Served by `curved serve`. | - | - |
| `POST /api/session/passkey/options` | Public | Returns WebAuthn login options. Served by `curved serve`. | - | - |
| `POST /api/session/passkey` | Public | Completes passkey login and sets the session cookie. Served by `curved serve`. | - | - |
| `GET /api/projects` | H+A | Lists projects with progress, excluding archived rows unless `?includeArchived=true`. | `project list` | - |
| `POST /api/projects` | H | Creates a project and returns `201 { project }`. | `project add` | - |
| `GET /api/projects/:key` | H+A | Returns one project with progress. | `project show` | - |
| `PATCH /api/projects/:key` | H | Edits project fields, including archive state; `null` clears priority or a date. | `project edit`, `project archive`, `project restore` | - |
| `DELETE /api/projects/:key` | H | Deletes the project with its issues, events, labels, relations, and features; the body must repeat the key. | `project delete` | - |
| `GET /api/projects/:key/features` | H+A | Lists the project's features in number order, optionally filtered by status. | `feature list` | `list_features` |
| `POST /api/projects/:key/features` | H+A | Creates the next numbered feature and returns `201 { feature }`. | `feature add` | `create_feature` |
| `PATCH /api/projects/:key/features/:number` | H | Moves a feature along the closed status graph. | `feature move` | - |
| `GET /api/issues` | H+A | Lists issues with optional project, status, and feature filters; `feature` requires `project`. | `issue list` | - |
| `POST /api/issues` | H+A | Creates an issue; `spec: true` is human-only and forces Todo, and `feature` relates it to a feature in the same project. | `issue add` | `create_issue` |
| `GET /api/issues/:key` | H+A | Returns the issue with its events and children. | `issue show` | `get_issue` |
| `PATCH /api/issues/:key` | H | Edits title, description, priority, spec, or the related feature; `spec` and `feature` each append an event and `project` is rejected. | `issue edit`, `issue spec`, `issue unspec` | - |
| `POST /api/issues/:key/transition` | H+A | Moves the issue along a legal edge for the actor. | `issue move` | - |
| `POST /api/issues/:key/review` | A | Submits a claimed issue for review with a summary, retains the claim, and appends a `review_submitted` event. | `review` | `submit_for_review` |
| `POST /api/issues/:key/comments` | H+A | Appends a comment event and returns it. | `issue comment` | `comment` |
| `POST /api/issues/:key/block` | A | Blocks the claimed issue with a reason and returns it. | `issue block` | `mark_blocked` |
| `POST /api/issues/:key/unblock` | H | Clears the blocked reason and returns the issue. | `issue unblock` | - |
| `POST /api/issues/:key/release` | A | Returns the claimed issue to Todo and returns it. | `release` | `release_claim` |
| `POST /api/issues/:key/labels` | H | Replaces the label set, upserting project labels, and returns the issue. | `issue label` | - |
| `POST /api/issues/:key/relations` | H+A | Adds a blocking relation where `:key` is the blocked issue, idempotently. | `issue relate` | `add_relation` |
| `DELETE /api/issues/:key/relations/:blocking` | H+A | Removes a blocking relation idempotently. | `issue unrelate` | `remove_relation` |
| `GET /api/ready` | H+A | Returns the ready queue and the caller's busy keys, optionally scoped to one project. | `ready` | `list_ready` |
| `POST /api/claims/next` | A | Claims the next ready issue, optionally scoped to one project. | `claim` | `claim_next` |
| `GET /api/events` | Session | Streams `ready`, `issues_changed`, and a 25 second ping as server-sent events to a human browser session; served by `curved serve`. | - | - |
| `POST /webhooks/github` | Git | Moves issues from signed GitHub pull request deliveries; served by `curved serve`. | - | - |
| `POST /mcp` | A | Streams JSON-RPC responses to MCP requests over streamable HTTP with agent bearer auth and `Mcp-Session-Id`; served by `curved serve`. | - | - |
| `GET /mcp` | A | Opens the server-sent event stream for an MCP session over streamable HTTP with agent bearer auth; served by `curved serve`. | - | - |
| `DELETE /mcp` | A | Terminates an MCP streamable HTTP session with agent bearer auth; served by `curved serve`. | - | - |

## Surface-only operations

These operations exist on one surface only and have no cross-surface
equivalent, so they are listed here instead of being implied by a counterpart
column.

- Browser session and passkeys: `POST /api/session`,
  `DELETE /api/session`, `GET /api/passkeys/available`, `GET /api/passkeys`,
  `POST /api/passkeys/options`, `POST /api/passkeys`,
  `DELETE /api/passkeys/:id`, `POST /api/session/passkey/options`, and
  `POST /api/session/passkey` authenticate a human cookie. The passkey routes
  are served by `curved serve`.
  `GET /api/events` is
  the browser's server-sent event stream, also served by `curved serve`.
- Local operational CLI: `migrate` applies schema migrations and `agent add`
  mints an agent credential; both are local-only with no HTTP or MCP route, and
  `help` is local presentation. `git-branch` computes a branch name locally and
  in remote mode reads the issue over `GET /api/issues/:key`.
- GitHub webhook: `POST /webhooks/github` sits outside `/api` and authenticates
  only as an HMAC-signed GitHub delivery, served by `curved serve`.

## MCP freeze

The MCP surface is frozen at exactly twelve tools. The test in
`test/capability-matrix.test.ts` fails if a tool is registered without a matrix
row or a matrix row loses its tool. CRV-28 records the following classification.

Agent-legal MCP gaps, the only true capability gaps: `GET /api/me`;
`GET /api/projects`; `GET /api/projects/:key`; and `GET /api/issues` (issue
list with project, status, and feature filters). All other agent-legal writes
and reads are covered by the twelve tools: `create_issue`, `get_issue`,
`comment`, `list_ready`, `claim_next`, `submit_for_review`, `mark_blocked`,
`release_claim`, `add_relation`, `remove_relation`, `create_feature`, and
`list_features`. The agent's legal status edges are covered by `claim_next`,
`submit_for_review`, `release_claim`, and `mark_blocked`.

These are not MCP gaps because they are human-only: project
create/edit/archive/restore/delete, issue edit, issue label, issue unblock,
issue spec/unspec, arbitrary human issue moves, feature move, passkey
management, session management, and the SSE stream.

These are not MCP gaps because they are local, human-facing, or integration
plumbing: `migrate`, `agent add`, `git-branch`, `help`, and
`POST /webhooks/github`. The same twelve tools are exposed over stdio and over
streamable HTTP at `/mcp`. Do not add tools to close the remaining gaps without
first reopening that decision, because clients pin the twelve-tool catalog.
