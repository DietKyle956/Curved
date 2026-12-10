# 03 - MCP parity

Status: implemented (B6 landed). `curved mcp` is the Rust stdio MCP server:
wire-compatible with the former TypeScript implementation, serving the twelve
tools over stdio from the single `curved` binary with the same environment
contract. The React SPA and HTTP API are untouched by this phase. The Node
adapter (`src/adapters/mcp/`, `src/composition/mcp.ts`, the pre-port Node MCP adapter command) survives
only as the legacy parity oracle until CRV-50 retires Node.

Evidence: `src/adapters/mcp/{tools,server}.ts`, `src/composition/mcp.ts`,
`test/mcp.test.ts`, `scripts/acceptance.mjs`, `docs/clients.md`,
`skills/curved-agent/SKILL.md`, installed `@modelcontextprotocol/server` 2.4.0
(`package.json:37`) and `zod` 4.6.7 (`package.json:45`). Frames marked
"observed" were captured by running the current entry point with a raw NDJSON
client.

## 0. Non-negotiables
| Item | Contract | Evidence |
|---|---|---|
| Count | Exactly 12 tools, no `move_feature` or `move_issue` | `AGENTS.md:54`, `docs/clients.md:121`, `test/mcp.test.ts:20-33`, `scripts/acceptance.mjs:40-53` |
| Names and order | `add_relation`, `claim_next`, `comment`, `create_feature`, `create_issue`, `get_issue`, `list_features`, `list_ready`, `mark_blocked`, `release_claim`, `remove_relation`, `submit_for_review` | the retired Node MCP server module (lines 60-185) |
| Success | One text block, `JSON.stringify(payload, null, 2)`, no `isError`; error text `Input validation error: Invalid arguments for tool <name>: ...` for bad input | `src/adapters/mcp/tools.ts:124-149`, `test/mcp.test.ts:186-189`, `:1221-1239` |
| Service error | One text block `<code>: <message>` and `isError:true` | `src/adapters/mcp/tools.ts:130-137`, `docs/clients.md:131-135` |
| Unknown tool | JSON-RPC `-32602`, `Tool <name> not found`; not a tool result | observed probe |
| Identity | `CURVED_AGENT_TOKEN` string read once at startup; the agent row is looked up on every call; actor is `agent` | `src/composition/mcp.ts:12,19`, the retired Node MCP server module (lines 43-52), `src/adapters/mcp/tools.ts:152-263` |
| Transport | Direct Postgres via `DATABASE_URL`; stdout is protocol-only NDJSON, stderr for diagnostics | `docs/clients.md:47-56`, `test/mcp.test.ts:435-444` |

## 1. Transport contract
The reference entry point was the pre-port Node MCP adapter command, which launched the retired TypeScript server module
(`package.json:49-50`); the implementation is the single `curved` binary's `mcp` subcommand (one of the
six reserved words `serve`, `migrate`, `mcp`, `healthcheck`, `version`, `hmac`), with the same
environment contract, installed as `curved mcp`. There is no separate `curved-mcp` executable;
`curved-mcp` below is the crate name only.

| Concern | Current behavior (to reproduce) |
|---|---|
| Framing | Newline-delimited JSON, UTF-8, one message per line; trailing `\r` stripped; buffer cap 10 MiB |
| Malformed lines | A line whose `JSON.parse` throws `SyntaxError` is skipped silently. A valid-JSON line that fails the JSON-RPC message schema throws a non-`SyntaxError`; the transport reports it through `onerror`, which writes one `curved mcp: <message>\n` stderr line and continues reading. A buffer that would exceed 10 MiB throws, reports through `onerror`, and closes the transport (`node_modules/@modelcontextprotocol/server/dist/stdio.mjs:44-60,81-88`, `src-DdvbAHrR.mjs:7170-7205`). |
| Encoding | Compact JSON on the wire, no Content-Length headers; request ids echoed unchanged |
| Protocol | Legacy `initialize` accepts `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`, `2024-10-07`; a requested supported version is echoed; an unsupported `protocolVersion` falls back to `2025-11-25` (the first legacy supported version), not an error (`node_modules/@modelcontextprotocol/server/dist/mcp-oHn3ureC.mjs:1166-1171`, `node_modules/@modelcontextprotocol/core/dist/schemas-DscsoNZN.mjs:4-10`) |
| Capabilities | `{"tools":{"listChanged":true}}` |
| Identity | `{"name":"curved","version":"0.0.0"}` |
| Notifications | `notifications/initialized` accepted and ignored; no startup notifications |
| Diagnostics | `curved mcp: <message>` on stderr only (`src/composition/mcp.ts:22-24`) |
| Shutdown | stdin EOF, `SIGINT`, or `SIGTERM` closes transport and pool; exit 0 |
| Config | `loadConfig()` reads `.env` from cwd without overriding set variables; `DATABASE_URL` defaults to `postgres://curved:curved@127.0.0.1:55432/curved`; `CURVED_AGENT_TOKEN` defaults to `""` (`src/composition/config.ts:126-140`) |
| Modern era | SDK 2.4.0 also knows `2026-07-28` / `server/discover`; Curved's gates never use it |

Lifecycle frames, observed and used by `scripts/acceptance.mjs:1383-1394`:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curved-acceptance","version":"0.0.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{"listChanged":true}},"serverInfo":{"name":"curved","version":"0.0.0"}},"jsonrpc":"2.0","id":1}
```

Acceptance does not wait for the initialize response before sending `tools/list`,
so the read loop must stay ordered. The MCP test waits and asserts
`protocolVersion` is a string (`test/mcp.test.ts:396-411`).

`tools/list` entries have exactly `{name,title,description,inputSchema}`.
Undefined SDK fields (`annotations`, `outputSchema`, `icons`, `execution`,
`_meta`) are dropped during serialization.

### 1.1 Token resolution and ordering

`resolveAgentFromToken` trims the token, then:

| Case | Text |
|---|---|
| Blank token | `not_authenticated: no agent token: set CURVED_AGENT_TOKEN to a token created with "curved agent add <name>"` |
| Unknown token | `not_authenticated: agent token is not valid` |

Sources: the retired Node MCP server module (lines 43-52), `src/application/agents.ts:25-35`.
The token **string** is read once at startup (`src/composition/mcp.ts:12,19` ->
`src/composition/config.ts:136`); only the agent row lookup (`authenticateAgent` ->
`findByTokenHash`) runs on every call, so deleting the agent row starts failing calls. Do not
re-read the environment per call and do not cache the lookup.

Observable order: unknown tool is rejected before auth; JSON-Schema/zod
validation runs before auth; auth runs before the service. A blank token with
`priority:5` returns the validation error, while a syntactically valid key
returns `not_authenticated` first.

## 2. `tools/list` inventory
Titles and descriptions are verbatim public surface.

| Name | Title | Description |
|---|---|---|
| `add_relation` | Add Blocking Relation | Record that the blocking issue blocks the blocked issue and return the blocked issue. Works on any existing issue in any project; no claim is required. |
| `claim_next` | Claim Next Issue | Claim the highest-priority ready issue for the authenticated agent and return the issue with its timeline. |
| `comment` | Comment on Issue | Append a comment event to an issue. |
| `create_feature` | Create Feature | Create a planned feature in a project and return it. |
| `create_issue` | Create Issue | Create an issue in a project and return the new issue. |
| `get_issue` | Get Issue | Read one issue by key together with its event timeline. |
| `list_features` | List Features | List a project's numbered features in number order, optionally filtered by status. |
| `list_ready` | List Ready Issues | List ready issues, optionally for one project, plus the authenticated agent's active claims (one per occupied project). |
| `mark_blocked` | Mark Issue Blocked | Block the authenticated agent's claimed issue with a reason, return it to Todo, and clear the claim. |
| `release_claim` | Release Claim | Release the authenticated agent's claim and return the issue to the ready backlog. |
| `remove_relation` | Remove Blocking Relation | Remove the blocking relation from the blocking issue to the blocked issue and return the blocked issue. |
| `submit_for_review` | Submit for Review | Submit the authenticated agent's claimed issue for review with a summary. |

### 2.1 Exact input schemas

Emitted by zod 4.6.7 with `target: draft-2020-12, io: input`
(`src/adapters/mcp/tools.ts:29-101`). Keep `$schema`, the capture groups, the
absence of `required` when all fields are optional, and the absence of
`default`. Key order is not semantic.

```json
add_relation: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"blocked":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"blocking":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["blocked","blocking"]}
claim_next: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"}}}
comment: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"body":{"type":"string","minLength":1}},"required":["key","body"]}
create_feature: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"title":{"type":"string","minLength":1,"maxLength":200},"description":{"type":"string"}},"required":["project","title"]}
create_issue: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"title":{"type":"string","minLength":1,"maxLength":500},"description":{"type":"string"},"priority":{"type":"integer","minimum":1,"maximum":4},"parent":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["project","title"]}
get_issue: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["key"]}
list_features: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"status":{"type":"string","enum":["planned","in_progress","done"]}},"required":["project"]}
list_ready: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"}}}
mark_blocked: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"reason":{"type":"string","minLength":1}},"required":["key","reason"]}
release_claim: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["key"]}
remove_relation: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"blocked":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"blocking":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["blocked","blocking"]}
submit_for_review: {"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"summary":{"type":"string","minLength":1}},"required":["key","summary"]}
```

Zod strips unknown properties and does not reject them; explicit `null` for an
optional field is a type error.

## 3. `tools/call` semantics
Every result is the payload below as pretty-printed JSON. `project` absent means
all projects; `project:null` is a schema error.

| Tool | Result | Side effects and invariants |
|---|---|---|
| `add_relation` | `Issue` (blocked) | Inserts `blocking` blocks `blocked`; idempotent. Agent event body `{"blocking":"X","blocked":"Y","agent":"<name>"}`. Self relation `validation`; unknown key `not_found`; no claim needed; specs and cross-project keys allowed. |
| `claim_next` | `Timeline` for the claim, read as the agent | Sets `in_progress`, `claimed_by`, appends `claim`; skips occupied projects, blocked issues, specs, and `blockedBy` issues not `done`. Errors `agent_busy`, `no_ready_issue`. |
| `comment` | `IssueEvent` | Trims body, rejects empty, appends `comment` as `agent`; another agent's claim yields `forbidden_transition`. |
| `create_feature` | `Feature` | Next number, `planned`, `allowedTransitions:["in_progress"]`; title 1..200 after trim. |
| `create_issue` | `Issue` | Status `backlog`, priority default 3, `isSpec:false`; parent must be in the same project; `created` event has `actorType:"agent"` but no agent name because the handler discards the resolved name (`src/adapters/mcp/tools.ts:193-203`). |
| `get_issue` | `Timeline` | Read-only; specs readable with `allowedTransitions:[]` for agents; `TAC-014` canonicalizes to `TAC-14`. |
| `list_features` | `{features:[...]}` | Read-only, number order, optional status; still authenticates although the name is discarded (`:210-218`). |
| `list_ready` | `{ready,busy}` | Read-only; `busy` is active claims in project-key then issue-number order, scoped by `project`; specs/archived excluded. |
| `mark_blocked` | `Issue` | Own claim and `in_progress` only; sets `todo`, clears claim, trimmed reason 1..2000, `blocked` event body is the reason. |
| `release_claim` | `Issue` | Own claim and `in_progress` only; sets `todo`, clears claim, `release` event. Fails from `in_review`. |
| `remove_relation` | `Issue` (blocked) | Deletes the edge; idempotent; event body adds `"removed":true`. |
| `submit_for_review` | `Issue` | Own claim and `in_progress` only; keeps claim, sets `in_review`, `review_submitted` body is the trimmed summary. |

Payload fields:

| Type | Fields |
|---|---|
| `Issue` | `id,key,projectId,projectKey,number,title,description,status,isSpec,allowedTransitions,priority,parentId,parentKey,blockedReason,claimedBy,labels,relations{blocks,blockedBy},createdAt,updatedAt` (`src/domain/types.ts:10-35`) |
| `IssueEvent` | `id,issueId,kind,actorType,fromStatus,toStatus,body,createdAt` (`:117-125`) |
| `IssueRef` | `key,title,status` (`:38-42`) |
| `Timeline` | `issue,events,children` (`src/application/issues.ts:364-370`) |
| `Feature` | `id,projectId,projectKey,number,title,description,status,allowedTransitions,createdAt,updatedAt` (`:71-86`) |
| `ReadyQueue` | `ready,busy` (`src/application/queue.ts:10-17`) |

Timestamps are ISO-8601 with milliseconds, e.g. `2026-12-06T05:00:00.000Z`.

## 4. Validation and error text

Zod behavior to reproduce:

- Messages follow schema field order; all failing fields are reported, joined
  with `, `. Unknown keys are stripped. Optional absent is fine; `null` is not.
- `minLength`/`maxLength` count **Unicode code points** (zod 4.6.7
  `node_modules/zod/v4/core/checks.js:271-297`), not UTF-16 units and not Rust `char`s. Rust schema
  validation uses `chars().count()` for these checks. Service length bounds use JS `.length`, i.e.
  UTF-16 code units (`src/domain/validation.ts:31-42, 208-215, 276-285`), so Rust domain validation
  uses `encode_utf16().count()`. The layers differ deliberately: a 300-code-point title of 600
  UTF-16 units passes the schema `maxLength: 500` and then fails in the service with
  `issue title must be at most 500 characters, got 600`. Preserve that layering and text; do not
  switch the schema checks to UTF-16.
- Service `.trim()` checks run after schema checks: whitespace-only titles,
  comments, summaries, reasons, and feature titles pass the schema and fail in
  the service.

The wrapper is `Input validation error: Invalid arguments for tool <name>: `,
followed by `<field>: <message>` items. Observed messages:

| Check | Message |
|---|---|
| Missing required string | `Invalid input: expected string, received undefined` |
| Wrong type | `Invalid input: expected string, received number` / `... null`; numbers: `Invalid input: expected number, received string` |
| Non-integer priority | `Invalid input: expected int, received number` |
| Too short/long string | `Too small: expected string to have >=1 characters`; `Too big: expected string to have <=500 characters` (issue title) or `<=200` (feature title) |
| Number bounds | `Too small: expected number to be >=1`; `Too big: expected number to be <=4` |
| Bad enum | `Invalid option: expected one of "planned"|"in_progress"|"done"` |
| Bad project key | `project key must match ^[A-Z][A-Z0-9]{1,9}$` |
| Bad issue key | `issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$` |

The two regex messages are pinned API text and deliberately omit the parsing
capture groups (`src/adapters/mcp/tools.ts:29-42`); do not reuse
`PROJECT_KEY_PATTERN.source` for the MCP message.

Failure shapes:

| Failure | Shape |
|---|---|
| Service error | `{content:[{type:"text",text:"<code>: <message>"}],isError:true}` |
| Validation error | Same shape, text starts `Input validation error: ...` |
| Unknown tool | No result: `{"error":{"code":-32602,"message":"Tool nope not found"}}` |
| Bug thrown in a handler | Tool error text with the raw message; not a supported contract |

Codes: `validation`, `not_found`, `illegal_transition`,
`forbidden_transition`, `agent_busy`, `no_ready_issue`, `duplicate`,
`not_authenticated`, `webhook_not_configured` (`src/domain/errors.ts:1-10`).

Service messages to pin:

| Situation | Text |
|---|---|
| Unknown project | `not_found: project "ZZZ" not found` (`src/application/queue.ts:61-70`, `src/application/features.ts:79`) |
| Unknown issue / parent | `not_found: issue "TAC-99" not found`; `not_found: parent issue "TAC-99" not found` (`src/application/issues.ts:65-72`) |
| Parent in another project | `validation: parent issue "TAC-1" is in project "TAC", not "OPS"` (`:73-84`) |
| Nothing claimable | `no_ready_issue: no ready issue is available for agent "alice"` (`src/application/queue.ts:130-145`) |
| Project held | `agent_busy: agent "alice" already holds issue "TAC-1"`; several: `agent_busy: agent "alice" already holds issues "OPS-1", "TAC-1"` (`:24-38`) |
| Self relation | `validation: issue "TAC-1" cannot block itself` (`src/application/relations.ts:40-47`) |
| Wrong owner | `forbidden_transition: agent "alice" may not review issue "TAC-1" claimed by "bob"` |
| Wrong status | `illegal_transition: issue "TAC-1" cannot be submitted for review from "todo"`; analogous for release and block |
| Whitespace text | `validation: issue title must not be empty`; `comment body must not be empty`; `review summary must not be empty`; `blocked reason must not be empty` |
| Zero number | `validation: issue key "TAC-0" must have a number of at least 1, got 0` (`src/domain/keys.ts:18-26`) |

Trim and bound sources: `src/domain/validation.ts:33-65`, `:207-235`,
`:251-295`.

## 5. Rust design

### 5.1 Recommendation: `rmcp` 3.12.1, pinned
Use the official SDK, pinned exactly:

```toml
# illustrative
rmcp = { version = "=3.12.1", default-features = false, features = ["server", "transport-io"] }
serde = { version = "1", features = ["derive"] }
serde_json = { version = "1", features = ["preserve_order"] }
```

Rationale: the protocol has legacy `initialize` and modern `server/discover`
eras, version negotiation, per-era result projection, framing, and graceful
close. `rmcp` 3.12.1 implements both; a hand-rolled loop would reproduce a state
machine larger than the twelve handlers. A hand-rolled server is fallback only
if `rmcp` blocks an exact frame.

Do not use `#[tool_router]` with `Parameters<T>`: it maps serde failures to
JSON-RPC `-32602` (`failed to deserialize parameters: ...`), which neither
matches the TS `isError` result nor enforces regex/length rules. Accept
`JsonObject`, validate explicitly, then deserialize.

### 5.2 Module boundary
`curved-core` holds domain + application use cases, `ServiceError`, and payload
structs, with no MCP/HTTP types. `curved-postgres` owns ports, pool,
transactions, migrations. `curved-mcp` owns the tool table, schemas, validation,
`ServerHandler`, and stdio lifecycle. `curved-cli` (first) and `curved-http`
(later) call the same core use cases. MCP must not reimplement claim,
transition, relation, or feature logic.

### 5.3 Schemas and validation
Store the 12 schemas as raw JSON literals, parsed once into
`Tool.input_schema` (`Arc<JsonObject>`). The `$schema` key, optional-field
shape, capture-group pattern, and pinned message make derived `schemars` output
a post-processing liability, so derived schemas are rejected. A
`ToolSpec { name, title, description, schema }` with `&'static str` fields is
enough.

Write one validator per tool (or one table-driven validator) returning
`Vec<String>` in schema field order, implementing section 4 exactly. Use serde
structs only after validation; do not add `deny_unknown_fields`, because zod
strips unknown keys.

### 5.4 Dispatch and error mapping
```rust
// illustrative
fn tool_ok<T: serde::Serialize>(payload: &T) -> CallToolResult;
fn tool_err(error: &ServiceError) -> CallToolResult;
fn tool_validation(name: &str, issues: &[String]) -> CallToolResult;
async fn call_tool(&self, params: CallToolRequestParams, _ctx: RequestContext<RoleServer>)
    -> Result<CallToolResponse, McpError>;
```

`call_tool` order: (1) match name, unknown ->
`Err(ErrorData::invalid_params(format!("Tool {name} not found"), None))`;
this must be `-32602`, not `-32601`. (2) take `arguments` or `{}`. (3) validate;
on issues return `Ok(tool_validation(...).into())`. (4) resolve agent; on failure
return `Ok(tool_err(...).into())`. (5) run the use case. (6) pretty-print and
return one text block.

Do not stop at `CallToolResult::success`: it sets `is_error:Some(false)` while
TS omits the field. Clear `is_error`. `rmcp` clears `result_type` for pre-2026
peers; assert that.

`list_tools` returns the 12 definitions in fixed order. `get_tool` may return
the same definitions, but the call path must not add automatic schema
validation on top of the explicit validator.

### 5.5 Shared application layer
Both adapters call the same use cases and share `ServiceError`. Differences are
only at the edge: MCP authenticates with the agent token read once at startup and looks up the agent
row per call, then emits `<code>: <message>` text with `isError:true`; HTTP uses cookie/UI/`crv_`
auth, the shared status-code table, and a JSON body. MCP must not grow a second copy
of status, claim, relation, or feature rules.

### 5.6 Lifecycle
Use `rmcp::transport::stdio()` + `service.serve(...)`; close on stdin EOF. Add
`tokio::select!` for `SIGINT`/`SIGTERM`, drop the service, close the pool, exit
0. Diagnostics go to stderr with the `curved mcp: ` prefix. Never print the
token, database URL, or SQL. The transport must match section 1 exactly: skip
`SyntaxError` lines, report valid-JSON non-RPC lines through one stderr line and
continue, close on a buffer over 10 MiB, and fall back to `2025-11-25` for an
unsupported `protocolVersion`. Verify these against the raw-stdio harness, not
just the happy path.

### 5.7 Deltas to avoid
- Do not record the agent name in `create_issue`; TS does not.
- Do not add `move_feature` or `move_issue`.
- Do not cache the agent-row lookup across calls (the token string itself is read once at startup).
- Do not emit `isError:false`; do not drop `$schema`.
- Do not change tool titles or descriptions; clients and skills quote them.
- Do not use `METHOD_NOT_FOUND` for an unknown tool.

## 6. Parity harness
Implemented state: `test/parity/mcp.test.ts` replays the checked-in
`test/parity/golden/mcp.json` through the Rust `curved mcp` process (default
`target/release/curved` + `["mcp"]`); the transcript was recorded from the Rust
implementation and reviewed, and `npm run parity:generate` rewrites it from that
implementation. `CURVED_MCP_BIN`/`CURVED_MCP_ARGS` still point the harness at
another process, e.g. `node` + `src/composition/mcp.ts` for the legacy oracle.
The differential design below records how the Rust implementation was validated
before the cutover; the Rust-recorded transcript is now the guard.

Raw NDJSON runner modeled on `startRawServer` (`test/mcp.test.ts:246-374`).
Spawn TS and Rust with identical env and two identically seeded throwaway
databases (mutations change sequences); reset and replay if one DB is used.
Write one JSON per line; fail on non-JSON stdout; correlate by `id`; capture
stderr; close stdin and assert exit 0 within 15 s
(`scripts/acceptance.mjs:1660-1670`).

| Case | Assertion |
|---|---|
| `initialize` 2025-06-18 + `tools/list` | Exact version/capabilities/serverInfo; parsed list equality; 12 names; fixed order; no `move_feature` |
| `list_ready` all/project/unknown | Ready, busy, filter, `not_found` |
| `claim_next`, claim again, empty queue | Timeline, `agent_busy` naming held key, `no_ready_issue` |
| `comment`, `submit_for_review`, `mark_blocked`, `release_claim` | Status/claim/event effects; whitespace service errors |
| `add_relation` / `remove_relation` | Payload, idempotency, event bodies, self/unknown errors |
| `create_feature` / `list_features` | Numbering, `planned`, filter, unknown project |
| `create_issue` / `get_issue` | Defaults, parent, `created` event, spec transitions |
| Unknown tool | `-32602` / `Tool <name> not found` |
| Invalid input per validator family | Exact `Input validation error: ...` text, `isError:true` |
| Blank/unknown token | Exact hint text; `agent token is not valid` |
| Transport framing | Bad-JSON line skipped silently; valid-JSON non-RPC line produces one `curved mcp:` stderr line and the next valid request still succeeds; unsupported `protocolVersion` negotiates `2025-11-25` |

Normalization: parse JSON and recursively sort keys for `tools/list`; compare
values and array order. For results, parse the text block and compare; normalize
`id`/`createdAt`/`updatedAt` only if sequences differ, keep `key`, `number`,
`projectKey`, and relations exact; compare error text exactly; on success assert
`isError` and `structuredContent` are absent.

Keep canonical TS `tools/list` as a golden file (e.g.
`docs/rust-rewrite/fixtures/mcp-tools-list.json`, created by the harness, not
this task) so schema drift is reviewable. Point the existing acceptance `mcp`
leg (`scripts/acceptance.mjs:1284-1672`) at the Rust binary behind a transitional
`CURVED_MCP_BIN` switch and keep the expected-name list.

## 7. Risks and decisions

| Item | Risk or decision |
|---|---|
| Blank-token hint | Resolved at B6: the hint names `curved agent add <name>` (section 1.1); tests only require `not_authenticated` and `CURVED_AGENT_TOKEN` (`test/mcp.test.ts:1157-1170`); `docs/clients.md` and the skill were updated. |
| Zod message drift | `Too big`, `Too small`, `Invalid option` are zod 4.6.7 wording; pin in validator and golden transcript. |
| `$schema` / key order | Keep `$schema`; compare canonical JSON. Byte parity would require `preserve_order` plus TS order. |
| rmcp defaults | Clear `is_error:Some(false)` from `CallToolResult::success`; use `INVALID_PARAMS` (-32602), not the trait's `METHOD_NOT_FOUND`, for unknown tools. |
| Behavior preservation | Keep the missing `create_issue` agent name and the per-call agent-row lookup (token string fixed at startup); changing either alters the event contract or deletion behavior. |
| Modern protocol | `rmcp` may serve `server/discover`/2026-07-28, but the served handshake versions are pinned to the five legacy revisions, so a 2025-06-18 `initialize` stays exact. `rmcp` has no `2024-10-07` constant, so the server registers that wire string explicitly and echoes it like TypeScript; an unknown version such as `1999-01-01` falls back to `2025-11-25`, pinned in the Rust golden. Response envelope key order is rmcp's and is not semantic; the harness sorts `tools/list` keys and the regenerated transcript was reviewed. |

Resolved at B6: the blank-token hint names `curved agent add <name>`; serverInfo
stays `{"name":"curved","version":"0.0.0"}`; the MCP golden transcript is
recorded from the Rust implementation, reviewed like code, and replayed against
Rust, with the Node oracle still selectable through
`CURVED_MCP_BIN`/`CURVED_MCP_ARGS` until CRV-50.
