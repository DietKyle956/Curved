# 04. Domain and Application Rewrite Plan

Planning artifact; no implementation. Evidence is `path:line` in the current
TypeScript tree. `[DESIGN]` marks a Rust choice, `[INFERENCE]` a conclusion from
observed behavior. Schema and JSON payloads are frozen, so every value, wire
string, ordering, and message below is a compatibility requirement. Scope:
`src/domain/` (11 files), `src/application/` (14 files), the rule tests, and the
SQL/Web mirrors allowed by `ARCH.md:125-212`.

## 1. Domain rule inventory

### 1.1 Enumerations, defaults, predicates

All values are exported once from `src/domain/status.ts` (`STATUSES`,
`PROJECT_STATUSES`, `PRIORITIES`, `EVENT_KINDS`, `ACTOR_TYPES`, `isStatus`,
`isProjectStatus`, `isPriority`, `isActorType`, and the defaults); no adapter may
restate them.

| Rule | Owner and exact values | Allowed mirror |
|---|---|---|
| Issue status | `status.ts:6-7,44`: `backlog`, `todo`, `in_progress`, `in_review`, `done`; default `backlog` `:40` | CHECK `issues_status_valid`, `issue_events_*_status_valid` |
| Project status | `status.ts:9-15,48`: `backlog`, `planned`, `in_progress`, `paused`, `completed`, `canceled`; default `planned` `:41` | CHECK `projects_status_valid` |
| Priority | `status.ts:19-20,52`: `1..4`, default `3` `:42`; project may be null | CHECK `issues_priority_valid`, `projects_priority_valid` |
| Event kind | `status.ts:22-35`: `created`, `status`, `comment`, `claim`, `release`, `review_submitted`, `blocked`, `unblocked`, `labels`, `relation`, `spec` | CHECK `issue_events_kind_valid` (`0011`) |
| Actor type | `status.ts:37-38,56`: `agent`, `human`, `git`, `system` | CHECK `issue_events_actor_valid` |
| Feature status | `features.ts:5-9`: `planned`, `in_progress`, `done`; starts `planned` | CHECK `project_features_status_valid` |
| Error code | `errors.ts:1-11`: `validation`, `not_found`, `illegal_transition`, `forbidden_transition`, `agent_busy`, `no_ready_issue`, `duplicate`, `not_authenticated`, `webhook_not_configured` | None; HTTP mapping is adapter-only |

`ServiceError` is a code plus a message (`errors.ts:19-26`); messages are API,
pinned by tests (`test/feature-domain.test.ts:83-101`,
`test/feature-use-cases.test.ts:151-176`).

### 1.2 Transition graph and error precedence

Owner `transition.ts:8-15`; `LEGAL_EDGES` derived at `:19-22`; no mirror
(`ARCH.md:131`). Edges: `backlog->[todo]`, `todo->[backlog,in_progress]`,
`in_progress->[todo,in_review]`, `in_review->[done,in_progress]`,
`done->[todo]`.

`isLegalTransition` (`:35-40`) runs first and raises `illegal_transition`;
authority runs second and raises `forbidden_transition` (`issues.ts:176-210`).
Precedence is observable: a busy agent gets the edge/authority error before
`agent_busy` (`test/agents.test.ts:672-740`).

### 1.3 Spec graph and guards

Owner `spec.ts`; no mirror (`ARCH.md:132`). Spec edges: `backlog: []`,
`todo: [in_progress]`, `in_progress: [todo, done]`, `in_review: []`,
`done: [todo]`.

- Specs start in `todo`; explicit non-`todo` is `validation` (`issues.ts:46-62`,
  `test/specs.test.ts:69-116`). Only humans create, mark, unmark, move, or claim
  one: agent/git/system get `forbidden_transition` (`issues.ts:47-52,417-421`);
  every spec edge is human-only (`actors.ts:39-45`).
- `unfinishedChildren` returns direct children not `done` (`spec.ts:17-23`); a
  spec cannot enter `done` while any exist (`issues.ts:448-458`), code
  `illegal_transition`, naming keys.
- `isSealedSpec` is `is_spec && status == done` (`spec.ts:26-30`). Adding a child
  to a sealed spec is `validation` (`issues.ts:96-104`); reopening a child
  (`done->todo`) of a sealed parent is `illegal_transition`
  (`issues.ts:459-472`). Parent locks precede child locks (`issues.ts:400-410,
  430-436`).
- Marking: humans only; rejected from `in_review`; backlog normalizes to `todo`
  using the **pre-mark** non-spec graph, appending `spec` then `status`
  (`issues.ts:288-315`, `test/specs.test.ts:156-248`). Unmarking keeps status
  and appends `spec` body `unmarked`. Specs are absent from ready and project
  progress (`test/specs.test.ts:468-503`).

### 1.4 Actor matrix, move authority, relation authority

Owner `ACTOR_TRANSITIONS`, `SPEC_ACTOR_TRANSITIONS`, `actorMayTransition`
(`actors.ts:19-56`); `mayMove` (`move-policy.ts:8-36`); `mayChangeRelations`
(`actors.ts:60-66`).

| Actor | Regular edges | Spec edges |
|---|---|---|
| `human` | all 8 legal edges | all 4 legal spec edges |
| `agent` | `todo->in_progress`, `in_progress->in_review`, `in_progress->todo` | none |
| `git` | `in_progress->in_review`, `in_review->done` | none |
| `system` | none | none |

`mayMove` adds claim ownership for agents: the claim edge needs an agent
identity and `claimed_by == null`; other agent edges need `claimed_by == agent`.
Humans pass authority for every legal edge; system never passes.
`mayChangeRelations` allows human and agent only (`actors.ts:60-66`).

Context resolution `resolveContext` and `validateActor`
(`actors.ts:105-141`): actor defaults to `human`; the agent identity is
trimmed, non-empty, valid only with `actor == "agent"`.
`allowedTransitions` and `TransitionContext` live in `actors.ts:68-103` and
drive the read model. Exact errors: `agent identity must not be empty`; `agent
identity "x" requires actor "agent", got "y"`; `actor type "x" must be one of:
agent, human, git, system`; all `validation`.

### 1.5 Claim policy and fence

Domain rule `claim.ts:13-24`; storage backstop is partial unique index
`issues_one_active_claim_per_agent_project` on `(claimed_by, project_id)` where
`status in ('in_progress','in_review') and claimed_by is not null`
(`migrations/0013_claim_per_project.sql:8-9`).

| Move target | Actor | Resulting `claimed_by` |
|---|---|---|
| `todo` or `backlog` | any | `null` |
| `in_progress` | `agent` | the agent |
| any other target | any | unchanged |

Layers: `nextClaimedBy`; use-case pre-check with `findActiveClaims`;
`pg_advisory_xact_lock(727275, hashtext(name))` per agent
(`src/adapters/postgres/repositories/agents.ts:66-72`); candidate selection with
`for update of i skip locked`; partial unique index; adapter translation of the
constraint to `ActiveClaimConflict` (`repositories/issues.ts:192-205`); use-case
mapping to `agent_busy` (`issues.ts:484-507`, `queue.ts:160-187`).
`issues.claimed_by` is also an FK to `agents(name)` (`0003_agents.sql:41-42`);
the use case checks agent existence before writing.

### 1.6 Feature graph

Owner `FEATURE_TRANSITIONS`, `isLegalFeatureTransition`,
`allowedFeatureTransitions` (`features.ts:12-29`); only mirror is CHECK
`project_features_status_valid` (`ARCH.md:133`). Edges:
`planned->[in_progress]`, `in_progress->[planned,done]`, `done->[in_progress]`.
Humans and agents create; only humans move (`src/application/features.ts:57-84,
109-140`). No feature event exists; notify triggers announce changes (`0012`).
Numbers are `max(number)+1` after locking the project row.

### 1.7 Keys

Owner `parseIssueKey`, `issueKeyFromText`, `branchNameForIssue` and the three
regex constants (`keys.ts`); adapters must import these, never restate
(`ARCH.md:150,186-192`).

| Rule | Exact behavior |
|---|---|
| Project key | `/^[A-Z][A-Z0-9]{1,9}$/`, 2 to 10 chars (`:3`) |
| Issue key | `/^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$/`, number >= 1 (`:4,9-26`) |
| Canonical issue key | unpadded: `TAC-014` -> `TAC-14` (`:22-26`) |
| Key in text | first bounded `[A-Za-z][A-Za-z0-9]{1,9}-[0-9]{1,6}`; project uppercased; number >= 1 (`:5-6,36-51`) |
| Branch | `<canonical-key>-<slug>`: lowercase, non-alnum to `-`, strip leading dashes, cut to 60 chars, strip trailing dashes; empty slug returns the key (`:54-62`). A 60-char slug ending in `-` yields 59 chars |

Messages embed regex source: `issue key "x" must match
^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$`; `project key "x" must match
^[A-Z][A-Z0-9]{1,9}$`.

### 1.8 Validation bounds

Owner `validation.ts`: `validateProjectKey`, `validateTitle`,
`validatePriority`, `validateStatus`, the project/agent/label/block/comment/
review/passkey/feature validators, and the constants at `:14-21,251-252`.
Adapters may pre-filter shape; the domain is authoritative.

| Field | Rule |
|---|---|
| Issue title; priority; status | trim 1..500; integer 1..4; enum |
| Project key; name; summary; description | key pattern, no trim; name trim 1..200; summary trim <=255; description verbatim <=20000; empty allowed except key/name |
| Project status; priority; dates | six-value enum; null or 1..4; `YYYY-MM-DD` real calendar (`2026-02-31` rejected) |
| Agent name; passkey nickname | trim 1..100; trim 1..60 |
| Labels | trim 1..50, non-empty, dedupe, sort ascending |
| Blocked reason; comment; review summary | trim 1..2000; trim non-empty (no max); trim non-empty (no max) |
| Feature title; description; number | trim 1..200; verbatim <=20000; positive safe integer |

Issue description, comment body, and review summary have no length cap in the
domain; do not add one without a product decision.

These domain bounds count UTF-16 code units (JS `.length`): use
`encode_utf16().count()` in Rust. Schema validation is a different metric: MCP
JSON-schema checks count Unicode code points (zod semantics,
`chars().count()`), so a 300-code-point title passes `maxLength: 500` at the
schema layer and then fails the 500 domain bound (600 UTF-16 units). Keep both
layers and their units distinct.

### 1.9 Errors, shared types, read model

`ServiceError` and `ERROR_CODES` are the only domain failure surface
(`errors.ts:1-26`); `ActiveClaimConflict` is port-level (`ports.ts:320-326`).
Shared types (`types.ts:10-141`): `Issue`, `IssueRef`, `Project`,
`ProjectProgress`, `ProjectWithProgress`, `Feature`, `Agent`, `CreatedAgent`,
`PasskeySummary`, `IssueEvent`, `IssueRelations`, `IssueMeta`, `emptyProgress`,
`emptyMeta`. `Issue.allowedTransitions` is derived, never stored
(`ARCH.md:144`); `emptyMeta` returns fresh arrays (`types.ts:135-141`).

Read model `issue-read-model.ts`: `toIssue` maps `IssueRecord` + context + meta
and computes `allowedTransitions` (`:8-39`); `hydrateIssue` re-reads and loads
meta, raising internal `issue <id> could not be read back` if absent (`:42-53`).
The SPA renders `allowedTransitions` and never recomputes it (`ARCH.md:143`).

### 1.10 SQL-enforced rules: keep both layers

| Rule | SQL object / migration | Rust must still enforce |
|---|---|---|
| Enum values | CHECKs in `0001`, `0002`, `0007`, `0011`, `0012` | Serde enums; validation before SQL |
| Key formats | `projects_key_format`, `issues_key_format` | `ProjectKey`/`IssueKey` constructors |
| Claim fence | partial unique index `0013` | Pre-check, advisory lock, `ActiveClaimConflict` |
| Claimed agent exists | FK `issues_claimed_by_fkey` (`0003:41`) | `ensureAgentExists` before claim writes |
| Append-only history | trigger + purge flag (`0010`) | No UPDATE/DELETE; project delete only |
| Issue numbering | counter CTE, `unique(project_id,number)` | Keep CTE atomic |
| Feature numbering | project row lock, `unique(project_id,number)` | Same two-statement order |
| Self-edges | `issues_parent_not_self`, `issue_relations_not_self` | Explicit validation plus CHECK |
| Project delete cascade | FKs in `0010` | One `delete from projects`; no child deletes |
| Labels | `unique(project_id,name)`, trim/length CHECK | `normalizeLabels`; upsert per project |
| Event body non-empty | CHECK `issue_events_body_length` | Null or trimmed non-empty |
| Realtime | `pg_notify('issues_changed', project_id)` triggers | Leave triggers; hub reads them |
| Passkey/session fields | CHECKs in `0006`, `0008` | Nickname bound; expiry > now |

`[DESIGN]` Rust validates first; constraints are a backstop. An unpredicted
constraint violation becomes an internal error, not a new user-facing code.

## 2. Application use-case inventory

### 2.1 Ports

`ports.ts`; `Ports` adds `transaction(fn)`; `TransactionPorts` has no
`transaction`, so nesting cannot type-check (`:328-349`).

| Port | Methods |
|---|---|
| `ProjectRepository` | `create`, `list`, `findByKey`, `findWithProgressByKey`, `update`, `delete` (`:47-59`) |
| `IssueRepository` | `create`, `findById`, `findByKey`, `listChildren`, `lockByKey`, `list`, `updateFields`, `updateSpec`, `updateStatus`, `block`, `unblock`, `lockClaimCandidate`, `findActiveClaims`, `listReady` (`:135-182`) |
| `IssueEventRepository`; `IssueMetaRepository` | `append`, `list`; `loadForIds` (`:184-199`) |
| `FeatureRepository` | `create`, `list`, `lockByNumber`, `updateStatus` (`:99-123`) |
| `AgentRepository` | `create`, `findByTokenHash`, `findByName`, `acquireClaimLock` (`:201-208`) |
| `LabelRepository`; `RelationRepository` | `replace`; `add`, `remove` (`:210-221`) |
| `TokenCodec` | `mint`, `hash`, `mintNonce` (`:223-229`) |
| `AuthSessionRepository`; `WebAuthnChallengeRepository` | create/find/delete/deleteExpired; create/consume/deleteExpired (`:242-269`) |
| `PasskeyRepository` | create/list/count/listForRpId/countForRpId/findById/updateCounter/delete (`:282-307`) |
| `EventHub` | subscribe/stats/close; not part of `Ports` (`:309-318`) |

### 2.2 Use cases

`Tx` = `explicit` opens `ports.transaction`; `none` = one repository call or
caller-owned ports.

| Module / function | Inputs | Ports | Tx | Sequence, events, errors |
|---|---|---|---|---|
| `projects.createProject:32` | key,name,summary?,description?,status?,priority?,dates? | projects.create | none | Validate key,name,summary,description,status(default planned),priority,dates; no actor; empty progress. `validation`; adapter `duplicate` on key. |
| `projects.listProjects:68` | includeArchived? | projects.list | none | Key order; archived excluded unless requested. |
| `projects.getProject:78` | key | findWithProgressByKey | none | No key validation; unknown -> `not_found`. |
| `projects.updateProject:108` | key + fields, actor?, agent? | projects.update | explicit | Resolve; human only. Require >=1 field. Validate supplied; null clears priority/date. Unknown -> `not_found`. No event. |
| `projects.deleteProject:197` | key,confirmKey,actor?,agent? | projects.delete | explicit | Resolve; human only. `confirmKey !== key` raw -> `validation`. Repo sets transaction-local purge flag, deletes; unknown -> `not_found`. Cascade removes issues, events, labels, links, relations, features. |
| `issues.createIssue:39` | project,title,description?,priority?,status?,parent?,spec?,actor? | projects.findByKey, issues.findByKey/lockByKey/create, events.append | explicit | Validate. Regular defaults backlog; spec must be human and start todo. In tx: resolve parent, same project, lock parent, reject sealed; create allocates; append `created` (null->status, body null). `not_found` for project/parent. |
| `issues.listIssues:133` | filter {project?,status?}, context? | issues.list, meta.loadForIds, projects.findByKey | none | Resolve; validate filters. Empty result + project filter checks project existence -> `not_found`. One row query + two meta statements. |
| `issues.updateIssue:256` | key,title?,description?,priority?,spec?,actor?,agent? | issues.lockByKey/updateSpec/updateFields, events.append | explicit | Human only; >=1 field. In tx: lock; marking from `in_review` -> `validation`; append `spec` (`marked as spec`); backlog normalizes with pre-mark graph + `status`; unmark appends `spec` (`unmarked`). Field edits append nothing. |
| `issues.getIssue:343` | key, context? | issues.findByKey, meta.loadForIds | none | Parse/canonicalize; read model; unknown -> `not_found`. |
| `issues.getIssueTimeline:365` | key, context? | above + events.list + listChildren | none | Issue, events ascending by id, children ascending by number. |
| `issues.moveIssue:384` | key,to,actor?,agent?,body? | agents.findByName/acquireClaimLock, issues.findByKey/findById/lockByKey/findActiveClaims/listChildren/updateStatus, events.append, meta | explicit | Parse/validate. Agent actor needs identity + registered agent. In tx: advisory lock if claiming; pre-read parent if to todo; lock issue; spec+non-human -> `forbidden_transition`; edge (`illegal_transition`) then authority (`forbidden_transition`); agent claim pre-check -> `agent_busy`; spec done guard; sealed-parent reopen guard; write status+claim and `status`; hydrate. Late `ActiveClaimConflict` re-read outside tx, scoped to project; unknown scope -> internal. |
| `features.createFeature:57` | project,title,description?,actor?,agent? | features.create | explicit | Validate; human or agent only. Repo locks project, inserts `max+1`, `planned`; unknown -> `not_found`. No event. |
| `features.listFeatures:89` | project,status? | projects.findByKey, features.list | none | Validate; project must exist; number order; maps allowed transitions. |
| `features.moveFeature:109` | project,number,status,actor?,agent? | features.lockByNumber/updateStatus | explicit | Validate; human only. In tx: lock, edge (`illegal_transition`), update. Unknown -> `not_found`. No event. |
| `agents.createAgent:10` | name | tokens.mint/hash, agents.create | none | Trim/validate 1..100; mint, store hash; duplicate -> `duplicate`; token returned once. |
| `agents.authenticateAgent:27` | token | tokens.hash, agents.findByTokenHash | none | Trim; blank and unknown both `not_authenticated` `agent token is not valid`. |
| `agents.ensureAgentExists:43` | name | agents.findByName | none | Trim; unknown -> `not_found` `agent "x" not found`. |
| `queue.listReady:75` | project?,context? | projects.findByKey, issues.listReady/findActiveClaims, meta | none | Resolve; project validated and must exist. Returns ready + agent's active keys in scope. |
| `queue.claimNext:104` | project?,agent | agents.ensure, issues.findActiveClaims/lockClaimCandidate/listReady/updateStatus, events.append, meta | explicit | Agent exists; project validated/exists. Project filter + held claim -> `agent_busy` before tx. In tx: advisory lock, candidate with project skip-lock; none -> `no_ready_issue` or `agent_busy`; write in_progress+claim, append `claim`, hydrate. Conflict -> `agent_busy`. |
| `queue.submitForReview:191` | key,agent,summary | agents.ensure, issues.lockByKey/updateStatus, events.append, meta | explicit | Agent exists; summary non-empty. Lock; owner check (unclaimed fails) -> `forbidden_transition`; not in_progress -> `illegal_transition`; write in_review keeping claim; `review_submitted` body=summary. |
| `queue.releaseClaim:240` | key,agent | same | explicit | Same checks; write todo+null claim; `release`. |
| `blocking.blockIssue:27` | key,agent,reason | agents.ensure, issues.lockByKey/block, events.append, meta | explicit | Reason 1..2000; agent non-empty + registered. Lock; owner check; in_progress check; one statement sets todo, clears claim, reason; `blocked` (in_progress->todo, body=reason). |
| `blocking.unblockIssue:78` | key,actor?,agent? | issues.lockByKey/unblock, events.append, meta | explicit | Parse; resolve; human only. Lock; not blocked -> `validation`; clear reason only; `unblocked` (null/null). |
| `comments.commentOnIssue:16` | key,body,actor?,agent? | agents.ensure, issues.findByKey + meta, events.append | explicit (single append) | Body non-empty; resolve; agent identity required + exists. Read issue; agent may not comment when another owns it; unclaimed allowed. Append `comment`; no status/claim change. |
| `labels.setIssueLabels:21` | key,labels[],actor?,agent? | issues.findByKey, labels.replace, events.append, meta | explicit | Resolve; human only; parse; normalize. In tx: find, replace, append one `labels` body `{"labels":[...]}`. Unknown -> `not_found`. |
| `relations.addRelation:23` | blocked,blocking,actor?,agent? | issues.findByKey, relations.add, events.append, meta | explicit | Resolve; human/agent only; agent identity required. Parse both; self -> `validation`; both exist (any project). In tx: idempotent insert; event only if inserted, body `{blocking,blocked}` + `agent` when agent. |
| `relations.removeRelation:97` | same | issues.findByKey, relations.remove, events.append, meta | explicit | Same gates; idempotent delete; event only if removed, body adds `removed:true`. |
| `github.applyPullRequestEvent:38` | event,payload | issues.findByKey, then moveIssue | via move | Ignore non-PR/non-object; opened/reopened non-draft + ready_for_review -> in_review; closed+merged -> done. Key from head.ref then title; skip specs; move as `git`, summary `pull request #N <action>`; swallow `not_found`/`illegal_transition`/`forbidden_transition` as null. No delivery-id dedupe state. |
| `sessions.createSession:16` | method,credentialId | tokens.mintNonce/hash, sessions.deleteExpired/create | none (2 statements) | Expiry now+2,592,000s; delete expired then insert hash; returns nonce+expiry. |
| `sessions.deleteSession:37` | cookieValue? | sessions.deleteByTokenHash | none | Undefined cookie no-op; else delete by hash. |
| `passkeys.passkeysAvailable:54` | rpID | countForRpId, count | none | `available = usable > 0`; `otherDomain = total - usable`. |
| `passkeys.listPasskeys:63` | rpID | passkeys.list | none | Strip verification material; `usable = rpId == rpID`. |
| `passkeys.startPasskeyRegistration:114` | config | challenges.deleteExpired/create, passkeys.list, tokens.mintNonce | none | Exclude only same-rpID credentials; resident+UV required; TTL 5 min. |
| `passkeys.finishPasskeyRegistration:146` | config,challengeId,nickname,response | challenges.consume, passkeys.create | none | Consume registration challenge (missing/expired -> `validation`); nickname; UV verification; create with rpId; duplicate -> `duplicate`. |
| `passkeys.startPasskeyLogin:182` | config | challenges.deleteExpired/create, passkeys.listForRpId | none | None for domain -> `validation` `no passkey is registered for this domain`; store authentication challenge. |
| `passkeys.finishPasskeyLogin:213` | config,challengeId,response | challenges.consume, passkeys.findById/updateCounter, sessions.* | none | Consume (failure -> `not_authenticated`); unknown id/other rpId/failed verification -> `not_authenticated`; update counter+lastUsed; passkey session. |
| `passkeys.deletePasskey:249` | id | passkeys.delete | none | Missing -> `not_found` `passkey not found`. |

Exported non-use-case helpers: `issue-read-model.toIssue`/`hydrateIssue` (§1.9);
`queue.busyMessage` (exact `agent_busy` text) and `activeClaimKeys` (claim-key
filter preserving order); `passkeys.toPasskeySummary` (strips public key and
counter); `sessions.SESSION_MAX_AGE_SECONDS` (2,592,000); passkey constants
`PASSKEY_RP_NAME` (`Curved`), `PASSKEY_USER_NAME` (`curved`),
`PASSKEY_USER_DISPLAY_NAME` (`Curved human`), `PASSKEY_CHALLENGE_TTL_MS`
(300,000).

### 2.3 Canonical sequences and idempotency

For the use cases marked `explicit` in 2.2: parse keys, validate fields,
resolve actor/agent, and look up referenced rows before the transaction; then
one flat transaction locks, re-checks on the locked row, writes, appends its
event, re-reads through the read model, and commits (`ARCH.md:376-415`). Lock
order is parent before child; a claim takes the per-agent advisory lock before
any row lock. The `none` rows stay non-transactional: reads, project/agent
creation, agent authentication, session create/delete, and both passkey
ceremonies (`projects.ts:32-58`, `agents.ts:10-41`, `sessions.ts:16-45`,
`passkeys.ts:114-213`). The advisory lock is taken only on claim paths
(`queue.ts:124`, `issues.ts:412-413` -> `repositories/agents.ts:68-73`), and
passkey challenge consumption is one atomic statement. Do not generalize this
into a universal order-lock-validate-write sequence.

| Operation | Repeat behavior |
|---|---|
| Create project/agent | unique violation -> `duplicate` |
| Add/remove relation | insert/delete returning; no second event when unchanged |
| Webhook replay | same-status move is illegal, swallowed to `null` |
| Release/submit second time | not owner `forbidden_transition` / wrong status `illegal_transition` |
| Claim twice | `agent_busy`, one `claim` event |
| Set same labels | replacement still appends a new `labels` event |
| Comment | always appends |
| Delete missing session cookie / passkey | no-op / `not_found` |
| Reused challenge | atomic consume returns null -> `validation`/`not_authenticated` |

Webhook replay has no delivery-id dedupe: the handler keeps no
`X-GitHub-Delivery` state. Repetition is suppressed only because the second
move fails the illegal-transition check and `applyPullRequestEvent` swallows
`not_found`/`illegal_transition`/`forbidden_transition` to `null`
(`src/application/github.ts:34-36,96-108`). Do not add dedupe state.

## 3. Rust domain design

`[DESIGN]` Crate `curved-domain`, no async/database; deps `serde`, `thiserror`,
`regex`, a time type. Modules: `status`, `transition`, `spec`, `actors`,
`move_policy`, `claim`, `features`, `keys`, `validation`, `errors`, `types`.

Use explicit serde renames for exported enums; do not rely on `rename_all`
alone. Illustrative:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Status {
    #[serde(rename = "backlog")] Backlog,
    #[serde(rename = "todo")] Todo,
    #[serde(rename = "in_progress")] InProgress,
    #[serde(rename = "in_review")] InReview,
    #[serde(rename = "done")] Done,
}
```

Same for `ProjectStatus`, `FeatureStatus`, `ActorType`, `EventKind`, `ErrorCode`.
`Priority` is a validated newtype over `u8`, serialized as a number. Records use
`#[serde(rename_all = "camelCase")]`; `relations.blockedBy` and
`progress.byStatus` keep their names. Newtypes:

```rust
pub struct ProjectKey(String);                          // ^[A-Z][A-Z0-9]{1,9}$
pub struct IssueKey { project: ProjectKey, number: u32 } // number >= 1
pub struct AgentName(String);                           // trimmed, 1..100
```

Constructors return `Result<Self, ServiceError>` with existing messages and
canonical display. Helpers: `parse_project_key`, `parse_issue_key`,
`issue_key_from_text`, `branch_name_for_issue`. Keep regex strings as constants
so messages contain the exact source; `issue_key_from_text` reproduces the first
bounded match, uppercases the project, rejects number 0.

```rust
pub struct ServiceError { pub code: ErrorCode, pub message: String }
pub enum AppError { Service(ServiceError), Internal(anyhow::Error) }
pub struct ResolvedContext { pub actor: ActorType, pub agent: Option<AgentName> }
pub fn resolve_context(actor: Option<&str>, agent: Option<&str>)
    -> Result<ResolvedContext, ServiceError>;
```

`resolve_context` defaults to `human`, trims the agent, rejects empty and
non-agent identities. Keep `validate_actor` separate for adapters.

Store both graphs once as ordered slices; iteration order is the API order of
`allowedTransitions`:

```rust
pub const TRANSITIONS: &[(Status, &[Status])] = &[/* 5 rows, order in 1.2 */];
pub const SPEC_TRANSITIONS: &[(Status, &[Status])] = &[/* 5 rows in 1.3 */];
```

Derive `legal_edges`/`spec_legal_edges` from those slices, never from a
hand-written list. Implement one claim-aware predicate and filter with it:

```rust
fn may_take(actor, agent: Option<&AgentName>, from, to,
            claimed_by: Option<&AgentName>, is_spec: bool) -> bool;
fn allowed_transitions(from, ctx) -> Vec<Status> =
    successors(from, ctx.is_spec).iter().copied()
        .filter(|to| may_take(ctx.actor, ctx.agent, from, *to,
                              ctx.claimed_by, ctx.is_spec))
        .collect();
```

`may_take`: any non-human false on a spec; human true; agent uses
`todo->in_progress` only when `agent.is_some() && claimed_by.is_none()`,
otherwise requires `claimed_by == agent` plus one of three agent edges; git uses
its two edges; system false. `assert_transition(locked, from, to, actor, agent,
claimed_by, is_spec) -> Result<(), ServiceError>` checks legality first
(`illegal_transition`) and `may_take` second (`forbidden_transition`), never
reversed. This equals the TS split among `isLegalTransition`, `mayMove`, and
`allowedTransitions`; section 5 proves it. Also implement `is_sealed_spec`,
`unfinished_children`, `next_claimed_by`, and the feature graph/accessors.

TS `Date.toISOString()` always has three fractional digits and `Z`; serialize
Rust times with `to_rfc3339_opts(SecondsFormat::Millis, true)` or a custom
serializer. Event bodies are exact strings: relation order
`blocking, blocked, [removed], [agent]`; labels body `{"labels":[...]}` sorted;
bodies are null or trimmed non-empty. Add byte-level serialization tests.

## 4. Rust application design

`[DESIGN]` Crate `curved-app` depends on `curved-domain` and declares ports. Use
cases are free `async fn`s, not trait methods. Mirror the twelve ports as traits
plus `EventHub`; the transaction is a separate type from the aggregate:

```rust
#[async_trait]
pub trait Ports: Send + Sync {
    async fn begin(&self) -> Result<Box<dyn TxPorts>, RepoError>; // write
    fn reader(&self) -> Box<dyn Store>;                           // pool/autocommit
}
pub trait Store:
    ProjectRepository + IssueRepository + IssueEventRepository + FeatureRepository
    + IssueMetaRepository + AgentRepository + LabelRepository + RelationRepository
    + PasskeyRepository + AuthSessionRepository + WebAuthnChallengeRepository
    + Send
{}
#[async_trait]
pub trait TxPorts: Store {
    async fn commit(self: Box<Self>) -> Result<(), RepoError>;
}
```

Repository methods take `&mut self` (an executor is exclusive) and domain types,
never rows. `TokenCodec` and `Clock` are separate injected services. `TxPorts`
has no `begin`, so nesting is unrepresentable, mirroring `ports.ts:328-349`.

Use `async-trait` only at the port boundary: native AFIT is not dyn-compatible,
and the app must accept a boxed database from composition and fakes from tests.
Use cases use native `async fn`. `[INFERENCE]` boxing cost is negligible beside
I/O; `trait-variant` remains an option without call-site changes. WebAuthn is a
`WebAuthnPort` over `webauthn-rs` in infrastructure, preserving the same error
codes (`validation`, `not_authenticated`, `not_found`, `duplicate`) and TTLs.

```rust
pub async fn move_issue(ports: &dyn Ports, input: MoveIssueInput)
    -> Result<Issue, AppError>
{
    let parsed = validate_move_input(&input)?;   // no db
    let mut tx = ports.begin().await?;           // one flat tx
    let locked = tx.lock_issue_by_key(&parsed.key).await?;
    // ...checks and writes on the locked row...
    let issue = hydrate_issue(&mut *tx, locked.id, &ctx).await?;
    tx.commit().await?;
    Ok(issue)
}
```

Reads use `ports.reader()`; a multi-statement read may use a read-only
transaction for a consistent snapshot. On error the transaction rolls back on
drop; commit consumes the box. Claim-conflict recovery runs after the failed
transaction is dropped, through `ports.reader()`. On the claim path, keep the
order: advisory lock, row lock, validation/authority, claim-fence pre-check,
write. Other use cases validate before opening their transaction; there is no
universal order-lock-validate-write sequence.

Error translation:

```rust
pub enum RepoError {
    UniqueViolation { constraint: &'static str },
    ClaimFence,
    ForeignKeyViolation,
    MissingRow(&'static str),
    Db(anyhow::Error),
}
```

- Adapter maps `23505` on project create to `duplicate` `project key "X" already
  exists`; agent create to `duplicate` `agent "X" already exists`; passkey create
  to `duplicate` `this passkey is already registered`.
- Adapter maps constraint `issues_one_active_claim_per_agent_project` to
  `ClaimFence`, never to a `ServiceError`.
- Use case maps `ClaimFence` to `agent_busy` only after re-reading active claims
  filtered to the locked issue's project; unknown project or no remaining claim
  -> `Internal` (TS rethrows the port error, HTTP 500).
- All other repo failures become `Internal`. No constraint name or pg type
  outside the Postgres adapter (`ARCH.md:470-479`). Keep every code and message;
  adapters do not re-translate.

## 5. State-machine test plan

Domain suites run pure; use-case and SQL suites run against a throwaway
Postgres, as today (`test/helpers/db.ts`).

| Suite | Assertions | Mutation it catches |
|---|---|---|
| Exact graphs | Both graphs equal 1.2/1.3; all 25 pairs checked | Edge dropped or added |
| Actor matrix | Every actor x edge (regular and spec) matches 1.4; every matrix edge is legal | Dropped/extended restriction; stray edge |
| Derivation equivalence | For every status, actor, agent in {none,A,B}, claimed_by in {none,A,B}, is_spec: `allowed_transitions` equals filtering the graph with `may_take`; each returned edge is accepted, each legal non-returned edge is `forbidden` | `allowed_transitions` drifting from move authority (`ARCH.md:143`) |
| Error precedence | todo->done human `illegal`; in_review->done agent owner `forbidden`; system on legal edge `forbidden`; spec by agent/git `forbidden` | Collapsing illegal/forbidden or reordering checks |
| Claim column | Target x actor table in 1.5, including human in_progress null and done->todo clear | Wrong `nextClaimedBy` |
| Claim fence | Second same-project claim `agent_busy`; other project succeeds; release/review/done/block frees; raw SQL returns 23505 on the named index; two agents race -> one `claim`; same agent same project -> one success + `agent_busy`; same agent two projects -> both succeed | Dropping index, pre-check, advisory lock, or `skip locked` |
| Claim edge | Agent claims only unclaimed todo; cannot touch another's claim; cannot move unclaimed in_progress; cannot move own in_review to done | Widened agent matrix or missing ownership |
| Spec guards | Non-todo/non-human create; mark from in_review; backlog normalization order and pre-mark graph; unmark; done with unfinished child (names keys); sealed spec rejects child; sealed parent rejects reopen; nested spec; absent from ready/progress; event bodies | Any guard removal; wrong graph for normalization |
| Move atomicity | Rejected move leaves status, claim, event count unchanged; concurrent moves one success one `illegal_transition`, one `status`; thrown tx rolls back | Missing check-before-write or rollback |
| Ready gating | Todo only; not spec; not blocked; no unfinished blocker (cross-project); non-archived; priority/number/key order; project filter; skip-locked candidate | Dropped predicate in `listReady`/`lockClaimCandidate` |
| Append-only | UPDATE/DELETE -> 23001; only project delete succeeds; no app update path | Soft delete or missing trigger |
| Webhook | Each action mapping; draft/unmerged/spec -> null; replay -> null via illegal-transition swallow; no delivery-id dedupe state; key from head then title; `git` actor | Wrong action map, thrown replay, or accidental dedupe |
| Validation parity | Bound and bound+1; astral-char bound (code points at schema, UTF-16 units in domain); branch-slug 60-char boundary (59 after trailing dash cut); padded/lowercase keys; label dedupe/sort; real dates; priorities; exact messages | Changed bound, trim, unit, or message |
| Read model | allowedTransitions matches move authority; sorted labels/relations; millisecond timestamps; list = 1 row + 2 meta statements | Recompute/stale field or N+1 loads |
| Error translation | Unique -> `duplicate`; fence -> `agent_busy`; missing rows -> `not_found`; unexpected -> `internal` | SQLSTATE/constraint leaking to clients |

## 6. Open questions and risks

1. **Message parity.** Keep validation messages (regex source, status lists,
   quoted identifiers) in one `messages` module or pin them with snapshots.
2. **WebAuthn drift.** `webauthn-rs` output/counter semantics differ from
   `@simplewebauthn/server`; verify challenge one-time use, UV, and failure codes
   with real browser ceremonies before cutover.
3. **Read consistency.** Some list paths read outside a transaction. A read-only
   transaction changes no output but alters snapshot/latency; decide before the
   first endpoint cutover.
4. **Delete escape hatch.** The append-only trigger trusts the transaction-local
   `curved.purge_issue_history` setting; expose exactly one delete function.
5. **No feature event.** Features are announced only by `pg_notify`; do not add
   an application event to compensate.
6. **`createIssue` actor.** It accepts `actor: "agent"` without an agent identity
   or claim. Preserve; do not add a requirement during the rewrite.
