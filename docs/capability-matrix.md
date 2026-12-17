# Capability matrix

Every operation Curved exposes, mapped across the three client surfaces: the
CLI (direct Postgres locally, HTTP API when `CURVED_API_URL` is set), the
twenty-four-tool MCP server (stdio and streamable HTTP at `/mcp`), and the HTTP
API. The first column of each table is machine-checked against its source of
truth by `test/capability-matrix.test.ts`: the frozen CLI catalog in
`test/parity/golden/cli.json`, the tool registrations in
`crates/curved-mcp/src/specs.rs`, and the route table in `docs/api.md`. Adding,
removing, or renaming an operation without updating this file fails the test.

The actor marks name the lane an operation serves. CLI commands default to the
human actor unless they accept `--as-agent` or read `CURVED_AGENT_TOKEN`, as the
"What it does" column notes.

| Mark | Meaning |
| --- | --- |
| H | Human only |
| A | Agent only, authenticated by `CURVED_AGENT_TOKEN` or an agent bearer on `/mcp` |
| H+A | Human or agent |
| Git | GitHub webhook delivery, HMAC-signed |
| Public | Unauthenticated |
| Session | Human browser cookie, or the UI token that mints it |
| CLI | Local operational command or client-side computation with no dedicated HTTP or MCP operation |

## CLI commands

| Command | Actor | What it does | HTTP counterpart | MCP counterpart |
| --- | --- | --- | --- | --- |
| `migrate` | CLI | Applies pending migrations and prints their names. | - | - |
| `project add` | H | Creates a project with status, priority, dates, summary, and description. | `POST /api/projects` | `create_project` |
| `project list` | H+A | Lists active projects, or all with `--all`, with progress and archive state; the hidden `--as-agent` authenticates the read as `CURVED_AGENT_TOKEN`'s agent. | `GET /api/projects` | `list_projects` |
| `project show` | H+A | Prints one project with summary, description, dates, progress, and archive state; the hidden `--as-agent` authenticates the read as `CURVED_AGENT_TOKEN`'s agent. | `GET /api/projects/:key` | `get_project` |
| `project edit` | H | Edits project fields; `none` clears the priority or a date. | `PATCH /api/projects/:key` | `update_project` |
| `project archive` | H | Archives a project; it stays readable and its issues stay writable. | `PATCH /api/projects/:key` | `update_project` |
| `project restore` | H | Restores an archived project. | `PATCH /api/projects/:key` | `update_project` |
| `project delete` | H | Permanently deletes a project and its issues, events, labels, relations, and features; requires `--yes`. | `DELETE /api/projects/:key` | `delete_project` |
| `issue add` | H+A | Creates an issue; `--spec` creates a human-owned spec in Todo, `--feature` relates it to a feature in the same project, and `--as-agent` creates as the token's agent. | `POST /api/issues` | `create_issue` |
| `issue edit` | H | Edits title, description, priority, related feature, or parent; title, description, priority, and parent edits append no event, while a changed feature link appends one `feature` event. | `PATCH /api/issues/:key` | `update_issue` |
| `issue list` | H+A | Lists issues with the blocked reason and spec flag; `--status` and `--feature` filter, the latter requiring a project; `--as-agent` makes transitions agent-relative. | `GET /api/issues` | `list_issues` |
| `issue label` | H | Replaces the label set; labels are trimmed, deduped, and sorted, and one `labels` event is appended. | `POST /api/issues/:key/labels` | `set_issue_labels` |
| `issue comment` | H+A | Appends a comment event; `--body-file` reads the body from a file and `--as-agent` attributes it to the token's agent. | `POST /api/issues/:key/comments` | `comment` |
| `issue block` | A | Blocks a claimed issue with a reason, returns it to Todo, clears the claim, and appends a `blocked` event. | `POST /api/issues/:key/block` | `mark_blocked` |
| `issue unblock` | H | Clears a blocked issue's reason and appends an `unblocked` event. | `POST /api/issues/:key/unblock` | `unblock_issue` |
| `issue relate` | H+A | Adds a blocking relation in either direction, across projects, idempotently, and prints the edge. | `POST /api/issues/:key/relations` | `add_relation` |
| `issue unrelate` | H+A | Removes a blocking relation idempotently and prints the edge. | `DELETE /api/issues/:key/relations/:blocking` | `remove_relation` |
| `issue spec` | H | Marks a human-owned spec; a Backlog issue moves to Todo in the same transaction. | `PATCH /api/issues/:key` | `update_issue` |
| `issue unspec` | H | Clears the spec flag and leaves the status unchanged. | `PATCH /api/issues/:key` | `update_issue` |
| `issue show` | H+A | Prints the issue, its spec flag, related feature, labels, relations, and timeline; `--as-agent` makes transitions agent-relative. | `GET /api/issues/:key` | `get_issue` |
| `issue move` | H+A | Moves an issue along a legal edge for the given actor. | `POST /api/issues/:key/transition` | `move_issue` |
| `feature add` | H+A | Adds the next numbered feature in Planned; `--as-agent` records the token's agent as creator. | `POST /api/projects/:key/features` | `create_feature` |
| `feature list` | H+A | Lists a project's features in number order, optionally filtered by status; the hidden `--as-agent` authenticates the read as `CURVED_AGENT_TOKEN`'s agent. | `GET /api/projects/:key/features` | `list_features` |
| `feature move` | H | Moves a feature along the closed Planned, In Progress, Done graph. | `PATCH /api/projects/:key/features/:number` | `move_feature` |
| `agent add` | CLI | Creates an agent, prints its `crv_` token once, and stores only the SHA-256 hash. | - | - |
| `ready` | H+A | Lists unblocked Todo issues by priority then number with the caller's busy keys; requires a token unless `--human` is passed. | `GET /api/ready` | `list_ready` |
| `claim` | A | Claims the next ready issue, skipping projects where the agent already holds an active issue. | `POST /api/claims/next` | `claim_next` |
| `review` | A | Submits a claimed issue for review. | `POST /api/issues/:key/review` | `submit_for_review` |
| `release` | A | Returns a claimed issue to Todo and clears the claim. | `POST /api/issues/:key/release` | `release_claim` |
| `git-branch` | CLI | Prints the branch name for an issue, the canonical key plus a slug of its title; remote mode reads the issue and computes the name locally. | `GET /api/issues/:key` | - |
| `help` | CLI | Prints the top-level usage, or help for one command path. | - | - |

## MCP tools

All twenty-four tools call the same service layer as the CLI and HTTP API.
`/mcp` authenticates each request with either the human UI bearer (human actor)
or an agent bearer (agent actor); stdio authenticates with `CURVED_UI_TOKEN`
when it is non-empty (human actor) and otherwise with `CURVED_AGENT_TOKEN`
(agent actor). For stdio, `CURVED_UI_TOKEN` is read from the process
environment only and never from the working-directory `.env`, so a repository
`.env` cannot escalate an agent MCP server to the human actor; an explicit
process-environment UI token still takes precedence over `CURVED_AGENT_TOKEN`.
Human-only tools reject an agent credential with `forbidden_transition`;
agent-only tools reject a human credential with `forbidden_transition`.

| Tool | Actor | What it does | HTTP counterpart | CLI counterpart |
| --- | --- | --- | --- | --- |
| `add_relation` | H+A | Adds the edge where `blocking` blocks `blocked`, idempotently, and returns the blocked issue. | `POST /api/issues/:key/relations` | `issue relate` |
| `claim_next` | A | Claims the next ready issue, skipping projects where the agent already holds an active issue, and returns the issue with events and children. | `POST /api/claims/next` | `claim` |
| `comment` | H+A | Appends a comment event and returns it. | `POST /api/issues/:key/comments` | `issue comment` |
| `create_feature` | H+A | Creates the next numbered feature in the project and returns it. | `POST /api/projects/:key/features` | `feature add` |
| `create_issue` | H+A | Creates an issue in the project, optionally related to one of its features, and returns it. | `POST /api/issues` | `issue add` |
| `create_project` | H | Creates a project and returns it. | `POST /api/projects` | `project add` |
| `delete_project` | H | Permanently deletes a project with its issues, events, labels, relations, and features; requires the exact key as `confirmKey`. | `DELETE /api/projects/:key` | `project delete` |
| `get_issue` | H+A | Returns the issue with its events and children. | `GET /api/issues/:key` | `issue show` |
| `get_me` | H+A | Returns the authenticated caller's actor. | `GET /api/me` | - |
| `get_project` | H+A | Returns one project with progress. | `GET /api/projects/:key` | `project show` |
| `list_features` | H+A | Returns the project's features in number order, optionally filtered by status. | `GET /api/projects/:key/features` | `feature list` |
| `list_issues` | H+A | Lists issues with optional project, status, and feature filters; the feature filter requires a project. | `GET /api/issues` | `issue list` |
| `list_projects` | H+A | Lists projects with progress, excluding archived rows unless `includeArchived` is true. | `GET /api/projects` | `project list` |
| `list_ready` | H+A | Returns the ready queue and the caller's busy keys, optionally scoped to one project. | `GET /api/ready` | `ready` |
| `mark_blocked` | A | Blocks the caller's claimed issue with a reason, returns it to Todo, clears the claim, and returns it. | `POST /api/issues/:key/block` | `issue block` |
| `move_feature` | H | Moves a feature along the closed planned, in_progress, done graph and returns it. | `PATCH /api/projects/:key/features/:number` | `feature move` |
| `move_issue` | H+A | Moves an issue along a legal status edge for the authenticated caller and returns it. | `POST /api/issues/:key/transition` | `issue move` |
| `release_claim` | A | Returns the caller's claimed issue to Todo, clears the claim, and returns it. | `POST /api/issues/:key/release` | `release` |
| `remove_relation` | H+A | Removes the edge where `blocking` blocks `blocked`, idempotently, and returns the blocked issue. | `DELETE /api/issues/:key/relations/:blocking` | `issue unrelate` |
| `set_issue_labels` | H | Replaces an issue's label set, upserting project labels, and returns the issue. | `POST /api/issues/:key/labels` | `issue label` |
| `submit_for_review` | A | Submits the caller's claimed issue for review with a summary and returns it. | `POST /api/issues/:key/review` | `review` |
| `unblock_issue` | H | Clears an issue's blocked reason, appends an `unblocked` event, and returns the issue. | `POST /api/issues/:key/unblock` | `issue unblock` |
| `update_issue` | H | Edits an issue's title, description, priority, spec flag, parent, or feature relation and returns the issue. | `PATCH /api/issues/:key` | `issue edit`, `issue spec`, `issue unspec` |
| `update_project` | H | Edits project fields, archive state, priority, or dates and returns the project. | `PATCH /api/projects/:key` | `project edit`, `project archive`, `project restore` |

## HTTP routes

| Route | Actor | What it does | CLI counterpart | MCP counterpart |
| --- | --- | --- | --- | --- |
| `GET /api/me` | H+A | Returns the caller's `{ actor }`. | - | `get_me` |
| `POST /api/session` | Session | Exchanges the UI token in the body for a session cookie and returns `{ actor }`. | - | - |
| `DELETE /api/session` | H+A | Deletes the session row, clears the cookie, and returns 204. | - | - |
| `GET /api/passkeys/available` | Public | Reports whether passkeys are available and whether the passkey lives on another domain. Served by `curved serve`. | - | - |
| `GET /api/passkeys` | H | Lists the human's registered passkeys. Served by `curved serve`. | - | - |
| `POST /api/passkeys/options` | H | Returns WebAuthn registration options. Served by `curved serve`. | - | - |
| `POST /api/passkeys` | H | Completes passkey registration and returns `201 { passkey }`. Served by `curved serve`. | - | - |
| `DELETE /api/passkeys/:id` | H | Deletes one passkey and returns 204. Served by `curved serve`. | - | - |
| `POST /api/session/passkey/options` | Public | Returns WebAuthn login options. Served by `curved serve`. | - | - |
| `POST /api/session/passkey` | Public | Completes passkey login and sets the session cookie. Served by `curved serve`. | - | - |
| `GET /api/projects` | H+A | Lists projects with progress, excluding archived rows unless `?includeArchived=true`. | `project list` | `list_projects` |
| `POST /api/projects` | H | Creates a project and returns `201 { project }`. | `project add` | `create_project` |
| `GET /api/projects/:key` | H+A | Returns one project with progress. | `project show` | `get_project` |
| `PATCH /api/projects/:key` | H | Edits project fields, including archive state; `null` clears priority or a date. | `project edit`, `project archive`, `project restore` | `update_project` |
| `DELETE /api/projects/:key` | H | Deletes the project with its issues, events, labels, relations, and features; the body must repeat the key. | `project delete` | `delete_project` |
| `GET /api/projects/:key/features` | H+A | Lists the project's features in number order, optionally filtered by status. | `feature list` | `list_features` |
| `POST /api/projects/:key/features` | H+A | Creates the next numbered feature and returns `201 { feature }`. | `feature add` | `create_feature` |
| `PATCH /api/projects/:key/features/:number` | H | Moves a feature along the closed status graph. | `feature move` | `move_feature` |
| `GET /api/issues` | H+A | Lists issues with optional project, status, and feature filters; `feature` requires `project`. | `issue list` | `list_issues` |
| `POST /api/issues` | H+A | Creates an issue; `spec: true` is human-only and forces Todo, and `feature` relates it to a feature in the same project. | `issue add` | `create_issue` |
| `GET /api/issues/:key` | H+A | Returns the issue with its events and children. | `issue show` | `get_issue` |
| `PATCH /api/issues/:key` | H | Edits title, description, priority, spec, parent, or the related feature; `spec` and `feature` each append an event, parent changes append no event, and `project` is rejected. | `issue edit`, `issue spec`, `issue unspec` | `update_issue` |
| `POST /api/issues/:key/transition` | H+A | Moves the issue along a legal edge for the actor. | `issue move` | `move_issue` |
| `POST /api/issues/:key/review` | A | Submits a claimed issue for review with a summary, retains the claim, and appends a `review_submitted` event. | `review` | `submit_for_review` |
| `POST /api/issues/:key/comments` | H+A | Appends a comment event and returns it. | `issue comment` | `comment` |
| `POST /api/issues/:key/block` | A | Blocks the claimed issue with a reason and returns it. | `issue block` | `mark_blocked` |
| `POST /api/issues/:key/unblock` | H | Clears the blocked reason and returns the issue. | `issue unblock` | `unblock_issue` |
| `POST /api/issues/:key/release` | A | Returns the claimed issue to Todo and returns it. | `release` | `release_claim` |
| `POST /api/issues/:key/labels` | H | Replaces the label set, upserting project labels, and returns the issue. | `issue label` | `set_issue_labels` |
| `POST /api/issues/:key/relations` | H+A | Adds a blocking relation where `:key` is the blocked issue, idempotently. | `issue relate` | `add_relation` |
| `DELETE /api/issues/:key/relations/:blocking` | H+A | Removes a blocking relation idempotently. | `issue unrelate` | `remove_relation` |
| `GET /api/ready` | H+A | Returns the ready queue and the caller's busy keys, optionally scoped to one project. | `ready` | `list_ready` |
| `POST /api/claims/next` | A | Claims the next ready issue, optionally scoped to one project. | `claim` | `claim_next` |
| `GET /api/events` | Session | Streams `ready`, `issues_changed`, and a 25 second ping as server-sent events to a human browser session; served by `curved serve`. | - | - |
| `POST /webhooks/github` | Git | Moves issues from signed GitHub pull request deliveries; served by `curved serve`. | - | - |
| `POST /mcp` | H+A | Streams JSON-RPC responses to MCP requests over streamable HTTP with human UI bearer or agent bearer auth and `Mcp-Session-Id`; served by `curved serve`. | - | - |
| `GET /mcp` | H+A | Opens the server-sent event stream for an MCP session over streamable HTTP with human UI bearer or agent bearer auth; served by `curved serve`. | - | - |
| `DELETE /mcp` | H+A | Terminates an MCP streamable HTTP session with human UI bearer or agent bearer auth; served by `curved serve`. | - | - |

## Surface-only operations

These operations exist on one surface only and have no cross-surface
equivalent, so they are listed here instead of being implied by a counterpart
column.

These remain browser and integration plumbing rather than tracker operations.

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

## MCP surface policy

The MCP server exposes the full tracker surface: all twenty-four tools are
available over stdio and over streamable HTTP at `/mcp`, and
`test/capability-matrix.test.ts` fails if a tool is registered without a matrix
row or a matrix row loses its tool. `/mcp` accepts either the human UI bearer
or an agent bearer on every request; stdio uses `CURVED_UI_TOKEN` (human) when
non-empty, otherwise `CURVED_AGENT_TOKEN` (agent). For stdio, `CURVED_UI_TOKEN`
comes from the process environment only, not the working-directory `.env`, so a
repository `.env` cannot escalate an agent MCP server to the human actor; an
explicit process-environment UI token still takes precedence over
`CURVED_AGENT_TOKEN`.

Actor rules still apply on every tool: human-only tools reject agent
credentials with `forbidden_transition`, and agent-only tools reject human
credentials with `forbidden_transition`. A human credential (the UI bearer on
`/mcp` or `CURVED_UI_TOKEN` on stdio) can call every tool; an agent token can
call only the shared and agent-only tools.

Browser session and passkey ceremonies, the browser SSE stream
(`GET /api/events`), and the GitHub webhook (`POST /webhooks/github`) remain
transport-surface-only and are not MCP tools. Local operational commands
(`migrate`, `agent add`, `help`) and the client-side `git-branch` computation
also have no MCP counterpart.
