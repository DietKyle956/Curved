# HTTP adapter parity: TypeScript to Rust (axum 0.8)

Planning only. The React SPA in `web/src` stays unchanged; the Rust server must reproduce the
current HTTP surface where tests or the SPA can observe it. Citations are `path:line`. Claims about
axum/hyper defaults are `[INFERENCE]` until the parity harness proves them.

## 1. Sources

- Routes, dispatch, JSON body, field checks: `src/adapters/http/app.ts`.
- Node bridge and response writing: `src/adapters/http/transport.ts`.
- Identity/cookies: `src/adapters/http/auth.ts`; errors: `src/adapters/http/errors.ts`.
- Webhook: `src/adapters/http/webhook.ts`, `src/adapters/github/{signature,payload}.ts`.
- SSE: `src/adapters/sse/stream.ts`; static: `src/adapters/static/spa.ts`; wiring: the retired Node server composition module (`src/composition/`).
- Contract tests: `test/http.test.ts`, `test/feature-http.test.ts`, `test/sse.test.ts`,
  `test/github.test.ts`, `test/server-entry.test.ts`; edge: `deploy/Caddyfile`; client:
  `web/src/adapters/api-client.ts`, `web/src/adapters/realtime.ts`.

## 2. Dispatch ladder (`app.ts:787-810`)

1. `pathname === "/webhooks/github"` -> webhook (`app.ts:790-795`).
2. `pathname === "/api" || startsWith("/api/")` -> `handleApi` (`app.ts:797-799`).
3. `method GET|HEAD` -> SPA (`app.ts:800-802`).
4. otherwise -> JSON 404 (`app.ts:803`).

`handleApi` splits `pathname.slice("/api/".length)` on `/` (`app.ts:314-317`): `resource=segments[0]`,
`key=segments[1]`, `action=segments[2]`. Only `undefined` is absent; a trailing slash yields `""`,
which is a **present** key/action (`/api/projects/` calls `getProject("")`). Trailing-segment
tolerance is **per resource**, not a global prefix rule. Only two shapes ignore segments after the
recognised one:

- Issue sub-actions match `segments[2]` by name and never look past it (`app.ts:658-754`), so
  `POST /api/issues/X/comments/anything` still comments and `POST /api/issues/X/block/junk` still
  blocks. Relation removal is the exception inside this group: it requires exactly one extra
  segment - `segments[3]` present and `segments[4]` absent - so a missing or second extra segment is
  404 (`app.ts:707-713`).
- `POST /api/session/passkey/options` ignores trailing segments (`app.ts:347-355`).

Every other shape, including issue detail, enforces the full path shape and returns the constant
route-404 for extra segments: `events` (`app.ts:333`), `me` (`app.ts:464`), `ready` (`app.ts:758`), and `claims`
(`app.ts:771`) compare key/action directly; `projects` treats only a two-segment path as the detail
route and exactly `segments.length === 3` (list/create) or `=== 4` with a numeric feature number
(PATCH) under `features`, returning 404 otherwise (`app.ts:499-557`); passkeys require
`action === undefined` for `available`, `options`, list/create, and delete (`app.ts:417-462`); and
`session` returns 404 for any non-empty key except the `passkey` pair, whose `options` form is the
one tolerance above (`app.ts:347-377`). Segments are raw/percent-encoded except passkey id
(`app.ts:456`) and relation blocking (`app.ts:716`), which use `decodeURIComponent`; a malformed
escape throws `URIError` and becomes a logged 500.

Branch coverage: identity `app.ts:332-469`, work `471-780`, local fall-throughs `754`/`784`,
top-level `787-810`. Auth is lazy (`app.ts:319-325`), so unknown routes are 404, never 401. The two
detail routes call `auth()` before method dispatch (`app.ts:551`, `app.ts:629`): unauthenticated
`PUT /api/projects/TAC` or `PUT /api/issues/TAC-1` is 401; authenticated is 404. Every other method
mismatch is 404 with no auth lookup.

## 3. Route table

Auth: `n` none; `T` UI token in body; `C` `curved_session` cookie only; `E` either human bearer,
agent `crv_` bearer, or cookie; `H` human only; `A` agent only; `S` GitHub HMAC. Body: `-` not read;
`{}` empty body accepted; `?` optional; `|null` explicit JSON null accepted.

| # | Method | Path | Auth | Body | Success | Service errors |
|---|---|---|---|---|---|---|
| 1 | GET | `/api/events` | C | - | 200 SSE, `ready` then frames | 401 |
| 2 | POST | `/api/session` | T | `{token:string}` | 200 `{actor}` + cookie | 400, 401 |
| 3 | DELETE | `/api/session` | E | - | 204 + cleared cookie | 401 |
| 4 | POST | `/api/session/passkey/options` | n | - | 200 `{challengeId,options}` | 400 |
| 5 | POST | `/api/session/passkey` | n | `{challengeId,response:object}` | 200 `{actor}` + cookie | 400, 401 |
| 6 | GET | `/api/passkeys/available` | n | - | 200 `{available,otherDomain}`, `cache-control: no-store` | - |
| 7 | GET | `/api/passkeys` | H | - | 200 `{passkeys}` | 401, 403 |
| 8 | POST | `/api/passkeys/options` | H | - | 200 `{challengeId,options}` | 401, 403 |
| 9 | POST | `/api/passkeys` | H | `{challengeId,nickname?,response:object}` | 201 `{passkey}` | 400, 401, 403 |
| 10 | DELETE | `/api/passkeys/:id` | H | - | 204 | 401, 403, 404 |
| 11 | GET | `/api/me` | E | - | 200 `{actor}` | 401 |
| 12 | GET | `/api/projects` | E | - | 200 `{projects}` | 401 |
| 13 | POST | `/api/projects` | H | `{key,name,summary?,description?,status?,priority?:int|null,startDate?:string|null,targetDate?:string|null}` | 201 `{project}` | 400, 401, 403, 409 duplicate |
| 14 | GET | `/api/projects/:key` | E | - | 200 `{project}` | 401, 404 |
| 15 | PATCH | `/api/projects/:key` | H | same fields as #13, all optional, plus `archived?:bool`; any `key` member -> 400 | 200 `{project}` | 400, 401, 403, 404 |
| 16 | DELETE | `/api/projects/:key` | H | `{confirmKey:string}` | 204 | 400, 401, 403, 404 |
| 17 | GET | `/api/projects/:key/features` | E | - | 200 `{features}` | 400, 401, 404 |
| 18 | POST | `/api/projects/:key/features` | E | `{title,description?}` | 201 `{feature}` | 400, 401, 404 |
| 19 | PATCH | `/api/projects/:key/features/:number` | H | `{status:string}` | 200 `{feature}` | 400, 401, 403, 404, 409 illegal_transition |
| 20 | GET | `/api/issues` | E | - | 200 `{issues}` | 400, 401 |
| 21 | POST | `/api/issues` | E | `{project,title,description?,priority?:int,status?,parent?,spec?:bool}` | 201 `{issue}` | 400, 401, 403, 404 |
| 22 | GET | `/api/issues/:key` | E | - | 200 `{issue,events,children}` | 400, 401, 404 |
| 23 | PATCH | `/api/issues/:key` | H | `{title?,description?,priority?:int,spec?:bool}`; any `project` member -> 400 | 200 `{issue}` | 400, 401, 403, 404 |
| 24 | POST | `/api/issues/:key/transition` | E | `{to,body?}` | 200 `{issue}` | 400, 401, 403, 404, 409 illegal_transition |
| 25 | POST | `/api/issues/:key/comments` | E | `{body:string}` | 201 `{event}` | 400, 401, 404 |
| 26 | POST | `/api/issues/:key/labels` | H | `{labels:string[]}` | 200 `{issue}` | 400, 401, 403, 404 |
| 27 | POST | `/api/issues/:key/relations` | E | `{blocking:string}` | 200 `{issue}` | 400, 401, 404 |
| 28 | DELETE | `/api/issues/:key/relations/:blocking` | E | - | 200 `{issue}` | 400, 401, 404 |
| 29 | POST | `/api/issues/:key/block` | A | `{reason:string}` | 200 `{issue}` | 400, 401, 403, 404, 409 illegal_transition |
| 30 | POST | `/api/issues/:key/unblock` | H | `{}` (any object) read and ignored | 200 `{issue}` | 400, 401, 403, 404 |
| 31 | POST | `/api/issues/:key/release` | A | `{}` (any object) read and ignored | 200 `{issue}` | 401, 403, 404, 409 illegal_transition |
| 32 | GET | `/api/ready` | E | - | 200 `{ready,busy}` | 400, 401, 404 |
| 33 | POST | `/api/claims/next` | A | `{}` (any object) read and ignored | 201 `{issue}` | 400, 401, 403, 404, 409 `agent_busy`/`no_ready_issue` |
| 34 | POST | `/webhooks/github` | S | raw JSON, post-read 1 MiB cap | 200 `{ok:true}` or `{ok:true,ignored:true}` | 400, 401, 503 |

Queries (`app.ts:221-224`): missing or empty is absent; `includeArchived` is true only for exact
`true` (`app.ts:475-476`); `status` (issues/features) and `project` (issues/ready/claims) go raw to
services, which validate.

Shape notes: feature number must match `/^\d+$/` and be `>0` for PATCH (`app.ts:527-532`); `01` is 1,
`0`/negative/non-numeric is route 404, and an unsafe huge number is 400 validation on PATCH. `claims/next` shape
and any `/api/ready` key or non-GET method are 404 before auth (`app.ts:758-760`, `771-773`).
`/api/events` key/non-GET is 404 before the cookie check. Beyond the two tolerances in section 2, an
extra segment is the constant route 404; in particular `/api/projects/KEY/features/extra`,
`/api/passkeys/available/extra`, and `/api/me/extra` are 404, not list/create responses. Relation
DELETE requires exactly one extra segment; a missing or extra one is 404, while an empty present one
(`.../relations/`) reaches the service as `""` (400). Everything else, including `/api`, `/api/`, and
unknown resources, returns the constant route-404 body.

## 4. Auth, cookies, body

Actor (`auth.ts:129-157`): a present `Authorization` is authoritative. Trim, match
`^Bearer[ \t]+(\S+)$` case-insensitively; no match -> 401 `not_authenticated`
`"invalid bearer credentials"`; never falls back to the cookie. Equal to `CURVED_UI_TOKEN`
(constant time over SHA-256 of both, `timing-safe.ts:8-11`) -> human. Otherwise hash and look up an
agent token; empty/unknown -> 401 `"agent token is not valid"` (`agents.ts:27-40`). No header ->
parse cookie; `curved_session` whose SHA-256 matches an unexpired `auth_sessions` row is human;
otherwise 401 `"authentication required"`. `GET /api/events` uses `resolveSessionActor`
(`auth.ts:113-128`), cookie only; a valid bearer alone is 401.

Cookie parse (`auth.ts:62-90`): split `;`, first `=` per pair, skip pairs without `=` or with an
empty trimmed name, first duplicate wins, trim value, percent-decode with raw fallback on error.
Serialize (`auth.ts:33-58`) exactly:
`curved_session=<32-char base64url>; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000[; Secure]` and
the cleared form with empty value and `Max-Age=0`. `Secure` is appended last when `COOKIE_SECURE` is
true. No `Domain`/`Expires`. The nonce is 24 random bytes (32 base64url chars), stored only as
SHA-256, 30-day lifetime (`token-codec.ts:15-23`, `sessions.ts:17-33`).

JSON body order (`app.ts:255-296`): the cap is two-stage. (1) A declared `content-length` above 1
MiB **in bytes** -> 400 validation `"request body must be at most 1 MiB"` without reading. (2) Read
the body text - a chunked or length-less body is read fully, so cap that read at 4 MiB + 1; decode
UTF-8 lossily as Node does. `length===0` -> `{}` **before** the content-type check (`app.ts:269-272`).
Decoded text above 1 MiB **in UTF-16 code units** -> the same 400. Then media type split at `;`,
trimmed, lowercased must equal `application/json` else 400
`"request body must be sent with Content-Type application/json"`; invalid JSON -> 400 `"request body
must be valid JSON"`; non-object/top-level array/null/primitive -> 400 `"request body must be a JSON
object"`. Unknown members ignored; duplicate keys last-wins.

Field getters (`app.ts:112-219`) throw `"<name>" must be a string|object|array of strings|integer|
boolean`; `optional*` rejects null, `nullable*` accepts null; checks run in source order, so the
first bad field wins. Body-read placement is observable: most writes auth first, body second;
`POST /api/session` body first; `block`/`release`/`claims/next` require agent before reading;
`unblock` auth+human before reading. `unblock`, `release`, `claims/next` read and discard the body,
so a non-empty body with a non-JSON type is 400 even though no field is used.

## 5. Responses and transport

- JSON (including errors and webhook) is `content-type: application/json; charset=utf-8`
  (`app.ts:99-107`, `webhook.ts:15-20`); Node adds `content-length` for non-204 (`transport.ts:129-133`).
- 204 has no body/content-type; logout still sets the cleared cookie (`app.ts:401-412`), passkey
  deletion does not.
- `cache-control` only on passkeys/available (`no-store`, `app.ts:422-426`) and static.
- No CORS for any request including OPTIONS (`test/http.test.ts:1589-1597`); no `Allow`, `Vary`,
  ETag, or security header from the app. OPTIONS on `/api` is a 404.
- API HEAD is not GET -> almost always JSON 404 (body suppressed, headers retained); static HEAD
  returns GET headers with no body (`spa.ts:99-100`).
- SSE headers are flushed before streaming (`transport.ts:41-48`); other bodies are buffered and
  sent with `content-length`. No timeout, compression, or access log.
- Unexpected exceptions log once and return
  `500 {"error":{"code":"internal","message":"Internal server error"}}` (`app.ts:804-810`).
- **Outer transport catch.** `createNodeServer` also guards the whole
  `app.handle(...).then(writeResponse)` chain (`transport.ts:147-159`), but `handle` catches every
  application error itself, so an internal failure is always the JSON
  `500 {"error":{"code":"internal","message":"Internal server error"}}`. The `text/plain`
  `Internal Server Error\n` branch is unreachable for handler errors and only covers a rejected
  `handle` or a write failure before headers; if headers were already sent it destroys the socket.
  Rust mirrors the JSON envelope; do not add a `text/plain` fallback.

Startup/shutdown (retired Node server module, lines 10-78): empty `CURVED_UI_TOKEN` writes
`CURVED_UI_TOKEN is required to start the HTTP server\n` to stderr and exits 1 before Postgres;
otherwise build pool/hub/app, listen on `PORT` (default 4747), print
`curved listening on http://127.0.0.1:<port>`. SIGINT/SIGTERM: close hub (LISTEN client), close
server, `closeAllConnections`, close pool, exit 0; idempotent. No health endpoint; the Docker probe
is authenticated `GET /api/projects` (`deploy/docker-compose.yml:52-60`).

## 6. Error translation (`errors.ts:5-36`)

| Code | Status | Body |
|---|---|---|
| `validation` | 400 | `{"error":{"code":"validation","message":"<service message>"}}` |
| `not_authenticated` | 401 | same shape |
| `forbidden_transition` | 403 | same shape |
| `not_found` | 404 | same shape |
| `illegal_transition`, `agent_busy`, `no_ready_issue`, `duplicate` | 409 | same shape |
| `webhook_not_configured` | 503 | same shape |
| non-`ServiceError` | 500 | fixed `internal`/`Internal server error` body |

Route 404 is constant `{"error":{"code":"not_found","message":"route not found"}}` (`errors.ts:28-30`).
HTTP guards add 403 `"this action is restricted to humans"` / `"restricted to agents"`
(`app.ts:232-247`). No 405/413/422 is ever emitted.

## 7. Static SPA (`spa.ts`)

Landed natively in `crates/curved-http/src/spa.rs`: the Rust handler reproduces
the adapter below, and `crates/curved-http/build.rs` embeds `web/dist` for
release builds (`CURVED_WEB_DIST` or a debug-build `web/dist` otherwise). Caddy
hands it top-level `GET`/`HEAD` outside `/api`, `/api/*`, and the exact
`/webhooks/github` through `STATIC_UPSTREAM` (default `app-rs:4747`), and
`STATIC_UPSTREAM=app:4747` returns the slice to Node. The behavior below is the
reference.

Only reachable from top-level GET/HEAD; `/api` and exact webhook path are excluded. Decode pathname;
decode failure, NUL, or backslash -> 404 `text/plain; charset=utf-8` `"Not found\n"`. Split on `/`,
drop empties, reject any `.`/`..` -> same 404. Resolve under `webDistDir` (default `<cwd>/web/dist`,
`app.ts:305`); unsafe decoded paths are rejected before resolution, and any read
failure, directory, or permission error falls back to
`index.html`; if that also fails -> 503 `text/plain; charset=utf-8`, `cache-control: no-store`, body
`"The web UI is not built: web/dist/index.html is missing. Run `npm run build` to build the web UI into web/dist.\n"`.
Success: 200, explicit `content-length`, MIME map (`.html`/`.js`/`.css` with `charset=utf-8`, `.svg`,
`.json`, `.png`, `.ico`, `.woff2`, `.map`; unknown `application/octet-stream`), and
`cache-control: public, max-age=31536000, immutable` when the **served** path starts with `assets/`,
else `no-cache`. HEAD sends the same headers and no body. A missing asset serves `index.html`;
`/apiX` is not `/api` and is served by the SPA.

## 8. SSE (`stream.ts`)

`GET /api/events`, cookie only, JSON 401 before streaming. Success: 200 with
`content-type: text/event-stream; charset=utf-8`, `cache-control: no-cache, no-transform`,
`x-accel-buffering: no` (`stream.ts:135-141`); no content-length, `retry:`, or Last-Event-ID.
Frames exactly: `event: ready\ndata: {}\n\n`, `event: ping\ndata: {}\n\n`,
`event: issues_changed\ndata: <projectId>\n\n`. Subscribe first, then `ready` (`stream.ts:96-127`),
then ping every 25 s (`SSE_PING_INTERVAL_MS`, overridable; first ping one full interval later,
`stream.ts:123-127`). Abort/cancel unsubscribes exactly once (`stream.ts:55-72,129-131`); client socket close cancels the hanging
GET (`transport.ts:143-154`).

Fan-out: one lazily opened `pg.Client` per process runs `LISTEN issues_changed`; the trigger sends
the project id as text (`event-hub.ts:6`, `72-87`); non-decimal/unsafe payloads dropped. Every
authenticated human receives all projects; the SPA filters (`realtime.ts:41-57`). Reconnect after 1 s
while subscribers remain; broken connections are logged. No replay: reconnect yields `ready` again
and only future events. Caddy disables compression for `/api/events` and uses `flush_interval -1`
(`deploy/Caddyfile:17-27`); any Rust compression/buffering breaks `scripts/compose-smoke.sh:339-411`.

## 9. GitHub webhook (`webhook.ts`, `signature.ts`, `payload.ts`)

Exact path only (`/webhooks/github/` falls to static/404). Order: non-POST -> route-404 before the
secret check; blank secret -> 503 `webhook_not_configured`; read raw text - **no content-length
precheck on this route** - then a post-read cap: decoded text above 1 MiB in UTF-16 code units -> 400
validation before signature (`payload.ts:8`); verify `x-hub-signature-256`. The HMAC input is the
UTF-8 re-encoding of the lossy-decoded body text (`signature.ts:5-7`), and the comparison is
constant-time over SHA-256 of the **received signature string** and the expected
`sha256=<lowercase hex>` string (`timing-safe.ts:8-11`), so it is length-independent; missing or
mismatch -> 401 `not_authenticated`; parse JSON, invalid -> 400 `"webhook body must be valid JSON"`.

`x-github-event` must equal `pull_request`. Non-object payloads, unknown keys, specs, drafts,
unmerged closes, replays, and illegal moves are `{ok:true,ignored:true}` with no event; a move is
`{ok:true}` (`application/github.ts:38-107`). Replay suppression is the illegal-transition swallow:
a repeat move is already in the target status and resolves to null (`application/github.ts:34-36,
96-108`). There is **no `X-GitHub-Delivery` dedupe and no dedupe state anywhere; do not add one.**
No content-type/cookie/bearer. Raw-byte Rust HMAC over the received bytes is equivalent for GitHub's
valid UTF-8 and differs only for invalid bytes, where Node substitutes U+FFFD before re-encoding;
mirror the re-encode if strict parity matters.

## 10. Rust design (axum 0.8)

### 10.1 Dispatcher

`[INFERENCE]` A typed axum tree cannot reproduce this directly: `Path` percent-decodes, method
mismatches become 405, `Json`/`Query` rejections have their own bodies, and empty/trailing segments
differ. Use one verbatim dispatcher; keep `State`/header extraction.

```rust
// illustrative
async fn dispatch(State(st): State<AppState>, req: Request) -> Response {
    let path = req.uri().path().to_owned();
    if path == "/webhooks/github" { return webhook(st, req).await.into_response(); }
    if path == "/api" || path.starts_with("/api/") { return api(st, req).await.into_response_or_error(); }
    if matches!(req.method(), &Method::GET | &Method::HEAD) { return spa(st, req).await; }
    route_not_found()
}
Router::new().fallback(dispatch).with_state(state)
```

Inside `api`, compute `segments = path["/api/".len()..].split('/')` and reproduce the same
resource/key/action ladder and guard order. This preserves 404-not-405, auth-before-method on the two
detail routes, empty segments, the per-resource trailing-segment rules from section 2, and raw
percent-encoding. A per-resource tree is acceptable only after re-verifying all of those.

### 10.2 Extractors/helpers

- `AuthContext { actor, service_actor: ActorType, agent_name: Option<String> }`; resolve explicitly
  at the same call site as `auth()`; never use an eager auth layer.
- `read_json_body(req)`: declared-content-length precheck in bytes (400 before reading), then
  `axum::body::to_bytes(..., READ_CAP)` with `READ_CAP = 4 MiB + 1` so chunked bodies are read fully
  then rejected; lossy UTF-8; empty -> `{}`; post-decode length in UTF-16 code units
  (`encode_utf16().count()`) > 1 MiB -> 400; content-type split; `serde_json`; object check.
  `DefaultBodyLimit::disable()` for the dispatcher and enforce the cap here so axum does not return
  413.
- Keep the eight field getters over `Map<String,Value>` with exact messages/null rules; a derived
  `Deserialize` changes error order and messages. Only priority is an integer field: emulate
  `Number.isInteger` with an f64 integral check because serde rejects `3.0` while JS accepts it.
- Query: parse `uri.query()` with `form_urlencoded`, first occurrence wins, empty -> `None`.
- Cookie: manual 30-line parser or accept documented edge deviations; no signed cookies.
- Constant-time compare via `sha2` + `subtle`; webhook via `hmac` + `sha2` + hex.
- Middleware: optional `TraceLayer` must not alter responses; `DefaultBodyLimit` disabled as above; no `CompressionLayer` (Caddy compresses and an encoder can buffer SSE); no `CorsLayer`; manual cookie parsing instead of `CookieManagerLayer` to keep the first-duplicate/trim semantics.

### 10.3 Errors, SSE, static, lifecycle

`enum AppError { Service(ServiceError), Internal(Box<dyn Error + Send + Sync>) }` with
`IntoResponse` mapping the table above, logging the raw internal error once through an injectable
logger (needed by `test/http.test.ts:1636-1668`), and building JSON with an explicit
`application/json; charset=utf-8` header (axum's `Json` omits the charset). Keep 204 header-only.

SSE: the stream logic is custom. `axum::response::sse::Sse` may wrap it only if the three exact
headers, the absence of keep-alive comments, and the frame bytes are all preserved; do not use
`KeepAlive` (which emits comments):

```rust
// illustrative
let _guard = hub.subscribe(tx).await; // subscribed before any frame
let stream = async_stream::stream! {
    yield Ok(Event::default().event("ready").data("{}"));
    let mut ping = tokio::time::interval_at(Instant::now() + period, period);
    loop { tokio::select! {
        Some(id) = rx.recv() => yield Ok(Event::default().event("issues_changed").data(id.to_string())),
        _ = ping.tick() => yield Ok(Event::default().event("ping").data("{}")),
        _ = shutdown.cancelled() => break,
    } }
    // guard drops -> unsubscribe
};
```

`interval_at` is required or the first ping fires right after `ready`. Override the exact SSE
headers; `[INFERENCE]` `Sse` supplies `text/event-stream` and `no-cache` but not the charset or
`x-accel-buffering`. No compression. `[INFERENCE]` A failed subscription currently still yields a 200 stream that
closes immediately (status is fixed before the stream start error); replicate that if strict parity
is required, otherwise document a 500 divergence.

Static (landed in `crates/curved-http/src/spa.rs`): a small reader serves either
the `CURVED_WEB_DIST`/debug directory or the embedded release set with the MIME
map, cache rule, explicit `content-length`, and HEAD suppression. `ServeDir` is
rejected because it adds `last-modified`/conditional/Range behavior and
different MIME guesses; the 503 and traversal 404 bodies stay custom.

Lifecycle: load `.env` without overriding, validate the UI token before creating the pool, bind
`0.0.0.0:PORT`, print the same startup line, serve with `with_graceful_shutdown`. On SIGINT/SIGTERM
cancel a `CancellationToken` used by SSE, await shutdown, close the hub (LISTEN connection), close
the pool, exit 0; bound the wait (~1 s) because Node force-closes connections. Do not add `/healthz`.

## 11. Easy-to-lose behaviors

| Hazard | Current behavior | Mitigation |
|---|---|---|
| Percent-decoded params | Only passkey id and relation blocking decode (`app.ts:456`, `716`) | Raw segment split; axum `Path` would change keys |
| 405 vs 404 | Wrong method is 404, no `Allow` (`app.ts:787-810`) | Method dispatch inside the handler |
| Auth order | Lazy; two detail routes auth before method; unknown is 404 not 401 | Call auth at the same branch point |
| Empty body | `{}` and content-type skipped (`app.ts:269-272`) | Apply content-type only when non-empty |
| 1 MiB | Declared-length bytes precheck, then post-decode UTF-16 length; chunked read then cap; 400 not 413 | Disable axum limit; read with 4 MiB + 1 cap; map overflow to validation |
| Trailing segments | Only issue sub-actions and `POST /api/session/passkey/options` tolerate extras; others 404 | Match each resource's exact shape (`app.ts`) |
| Internal 500 | `{"error":{"code":"internal","message":"Internal server error"}}`, `application/json; charset=utf-8` (`app.ts:804-810`), not `text/plain` | `error_response` for `AppError::Internal` |
| `3.0` as integer | `Number.isInteger(3.0)` true | f64 integral check |
| Cookie semantics | First duplicate, trim, percent-decode fallback (`auth.ts:62-90`) | Manual parser |
| Set-Cookie | Exact attribute order and optional trailing `Secure` | Build the string manually |
| 204 | No body/content-type; logout keeps the cookie header | Explicit empty response |
| 404 vs SPA | Any missing non-`/api` GET/HEAD serves index; traversal only 404s (`spa.ts:36-101`) | SPA fallback on every read failure |
| SSE ping | 25 s after `ready`, not immediate (`stream.ts:123-127`) | `interval_at` |
| SSE frames/headers | Named frames, `no-transform`, `x-accel-buffering: no` | Custom stream; no compression |
| SSE disconnect | Unsubscribe exactly once; one shared LISTEN client | RAII guard on stream drop |
| JSON charset | `application/json; charset=utf-8` | Explicit header, not `Json` |
| CORS | No headers at all | No `CorsLayer` |
| Webhook order | 404 -> 503 -> 400 size -> 401 signature -> 400 JSON | Reproduce sequence |
| Static headers | Custom MIME; assets immutable, rest no-cache, 503 no-store | Custom handler/mapper |
| HEAD | Static headers/no body; API HEAD 404 | Do not auto-map HEAD to GET |

## 12. Cutover order

Both processes share Postgres, so opaque session rows and agent tokens stay valid across the switch;
the SPA is unchanged. Migrate whole route clusters atomically, never split methods of one action.
Caddy path/method matchers (or a Rust proxy allowlist) select the owner; unknown `/api` paths must
keep returning the same 404 from whichever process owns the prefix. `task 08` owns the full sequence.

The wave table below is a staging aid, **not** the implementation order. The authoritative B0-B11
slice order in `08-migration-testing.md` section 2 supersedes it: MCP is inserted after the agent
flow, and passkeys move from this table's wave 2 to B10.

| Wave | Cluster | Risk | Focus |
|---|---|---|---|
| 0 | Config, pool, dispatch ladder, error envelope, auth/cookie parsing, body/field helpers | medium | Build the differential harness against the HTTP tests; serve no routes |
| 1 | `GET me/projects/project/features/issues/timeline/ready/passkeys-available` | low | Auth, projections, `allowedTransitions`, query filters, 404s |
| 2 | `POST/DELETE session`, passkey routes | high | Cookie minting/clearing, WebAuthn challenges, 201/204 |
| 3 | Project/feature writes | medium | Human guards, `confirmKey`, immutable `key`/`project`, feature graph |
| 4 | Issue writes: create/patch, labels, unblock | medium | Spec rules, label replacement, events |
| 5 | Agent flow: transition, comments, relations, block, release, claims | highest | Actor matrix, claim ownership, `agent_busy`, `no_ready_issue` |
| 6 | Webhook | medium | HMAC order, ignore semantics |
| 7 | `GET /api/events` | high | LISTEN fan-out, cancellation, edge buffering |
| 8 | Static SPA (landed in `crates/curved-http/src/spa.rs`) | medium | Shell, 503/traversal/cache, embedded `web/dist` in the release image |

Wave 5 waits for the service-layer claim semantics and the partial unique index to be re-tested on
real Postgres. Wave 7 depends on the hub and edge config. Wave 8 landed with the embedded release
build, but stays separate so a static regression cannot mask an API one.

## 13. Open questions / risks

1. Dispatcher vs typed routes: dispatcher recommended; typed needs `RawPathParams`, method-not-allowed
   fallback, and custom extractors, re-verified against the full suite.
2. Logger contract: `test/http.test.ts:1636-1668` asserts one injected log; keep a `dyn Fn` logger or
   switch the test to `tracing` deliberately.
3. Chunked bodies: no declared length, so Node reads the whole body and then checks the decoded text
   length in UTF-16 code units against 1 MiB. Read with a 4 MiB + 1 cap and return the same 400.
   Invalid UTF-8: `request.text()` is lossy and the webhook re-encodes the decoded text; raw-byte Rust
   HMAC is correct for GitHub's valid UTF-8. Document, do not test.
4. Verify the axum `Sse` header output and HEAD body suppression in hyper. `ServeDir` adds conditional/Range headers; remove them or document the deviation. `cookie`/`tower-cookies` may quote/decode differently; the manual parser is cheap.
5. Dual-running SSE: both processes may LISTEN; only the Caddy-selected owner serves the stream. Confirm hub restart/shutdown behavior before moving the route.
6. Empty-token guard must precede any Postgres connection (`test/server-entry.test.ts:74-93`); the Rust binary must not connect or migrate before it.
