# 09 - SPA to backend wire contract

Planning document for the Rust rewrite. The React SPA in `web/src` ships unchanged, so the Rust backend MUST be byte-compatible with the JSON the TypeScript server emits today: same key casing, same nullability, same enum spellings, same status codes, same SSE frames. This doc is the checklist for that boundary. It contains no implementation code; the Rust snippets are illustrative.

Evidence: `src/adapters/http/app.ts` (routing and response construction), `src/application/*` (DTO builders), `src/adapters/postgres/repositories/*` (column to `camelCase` mapping and ordering), `web/src/adapters/api-client.ts`, `web/src/application/workspace.ts`, `web/src/domain/types.ts`, `docs/api.md`. Line numbers refer to the current tree.

**Rule of thumb:** if the SPA reads it, and the Rust value differs (renamed, missing, stringified, or timezone-shifted), the UI breaks without a type error at runtime, because `request<T>` casts the parsed body with no validation (`web/src/adapters/api-client.ts:28-86`).

## 1. Non-negotiables

- JSON keys are `camelCase` everywhere; the database owns `snake_case` and only repositories translate (`src/adapters/postgres/repositories/projects.ts:56-72`).
- Every response field is present. Optional means `null`, never omitted: `parentId`, `parentKey`, `blockedReason`, `claimedBy`, `archivedAt`, `priority` (project), `startDate`, `targetDate`, `fromStatus`, `toStatus`, event `body`, `lastUsedAt`, `rpId`, and the agent `name` on a human actor.
- Ids, `number`, `priority`, `nextNumber`, and every progress count are JSON numbers, not strings.
- Keys: project keys match `^[A-Z][A-Z0-9]{1,9}$`; issue keys are `<PROJECT>-<number>` with an
  uppercase project and no zero padding (`TAC-14`, never `TAC-014`), number at least 1
  (`src/domain/keys.ts:3-4`). Paths carry them percent-encoded; the server decodes one segment.
- `createdAt`/`updatedAt`/`archivedAt`/`lastUsedAt` are JS `toISOString()` output: `YYYY-MM-DDTHH:MM:SS.sssZ` (UTC, exactly three millisecond digits, `Z`). `startDate`/`targetDate` are date-only `YYYY-MM-DD` (`src/domain/types.ts:17-32`, `src/adapters/postgres/repositories/projects.ts:5-8`).
- `null` in a PATCH body clears a nullable field; an omitted key leaves it alone. The SPA relies on this for priority and dates (`web/src/ui/ProjectDialog.tsx:107-109`).
- Errors are `{"error":{"code":...,"message":...}}` with the status map in `src/adapters/http/errors.ts:5-14`. The SPA branches on **401 only** (`web/src/application/errors.ts:20-22`); every other status becomes a toast with `message`.
- The API sends **no CORS headers** (`docs/api.md:232-234`); the SPA always runs same-origin against the same process.

## 2. Illustrative Rust serde shape

```rust
// Illustrative only. Response structs: no skip_serializing_if, so None -> null.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectDto {
    id: i64, key: String, name: String, summary: String, description: String,
    status: ProjectStatus, priority: Option<u8>,
    start_date: Option<String>,  // "YYYY-MM-DD"
    target_date: Option<String>,
    archived_at: Option<String>, // RFC3339 millis, UTC
    next_number: i32,
    created_at: String, updated_at: String,
    progress: ProjectProgress,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Status { Backlog, Todo, InProgress, InReview, Done }
```

- `Priority` is a `u8` validated to `1..=4`, never an enum: the wire carries `3`, not `"normal"` (`src/domain/status.ts:19-20`, `:42`).
- `ProjectStatus` needs an explicit `#[serde(rename = "canceled")] Canceled`; `snake_case` alone would be correct for the rest.
- Request structs: every field `Option<T>` (absent allowed), unknown fields **ignored** (the current server ignores them), except the explicit rejects `key` on project PATCH and `project` on issue PATCH (`src/adapters/http/app.ts:471-590`, `:596-660`).
- PATCH nullability needs double-option semantics, e.g. `#[serde(default, with = "serde_with::rust::double_option")] priority: Option<Option<u8>>`. A plain `Option<u8>` cannot distinguish "absent" from "null", which would make clearing a priority or date impossible.
- Dates on the way in are validated strings, not `chrono` in DTOs, if the service layer keeps the existing validation messages (`validation.ts`).

## 3. Endpoints

Auth column: H = human session/bearer, A = agent bearer, N = none. Body fields marked `?` are optional; `null` marks fields where JSON `null` is meaningful. Status is the success status; everything else is the error envelope.

### 3.1 Identity, sessions, passkeys

| Method + path | Auth | Request | Success | Response | SPA caller |
|---|---|---|---|---|---|
| `GET /api/me` | H/A | none | 200 | `{actor}` | `me()` boot probe |
| `POST /api/session` | N | `{token: string}` required | 200 | `{actor}`, `set-cookie` | `signIn()` |
| `DELETE /api/session` | H/A | none (body ignored) | 204 | no body, clears cookie | `signOut()` |
| `GET /api/passkeys/available` | N | none | 200 | `{available, otherDomain}`, `cache-control: no-store` | boot probe |
| `GET /api/passkeys` | H | none | 200 | `{passkeys: PasskeySummary[]}` | passkeys dialog |
| `POST /api/passkeys/options` | H | empty body | 200 | `{challengeId, options}` registration JSON | `startPasskeyRegistration()` |
| `POST /api/passkeys` | H | `{challengeId, nickname?, response: object}` | 201 | `{passkey}` | `finishPasskeyRegistration()` |
| `DELETE /api/passkeys/:id` | H | none | 204 | no body | `deletePasskey()` |
| `POST /api/session/passkey/options` | N | empty body | 200 | `{challengeId, options}` assertion JSON | `startPasskeyLogin()` |
| `POST /api/session/passkey` | N | `{challengeId, response: object}` | 200 | `{actor}`, `set-cookie` | `finishPasskeyLogin()` |

`actor` is `{type: "human"|"agent", name: string|null}`; a human always has `name: null`, an agent carries its name (`src/adapters/http/auth.ts:11-14`, `:129-157`). `available.otherDomain` is a **count** of credentials bound to another RP id or legacy rows without one (`src/application/passkeys.ts:54-61`).

`challengeId` is a 32-character base64url nonce, the same shape as the session cookie value (`src/adapters/token-codec.ts:8-24`). `options` is serialized `@simplewebauthn/server` JSON and is passed back to `@simplewebauthn/browser` untouched (`web/src/adapters/passkeys.ts:14-30`). See section 7.3 for the exact fields that must survive.

### 3.2 Projects

| Method + path | Auth | Request | Success | Response | SPA caller |
|---|---|---|---|---|---|
| `GET /api/projects` | H/A | query `includeArchived=true` (exact lowercase `true`) | 200 | `{projects: Project[]}` key-ascending | `projects()` always sends it |
| `POST /api/projects` | H | `{key, name, summary?, description?, status?, priority?: int|null, startDate?: string|null, targetDate?: string|null}` | 201 | `{project}` | create dialog |
| `GET /api/projects/:key` | H/A | none | 200 | `{project}` | unused by the SPA |
| `PATCH /api/projects/:key` | H | any subset of `name, summary, description, status, priority, startDate, targetDate, archived`; `priority`/dates accept `null`; a `key` field is 400 | 200 | `{project}` | edit, archive, restore |
| `DELETE /api/projects/:key` | H | `{confirmKey: string}` must equal `:key` | 204 | no body | delete dialog |

`includeArchived` is a string compare against `"true"`; anything else, including `1` or `TRUE`, means false (`src/adapters/http/app.ts:471-497`). The SPA always requests `true` and filters client-side on `archivedAt` (`web/src/application/workspace.ts:289-313`).

`Project` schema: `id`, `key`, `name`, `summary`, `description` (strings, may be empty), `status` (project-status enum), `priority` (1-4 or `null`), `startDate`/`targetDate` (date-only or `null`), `archivedAt` (ISO or `null`), `nextNumber` (number, currently unused by the UI), `createdAt`, `updatedAt`, `progress`. Order is `key asc` (`src/adapters/postgres/repositories/projects.ts:142-150`).

### 3.3 Features

| Method + path | Auth | Request | Success | Response | SPA caller |
|---|---|---|---|---|---|
| `GET /api/projects/:key/features` | H/A | optional query `status=planned\|in_progress\|done` | 200 | `{features: ProjectFeature[]}` number-ascending | overview load |
| `POST /api/projects/:key/features` | H/A | `{title, description?}` | 201 | `{feature}` | add feature |
| `PATCH /api/projects/:key/features/:number` | H | `{status}` | 200 | `{feature}` | move feature |

`:number` must be a positive integer literal; a malformed segment is a route 404, not a 400 (`src/adapters/http/app.ts:499-560`). `ProjectFeature` carries `id`, `projectId`, `projectKey`, `number`, `title`, `description`, `status`, `allowedTransitions` (feature-status array, `[]` never), `createdAt`, `updatedAt` (`src/application/features.ts:38-51`).

### 3.4 Issues

| Method + path | Auth | Request | Success | Response | SPA caller |
|---|---|---|---|---|---|
| `GET /api/issues` | H/A | optional `project`, `status` | 200 | `{issues: Issue[]}` `project asc, number asc` | board/queue |
| `POST /api/issues` | H/A | `{project, title, description?, priority?, status?, parent?, spec?}` | 201 | `{issue}` | new issue |
| `GET /api/issues/:key` | H/A | none | 200 | `{issue, events, children}` | issue detail |
| `PATCH /api/issues/:key` | H | subset of `title, description, priority, spec`; a `project` field is 400 | 200 | `{issue}` | edit, mark spec |
| `POST /api/issues/:key/transition` | H/A | `{to, body?}` | 200 | `{issue}` | move, drag/drop |
| `POST /api/issues/:key/comments` | H/A | `{body}` | 201 | `{event}` | comment |
| `POST /api/issues/:key/labels` | H | `{labels: string[]}` replaces the set | 200 | `{issue}` | labels |
| `POST /api/issues/:key/relations` | H/A | `{blocking}`; `:key` is the blocked issue | 200 | `{issue}` | relation add |
| `DELETE /api/issues/:key/relations/:blocking` | H/A | none | 200 | `{issue}` | relation remove |
| `POST /api/issues/:key/unblock` | H | body read and ignored, empty allowed | 200 | `{issue}` | unblock |
| `POST /api/issues/:key/block` | A | `{reason}` | 200 | `{issue}` | unused by the SPA |
| `POST /api/issues/:key/release` | A | body read and ignored | 200 | `{issue}` | unused by the SPA |

Details that matter:

- An empty JSON body reads as `{}`; a non-empty body without `Content-Type: application/json` is `400 validation`; the media type is compared before any `;` parameters, so `application/json; charset=utf-8` passes (`src/adapters/http/app.ts:255-297`, body limit 1 MiB).
- `POST /api/issues` with `spec: true` is human-only and forces `todo`; a non-`todo` explicit `status` alongside it is 400 (`docs/api.md:114-137`).
- `POST /api/issues` with `spec: false` (the SPA always sends the boolean, `web/src/ui/NewIssueDialog.tsx:81-90`) must behave like an omitted flag.
- `transition` with an empty `body` string stores `body: null` on the event (`src/application/issues.ts:430-460`).
- `labels` validation and relation idempotency are service behavior; the response is still the full `{issue}` with fresh `labels`/`relations`.
- `GET /api/issues` with an unknown `project` yields 404, not an empty list (`src/application/issues.ts:133-161`).

### 3.5 Queue and claims

| Method + path | Auth | Request | Success | Response | SPA caller |
|---|---|---|---|---|---|
| `GET /api/ready` | H/A | optional `project` | 200 | `{ready: Issue[], busy: string[]}` | queue page |
| `POST /api/claims/next` | A | optional `project`; empty body | 201 | `{issue}` | unused by the SPA |

`busy` lists the reading agent's active issue keys scoped to the project filter, in claim order; it is `[]` for a human (`src/application/queue.ts:78-97`). `GET /api/ready` returns the raw queue object, not wrapped. Ready ordering is `priority asc, number asc, key asc` (`src/adapters/postgres/repositories/issues.ts:254-275`), excludes specs, archived projects, blocked rows, and rows with a non-`done` blocker.

### 3.6 Streaming and non-SPA routes

| Method + path | Auth | Response |
|---|---|---|
| `GET /api/events` | session cookie only | `text/event-stream`; see section 7.2 |
| `POST /webhooks/github` | `x-hub-signature-256` HMAC | `{ok:true}` or `{ok:true, ignored:true}`; never used by the SPA |
| anything else under `/api` | none | `404` `{error:{code:"not_found",message:"route not found"}}` |
| non-`/api` `GET`/`HEAD` | none | SPA from the Rust static handler (`CURVED_WEB_DIST`, debug `web/dist`, or the embedded release build), else `index.html` |

## 4. Response object schemas

Required means the key MUST be present. `TS` is the consuming interface.

| Object | Fields (type) | TS |
|---|---|---|
| `Actor` | `type: "human"\|"agent"`, `name: string\|null` | `Actor`, `types.ts:12-15` |
| `ProjectProgress` | `total: number`, `done: number`, `byStatus: {backlog,todo,in_progress,in_review,done: number}` (all five keys, zeros allowed) | `types.ts:34-38` |
| `Issue` | `id, projectId, number` numbers; `key, projectKey, title, description` strings; `status` status enum; `isSpec` bool; `allowedTransitions` status enum array; `priority` 1-4 number; `parentId` number\|null; `parentKey` string\|null; `blockedReason` string\|null; `claimedBy` string\|null; `labels` string[] sorted; `relations: {blocks: string[], blockedBy: string[]}`; `createdAt, updatedAt` ISO | `types.ts:62-82` |
| `IssueRef` | `key, title, status` | `types.ts:84-88` |
| `IssueEvent` | `id, issueId` numbers; `kind` event-kind enum; `actorType` actor enum; `fromStatus, toStatus` status enum\|null; `body` string\|null; `createdAt` ISO | `types.ts:90-99` |
| `IssueTimeline` | `{issue: Issue, events: IssueEvent[], children: IssueRef[]}`; events `id asc`, children `number asc` | `types.ts:101-105` |
| `ReadyQueue` | `{ready: Issue[], busy: string[]}` | `types.ts:107-111` |
| `ProjectList` | `{projects: Project[]}` | `types.ts:113-115` |
| `PasskeySummary` | `id: string` (credential id, base64url), `nickname: string`, `deviceType: "singleDevice"\|"multiDevice"`, `backedUp: bool`, `createdAt` ISO, `lastUsedAt` ISO\|null, `rpId` string\|null, `usable` bool | `types.ts:117-126` |
| `ProjectFeature` | `id, projectId, number` numbers; `projectKey, title, description` strings; `status` feature enum; `allowedTransitions` feature enum array; `createdAt, updatedAt` ISO | `types.ts:140-151` |

Enum spellings (exact, all lowercase):

| Type | Values |
|---|---|
| `Status` | `backlog`, `todo`, `in_progress`, `in_review`, `done` |
| `ProjectStatus` | `backlog`, `planned`, `in_progress`, `paused`, `completed`, `canceled` |
| `FeatureStatus` | `planned`, `in_progress`, `done` |
| `EventKind` | `created`, `status`, `comment`, `claim`, `release`, `review_submitted`, `blocked`, `unblocked`, `labels`, `relation`, `spec` |
| `ActorType` | `agent`, `human`, `git`, `system` |
| `Priority` | numbers `1`-`4` |
| `deviceType` | `singleDevice`, `multiDevice` |

`src/domain/status.ts:6-38`, `src/domain/features.ts:5-6`, `src/application/passkeys.ts:36-46`.

## 5. Per-viewer and derived fields

These are computed per request identity and MUST NOT be cached or precomputed into a shared row:

- `allowedTransitions` depends on the caller (human vs agent vs git), on `claimedBy`, and on `isSpec` (`src/application/issue-read-model.ts:8-38`). The board uses it to gate drag/drop (`web/src/ui/Board.tsx:399-402`); a wrong list silently disables moves or offers illegal ones.
- `busy` depends on the agent identity and the `project` filter.
- `progress` counts issues whose `is_spec = false`; `total` includes every status and `byStatus` carries all five keys even at zero (`src/adapters/postgres/repositories/projects.ts:10-18`, `:74-86`). The SPA renders `progress.done/progress.total` and per-status counts.
- `relations.blocks` holds keys this issue blocks; `blockedBy` holds keys blocking it. Both are arrays of issue keys, ascending.
- `labels` is ascending by name; label replacement is whole-set.

Event bodies the UI parses (stored strings, not JSON objects in the envelope):

- `labels`: `{"labels":["a","b"]}` sorted (`src/application/labels.ts:51`). The UI also tolerates a bare array (`web/src/domain/presentation.ts:343-360`).
- `relation`: `{"blocking":"X","blocked":"Y"}` and `{"blocking":"X","blocked":"Y","removed":true}`, with `"agent":"<name>"` appended for an agent actor (`src/application/relations.ts:72`, `:146`).
- `status` events carry no body; the UI renders `fromStatus`/`toStatus`.
- `blocked` carries the reason, `spec` carries `"marked as spec"`/`"unmarked"`, `comment` carries markdown, `review_submitted` carries the summary.

## 6. SPA runtime assumptions

| Assumption | Evidence | Consequence for Rust |
|---|---|---|
| Same-origin relative `fetch`, `credentials: "same-origin"`, no `Authorization` header ever set | `api-client.ts:28-51` | Cookie auth must work for every `/api` call; no CORS; do not require a bearer |
| 204 means "no body"; the client does not read it | `api-client.ts:54-56` | `DELETE` routes MUST be 204, not 200 with `{}` |
| Any 2xx with a body is JSON-parsed; empty/garbage body becomes `null` and surfaces later as a TypeError | `api-client.ts:58-86` | Never return 200 with an HTML error page |
| 401 is the only status that flips the SPA to anonymous and clears state | `web/src/application/errors.ts:20-22`, `workspace.ts:241-268` | A stale/invalid session MUST be 401; 403 hides the problem behind a toast |
| SSE path is `/api/events`; only `issues_changed` is consumed; data is parsed with `parseInt` and compared to `project.id` | `realtime.ts:9-57`, `workspace.ts:469-490` | Emit a bare decimal project id as `data`, no JSON, no prefix |
| SSE reconnect is a 1s client timer after any error; there is no `Last-Event-ID` replay | `realtime.ts:11`, `:58-81` | Frames may be dropped; a fresh connect must start with `ready` |
| Project route ids come from `project.id` (number), not the key | `workspace.ts:469-480` | Keep `Project.id` stable across the rewrite |
| Passkey options are opaque JSON handed to the browser library | `web/src/adapters/passkeys.ts:14-30` | Option JSON must remain `@simplewebauthn` v14 compatible |
| Cookie is `curved_session`, `HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000`, `Secure` only when configured | `src/adapters/http/auth.ts:8`, `:34-56` | Do not add a `Domain` attribute or change the name; login breaks |
| Vite dev proxies `/api` to `127.0.0.1:4747`, so the SPA origin is `:5173` during dev | `web/vite.config.ts:8-13` | Passkey origins must keep both `:4747` and `:5173` |
| Assets: `/assets/*` immutable for a year, everything else `no-cache`; missing build is 503 text | `src/adapters/static/spa.ts:21-30`, `:60-101` | Preserve cache headers; the SPA build has content-hashed asset names |
| Static handler rejects `..`/`.` segments and backslashes with a plain-text 404; unknown non-`/api` paths fall back to `index.html`; `HEAD` returns headers only | `src/adapters/static/spa.ts:47-101` | Rust static layer must do the same or client routing on reload breaks |
| `/api` with no trailing path is still treated as API | `src/adapters/http/app.ts:781-800` | Add an explicit `/api` route; a catch-all would serve the SPA |

The SPA never reads response cache headers; only static asset caching matters to it
(`no-cache` for `index.html`, immutable for `/assets/*`).

Routing quirks that a typed router changes by default:

1. Method mismatch is **404, not 405**. Every route block returns the JSON 404 body when the method does not match (`src/adapters/http/app.ts:332-780`).
2. Auth is evaluated lazily: `resolveActor` is only called inside a matched route, so `/api/nope` without credentials is 404, not 401 (`src/adapters/http/app.ts:320-330`). A global auth middleware changes this.
3. Unauthenticated routes: `POST /api/session`, both `/api/session/passkey*` posts, and `GET /api/passkeys/available`. Everything else requires credentials, including `GET /api/projects`.
4. `GET /api/events` ignores `Authorization` entirely and only reads the cookie (`src/adapters/http/auth.ts:113-127`); a bearer-only SSE request is 401. This is why the SPA's token sign-in must mint a cookie.

## 7. Special protocols

### 7.1 Error envelope

`{"error":{"code":"<code>","message":"<human text>"}}`; unmatched routes use `{"error":{"code":"not_found","message":"route not found"}}` (`src/adapters/http/errors.ts:28-30`). Status map: `validation` 400, `not_authenticated` 401, `forbidden_transition` 403, `not_found` 404, `illegal_transition`/`agent_busy`/`no_ready_issue`/`duplicate` 409, unexpected 500 with `{"code":"internal","message":"Internal server error"}`, and `webhook_not_configured` 503 (`errors.ts:5-14`, `:32-38`).

The SPA only surfaces `message`. Preserve both codes anyway: CLI, MCP, and the acceptance scripts assert codes (`docs/api.md:236-249`), and the shared contract tests will pin them.

### 7.2 SSE frames

Exact bytes today:

```
event: ready\ndata: {}\n\n
event: issues_changed\ndata: <projectId>\n\n
event: ping\ndata: {}\n\n          (every 25 s)
```

Headers: `content-type: text/event-stream; charset=utf-8`, `cache-control: no-cache, no-transform`, `x-accel-buffering: no` (`src/adapters/sse/stream.ts:6-8`, `:88-92`, `:133-142`). The deployment Caddy config depends on these for flushing. `ready` is sent only after the subscription exists; an abort or consumer cancel tears down exactly once. Existing tests assert the frame shapes (`test/sse.test.ts:283-331`); keep them green against Rust.

### 7.3 WebAuthn payloads

Registration options produced by `generateRegistrationOptions` must keep: `challenge` (base64url, no padding), `rp: {id, name}` with name `"Curved"`, `user: {id, name: "curved", displayName: "Curved human"}` where `user.id` is base64url of `curved-human`, `pubKeyCredParams` (ES256/RS256 as the library emits), `timeout`, `attestation: "none"`, `excludeCredentials` limited to current-RP credentials, `authenticatorSelection` with `residentKey: "required"` and `userVerification: "required"` (`src/application/passkeys.ts:114-143`).

Login options: `challenge`, `rpId`, `allowCredentials` (current RP only), `userVerification: "required"`, plus `hints: ["client-device"]` (`src/application/passkeys.ts:182-210`). No credentials for the current domain is a `400 validation` with "no passkey is registered for this domain".

The completion bodies are the browser library's JSON: `{id, rawId, type: "public-key", response: {...}, clientExtensionResults}` with all binary fields base64url (no `+`, `/`, or `=`). If Rust takes over verification, either reimplement WebAuthn with identical JSON handling or keep a compatibility test that feeds a recorded browser response through both.

### 7.4 Session and agent tokens

- Cookie value: 24 random bytes base64url = 32 chars, no padding; stored as lowercase hex SHA-256 of the plaintext (`src/adapters/token-codec.ts:8-24`, `:22`). Existing `auth_sessions` rows must stay valid when Rust takes over.
- `Max-Age=2592000` and server-side expiry 30 days (`src/application/sessions.ts:4-29`).
- Agent tokens: `crv_` plus 24 base64url bytes, same SHA-256-hex storage, looked up in `agents.token_hash` (`src/application/agents.ts:1-44`). The Rust CLI (phase 1) must reuse this exact format so tokens minted by either binary work.
- Advisory claim lock namespace is `727275` with `hashtext(name)` (`src/adapters/postgres/repositories/agents.ts:60-66`). If the TS and Rust servers ever run concurrently against one database, both must use the same lock or the one-claim-per-agent invariant can race.

## 8. Shared TypeScript: one generated contract module

Three web files import from the TypeScript server tree today:

| Web file | Import | Kind |
|---|---|---|
| `web/src/domain/types.ts:1-10` | `FeatureStatus`, `ActorType`, `EventKind`, `Priority`, `ProjectStatus`, `Status` | type-only, then re-exported |
| `web/src/domain/presentation.ts:1-2` | `PROJECT_STATUSES`, `STATUSES` (runtime), `FeatureStatus` (type) | runtime arrays drive board/column order |
| `web/src/domain/project-key.ts:1` | `PROJECT_KEY_PATTERN` | runtime regex for client-side key validation |

`tsconfig.web.json` includes only `web/src/**/*`, but TypeScript follows imports outside `include`, so these imports typecheck today and **break the moment `src/` is deleted**. Nothing else in `web/src` reaches into `src/` (verified by full-tree grep).

Resolution: **Rust is the source of truth; exactly one checked-in generated module replaces all three imports.**

1. `cargo xtask contract` emits exactly one file, `web/src/domain/contract.generated.ts`, carrying the status, project-status, feature-status, event-kind, actor-type, and priority vocabulary plus `PROJECT_KEY_PATTERN`. Keep the current export names so the rewrites are specifier-only: the `STATUSES`/`PROJECT_STATUSES` (and feature-status) arrays, the `Status`, `ProjectStatus`, `FeatureStatus`, `EventKind`, `ActorType`, and numeric `Priority` types. There is no hand-written copy and no parallel contract directory.
2. Rewrite the three import specifiers to `./contract.generated`: `types.ts` and `presentation.ts` import from it, and `project-key.ts` sources `PROJECT_KEY_PATTERN` from it while keeping its own `isProjectKey`. No other SPA code changes.
3. Check the generated file in. Vite and the Docker web stage consume the committed module and need no Rust toolchain; `cargo xtask contract --check` regenerates it in memory and fails CI on any drift.
4. Check in `web/src/domain/contract.fixtures.json` with the wire strings: `statuses`, `projectStatuses`, `featureStatuses`, `eventKinds`, `actorTypes`, valid and invalid project-key samples, and a note that priority is numeric.
5. Add `test/frontend-contract.test.ts` (Node type-stripping, same runner as today) importing the generated module and deep-equaling it to `contract.fixtures.json`. This test outlives the TypeScript server; it is a test, not a server remnant.
6. Add a Rust integration test that deserializes the same fixture into the enums, asserts `serde_json::to_value` round-trips every string, and runs the project-key regex against the same valid/invalid samples.
7. Land steps 1-6 **before** deleting the first server file, and keep `web/src/domain/types.ts` hand-written: those DTO interfaces are the SPA's assumptions, pinned by the section 9 HTTP contract tests, and must not be generated.

Rejected alternatives:

- Hand-duplication of the enums and key pattern into the web tree: enum spelling drift (`in_review` vs `in-review`) compiles in both languages and fails only at runtime in the browser. Reject.
- `ts-rs`/`typeshare` attribute-driven generation: it couples web builds to the Rust toolchain and still needs a checked-in output. The single `cargo xtask contract` task produces the same checked-in module with a `--check` drift gate and no dependency on a third-party generator's output shape.
- Keeping a TS shim server tree just for types: defeats the rewrite and leaves a dead hand-maintained mirror of Rust enums.

## 9. Contract tests required before each endpoint cutover

Run these against the Rust server with the SPA built from `web/dist` and pointed at it. Golden-capture procedure: start the current TypeScript server against a seeded database, record normalized responses (stable ids and timestamps, same seed) for every route below with (a) a human session cookie and (b) an agent bearer; replay the identical requests against Rust and diff.

Global (every route):

- [ ] Status code, `content-type: application/json; charset=utf-8`, and the exact required-key set; no `snake_case` key anywhere.
- [ ] `null` fields present, not omitted (assert the key exists and is null for a fresh issue's `parentId`, `blockedReason`, `claimedBy`, and a project's `priority`, `startDate`, `archivedAt`).
- [ ] Date regex: `^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$` for timestamps; `^\d{4}-\d{2}-\d{2}$` for `startDate`/`targetDate`.
- [ ] No credentials: 401 `not_authenticated` on every protected route, including `GET /api/projects`, `GET /api/ready`, `GET /api/events`.
- [ ] Unknown `/api/...`: 404 `not_found`, JSON, before auth. Unknown method on a known path: 404, not 405. `/api` alone: 404 JSON.
- [ ] Invalid bearer alongside a valid cookie: 401 (bearer is authoritative).
- [ ] Body rules: missing `Content-Type` with a non-empty body is 400; malformed JSON is 400; array/scalar body is 400; >1 MiB is 400; empty body is `{}`.
- [ ] Unexpected fields in a request are ignored (except `key`/`project` rejects); a bad field type is 400 `validation`.

Per endpoint:

- [ ] `me`, session POST/DELETE: actor shape, `Set-Cookie` attributes, 204 on logout, cookie cleared, session row deleted (second `me` is 401).
- [ ] Passkeys: `available` is unauthenticated and `cache-control: no-store`; `passkeys` shape with usable/rpId; 201 on create; 204 on delete; the two login routes unauthenticated; options JSON round-trips through `@simplewebauthn/browser`.
- [ ] Projects: 201 create with `progress` all zeros; list omits archived by default and includes them with `includeArchived=true`; 404 unknown key; duplicate key 409 `duplicate`; PATCH `null` clears, absent leaves; PATCH with `key` 400; archive sets `archivedAt`, restore nulls it; delete 204 and a second delete 404; wrong `confirmKey` 400.
- [ ] Features: list order and optional status filter; 201 create; 409 on an edge outside `planned/in_progress/done`; 404 unknown project or number; invalid number segment 404; agent move 403.
- [ ] Issues: list ordering and filters; 404 for unknown project filter; 201 create defaults (`priority 3`, `status backlog`, `description ""`, `isSpec false`); `spec: true` human-only with `todo`; PATCH rejects `project`; transition returns the moved issue with recomputed `allowedTransitions`; 409 `illegal_transition`; comment 201 with the event; labels replace the set; relations idempotent and symmetrical in `blocks`/`blockedBy`.
- [ ] Block/unblock/release: block is agent-only and requires ownership; release only from `in_progress`; unblock is human-only and 400 when not blocked; each returns `{issue}` with the new status/claim.
- [ ] Ready/claims: `ready` ordering and exclusions (spec, archived, blocked, non-done blocker); `busy` per identity and project scope; human `busy` is `[]`; claim 201, second claim in the same project 409 `agent_busy`, empty queue 409 `no_ready_issue`.
- [ ] SSE: first frame is `ready` with data `{}`; `issues_changed` data is a bare integer equal to `project.id`; `ping` on the interval; headers and a clean close on abort; 401 JSON without a cookie even with a bearer.
- [x] Static (native in `crates/curved-http/src/spa.rs`, with `build.rs` embedding `web/dist` in release builds): `/` serves `index.html` with `no-cache`; `/assets/x.js` gets the immutable header; deep route `/p/TAC/i/TAC-1` serves `index.html`; a missing build is 503 text; `HEAD` has headers and no body; `..` is rejected.
- [ ] Webhook: not SPA-facing; keep `{"ok":true}` / `{"ok":true,"ignored":true}` and 503 before the secret is configured (existing tests cover it).

## 10. Risks and open questions

- **WebAuthn reimplementation** is the highest-risk item: base64url handling, `user.id` bytes, and the option JSON shape must match `@simplewebauthn` v14. Plan a recorded-transcript test (real browser response bytes) before cutover.
- **Double-option PATCH semantics** are easy to lose with serde defaults; a regression makes "clear priority/date" silently no-op. Cover with a test that sends `{"priority": null}` and one that omits the key.
- **404-before-401 and 404-not-405** conflict with idiomatic axum routers and middlewares; encode them as explicit tests, not as assumptions.
- **`nextNumber`** is in the wire object and the TS type but unused by the UI. Keep emitting it for CLI/MCP and contract stability.
- **Concurrent TS and Rust servers** during phased cutover share `auth_sessions` and the advisory claim lock key; both must hash tokens identically and use `pg_advisory_xact_lock(727275, hashtext(name))`.
- **Open question:** whether `GET /api/issues` should keep returning archived projects' issues (it does today: the query has no archived filter). The SPA only queries per project, so the safe choice is to preserve current behavior.
- **Open question:** whether the Rust server will keep the exact human-facing `message` strings. The SPA displays them verbatim, so any wording change is a visible product change; treat messages as part of the contract.
