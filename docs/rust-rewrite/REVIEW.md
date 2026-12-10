# Review: docs/rust-rewrite (SPEC.md + annexes 01-09)

Independent review of the Rust-rewrite planning package against the TypeScript
repository. Every load-bearing claim below was checked against source; citations are
`path:line` in the tree as it stood at review time unless prefixed "doc". No tests, builds, or git commands
were run; only this file was written.

Status: historical. The findings and verified claims describe the pre-B0 tree,
before the Rust service and one-shot migration shipped. In that baseline the CLI
still lived in `src/adapters/cli/`, the Node server was the only backend process,
`deploy/routes.caddy` did not exist, and the pre-port Node HTTP launch command was the only HTTP spawn in
acceptance. The B0 tree now runs `curved serve` and `curved healthcheck` beside
the Node server, owns schema setup through `curved migrate`, deploys both app
services from one image, and ships `deploy/routes.caddy`. Read the statements
below as the review of that earlier baseline, not as a description of the
current deployment.

## Verdict

**Approve-with-fixes.**

The package is unusually well evidenced: the 34 HTTP routes, 12 MCP tools, 34 CLI catalog
paths, 13 migrations, domain graphs, actor matrix, claim fence, cookie/token formats, SSE
frames, webhook ordering, and deploy/release/restore mechanics all match the source, and
most annex citations resolve to the quoted lines. The architecture (one binary, runtime
sqlx queries, manual axum dispatcher, one-owner Caddy snippet, B0-B11 slices) is feasible
and the gate preservation in 08 section 5 is nearly complete.

It is not executable as written for three reasons: the merged `curved migrate` output
contract is stated two contradictory ways (R1), two parity instructions are factually
wrong against the runtime they must reproduce (R2, R3), and one annex mandates a
dependency choice the spec forbids (R4). Fix those plus R5 before implementation starts;
the minors can be fixed in the same doc pass the spec already requires.

## Findings

| ID | Severity | Area | Evidence | Issue | Required fix |
|---|---|---|---|---|---|
| R1 | blocker | CLI / migrations | doc: SPEC.md:37 (story 1) and SPEC.md:137 (decision 7) say the runner "prints the same `applied <version>` lines or `already up to date`"; doc: 01-cli-parity.md:99 (section 3 table) says CLI `migrate` prints `` `already up to date\n` or `v1, v2\n` ``; doc: 05-persistence.md:109, 06-operations.md:248, 07-rust-architecture.md:128, 08-migration-testing.md:130 all assert `applied <version>` lines. Source: `src/adapters/cli/cli.ts:1362-1370` prints `already up to date\n` else `applied.join(", ")`; `src/composition/migrate.ts:11-17` prints `applied <version>` per line; `test/migrate.test.ts` asserts only returned arrays, no output text | The plan merges the CLI verb and the standalone runner into one `curved migrate` subcommand, but the two existing surfaces have different stdout contracts and the package asserts both are "the same". Whichever the Rust binary prints, one of the two golden surfaces (CLI differential byte-parity, or release/db.sh operator output) silently changes, contradicting "no observable change" | Pick one contract in SPEC decision 7 and story 1 (recommend the CLI verb's comma-joined form for `curved migrate`, with the standalone runner's `applied` lines recorded as a retired surface, or vice versa), correct 01 section 3 or the four other annexes to match, and pin the chosen bytes as a golden fixture in the Phase A corpus |
| R2 | major | MCP validation | doc: SPEC.md:98 (story 56) "the same UTF-16 length bounds", SPEC.md:157 (decision 17) "UTF-16 length semantics", 03-mcp-parity.md section 4 "minLength/maxLength count UTF-16 code units, not Rust chars". Source: zod 4.6.7 measures schema length in code points (`node_modules/zod/v4/core/checks.js:271-297`, comment "Strings are measured in Unicode code points, not UTF-16 units"), while service bounds use JS `.length` (`src/domain/validation.ts:31-42, 208-215, 276-285`) | A 300-code-point/600-UTF-16-unit title passes the schema `maxLength: 500` today and fails later in the service with `issue title must be at most 500 characters, got 600`. Implementing the mandated "UTF-16 everywhere" changes the error text and layer for astral input | Split the metrics: schema checks use a code-point length, service checks use a UTF-16 length; reword SPEC story 56/decision 17 and 03 section 4 accordingly, and add an astral-character case to the MCP validation goldens |
| R3 | major | HTTP dispatch | doc: SPEC.md:143 (decision 10) "recognised actions accept trailing junk"; 02-http-parity.md section 2 "Action branches are prefix matches: trailing segments after a recognised action are ignored ... relation removal is the one exact shape". Source: features and passkey actions enforce full path shape (`src/adapters/http/app.ts:419, 429, 500, 527`), as do claims/ready/session/me; only issue sub-actions and `POST /api/session/passkey/options` ignore extra segments | The stated rule is false for most resources. A dispatcher built on it returns 200 list/create responses where the current server returns the JSON 404 body (e.g. `GET /api/projects/KEY/features/extra`), and 02's "one exact shape" claim hides that relation removal is not the only exact-shape route | Replace the blanket rule in SPEC decision 10 and 02 section 2 with the explicit list: trailing segments ignored only under `/api/issues/:key/<action>` and `/api/session/passkey/options`; every other resource/action consumes the whole segment list or 404s |
| R4 | major | Rust architecture | doc: 07-rust-architecture.md section 2 dependency table lists `schemars 1 ... tool JSON Schema ... Rejected: hand-written schemas`, and section 9 defers to "schemars pins". doc: SPEC.md:157 (decision 17) and 03-mcp-parity.md section 5.3 require raw JSON schema literals and call derived schemars output "a post-processing liability" because it would change the pinned `$schema` key, capture-group patterns, and validation messages | The scaffold contract (07) is the document an implementer scaffolds from; following it produces derived schemas that cannot match `tools/list` bytes and a CI contract check doomed to fail. The spec's Further Notes does not list this contradiction | Remove `schemars` from 07's MCP crate (or mark it rejected) and state that the twelve schemas are checked-in JSON literals, per SPEC decision 17 and 03 section 5.3 |
| R5 | major | Application/transactions | doc: SPEC.md:135 (decision 6) "Each business operation is one flat transaction with the order advisory lock, row lock, validate and authorize, claim-fence pre-check, write, append event, re-read ... commit. Single-statement reads stay non-transactional." Source and doc: 05-persistence.md section 3.5 transaction map and 04-domain-application.md section 2.2: `createProject` (`src/application/projects.ts:32-58`), `createAgent`, `authenticateAgent`, sessions, and both passkey ceremonies are non-transactional; the advisory lock is taken only on claim paths (`src/application/queue.ts:124`, `src/application/issues.ts:412-413` -> `repositories/agents.ts:68-73`); passkey challenge consume and credential insert are deliberately on separate connections (`05` sections 3.5/8, asserted by `test/passkeys.test.ts:260`) | SPEC decision 6 as written instructs wrapping every operation in one flat transaction with an advisory lock. That would change passkey one-shot semantics (a failed insert would roll back a consumed challenge), add advisory locks to non-claim writes, and diverge from the accurate annexes | Reword decision 6 to the normative 04/05 shape: transactional writes use one flat transaction in the documented order; the advisory lock is taken only when a claim changes hands; reads and single-statement writes (project/agent create, sessions, passkey ceremonies) stay non-transactional |
| R6 | minor | Test inventory | doc: SPEC.md:7 and SPEC.md:185 "362 tests in 28 files"; 04-domain-application.md scope line "src/application/ (15 files)". Source: `package.json` test glob runs 29 `test/*.test.ts` files; 380 `test(...)` definitions, 383 executed cases (section-index expands 1 to 4); `src/application/` has 14 `.ts` files | The numbers the spec presents as the regression contract are stale on both counts. Under-counting risks declaring porting complete before every case moves | Update to the measured counts (or drop the counts and reference the suite glob); fix 04's file count |
| R7 | minor | One binary | doc: SPEC.md decision 2 reserves `serve, migrate, mcp, healthcheck, version, hmac`; 08-migration-testing.md section 1.1 lists five and cites "07-rust-architecture.md D1"; 07-rust-architecture.md D1 lists only `serve, mcp, migrate` | The scaffold contract omits `healthcheck`/`version`/`hmac` entirely, and 08 mis-cites 07 for a list 07 does not contain. A scaffold built from 07 ships without the three operational subcommands the compose healthcheck and `verify-host.sh` replacement need | Sync 07 D1 to the six reserved subcommands and correct 08's citation |
| R8 | minor | MCP identity | doc: SPEC.md:157 (decision 17) "Resolve the agent from the environment on every call"; SPEC.md:99 (story 57); 03-mcp-parity.md section 1.1 "Resolution is per call, not once at startup". Source: `src/composition/mcp.ts:12,19` reads `CURVED_AGENT_TOKEN` once at startup (`config.ts:136`); only the DB lookup (`authenticateAgent` -> `findByTokenHash`) is per call | The env value is not re-read per call. The claim that matters (a deleted agent row starts failing calls) is true, but the wording invites an implementation that re-reads env per call or, worse, caches the lookup | Reword to "the token string is read once at startup; the agent row lookup runs on every call so deleting the agent starts failing calls" |
| R9 | minor | HTTP transport | doc: 02-http-parity.md section 5 documents only the JSON 500 `{"error":{"code":"internal",...}}` for unexpected exceptions. Source: `src/adapters/http/transport.ts:153-155` writes `500 text/plain "Internal Server Error\n"` when `app.handle` itself rejects | The transport-level catch is outside the JSON envelope and outside the plan; a Rust port gets hyper's default fallback here, which is a third observable behavior | Add the outer-catch behavior to 02 section 5 and decide deliberately (reproduce text/plain, or document the divergence) |
| R10 | minor | MCP transport | doc: 03-mcp-parity.md section 1 "a line that fails JSON parsing is skipped silently"; SPEC.md:157 "silent skipping of malformed lines". Source: only `JSON.parse` SyntaxError lines are skipped (`node_modules/.../src-DdvbAHrR.mjs:7195-7200`); a valid-JSON non-RPC line invokes `onerror`, producing a `curved mcp: ...` stderr line, and the loop continues; a >10 MiB line closes the transport; an unsupported `initialize.protocolVersion` silently falls back to `2025-11-25` (`mcp-oHn3ureC.mjs:1170-1173`) | Three wire-visible behaviors are missing from the port checklist; the "silent" claim is wrong for schema-invalid lines | Document the onerror-to-stderr path, the buffer-overflow close, and the unsupported-version fallback in 03 section 1 and SPEC decision 17 |
| R11 | minor | Webhook | doc: SPEC.md:153 (decision 15) "a constant-time comparison over the raw bytes". Source: HMAC input is the UTF-8 re-encoding of the lossy-decoded text (`src/adapters/github/signature.ts:5-7`) and the comparison is constant-time over SHA-256 of the two signature strings (`src/adapters/timing-safe.ts:8-11`); the webhook body has no content-length precheck, the 1 MiB guard is post-read over UTF-16 units (`src/adapters/github/payload.ts:8`) | Wording as written could produce a correct-looking but different comparison (raw digest of the wrong input), and the absence of a webhook content-length precheck is unstated in SPEC (02 section 9 has the re-encoding note only) | Reword to "constant-time comparison of the hashed signature header against the HMAC over the re-encoded body" and note the post-read UTF-16 cap in SPEC decision 15 |
| R12 | minor | CLI git-branch | doc: 01-cli-parity.md section 4 "non-alphanumerics collapse to `-`, max 60 slug chars, trailing `-` stripped"; 04-domain-application.md section 1.7 "leading/trailing dashes removed, cut to 60". Source: `src/domain/keys.ts:54-62` strips leading dashes, slices to 60, then strips trailing dashes | Order matters at the boundary: a 60-character slug ending in `-` yields 59 characters today. Both annex statements would produce 60 | State the exact order (strip leading, cut to 60, strip trailing) in both annexes and add a boundary fixture |
| R13 | minor | SSE design | doc: 07-rust-architecture.md D7 "Custom stream with the exact pinned frames, not `axum::response::sse`"; 02-http-parity.md section 10.3 builds exactly on `axum::response::sse::Sse` wrapping a custom stream with overridden headers | Not a real conflict (custom stream inside the Sse wrapper), but the scaffold contract reads as a prohibition on what the HTTP annex prescribes | Align the wording: the stream logic is custom; the Sse response type may be used only if the three exact headers and no keep-alive comments are preserved |
| R14 | minor | Documentation DoD | doc: 08-migration-testing.md section 5 documentation list (AGENTS, ARCH, development, cli, operations, provisioning, README) and SPEC M14 ("Architecture, agents, CLI, clients, development, operations, provisioning, and README"). Source: `docs/api.md:3,10,15` and `skills/curved-cli/SKILL.md:73-74` still instruct the retired Node server entrypoint and `npm run migrate` | Both files go stale at cutover but are absent from every doc-change list; M14's grep exit would catch them, but the inventory that defines "done" is incomplete | Add `docs/api.md` and `skills/curved-cli/SKILL.md` (verify `skills/curved-api/SKILL.md` has no Node references) to the 08 section 5 list and M14 |
| R15 | minor | Persistence stack | doc: 05-persistence.md sections 5.4/5.5 and exit criteria 7.6 still prescribe `query_as!`/`query!` with a committed `.sqlx/` cache and `SQLX_OFFLINE=true cargo check`, while SPEC.md:139 (decision 8) forbids compile-time macros and the offline cache, and 07 section 2 agrees | Acknowledged in SPEC Further Notes but not corrected in the annex; a reader of 05 alone implements the forbidden design, and 05's own exit criteria would then pass it | Apply the spec's correction to 05 now: runtime `query_as` only, delete the `.sqlx`/SQLX_OFFLINE subsection and exit criterion |
| R16 | minor | Web contract | doc: SPEC.md:159 (decision 18) generates the shared module from Rust; 09-frontend-contract.md section 8 steps 1-4 hand-copy `src/domain/status.ts`/`features.ts` into `web/src/domain/contract/`; 08-migration-testing.md repeats "duplicated into `web/src/domain/contract/`" (section 1.3 checklist, B11 note, section 5 table, section 9 DoD); 07 D9 emits `contract.generated.ts` | Partially acknowledged in SPEC Further Notes, but 08/09 still instruct hand duplication and three different file layouts (`contract/` dir vs `contract.generated.ts`) | Rewrite 09 section 8 and every 08 mention to the generated checked-in module with fixtures on both sides; fix the target filename in one place |
| R17 | minor | Parity harness | doc: SPEC Testing Decisions and 08 section 3 define normalization rules but no expected-divergence list. Source: SPEC.md decision 19 makes CLI config validation lazy ("a bad server-only variable no longer breaks `curved issue list` or `--help`"), while today `src/composition/cli.ts:9` -> `config.ts:137-138` aborts the CLI on a bad `PORT`/`COOKIE_SECURE`/WebAuthn value | The dual-binary differential compares stderr/exit byte-for-byte; every `--help` or CLI run under a bad env will fail the harness by design unless the divergence is allowlisted | Add a "documented divergences" section to the harness contract listing the config-validation change (and any others decided, e.g. R1) so the differential can distinguish intended divergence from drift |
| R18 | minor | Body limits | doc: SPEC.md:143-145 (decisions 10-11) say only "1 MiB rule" / "declared-size precheck". Source: declared `content-length` is prechecked in bytes, then the decoded text length is re-checked in UTF-16 units (`src/adapters/http/app.ts:261-274`); 02 section 13.3 notes chunked bodies are read fully then capped | SPEC alone under-specifies the units and the chunked path; the axum design's `to_bytes(..., CAP)` byte cap (02 section 10.2) matches the precheck but not the post-decode check | State the two-stage cap (declared bytes precheck; post-decode UTF-16 length check; chunked bodies read then checked) in SPEC decision 11 and keep 02's 4 MiB+1 read-cap note |

## Coverage gaps

Verified complete: 34 HTTP routes with auth lanes (02 table matches `app.ts` exactly),
12 MCP tools in order with exact titles, 34 CLI catalog paths, all 13 migration files and
their indexes/constraints, 9 error codes, the environment-variable contract, every script
and workflow gate (08 section 5 covers all `package.json` scripts, smokes, deploy files,
and CI steps), and the SPA wire contract (09 covers every endpoint the SPA calls).

Gaps found:

1. Documentation inventory misses `docs/api.md` and `skills/curved-cli/SKILL.md`, both of
   which reference the retired Node server entrypoint today (R14).
2. Webhook replay semantics: 04 section 2.2 and 02 section 9 say replays are ignored, but
   nowhere states that suppression is the illegal-transition swallow and that no
   `X-GitHub-Delivery` deduplication exists (`src/application/github.ts:34-36, 96-108`).
   State "no delivery-id dedupe; do not add one" to prevent scope creep that adds state.
3. Precision gaps already filed as findings: trailing-segment rule (R3), body-cap units
   (R18), webhook signature input (R11), schema-vs-service length metrics (R2), git-branch
   slug order (R12), MCP transport behaviors (R10).

No code surface, domain rule, gate, or configuration variable was found present in the
repository but absent from the plan.

## Contradictions

Unacknowledged (must be fixed, see findings):

1. Migrate output: `applied <version>` lines (SPEC 1/7, 05, 06, 07, 08) vs `v1, v2`
   comma-joined (01 section 3) - two different real contracts, one merged command (R1).
2. `schemars`-derived tool schemas (07) vs raw literal schemas (SPEC 17, 03) (R4).
3. "Each business operation is one flat transaction with the order advisory lock" (SPEC 6)
   vs the non-transactional creates/sessions/passkey ceremonies and claim-only advisory
   lock in 04/05 (R5).
4. "Recognised actions accept trailing junk" (SPEC 10, 02 section 2) vs the shape-enforcing
   features/passkeys/queue routes in `app.ts` (R3).
5. UTF-16 schema bounds (SPEC 56/17, 03) vs zod's code-point counting (R2).
6. Subcommand set: SPEC's six reserved words vs 07 D1's three and 08 section 1.1's five (R7).
7. Hand-duplicated contract into `web/src/domain/contract/` (08, 09) vs generated
   `contract.generated.ts` (07 D9, SPEC 18) (R16).
8. 07 D7 "not `axum::response::sse`" vs 02 section 10.3's `Sse`-wrapped custom stream (R13).
9. "Resolution is per call" (03, SPEC 17) vs env read once at startup (R8).
10. Rollback naming: 06 section 6.2/section 7 say revert `deploy/Caddyfile`; 08/SPEC say
    revert the `deploy/routes.caddy` snippet. Same mechanism (the commit contains both),
    but the instructions should name the snippet consistently.

Acknowledged in SPEC Further Notes and correctly resolved there (annex corrections still
pending): compile-time sqlx macros/offline cache (R15), rmcp 3.12.1 vs 0.x, the
`curved-mcp` example binary vs one binary, CLI config validation divergence
(intentional, see R17), the blank-token hint wording, and the frontend contract
mechanism (R16).

Acknowledged in 08 section 2.2: 02's wave order is superseded by the B0-B11 order (MCP
inserted after the agent flow, passkeys moved from wave 2 to B10).

## Claims verified against source

- 34 HTTP routes, auth lanes, 404-not-405 with no `Allow` anywhere, lazy auth, exactly two
  detail routes authenticating before method dispatch (`src/adapters/http/app.ts`).
- Empty body returns `{}` before the content-type check; declared-bytes precheck then
  post-decode length check; JSON/media-type/object error messages verbatim
  (`src/adapters/http/app.ts:255-292`, read directly).
- Cookie serialization exact attribute order including the cleared `Max-Age=0` form
  (`src/adapters/http/auth.ts:33-58`, read directly); first-duplicate/trim/percent-decode
  parse rules.
- UI bearer constant-time over SHA-256 hashes; agent tokens hashed and looked up;
  cookie-only SSE (`src/adapters/http/auth.ts:113-157`, `src/adapters/timing-safe.ts`).
- SSE headers exactly `text/event-stream; charset=utf-8`, `no-cache, no-transform`,
  `x-accel-buffering: no`; `ready` then first ping one full 25 s interval later; bare
  decimal project ids; non-numeric payloads dropped; 1 s hub reconnect
  (`src/adapters/sse/stream.ts`, `src/adapters/postgres/event-hub.ts`).
- Static SPA MIME map, `assets/` immutable / otherwise `no-cache`, index fallback on any
  read failure, traversal 404 for decode failure/NUL/backslash/dot segments, exact 503
  missing-build message with `no-store`, HEAD headers-only
  (`src/adapters/static/spa.ts`).
- Webhook ordering (route 404 -> blank-secret 503 -> read+cap -> signature 401 -> JSON 400
  -> non-`pull_request` ignored), `{"ok":true}` only on a real move, `git` actor, key from
  head ref then title, swallow set (`src/adapters/http/webhook.ts`,
  `src/adapters/github/{signature,payload}.ts`, `src/application/github.ts`).
- CLI: 34 catalog paths (root + 4 groups + 29 leaves), `--json`/`--help` pre-scan,
  no `--flag=value`, value-is-next-token, `unknown option "<token>"`, multi-word join,
  deepest-path help, exit 0/1/2 with empty stdout on error, `project delete` `--yes` and
  data-flag usage errors, feature bad-number exit 2 (`src/adapters/cli/cli.ts`,
  `help.ts`).
- Migration verb prints `already up to date` or comma-joined versions
  (`src/adapters/cli/cli.ts:1362-1370`, read directly); standalone runner prints
  `applied <version>` lines (`src/composition/migrate.ts`, read directly); runner lock
  `727274`, text-version ledger, lexicographic order, one transaction per file
  (`src/adapters/postgres/migrate.ts`); no test pins the output text
  (`test/migrate.test.ts`, read directly).
- MCP: twelve tools registered alphabetically with the annex-quoted titles
  (retired TypeScript MCP server module `:60-185`, read directly); blank-token hint names
  the retired TypeScript CLI `agent add <name>` (`:43-52`, read directly);
  `test/mcp.test.ts:1154-1162` pins only the `not_authenticated: ` prefix and the variable
  name (read directly); `-32602` unknown tool, validation prefix, `isError` handling
  (SDK bundle quotes).
- Domain: transition/spec/feature graphs, actor matrix, illegal-before-forbidden
  precedence, claim fence after authority, claim column policy, release-from-in-review
  failure, spec guards and backlog normalization order
  (`src/domain/*.ts`, `src/application/issues.ts`, `queue.ts`, `blocking.ts`).
- Persistence: `FOR UPDATE SKIP LOCKED` candidate, counter CTE numbering, feature
  numbering under project row lock, three-statement label replacement,
  purge-setting + single cascading delete, all orderings, duplicate-violation messages,
  two-statement meta load, and the three-statement list budget test
  (`test/labels.test.ts:295-314`, read directly); 0013 partial unique index
  (`migrations/0013_claim_per_project.sql:6-10`).
- Sessions/passkeys: 30-day sha-256 sessions, one-shot atomic challenge consume, RP-ID
  binding with NULL legacy rows excluded, availability route unauthenticated
  (`src/application/{sessions,passkeys}.ts`, `migrations/0006/0008`).
- Ops (pre-B0 baseline): release order (db -> pre-deploy backup -> build -> one-shot migrate
  -> recreate app -> caddy -> authenticated probe -> tag/state), rollback recreating
  `app` + `caddy` with no migrations, restore stopping only `app`,
  `deploy/routes.caddy` not existing yet, `verify-host.sh:1046` node HMAC, compose
  healthcheck and chained migrate, acceptance
  spawning the pre-port Node HTTP launch command with no binary override and matching the exact readiness line,
  verify.yml jobs and Postgres 18 (`deploy/*`, `scripts/*`, `.github/workflows/*`).
  At B0 this list changes: the image carries `/curved`, the release migrates with
  `/curved migrate`, recreates `app` and `app-rs`, reloads Caddy explicitly, and
  restore stops both app services.
- Web coupling: exactly three web files (five import statements) import from `src/domain`
  (`web/src/domain/{types,presentation,project-key}.ts`); `web/src/adapters/api-client.ts`
  imports none of them.
- Config: validation is shared with the CLI today (`src/composition/cli.ts:9` ->
  `config.ts:137-138`), `.env` loaded without override, pool max 10, UI-token gate before
  Postgres, exact readiness line, hub -> server -> pool shutdown order.
- `rmcp 3.12.1` exists on crates.io (versions 3.11.0 published 2026-11-17), so the 03 pin
  is a real candidate; the spec's "exact pin chosen at scaffold time" treatment stands.

## Claims that could not be verified

- rmcp 3.12.1 runtime behavior (frame shapes, `is_error` omission for pre-2026 peers,
  per-era projection, `server/discover` handling): no execution was performed; the plan
  correctly gates this on the transcript harness and an open question.
- `webauthn-rs` compatibility with stored `@simplewebauthn` v14 credentials and option
  JSON: unverifiable statically; the plan defers it to open question 3 and B10, which is
  the right call.
- 05 section 5.1's "Current sqlx is 0.9.1 (2026-11-18)" (external registry claim,
  plausible, not checked).
- Acceptance runner internal line ranges (e.g. `cliLeg` 464-1281) were not opened line by
  line; the four spawn points the plan needs to change (405, 1287, 1695, 3211-3212) were
  verified.
- zod/SDK message wordings are quoted from the installed `node_modules` bundles; they were
  not executed, but the quoted sources are the code paths that produce them.

## Template compliance

SPEC.md carries the seven required H2 sections in order (Problem Statement, Solution,
User Stories, Implementation Decisions, Testing Decisions, Out of Scope, Further Notes);
Problem/Solution are framed from maintainer/operator/human/agent perspectives; 71 numbered
actor-framed user stories exceed the 40 minimum; Implementation Decisions are settled
choices with allowed type/state shapes and no code paths; Testing Decisions name one
preferred seam (the real binary and HTTP edge) with prior art (the existing suite,
acceptance runner, and smokes); Out of Scope and Further Notes (contradictions, risks,
M0-M14, open questions) are present. Compliant.

## Follow-up Verification

Re-verified after the correction pass: SPEC.md re-read in full; every affected annex
section re-opened; cross-file consistency checked on all items Main flagged. Findings
below cite the corrected text.

### Per-finding status

| ID | Status | Evidence of resolution |
|---|---|---|
| R1 | resolved | SPEC story 1 and decision 7 now specify `already up to date\n` or comma-joined `v1, v2\n`; 01 §3 table (:99) and new §"Migration output" (:127-132) state the same and retire the runner's per-line output ("nothing downstream parses it"); 05 §2.2/:109 and §2.3/:115, 06 §5/:252-257, and 08 §1.3/:130-134, release-smoke row :491 all match; SPEC Testing adds the documented-divergences allowlist naming this contract; 08 adds a divergence table row (:371). Consistent everywhere; deploy/acceptance now "rely on exit status only" |
| R2 | resolved | SPEC story 56 and decision 17 state code-point schema bounds vs UTF-16 service bounds; 03 §4 (:164-171) carries the exact layering with the 300-cp/600-unit example and "do not switch the schema checks to UTF-16"; 04 §1.8 note (:165-170) and a new astral-boundary test-plan row (:499) match |
| R3 | resolved | SPEC decision 10 rewritten to per-route tolerance (only issue sub-actions and `POST /api/session/passkey/options` ignore extras; everything else full-shape 404); story 30 adds the features case; 02 §2 (:27-39) rewritten per resource with source lines; 02 §11 hazard row :340; HTTP testing adds "per-route trailing-segment 404 behavior" |
| R4 | resolved | 07 moved `schemars` to explicit non-dependencies with the rejection reason (:92-95); §9 now says "rmcp pin (no schemars)", schemas compared byte-for-byte (:351-353); 03 §5.3 (:258-262) aligned; SPEC Further Notes records it |
| R5 | resolved | SPEC decision 6 rewritten: "Transaction shape follows the current use case; there is no universal wrapper", project/agent creation, sessions, and both passkey ceremonies non-transactional, advisory lock only on claim paths, atomic challenge consume; Further Notes bullet :231 matches 04 §2.2 and 05 §3.5 |
| R6 | resolved (accepted resolution) | Numeric counts dropped from SPEC ("the full Node test suite") per Main's accepted resolution; 04 scope corrected to "src/application/ (14 files)" |
| R7 | resolved | 07 D1 lists all six reserved subcommands (:12, :57-59, crate comment :37); 08 §1.1 (:43-45) lists six with a now-accurate D1 citation; 03 §1 (:27-30) lists six and removes the `curved-mcp` example; SPEC Further Notes :235 |
| R8 | resolved | SPEC story 57 and decision 17 ("Read the agent token string once at startup and look up the agent row on every call"); 03 §0 Identity row, §1.1 (:72-76, with "do not re-read the environment per call and do not cache the lookup"), §5.6, §5.7 all consistent |
| R9 | resolved | 02 §5 (:164-168) documents the outer catch (`500 text/plain "Internal Server Error\n"`, socket destroy after headers) with "reproduce it as an explicit outer catch"; §11 hazard row :341 |
| R10 | resolved | SPEC decision 17 and 03 §1 (:34-37) document the SyntaxError-only silent skip, the `onerror` stderr line and continue, the 10 MiB overflow close, and the `2025-11-25` fallback, with SDK citations |
| R11 | resolved | SPEC decision 15 rewritten (no content-length precheck; post-read UTF-16 cap; constant-time over SHA-256 of the signature strings; HMAC over the UTF-8 re-encoding; "no `X-GitHub-Delivery` dedupe ... suppression is exactly the illegal-transition swallow"); 02 §9 (:230-243), 06 §1.3 (:63-65), 04 §5 webhook row :498, and the SPEC security-cases wording all match |
| R12 | resolved | 01 §4 (:199-202) and parity matrix CLI-B1 (:414) state strip-leading / cut-60 / strip-trailing with the 59-char boundary; 04 §1.7 (:139) identical; 04 §5 adds the boundary fixture row |
| R13 | resolved | 07 D7 (:18) and 02 §10.3 (:295-297) now say the same thing: custom stream logic, `axum::response::sse::Sse` may wrap only with the three exact headers, no keep-alive comments, exact frame bytes; SPEC Further Notes :239 |
| R14 | resolved | SPEC M14 includes `docs/api.md` and `skills/curved-cli/SKILL.md` plus the `skills/curved-api` verification; 08 §5 documentation paragraph (:510-517), §7 M14 row (:559), and §9 DoD (:604-609) all list them |
| R15 | resolved | 05 §5.4/:257 and §5.5/:259 rewritten to runtime `query_as`/`query` + `QueryBuilder` with integration tests as the drift check; §7.6 exit criterion :293 now forbids `query!`/`.sqlx/`/`SQLX_OFFLINE`; SPEC Further Notes :230 |
| R16 | resolved | 09 §8 rewritten: one generated `web/src/domain/contract.generated.ts` via `cargo xtask contract`, specifier-only import edits, `contract.fixtures.json`, hand-duplication moved to rejected alternatives; 08 §1.3 checklist (:149-152), B11 note (:231-237), B11 row (:229); 07 D9 unchanged and now consistent; no `web/src/domain/contract/` directory references remain |
| R17 | resolved | SPEC Testing adds the "Documented divergences" allowlist paragraph (lazy CLI config validation + migrate output contract; unlisted differences fail the harness); 08 adds a divergence table (:369-374) with both entries citing SPEC decisions 19 and 7 |
| R18 | resolved | SPEC decision 11 states the two-stage cap (declared-bytes precheck; post-decode UTF-16 re-check; chunked read fully against 4 MiB+1); 02 §4 (:132-135), §10.2 (:274-278), §11 :339, §13.3 (:389-390) match |

Coverage-gap items: documentation inventory (R14) resolved; webhook no-dedupe statement
resolved (SPEC decision 15, 06 §1.3, 04 §5); all precision gaps resolved via R2/R3/R10/
R11/R12/R18.

Contradiction list: all ten unacknowledged items resolved, including rollback naming -
SPEC Further Notes now states rollback "consistently reverts the `deploy/routes.caddy`
snippet" and that no document names `deploy/Caddyfile` for route rollback; 06 §6.2 step 5
and §7 risk table (:352) and 08 §1.2/:162,168 use `routes.caddy` (remaining `Caddyfile`
mentions are import/mount/version contexts only). The previously acknowledged items
(sqlx macros, rmcp pin, `curved-mcp` example, CLI config validation, blank-token hint,
contract mechanism) are now also corrected in the annexes themselves.

### New findings

None. Targeted checks for newly introduced contradictions found none: story numbering
1-71 is contiguous; the seven H2 sections remain in order; decision 10 matches 02 §2
segment-for-segment; decision 6 matches 04 §2.2 and 05 §3.5; the migrate contract is
identical in SPEC, 01, 05, 06, and 08; the token read-once/lookup-per-call wording is
identical in SPEC, 03 §0/§1.1, and story 57; the generated-contract filename and fixture
name are consistent across 07 D9, 08, 09 §8, and SPEC Further Notes; the 02 §12 wave
table is now explicitly labeled a staging aid superseded by the B0-B11 order. One
non-blocking nit, not a defect: SPEC decision 17 summarizes the 10 MiB overflow as
"closes the transport" while 03 §1 adds that the overflow is reported through `onerror`
before closing; 03 is the detailed lookup table and the two do not conflict.

### Final verdict

**Approve.** All 18 findings are resolved (R6 via the accepted count-drop resolution),
both coverage gaps are closed, every listed contradiction is resolved in the annexes and
not just in the spec, and the correction pass introduced no new inconsistency.
