<div align="center">

<img src="docs/brand/rushwind-icon.svg" alt="RushWind Admin" width="128">

# RushWind Admin

[![License](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.81+-DEA584?logo=rust)](https://www.rust-lang.org/)
[![CI](https://github.com/tx7do/rushwind-admin/actions/workflows/ci.yml/badge.svg)](https://github.com/tx7do/rushwind-admin/actions/workflows/ci.yml)

**English** | [中文](./README.md) | [日本語](./README.ja-JP.md)

</div>

---

## Highlights

- **Multi-frontend**: ships with three frontends — `Vue3 Vben` (Ant Design Vue), `Vue3 Element Plus`, and `React19 Antd` — so teams can pick their flavor
- **Enterprise-grade RBAC**: multi-tenant, multi-role, multi-department, with menu/button/data-level permission control
- **Contract-driven code generation**: Protobuf is the single API contract — 309 routes, 490 error-status mappings, and 608 service interfaces are deterministically generated at build time with zero hand-written routing; the TypeScript clients for the three frontends are byte-identical
- **Approval flow engine**: a standalone engine core ([rushwind-flow](https://github.com/tx7do/rushwind), zero third-party dependencies) with a token state machine, graph traversal and gateway / sub-process semantics; designer definitions, publish validation, forwarding / additional approvers, delegation and timeout escalation all land end-to-end, see [Approval Flow](#approval-flow)
- **Security & MLPS 2.0 compliance**: 180-day audit log retention & archiving, password policy suite, TOTP MFA, application-layer password encryption, dynamic RBAC and multi-tenant isolation — see [Security & Compliance](#security--mlps-20-compliance)
- **Production-ready foundation**: JWT RS256 auth, unified four-field error envelope, CORS, SSE push (:7789 /events), async task queue (Postgres-backed worker + cron producer)
- **Quality gates**: four CI gates (fmt / clippy / test / contract sync) on an ubuntu + windows matrix

## Demo

| Frontend | Demo |
|---------|--------|
| Vue3 Vben | <https://vben.admin.gowind.cloud> |
| Vue3 Element Plus | <https://ele.admin.gowind.cloud> |
| React | <https://react.admin.gowind.cloud> |

- Backend Swagger: <https://api.demo.admin.gowind.cloud/docs/>
- Default account: `admin` / `Abcd@1234`

---

## Screenshots

### Admin console

All three frontends talk to this repository's backend without a single code change; the shots below come from the React build against REST :7788:

**Sign-in** — image captcha plus a tenant code (leave it blank for platform sign-in); passwords are encrypted at the application layer

![Sign-in](./docs/screenshots/console-login.png)

**Dashboard** — live counts for users, roles, logins and audit entries, with trend and share charts

![Dashboard](./docs/screenshots/console-dashboard.png)

**Users** — organization tree with advanced filters; multi-role, multi-department and status management

![Users](./docs/screenshots/console-users.png)

**Menus** — directory / menu / button nodes, with permission tags bound to route and component paths

![Menus](./docs/screenshots/console-menus.png)

**Operation audit log** — action type, target resource and request ID recorded for every success and failure

![Operation audit log](./docs/screenshots/console-op-audit.png)

**Online sessions** — session and device view with force-logout

![Online sessions](./docs/screenshots/console-online.png)

### API documentation

The backend serves its own API documentation (the `enable_swagger` / `enable_redoc` switches in `server.yaml`; the raw spec is at `/q/openapi.yaml`) — no separate docs site to deploy.

**Swagger UI** — `/q/swagger-ui`: every endpoint grouped by service, with an authorize entry and a try-it-out console

![Swagger UI](./docs/screenshots/swagger-ui.png)

**ReDoc** — `/q/redoc`: a three-pane reference that puts parameter docs beside request / response samples

![ReDoc](./docs/screenshots/redoc.png)

---

## Tech Stack

<table>
<tr><th>Layer</th><th>Technology</th></tr>
<tr><td><strong>Backend framework</strong></td><td><code>Rust</code> (edition 2021 / MSRV 1.81) · <code>RushWind</code> framework · <code>axum 0.8</code> · <code>tokio</code></td></tr>
<tr><td><strong>Contract pipeline</strong></td><td><code>Protobuf</code> · <code>buf + protox</code> · <code>prost / prost-reflect / pbjson</code> · <code>rushwind-gen-http</code> (route generation)</td></tr>
<tr><td><strong>Storage</strong></td><td><code>SeaORM</code> · <code>PostgreSQL</code> · <code>Redis</code> (sessions / captcha / pub-sub)</td></tr>
<tr><td><strong>Auth</strong></td><td><code>JWT RS256</code> (rushwind-authn-jwt) · <code>Dynamic RBAC</code> (DB-stored policies, hot reload)</td></tr>
<tr><td><strong>Vue Vben edition</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Ant Design Vue</code> · <code>Vben Admin</code></td></tr>
<tr><td><strong>Vue Element edition</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Element Plus</code> (lightweight)</td></tr>
<tr><td><strong>React edition</strong></td><td><code>React 19</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Zustand</code> · <code>Ant Design V6</code> (no UMI)</td></tr>
<tr><td><strong>Quality gates</strong></td><td><code>cargo fmt / clippy / test</code> · <code>GitHub Actions</code> (ubuntu + windows matrix)</td></tr>
</table>

---

## Architecture

### The contract-driven generation chain

Protobuf is the single API contract: routes, the error-status table, service interfaces, mount glue and the frontend TypeScript clients are all deterministically generated from the contract at build time — the repo contains not a single hand-written route. Change the contract once, and the backend plus all three frontends move together.

```text
backend/apps/admin/api/protos/   proto contract, admin tree (single source of truth, MANIFEST gate, never hand-edited)
backend/apps/admin/api/fork/     proto contracts of the fork's module trees (fork-owned, freely edited)
        │  ONE buf workspace compiles ONE annotated descriptor (one pool, one type per package)
        ▼
backend/apps/admin               generated by build.rs at build time (the crate::proto face)
        ├── ROUTES route table (309 routes, additional_bindings included)
        ├── error-status table (490 reason → HTTP status mappings)
        ├── service traits (608 methods) + mount glue
        └── protojson codec (pinned by golden tests)
        ▼
src/admin/                       hand-written service implementations hung on the generated traits (the upstream sync landing)
src/modules/                     the fork's business modules (copy-rename the template to start)
```

### Path of a request

```text
browser → edge (CORS / request budget) → binding layer (protojson body + form query; a bad bind is a 400, before any auth)
        → auth gate (JWT RS256 verify + Redis session check → tenant check → authz evaluation)
        → generated handler → Service (business logic) → Repo (query predicates derived from the Viewer)
        → storage-layer tenant rules (platform view sees all / tenant view forces tenant_id / system view bypasses) → PostgreSQL
```

Cross-cutting concerns never live in business code: authentication sits in the auth gate, row-level isolation in Viewer-derived query predicates, field-level permissions in server-side response trimming, and the six audit categories in the middleware layer — business code cannot "see" them, yet every path is under their cover.

### One lifecycle, four transports

| Channel | Port | Purpose |
|------|------|------|
| REST | :7788 | all management-plane routes |
| SSE | :7789 `/events` | server push for internal messages / notifications; streams are ownership-checked per user and connections authenticate independently |
| Task worker | — (no listening port) | consumes the Postgres queue: message broadcast fan-out, audit archiving, scheduled backups and other async jobs |
| cron producer | — (no listening port) | periodic job delivery: tenant expiry scans, audit archiving, sys_tasks-driven user jobs |

### Generated vs. hand-written

| Location | Produced by | Hand-editable |
|------|---------|---------|
| `backend/apps/admin/api/protos/**` | synced from the contract source by `sync-protos.sh` (MANIFEST gate) | ❌ re-sync after changing the source |
| `backend/apps/admin/api/fork/protos/**` | the fork's own contract trees | ✅ the modules' contract side |
| `apps/admin/src/proto` generated face | deterministically regenerated by `build.rs` at build time | ❌ |
| frontend `src/api/generated/**` | TypeScript clients generated from the contract | ❌ |
| `apps/admin/src/admin/services/**`, `apps/admin/src/admin/data/**` | hand-written business logic and data layer (the upstream sync landing) | fork reads, never writes |
| `apps/admin/src/modules/**` | the fork's business modules | ✅ |

For a layer-by-layer walkthrough see [Tutorial chapter 1: architecture overview](./docs/tutorial/01-architecture-overview.md).

---

## Security & MLPS 2.0 Compliance

The security capabilities of this project are designed against the technical requirements of China's MLPS 2.0 (Level 2/3), ready out of the box for enterprise private deployments with strict privacy demands:

| MLPS requirement | Implementation |
|------------|---------|
| **Security audit** | Six audit log categories: login / operation / API / data access / permission change / policy evaluation, with IP geolocation and trace_id; retention and archiving policies are tunable (180 days in-database by default, expired data exported as JSONL archives) |
| **Identity authentication** | Password complexity (≥8 chars, 3-of-4 character classes), password history reuse check (last 3 by default), password expiry (90 days by default) — thresholds adjustable via the "parameter management" console; TOTP MFA; captcha; login rate limiting (IP + username); configurable login restriction policies |
| **Access control** | Dynamic RBAC engine with role–permission–API mappings stored in the database and hot-reloaded on change; menu/button-level permissions; role-scoped row-level data ranges and field-level permissions (blacklisted fields trimmed from responses); every authorization decision recorded in policy evaluation logs |
| **Multi-tenant isolation** | Storage-layer data isolation: tenant filters injected into reads automatically, writes guarded against tenant forgery, updates/deletes forced through tenant predicates; tenant requests validated fail-closed against the Api table by `(path, method)`; plan module whitelists and read-only expiry policy |
| **Data confidentiality** | Application-layer AES encryption for passwords in transit, bcrypt hashing at rest; JWT RS256 asymmetric signing; refresh token in an HttpOnly cookie; transport TLS terminated at the deployment layer |
| **Backup & recovery** | Scheduled full backups (pg_dump, 30 copies retained with automatic rotation), supporting both Docker container and local direct-connection modes |
| **Frontend security** | All three frontends ship production builds with CSP, X-Frame-Options, HSTS, and related security headers |

> **Note**: MLPS assessment covers non-software aspects too (management systems, physical environment, staffing). This project addresses the technical measures; it supports but does not replace a full MLPS assessment process.

---

## Current Status

The project advances through the phases defined in [docs/development-plan.md](./docs/development-plan.md). The contract surface is complete; service implementations are landing module by module.

**Landed**

- Contract pipeline: proto sync (MANIFEST gate + drift detection) → annotated descriptor → build-time deterministic generation of routes / error-status table / service interfaces / mount glue
- REST :7788 assembly: 309 routes, an 8-endpoint auth-free whitelist, JWT RS256 auth gate, CORS, unified four-field error envelope (code / reason / message / metadata)
- Codec alignment: protojson request binding and response emission (64-bit integers as strings, presence omission, well-known type semantics), pinned by golden tests
- Real service implementations covering the full organization / permission / authentication / messaging / audit / monitoring domains, plus the newer domains ported in the ce8ab49 vintage: OIDC SSO single sign-on and tenant white-labeling, notification preferences and templates, channel extensions (a 39-channel EXT schema registry + settings storage), monitoring alerts (threshold evaluator + cooldown/recovery state machine), system task inspection, BI dashboards (optimistic locking + built-in templates), print templates (server-side HTML→PDF rendering), and the full AI domain (providers / conversations / messages / usage / knowledge-base RAG / agent graph engine / content generation)
- Approval flow engine: the framework repo [rushwind-flow](https://github.com/tx7do/rushwind) carries the token state machine, graph traversal, gateway and sub-process semantics (zero third-party dependencies) while this repo writes the host-side SPI adapters — process definitions (designer canvas JSON, fully validated by the engine before publish), submissions, audits (approve / reject / forward / add approver), withdrawals, my pending / done / submitted lists, approval delegation, and a leave-request sample domain. The engine is lock-free, serialized per instance, and driven by persistence; an hourly sweep reminds at 24h and escalates at 72h
- NL2SQL (smart data query) is explicitly declared NOT_IMPLEMENTED: its four-layer read-only guard chain (table whitelist / LIMIT clamp / statement read-only validation / tenant post-hoc fail-closed) must land end-to-end before generated SQL execution is enabled

**In progress / planned**

- Outbound delivery: real senders and ledger-based delivery for SMTP / WEBHOOK / SMS / EXT channels (the notification domain's outstanding debt), periodic alert scans, transactional emails rendered in each user's preferred language
- SSE business-side push (internal messages / notifications delivered in real time), audit log archiving
- Ingesting the file domain into the knowledge base (UploadDocFile)

---

## Quick Start

### Requirements

| Tool | Version |
|------|------|
| Rust | stable (workspace `rust-version = 1.81`) |
| buf | latest (`curl -fsSL https://buf.build/install.sh | sh`, or a single binary from [GitHub releases](https://github.com/bufbuild/buf/releases)); must be on PATH for `cargo build` (annotated closure) |
| bash | for sync scripts (Git Bash recommended on Windows) |
| Docker | 20.0+ (local middleware) |
| Node.js + pnpm | per each frontend's `package.json` `engines` (current intersection ≥ 20.19.0), pnpm >= 10.0.0 |

### Dependency Resolution

Framework and utility dependencies (the RushWind framework, rust-utils) are Git dependencies pinned to fixed revisions — cloning this repo alone is enough to build, no sibling checkouts required. Only when iterating on the framework locally do you clone `rushwind/` as a sibling and temporarily point the workspace `[patch]` section at the local path (a framework-contributor workflow).

### Backend Startup

```shell
cd backend
cargo run -p admin   # binary admin, serving REST :7788 (plus the business-module surfaces in-process)
```

- On startup it connects to PostgreSQL and Redis. Configuration lives in `backend/apps/admin/configs/` (read from disk at startup) (`auth.yaml` / `data.yaml` / `oss.yaml`)
- `configs/jwt_public_key.pem` and the key in `auth.yaml` are **demo keys** — replace them before any production deployment
- Startup sequence: migrations → seed → REST (:7788) + SSE (:7789, `/events`) + task worker + cron, four transports in one lifecycle

### Contract Sync

The proto contract is synced from the upstream contract source by script, guarded by a MANIFEST checksum gate:

```shell
bash backend/apps/admin/api/sync-protos.sh          # sync protos and rebuild the MANIFEST
bash backend/apps/admin/api/sync-protos.sh --check  # verification gate (same as CI)
```

See the script header (`backend/apps/admin/api/sync-protos.sh`) for the default source path and its override. **Never edit** `backend/api/protos/` by hand.

### Quality Gates

```shell
cd backend
cargo fmt -p auth -p admin -p admin-diff -p biz-proto-build -- --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
```

CI (ubuntu + windows matrix) runs the same four gates: fmt / clippy / test / contract sync — see [.github/workflows/ci.yml](./.github/workflows/ci.yml).

### Frontend Startup

The frontends and the backend form a zero-change compatibility contract: point the API base URL at this backend (REST :7788) — no frontend code changes required. All three editions ship with this repo as synced snapshots (with a RushWind brand overlay on top, guarded by dual-manifest anti-tamper gates), and their dev proxies already target :7788:

| Frontend | Directory | Status | Command | Port |
|---------|------|------|---------|------|
| React | `frontend/admin/react` | ✅ in-repo snapshot + brand overlay | `pnpm dev` | 5888 |
| Vue Element | `frontend/admin/vue-element` | ✅ in-repo snapshot + brand overlay | `pnpm dev` | 5777 |
| Vue Vben | `frontend/admin/vue-vben` | ✅ in-repo snapshot + brand overlay | `pnpm dev:antd` | 5666 |

```shell
# React edition (this repo, frontend/admin/react)
cd frontend/admin/react
pnpm install
pnpm dev            # :5888, proxied to REST :7788

# Vue Element edition (this repo, frontend/admin/vue-element)
cd frontend/admin/vue-element
pnpm install
pnpm dev            # :5777, proxied to REST :7788

# Vue Vben edition (this repo, frontend/admin/vue-vben, monorepo, run at its root)
cd frontend/admin/vue-vben
pnpm install
pnpm dev:antd       # :5666, proxied to REST :7788
```

---

## Features

All features ship inside the single admin application and the three frontends are feature-identical; they are listed below in five groups — organization & permissions, system features, approval flow, messaging & logs, and the personal center.

> Every list page (business data and audit logs) supports paginated aggregate export with the current filters applied, as CSV / XLSX (up to 10k rows). For backend implementation coverage per module, see [Current Status](#current-status).

### Organization & Permissions

| Feature | Description |
|------|-----|
| User management | Manage and query users with advanced search and department-linked user listing; enable/disable users, set/unset supervisors, reset passwords, assign multiple roles, departments and supervisors, one-click login as a user, and more |
| Tenant management | Manage tenants; creating a tenant auto-initializes its department, default role and admin. Supports plan assignment, enable/disable, one-click login as the tenant admin |
| Plans & quotas | Manage tenant subscription plans and resource quotas (module whitelists, usage caps), with full CRUD for plans and quota items |
| Role management | Manage roles and role groups with role-linked user listing; menu authorization, row-level data ranges (five tiers / custom org-unit sets), field-level permissions (blacklisted field sets), batch employee add/remove |
| Permission management | Manage permission groups, menus and permission points in tree views |
| Organization management | Manage organizations in tree views |
| Position management | Manage user positions as user tags; Excel import (client template download, per-row creation via existing APIs, row-level error reporting, organization column matched by exact organization name) |
| Menu management | Configure system menus, operation permissions and button permission identifiers across directories, menus and buttons; menu sync (available on all three frontends, transactional rebuild or incremental merge; merge updates in place by full path, preserving existing menu IDs and role grants) |

### System Features

| Feature | Description |
|------|-----|
| API management | Manage APIs with sync support, mainly for selecting endpoints when creating permission points; tree views, operation-log request/response capture configuration |
| Dictionary management | Manage dictionary categories and entries with category-to-entry linking, server-side multi-column sorting, import and export |
| Task scheduling | Manage and inspect tasks and their run logs; create, update, delete, start, pause and run tasks immediately |
| File management | Manage uploads with query, upload to OSS or local storage, download, copy URL, deletion, and image preview |
| Login policy | Manage login restriction policies: target users, restriction type, mode, value and reason |
| Account login | Username / email / phone multi-identifier login, combinable with captcha, login policies and TOTP MFA; OIDC single sign-on (enabled via `SSO_OIDC_*` env vars, discovery caching + one-time state anti-replay + email-to-local-account mapping with auto-provisioning) and tenant white-label queries (fetch name / logo by tenant code before sign-in; misses and unconfigured tenants answer identically to prevent enumeration) |
| Multi-factor authentication (MFA) | TOTP-based MFA with login challenges, personal-center binding management, and an admin rescue path to reset a user's MFA |
| Password recovery | Email verification-code recovery: codes valid for 10 minutes and single use, all sessions revoked on success, silent handling to prevent user enumeration |
| Notification channels | Manage notification channels (EMAIL / WEBHOOK / SMS plus 39 EXT extension channels); extension-channel configs render dynamically from their schemas (sensitive fields encrypted at rest, masked in lists, kept when left blank), with per-type config-presence pre-checks before test sends |
| Notification templates | Platform-wide `{{var}}` placeholder templates with globally unique codes, and trial rendering against a variable set (unrecognized placeholders error by name) |
| Notification preferences | User self-service quiet hours (windows may cross midnight) and in-app message category unsubscription; reads and writes anchor to the current operator |
| Service monitoring | Read-only runtime metrics (CPU cores, memory, uptime, etc.) with auto refresh |
| Scripting system | Script-level plugin system (Lua / JavaScript, database as source of truth, changes take effect immediately): entity lifecycle hooks (before can veto / after async), scheduled tasks, outbound HTTP (fail-closed domain whitelist), dry runs and execution logs |
| Parameter management | Key-value management of platform-wide system parameters (distinct from business dictionaries); built-in parameters seeded at startup, protected from deletion; read by services through a cached accessor; changes broadcast via Redis pub/sub to invalidate caches across instances |
| Machine credentials (AK/SK) | Tenant-level AccessKey / SecretKey management: one-time Secret display at creation, enable/disable, deletion and rotation (old Secret invalidated immediately); AK/Secret can be exchanged for a tenant-scoped machine JWT (machine role, access-token only) at a rate-limited endpoint (per IP + AK) |
| BI dashboards | Manage dashboards / big-screen boards / templates produced by the designer: designer schema passed through verbatim, codes unique per tenant, updates carry optimistic-lock version checks, built-in templates are undeletable and one-click copy derives tenant assets; baseline templates seeded at startup |
| Print templates | Print template management + server-side PDF rendering: the frontend kernel produces the final document HTML and the backend prints it via a local Chrome/Edge (CHROME_PATH detection / Edge fallback) at zero margins — "what you preview is what you get"; the backend neither re-layouts nor parses the template |
| Monitoring alerts | Metric threshold alert rules (goroutines / memory / DB connections / DB reachability / Redis capacity) with manual on-demand evaluation; alert→recovery paired notifications, cooldown-throttled re-notifications while a breach persists, and firing state survives collection-failure runs (jitter is not recovery) |
| System task inspection | Read-only inspection of system-resident tasks: scheduler entries (cron / last / next enqueue) plus per-task-type queue status and recent failure details; answers with an empty surface instead of an error when the worker has never started |
| AI assistant | LLM provider management (OpenAI-compatible / local models, API keys encrypted at rest + masked display), conversations and messages, knowledge base (document chunking with vectorized ingestion, pgvector cosine retrieval), agent apps (a five-node graph engine: start / knowledge / llm / condition / end, with templates, condition expressions, execution traces and token usage persisted), content generation (four scenarios), usage ledger and monthly summaries |
| Language management | Manage supported languages: name, code, native name, enabled and default flags |

### Approval Flow

| Feature | Description |
|------|-----|
| Process definitions | Designer canvas JSON stored per tenant, unique by code + version; the server assigns versions and forces draft creation; content edits are draft-only, publishing runs the engine's full validator (errors carry node ids so the canvas can locate them); ENABLED definitions are immutable, changes require a new version |
| Submissions | Start against an ENABLED definition by code + version, turning form data into instance variables (shared namespace for gateway conditions and dynamic approvers); a monthly plan quota gate (`WORKFLOW_INSTANCE`, fail-open without a quota entry) runs first, with an immediate notice on overflow |
| Auditing | Approve / reject terminate or advance the instance; forwarding and additional approvers require an active user and record audit plus notification; self-approval auto-passes with a 64-level cascade depth cap |
| Withdrawal | Only the applicant may withdraw a running request; it cascades cancellation of every pending task and token, and the original assignees are collected first so they can still be notified |
| My pending / done / submitted | Three-way lists — done reads the audit log, submitted reads the instance creator; details carry audit history and the application form, and instance-scoped reads are limited to the starter and prior approvers |
| Approval delegation | One delegation per user, the delegate must be active and may not be oneself, and only your own delegation can be set |
| Leave requests | Sample domain: reason required, inverted spans rejected, 366-day span cap, calendar-day counting; termination writes back through a callback that re-checks the ticket↔instance link and only touches PENDING (idempotent), the self-approval window is reconciled after submit, and APPROVED tickets cannot be deleted |
| Timeout sweep | Hourly scan of stalled tasks, reminder at 24h and escalation at 72h, deduplicated by `reminded_at` / `escalated_at` |

### Messaging & Logs

| Feature | Description |
|------|-----|
| Message categories | Manage message categories, two levels of custom categories, used by message management |
| Message management | Manage messages with per-scope sending (all users / selected users) and recall; all-user broadcasts delivered via the async task queue (resumable, idempotent); read receipts with timestamps |
| Internal messages | Manage in-app messages: view details, delete, mark as read, mark all as read |
| Login logs | Login log listing for successful and failed logins, with IP geolocation |
| Operation logs | Operation log listing for normal and exceptional actions, with IP geolocation and resource locating, plus detail views |
| API logs | API log listing with operator, request path, method and success status, with IP geolocation |
| Data logs | Data access log listing with lexically sanitized SQL and automatic extraction of involved tables and data classifications |
| Permission logs | Permission change log listing with operator, target object and reason, retaining request snapshots |
| Policy evaluation logs | Policy evaluation log listing with each authorization decision and its evaluation context, traceable via trace_id |
| Redis cache monitor | Read-only Redis INFO, DBSIZE and slow log viewer; no write operations |

### Personal Center

| Feature | Description |
|------|-----|
| Personal center | View and edit profile, last login info, password change, email binding / rebinding (verification-code checked), and more |

---

## Project Structure

```text
rushwind-admin/
├── backend/
│   ├── crates/
│   │   ├── auth/                   # the auth gate (framework crate; statuses pinned as literals, equivalence guard lives in the app)
│   │   └── biz-proto-build/        # the contract build engine (manifest_dir/api layout, one pool, many faces)
│   └── apps/
│       └── admin/                  # ★ the one product application: one crate, one binary
│           ├── api/                # the app's contract workspace (one buf.yaml + one buf.lock)
│           │   ├── protos/         #   the admin contract tree (★ upstream sync landing, MANIFEST gate)
│           │   ├── fork/protos/    #   the fork's module contract trees (★ fork-owned, freely edited)
│           │   └── sync-protos.sh  #   contract sync & verification script
│           ├── src/
│           │   ├── main.rs         #   assembly: migrations → seeds → route packs → cron/sse/tasks (four lines per module)
│           │   ├── proto/          #   the contract face (generated: types / pool / per-face gen)
│           │   ├── admin/          #   ★ the upstream sync machine room: 61 services + data layer + route edge + audit (fork reads, never writes)
│           │   └── modules/        #   ★ everything the fork owns (copy-rename the template to start)
│           └── tests/              #   wire-contract guards + module guards + gate-status equivalence
├── testbed/admin-diff/             # the URL-driven differential harness (parity vs the Go reference)
├── frontend/                       # three synced frontend snapshots (sync-frontend.sh + dual manifests + RushWind brand overlay)
├── docs/                           # project docs (tutorial / doc index / logging / binding-spec / development-plan / operator-matrix / screenshots)
└── .github/workflows/              # CI (fmt / clippy / test / contract sync gates)
```

Ownership in one line: **upstream sync lands ONLY in `src/admin/` and `api/protos/`; everything you write lives in `src/modules/`, `api/fork/protos/`, and the assembly lines in `main.rs`.**

---

## Documentation

The tutorial and reference documentation starts at [docs/README.md](./docs/README.md):

- **Tutorial layer** ([docs/tutorial/](./docs/tutorial/README.md)) — ten progressive chapters: architecture overview → get it running → contract & codegen chain → first service module → permission model → multi-tenant isolation → audit & compliance → deployment → writing your first business module (fork workflow) → logging & observability
- **Reference layer** — engineering baselines such as [binding-spec](./docs/binding-spec.md) (the wire-contract alignment spec); required reading before touching the corresponding subsystem

---

## Related Projects

- **[rushwind](https://github.com/tx7do/rushwind)** — the RushWind framework monorepo (http / http-binding / authn / transport-axum / gen-http, etc.)
- **[rust-utils](https://github.com/tx7do/rust-utils)** — Rust utility library (`query_parser`, etc.)

## Community & Contribution

Contributions to RushWind Admin are welcome:

- [Contributing Guide](./CONTRIBUTING.md) — sibling clone layout, contract sync conventions, commit conventions, and the PR process
- [Security Policy](./SECURITY.md) — vulnerability reporting process and scope

## Contact

- WeChat: `yang_lin_bo` (note: `rushwind-admin`)
- Juejin column: <https://juejin.cn/column/7541283508041826367>

## Acknowledgements

[![JetBrains](https://resources.jetbrains.com/storage/products/company/brand/logos/jb_beam.svg)](https://jb.gg/OpenSource)

Thanks to JetBrains for providing free open-source licenses.
