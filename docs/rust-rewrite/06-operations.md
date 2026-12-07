# 06 - Operations: deployment, CI, and cutover for the Rust rewrite
Status: planning. This is the operations contract for the rewrite. It inventories
configuration, process lifecycle, container/deploy surface, CI, the Rust deployment
shape, and the cutover runbook. No implementation code; the one Rust enum is
illustrative.

Non-negotiable: the Postgres schema, `schema_migrations` ledger, migration filenames,
and advisory lock keys stay identical (`src/adapters/postgres/migrate.ts:7,74,83`);
the HTTP contract the SPA consumes stays identical; the env-var contract including
token hashing stays identical; Caddy remains the only TLS edge and `/api/events`
stays unbuffered (`deploy/Caddyfile:21-25`).

## 1. Configuration
`loadConfig()` reads the environment and, if present, a `.env` in the working
directory without overriding already-set variables (`src/composition/config.ts:120-128`;
`.env` is excluded from the image, `.dockerignore:2`).

### 1.1 Application variables (server, CLI, MCP, migrate)
| Variable | Default | Required | Validation / semantics | Read by |
|---|---|---|---|---|
| `DATABASE_URL` | `postgres://curved:curved@127.0.0.1:55432/curved` | Yes in production (Compose always sets it) | Passed to `pg` unchanged | server `src/composition/server.ts:17`, CLI `src/composition/cli.ts:15`, MCP `src/composition/mcp.ts:13`, migrate `src/adapters/postgres/migrate.ts:7` |
| `TEST_DATABASE_URL` | `.../curved_test` | No | None | tests only |
| `PORT` | `4747` | No | Integer 1-65535, else throw (`src/composition/config.ts:26-35`) | server `src/composition/server.ts:33`; new Rust healthcheck |
| `CURVED_UI_TOKEN` | `""` | Server yes: empty prints to stderr and exits 1 (`src/composition/server.ts:10-15`); Compose requires it (`deploy/docker-compose.yml:38`); CLI/MCP do not require it | SHA-256 then constant-time compare (`src/adapters/http/auth.ts:140`, `src/adapters/timing-safe.ts:8-11`) | server auth, `POST /api/session`, Compose healthcheck, release probe, rotate workflow |
| `GITHUB_WEBHOOK_SECRET` | `""` | No at boot; empty -> `webhook_not_configured` (`src/adapters/http/webhook.ts:34-37`); Compose requires it (`deploy/docker-compose.yml:39`) | HMAC-SHA256 over raw body (`src/adapters/http/webhook.ts:43-44`) | server webhook |
| `CURVED_AGENT_TOKEN` | `""` | No | Trimmed; blank/unknown -> `not_authenticated` | CLI `src/composition/cli.ts:11`, MCP `src/composition/mcp.ts:19` |
| `COOKIE_SECURE` | `false` app; Compose `1` (`deploy/docker-compose.yml:40`) | No | Exactly `1/true/0/false`, case-insensitive, else throw (`src/composition/config.ts:37-49`) | server session cookies; the app never terminates TLS |
| `CURVED_WEBAUTHN_ORIGINS` | `https://$CURVED_DOMAIN` if set, else localhost:4747 and :5173 | No | Comma list; each parses as http(s) and is a bare origin (`src/composition/config.ts:53-89`) | server passkey routes |
| `CURVED_WEBAUTHN_RP_ID` | First origin hostname | No | Lowercased; every origin host equals it or is a subdomain (`src/composition/config.ts:99-114`) | server passkey routes |
| `CURVED_DOMAIN` | `""` app; Compose `localhost` (`deploy/docker-compose.yml:41`) | No | Only derives WebAuthn origins when that list is unset (`src/composition/config.ts:61-64`) | server fallback, Caddy `deploy/Caddyfile:11`, release probe, rotate |
| `NODE_ENV` | `production` (`Dockerfile:18`) | No | Node-only | Node runtime; the Vite build reads no app var (relative `/api` URLs) |
| `RUST_LOG` (new) | `info` | No | tracing filter | Rust server/CLI/MCP |
| `CURVED_WEB_DIST` (new) | embedded SPA | No | Dev-only path override | Rust server |

### 1.2 Compose, edge, scripts, CI
| Variable | Default | Consumer |
|---|---|---|
| `POSTGRES_USER` / `POSTGRES_PASSWORD` / `POSTGRES_DB` | none | Compose `:?` fails without them (`deploy/docker-compose.yml:12-14,36`); backup/restore |
| `CURVED_DB_PORT` | `55432` | loopback bind `deploy/docker-compose.yml:16-17` |
| `CURVED_HTTP_PORT` / `CURVED_HTTPS_PORT` | `80` / `443` | Caddy publication `deploy/docker-compose.yml:76-79` |
| `CURVED_IMAGE` | `curved:latest` | app image `deploy/docker-compose.yml:27` |
| `ACME_EMAIL` | `internal` (empty mapped by Compose, `deploy/docker-compose.yml:72`) | Caddy `deploy/Caddyfile:12`; release HSTS gate `deploy/release.sh:281-298` |
| `CURVED_HSTS_MAX_AGE` | empty = no header (`deploy/docker-compose.yml:74`) | Caddy `deploy/Caddyfile:14-15`; release probe |
| `CURVED_BACKUP_DIR` | `/srv/curved/backups` (`deploy/backup.sh:44`) | backup/restore, backup unit |
| `CURVED_RELEASE_STATE` | `/srv/curved/release-state` (`deploy/release.sh:47`) | release, preflight |
| `RELEASE_PROBE_ATTEMPTS` / `RELEASE_PROBE_INTERVAL` | `30` / `2` (`deploy/release.sh:48-49`) | release probe |
| `CURVED_KEEPALIVE_SECONDS` / `CURVED_KEEPALIVE_CPUS` | `600` / `0` (`deploy/keepalive.sh:20-21`) | keepalive |
| `CURVED_DEPLOY_HOST`/`_USER`/`CURVED_SSH_IDENTITY`/`CURVED_SSH_KNOWN_HOSTS` | none / `deploy` (`deploy/agent-tunnel.sh:25-28`) | tunnel, preflight |
| `CURVED_TUNNEL_LOCAL_PORT` / `_REMOTE_PORT` | `55433` / `55432` (`deploy/agent-tunnel.sh:29-30`) | tunnel |
| `SMOKE_PORT` | free port (`scripts/container-smoke.sh:91-101`) | container smoke |
| `DATABASE_URL`, `TEST_DATABASE_URL` | repo defaults | CI verify job (`.github/workflows/verify.yml:48-49`) |
| `CURVED_BIN` (new) | `target/release/curved` | acceptance runner after the CLI swap |

### 1.3 Compatibility-critical details
- Token minting is `crv_` + 24 random bytes base64url (32 unpadded chars); storage is
  lowercase hex SHA-256 of the whole string including the prefix
  (`src/adapters/token-codec.ts:4-18`). A different hash or encoding makes every
  existing agent token unusable and unrecoverable. Highest-risk item in the rewrite.
- Sessions are 24 random bytes base64url, stored as SHA-256, 30-day lifetime
  (`src/adapters/token-codec.ts:22`, `src/application/sessions.ts:4`). A mismatch logs out all browsers.
- UI bearer comparison hashes both sides before constant-time equality so lengths
  match (`src/adapters/timing-safe.ts:8-11`); Rust must not use `==`.
- GitHub webhook deliveries are not deduplicated: there is no `X-GitHub-Delivery`
  state, and a replayed event is suppressed only by the illegal-transition swallow
  (`src/application/github.ts:32-36,96-108`). Do not add dedupe state.
- WebAuthn RP ID/origins are validated at process start and a bad value exits 1
  (`src/composition/config.ts:91-116`); stored passkey material (`migrations/0006`,
  `0008`) must verify under the Rust library before passkey routes move.

## 2. Process lifecycle
Startup order (`src/composition/server.ts:9-40`): load config (any throw -> stderr + exit 1 via
`src/composition/server.ts:74-78`) -> require non-empty UI token (exit 1, `:10-15`) -> create pool,
max 10 (`:17`, `src/adapters/postgres/pool.ts:61`) -> create event hub, which connects lazily on the first
SSE subscriber and reconnects after 1 s (`ARCH.md:413`) -> build app (`:20-28`) ->
listen on `PORT` and print exactly
`curved listening on http://127.0.0.1:<port>` to stdout (`:31-40`). The acceptance
harness matches that substring literally (`scripts/acceptance.mjs:1716`), so Rust
must keep the wording and stream.

Shutdown (`src/composition/server.ts:42-68`): close the hub, stop accepting and force-close all
connections including SSE (`:55-58`), close the pool, exit 0 (`:62`). `SIGINT` and
`SIGTERM` both trigger it (`:70-71`). Rust must bound the drain well under Docker's
default 10 s stop grace.

| Situation | Exit | Evidence |
|---|---|---|
| Clean SIGINT/SIGTERM | 0 | `src/composition/server.ts:62` |
| Missing UI token | 1 | `src/composition/server.ts:10-15` |
| Invalid config / bind error | 1 | `src/composition/config.ts:26-116`, `src/composition/server.ts:74-78` |
| Migration failure | 1; previous app still serves | `src/composition/migrate.ts:23-24`, `deploy/release.sh:382-386` |
| CLI command / usage error | 1 / 2 | `docs/cli.md:5-6` |
| Healthcheck (new) | 0 healthy, 1 unhealthy | replaces the Node probe |

MCP serves stdio until stdin ends or a signal, then closes the handle and pool
(`src/composition/mcp.ts:10-50`). The CLI loads config, runs one command, and sets the exit code
(`src/composition/cli.ts:8-21`). Logging: normal output and the listening line on stdout
(`src/composition/server.ts:38`), errors on stderr (`src/composition/server.ts:11,76`; `src/composition/mcp.ts:21`), plain text so
Docker's `json-file` 10 MB x 3 rotation applies (`deploy/provisioning.md:784`).
Never print tokens or secrets; the release smoke asserts the bearer never appears
in output (`scripts/release-smoke.sh:600`), and the rotate workflow sends the token
over stdin (`.github/workflows/rotate-ui-token.yml:99`).

## 3. Current container and deployment surface
### 3.1 Image
`Dockerfile` is a two-stage `node:26-slim` build (`:3,16`): `npm ci` (`:7`), copy
`web`/`src` (`:10-11`), `npm run build:web` (`:13`), `npm prune --omit=dev` (`:14`);
runtime copies `package.json`, `node_modules`, `src`, `web/dist`, `migrations`
(`:20-24`), runs as `USER node` (`:26`), exposes 4747 (`:27`), and runs
`node src/composition/server.ts` (`:28`). `.dockerignore` excludes `web/dist`,
`.env`, tests, scripts, deploy assets (`:2,5,8-12`), so the SPA must be built in the
image. The SPA root defaults to `resolve(process.cwd(), "web/dist")`
(`src/adapters/http/app.ts:305`), i.e. `/app/web/dist`; cache headers are
`immutable` for `assets/` and `no-cache` otherwise (`src/adapters/static/spa.ts:25-29`), missing build
returns 503 (`src/adapters/static/spa.ts:84-85`).

### 3.2 Compose and Caddy
| Service | Facts |
|---|---|
| `db` | `postgres:18-alpine`, loopback-only `127.0.0.1:${CURVED_DB_PORT:-55432}`, `pg_isready` health (`deploy/docker-compose.yml:9-25`) |
| `app` | builds root Dockerfile, depends on `db` healthy, env 1.1, command `sh -c "node migrate && exec node server"` (`deploy/docker-compose.yml:44-47`), no host ports, exposes 4747, token-gated `/api/projects` healthcheck via `node -e fetch(...)` (`deploy/docker-compose.yml:52-61`) |
| `caddy` | `caddy:2.10-alpine`, depends on `app` healthy (`deploy/docker-compose.yml:66-68`), ports 76-79, mounts `deploy/Caddyfile` read-only plus data/config volumes (`deploy/docker-compose.yml:80-83`) |

Caddy contract: `tls {$ACME_EMAIL:internal}` (`deploy/Caddyfile:12`); HSTS only when the
env var is non-empty (`:14-15`); compression except `/api/events` (`:18-19`);
dedicated SSE route with `flush_interval -1` (`:21-25`); default
`reverse_proxy app:4747` (`:28-30`). Rust must listen on 4747 and emit
`text/event-stream` with `cache-control: no-cache, no-transform` and
`x-accel-buffering: no` (`src/adapters/sse/stream.ts:137-139`), a `ready` frame, `issues_changed`
frames, and a 25 s `ping` (`src/adapters/sse/stream.ts:4,6-7,123-125`).

### 3.3 Release order and recovery
| Step | Behavior | Evidence |
|---|---|---|
| 1 | `up -d --wait db` | `deploy/release.sh:367` |
| 2 | pre-deploy backup; failure aborts before build/migrate/tag | `deploy/release.sh:371-374` |
| 3 | `compose build app` | `deploy/release.sh:377` |
| 4 | one-shot `run --rm --no-deps -T app node src/composition/migrate.ts` | `deploy/release.sh:382-386` |
| 5 | recreate `app`, wait healthy | `deploy/release.sh:389` |
| 6 | recreate/reload `caddy` | `deploy/release.sh:393` |
| 7 | probe `https://$DOMAIN/api/projects` with the bearer; internal CA via `--cacert`, ACME requires HSTS | `deploy/release.sh:260-366` |
| 8 | tag `curved:latest`, atomically write `tag`/`sha`/`at` state | `deploy/release.sh:399-401`, `:232-246` |

Rollback normalizes `curved:<tag>`, requires the image locally, recreates `app` and
`caddy`, runs no migrations and no backup, and warns that an incompatible migration
needs a database restore (`deploy/release.sh:405-430`, warning `:418`). The state file
defaults outside the checkout so `git reset --hard` cannot erase it (`:47`).

Recovery is Node-free: `deploy/backup.sh` uses `docker compose`, `pg_dump -Fc`, `tar`,
`flock`, `sha256sum` (`deploy/backup.sh:207-208,282-300`); `deploy/restore.sh` stops `app` by
name (`:248`), runs `pg_restore --clean --if-exists` (`:267-270`), and restores
Caddy volumes through the Caddy image (`:302-312`). `deploy/keepalive.sh` and
`deploy/agent-tunnel.sh` are Bash/SSH only. Parity: `deploy/agent-preflight.sh` compares local
`HEAD` to the `sha=` line of the release state (`deploy/agent-preflight.sh:200-259`).

### 3.4 Node/npm assumption inventory
| Location | Assumption | Change | Risk |
|---|---|---|---|
| `Dockerfile:3,7,13,14,16,20-24,26,28` | Node build, npm ci, Vite, prune, Node runtime, `node src/composition/server.ts` | Replace with Rust + web-builder stages (5) | Rust build needs `web/dist` at compile time; `.dockerignore` must add `target/` |
| `deploy/docker-compose.yml:44-47` | `sh -c "node migrate && exec node server"` | Exec form `["/curved","serve"]`; migration is one-shot `curved migrate` before the service starts, never inside `serve` | Distroless has no `sh` |
| `deploy/docker-compose.yml:52-61` | healthcheck `node -e fetch` | `["CMD","/curved","healthcheck"]`, same endpoint/bearer/2xx | Must fail closed without a token |
| `deploy/docker-compose.yml:27`; `deploy/release.sh:377-390` | `app` builds/deploys Node | Add the Rust service/image during migration; make `app` Rust at the end | Both services need health gating |
| `deploy/release.sh:382` | `node src/composition/migrate.ts` | `run ... <service> /curved migrate` | `scripts/release-smoke.sh:296` asserts the old string |
| `deploy/release.sh:421` | rollback recreates `app` only | Recreate every app service or add a Rust tag | Partial rollback leaves the bad image serving |
| `deploy/verify-host.sh:1046` | HMAC via `node -e` inside `app` | `curved hmac` subcommand (secret off argv) | Distroless has no node/openssl |
| `deploy/provisioning.md:1240,2327,2385-2386,2597,2645` | runbook uses `node src/composition/*` and `npm run cli/mcp` | `docker compose run ... /curved ...` and `curved ...` | Stale runbooks break recovery |
| `docs/operations.md:5-9,27,116,244,335,456-457`; `docs/development.md:5,15-31` | documents the Node image, migration, CLI, dev commands | Rewrite for the Rust image, `curved migrate`, `curved ...`, new gates | Docs are operational truth |
| `scripts/container-smoke.sh:199,209,222` | `node src/composition/migrate.ts`, `id -u`, `/app/web/dist`, `/app/migrations` | `/curved migrate`; inspect `.Config.User`; embedded assets or keep the dist path | No shell/`id` in distroless |
| `scripts/release-smoke.sh:296` | asserts the Node migrate command in the docker log | Assert `/curved migrate` | Stub gate would bless an obsolete contract |
| `scripts/db.sh:65` | `node src/composition/migrate.ts` | `target/release/curved migrate` or a wrapper | Local setup must not need Node |
| `scripts/acceptance.sh:19,21`; `scripts/acceptance.mjs:405,1287,1695,1716,3212` | `npm start`, `node .../{cli,mcp}.ts`, `node .../migrate.ts`, listening line | Spawn `$CURVED_BIN`; `migrate` is checked by exit status only, never by stdout; keep the exact listening line | Harness must know the binary path |
| `scripts/init.sh:8-13` | `npm install/check/build/start` | cargo equivalents plus retained web commands | `clean-state.sh` calls it |
| `.github/workflows/verify.yml:61-68,70-83` | Node 26, npm ci, typecheck, arch, docs, tests, web build | Keep Node for web/docs; add Rust fmt/clippy/test; replace backend arch walk | Node cannot leave CI: the SPA still builds |
| `.github/workflows/verify.yml:89-141` | deploy job runs `deploy/release.sh` | Unchanged | Image builds on the host, not the runner |
| `.github/workflows/rotate-ui-token.yml:73,76` | re-runs `deploy/release.sh` | Unchanged if release and `/api/session` are preserved | Inherits all release changes |
| `scripts/agent-smoke.sh:232,256`; `scripts/webhook-live.sh:104,171,177,238,254` | Node port fixture and `node -e` JSON parsing | Optional: keep, or use `python3`/`jq` | Dev/drill-only; never on the host, Node remains in dev/CI |
| `scripts/check-architecture.mjs:88-100,204-205` | Node walker with web rules and the `src/domain` exception | Split: web-only checker plus Rust crate-boundary check | Deleting `src/domain` breaks the SPA (4.3) |
| `scripts/check-docs.mjs:1-2` | Node link/path checker | Keep unchanged | None; Node remains for the web toolchain |
| `package.json` scripts (`start`,`cli`,`mcp`,`migrate`,`build:web`) | process entry points | Keep `build:web`; make runtime scripts wrappers or delete | Docs/users reference these names |

## 4. CI impact
### 4.1 `verify`
Keep the Postgres 18 service, both database URLs, concurrency, and the main guard
(`.github/workflows/verify.yml:33-59`). Keep Node 26 and `npm ci`
(`.github/workflows/verify.yml:61-68`) because the SPA and docs checker are TypeScript/Node;
build `web/dist` before any `cargo test`/`cargo build` that embeds it.

| Step | Verdict | Note |
|---|---|---|
| Web typecheck | Keep/adjust | `npm run typecheck` also checks the server; keep a `tsc -p tsconfig.web.json` step because Vite does not typecheck |
| `npm run build:web` | Keep | Also required before the release image build (`:83`) |
| `npm run check:docs` | Keep | `scripts/check-docs.mjs` is content-level (`:77`) |
| `npm run check:arch` | Replace | Web rules stay; backend rules become a Rust crate-boundary check (`:74`) |
| `npm test` | Replace | `cargo test --workspace` against the Postgres service; `test/*.test.ts` is removed |
| Server typecheck | Replace | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo check` |
| New | Add | `cargo audit`/`cargo deny` (dependency policy) and a Docker build smoke, optional but recommended |

### 4.2 Deploy and token rotation
The `deploy` job stays `needs: verify`, main-only, with the same three secrets and
the same `git fetch/reset` + `./deploy/release.sh` remote command
(`.github/workflows/verify.yml:89-141`). The runner needs no Rust. The
`.github/workflows/rotate-ui-token.yml` workflow is unchanged in shape: stdin token, env rewrite,
`deploy/release.sh`, then a 200 from `POST /api/session`
(`.github/workflows/rotate-ui-token.yml:60-99`). The Rust session route must keep the
`{ "token": ... }` body, cookie, and 200 response.

### 4.3 SPA/backend TypeScript coupling
`web/src/domain/presentation.ts:1-2`, `web/src/domain/types.ts:1,8`, and
`web/src/domain/project-key.ts:1` import `src/domain/features.ts`, `src/domain/status.ts`, and
`src/domain/keys.ts`, which the architecture gate explicitly allows
(`scripts/check-architecture.mjs:88-100`). Deleting `src/` breaks the web build.
Before the final cutover, move those three modules under `web/src/domain/` (or a
shared directory included by `tsconfig.web.json`), update the five imports, and
replace the exception with "web imports nothing from the backend tree".

## 5. Rust deployment design
Recommendation: one `curved` binary with subcommands. The CLI and MCP share config,
pool, and SQL, and one artifact is simpler to ship to agent machines and the image.
Illustrative only:

```rust
enum Command {
    Serve, Migrate, Mcp, Healthcheck, Version, Hmac,
    Cli(Vec<String>), // default: project/issue/feature/agent/...
}
```

Reserved words are `serve`, `migrate`, `mcp`, `healthcheck`, `version`, `hmac`;
anything else routes to the CLI, preserving the documented `curved issue add ...`
surface (`docs/cli.md:3-6`). `serve` never migrates; migration is the one-shot
`curved migrate`.

- Targets: `aarch64-unknown-linux-musl` for the A1 host, `x86_64-unknown-linux-musl`
  for x86. A static musl binary removes glibc coupling and works in a scratch-like
  runtime; use `rustls` (no OpenSSL). Fallback to glibc on `debian:bookworm-slim` if
  musl DNS for `db` or a crypto crate misbehaves [INFERENCE]. Keep the runtime as one
  Dockerfile stage so the switch is small.
- Multi-stage: (1) `web`: `node:26-slim`, `npm ci`, `npm run build:web`; (2) `build`:
  Rust + musl target, copy manifests first for cache, then crates, `migrations/`,
  `web/dist`, `cargo build --release --locked --target <triple>` (cargo-chef
  optional); (3) runtime: `gcr.io/distroless/static-debian12:nonroot` or `scratch`
  plus CA certs, copy `/curved`, `USER nonroot` (65532), `EXPOSE 4747`,
  `ENTRYPOINT ["/curved"]`, `CMD ["serve"]`. Add `target/` to `.dockerignore`; the
  build context needs `Cargo.toml`, `Cargo.lock`, crates, `migrations/`, `web/`,
  `package*.json`.
- SPA: embed `web/dist` in release with `rust-embed`/`include_dir!`; debug builds read
  `CURVED_WEB_DIST` (default `web/dist`) and tolerate a missing dist. Preserve SPA fallback, traversal 404, the
  503 dev message, `immutable` asset cache, `no-cache` for the rest, and `.map`
  serving (`src/adapters/static/spa.ts:25-29,60-110`). Copying `web/dist` instead is acceptable if the
  existing smoke paths are kept; then set `CURVED_WEB_DIST=/app/web/dist`.
- Migrations: embed `migrations/*.sql` from the repo root. Reproduce version =
  filename, lexicographic order, the exact ledger, one transaction per file,
  `pg_advisory_lock(727274)`, and the CLI output contract: `already up to date\n` when
  nothing was applied, else the comma-joined applied versions (`v1, v2\n`); release
  reads the exit status, never stdout (`src/adapters/cli/cli.ts:1362-1370`;
  `src/adapters/postgres/migrate.ts:20-58,74,83`). The Node runner's per-line
  `applied <version>` output retires with the Node entrypoint. This is what lets
  Node and Rust runners coexist and keeps old backups restorable.
- Healthcheck: GET `127.0.0.1:$PORT/api/projects` with the UI bearer, short timeout,
  exit 0 on 2xx. This preserves "healthy means authenticated API"
  (`deploy/docker-compose.yml:52-61`).
- Signals: SIGTERM/SIGINT -> stop accepting -> abort SSE -> close LISTEN -> close
  pool -> exit 0, bounded under 10 s (mirror `src/composition/server.ts:42-68`). Keep compose
  `start_period`, intervals, and retries unchanged.
- Size: current Node image is several hundred MB [INFERENCE] because of the Node base
  and `node_modules`; a static binary plus embedded SPA should be tens of MB. Measure
  with `docker image ls` during implementation and record it; do not promise a number
  in runbooks first.

## 6. Cutover runbook
### 6.1 CLI first (same database)
Preconditions: full `docs/cli.md` surface, exit codes 1/2, `--json` output, and the
`crv_` mint/hash from 1.3.

1. Add `curved version` (`<semver>+<git-sha>`) and `curved migrate`.
2. Point local gates at the binary: `CURVED_BIN`, `scripts/db.sh:65`,
   `scripts/acceptance.mjs:405,1287,3212`, `scripts/init.sh:8-13`.
3. Update `docs/cli.md`, `docs/clients.md`, `docs/operations.md:243-245`, and
   `deploy/provisioning.md:2327,2385-2386`. Keep `npm run mcp` only as a dev shim if
   useful.
4. Agent machines build/install the binary from the deployed commit; extend
   `deploy/agent-preflight.sh` to compare `curved version`'s commit to the release state, not
   just the checkout (`deploy/agent-preflight.sh:200-259`).
5. Rollback: keep the Node CLI for one release cycle; revert the scripts/docs and
   remove the binary. No data changes.

Host token minting becomes `docker compose run ... /curved agent add`; the host never
needs a local Rust toolchain.

### 6.2 Backend one endpoint at a time, side by side
Run both backends against the same Postgres and split traffic at Caddy.

1. Add `app-rs` (Rust image, same env/DB, own healthcheck). Keep Node `app` as the
   default.
2. Route explicit prefixes to `app-rs`, fallback to `app`, ordering matchers
   most-specific first (nested features before the broader projects route, `/api/events`
   before `/api/*`). Keep `/api/events` on one backend at a time; both see the same
   LISTEN channel.
3. Each release: migrate once with `/curved migrate`, start both, probe both
   internally before flipping routes, then probe the moved prefix specifically.
   The public probe only tests whatever Caddy routes, so add
   `docker compose exec app-rs /curved healthcheck` as a pre-tag gate.
4. Flip one prefix per release, moving a resource's reads and writes together.
   Suggested order: `ready`, `issues`, `projects` with nested features, then
   labels/relations/comments, `events`, identity (`session`,`me`), passkeys,
   `webhooks/github`, SPA. Passkeys last because stored credentials must verify.
5. Rollback is a route flip: restore the previous `deploy/routes.caddy` snippet and
   reload Caddy. The snippet is mounted from the checkout
   (`deploy/docker-compose.yml:81`) and imported by `deploy/Caddyfile`;
   `deploy/release.sh:393` uses `up -d --no-deps caddy`, which may not reload a changed
   mounted file. Add an explicit
   `docker compose exec -T caddy caddy reload --config /etc/caddy/Caddyfile` after
   `up`. `deploy/release.sh rollback <tag>` does not revert the snippet; a full routing
   rollback needs `git checkout <prev> -- deploy/routes.caddy` (or a revert) plus reload.

### 6.3 Finish and remove Node
1. Route the fallback to `app-rs`; soak all endpoints.
2. Remove Node service/Dockerfile stage and the Node-only smoke assertions (3.4).
3. Rename `app-rs` to `app` so `deploy/release.sh`, `deploy/restore.sh:248`, and
   the `deploy/routes.caddy` upstreams keep working.
4. Add the Rust tag to release state, keep `sha=` for
   `deploy/agent-preflight.sh:241-246`, and delete Node-era docs/scripts.

### 6.4 Data compatibility and migration ownership
- One schema, one ledger, one lock. Only `curved migrate` writes schema during
  cutover, once per release before app recreation (`deploy/release.sh:382-386`). Both
  binaries read the same files until Node is removed.
- Use expand-contract while both run: add nullable columns/tables, migrate readers and
  writers, drop later. The rollback warning already says an incompatible migration
  needs a restore, not an image rollback (`deploy/release.sh:418`).
- Backups stay valid: `pg_dump`/`pg_restore` are schema/data-level and migration
  filenames do not change. Never renumber files or edit ledger history.
- Restore stops only `app` (`deploy/restore.sh:248`). During side-by-side, stop `app-rs` too
  or a Postgres restore can leave Rust serving stale data.

### 6.5 Checklist
- [ ] Token hash/encoding, session hash, UI constant-time compare, WebAuthn
      origin/RP validation proven with golden tests.
- [ ] `curved migrate` output (comma-joined versions or `already up to date`), lock,
      and ledger identical; concurrent-run test.
- [ ] Healthcheck 0/1; SIGTERM closes SSE and exits 0 within the grace period.
- [ ] SPA headers/fallback and `ready`/`issues_changed`/`ping` frames match.
- [ ] `curved version` commit matches release state; preflight updated.
- [ ] Caddy reload/route rollback rehearsed; pre-cutover backup drilled and migrated.
- [ ] `deploy/verify-host.sh` webhook check replaced and passing.
- [ ] Every row in 3.4 owned, changed, or explicitly "stays Node".

## 7. Open questions and risks
| Item | Risk / question | Resolution |
|---|---|---|
| musl vs glibc | `db` DNS, crate compatibility, performance | Default static musl; validate early; keep a glibc stage as fallback |
| WebAuthn parity | Stored passkey rows must verify under a new library | Prove with live credentials in a drill; move passkeys last; keep Node until proven |
| Caddy reload/rollback | `up -d` may not reload a mounted file; image rollback does not revert routes | Add explicit `caddy reload`; revert `deploy/routes.caddy` by commit |
| Two backends, one DB | connection counts, shared locks, split writes | Move one resource at a time; pool per process 10; locks shared by design (`ARCH.md:406-407`) |
| Restore during cutover | `deploy/restore.sh` stops only `app` | Add the second service to the stop step |
| CLI distribution | agent machines need the right commit | versioned artifact or build from checkout; `curved version` in preflight |
| Cold Rust build | 2 vCPU, 7-day build-cache prune, 60 min deploy timeout | cache cargo layers, measure a cold release, extend prune retention if needed |
| Distroless | no shell/`id`/`curl`/`node` in runtime | probes as `curved` subcommands; assert image metadata in smoke |
| Embedded SPA | rebuild binary for SPA changes | embed in release, `CURVED_WEB_DIST` in debug; keep `build:web` in CI and Docker |
| Web imports `src/domain` | deleting `src/` breaks the SPA | move the three modules under `web/src/domain` before the final cutover |
