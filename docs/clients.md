# Clients

## Web client

`npm run build` produces `web/dist`; build the binary after it
(`cargo build --workspace --release --locked`) and run `target/release/curved
serve`, which serves that embedded build on the same origin as the API. Open
`http://127.0.0.1:4747` and sign in with a passkey, or use the
UI-token form under the "Use a UI token" divider to sign in and add the first
passkey (Face ID, Touch ID, or a security key). The session cookie holds an
opaque server-side session and keeps it for 30 days. The first run starts with
project setup.

The client covers the core human loop:

- Board and mobile status list, with drag-to-move on desktop. Drop targets come
  from each issue's `allowedTransitions`, so the UI cannot invent an edge. A
  card whose issue has a related feature shows a small `F<n>` badge next to the
  spec badge.
- Ready queue with claim order, in-flight agents, and human unblock.
- Issue detail with the append-only timeline, comment composer, status moves,
  field edits, label replacement, blocking relations, and the related feature: a
  `Feature` row with an `F<n>` chip and title, or `No feature`, and a select that
  sets or clears the link through `PATCH /api/issues/:key`.
- Project overview with the numbered feature plan: a `${done}/${total} done`
  count, an add dialog, a status chip, and only the legal move buttons
  (`planned` -> in progress, in progress -> planned or done, done -> in
  progress), refreshed by the same realtime tick as the board. The feature list
  loads on every project route, not only the overview, so the board badge, the
  issue detail, and the new-issue dialog's `Feature` select have it too; that
  select offers `No feature` plus `F<n> · <title>`.
- Command palette (`Ctrl+K` or `Cmd+K`) for issue search and actions.
- Passkey management from the topbar, the sidebar footer, or the palette action
  "Manage passkeys": add a nicknamed passkey or remove one.
- Loading, empty, error, and reduced-motion states throughout.

The board and an open issue detail refresh from one `EventSource` on
`/api/events`. `issues_changed` frames are filtered by the current project id,
and the client reconnects one second after an error or close with a single-timer
guard. Window focus refresh and the manual refresh control remain; there is no
polling interval.

The palette and all screens are client-side routes under `/p/<project>`; the
server falls back to `index.html` for reloads. The theme is the fixed warm
near-black palette; there is no light mode by design.

For development, run `target/release/curved serve` on 4747 and `npm run dev` on
5173. Vite proxies `/api` to the server, so the session cookie and JSON calls
work unchanged.

## CLI

`curved` is the Rust binary at `target/release/curved` from a checkout, or on
`PATH` when installed. By default it talks to Postgres directly (local mode,
using `DATABASE_URL`). Setting a non-empty `CURVED_API_URL` selects the
API-backed remote mode, which talks to the HTTP API instead and never opens
Postgres: human commands authenticate with `CURVED_UI_TOKEN`, while agent
commands and `--as-agent` authenticate with `CURVED_AGENT_TOKEN`. With a
reachable API, remote mode needs no local database or SSH tunnel; only the
`curved` binary and a token. Local mode is unchanged when `CURVED_API_URL` is
unset or empty. It also carries the reserved `serve`, `migrate`, `mcp`,
`healthcheck`, `version`, and `hmac` subcommands. Commands run as the human
actor unless noted, agent commands read `CURVED_AGENT_TOKEN` and never fall back
to the human actor, and `--json` prints machine-readable output. The full flag
reference and remote-mode token rules are in [CLI](cli.md).

The CLI covers the full tracker surface through shell commands:

| Area | Commands |
|---|---|
| Projects | `project add`, `project list`, `project show`, `project edit`, `project archive`, `project restore`, `project delete` |
| Features | `feature add`, `feature list`, `feature move` |
| Issue writes | `issue add` (including `--spec` and `--feature`), `issue edit` (including `--feature`), `issue label`, `issue comment`, `issue move` |
| Specs | `issue spec`, `issue unspec` |
| Queue | `issue block`, `issue unblock`, `ready`, `claim`, `review`, `release` |
| Relations | `issue relate`, `issue unrelate` |
| Agent setup | `agent add`, `git-branch` |

Human-only writes arrive through `project`, `issue edit`, `issue label`,
`issue spec`, `issue unspec`, `issue unblock`, `feature move`, and arbitrary
`issue move`; `issue add`, `issue list`, `issue show`, `issue comment`,
`issue relate`, `issue unrelate`, and `feature add` take `--as-agent` to act as
the agent behind `CURVED_AGENT_TOKEN`. `project list`, `project show`, and
`feature list` also accept the hidden `--as-agent` read flag (kept out of
frozen `--help`): remote mode sends the agent bearer and local mode resolves the
token directly against Postgres. The
[capability matrix](capability-matrix.md) marks each command's actor lane.

## MCP server

The MCP server speaks JSON-RPC over stdio or MCP streamable HTTP and serves the
same twenty-four tools over either transport. It never runs SQL itself. Each
call still enforces the actor matrix: human-only tools reject an agent
credential with `forbidden_transition`, and agent-only tools reject a human
credential with `forbidden_transition`.

### MCP over stdio

`curved mcp` serves the twenty-four tools over stdio.

Prerequisites:

1. Postgres: `docker compose up -d`.
2. Schema: `curved migrate`.
3. A credential: for an agent, `curved agent add <name>` prints a `crv_` token
   once; export it as `CURVED_AGENT_TOKEN` (only its hash is stored, so save
   it). For a human operator, export the server's UI token as
   `CURVED_UI_TOKEN` in the process environment; a non-empty UI token takes
   precedence over `CURVED_AGENT_TOKEN` on every call and authenticates as the
   human actor, so remove it to run as the agent. `CURVED_UI_TOKEN` for stdio
   is read from the process environment only and not from the
   working-directory `.env`, so a repository server `.env` cannot escalate an
   agent MCP server to the human actor.

Start the server with `curved mcp` (the Rust binary at `target/release/curved`
from a checkout, or the installed `curved` on `PATH`). It reads `DATABASE_URL`
and `CURVED_AGENT_TOKEN` from the environment (with working-directory `.env`
fallback) and `CURVED_UI_TOKEN` from the process environment only, never from
the working-directory `.env`, and serves the twenty-four tools over stdio; it
exits 0 on stdin EOF, `SIGINT`, or `SIGTERM`.
stdout belongs to the JSON-RPC protocol; logs go to stderr. Writing anything
else to stdout corrupts the stream.

Harness config example:

```json
{
  "mcpServers": {
    "curved": {
      "command": "/absolute/path/to/curved/target/release/curved",
      "args": ["mcp"],
      "env": {
        "DATABASE_URL": "postgres://curved:curved@localhost:55432/curved",
        "CURVED_AGENT_TOKEN": "crv_..."
      }
    }
  }
}
```

Every call resolves its credential from the environment: a non-empty
explicit process-environment `CURVED_UI_TOKEN` authenticates as the human actor
(all twenty-four tools are available, including human-only tools), while
otherwise `CURVED_AGENT_TOKEN` is looked up on each call and acts as actor
`agent` under that agent's name (the four agent-only tools plus the shared
tools). A `CURVED_UI_TOKEN` line in the working-directory `.env` is ignored for
stdio, so a repository `.env` cannot escalate an agent MCP server to the human
actor. A deleted agent or a blank token
fails with `not_authenticated`.

Against the deployed host, point `DATABASE_URL` at the tunnel and use a token
minted on the server (see
[Provisioning the Oracle host](operations.md#provisioning-the-oracle-host)).
Start `deploy/agent-tunnel.sh` first, so `127.0.0.1:55433` answers:

```json
{
  "mcpServers": {
    "curved": {
      "command": "curved",
      "args": ["mcp"],
      "env": {
        "DATABASE_URL": "postgres://curved:<password>@127.0.0.1:55433/curved",
        "CURVED_AGENT_TOKEN": "crv_..."
      }
    }
  }
}
```

In stdio mode `curved mcp` talks to Postgres directly; there is no Node adapter
to configure. `deploy/agent-preflight.sh` proves a checkout at the deployed
`main` commit matches both `/srv/curved/release-state` and the sha embedded in
the running container's `curved version` before the tools run; a `working` or
feature-branch checkout can be ahead of the deployed release, so run preflight
from the promoted commit or pass `--checkout`, and `deploy/provisioning.md`
section 19 has the full sequence.

### MCP over streamable HTTP

`curved serve` mounts the same twenty-four-tool MCP server over MCP streamable
HTTP at the exact path `/mcp` (`POST`, `GET`, and `DELETE`). A remote harness
needs no local `curved` binary, Postgres database, or SSH tunnel: it needs only
the reachable server URL and a bearer token.

- Endpoint: `https://<host>/mcp`.
- Authentication: `Authorization: Bearer <token>` on every request, where the
  bearer is either the human UI token (human actor, may call all tools) or an
  agent `crv_...` token (agent actor). A missing header or unknown token is
  `not_authenticated` (401), a malformed bearer is rejected, and session cookies
  are not accepted. Each request's bearer determines that call's identity, and
  human-only or agent-only tools reject the wrong actor with
  `forbidden_transition` (403).
- Transport: send `Accept: application/json, text/event-stream`. `POST`
  responses use `text/event-stream`, and the session id travels in the
  `Mcp-Session-Id` header.
- Host allowlist: the server accepts requests whose `Host` matches loopback
  (`localhost`, `127.0.0.1`, `::1`), the hosts of the configured WebAuthn
  origins (`CURVED_WEBAUTHN_ORIGINS`, `CURVED_DOMAIN`, or the local defaults),
  and `CURVED_WEBAUTHN_RP_ID` when set.

Agents are still minted with `curved agent add <name>`, which is local-only and
runs against the database with `CURVED_API_URL` unset; the token is shown once
and only its hash is stored.

Generic streamable HTTP MCP config shape (adjust the keys to your harness):

```json
{
  "mcpServers": {
    "curved": {
      "url": "https://<host>/mcp",
      "headers": {
        "Authorization": "Bearer crv_...",
        "Accept": "application/json, text/event-stream"
      }
    }
  }
}
```

`curved mcp` remains the stdio entry point; streamable HTTP clients connect
directly to `/mcp` on `curved serve`.

Tools:

| Tool | Actor | Input | Result |
|---|---|---|---|
| `add_relation` | H+A | `{ blocked, blocking }` | Adds the edge where `blocking` blocks `blocked`, idempotently, and returns the blocked issue. |
| `claim_next` | A | `{ project? }` | Claims the next ready issue, skipping projects where the agent already holds an active issue, then returns `{ issue, events, children }`. |
| `comment` | H+A | `{ key, body }` | Appends a comment event and returns it. |
| `create_feature` | H+A | `{ project, title, description? }` | Returns the created feature, numbered next in the project. |
| `create_issue` | H+A | `{ project, title, description?, priority?, parent?, feature?, status?, spec? }` | Returns the created issue; `feature` is the number of a feature in the same project. `spec: true` is human-only and forces `todo`. |
| `create_project` | H | `{ key, name, summary?, description?, status?, priority?, startDate?, targetDate? }` | Returns the created project with progress. |
| `delete_project` | H | `{ key, confirmKey }` | Deletes the project and returns `{ key }`; `confirmKey` must repeat the key. |
| `get_issue` | H+A | `{ key }` | Returns `{ issue, events, children }`. |
| `get_me` | H+A | `{}` | Returns `{ actor: { type, name } }`. |
| `get_project` | H+A | `{ key }` | Returns `{ project }` with progress. |
| `list_features` | H+A | `{ project, status? }` | Returns `{ features }` in number order, optionally filtered to one status. |
| `list_issues` | H+A | `{ project?, status?, feature? }` | Returns `{ issues }`; `feature` requires `project`. |
| `list_projects` | H+A | `{ includeArchived? }` | Returns `{ projects }` with progress. |
| `list_ready` | H+A | `{ project? }` | Returns `{ ready, busy }`; `busy` holds the caller's held keys, one per occupied project, and `project` scopes it to that project. |
| `mark_blocked` | A | `{ key, reason }` | Returns the issue to Todo, clears the claim, and returns it. |
| `move_feature` | H | `{ project, number, status }` | Moves a feature along the closed planned, in_progress, done graph and returns it. |
| `move_issue` | H+A | `{ key, to, body? }` | Moves an issue along a legal status edge for the caller and returns it. |
| `release_claim` | A | `{ key }` | Returns the issue to Todo, clears the claim, and returns it. |
| `remove_relation` | H+A | `{ blocked, blocking }` | Removes the edge where `blocking` blocks `blocked`, idempotently, and returns the blocked issue. |
| `set_issue_labels` | H | `{ key, labels }` | Replaces the label set, upserting project labels, and returns the issue. |
| `submit_for_review` | A | `{ key, summary }` | Submits the claimed issue for review and returns it. |
| `unblock_issue` | H | `{ key }` | Clears an issue's blocked reason, appends an `unblocked` event, and returns the issue. |
| `update_issue` | H | `{ key, title?, description?, priority?, spec?, parent?, feature? }` | Edits the issue and returns it; `parent: null` clears the parent and `feature: null` clears the link. |
| `update_project` | H | `{ key, name?, summary?, description?, status?, priority?, startDate?, targetDate?, archived? }` | Edits the project and returns it; `null` clears priority or a date. |

All twenty-four tools are available on both transports; actor rules are still
enforced per call. A human UI bearer (on `/mcp`) or `CURVED_UI_TOKEN` (stdio)
can call every tool, including the human-only `create_project`,
`delete_project`, `move_feature`, `set_issue_labels`, `unblock_issue`,
`update_issue`, and `update_project`. An agent credential can call only the
shared and agent-only tools; invoking a human-only tool with an agent
credential returns `forbidden_transition`. The agent-only tools are
`claim_next`, `mark_blocked`, `release_claim`, and `submit_for_review`.

Agents may plan a project's numbered features with `create_feature`,
`list_features`, `get_project`, and `list_projects`; `move_feature` requires a
human credential, so an agent stops and asks a human. `create_issue` accepts an
optional `feature` number from the same project, so an agent can relate the
issue it creates; an issue payload carries `feature` as
`{ number, title, status }` only when the issue is linked, and omits the key
otherwise, and only a human may change or clear the link afterwards (through
`update_issue`, the UI, `curved issue edit --feature`, or
`PATCH /api/issues/:key`). The relation is planning metadata: it never affects
claims, ready selection, or progress. Humans and agents may also plan
dependency edges with `add_relation` and `remove_relation`; either key may be
any existing issue in any project, no claim is required, and a spec may sit on
either side. The `relation` event records actor `agent` and the agent's name in
its body when an agent makes the change.

The [capability matrix](capability-matrix.md) records every CLI, MCP, and HTTP
operation and marks the human-only and agent-only rows. Browser session and
passkey ceremonies, the browser SSE stream, and the GitHub webhook remain
transport-surface-only and are not MCP tools.

Successful results are the payload as pretty-printed JSON in a single text
content block. A service error becomes a text block of `<code>: <message>` with
`isError: true`, for example `not_authenticated: ...` or `agent_busy: ...`.
Invalid tool input fails zod validation before the handler runs and comes back as
an error result: `Input validation error: Invalid arguments for tool <name>: ...`.

## Agent skills

`skills/` holds three public, installer-facing agent skills for agents that use
Curved:

| Skill | Use it when |
|---|---|
| `curved-agent` | Work a Curved issue through MCP: full twenty-four-tool catalog, ready queue, claim, comment, review, block, release, and project/feature planning. |
| `curved-cli` | Run Curved commands from a shell: projects, features, issues, agent setup, queue commands, `git-branch`, `--json`. |
| `curved-api` | Call the HTTP API and SSE stream directly with a `crv_` bearer token. |

Install them with the [skills](https://skills.sh) CLI:

```sh
npx skills add DietKyle956/Curved --list
npx skills add DietKyle956/Curved --all
```

Or copy `skills/<name>` into your agent's skill directory, for example
`~/.omp/agent/skills/` or `.claude/skills/`. The skills are generic: they use
`DATABASE_URL` and `CURVED_AGENT_TOKEN` (or `CURVED_UI_TOKEN` for a human
operator, which takes precedence in stdio MCP and is read from the process
environment only, not the working-directory `.env`) for the local CLI and MCP, or
`CURVED_BASE_URL` and `CURVED_AGENT_TOKEN` for HTTP. They contain no hostnames,
tokens, or local paths.
