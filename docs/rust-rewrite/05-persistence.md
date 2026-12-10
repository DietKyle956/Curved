# 05 - Persistence

Planning document for the Rust rewrite of Curved's Postgres layer: schema inventory, migration runner, every repository method, the LISTEN/NOTIFY hub, the stack choice, and the parity proof. `migrations/` is immutable input: keep all 13 files byte-identical; 1.6 records gaps for a later additive migration.

| Fact | Value | Evidence |
|---|---|---|
| Postgres | 18-alpine in CI, compose, production | `.github/workflows/verify.yml:34`, `docker-compose.yml:3`, `deploy/docker-compose.yml:9` |
| Driver / pool | `pg ^8.13.0`; `max: 10` | `package.json`, `src/adapters/postgres/pool.ts:61` |
| Locks | migration `727274`; claim `727275, hashtext(agent)` | `src/adapters/postgres/migrate.ts:7`, `repositories/agents.ts:70` |
| Channel / ledger | `issues_changed` = project id text; `schema_migrations(version text PK, applied_at)` | `event-hub.ts:6`, `migrate.ts:32-36` |

## 1. Schema inventory

**1.1 Tables.** `identity` = `generated always as identity`; `NN` = `not null`. Every column, default, and named CHECK.

| Table (origin) | Columns | Constraints |
|---|---|---|
| `projects` (`0001:3`; `0007:2-9`) | `id integer identity PK`; `key text NN unique`; `name text NN`; `next_number integer NN default 1`; `created_at timestamptz NN default now()`; `summary text NN default ''`; `description text NN default ''`; `status text NN default 'planned'`; `priority integer null`; `start_date date null`; `target_date date null`; `archived_at timestamptz null`; `updated_at timestamptz NN default now()` | `projects_key_format (key ~ '^[A-Z][A-Z0-9]{1,9}$')`; `projects_name_length (char_length(btrim(name)) between 1 and 200)`; `projects_next_number_positive (next_number >= 1)`; `projects_status_valid (status in ('backlog','planned','in_progress','paused','completed','canceled'))`; `projects_priority_valid (priority is null or priority in (1,2,3,4))`; `projects_summary_length (char_length(btrim(summary)) <= 255)`; `projects_description_length (char_length(description) <= 20000)` |
| `issues` (`0002:9`) | `id integer identity PK`; `project_id integer NN references projects(id)`; `number integer NN`; `key text NN unique`; `title text NN`; `description text NN default ''`; `status text NN default 'backlog'`; `priority integer NN default 3`; `parent_id integer null references issues(id)`; `blocked_reason text null`; `claimed_by text null`; `created_at timestamptz NN default now()`; `updated_at timestamptz NN default now()`; `is_spec boolean NN default false` (`0011:5`) | `issues_project_number_unique unique (project_id, number)`; `issues_number_positive (number >= 1)`; `issues_key_format (key ~ '^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$')`; `issues_title_length (char_length(btrim(title)) between 1 and 500)`; `issues_status_valid (status in ('backlog','todo','in_progress','in_review','done'))`; `issues_priority_valid (priority in (1,2,3,4))`; `issues_blocked_reason_length (blocked_reason is null or char_length(btrim(blocked_reason)) between 1 and 2000)`; `issues_parent_not_self (parent_id is null or parent_id <> id)` |
| `issue_events` (`0002:42`) | `id bigint identity PK`; `issue_id integer NN references issues(id)`; `kind text NN`; `actor_type text NN`; `from_status text null`; `to_status text null`; `body text null`; `created_at timestamptz NN default now()` | `issue_events_kind_valid` (final `0011:8-12`): `created,status,comment,claim,release,review_submitted,blocked,unblocked,labels,relation,spec`; `issue_events_actor_valid (actor_type in ('agent','human','git','system'))`; from/to null or one of five statuses; `issue_events_body_length (body is null or char_length(body) >= 1)` |
| `agents` (`0003:5`) | `id integer identity PK`; `name text NN unique`; `token_hash text NN unique`; `created_at timestamptz NN default now()` | `agents_name_trimmed (name = btrim(name))`; `agents_name_length (char_length(name) between 1 and 100)`; `agents_token_hash_format (token_hash ~ '^[0-9a-f]{64}$')` |
| `labels` (`0004:4`) | `id integer identity PK`; `project_id integer NN references projects(id)`; `name text NN`; `created_at timestamptz NN default now()` | `labels_project_name_unique unique (project_id, name)`; `labels_name_trimmed (name = btrim(name))`; `labels_name_length (char_length(name) between 1 and 50)` |
| `issue_labels` (`0004:16`) | `issue_id integer NN references issues(id)`; `label_id integer NN references labels(id)` | primary key `(issue_id, label_id)` |
| `issue_relations` (`0004:25`) | `blocking_issue_id integer NN references issues(id)`; `blocked_issue_id integer NN references issues(id)`; `created_at timestamptz NN default now()` | primary key `(blocking_issue_id, blocked_issue_id)`; `issue_relations_not_self (blocking_issue_id <> blocked_issue_id)` |
| `passkey_credentials` (`0006:3`; `0008:7`) | `id text PK`; `public_key bytea NN`; `counter bigint NN default 0`; `transports text[] NN default '{}'`; `device_type text NN`; `backed_up boolean NN`; `nickname text NN`; `created_at timestamptz NN default now()`; `last_used_at timestamptz null`; `rp_id text null` | id 1..1024; `counter >= 0`; `device_type in ('singleDevice','multiDevice')`; `nickname = btrim(nickname)` and 1..60; `rp_id is null or (rp_id = lower(rp_id) and char_length(rp_id) between 1 and 253)` |
| `auth_sessions` (`0006:25`) | `token_hash text PK`; `method text NN`; `credential_id text null references passkey_credentials(id) on delete set null`; `created_at timestamptz NN default now()`; `expires_at timestamptz NN` | `auth_sessions_token_hash_format (token_hash ~ '^[0-9a-f]{64}$')`; `method in ('token','passkey')`; `expires_at > created_at` |
| `webauthn_challenges` (`0006:40`) | `id text PK`; `challenge text NN`; `kind text NN`; `expires_at timestamptz NN` | id 1..128; challenge 1..1024; `kind in ('registration','authentication')` |
| `project_features` (`0012:10`) | `id integer identity PK`; `project_id integer NN references projects(id) on delete cascade`; `number integer NN`; `title text NN`; `description text NN default ''`; `status text NN default 'planned'`; `created_at timestamptz NN default now()`; `updated_at timestamptz NN default now()` | `project_features_project_number_unique unique (project_id, number)`; `number > 0`; title 1..200 after btrim; `description` <= 20000; `status in ('planned','in_progress','done')` |
| `schema_migrations` (runner) | `version text PK`; `applied_at timestamptz NN default now()` | none beyond PK; owned by the runner |

**1.2 Indexes.** Every index, implicit or explicit, including the dropped one.

| Table | Indexes |
|---|---|
| `projects` | `projects_pkey (id)`; `projects_key_key (key)` unique |
| `issues` | `issues_pkey (id)`; `issues_key_key (key)` unique; `issues_project_number_unique (project_id, number)` unique (also serves `project_id` prefix); `issues_parent_idx (parent_id) where parent_id is not null` (`0009:6`); `issues_one_active_claim_per_agent_project (claimed_by, project_id) where status in ('in_progress','in_review') and claimed_by is not null` (`0013:8-10`). Dropped: `issues_one_active_claim_per_agent (claimed_by)` (`0003:46`, drop `0013:6`) |
| `issue_events` | `issue_events_pkey (id)` |
| `agents` | `agents_pkey (id)`; `agents_name_key (name)` unique; `agents_token_hash_key (token_hash)` unique |
| `labels` | `labels_pkey (id)`; `labels_project_name_unique (project_id, name)` unique |
| `issue_labels` | `issue_labels_pkey (issue_id, label_id)` |
| `issue_relations` | `issue_relations_pkey (blocking_issue_id, blocked_issue_id)`; `issue_relations_blocked_idx (blocked_issue_id)` (`0004:34`) |
| `passkey_credentials` | `passkey_credentials_pkey (id)` |
| `auth_sessions` | `auth_sessions_pkey (token_hash)`; `auth_sessions_expires_at_idx (expires_at)` (`0006:36`) |
| `webauthn_challenges` | `webauthn_challenges_pkey (id)`; `webauthn_challenges_expires_at_idx (expires_at)` (`0006:52`) |
| `project_features` | `project_features_pkey (id)`; `project_features_project_number_unique (project_id, number)` unique; `project_features_project_id_idx (project_id)` (`0012:33`, redundant with the unique prefix) |
| `schema_migrations` | `schema_migrations_pkey (version)` |

**1.3 Foreign keys and cascades**

| Child | Parent | Delete | Origin |
|---|---|---|---|
| `issues.project_id` / `issues.parent_id` | `projects(id)` / `issues(id)` | cascade / cascade | `0010:18,30` |
| `issues.claimed_by` | `agents(name)` | no action | `0003:42` |
| `issue_events.issue_id` | `issues(id)` | cascade | `0010` |
| `labels.project_id` | `projects(id)` | cascade | `0010:23` |
| `issue_labels.issue_id`, `.label_id` | `issues(id)`, `labels(id)` | cascade | `0010` |
| `issue_relations.blocking_issue_id`, `.blocked_issue_id` | `issues(id)` | cascade | `0010` |
| `auth_sessions.credential_id` | `passkey_credentials(id)` | set null | `0006:28` |
| `project_features.project_id` | `projects(id)` | cascade | `0012:12` |

`delete from projects where key=$1` removes features, issues, events, labels, links, and relations in one statement (`repositories/projects.ts:212`). No agent-delete path exists.

**1.4 Append-only guarantee.** `issue_events_append_only` raises SQLSTATE `23001` on UPDATE and DELETE (`0002:66-77`). `0010:57-69` replaces it: DELETE returns `old` only when transaction-local GUC `curved.purge_issue_history` is `on`; UPDATE always raises. `ProjectRepository.delete` runs `set_config('curved.purge_issue_history','on',true)` then `delete from projects` (`repositories/projects.ts:209-213`) inside `deleteProject`'s transaction (`application/projects.ts:215-221`). All other paths see `23001`; tests assert it. Rust must send both statements on one connection in one transaction.

**1.5 Domain rules backstopped by schema**

| Schema element | Rule |
|---|---|
| status CHECKs | Five-status machine; illegal edges stay service-layer |
| `agents` unique name/hash + CHECKs | Actor identity; only the SHA-256 hash is stored; agents act only through the tool interface |
| `labels`, `issue_labels` | Labels are per-project names; replacing an issue's set rewrites links, labels themselves persist |
| `issue_relations` PK + self check | Directed blocking graph; cycles recordable, edges idempotent, no self-edge |
| `schema_migrations` PK | Each version applied exactly once, even with concurrent runners |
| `issues_one_active_claim_per_agent_project` | One active issue per agent per project; violation -> `ActiveClaimConflict` -> `agent_busy` |
| `issue_events_append_only` | Append-only timeline except whole-project delete |
| `issues.is_spec` | Human-only specs excluded from ready/progress; Done/hierarchy guards stay in service layer |
| `issues_project_number_unique` + `next_number` | Atomic per-project sequential keys |
| key format CHECKs | Public key contract |
| `blocked_reason` + ready predicates | Blocked issues unclaimable and absent from ready |
| feature status CHECK + number unique | Closed `planned/in_progress/done` graph, `F1..Fn` |
| session expiry CHECK/index; challenge delete-return | Expired sessions never returned; one-shot challenge |
| `passkey_credentials.rp_id` | Credential bound to one relying party; `NULL` legacy rows unusable |
| notify triggers | Every issue/event/feature write publishes project id |

**1.6 Schema gaps (do not fix now).** No `issue_events(issue_id, id)` (timeline scans; add after parity if needed). No ready/claim filter index (measure first). `project_features_project_id_idx` duplicates the unique prefix (keep for identical schema). No `issue_labels(label_id)`, `passkey_credentials(rp_id)`, or `auth_sessions(credential_id)` indexes (small scans; accept).

## 2. Migration runner contract

**2.1 Algorithm (preserve exactly)**

| Step | Behavior | Evidence |
|---|---|---|
| 1 | Default directory `<repo>/migrations` | `migrate.ts:64-67` |
| 2 | Keep regular `*.sql`; version = filename minus `.sql`; sort lexicographically | `migrate.ts:20-27` |
| 3 | One dedicated `pg.Client`, not a pool | `migrate.ts:75-77` |
| 4 | `select pg_advisory_lock(727274)`; unlock in `finally` | `migrate.ts:83,95-101` |
| 5 | `create table if not exists schema_migrations (version text primary key, applied_at timestamptz not null default now())` | `migrate.ts:32-36` |
| 6 | Load applied versions into a set | `migrate.ts:39-44` |
| 7 | Per pending file: read UTF-8, `BEGIN`, execute whole file as one multi-statement query, insert ledger row, `COMMIT` | `migrate.ts:46-58` |
| 8 | On error: best-effort `ROLLBACK`, rethrow, stop; earlier files stay committed | `migrate.ts:57-61` |
| 9 | Return only versions applied by this run | `migrate.ts:88-96` |

Lock precedes ledger creation; stay on one connection. The run is **not** one transaction across files: failure at `0007` leaves `0001..0006` applied and a retry resumes at `0007`.

**2.2 Invocation and output**

| Caller | Command | Contract |
|---|---|---|
| Developer | `curved migrate` (replaces the pre-port Node migrate command) | `already up to date\n` when nothing was applied, else the comma-joined applied versions (`v1, v2\n`); exit 1 on first failure (`src/adapters/cli/cli.ts:1362-1370`) |
| Local | `bash scripts/db.sh` | Wait for Postgres, then `curved migrate`; `--no-migrate` skips (`scripts/db.sh:64-67`) |
| Container | `/curved migrate`, then start the service | `serve` never migrates; release runs migration as a separate one-shot before `up` (`deploy/docker-compose.yml:44-47`, `deploy/release.sh:382-386`) |
| Release | `docker compose run --rm --no-deps -T app /curved migrate` | New image before recreate; the exit status decides, not stdout; failure leaves old app serving (`deploy/release.sh:381-388`) |
| Tests | `openTestDatabase` -> `runMigrations` | `test/helpers/db.ts:96-105`; concurrency in `test/migrate.test.ts` (two runs apply once; second sequential returns `[]`) |

**2.3 Rust decision.** Write a custom runner; do not use `sqlx::migrate!`. `sqlx` uses `_sqlx_migrations` with numeric versions and checksums, so adopting it would rerun all 13 files on existing databases or need an adoption shim. Keep `schema_migrations` and text versions asserted by tests and release scripts. Use one `sqlx::PgConnection` (or held `PoolConnection`), `select pg_advisory_lock(727274)`, then `sqlx::raw_sql(&sql).execute(&mut conn)` per file. `raw_sql` uses the simple protocol, required for multi-statement files and `$$` bodies; prepared `query()` cannot run a whole file. Bind the ledger insert. Print `already up to date\n` when nothing was applied, else the comma-joined applied versions (`v1, v2\n`); exit 1 on the first failure. Do not reproduce the standalone Node runner's per-line `applied <version>` output; it retires with the Node entrypoint.

## 3. Repository behavior

**3.1 Executor, pool, lifecycle.** `Db` is the single-statement seam; `one` returns first or null (`pool.ts:9-24`). `Database::tx` begins, commits, rolls back, releases (`pool.ts:83-100`). Pool `max: 10`, no explicit timeouts (`pool.ts:61`). Rust: `max_connections(10)`, `acquire_timeout(30s)` (pg waits indefinitely; record the divergence), `idle_timeout(10s)`, document sqlx's 30 min max lifetime. Transactions: `pool.begin()`, `tx.commit()`, drop = rollback. Errors: `pgErrorCode`/`pgErrorConstraint` become `DatabaseError::code()`/`.constraint()`.

**3.2 Method map.** Every port method maps to one Rust trait method (snake_case). Traits live in the application layer; the impl receives an executor so the same method runs on pool or transaction.

| Port.method -> Rust | SQL semantics |
|---|---|
| `projects.create` -> `create` | Insert with `$7::date`/`$8::date`; 23505 -> `duplicate` "project key \"<key>\" already exists"; empty progress (`repositories/projects.ts:106-140`) |
| `projects.list` -> `list` | Counts via `cross join lateral` over non-spec issues; `where ($1::boolean or archived_at is null)`; order `key asc` (`projects.ts:143-152`) |
| `projects.findByKey` -> `find_by_key` | Plain row or null (`projects.ts:155-164`) |
| `projects.findWithProgressByKey` -> `find_with_progress_by_key` | Same counts for one key (`projects.ts:92-103`) |
| `projects.update` -> `update` | `coalesce` strings/status; priority/date/archive use presence booleans with `case when`; `updated_at=now()`; re-read; null if absent (`projects.ts:167-205`) |
| `projects.delete` -> `delete` | GUC `set_config(...,true)` then `delete from projects where key=$1 returning id`; true if row died (`projects.ts:207-215`) |
| `features.create` -> `create` | Lock project `for update`; null if unknown; insert `coalesce(max(number),0)+1` in a separate statement after the lock; read back joined row (`repositories/features.ts:50-87`) |
| `features.list` -> `list` | Join project; optional `and f.status=$2`; order `f.number asc` (`features.ts:89-106`) |
| `features.lockByNumber` -> `lock_by_number` | Join by key/number, `for update of f`; `{id,status}` or null (`features.ts:108-118`) |
| `features.updateStatus` -> `update_status` | `update ... from projects ... returning`; invariant error if row vanished (`features.ts:120-133`) |
| `issues.create` -> `create` | CTE `update projects set next_number=next_number+1 returning next_number-1`; insert `key = key || '-' || number`; reload; null if key unknown (`repositories/issues.ts:103-141`). No zero padding: `CURVED-12` |
| `issues.findById` -> `find_by_id` | Join project, left-join parent; shared `ISSUE_COLUMNS` (`issues.ts:143-153`) |
| `issues.findByKey` -> `find_by_key` | Same by key (`issues.ts:155-165`) |
| `issues.listChildren` -> `list_children` | `key,title,status` where `parent_id=$1`, order `number asc` (`issues.ts:167-176`) |
| `issues.lockByKey` -> `lock_by_key` | Join project, `for update of i`; locked projection (`issues.ts:178-188`) |
| `issues.list` -> `list` | Optional project/status via `($1::text is null or ...)`; order `p.key, i.number`; no limit (`issues.ts:190-203`) |
| `issues.updateFields` -> `update_fields` | `coalesce` title/description/priority, `updated_at=now()`, return id (`issues.ts:205-217`) |
| `issues.updateSpec` -> `update_spec` | Set flag and `updated_at`, no event (`issues.ts:219-224`) |
| `issues.updateStatus` -> `update_status` | Set status/claimed_by/`updated_at`; violation of `issues_one_active_claim_per_agent_project` -> `ActiveClaimConflict` (`issues.ts:226-239`) |
| `issues.findActiveClaims` -> `find_active_claims` | `claimed_by=$1 and status in ('in_progress','in_review')`, order project then number (`issues.ts:241-250`) |
| `issues.listReady` -> `list_ready` | `todo`, `not is_spec`, not archived, `blocked_reason is null`, no blocker not done, optional project; order priority, number, key (`issues.ts:252-273`) |
| `issues.lockClaimCandidate` -> `lock_claim_candidate` | Same + agent holds no active issue in project; `limit 1 for update of i skip locked` (`issues.ts:275-303`) |
| `issues.block` -> `block` | One statement: status `todo`, clear claim, set reason, `updated_at` (`issues.ts:305-312`) |
| `issues.unblock` -> `unblock` | One statement: clear reason only (`issues.ts:314-319`) |
| `events.append` -> `append` | Insert and return all columns; bigint id as `i64` (`repositories/issue-events.ts:35-53`) |
| `events.list` -> `list` | `issue_id=$1`, order `id asc` (`issue-events.ts:55-62`) |
| `meta.loadForIds` -> `load_for_ids` | Seed every requested id; at most two statements (labels by name, relations joined to both keys); sort `blocks`/`blockedBy`; unknown ids never queried (`repositories/issue-meta.ts:26-74`) |
| `agents.create` -> `create` | Insert and return; 23505 -> `duplicate` "agent \"<name>\" already exists" (`repositories/agents.ts:24-45`) |
| `agents.findByTokenHash` -> `find_by_token_hash` | Exact hash (`agents.ts:47-55`) |
| `agents.findByName` -> `find_by_name` | Trim input, exact name (`agents.ts:57-66`) |
| `agents.acquireClaimLock` -> `acquire_claim_lock` | `pg_advisory_xact_lock(727275, hashtext($1))`; inside a transaction (`agents.ts:68-73`) |
| `labels.replace` -> `replace` | Upsert `unnest($2::text[])` into labels `on conflict ... do update set name=excluded.name returning id`; delete `issue_labels` for issue; insert returned ids from `unnest($2::int[])`. Three statements; caller holds tx (`repositories/labels.ts:11-33`) |
| `relations.add` -> `add` | `insert ... on conflict do nothing returning blocking_issue_id`; true only if inserted (`repositories/relations.ts:11-22`) |
| `relations.remove` -> `remove` | `delete ... returning blocking_issue_id`; true only if deleted (`relations.ts:24-35`) |
| `tokens.mint`/`hash`/`mintNonce` -> `mint`/`hash`/`mint_nonce` | No SQL; SHA-256 hex stays 64 lowercase chars for `token_hash` CHECKs |
| `sessions.create` -> `create` | Insert and return; no conflict translation (`repositories/auth-sessions.ts:28-43`) |
| `sessions.findByTokenHash` -> `find_by_token_hash` | `token_hash=$1 and expires_at > now()` (`auth-sessions.ts:45-54`) |
| `sessions.deleteByTokenHash` -> `delete_by_token_hash` | Delete by hash (`auth-sessions.ts:56-60`) |
| `sessions.deleteExpired` -> `delete_expired` | `expires_at <= $1`, passed clock (`auth-sessions.ts:62-66`) |
| `challenges.create` -> `create` | Insert id/challenge/kind/expiry (`repositories/passkey-challenges.ts:18-24`) |
| `challenges.consume` -> `consume` | Atomic `delete ... where id=$1 and kind=$2 and expires_at>$3 returning challenge`; null otherwise (`passkey-challenges.ts:26-38`) |
| `challenges.deleteExpired` -> `delete_expired` | Delete expired (`passkey-challenges.ts:40-45`) |
| `passkeys.create` -> `create` | Insert bytea/array/bigint; 23505 -> `duplicate` "this passkey is already registered" (`repositories/passkeys.ts:47-78`) |
| `passkeys.list` -> `list` | All rows, `created_at asc, id asc` (`passkeys.ts:80-87`) |
| `passkeys.count` -> `count` | `count(*)::int` (`passkeys.ts:89-94`) |
| `passkeys.listForRpId` -> `list_for_rp_id` | `rp_id=$1`, same order (`passkeys.ts:96-105`) |
| `passkeys.countForRpId` -> `count_for_rp_id` | `count(*)::int where rp_id=$1` (`passkeys.ts:107-115`) |
| `passkeys.findById` -> `find_by_id` | Exact id (`passkeys.ts:117-125`) |
| `passkeys.updateCounter` -> `update_counter` | Set counter, `last_used_at=now()`, return id; invariant error if absent (`passkeys.ts:127-138`) |
| `passkeys.delete` -> `delete` | Delete returning id; true if deleted (`passkeys.ts:140-147`) |
| `hub.subscribe`/`stats`/`close` | Contract in chapter 4 |

**3.3 Ordering.** No repository paginates. Orders: projects `key`; issues `project key, number`; ready/claim `priority, number, key`; children `number`; events `id`; features `number`; passkeys `created_at, id`. Keep identical; CLI/HTTP/MCP output order is user-visible. Do not add `limit`/`offset` now. `[INFERENCE]` handlers do not paginate either; the repository is the ordering authority.

**3.4 Upserts and conflict translation**

| Statement | Translation |
|---|---|
| Label upsert `do update set name=excluded.name returning id` | none; existing labels returned |
| Relation add `on conflict do nothing returning`; remove `delete ... returning` | `false` when no row |
| Project/agent/passkey insert 23505 | `duplicate`, messages above |
| `update issues set status, claimed_by` | Only `issues_one_active_claim_per_agent_project` -> `ActiveClaimConflict`; all else propagates |

Do not translate every 23505 globally. Issue key, feature number, session hash, and challenge id stay raw (HTTP 500) unless a use case maps them.

**3.5 Transaction map**

| Use case | Tx / shape |
|---|---|
| `createProject` | No; single insert (`application/projects.ts:32-58`) |
| `updateProject`, `deleteProject` | Yes; update+re-read; GUC+cascade (`projects.ts:161,215`) |
| `createIssue`, `updateIssue`, `moveIssue` | Yes; allocate/insert; update+event; lock+check+write+event+reload (`issues.ts:71,285,411`) |
| `claimNext`, `submitForReview`, `releaseClaim` | Yes; advisory/candidate lock, write, event, reload (`queue.ts:123,200,248`) |
| `blockIssue`, `unblockIssue` | Yes; lock, write, event, reload (`blocking.ts:42,91`) |
| `addComment`, `setIssueLabels`, `addRelation`, `removeRelation` | Yes; event / label replacement / edge+conditional event (`comments.ts:51`, `labels.ts:35`, `relations.ts:59,133`) |
| `createFeature`, `moveFeature` | Yes; number lock+insert; lock+graph+update (`features.ts:72,124`) |
| Reads (`list*`, `getProject`) | No; single statements |
| `createAgent`, sessions | No; single insert / separate statements (`agents.ts:15-20`, `sessions.ts:20-44`) |
| Passkey register/login | No; challenge consume then credential write, separate connections (`passkeys.ts:152-170,219-245`) |
| GitHub webhook | Yes; delegates to `moveIssue` (`github.ts:95`) |

No nested transactions. Preserve non-transactional passkey semantics: a consumed challenge followed by a failed insert stays consumed; tests assert one-shot behavior (`test/passkeys.test.ts:260`).

## 4. Event hub

**4.1 Exact contract**

| Property | Behavior | Evidence |
|---|---|---|
| Channel/payload | `issues_changed`; project id decimal text | `event-hub.ts:6`, `0005:20`, `0012:42` |
| Producers | issue insert/update, event insert, feature insert/update triggers | `0005:26-45`, `0012:45-53` |
| Consumer | One lazily opened `pg.Client`, not from the pool | `event-hub.ts:116` |
| LISTEN | `listen issues_changed` before `subscribe` resolves | `event-hub.ts:129,178-196` |
| Fan-out | Every subscriber gets every numeric id; no filtering | `event-hub.ts:72-88` |
| Validation | Ignore non-`/^\d+$/` and unsafe integers | `event-hub.ts:73-79` |
| Listener isolation | Throw logged; others run (`test/event-hub.test.ts:146`) | `event-hub.ts:80-87` |
| Reconnect | On error/end retry after exactly 1000 ms while subscribers exist; concurrent connects deduplicated | `event-hub.ts:9,89-112,137-168` |
| Stats | `{subscribers, clients}`, clients 0 or 1 (`event-hub.ts:222-226`) | |
| Subscribe failure / close | Failed subscribe removes listener and rejects; close idempotent, clears subscribers/timer, 1s end cap, later subscribes reject `event hub is closed` | `event-hub.ts:184-220`, `test/event-hub.test.ts:168` |
| Delivery | At-most-once hint; duplicates/losses acceptable because clients refetch | `0005:1-6` |

SSE depends on `ready` only after `subscribe` resolves (`sse/stream.ts:99-111`) and one `issues_changed` frame per notification (`stream.ts:88-92`). Losing a notification delays refresh, never corrupts state.

**4.2 Rust design.** `sqlx::postgres::PgListener` on its own connection/pool (max 1), preserving 10 request + 1 listener. `PgListener` auto-reconnects on `recv()`; wrap the loop with 1s backoff for hard failures. Fan out via `tokio::sync::broadcast::Sender<u32>` capacity 1024. `subscribe` creates a receiver, awaits a readiness barrier signalled after `listen` succeeds, then returns. `stats` uses `receiver_count()` and listener liveness. `close` cancels and joins the task, drops the sender; second close is a no-op. Parse payload as `u32`, ignore the rest; `Lagged` receivers miss hints, consistent with the contract. Do not filter by project in the hub; SSE/UI filter as today. Do not move the listener onto the request pool.

## 5. Rust persistence design

**5.1 Stack.** Recommend `sqlx` 0.8.6 with `postgres`, `runtime-tokio`, `macros` (for `FromRow` derive only), `chrono`; add rustls only if `DATABASE_URL` requires TLS (compose network does not). Pin exact patches in `Cargo.lock`. Current sqlx is 0.9.1 (2026-11-18), but 0.9 changes `SqlStr`/`Executor` and requires Rust 1.94; revisit after parity.

| Criterion | sqlx 0.8.6 | tokio-postgres 0.7.18 + deadpool-postgres 0.14.2 |
|---|---|---|
| Runtime-checked SQL / typed rows | `query_as` + `FromRow` (no compile-time macros) | none / manual `row.get` |
| Dynamic filters / pool / LISTEN | `QueryBuilder` / built in / `PgListener` | string building / deadpool / custom loop |
| Migrations | custom runner either way | custom runner either way |
| Cost / failure | heavier compile, drift caught by parity tests | lighter, runtime decode errors |

Choose sqlx: the maintenance cost is row decoding and schema drift, not binary size.

**5.2 Ports.** Use one executor enum instead of dynamic dispatch: `pub enum Db<'a> { Pool(&'a PgPool), Conn(&'a mut PgConnection) }`, and traits like `#[async_trait] trait IssueRepository { async fn find_by_key(&self, db: &mut Db<'_>, key: &str) -> Result<Option<IssueRecord>, RepoError>; }` implemented once by a ZST per repository. `Db` mirrors `Runner = pg.Pool | PoolClient` (`pool.ts:12`); one match per query, no duplicated pool/tx impls. `Ports<'a>` is the same struct for pool and transaction; only `db` differs. `Database::transaction` opens the tx, builds `Ports { db: Db::Conn(&mut *tx), .. }`, runs a closure, commits. Express the borrow with a boxed future (one allocation per operation, irrelevant beside network round trips): `for<'a> FnOnce(&'a mut Ports<'a>) -> BoxFuture<'a, Result<T, RepoError>>`. Keep `ActiveClaimConflict` as an error variant, never a string; map to `ServiceError::AgentBusy` in the use case, naming held keys as `claimNext`/`moveIssue` do.

**5.3 Type mapping**

| Postgres | Rust | Rule |
|---|---|---|
| `integer` / `bigint` | `i32` / `i64` | JSON numbers; event ids/counters are small |
| `text` | `String` | Enums are text+CHECK, not PG enums; decode then `TryFrom<&str>` into domain enums |
| `boolean` | `bool` | JSON boolean |
| `timestamptz` | `DateTime<Utc>` | `%Y-%m-%dT%H:%M:%S%.3fZ`, matching `toISOString()` |
| `date` | `NaiveDate` or `::text` | `YYYY-MM-DD`, no time |
| `text[]` / `bytea` | `Vec<String>` / `Vec<u8>` | `{}` -> `[]`; bytea bytes unchanged |
| array params | `&[i32]` / `&[String]` | Empty arrays must encode as empty |

**5.4 Dynamic filters.** Preserve the exact nullable-parameter SQL for `list`/`list_ready` (`($1::text is null or p.key=$1)`) so plans and order stay identical. Every statement uses runtime `query_as`/`query`; dynamic filters use `QueryBuilder` with `push_bind`. Keep the SQL text and binds byte-identical to the TypeScript source.

**5.5 Runtime query checking.** No compile-time macros and no offline cache: fixed statements use `query_as`/`query`, dynamic ones `QueryBuilder`, and integration tests are the drift check. Keep the SQL text and binds identical to the TypeScript source so decoding and ordering cannot drift. CI provides Postgres 18 (`.github/workflows/verify.yml:33-35`): run Rust migrations, then `cargo test`. The compile step never reads `DATABASE_URL`.

**5.6 LISTEN task and lifecycle.** `PgListener::connect` uses a dedicated internal pool, so it does not consume request connections. Loop: `recv()` -> `payload().parse::<u32>()` -> `broadcast::send`; on error log and sleep 1s. Stop via `CancellationToken`/`select!`, join on `close`. Start: pool, hub (no connection until first subscriber), bind HTTP. Shutdown: hub join, stop accepting/drain HTTP, `pool.close()`; current order is hub, server, pool (retired Node server composition module, lines 43-70).

## 6. SQL that depends on Node/pg behavior

| SQL/behavior | Node+pg | Rust requirement |
|---|---|---|
| `bigint` (`issue_events.id`, passkey `counter`) | strings; code uses `Number`/`parseInt` | `i64`; JSON number |
| `timestamptz` | `Date`; `toISOString()` ms | `DateTime<Utc>`, exactly 3 fractional digits |
| `date` | code selects `::text` to avoid Date (`repositories/projects.ts:11-13`) | `NaiveDate` or keep `::text`; no time |
| `text[]`, `bytea` | JS array, `Buffer` | `Vec<String>`, `Vec<u8>`; preserve order/bytes |
| `any($1::int[])`, `unnest($2::text[])` | array parameters | `&[i32]`/`&[String]`; empty arrays work |
| Multi-statement migration | `client.query(sql)` uses simple protocol | `raw_sql`/simple query, never prepared |
| `insert ... on conflict ... returning` | zero or more rows | `fetch_all`/`fetch_optional`, not affected-row counts |
| `pg_advisory_xact_lock(727275, hashtext($1))` | hash server-side; int4 overload | literal as `i32`, name as text |
| `set_config(...,true)` / `now()` | transaction-local GUC; transaction start time | same connection/transaction; no client clock |
| `pg_notify` payload | text | `parse`, ignore invalid |
| error `code`/`constraint` | `.code`, `.constraint` | `DatabaseError::code()`/`.constraint()` (constraint only on integrity errors) |
| `char_length(btrim(...))` vs JS `.length` | UTF-16 units vs characters | Rust `.chars().count()` matches SQL; pre-existing astral-character divergence |
| `count(*)::int` / `hashtext` | int4 -> number; PG-internal hash | `i32`; hash only affects lock contention |

## 7. Parity plan

**7.1 Harness.** Create two databases from the same migrated template (reference TS, candidate Rust). Run each scenario in one transaction per database so `now()` is constant, then compare canonical JSON table contents (ordered by PK, excluding `schema_migrations.applied_at`), per-table `md5(string_agg(row_to_json(t)::text, E'\n' ORDER BY ...))`, every returned record field by field, and error type/SQLSTATE/constraint/service code/message. Roll back or drop both; never touch `curved` or `curved_test`. For multi-transaction concurrency compare non-timestamp columns plus monotonic order.

**7.2 Scenarios.** Project CRUD/archive/delete cascade/progress; issue numbering across 9/10 per project (no zero padding); spec + child create/mark/early-Done/reopen; features 1..N concurrent + all legal/illegal moves; labels add/replace/remove/duplicates/cross-project; relations twice/self-edge/cross-project/blocker-not-done; block/unblock ready+claim exclusion; passkey CRUD, `rp_id IS NULL`, other-domain, counter; session expiry and challenge consume twice/expired; raw event UPDATE/DELETE -> 23001; CHECK violations -> 23514 with constraint names.

**7.3 Claim race.** (1) Same agent, two issues in one project, concurrent `claimNext`: exactly one wins, loser gets `agent_busy` naming the held key (advisory lock serializes; partial index backstops). (2) Two agents, one issue: one wins, other `no_ready_issue`, no duplicate claims. (3) Same agent, two projects: both succeed. (4) Repeat 100x with `tokio::join!`; assert active claims per `(agent, project)` <= 1 and no claim without a `claim` event; assert HTTP 409 `agent_busy`, not raw 23505, with the TS message shape.

**7.4 Idempotent relations.** `add` twice -> `true,false`, one row, one event; `remove` twice -> `true,false`, no row, one event; add after remove -> `true`; self-edge -> 23514; cross-project allowed; endpoints resolved before the transaction.

**7.5 Migration/schema/event hub.** Schema identity: TS runner on A, Rust on B, `pg_dump --schema-only`, diff after normalizing owners/comments. Ledger: same versions; second Rust run prints `already up to date`, returns `[]`. Concurrent runners: union = file list, ledger count = file count. Failure resume with a scratch failing file (never `migrations/`). Event hub: port all four `test/event-hub.test.ts` cases (shared client, non-numeric ignored, listener isolation, idempotent close with backend gone via `pg_stat_activity`). Feature notification: port `test/feature-persistence.test.ts:235-257`.

**7.6 Exit criteria.** [ ] Every table/index/constraint matches chapter 1. [ ] Every 3.2 method has a Rust trait method and integration test. [ ] Identical rows for every 7.2 scenario. [ ] Claim race and relation suites pass 100/100. [ ] Runner prints `already up to date\n` or the comma-joined versions and matches the ledger/lock/resume behavior. [ ] Every query uses runtime `query_as`/`query`; no `query!` macros, `.sqlx/` cache, or `SQLX_OFFLINE` build. [ ] Hub passes four tests and adds no pool connections. [ ] Error parity: duplicate, agent busy, append-only, CHECK, FK, not found.

## 8. Open questions and risks

| Item | Risk | Recommendation |
|---|---|---|
| sqlx version | 0.8.6 mature vs 0.9.1 young, core-type changes | Start 0.8.6; revisit after parity |
| Transaction closure | HRTB async closures awkward; boxed futures add noise | Accept one box per business transaction |
| Timeline index | Missing `(issue_id, id)` may hurt first | Additive migration only after measurement |
| No pagination | Every list unbounded | Record as scaling risk; decide with HTTP/MCP docs |
| Pool timeouts | `pg` waits forever; sqlx defaults 30s | Pin explicit values, document divergence |
| Passkey/session atomicity | Consume and insert on separate connections | Preserve for parity; changing is a product decision |
| `char_length` vs JS length | Astral chars pass JS but fail DB | Match SQL with `.chars().count()` |
| Cutover ownership | Two runners must share ledger and lock | Ship Rust runner before backend; never two schemes |
| Hub backpressure | `broadcast` drops for laggards | Log debug; clients refetch on next frame |
| sqlx decode strictness | Rejects NULL into non-optional fields | Every nullable column is `Option<T>` |
