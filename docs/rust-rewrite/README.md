# Rust rewrite planning

Purpose: plan the replacement of Curved's TypeScript CLI and backend with a Rust binary while the Postgres schema, the React SPA, and every public contract stay fixed. These documents are the decision record and lookup tables; the Rust workspace scaffold now exists, but the TypeScript CLI and server remain the running product.

Status: core ported. The domain, application ports and use cases, Postgres repositories and transaction store, crypto helpers, LISTEN hub, and the embedded migration runner behind `curved migrate` are implemented in the Rust workspace; the CLI, HTTP server, and MCP server remain Node until their cutover slices. The agreed decision record and delivery plan is [`SPEC.md`](SPEC.md). Read it first. The numbered annexes are the detailed evidence and lookup tables behind it, in the order they are listed below. Where an annex conflict is resolved, the spec states the decision and records the contradiction in its Further Notes.

| Document | Contents |
|---|---|
| [`SPEC.md`](SPEC.md) | The integrated decision record: problem, solution, actor-framed user stories, settled technical decisions, two-phase delivery, testing seams and parity harness, out of scope, risks, milestones, and open questions. Start here. |
| [`01-cli-parity.md`](01-cli-parity.md) | CLI inventory: entry and token resolution, 34-command catalog, exact parsing quirks, human and JSON output, errors and exit codes, Node behaviors to audit, and the CLI parity matrix. |
| [`02-http-parity.md`](02-http-parity.md) | HTTP inventory: dispatch ladder, all 34 routes with auth and body rules, lazy auth, cookies, body limits, error envelope, SSE, static SPA, webhook, and the axum dispatcher design. |
| [`03-mcp-parity.md`](03-mcp-parity.md) | MCP inventory: stdio transport contract, the twelve tools with exact titles and JSON schemas, call semantics and event bodies, validation text, rmcp design, and the transcript harness. |
| [`04-domain-application.md`](04-domain-application.md) | Domain and application rules: transition, spec, and feature graphs; actor matrix and precedence; claim policy and fence; keys, validation, and errors; the use-case inventory, ports, and transaction discipline. |
| [`05-persistence.md`](05-persistence.md) | Postgres inventory: every table, index, constraint, and cascade; the migration runner contract; each repository method and its SQL; the LISTEN/NOTIFY hub; sqlx choice, type mapping, and parity scenarios. |
| [`06-operations.md`](06-operations.md) | Operations contract: environment variables, process lifecycle, image and compose surface, Caddy edge, release order, backup and restore, CI impact, and the Node-assumption inventory for deployment. |
| [`07-rust-architecture.md`](07-rust-architecture.md) | Workspace contract: the ten-crate layering and dependency matrix, pinned dependencies, the TypeScript-to-Rust module map, error taxonomy, the Cargo boundary check, and the web contract generation rule. |
| [`08-migration-testing.md`](08-migration-testing.md) | Migration and testing plan: Phase A and Phase B, the authoritative B0 to B11 slice order, coexistence and rollback matrices, the dual-database parity harness, CI jobs, gate changes, risk register, and definition of done. |
| [`09-frontend-contract.md`](09-frontend-contract.md) | SPA wire contract: response schemas, required fields and nullability, enum spellings, dates and timestamps, per-viewer fields, SSE frames, WebAuthn payloads, token formats, and the shared-type boundary. |
