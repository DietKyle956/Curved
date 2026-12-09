# Operations

## Container image

The root `Dockerfile` is a multi-stage build. A web stage on `node:26-slim` runs
`npm ci` and `npm run build:web`, and a Rust stage installs the musl target for
Docker's `TARGETARCH` (`amd64` builds `x86_64-unknown-linux-musl`, `arm64`
builds `aarch64-unknown-linux-musl`, with `rustls` and no OpenSSL), copies
`web/dist` from the web stage, and builds `/curved` with the SPA embedded in the
release binary. The runtime stage stays `node:26-slim` for the transition: it
copies `package.json`, the production `node_modules`, `src`, `migrations`,
`web/dist` (for the Node server), and the Rust binary at `/curved`, and runs as
the non-root `node` user. It has
no `ENTRYPOINT` and `CMD ["/curved","serve"]`; the Node `app` service overrides
the command with `node src/composition/server.ts`, and the Rust `app-rs` service
uses the default. The runtime needs only `DATABASE_URL`, `PORT`, and
`CURVED_UI_TOKEN`. The image intentionally excludes `.env`, tests, `scripts`,
and deployment assets. The example below uses host networking so
`127.0.0.1:55432` reaches the Postgres running on the host.

```sh
docker build -t curved:latest .
docker run --rm --network=host \
  -e DATABASE_URL=postgres://curved:curved@127.0.0.1:55432/curved \
  -e PORT=4747 \
  -e CURVED_UI_TOKEN=<your token> \
  curved:latest
```

`npm run smoke:container` runs `bash scripts/container-smoke.sh`, the container
contract gate. It starts the local Postgres with `scripts/db.sh`, builds
`curved:container-smoke`, runs it with host networking on a temporary port and
token, and asserts the SPA shell, `401` for an unauthenticated
`GET /api/projects`, `200` for the authenticated call, the in-image
`/curved migrate` reporting `already up to date`, a non-root user, and the
absent `.env`, test, script, and deployment paths.

The Node migration runner is gone at B0. Deployment and local gates apply
migrations with `/curved migrate` in the image or `curved migrate` from a
checkout; both print the comma-joined applied versions once or
`already up to date`.

`--platform <platform>` builds and runs the image for another architecture, for
example `--platform linux/arm64`, when the host can execute that platform.
`--build-only` stops after a successful build, so a cross-architecture build such
as `--platform linux/arm64 --build-only` proves the Dockerfile is
architecture-neutral without emulating the runtime. `--keep` keeps the built
image. The Dockerfile is architecture-neutral: it builds natively on x64 locally
and on the arm64 VM.

## Production compose stack

[Container image](#container-image) covers the artifact; this section covers the
stack that runs it. `deploy/docker-compose.yml` is the production stack under the
Compose project `curved-prod`, with four services:

- `db` is `postgres:18-alpine`, published only on
  `127.0.0.1:${CURVED_DB_PORT:-55432}:5432`.
- `app` runs the same `curved:<short>` image with the Node server as the
  default upstream, and publishes no host port at all.
- `app-rs` runs the same image with its default `CMD ["/curved","serve"]` and
  the same environment as `app`, publishes no host port, and probes
  `curved healthcheck` (B1: a Postgres ping plus a loopback listener check).
- `caddy` is `caddy:2.10-alpine`, depends on both app services being healthy,
  imports `deploy/routes.caddy`, and publishes `${CURVED_HTTP_PORT:-80}:80`,
  `${CURVED_HTTPS_PORT:-443}:443`, and 443/udp.

Startup is health-gated in order: `db` healthy, then `app` and `app-rs`
healthy, then `caddy`. At B1 the route snippet has a `@reads` GET matcher for
`/api/me`, `/api/ready`, `/api/projects`,
`/api/projects/*`, `/api/issues`, and `/api/issues/*`, proxied to
`READS_UPSTREAM` (default `app-rs:4747`); B2 adds a `@session` matcher for
`POST` and `DELETE /api/session`, proxied to `SESSION_UPSTREAM` (default
`app-rs:4747`); B3 adds a `@writes` matcher for `POST /api/projects` and
`POST`, `PATCH`, and `DELETE` under `/api/projects/*`, proxied to
`WRITES_UPSTREAM` (default `app-rs:4747`), which owns project create, patch,
and delete plus feature create and move, while `GET` on those paths stays with
`@reads`; B4 adds three matchers for issue writes: `@issue_create` (`POST
/api/issues`), `@issue_patch` (`PATCH` on the single segment `/api/issues/*`),
and `@issue_actions` (`POST /api/issues/*/labels` and `POST
/api/issues/*/unblock`), all proxied to `ISSUES_UPSTREAM` (default
`app-rs:4747`), which owns issue create, patch, label replacement, and unblock;
B5 adds the agent flow: `@agent_flow` (`POST` on
`/api/issues/*/transition`, `/api/issues/*/comments`, `/api/issues/*/relations`,
`/api/issues/*/block`, and `/api/issues/*/release`), `@agent_flow_delete`
(`DELETE` on `/api/issues/*/relations/*`), and `@claims` (`POST
/api/claims/next`), all proxied to `AGENT_UPSTREAM` (default `app-rs:4747`),
which owns transition, comments, relation add/remove, block, release, and
claim-next; B7 adds a `@webhook` matcher for `POST` on exactly
`/webhooks/github`, proxied to `WEBHOOK_UPSTREAM` (default `app-rs:4747`), so
the GitHub webhook is native while every other method on that path keeps the
fallback owner, and the trailing-slash form `/webhooks/github/` is not the
webhook route (its `POST` keeps the fallback, its `GET`/`HEAD` belongs to the
static slice); B8 adds an `@events` matcher for
`GET` on exactly `/api/events`, proxied to `EVENTS_UPSTREAM` (default
`app-rs:4747`) with `flush_interval -1`, so the server-sent event stream is
native while every other method on that path keeps the fallback owner, and the
trailing-slash form `/api/events/` is not the event route (its `GET`/`HEAD`
belongs to the static slice); B9 adds an `@static` matcher for `GET` and `HEAD` on every
path outside `/api`, `/api/*`, and the exact `/webhooks/github`, proxied to
`STATIC_UPSTREAM` (default `app-rs:4747`), so the SPA shell and assets are
native while non-GET/HEAD methods and the API and webhook branches keep their
owners; B10 adds a `@passkeys` matcher for every method on `/api/passkeys` and
`/api/passkeys/*` and a `@passkey_session` matcher for every method on
`/api/session/passkey` and `/api/session/passkey/*`, both proxied to
`PASSKEYS_UPSTREAM` (default `app-rs:4747`), so the passkey routes are native
(the matchers precede `@reads` and `@session`, and the availability read no
longer belongs to the read cluster); and a bare fallback is proxied to
`APP_UPSTREAM` (Node), so the routes outside those matchers stay on `app`. Only
Caddy faces the network, and Postgres is reachable only from
loopback on the host. The development `docker-compose.yml` at the repository
root is unchanged.

Setup:

```sh
cp deploy/.env.example deploy/.env
chmod 600 deploy/.env
$EDITOR deploy/.env
docker compose -f deploy/docker-compose.yml up -d --build
```

Because the compose file lives in `deploy/`, Compose reads `deploy/.env`
automatically: the same file feeds variable interpolation and the containers.
Fill `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_DB`, `CURVED_UI_TOKEN`,
`GITHUB_WEBHOOK_SECRET`, `CURVED_DOMAIN`, `ACME_EMAIL`, and
`CURVED_HSTS_MAX_AGE`, and keep `COOKIE_SECURE=1` for the HTTPS stack. The file
also carries optional host-port and image overrides, commented route-ownership
upstream overrides (`READS_UPSTREAM` through `PASSKEYS_UPSTREAM`), and commented
`CURVED_WEBAUTHN_ORIGINS` and `CURVED_WEBAUTHN_RP_ID` overrides. Passkey origins
default to `https://$CURVED_DOMAIN` and the RP ID to that hostname, so an
existing `deploy/.env` needs no new key. The file is gitignored, so secrets stay
out of the repository.

TLS is local by default. With `CURVED_DOMAIN=localhost` and an empty
`ACME_EMAIL`, Caddy issues its own certificate from its internal CA, so
`https://localhost` serves immediately and the browser warns once. Trust the
stack's root CA to silence the warning; the smoke gate extracts the same file:

```sh
docker compose -f deploy/docker-compose.yml exec caddy \
  cat /data/caddy/pki/authorities/local/root.crt > /tmp/curved-caddy-root.crt
```

Import `/tmp/curved-caddy-root.crt` into the browser or system trust store.

A public deployment sets `CURVED_DOMAIN` to the DNS-only hostname that points at
the server, `ACME_EMAIL` to a real address, and `CURVED_HSTS_MAX_AGE` to
`31536000`. Caddy then obtains a Let's Encrypt certificate over the ACME
challenge, redirects `http://` to `https://` (a 308), and sends
`Strict-Transport-Security: max-age=31536000`. HSTS is sent only while
`CURVED_HSTS_MAX_AGE` is set, so a localhost stack never pins HSTS in a browser;
the release probe and the compose gate both check that toggle. Caddy compresses
responses with zstd or gzip except on `/api/events`, which is proxied with
`flush_interval -1` so SSE frames reach the browser immediately.

The live host runs this way at `https://curv3d.duckdns.org`. The name is a
DNS-only DuckDNS A record for the reserved IPv4 `129.213.209.162`, so the ACME
HTTP and TLS-ALPN challenges reach Caddy directly. Its certificate is issued by
Let's Encrypt for `curv3d.duckdns.org` (issuer `YE2`, valid to Feb 21 2027), and
the container sees
`ACME_EMAIL=admin@sslip.io`, `CURVED_DOMAIN=curv3d.duckdns.org`, and
`CURVED_HSTS_MAX_AGE=31536000`. Through the public edge the SPA and JS assets,
the authenticated API, and the SSE stream answer over verified TLS, and the
API's unauthenticated `GET /api/projects` stays a 401.

Operations:

```sh
docker compose -f deploy/docker-compose.yml ps
docker compose -f deploy/docker-compose.yml logs -f app
docker compose -f deploy/docker-compose.yml logs -f app-rs
docker compose -f deploy/docker-compose.yml down
```

`ps` reports each service's health. The `app` health check authenticates with
`CURVED_UI_TOKEN` against `/api/projects`, so `healthy` means the API answers
real requests, not merely that the port is open. `app-rs` reports healthy when
`curved healthcheck` completes its Postgres ping and loopback listener check; it
serves the Caddy read, session, write, issue write, agent-flow, webhook, event,
static, and passkey matchers.
`logs -f app` follows the Node server and `logs -f app-rs` the Rust one; swap in
`db` or `caddy` for the others. Compose sets `CURVED_REQUEST_LOG=1` on both app
services, so each request logs one plain line, `<METHOD> <path-without-query>
<status>`, which the gates use to prove route ownership. `READS_UPSTREAM` names
the app that serves the read matcher (default `app-rs:4747`),
`SESSION_UPSTREAM` the one that serves the session matcher (default
`app-rs:4747`), `WRITES_UPSTREAM` the one that serves the project and feature
write matcher (default `app-rs:4747`), `ISSUES_UPSTREAM` the one that serves
the issue write matchers: `POST /api/issues`, `PATCH /api/issues/<key>`, `POST
/api/issues/<key>/labels`, and `POST /api/issues/<key>/unblock` (default
`app-rs:4747`), and `AGENT_UPSTREAM` the one that serves the agent-flow
matchers: `POST` on `/api/issues/<key>/transition`, `/comments`, `/relations`,
`/block`, and `/release`, `DELETE /api/issues/<key>/relations/<blocking>`, and
`POST /api/claims/next` (default `app-rs:4747`), `WEBHOOK_UPSTREAM` the one
that serves `POST /webhooks/github` (default `app-rs:4747`),
`EVENTS_UPSTREAM` the one that serves `GET /api/events` (default
`app-rs:4747`), and `PASSKEYS_UPSTREAM` the one that serves every method on
`/api/passkeys` and `/api/passkeys/*` plus `/api/session/passkey` and
`/api/session/passkey/*` (default `app-rs:4747`). Pointing a write
upstream back at Node reverts that slice without touching the snippet:

```sh
WRITES_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Issue write ownership reverts independently the same way:

```sh
ISSUES_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Agent-flow ownership reverts independently again:

```sh
AGENT_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Webhook ownership reverts independently of every other slice:

```sh
WEBHOOK_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Only `POST` on the exact path moves with this knob; the non-POST exact-path
request and the trailing-slash `POST` stay on the Node fallback. A `GET` or
`HEAD` of `/webhooks/github/` belongs to the static slice instead.

Event-stream ownership reverts independently as well:

```sh
EVENTS_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Only `GET` on the exact path moves with this knob; non-GET exact-path requests
stay on the Node fallback. A `GET` or `HEAD` of `/api/events/` belongs to the
static slice instead.

Passkey ownership reverts independently of every other slice:

```sh
PASSKEYS_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Every method on `/api/passkeys` and `/api/passkeys/*` moves with this knob,
together with `/api/session/passkey` and `/api/session/passkey/*`; the
availability read is part of the same slice and no longer falls into the read
cluster. `npm run acceptance -- --passkeys-node` (or
`PASSKEYS_UPSTREAM=app:4747`) proves that direction.

`READS_UPSTREAM=app:4747 scripts/compose-smoke.sh`
proves the read rollback direction with the same assertions. Reverting a single
snippet restores Node ownership with no data action. Postgres
binds only to
`127.0.0.1:55432` on the host, so an agent on another machine reaches it through
`deploy/agent-tunnel.sh`, which forwards local `127.0.0.1:55433` to that host
loopback port; the stack publishes no database port, and
`deploy/provisioning.md` section 19 has the full agent sequence. `down` without
`-v` stops and removes the containers while keeping the volumes.

**`docker compose -f deploy/docker-compose.yml down -v` deletes the Postgres and
Caddy volumes: every project, issue, event, and the database itself, plus Caddy's
data volume with the internal CA and every ACME account and certificate. Never
run it on the server.** A backup set taken before the command is the only
recovery: `deploy/restore.sh postgres` and `deploy/restore.sh caddy` (see
[Backups and restore](#backups-and-restore)).

`npm run smoke:compose` runs `bash scripts/compose-smoke.sh`, the gate for this
stack. It builds and starts the stack under a throwaway Compose project and a
generated env on free high ports, extracts Caddy's internal root CA, and asserts
over HTTPS: the SPA shell, the `308` redirect from HTTP to HTTPS, no HSTS while
`CURVED_HSTS_MAX_AGE` is empty and `Strict-Transport-Security: max-age=31536000`
after enabling it, a gzip-compressed JS asset, `401` then `200` on
`/api/projects`, the `Secure` session cookie, project and issue creation,
`/api/ready`, issue detail, `/api/issues`, the passkey availability, listing,
options, completion, and deletion probes, an SSE `ready` frame plus an
`issues_changed` frame for the project within 5s, `401` for an unsigned
`POST /webhooks/github`, `404` for the trailing-slash `POST /webhooks/github/`
and the non-POST `GET /webhooks/github` on the Node fallback, the
loopback-only Postgres bind, both `app` and
`app-rs` healthy, and that neither app service publishes a host port. It also
proves ownership from the request logs: `/api/me`, project detail, `/api/ready`,
and issue detail appear only in the `READS_UPSTREAM` app's log (app-rs by
default), `POST /webhooks/github 401` only in the `WEBHOOK_UPSTREAM` app's
(app-rs by default), `GET /api/events` only in the `EVENTS_UPSTREAM` app's
(app-rs by default), the passkey lines (`GET /api/passkeys/available 200`,
`GET /api/passkeys 401`, `POST /api/passkeys/options 401`,
`POST /api/passkeys 401`, `DELETE /api/passkeys/smoke-missing 401`,
`POST /api/session/passkey/options 400`, and `POST /api/session/passkey 401`)
only in the `PASSKEYS_UPSTREAM` app's (app-rs by default), the trailing-slash
and non-POST lines only in `app`'s,
and the direct owner probe only in `app-rs`'s. A webhook leg then points
`WEBHOOK_UPSTREAM` at the other app, recreates Caddy, and proves the flipped
owner logged the new line before restoring the configured owner; an event leg
does the same for `EVENTS_UPSTREAM` and asserts the flipped owner answers a
fresh `ready` frame. The project
list is not asserted because the Node healthcheck polls it.
`npm run smoke:compose -- --keep` keeps the smoke image for inspection.

## Provisioning the Oracle host

"Production compose stack" above is what the server runs; this section is the
host it runs on. `deploy/provisioning.md` is the full console runbook, from the
VCN to the acceptance evidence. The summary:

One Always Free `VM.Standard.A1.Flex` instance with 2 OCPU and 12 GB of memory
runs Ubuntu 24.04 aarch64 in the tenancy's home region. It has a 50 GB boot
volume, a 100 GB block volume, and one reserved public IPv4. The live name is a
DNS-only DuckDNS A record for that reserved IP (`curv3d.duckdns.org`); with your
own domain, use a DNS-only (never proxied) `A` record so the origin stays
directly reachable. The host serves the public HTTPS stack: Caddy obtains a
Let's Encrypt certificate for `curv3d.duckdns.org` through ACME, redirects HTTP
to HTTPS, sends HSTS for a year, compresses responses outside the SSE route, and
flushes `/api/events` without buffering. The DuckDNS record resolves straight to
the reserved IPv4, so the ACME challenge reaches port 80 on the host.

The network boundary is four ingress rules and nothing else:

| Port | Protocol | Purpose |
|---|---|---|
| 22 | TCP | SSH, key-only, `ubuntu` and `deploy` only |
| 80 | TCP | Caddy HTTP, the HTTPS redirect, and the ACME challenge |
| 443 | TCP | HTTPS |
| 443 | UDP | HTTP/3 |

There is no public 5432 and no public 4747. Postgres is published only on
`127.0.0.1:55432` on the host, which is what an SSH tunnel targets, and neither
app service publishes a host port. SSH is key-only with password and root login disabled
through `/etc/ssh/sshd_config.d/00-curved-access.conf`. The `deploy` account is
in the `docker` group, which is root-equivalent: Docker can mount the host
filesystem, so treat its key as a root key.

Storage is 50 GB boot plus 100 GB data: 150 of the 200 GB Always Free block
storage allowance, with 50 GB headroom. The data volume is ext4, mounted at
`/srv/curved` with a `nofail` fstab entry, and holds the checkout at
`/srv/curved/checkout` and the environment file at
`/srv/curved/checkout/deploy/.env` (mode 600, owner `deploy`, generated once,
never printed). Docker's data-root is `/srv/curved/docker` on the data volume:
the `docker.service` drop-in sets `RequiresMountsFor=/srv/curved/docker` and
`ConditionPathIsMountPoint=/srv/curved`, so Docker refuses to start while the
mount is missing. Container logs rotate at 10 MB x 3 through `json-file`, and
`curved-docker-prune.timer` runs daily at 04:37 to prune build cache older than
7 days and unused images older than 30 days. `curved-backup.timer` takes the
nightly Postgres and Caddy backup at 03:17 into `/srv/curved/backups`.
`curved-keepalive.timer` runs `/usr/local/bin/curved-keepalive` hourly for ten
minutes at idle priority, which keeps Oracle's CPU 95th percentile above its
20% idle-reclaim threshold without a sustained average. The 50 GB
boot volume holds the OS only.

Two commands do the work, both as root on the server. Run the first from the
provisioning clone (`~/curved-provision`):

```sh
sudo bash deploy/bootstrap-host.sh --key ~/.ssh/id_ed25519.pub \
  --domain <domain> --data-device /dev/sdb
sudo bash /srv/curved/checkout/deploy/verify-host.sh --domain <domain>
```

`deploy/bootstrap-host.sh` is idempotent: it installs Docker, creates the key-only
`deploy` account and the sshd drop-in, prepares and mounts the data device,
clones the repository, writes `deploy/.env`, creates `/srv/curved/backups` with
the daily backup units, installs the hourly keepalive units, starts the Compose
stack, and takes one initial nightly set.
`deploy/verify-host.sh` is read-only and prints `PASS` or `FAIL` for the OS, the
`deploy` account, sshd policy, the data mount, storage accounting,
`docker-root`, `docker-config`, `docker-mount-dependency`, `docker-prune-timer`,
`keepalive-timer`, `backup-dir`, `backup-timer`, `backup-freshness`,
`backup-integrity`, the environment file, the checkout, the TCP and UDP
listeners, the stack health,
`tls-certificate` (a verified HTTPS response to the API), `http-redirect`
(HTTP to HTTPS), `hsts` (the configured max-age), `compression` (a compressed
asset), `caddy-issuance` (an ACME certificate obtained for the domain in the
Caddy log), `https-api` (200 authenticated, 401 unauthenticated), and `webhook`
(an unsigned delivery is 401 and a correctly signed unknown-key delivery is
200). The bootstrap ends with `bootstrap-host: ok` and the verifier with
`verify-host: ok`; any other ending is a failure. A reboot proof is in
`deploy/provisioning.md` section 9.4.

`npm run smoke:provision` is the repository-side proof: it runs the bootstrap
and verifier inside a disposable container against Ubuntu 24.04 stubs and proves
the Docker data root, mount gate, log rotation, prune timer, the hourly
keepalive unit and script, the 0700 backup directory with its daily units and
one initial nightly set, the public-mode environment generated by
`--acme-email`, the verifier's internal and public happy paths including the
keepalive and four backup checks, and their negatives, so a change to either
script is caught without an OCI tenancy. The OCI console steps and the live host
checks are operator-executed.

### Agent access to the deployed database

Agents reach the deployed Postgres through an SSH tunnel, never a public port.
At B0 the image ships `/curved` at its root, so the agent identity can be minted
on the host from `/srv/curved/checkout` at the deployed commit:

```sh
cd /srv/curved/checkout
docker compose -p curved-prod --env-file deploy/.env -f deploy/docker-compose.yml \
  run --rm --no-deps -T app /curved agent add <name>
```

The workstation path still works and needs no image: the `curved` wrapper on
`PATH` loads the deployed `DATABASE_URL` and opens the tunnel before it runs the
checkout binary, and `agent add` needs no agent token. Without the wrapper,
build once with `npm run build:web` and then
`cargo build --workspace --release --locked`, export the tunneled
`DATABASE_URL` shown below, run `target/release/curved agent add <name>`, and
set `CURVED_CLI_BIN` to that build when a harness should spawn it.

That prints one `crv_` token; hand it over once and keep it as
`CURVED_AGENT_TOKEN`, because only its hash is stored. On the agent machine,
from a checkout at the deployed commit:

```sh
./deploy/agent-preflight.sh --host 129.213.209.162
./deploy/agent-tunnel.sh --host 129.213.209.162
export DATABASE_URL=postgres://curved:<password>@127.0.0.1:55433/curved
export CURVED_AGENT_TOKEN=crv_...
```

`deploy/agent-preflight.sh` fails unless the checkout matches the revision
recorded in `/srv/curved/release-state`, which is the promoted `main` commit the
host last deployed. An agent working on `working` must run the preflight from a
clean `main` checkout or worktree, or pass `--checkout`; a feature-branch HEAD is
expected to differ. `deploy/agent-tunnel.sh` forwards local `127.0.0.1:55433` to
the host's loopback `55432`, leaving `55432` to local development. The `deploy`
account is in the `docker` group and is root-equivalent, so treat its key as a
root key. `deploy/provisioning.md` section 19 has the full sequence.

### Backups and restore

`deploy/backup.sh` writes timestamped sets under `/srv/curved/backups`: a
custom-format Postgres dump plus, when Caddy runs, tar archives of the Caddy
data and config volumes. Each set holds a `manifest.txt` and a `SHA256SUMS`, its
files are mode 0600 in a 0700 tree, and `<kind>/latest` points at the newest set
of that kind. Bootstrap creates the directory, installs `curved-backup.timer`
(daily at 03:17) and `curved-backup.service`, and takes one set at the end of
the run. Each kind keeps the newest 7 sets; `--keep N` and `--no-prune` change
that, and `--output-dir`, `--tag`, `--label`, `--env-file`, `--compose-file`,
and `--project` cover the rest. `deploy/release.sh` takes a `pre-deploy` set
before it builds or migrates, and a failed backup aborts the release before any
database, container, image, or state change.

```sh
cd /srv/curved/checkout
./deploy/backup.sh nightly
./deploy/backup.sh pre-deploy --tag "$(git rev-parse --short HEAD)"
./deploy/restore.sh postgres /srv/curved/backups/pre-deploy/latest --yes
./deploy/restore.sh caddy /srv/curved/backups/nightly/latest --yes
```

A production restore verifies `SHA256SUMS` first, stops `app` and `app-rs`,
replays the dump with `pg_restore --clean --if-exists`, and leaves both stopped
so the data is checked before anything serves; bring them back with
`./deploy/release.sh rollback <tag>`. `--database NAME` restores into a separate
database as a drill with both services left running, `--yes` is mandatory either
way, and a Caddy restore needs a set whose manifest records `caddy=archived`. The
sets live on the same data volume as the database, so they cover a bad
migration, a dropped table, or an accidental `down -v`, but not host or volume
loss: copy a set off the host for that case. The full order, including a Caddy
restore and a host rebuild, is `deploy/provisioning.md` section 17.
`verify-host` adds `backup-dir`, `backup-timer`, `backup-freshness`, and
`backup-integrity`, and `npm run smoke:backup` is the repository-side gate.

## Releasing

A push to `main` is a human promotion merge of `working`, so it deploys.
`.github/workflows/verify.yml` runs `Verify` on that push first, and a second
job, `deploy`, declares `needs: verify` and
`if: github.ref == 'refs/heads/main'`, so it cannot start before verification
passes or from any branch. The runner has no checkout and no write permission:
it validates three repository secrets, writes two of them under `$RUNNER_TEMP`
with mode 600, and runs one SSH command as `deploy@<host>`.

The promotion pull request itself has no check runs:
`scripts/open-promotion-pr.sh` creates it with `GITHUB_TOKEN`, and GitHub does
not trigger workflows for a pull request created with `GITHUB_TOKEN`. The
feature pull requests that merge into `working` are gated by the required
`Verify` check at merge time, and the `main` push is verified again before
`deploy` runs.

- `DEPLOY_SSH_KEY` - the private key for the `deploy` account.
- `DEPLOY_KNOWN_HOSTS` - the pinned `known_hosts` line for the server, so host
  verification fails closed instead of trusting a first-seen key.
- `DEPLOY_HOST` - the server's hostname or address.

The remote command is `cd /srv/curved/checkout && git fetch --prune origin main
&& git reset --hard origin/main && ./deploy/release.sh`, because the server's
own checkout is the only code that ships. A manual dispatch
(`workflow_dispatch`) exposes a `skip_public_probe` boolean that appends
`--skip-public-probe`. SSH runs with `BatchMode=yes`, `IdentitiesOnly=yes`,
`StrictHostKeyChecking=yes`, and that pinned known_hosts file, so an unknown or
changed host key fails the job. The `deploy` account is in the `docker` group,
which is root-equivalent, so treat `DEPLOY_SSH_KEY` as a root key.

`deploy/release.sh` is the release itself, run on the server from the checkout.
It resolves the repository root through git, requires the env file, refuses to
run when both probe flags are given, tags the image `curved:<short>` for the
seven-character HEAD commit, and follows a fixed order:

1. `docker compose -p curved-prod --env-file deploy/.env -f
   deploy/docker-compose.yml up -d --wait --wait-timeout 300 db`.
2. Take a pre-deploy backup with `./deploy/backup.sh pre-deploy --tag
   curved:<short>` into `/srv/curved/backups/pre-deploy/<timestamp>`. A failure
   exits 1 with `release: error: the pre-deploy backup failed; no migration,
   container, image tag, or state change happened`, before anything is built.
3. Build the image both app services use with `CURVED_IMAGE=curved:<short>`.
4. Run `/curved migrate` once in a throwaway `app` container with
   `run --rm --no-deps -T app /curved migrate`. A failing migration exits the
   script immediately and prints that the previous app is still serving; neither
   app service nor Caddy is recreated, nothing is retagged, and no release state
   is written.
5. Recreate `app` and `app-rs` with the new image, `--no-deps --wait
   --wait-timeout 600`.
6. Recreate `caddy`, then force the mounted route config to load with
   `exec -T caddy caddy reload --config /etc/caddy/Caddyfile`; a bind-mounted
   file change is not a container-config change.
7. Run the internal pre-flip gate `exec -T app /curved healthcheck` and
   `exec -T app-rs /curved healthcheck`. At B1 this checks a Postgres ping plus
   the loopback listener; a failure exits before the public probe and before
   anything is tagged.
8. Probe `https://$CURVED_DOMAIN/api/projects` with the UI bearer token, a
   ten-second request timeout, and 30 attempts two seconds apart. With an empty
   `ACME_EMAIL` the probe extracts Caddy's internal root CA from
   `/data/caddy/pki/authorities/local/root.crt` and passes it as `--cacert`.
   With a non-empty `ACME_EMAIL` it verifies the public certificate against the
   system trust and requires a `Strict-Transport-Security` header, whose max-age
   must equal `CURVED_HSTS_MAX_AGE` when that is set. The token never reaches
   the output.
9. After a successful probe, tag `curved:<short>` as `curved:latest`, write the
   release state atomically, and print `release: ok <short>`.

The probe is what makes a release fail after the containers are up. Its rules
depend on `--state-file`, which defaults to
`${CURVED_RELEASE_STATE:-/srv/curved/release-state}` and sits outside the
checkout, so `git reset --hard` cannot touch it:

- No state file means a first deploy: the probe is skipped with a loud message
  unless `--require-public-probe` is passed. The skip still counts as a
  successful release, so `curved:latest` moves and the state file is written.
- With a state file, a failed probe exits nonzero and leaves both the state file
  and `curved:latest` untouched, so a release that cannot be reached publicly is
  never recorded.
- `--skip-public-probe` skips the probe on any deploy with a warning.

The state file records the tag (`curved:<short>`), the short SHA, and the UTC
timestamp. `--env-file` and `--compose-file` override the `deploy/.env` and
`deploy/docker-compose.yml` defaults, and `--help` prints the usage. The script
never runs `docker compose down` or `down -v`.

To release by hand on the server, or to retry a failed probe:

```sh
cd /srv/curved/checkout
./deploy/release.sh
./deploy/release.sh --skip-public-probe
./deploy/release.sh --require-public-probe
```

To roll back, name the tag to restore:

```sh
./deploy/release.sh rollback <tag>
```

`rollback` normalizes `curved:<tag>`, requires the image to exist locally
(`docker image inspect`), and runs no migrations. It recreates `app` and
`app-rs`, then `caddy` with the same explicit `caddy reload`, using
`CURVED_IMAGE=curved:<tag>`, applies the same public-probe rules, and updates
the state file on success. It does not revert `deploy/routes.caddy`, so a routing
rollback is a commit plus a reload. For the B1 read slice the flip is env-only and
needs no revert:

```sh
READS_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Putting `READS_UPSTREAM=app:4747` in `deploy/.env` and rerunning the same `up`
makes the rollback persist across later releases. Recreating `caddy` re-reads the
upstream environment; `caddy reload` alone does not. The rollback takes no backup
of its own.

The B2 session slice flips the same way:

```sh
SESSION_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Putting `SESSION_UPSTREAM=app:4747` in `deploy/.env` and rerunning the same `up`
persists that rollback too, with the same re-read rule for `caddy`. Only `POST`
and `DELETE /api/session` move with this knob; the passkey session routes move
with `PASSKEYS_UPSTREAM` below.

The B8 event stream flips the same way:

```sh
EVENTS_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Putting `EVENTS_UPSTREAM=app:4747` in `deploy/.env` and rerunning the same `up`
persists that rollback too, with the same re-read rule for `caddy`. Only `GET`
on exactly `/api/events` moves with this knob; `/api/events/` and non-GET
methods stay on Node. The SPA reconnects after the flip, and the new owner sends
a fresh `ready` frame.

The B9 static slice flips the same way:

```sh
STATIC_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Putting `STATIC_UPSTREAM=app:4747` in `deploy/.env` and rerunning the same `up`
persists that rollback too, with the same re-read rule for `caddy`. Only
top-level `GET` and `HEAD` outside `/api`, `/api/*`, and the exact
`/webhooks/github` move with this knob; non-GET/HEAD methods and the API and
webhook branches keep their owners, and the revert needs no snippet edit.
`npm run acceptance -- --static-node` (or `STATIC_UPSTREAM=app:4747`) proves
that direction.

The B10 passkey slice flips the same way:

```sh
PASSKEYS_UPSTREAM=app:4747 docker compose -p curved-prod \
  --env-file deploy/.env -f deploy/docker-compose.yml up -d --no-deps caddy
```

Putting `PASSKEYS_UPSTREAM=app:4747` in `deploy/.env` and rerunning the same `up`
persists that rollback too, with the same re-read rule for `caddy`. Every method
on `/api/passkeys` and `/api/passkeys/*` moves with this knob, as do
`/api/session/passkey` and `/api/session/passkey/*`; the availability read is
part of the slice, so it no longer follows `READS_UPSTREAM`.
`npm run acceptance -- --passkeys-node` (or `PASSKEYS_UPSTREAM=app:4747`)
proves that direction.

A rollback also prints that a migration which is not backward compatible needs a
database restore instead of an image rollback: the newer schema stays in place
when the older image returns. In that case restore the pre-deploy set the failed
release wrote, then roll back the image:

```sh
./deploy/restore.sh postgres /srv/curved/backups/pre-deploy/latest --yes
./deploy/release.sh rollback <tag>
```

The restore stops `app` and `app-rs` and leaves both stopped, so the rollback is
what brings them back. `deploy/provisioning.md` section 14.4 has the full order, and section 17
documents the set layout, the manual commands, the drill restore, and the Caddy
restore.

`npm run smoke:release` runs `bash scripts/release-smoke.sh`, the gate for this
path. It drives the script against stubbed `git`, `docker`, `curl`, and `sleep`
binaries in a temporary `PATH`, with no Docker, database, or network, and
asserts the ordering, the migration failure path, the first-deploy skip, the
second-deploy probe failure, the public probe's HSTS requirement (a matching
max-age passes, a missing header or a mismatched max-age is fatal and leaves
`curved:latest` and the state file untouched), rollback, and that the bearer
token never appears in the output.

`npm run smoke:agent` is the agent tunnel and parity gate for
`deploy/agent-tunnel.sh` and `deploy/agent-preflight.sh`. It drives both scripts
against stubbed `ssh`, `git`, and `cat` binaries, with no Docker and no network,
and asserts the loopback forward on local 55433, the refusal of local 55432 and
of equal local and remote ports, the usage exits, and the matching, mismatched,
and missing deployed-commit paths.

### Rotate the UI token

The UI bearer token is the `CURVED_UI_TOKEN` line in
`/srv/curved/checkout/deploy/.env` on the host. Only the GitHub deploy key can
reach the host over SSH, so a local `ssh deploy@...` is denied; the recovery
path when the deployed token is unknown or lost is the manual
`.github/workflows/rotate-ui-token.yml` workflow. Update the repository secret,
then dispatch the workflow and wait for the green run:

```sh
gh secret set CURVED_UI_TOKEN < /path/to/new-token
gh workflow run rotate-ui-token.yml
```

The job validates the `DEPLOY_SSH_KEY`, `DEPLOY_KNOWN_HOSTS`, `DEPLOY_HOST`,
and `CURVED_UI_TOKEN` secrets, writes the key and known_hosts under
`$RUNNER_TEMP` with mode 600, and pipes the token over stdin, never argv and
never a log line. On the host it atomically rewrites the `CURVED_UI_TOKEN` line
in the mode-600 env file, backing it up and restoring it along with a release
re-run if the release fails, then runs `./deploy/release.sh` and proves the new
value with `POST https://$CURVED_DOMAIN/api/session` returning 200. Existing
browser sessions stay valid; only new token logins use the new value.

## Continuous integration

`.github/workflows/verify.yml` runs on every push and pull request targeting
`working` or `main`, and on manual dispatch. The required check on `working` is
named `Verify`; branch protection requires it there, while `main` requires no
check because only the human promotion merge reaches it. One global concurrency
group, `verify`, with `cancel-in-progress: false`, queues runs so two never
execute at once: a new run waits for the running one instead of interrupting it,
so an in-flight verification is never interrupted by a newer push.

The `verify` job runs on `ubuntu-latest` with a 20 minute timeout and read-only
contents permission. It starts a `postgres:18-alpine` service container
published on host port 55432 with the same `curved` user, password, and database
as `docker-compose.yml`, gated by `pg_isready`. The job pins Node 26 with the
npm cache, runs `npm ci`, then `npm run typecheck`, `npm run check:arch`,
`npm test`, and `npm run build:web`. `DATABASE_URL` and `TEST_DATABASE_URL` are
set explicitly to the repository defaults,
`postgres://curved:curved@127.0.0.1:55432/curved` and the `curved_test` database
on the same server.

A second job, `deploy`, declares `needs: verify` and
`if: github.ref == 'refs/heads/main'`, so it cannot run before verification
passes or from any branch. It deploys to the host over SSH as described under
"Releasing": the workflow gives it no checkout and no write token.

## Integration and promotion

Two workflows move a feature branch to the released branch:

- `.github/workflows/auto-merge.yml` runs for non-draft pull requests from this
  repository into `working`. It waits for the required `Verify` check with
  `gh pr checks --required`, merges with `--merge --match-head-commit`, runs
  `scripts/open-promotion-pr.sh main working`, and deletes the merged branch. A
  new push supersedes the in-flight run, and repository auto-merge is disabled,
  so this workflow is the only feature-merge path.
- `.github/workflows/promote.yml` runs on every push to `working` and on manual
  dispatch. It runs `scripts/open-promotion-pr.sh main working`, which opens the
  `working` -> `main` pull request, leaves an existing open one in place to pick
  up new commits, and exits without a pull request when `working` is not ahead.

`scripts/open-promotion-pr.sh [base] [head]` defaults to `main` and `working`.
It never merges and never enables auto-merge: only a human merges the promotion
pull request. If a feature merge leaves no promotion pull request, run
`gh workflow run promote.yml --ref working`.

`scripts/configure-github.sh [--dry-run]` is the one-time repository admin
setup. It applies merge commits as the only merge method, squash and rebase
merges off, delete-branch-on-merge on, and native auto-merge off; sets the
Actions default token permission to read and allows Actions to create and
approve pull requests; and applies branch protection: `working` requires the
`Verify` status check, both branches block force pushes and deletion, and
`main` requires no status check. It resolves the repository from `GH_REPO` or
the current checkout, needs an authenticated `gh` with admin rights, never
creates `working`, and fails when it is missing with the bootstrap command
`git push origin main:working`.
`--dry-run` prints the planned API calls and JSON bodies without contacting
GitHub.
