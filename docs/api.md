# API and webhooks

`node src/composition/server.ts` (or `npm start`) serves the JSON API under
`/api` and, when Caddy routes them to it, the SPA for every other path; locally
it also answers `POST /webhooks/github`. In the production stack Caddy splits
the surface between this Node process and the Rust `app-rs` service by slice
(see `docs/operations.md`): the SPA and static assets are served by
`curved serve` for every top-level `GET`/`HEAD` outside `/api`, `/api/*`, and
the exact `/webhooks/github` through the `STATIC_UPSTREAM` matcher (default
`app-rs:4747`), and `STATIC_UPSTREAM=app:4747` returns them to Node.
`POST /webhooks/github` defaults to `curved serve` on
`app-rs` through the `WEBHOOK_UPSTREAM` matcher (default `app-rs:4747`), and
`WEBHOOK_UPSTREAM=app:4747` returns it to Node until B11. `GET /api/events`
likewise defaults to `curved serve` through the `EVENTS_UPSTREAM` matcher
(default `app-rs:4747`), and `EVENTS_UPSTREAM=app:4747` returns the stream to
Node. The passkey routes (`/api/passkeys*` and both `/api/session/passkey*`
paths) default to `curved serve` through the `PASSKEYS_UPSTREAM` matcher
(default `app-rs:4747`), and `PASSKEYS_UPSTREAM=app:4747` returns them to Node.
The request and response contract below is the same on both sides.

## Prerequisites

1. Postgres: `docker compose up -d`.
2. Schema: `curved migrate`. The CLI is the Rust binary; a harness that spawns
   it reads `CURVED_CLI_BIN` for the binary path.
3. A UI token: export any secret as `CURVED_UI_TOKEN`. The server refuses to start
   without it and exits 1 with
   `CURVED_UI_TOKEN is required to start the HTTP server`.
4. Agent tokens for `crv_` bearers: `curved agent add <name>`.
5. For the GitHub webhook: export `GITHUB_WEBHOOK_SECRET` for the process that
   serves the route (`curved serve` in production), the same secret you give the
   repository webhook. `POST /webhooks/github` answers
   `503 webhook_not_configured` until it is set.
6. For passkeys, optional overrides: `CURVED_WEBAUTHN_ORIGINS` takes
   comma-separated origins and `CURVED_WEBAUTHN_RP_ID` takes the relying party
   ID. Origins default to `https://$CURVED_DOMAIN` when `CURVED_DOMAIN` is set,
   otherwise `http://localhost:4747` and `http://localhost:5173`; the RP ID
   defaults to the hostname of the first origin. Each origin must be a bare
   http/https origin, and its host must equal the RP ID or be a subdomain of it.
   A passkey is bound to the RP ID it was registered under, so changing
   `CURVED_DOMAIN` or the RP ID invalidates existing passkeys: sign in with the
   UI token and register a new one.
7. Over HTTPS only: export `COOKIE_SECURE=1` so the session and logout cookies
   also carry `Secure`.

`PORT` defaults to 4747. `COOKIE_SECURE` defaults off: the login and logout
`Set-Cookie` values keep `HttpOnly; SameSite=Lax; Path=/; Max-Age=...` and omit
`Secure`. Set `COOKIE_SECURE=1` (or `true`) when the app is served over HTTPS and
both cookies also carry `Secure`; local HTTP development and the acceptance gate
leave it unset.

## Authentication

Authentication has two lanes. A human session is either
`Authorization: Bearer <CURVED_UI_TOKEN>` (kept for deploy, health, CLI, MCP, and
acceptance) or the `curved_session` cookie minted by `POST /api/session` or a
passkey login. Sessions are opaque server-side rows: the cookie holds a
32-character base64url nonce (192 bits), only its SHA-256 is stored in
`auth_sessions`, and the row expires after 30 days, so the cookie is
`HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000`. Token and passkey logins both
create a row, and `DELETE /api/session` deletes the row, so logout revokes the
session. The old deterministic `sha256(UI_TOKEN)` cookie is gone, so an existing
cookie requires a new sign-in. Any other bearer is resolved as an agent token
through the `agents` table. A bearer that is present but invalid is
`401 not_authenticated`, even alongside a valid cookie, so a stale agent token is
never silently downgraded.

`DELETE /api/projects/:key` deletes a project permanently: its issues, their
`issue_events` rows, its labels and label links, every blocking relation that
touched one of its issues, and its features. Human only, `204` on success, and
it requires a JSON body whose `confirmKey` repeats the key, because there is no
restore. An unknown key is `404 not_found`; a mismatched or missing
`confirmKey` is `400 validation`.
`PATCH /api/projects/:key` edits the other fields and rejects a `key` field,
because a project key never changes; `archived: true` stays the reversible stop,
and an archived project stays readable, with its issues writable but never in the
ready queue. Project edits only touch `updated_at` and never write issue events.
`PATCH /api/issues/:key` likewise rejects `project`, since an issue's project
cannot change.

Passkeys use one implicit human identity: every registered credential belongs to
that identity, there is no users table, and passkey registration or login does
not create timeline events or a new actor type. Credentials live in
`passkey_credentials`, sessions in `auth_sessions`, and single-use registration
and assertion challenges in `webauthn_challenges` (migrations `0006` and `0008`);
`@simplewebauthn/server` and `@simplewebauthn/browser` implement both flows. Each
credential is bound to one relying party ID, recorded in
`passkey_credentials.rp_id`, because WebAuthn cannot use a credential under a
different hostname; rows written before migration `0008` have no RP ID and are
inert. `GET /api/passkeys/available` answers `{ available, otherDomain }` without
auth and with `cache-control: no-store`, so the sign-in screen knows whether to
offer the passkey button and can explain that stale credentials exist;
`GET /api/passkeys` annotates each row with `rpId` and `usable`. Login options
offer only current-domain credentials and add `hints: ["client-device"]`; when
none exist the route fails with "no passkey is registered for this domain", and
finishing with an other-domain credential is `401 not_authenticated`.
Registration stores the current RP ID and excludes only usable ids. After a
domain change a passkey from the old name cannot be used: sign in with the UI
token, add a passkey in the passkeys dialog, then delete the old-domain row,
which the dialog tags "Different domain". The remaining passkey routes are
human-only and accept either the UI bearer or the session cookie; only the login
options and completion pair is unauthenticated. These routes are served
natively by `curved serve` behind `PASSKEYS_UPSTREAM` (default `app-rs:4747`),
with Node the fallback; the statuses and payloads described here are unchanged,
including `200` for availability and login options, `201` for registration,
`204` for deletion, and `400`/`401` for a missing challenge, an unregistered
domain, or a failed assertion.

`GET /api/events` is the one exception: it authenticates by the `curved_session`
cookie only and ignores `Authorization`, because `EventSource` cannot set request
headers. A request with no cookie, including a bearer-only request, is
`401 not_authenticated` JSON. The rule is the same whether `curved serve` or the
Node fallback answers the stream.

`POST /api/session`, `POST /api/session/passkey/options`, and
`POST /api/session/passkey` are the unauthenticated `/api` routes; every other
route, including `GET /api/projects`, rejects requests without valid credentials
with `401 not_authenticated`.

## Realtime

Migration `0005` adds `notify_issue_change()`, which fires on
`after insert` and `after update` of `issues` and on `after insert` of
`issue_events`, calling `pg_notify('issues_changed', project_id::text)` for the
owning project. `GET /api/events` is a cookie-authenticated `text/event-stream`
that sends `ready` once the subscription exists, one `issues_changed` frame per
notification carrying the project id as `data`, and a `ping` every 25 seconds.
The serving process opens one lazy `LISTEN issues_changed` client and fans
notifications out to its subscribers; in `curved serve` that is one
`PgEventHub` per process, subscribing before the stream starts and unsubscribing
when the client disconnects. `curved serve` serves the stream by default behind
Caddy's `@events` matcher on `GET /api/events` (`EVENTS_UPSTREAM`, default
`app-rs:4747`); `EVENTS_UPSTREAM=app:4747` returns it to Node, and the frames,
headers, and auth rule are identical on either side. Migration
`0012` adds triggers on `project_features` that publish the same
`issues_changed` notification with the owning project id on insert and status
update, so an open project page refreshes its feature list on the existing
tick.

## Specs

Issues carry `isSpec`. `POST /api/issues` accepts `spec: true` for a human, and
`PATCH /api/issues/:key` accepts `spec: true|false` for a human. A spec is
created in `todo`; any other explicit status is `400 validation`, and an agent
token sending `spec: true` is `403 forbidden_transition`. Marking an existing
issue keeps `todo`, `in_progress`, or `done`, moves a `backlog` issue to `todo`
in the same transaction, and rejects `in_review` with `400 validation`. Marking a
Done issue keeps it Done and seals its children against reopening until the spec
is unmarked.
Unmarking is allowed from any status and leaves the status unchanged. Both mark
and unmark append a `spec` event; the backlog normalization then appends its own
`status` event.

A spec's legal moves are `todo -> in_progress`, `in_progress -> todo | done`, and
`done -> todo`, for humans only. An agent or `git` move on a spec is
`403 forbidden_transition`. A spec cannot enter `done` while a direct child is
not `done` (`409 illegal_transition`, message lists the child keys); a new child
under a `done` spec is `400 validation`, and reopening a child of a `done` spec
is `409 illegal_transition`. Specs are excluded from `progress`/`byStatus`,
`GET /api/ready`, and claim selection, so `?status=in_review` never returns one.
The GitHub webhook answers `200 {"ok":true,"ignored":true}` for a spec pull
request and records no event.

## Features

A project carries a numbered feature plan: `F1`, `F2`, ... assigned per project
at creation. A feature is independent of issues, claims, project progress, and
the board; it exists to plan work. Its statuses are `planned`, `in_progress`, and
`done`, with one closed graph: `planned -> in_progress`,
`in_progress -> planned | done`, and `done -> in_progress`. A feature payload
carries `id`, `projectId`, `projectKey`, `number`, `title`, `description`,
`status`, `allowedTransitions`, `createdAt`, and `updatedAt`;
`allowedTransitions` lists the successors the current status allows.

Any authenticated actor, human or agent, may create and list features. `title`
is trimmed to 1 to 200 characters and `description` is markdown text, empty
allowed, up to 20,000 characters. Only a human may move a feature: an agent or
`git` move is `403 forbidden_transition`, as is a `git` or `system` create.
An unknown project or feature number is `404 not_found`; an edge outside the
graph is `409 illegal_transition`; a bad title, description, status, or missing
field is `400 validation`. The number segment must be a positive integer, so a
malformed segment is a route 404.

`GET /api/projects/:key/features?status=planned|in_progress|done` returns
`{ features }` in number order; the status filter is optional.
`POST /api/projects/:key/features` takes `{ title, description? }` and returns
`201 { feature }`. `PATCH /api/projects/:key/features/:number` takes
`{ status }` and returns `{ feature }`; it is human only. Deleting a project
cascades to its features.

Project, feature, and issue `description` fields, and comment bodies, are
markdown text stored verbatim; the web client renders them as markdown and
never renders raw HTML.

## Labels and relations

Labels are per project: a label name is unique within its project, trimmed, 1 to
50 characters, and reused by every issue in that project that carries it. Setting
an issue's labels replaces its whole set, and an empty set clears it. Relations
are directed and only express blocking: one issue blocks another. Humans and
agents may add and remove a relation; `git` and `system` are rejected with
`403 forbidden_transition`. A relation may join any two existing issues in any
projects, including different projects, and neither issue needs to be claimed; a
spec may sit on either side, though agents still never move one. Adding an
existing edge or removing an absent one is idempotent and writes no event; a
self-relation is `400 validation` and an unknown key is `404 not_found`.

Both labels and relations are append-only timeline events with JSON bodies, a
`labels` event carrying the sorted label names and a `relation` event carrying
the blocking and blocked keys. The `relation` body is
`{"blocking":"X","blocked":"Y"}`, with `"removed":true` on a removal; when an
agent makes the change the body adds `"agent":"<name>"` after those fields, so an
agent add is `{"blocking":"X","blocked":"Y","agent":"name"}`. Every issue payload
carries `labels` and `relations: { blocks, blockedBy }`, where `blocks` holds the
keys this issue blocks and `blockedBy` the keys blocking it.
`ready` and `claim` exclude an issue while any issue blocking it is not `done`.
Issues in archived projects are never ready.

## Routes

| Method | Path | Auth | Result |
|---|---|---|---|
| `GET` | `/api/me` | human or agent | `{ actor }` |
| `POST` | `/api/session` | UI token in the `{ token }` body | Sets the cookie, returns `{ actor }` |
| `DELETE` | `/api/session` | human or agent | `204`, deletes the session row, clears the cookie |
| `GET` | `/api/passkeys/available` | none | `{ available, otherDomain }`; `cache-control: no-store` |
| `GET` | `/api/passkeys` | human only | `{ passkeys }` |
| `POST` | `/api/passkeys/options` | human only | registration options |
| `POST` | `/api/passkeys` | human only | `201 { passkey }` |
| `DELETE` | `/api/passkeys/:id` | human only | `204` |
| `POST` | `/api/session/passkey/options` | none | login options |
| `POST` | `/api/session/passkey` | none | `{ actor }` plus the session cookie |
| `GET` | `/api/projects` | human or agent | `{ projects }` with progress; archived rows are excluded unless `?includeArchived=true` |
| `POST` | `/api/projects` | human only | `201 { project }` |
| `GET` | `/api/projects/:key` | human or agent | `{ project }` with progress |
| `PATCH` | `/api/projects/:key` | human only | `{ project }`; `name`, `summary`, `description`, `status`, `priority`, `startDate`, `targetDate`, `archived`; `null` clears priority or a date, and a `key` field is `validation` |
| `DELETE` | `/api/projects/:key` | human only | `204`; body `{ confirmKey }` must repeat the key; removes the project with its issues, events, labels, relations, and features |
| `GET` | `/api/projects/:key/features` | human or agent | `{ features }` in number order; optional `status=planned\|in_progress\|done` |
| `POST` | `/api/projects/:key/features` | human or agent | `201 { feature }`; `{ title, description? }` |
| `PATCH` | `/api/projects/:key/features/:number` | human only | `{ feature }`; `{ status }`, only along the closed graph |
| `GET` | `/api/issues` | human or agent | `{ issues }`; optional `project` and `status` filters |
| `POST` | `/api/issues` | human or agent | `201 { issue }`; `{ project, title, description?, priority?, status?, parent?, spec? }`; `spec: true` is human-only and forces `todo` |
| `GET` | `/api/issues/:key` | human or agent | `{ issue, events, children }` |
| `PATCH` | `/api/issues/:key` | human only | `{ issue }`; `title`, `description`, `priority`, `spec`; `spec` appends a `spec` event and `project` is rejected |
| `POST` | `/api/issues/:key/transition` | human or agent | `{ issue }` |
| `POST` | `/api/issues/:key/comments` | human or agent | `{ event }` |
| `POST` | `/api/issues/:key/block` | agent only | `{ issue }` |
| `POST` | `/api/issues/:key/unblock` | human only | `{ issue }` |
| `POST` | `/api/issues/:key/release` | agent only | `{ issue }` |
| `POST` | `/api/issues/:key/labels` | human only | `{ issue }`; body `{ labels }` replaces the label set, upserting project labels |
| `POST` | `/api/issues/:key/relations` | human or agent | `{ issue }`; body `{ blocking }`, where `:key` is the blocked issue; idempotent |
| `DELETE` | `/api/issues/:key/relations/:blocking` | human or agent | `{ issue }`; idempotent |
| `GET` | `/api/ready` | human or agent | `{ ready, busy }`; `busy` is a string array of the caller's held keys, one per occupied project (empty for a human); optional `project` filter scopes `busy` to that project (malformed key is `validation`, unknown key is `not_found`); archived projects contribute no rows |
| `POST` | `/api/claims/next` | agent only | `{ issue }`; optional `project` filter (malformed key is `validation`, unknown key is `not_found`) |
| `GET` | `/api/events` | human session cookie only | `text/event-stream`; served by `curved serve` via `EVENTS_UPSTREAM` (default `app-rs:4747`), Node fallback until B11; `ready`, `issues_changed` (project id as `data`), and a 25 second `ping` |
| `POST` | `/webhooks/github` | `x-hub-signature-256` HMAC of the raw body | Outside `/api`; served by `curved serve` via `WEBHOOK_UPSTREAM` (default `app-rs:4747`); `{"ok":true}` when an issue moved, `{"ok":true,"ignored":true}` otherwise |

Mutating `/api` requests with a body must send `Content-Type: application/json`;
anything else is `400 validation`. An empty body reads as `{}`. The API sends no
CORS headers, so browser clients run on the same origin.

## Errors and static files

Errors share one shape, `{ "error": { "code", "message" } }`. `validation` maps to
400, `not_authenticated` to 401, `forbidden_transition` to 403, `not_found` to
404, the remaining service codes such as `agent_busy`, `duplicate`, and
`illegal_transition` to 409, and an unexpected failure to 500 with the detail
logged to stderr. An unknown `/api` path returns a JSON 404 and never falls back to
HTML.

Every top-level `GET`/`HEAD` outside `/api`, `/api/*`, and the exact
`/webhooks/github` is served by `curved serve` (Node when
`STATIC_UPSTREAM=app:4747`) from the SPA build: a matching file, otherwise
`index.html` for client-side routes. The exact
behavior is unchanged from the Node adapter: a decode failure, NUL, backslash,
or `.`/`..` segment is a plain-text 404; a missing file, directory, or
permission error falls back to `index.html`; `HEAD` returns the same headers
with no body. The document is `cache-control: no-cache`; `/assets/*` is
`public, max-age=31536000, immutable`. The source is `CURVED_WEB_DIST` when
set (a directory); otherwise release builds serve the `web/dist` embedded at
compile time and debug builds read `web/dist` relative to the cwd. When no
build exists the response is a 503 text naming `web/dist` and the build command,
with `cache-control: no-store`.

## GitHub webhook

`POST /webhooks/github` lets GitHub move issues, so a merged pull request retires
the issue without a human touching the board. The Rust `curved serve` (`app-rs`)
serves it by default: Caddy sends `POST /webhooks/github` to
`{$WEBHOOK_UPSTREAM:app-rs:4747}`, and `WEBHOOK_UPSTREAM=app:4747` returns the
route to the Node server until B11 (`npm run acceptance -- --webhook-node` proves
that fallback). The route sits outside `/api` and shares no credential with it:
it reads no cookie and no bearer header and authenticates only as a GitHub
delivery, accepted only when the `x-hub-signature-256` header equals the
HMAC-SHA256 of the request body keyed by `GITHUB_WEBHOOK_SECRET`.

The checks run in a fixed order. Only `POST` on the exact path reaches the route;
any other method, and a trailing slash, falls through to the 404 before the
secret or the body is touched. A blank or whitespace-only
`GITHUB_WEBHOOK_SECRET` answers `503 webhook_not_configured` without reading the
body. Otherwise the route reads the full body, rejects a payload above 1 MiB
(counted in UTF-16 code units, `400`), verifies the signature over the UTF-8
re-encoding of the lossy-decoded body with a constant-time compare
(`401 not_authenticated` on a missing or mismatched header), and only then
parses the JSON (`400` with `webhook body must be valid JSON`). The route
responds `{"ok":true}` when it moved an issue and `{"ok":true,"ignored":true}`
otherwise, so GitHub never retries.

The live repository hook posts to
`https://curv3d.duckdns.org/webhooks/github` (hook id 715784553, event
`pull_request`, content type `application/json`). Configure it with
`deploy/webhook.sh`: it derives the repository from `origin`, reads
`GITHUB_WEBHOOK_SECRET` and `CURVED_DOMAIN` from `deploy/.env`, and either
creates the hook or updates the existing hook with the same URL, so the secret is
reapplied on every run (GitHub never returns a stored secret). Pass
`--repo OWNER/NAME` and `--url URL` to target another repository or endpoint, and
`--dry-run` to print the plan. `npm run smoke:webhook` runs
`scripts/webhook-smoke.sh` against a stub `gh` and proves the create path, the
update path, the dry run, the missing-secret and localhost guards, and that the
secret never reaches the output or argv.

The host verifier proves the deployed boundary the same way: an unsigned
delivery is `401`, and a correctly signed unknown-key delivery is
`200 {"ok":true,"ignored":true}`.

The `x-github-event` header must read `pull_request`; deliveries carrying any
other event value are ignored. `GITHUB_WEBHOOK_SECRET` must be exported for the
process that serves the route (`curved serve` in production); until it is, the
route answers `503 webhook_not_configured`.

Only `pull_request` events act, and the payload's `action` with the
`pull_request` object's `draft` and `merged` decide the move. A non-draft
`opened`, a non-draft `reopened`, and `ready_for_review` move the issue to In
Review; a draft is ignored until it is ready; `closed` moves it to Done only
when the pull request merged. `closed` without a merge, every other action, and
every other event are acknowledged with `200 {"ok":true,"ignored":true}` so
GitHub does not retry the delivery. The same ignored response covers an unknown
issue key, a spec issue, a key whose issue cannot take the move, and a replay of
a move already made.

The issue key is read case-insensitively from the pull request branch
(`head.ref`) first and from the pull request title second, taking the first
`ABC-123` shaped match and normalizing it without padding, so `TAC-014` resolves
to `TAC-14` and `tac-14-fix-the-thing` resolves TAC-14. The first valid match
comes from the branch and then the title, and numbers below 1 are not keys. A
move the webhook makes is an ordinary status change by the `git` actor, so the
same transition graph and actor matrix apply, and its timeline event body reads
`pull request #<number> <action>`.

### Pull request workflow

1. `curved claim <PROJECT>` (or a human move) puts the issue in In Progress.
2. `curved git-branch <KEY>` prints `KEY-title-slug`; push it.
3. `gh pr create --base main --title "<KEY> <title>"`; the `opened` delivery
   moves the issue to In Review. A draft PR is ignored until `ready_for_review`.
4. `verify` runs on the PR. Merge; the `closed` delivery moves the issue to Done
   and the push to `main` deploys.

A `todo` issue is ignored by design: the claim or human move comes first.

To test locally, sign the exact bytes you send:

```sh
export GITHUB_WEBHOOK_SECRET=testsecret
body='{"action":"opened","number":7,"pull_request":{"number":7,"title":"TAC-14 fix the thing","merged":false,"head":{"ref":"tac-14-fix-the-thing"}}}'
sig="sha256=$(printf '%s' "$body" | openssl dgst -sha256 -hmac "$GITHUB_WEBHOOK_SECRET" -r | cut -d' ' -f1)"
curl -sS -X POST http://127.0.0.1:4747/webhooks/github \
  -H "content-type: application/json" \
  -H "x-github-event: pull_request" \
  -H "x-hub-signature-256: $sig" \
  --data-binary "$body"
```

`node` computes the same signature when `openssl` is not at hand:

```sh
sig="sha256=$(node -e 'const c=require("node:crypto");process.stdout.write(c.createHmac("sha256",process.env.GITHUB_WEBHOOK_SECRET).update(process.argv[1],"utf8").digest("hex"))' "$body")"
```

A delivery whose key resolves to a movable issue replies `{"ok":true}` and the
issue appears in In Review on the board. Repeating the same body replies
`{"ok":true,"ignored":true}`, because the move has already been made. For the
merge case send `"action":"closed"` at the top level with `"merged":true` inside
`pull_request`.
