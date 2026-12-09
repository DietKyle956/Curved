# Development

## Workstation prerequisites

- Node 26 with npm, the Rust toolchain pinned by `rust-toolchain.toml` (`rustup`
  installs it on first use), and Docker with the Compose plugin for the local
  Postgres.
- The pinned `caddy:2.10-alpine` Docker image for the acceptance mixed stack;
  Docker pulls it on first use, so no host Caddy binary is needed.
- Chromium for the browser acceptance leg; see [Acceptance gate](#acceptance-gate).
- `dig` for DNS diagnosis of the deployed host. It ships in the `bind` package;
  on Arch run `sudo pacman -S bind`. Reach for it instead of `getent hosts` when
  a probe needs a specific record type or an authoritative answer:
  `dig +short curv3d.duckdns.org` is expected to print the reference host's
  reserved IPv4, `129.213.209.162`.

## Local commands

- `npm run build:web && cargo build --workspace --release --locked` - build
  `web/dist`, then the `curved` binary at `target/release/curved`; the release
  build embeds `web/dist`, so the web build has to come first. The shell gates
  and the parity replay select the binary through `CURVED_CLI_BIN`.
- `npm run db` - start Postgres and apply migrations through
  `target/release/curved migrate` (`CURVED_CLI_BIN` overrides the binary).
- `npm run dev` - run the Vite dev server on port 5173 and proxy `/api` to
  `http://127.0.0.1:4747`; start `npm start` in another terminal.
- `npm run build` - typecheck, then build the SPA into `web/dist`.
- `npm start` - run the Node HTTP server and SPA on `PORT` (default 4747);
  requires `CURVED_UI_TOKEN`. Run `npm run build` first for the SPA. The B0
  acceptance stack runs it beside `target/release/curved serve` and Caddy.
- `./scripts/init.sh` - print the last ten commits, install, build the Rust
  binary, database, check, build.
- `./scripts/clean-state.sh` - end-of-session gate.
- `./scripts/configure-github.sh` - one-time repository admin setup: merge
  commits only, the Actions pull-request permission, and branch protection for
  `working` and `main`; `--dry-run` prints the planned API calls without
  applying them. See
  [Integration and promotion](operations.md#integration-and-promotion).
- `npm run smoke:container` - container contract gate: local Postgres, image
  build, and runtime assertions.
  See [Container image](operations.md#container-image).
- `npm run smoke:provision` - local provisioning gate: runs the host bootstrap
  and verifier against Ubuntu 24.04 stubs in a disposable container.
  See [Provisioning the Oracle host](operations.md#provisioning-the-oracle-host).
- `npm run smoke:release` - release gate: drives `deploy/release.sh` and its
  rollback against stub binaries, with no Docker, database, or network.
  See [Releasing](operations.md#releasing).
- `npm run smoke:webhook` - webhook gate: exercises `deploy/webhook.sh` against
  a stub `gh`, covering the create and update paths without a GitHub account or
  network. See [GitHub webhook](api.md#github-webhook).
- `npm run smoke:webhook:live` - live webhook drill: opens a real pull request
  on a throwaway base branch in a real repository, waits for the GitHub
  delivery to move the issue through the deployed app and Postgres, asserts the
  timeline and status, merges, then closes the pull request, deletes the
  branches and worktree, and archives the drill project. Needs `gh` auth, the
  Curved tunnel, and network; not run by CI.
  See [GitHub webhook](api.md#github-webhook).
- `npm run smoke:backup` - backup gate: drives `deploy/backup.sh` and
  `deploy/restore.sh` against stub binaries, with no Docker, database, or
  network. See [Backups and restore](operations.md#backups-and-restore).
- `npm test` - tests run against the isolated `curved_test` database.
- `npm run parity` - replay the golden transcripts through the Rust CLI and
  MCP binaries and the Node HTTP seam. This is the CI gate; it never rewrites a
  file. See [Parity harness](parity.md).
- `npm run parity:generate` - regenerate the MCP golden from the Rust
  implementation and the HTTP goldens from the current Node oracle
  (`PARITY_UPDATE=1`). The CLI corpus is frozen and is left untouched. Only run
  it for an intended contract change, and commit the reviewed golden diff with
  that change.
- `npm run check` - typecheck, the architecture check (import direction and
  contract declarations), the documentation link/anchor/path check, then the
  tests.

## Parity harness

The harness in `test/parity/` freezes the reference behavior for the Rust port.
`npm run parity` replays the checked-in goldens: the CLI corpus and the MCP
corpus against the Rust `curved` binary (`curved mcp` for the latter), and the
HTTP corpora against the Node implementation that still serves that seam. CI
runs it as the `Parity` job on every push and pull request to `working` or
`main`, and `deploy` needs it, so a red replay blocks a promotion.

The CLI goldens were recorded from the Node CLI before it was retired in the
Phase A cutover and are now frozen reference data; `npm run parity:generate`
leaves them untouched. The MCP golden is recorded from the reviewed Rust
implementation and replayed against it. Regenerate the MCP and HTTP goldens
only for an intended contract change:

1. Make the behavior change in the same pull request.
2. Run `npm run parity:generate` locally: the MCP golden is recorded from the
   Rust `curved mcp` process, the HTTP goldens from the Node oracle.
3. Review the golden diff (`git diff test/parity/golden`) and commit it with the
   change. A golden that moves without a contract change is a defect.
4. Run `npm run parity` to confirm the replay is green.

Never hand-edit a golden. The full layout, normalization rules, divergence
allowlist, and binary selectors are in [Parity harness](parity.md).

## Rust workspace

The Rust workspace under `crates/` and `xtask/` holds the ported core and the
`curved` binary: the pure domain rules, the application ports and use cases, the
Postgres repositories and transaction store, the crypto helpers, the LISTEN event
hub, the embedded migration runner behind `curved migrate`, and the CLI itself.
Since the Phase A cutover the binary serves every CLI path. At B0
`curved serve` starts the Rust listener beside Node with no public route, and
`curved healthcheck` checks a Postgres ping plus that listener; public HTTP
routes stay on Node until B1 and later, and `curved mcp` serves the MCP tools
natively since B6. See
[Rust architecture](rust-rewrite/07-rust-architecture.md). Rust gates run
locally with:

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo xtask arch`
- `cargo xtask contract --check`
- `cargo test --workspace -- --test-threads=1`
- `npm run build:web` (the release build embeds `web/dist`)
- `cargo build --workspace --release`

The same commands, including `cargo xtask contract --check`, run in the `Rust`
CI job. Node remains required for the SPA build and the existing Node gates.

## Rolling back the Phase A cutover

Phase A is one commit: the TypeScript CLI was deleted, `package.json` lost its
`cli` script, `migrate` became `curved migrate`, and the local gates began
selecting the Rust binary. Rollback is code-only; the database, the migrations,
and the data are untouched. Both implementations speak the same schema and the
same API, so there is no migration or data action.

1. Revert the cutover commit on `working`: `git revert <cutover-sha>` (use
   `-m 1` if it is a merge commit), and push the revert through the normal pull
   request path.
2. Restore the `cli` script in `package.json`:
   `"cli": "node src/composition/cli.ts"`, so the reverted tree resolves the old
   entrypoint again.
3. Point the machine-local `~/.local/bin/curved` wrapper's CLI branch back at
   Node (`node "$CURVED_CHECKOUT/src/composition/cli.ts"`) and leave its MCP
   branch on the Rust `curved mcp`. The wrapper is machine-local and not managed
   by this repository, so this step is manual on each workstation.
4. Rerun the CLI golden corpus against the restored Node CLI and confirm it is
   green.

No migration or data action: the schema and every row are identical across the
cutover, and the Rust `curved migrate` output already matches the frozen corpus.

## Branch flow

`main` is the released history and `working` is the integration branch. Every
change lands through a pull request; never commit directly to either branch.

1. Branch from `working`: `git switch working && git pull --ff-only && git
   switch -c <KEY>-<slug>`. `curved git-branch <KEY>` prints the same
   `<KEY>-<slug>` branch name, and the pull request title starts with the key.
2. Push the branch and open the pull request against `working`, not `main`:
   `gh pr create --base working --head <KEY>-<slug>`.
3. `.github/workflows/auto-merge.yml` waits for the required `Verify` check on
   `working`, merges the feature pull request with a merge commit, deletes the
   merged branch, and opens the promotion pull request (or leaves the open one
   in place to pick up the commits). Do not merge the feature pull request by
   hand or enable GitHub auto-merge; a new push supersedes the in-flight run.
4. The promotion pull request (`working` -> `main`) is the human gate. Only a
   human merges it, and `main` accepts merge commits only: never squash or
   rebase it, approve it, or enable auto-merge on it.
5. If the promotion pull request is missing after a feature merge, run
   `gh workflow run promote.yml --ref working`.

`main` is what deploys: the human promotion merge triggers `Verify` and then
`deploy` (see [Releasing](operations.md#releasing)). An administrator configures
the repository once with `scripts/configure-github.sh` (see
[Integration and promotion](operations.md#integration-and-promotion)).

## Acceptance gate

`npm run acceptance` is the end-to-end gate for the shipped entry points. It runs
`bash scripts/acceptance.sh`, which starts Postgres with
`bash scripts/db.sh --no-migrate` (readiness only, so the local `curved` database
gets no migrations), rebuilds `web/dist` with `npm run build:web` so the browser
leg exercises the tree under test, then builds the Rust CLI with
`cargo build --workspace --release --locked` (the release binary embeds that
tree), and finally hands off to `node scripts/acceptance.mjs`. The script
exports `CURVED_CLI_BIN` (default `target/release/curved`), so the throwaway
database migration and every CLI leg drive the Rust binary while the
orchestrator itself stays on Node. The
orchestrator also starts `target/release/curved serve` and the pinned Caddy
image, so HTTP, SSE, and browser traffic crosses the mixed stack.

The orchestrator creates one throwaway database,
`curved_acceptance_<pid>_<epoch>`, from `DATABASE_URL` (falling back to the repo
`.env`, then `postgres://curved:curved@127.0.0.1:55432/curved`), migrates it with
`curved migrate` through `CURVED_CLI_BIN`, and runs every leg against it:

- `cli` - `project add`, `project list`, `project show`, `project edit` with a
  status, priority, and date change, `project archive`, `project restore`,
  `project delete` with its `--yes` refusal and a freed key, then `agent add`,
  `issue add`, `issue edit` changing title, description, and priority without
  appending a timeline event, `issue label` replacing then clearing the sorted
  label set with one `labels` event each, `issue list --status` filtering and
  its invalid-status `validation:` rejection, `issue label --actor agent`
  rejected on `forbidden_transition:`, `ready` with its busy
  line, `claim`, a second claim returning `agent_busy`, `review`, a human
  `issue move` to done, and the `no_ready_issue` exit code; then `issue add
  --spec` with a child, the child-key error when moving the spec to Done early,
  the child's normal completion, and the spec's Done move. A dedicated `FEA`
  project carries the feature plan: `feature add` with `--description`, without
  it, and `--as-agent` under an agent token; `feature list` plain, with
  `--status`, and with `--json`; and `feature move` through `planned ->
  in_progress -> done`, with the illegal `planned -> done` move exiting 1 on
  `illegal_transition:` and a non-numeric or zero number exiting 2.
- `mcp` - the twelve tools over NDJSON stdio, checked against the expected
  `tools/list` names, including `create_feature`, `list_features`,
  `add_relation`, and `remove_relation`.
- `server` - the orchestrator starts Node `app` (`npm start`) and Rust
  `app-rs` (`target/release/curved serve`) on free ports, plus the pinned
  `caddy:2.10-alpine` image over `--network host` with a plain
  `http://localhost:<port>` site importing `deploy/routes.caddy`, so Caddy sends
  `GET /api/events` to `EVENTS_UPSTREAM` (`app-rs` by default). Every HTTP, SSE,
  and browser request goes through Caddy, and the stack waits for
  `/api/projects` to answer 401 without a bearer and 200 with one before
  starting the browser.
- `http+sse` - the UI bearer and the session cookie, the `ready` and
  `issues_changed` frames from the `EVENTS_UPSTREAM` owner (`app-rs` by
  default), the feature routes on
  their own `HFE` project (create as a human, list with and without `?status=`,
  `PATCH` to `in_progress`, an agent create, an agent `PATCH` answered
  `403 forbidden_transition`, a malformed number answered `404`, and
  `planned -> done` answered `409 illegal_transition`), the `issues_changed`
  frame a feature insert and a feature status move each publish, and the
  project assertions: list with `includeArchived`, detail, `PATCH` with
  progress, create, archive, and `DELETE` with the key confirmed, where the
  deleted `TMP` project also drops a feature so `GET /api/projects/TMP/features`
  answers `404`, plus the built SPA.
- `webhook` - a signed `pull_request` delivery moves an issue to `in_review`, and
  the replay answers `ignored` without adding a second event.
- `palette-seed` - creates 24 Backlog fillers plus a spec with one open child
  over the human bearer, then hands both spec keys to the browser leg.
- `browser` - `scripts/acceptance-browser.mjs` drives Chromium at 390x844 through
  sign-in, the five status tabs (spec cards excluded from counts), palette-driven
  issue creation, a comment, and a second tab that updates in under 1100ms. It
  opens the seeded spec and asserts the spec badge, exactly the Todo and Done
  controls, a disabled Done with the unfinished child key in the guard text, then
  completes the seeded child and moves the spec to Done. It registers a passkey through
  Chromium's CDP virtual authenticator and signs in with it, printing `PASS
  browser: passkey registered ...` and `PASS browser: passkey sign-in reached the
  board ...`; the driver enables focus emulation because headless tabs otherwise
  reject WebAuthn with `NotAllowedError`. It also checks the projects page fits
  390px with no horizontal overflow, creates project `WEB` (printing `PASS
  browser: project created WEB at /p/WEB/overview with "0%" progress ...`); the
  create-project dialog first rejects `A` and `abcdefghijk` with the inline
  `Project key must be 2 to 10 characters, starting with a letter.` message,
  accepts lowercase `web` and creates `WEB` (the field uppercases on change), and
  the edit-project dialog renders no key field. It then edits its status to In
  progress through the dialog; the status chip renders uppercase and the
  assertion is case-insensitive. It archives `WEB` and deletes
  it from its archived card by typing the key into the confirmation dialog. It
  then opens the seeded project's overview and drives its Features section:
  the `0/0 done` count and the empty state, a feature added through the dialog,
  Start -> In progress, Mark done -> Done with the `1/1 done` count, Reopen ->
  In progress with `0/1 done`, and no horizontal overflow at 390px. It creates a
  throwaway project with one feature, archives it, deletes it through the same
  typed confirmation, and asserts the feature row is gone and
  `GET /api/projects/<key>/features` answers `404`. It also covers the
  new-issue dialog: from `/p/<key>/new`, closing the dialog restores the board
  path with a replace (proved by navigating back and staying on the board), and
  after creating an issue the dialog's close leaves the created issue route in
  place. It also proves markdown: the project description preview and the
  rendered overview body, a feature description row, an issue description, and a
  comment body each render from markdown, and the description fields and the
  comment box each carry a preview toggle.

Prerequisites: Docker with Postgres from `docker compose up -d`, the pinned
`caddy:2.10-alpine` image for the mixed stack (Docker pulls it), and Chromium
found on `PATH` as `chromium`, `chromium-browser`, `google-chrome`, or
`google-chrome-stable`, or named by `CHROMIUM_BIN`.

Flags reach `node scripts/acceptance.mjs` through
`npm run acceptance -- <flag>`:

- `--skip-browser` - skip the browser leg, for a machine without Chromium.
- `--keep` - keep the throwaway database and print its name instead of dropping
  it.
- `--reads-node`, `--session-node`, `--writes-node`, `--issues-node`,
  `--agent-node`, `--webhook-node`, and `--events-node` - assert one slice's
  rollback direction instead of default Rust ownership; the matching
  `READS_UPSTREAM=app:4747` through `EVENTS_UPSTREAM=app:4747` environment
  variable has the same effect. `--events-node` requires the Node owner to send
  a fresh `ready` frame and `issues_changed` frames on `/api/events`.

The browser leg writes run-scoped screenshots to the system temp directory
(`curved-acceptance-<run id>-board.png`, `-detail.png`, `-second-tab.png`,
`-project-features.png`) and
prints each path on its `PASS browser:` line.

Exit codes: `0` when every check passes, `1` on a failed check, a failed leg, or a
cleanup failure, and `2` on an unknown argument. Cleanup stops the children, drops
the throwaway database unless `--keep`, then re-digests the default database and
fails when any row of `projects`, `issues`, `issue_events`, `agents`, `labels`,
`issue_labels`, `issue_relations`, or `schema_migrations` changed. `SIGINT` or
`SIGTERM` cleans up the same way and exits `1`. Each `PASS <leg>:` and
`FAIL <leg>:` line names the leg that produced it.

The gate builds on the other two entry points rather than replacing them:
`./scripts/init.sh` is still the baseline (install, Rust build, database, check,
build) and `./scripts/clean-state.sh` is still the end-of-session gate. This is
the only one that runs the CLI, MCP server, both HTTP servers, Caddy, webhook,
and SPA together.

`./scripts/init.sh` prints the last ten commits from `gh` (falling back to
`git log`) and the current gate result; session evidence lives in git and PR
history.

Public product acceptance is an operator run against the deployed stack rather
than a repository test: `deploy/provisioning.md` section 20 covers the empty
UI-token refusal, first-run project setup on a throwaway database, and a
390x844 Chromium pass over the public HTTPS surface (sign-in and session
persistence, board, queue, detail, timeline, comments, labels, relations,
palette, human unblock, and human plus agent SSE).
