<div align="center">

<img src="docs/brand/rushwind-icon.svg" width="120" alt="RushWind Admin" />

# RushWind Admin

**A batteries-included enterprise admin scaffold: Rust backend + pick-one frontend (Vue3 Vben / Vue3 Element Plus / React19 Antd)**

[![License](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.81+-DEA584?logo=rust)](https://www.rust-lang.org/)
[![Vue](https://img.shields.io/badge/Vue-3.x-4FC08D?logo=vuedotjs)](https://vuejs.org/)
[![React](https://img.shields.io/badge/React-19.x-61DAFB?logo=react)](https://react.dev/)
[![Docker](https://img.shields.io/badge/Docker-Ready-2496ED?logo=docker)](https://www.docker.com/)
[![last commit](https://img.shields.io/github/last-commit/tx7do/rushwind-admin?label=last%20commit&color=8A8A2E)](https://github.com/tx7do/rushwind-admin/commits)
[![codecov](https://codecov.io/gh/tx7do/rushwind-admin/graph/badge.svg)](https://codecov.io/gh/tx7do/rushwind-admin)
[![PRs Welcome](https://img.shields.io/badge/PRs-Welcome-2EA043)](https://github.com/tx7do/rushwind-admin/pulls)

**English** | [中文](./README.zh-CN.md) | [日本語](./README.ja-JP.md)

</div>

---

## Core Architecture in 30 Seconds

<div align="center">
  <img src="./docs/diagrams/core-architecture.en-US.svg" width="960" alt="Core architecture: the Protobuf contract generates the route table, service traits, error-status table and TypeScript clients at build time; a single Rust binary carries REST, SSE, a task worker and cron; a request passes the binding layer, the auth gate, the generated handler, Service and Repo; the data layer derives query predicates from the platform / tenant / system views to isolate tenants, on top of PostgreSQL, Redis and MinIO; the frontend is a pick-one choice between React, Vue Element Plus and Vue Vben" />
</div>

Four things to take away: the **contract** is the single source of truth, the **backend** is one Rust binary, **isolation** lives in the data layer, and the **frontend** is a pick-one choice. For a layer-by-layer walkthrough see [Architecture](#architecture) and [Tutorial chapter 1: architecture overview](./docs/tutorial/01-architecture-overview.md).

---

## Highlights

- **Three frontends, pick one — not a three-in-one bundle**: `Vue3 Vben` (Ant Design Vue), `Vue3 Element Plus` and `React19 Antd` are **three parallel implementations of the same backend**, so teams on different stacks each get the one that suits them — **each team takes one, each deployment runs one**. Every edition has its own package root and deploy scripts and depends on nothing else; once you pick one, the other two directories can be deleted
- **Enterprise-grade RBAC**: multi-tenant, multi-role, multi-department, with menu / button / data-level permission control (policies stored in the database and hot-reloaded via `ResetPolicies`; the policy engine form is switchable: built-in evaluator / OPA `rbac.rego`)
- **Contract-driven, end-to-end code generation**: Protobuf is the single API contract — the route table, error-status table, service traits and mount glue are deterministically generated at build time, and the repo contains not a single hand-written route; the TypeScript clients come from the same contract. Change the contract once, and the backend plus all three clients move together
- **Security & MLPS 2.0 compliance**: six audit log categories, password policy suite, TOTP MFA, application-layer password encryption, dynamic RBAC and multi-tenant isolation — see [Security & Compliance](#security--mlps-20-compliance)
- **Production-ready**: JWT RS256 auth, unified four-field error envelope, CORS, SSE push, async task queue, Swagger / ReDoc documentation service, Docker deploy scripts
- **Observability out of the box**: plugin-based multi-sink logging (stdout / file / database / fluent / HTTP / archive), request-ID correlation, process-level panic reporting
- **Approval flow engine**: a standalone engine core ([rushwind-flow](https://github.com/tx7do/rushwind), zero third-party dependencies) with a token state machine, graph traversal and gateway / sub-process semantics; designer definitions, publish validation, forwarding / additional approvers, delegation and timeout escalation all land end-to-end — see [Approval Flow](#approval-flow)

### Why three frontends

**Because teams run different stacks — not because one team needs both React and Vue.** One backend, one API contract, three frontend implementations; take whichever suits you. Keeping all three usable is the **upstream** cost; you maintain only the one you picked and can delete the other two directories.

---

## Start Here

- **To learn it systematically**: read the [documentation index](./docs/README.md). The docs are split into a **tutorial layer** ([a ten-chapter progressive tutorial](./docs/tutorial/README.md): from an empty environment to an independent business module, audit compliance and a secure production rollout) and a **reference layer** (the single authoritative spec per subsystem); the index marks the recommended path for your role (full-stack adopter / backend / frontend / ops & security).
- **To see it run first**: read [Demo](#demo) and then [Quick Start](#quick-start) below.

---

## Repositories

| Platform | URL |
|------|------|
| GitHub | <https://github.com/tx7do/rushwind-admin> |

---

## Demo

The three URLs are three parallel demos of one backend capability — **open them side by side; you will want exactly one**:

| Frontend | Demo |
|---------|--------|
| Vue3 Vben | <https://vben.admin.gowind.cloud> |
| Vue3 Element Plus | <https://ele.admin.gowind.cloud> |
| React | <https://react.admin.gowind.cloud> |

- Backend Swagger: <https://api.demo.admin.gowind.cloud/docs/>
- Default account: `admin` / `Abcd@1234`

---

## Quick Start

### Requirements

| Tool | Version |
|------|------|
| Rust | stable (workspace `rust-version = 1.81`), with the rustfmt / clippy components |
| buf | latest, **must be on PATH** (the annotated closure is compiled by `buf build`): `curl -fsSL https://buf.build/install.sh \| sh`, or a single binary from [GitHub releases](https://github.com/bufbuild/buf/releases) |
| bash | for sync / harness scripts (Git Bash recommended on Windows) |
| Docker | 20.0+ (local middleware) |
| Node.js | `^20.19.0 \|\| >=22.12.0` — the intersection of the three `engines` blocks is set by vue-element (vue-vben only asks for `>=20.11.0`). **21.x does not satisfy it**, nor does 20.18 and below |
| pnpm | `>= 10.0.0` (vue-vben additionally pins `pnpm@11.18.0` via `packageManager`; enable corepack (`corepack enable`) and it switches automatically) |

### Dependency Resolution

Framework and utility dependencies (the RushWind framework, rust-utils) are Git dependencies pinned to fixed revisions — cloning this repo alone is enough to build, no sibling checkouts required. Only when iterating on the framework locally do you clone `rushwind/` as a sibling and temporarily point the workspace `[patch]` section at the local path (a framework-contributor workflow).

> ⚠️ **Windows must-read**: the JWT chain transitively pulls in `aws-lc-sys`, which assembles NASM on Windows MSVC. Without NASM installed the build fails inside its build script. Prefix every cargo command with `AWS_LC_SYS_PREBUILT_NASM=1` (or set it user-wide): `export AWS_LC_SYS_PREBUILT_NASM=1` in Git Bash, `$env:AWS_LC_SYS_PREBUILT_NASM = "1"` in PowerShell. Also always write middleware addresses as `127.0.0.1`, never `localhost` (it resolves to `::1` first, which shows up as a phantom pool timeout).

### Start Local Middleware

Startup connects to PostgreSQL and Redis and exits without either; MinIO is a soft dependency — with no oss config the object-storage surface is disabled and the service still starts (file service falls back to a local disk mirror):

```shell
docker run -d --name rw-pg    -p 5432:5432 -e POSTGRES_PASSWORD='*Abcd123456' -e POSTGRES_DB=rushwind_admin postgres:16
docker run -d --name rw-redis -p 6379:6379 redis:7 redis-server --requirepass '*Abcd123456'
docker run -d --name rw-minio -p 9000:9000 -e MINIO_ROOT_USER=root -e MINIO_ROOT_PASSWORD='*Abcd123456' minio/minio server /data
```

The credentials match the in-repo yaml defaults verbatim, so the overrides below only carry the addresses as new information. The Redis `--requirepass` is not optional: the config carries a password and a password-less Redis answers WRONGPASS/NOAUTH.

> The repo also ships `backend/testbed/docker-compose.yml` — **that is the differential-harness stack, not a dev stack**: it brings up pg/redis/minio plus the Go reference backend and publishes no host ports for the three infrastructure services, so pointing a local backend at it only yields connection timeouts.

### Backend Startup

> Configuration lives in `backend/apps/admin/configs/` (`server.yaml` / `auth.yaml` / `data.yaml` / `oss.yaml` / `logger.yaml`, **read from disk at runtime, a restart applies edits**). The yaml middleware addresses are container hostnames, so a host-side run must override the addresses with environment variables (credentials stay as-is):

```shell
cd backend

export AWS_LC_SYS_PREBUILT_NASM=1   # Windows only
export RUSHWIND_DATABASE_SOURCE="postgres://postgres:*Abcd123456@127.0.0.1:5432/rushwind_admin?sslmode=disable"
export RUSHWIND_REDIS_ADDR="127.0.0.1:6379"
export RUSHWIND_REDIS_PASSWORD="*Abcd123456"
export RUSHWIND_OSS_ENDPOINT="127.0.0.1:9000"

cargo run -p admin   # binary admin, serving REST :7788 + SSE :7789 (business-module surfaces in-process)
```

- `RUSHWIND_DATABASE_SOURCE` must be URL-shaped (sqlx rejects the libpq key=value form); append `?sslmode=disable` for a local dev database
- The config directory can be pinned with `RUSHWIND_CONFIG_DIR` (it is authoritative once set; a directory without `data.yaml` fails startup)
- `configs/jwt_public_key.pem` and the key in `auth.yaml` are **demo keys** — replace them before any production deployment
- The first build takes minutes; **24–50 seconds from launch to listening is normal** — the startup sequence includes migrations and seeds (both idempotent), after which REST (:7788), SSE (:7789, `/events`), the task worker and cron all come up
- The full environment-variable list, the step-by-step startup sequence and a common-error table are in [tutorial chapter 2](./docs/tutorial/02-get-it-running.md)

### Verify the Backend

```shell
# A gated route without a token → unified four-field error envelope (code/reason/message/metadata)
curl -s http://127.0.0.1:7788/admin/v1/users
#   {"code":401,"reason":"UNAUTHORIZED","message":"missing bearer token",...}

# The OpenAPI spec (a contract build artifact, embedded; the doc endpoints are auth-free)
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:7788/q/openapi.yaml

# SSE probe without a token → 401: the service is up and the gate is working (this is the expected shape)
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:7789/events
```

Open <http://127.0.0.1:7788/q/swagger-ui> or `/q/redoc` in a browser — controlled by the `enable_swagger` / `enable_redoc` switches in `server.yaml`.

### Contract Sync

The proto contract is synced from the upstream contract source by script, guarded by a MANIFEST checksum gate:

```shell
bash backend/apps/admin/api/sync-protos.sh          # sync protos and rebuild the MANIFEST
bash backend/apps/admin/api/sync-protos.sh --check  # verification gate (same as CI)
```

See the script header for the default source path and its override. **Never edit** `backend/apps/admin/api/protos/` by hand.

### Quality Gates

```shell
cd backend
cargo fmt -p auth -p admin -p admin-diff -p biz-proto-build -- --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
bash apps/admin/api/sync-protos.sh --check          # contract sync gate
```

The four gates match CI (ubuntu + windows matrix). CI additionally runs three frontend snapshot gates (`bash frontend/admin/sync-frontend.sh <react|vue-element|vue-vben> --check`) and the fork artifact gate (`bash backend/apps/admin/api/gen-artifacts.sh --check`). Green locally before you push is a prerequisite for contribution.

### Frontend Startup

The frontends live under `frontend/admin`. **Both the table and the commands below are pick-one**: run whichever edition suits your team (all three install with `pnpm install`):

| Frontend | Directory | Command | Port |
|---------|------|---------|------|
| React | `frontend/admin/react` | `pnpm dev` | 15888 |
| Vue Element | `frontend/admin/vue-element` | `pnpm dev` | 15777 |
| Vue Vben | `frontend/admin/vue-vben` | `pnpm dev` | 15666 |

```shell
# Pick one: cd into the edition you chose, then install and start.
# Neither the repo root nor frontend/admin/ has a package.json,
# so running pnpm install there only yields ENOENT.
cd frontend/admin/react
pnpm install
pnpm dev                    # port 15888

# The other two editions:
cd frontend/admin/vue-element && pnpm install && pnpm dev            # port 15777
cd frontend/admin/vue-vben   && pnpm install && pnpm dev             # port 15666
```

Open the port in a browser and sign in with the seeded admin **`admin` / `Abcd@1234`** (leave the tenant code blank for platform sign-in). All three dev proxies already target `127.0.0.1:7788` without rewriting (backend routes carry the `/admin/v1` prefix themselves), and SSE connects straight to `:7789/events` without the proxy.

---

## Tech Stack

<table>
<tr><th>Layer</th><th>Technology</th></tr>
<tr><td><strong>Backend framework</strong></td><td><code>Rust</code> (edition 2021 / MSRV 1.81) · <code>RushWind</code> framework · <code>axum 0.8</code> · <code>tokio</code></td></tr>
<tr><td><strong>Contract pipeline</strong></td><td><code>Protobuf</code> · <code>buf + protox</code> · <code>prost / prost-reflect / pbjson</code> · <code>rushwind-gen-http</code> (route generation)</td></tr>
<tr><td><strong>Storage</strong></td><td><code>SeaORM</code> · <code>PostgreSQL</code> · <code>Redis</code> (sessions / captcha / pub-sub) · <code>MinIO</code> (S3-compatible object storage)</td></tr>
<tr><td><strong>Auth</strong></td><td><code>JWT RS256</code> (rushwind-authn-jwt) · <code>Dynamic RBAC</code> (DB-stored policies, <code>ResetPolicies</code> hot reload, built-in evaluator / OPA)</td></tr>
<tr><td><strong>Real-time</strong></td><td><code>SSE</code> (server push) · Postgres async task queue (worker + cron producer)</td></tr>
<tr><td><strong>Observability</strong></td><td>Plugin-based multi-sink logging (stdout / file / database / fluent / HTTP / archive) · <code>RUST_LOG</code> filtering · request-ID correlation</td></tr>
<tr><td><strong>Frontend</strong></td><td><strong>Pick one</strong> — the three rows below are parallel options, take one, not all</td></tr>
<tr><td><strong>Vue Vben edition</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Ant Design Vue</code> · <code>Vben Admin</code></td></tr>
<tr><td><strong>Vue Element edition</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Element Plus</code> (lightweight)</td></tr>
<tr><td><strong>React edition</strong></td><td><code>React 19</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Zustand</code> · <code>Ant Design V6</code> (no UMI)</td></tr>
<tr><td><strong>Deployment &amp; ops</strong></td><td><code>Docker</code> · <code>Nginx</code> (CSP / X-Frame-Options / HSTS) · <code>Swagger UI / ReDoc</code></td></tr>
<tr><td><strong>Quality gates</strong></td><td><code>cargo fmt / clippy / test</code> · contract sync gate · frontend snapshot gates · <code>GitHub Actions</code> (ubuntu + windows matrix)</td></tr>
</table>

---

## Security & MLPS 2.0 Compliance

The security capabilities of this project are designed against the technical requirements of China's MLPS 2.0 (Level 2/3), ready out of the box for enterprise private deployments with strict privacy demands:

| MLPS requirement | Implementation |
|------------|---------|
| **Security audit** | Six audit log categories (login / operation / API / data access / permission change / policy evaluation), recording client IP and request ID (`x-request-id`, three-level fallback). Retention stance: audit rows are append-only (except tenant-deletion wipes) and the archiving job surface is wired (daily 03:30 `audit_log_archive`) — **the expiry export and purge are still placeholder implementations**, so plan capacity for unbounded audit tables |
| **Identity authentication** | Password complexity (≥8 chars, 3-of-4 character classes), password history reuse check (last 3 by default), password expiry (90 days by default) — thresholds adjustable via the "parameter management" console; TOTP MFA; progressive captcha; login rate limiting (IP + username); configurable login restriction policies |
| **Access control** | Dynamic RBAC engine with role–permission–API mappings in the database, hot-reloaded via `ResetPolicies`; menu / button-level permissions; role-scoped row-level data ranges and field-level permissions (blacklisted fields trimmed from responses); every authorization decision recorded in policy evaluation logs |
| **Multi-tenant isolation** | Storage-layer data isolation: tenant filters injected into reads, writes guarded against tenant forgery, updates / deletes forced through tenant predicates (a cross-tenant change hits 0 rows); tenant requests validated fail-closed against the Api table by `(path, method)`; plan module whitelists and read-only expiry policy |
| **Data confidentiality** | Application-layer RSA envelope encryption for passwords in transit, bcrypt hashing at rest; JWT RS256 asymmetric signing; refresh token in an HttpOnly cookie (path pinned to the refresh endpoint, `Secure` adapts to TLS); transport TLS terminated at the deployment layer (backend config or nginx) |
| **Backup & recovery** | A `backup` task type can be scheduled by cron as a trigger, but the worker-side executor is still a placeholder (logs only, no pg_dump); land real backups in DB-side tooling first |
| **Frontend security** | Each edition ships `scripts/deploy/nginx.conf` delivering X-Frame-Options / HSTS / Content-Security-Policy headers in production; the react edition also injects a CSP `<meta>` into `index.html` at build time, so the protection survives a web-server swap |

> **Note**: MLPS assessment covers non-software aspects too (management systems, physical environment, staffing). This project addresses the technical measures; it supports but does not replace a full MLPS assessment process.

---

## Features

> Every list page (business data and audit logs) supports paginated aggregate export with the current filters applied, as CSV / XLSX (up to 10k rows). For backend implementation coverage per module, see [Current Status](#current-status).

### Organization & Permissions

| Feature | Description |
|------|-----|
| User management | Manage and query users with advanced search and department-linked user listing; enable/disable users, set/unset supervisors, reset passwords, assign multiple roles, departments and supervisors, one-click login as a user |
| Tenant management | Manage tenants; creating a tenant auto-initializes its department, default role and admin. Supports plan assignment, enable/disable, one-click login as the tenant admin, and a tenant recycle bin (deletes land there; a platform gate governs view / restore / purge, with purge cascading across the domain) |
| Plans & quotas | Manage tenant subscription plans and resource quotas (module whitelists, usage caps), with full CRUD for plans and quota items |
| Role management | Manage roles and role groups with role-linked user listing; menu authorization, row-level data ranges (five tiers / custom org-unit sets), field-level permissions (blacklisted field sets), batch employee add/remove; parent–child role permission inheritance (a child's set must stay within the parent's grant, both directions realigned, cycle-guarded along the parent chain) |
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
| Online sessions | View current online sessions (user, tenant, client type, login IP, User-Agent, device ID, login time) with keyword filtering, paging and per-session force logout |
| Service monitoring | Read-only runtime metrics (CPU cores, memory, threads, uptime, etc.) with auto refresh |
| Scripting system | Script-level plugin system (Lua / JavaScript, database as source of truth, changes take effect immediately): entity lifecycle hooks (before can veto / after async), scheduled tasks, outbound HTTP (fail-closed domain whitelist), dry runs and execution logs |
| Parameter management | Key-value management of platform-wide system parameters (distinct from business dictionaries); built-in parameters seeded at startup, protected from deletion; read by services through a cached accessor; changes broadcast via Redis pub/sub to invalidate caches across instances |
| Machine credentials (AK/SK) | Tenant-level AccessKey / SecretKey management: one-time Secret display at creation, enable/disable, deletion and rotation (old Secret invalidated immediately); AK/Secret can be exchanged for a tenant-scoped machine JWT (machine role, access-token only) at a rate-limited endpoint (per IP + AK) |
| BI dashboards | Manage dashboards / big-screen boards / templates produced by the designer: designer schema passed through verbatim, codes unique per tenant, updates carry optimistic-lock version checks, built-in templates are undeletable and one-click copy derives tenant assets; baseline templates seeded at startup |
| Print templates | Print template management + server-side PDF rendering: the frontend kernel produces the final document HTML and the backend prints it via a local Chrome/Edge (`CHROME_PATH` detection / Edge fallback) at zero margins — "what you preview is what you get"; the backend neither re-layouts nor parses the template |
| Monitoring alerts | Metric threshold alert rules (threads / memory / DB connections / DB reachability / Redis capacity) with manual on-demand evaluation; alert→recovery paired notifications, cooldown-throttled re-notifications while a breach persists, and firing state survives collection-failure runs (jitter is not recovery) |
| System task inspection | Read-only inspection of system-resident tasks: scheduler entries (cron / last / next enqueue) plus per-task-type queue status and recent failure details; answers with an empty surface instead of an error when the worker has never started |
| AI assistant | LLM provider management (OpenAI-compatible / local models, API keys encrypted at rest + masked display), conversations and messages, knowledge base (document chunking with vectorized ingestion, pgvector cosine retrieval), agent apps (a five-node graph engine: start / knowledge / llm / condition / end, with templates, condition expressions, execution traces and token usage persisted), content generation (four scenarios), usage ledger and monthly summaries; NL2SQL smart query is explicitly NOT_IMPLEMENTED (the four-layer read-only guard chain is incomplete, so generated SQL is not executed) |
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
| Data logs | Data access log listing with lexically sanitized SQL and automatic extraction of involved tables and data classifications (**the read surface is in place; the collection surface is not wired**, so the list is currently empty) |
| Permission logs | Permission change log listing with operator, target object and reason, retaining request snapshots |
| Policy evaluation logs | Policy evaluation log listing with each authorization decision and its evaluation context, traceable via trace_id |
| Redis cache monitor | Read-only Redis INFO, DBSIZE and slow log viewer; no write operations |

### Personal Center

| Feature | Description |
|------|-----|
| Personal center | View and edit profile, last login info, password change, email binding / rebinding (verification-code checked) |
| My active sessions | View your own online sessions (login IP, device, login time); the current session is display-only, the rest can be logged out individually |

---

## Project Structure

```text
rushwind-admin/
├── backend/
│   ├── crates/
│   │   ├── auth/                   # the auth gate (framework crate; statuses pinned as literals, equivalence guard lives in the app)
│   │   └── biz-proto-build/        # the contract build engine (manifest_dir/api layout, one pool, many faces)
│   ├── testbed/
│   │   └── admin-diff/             # the URL-driven differential harness (parity vs the Go reference; corpus/exemptions/compose alongside)
│   ├── sql/                        # demo data SQL (default data is seeded at startup — don't look in sql/ for seeds)
│   └── apps/
│       └── admin/                  # the one product application: one crate, one binary
│           ├── api/                # the app's contract workspace (one buf.yaml + one buf.lock)
│           │   ├── protos/         #   the admin contract tree (upstream sync landing, MANIFEST gate)
│           │   ├── fork/protos/    #   the fork's module contract trees (fork-owned, freely edited)
│           │   ├── sync-protos.sh  #   contract sync & verification script
│           │   └── gen-artifacts.sh#   fork-face TS client and OpenAPI artifact generation
│           ├── configs/            # the five runtime yaml files (server/auth/data/oss/logger, applied on disk read)
│           ├── src/
│           │   ├── main.rs         #   assembly: migrations → seeds → route packs → cron/sse/tasks (four lines per module)
│           │   ├── proto/          #   the contract face (generated: types / pool / per-face gen)
│           │   ├── admin/          #   the upstream sync landing: services + data layer + route edge + audit (fork reads, never writes)
│           │   └── modules/        #   everything the fork owns (copy-rename the template to start)
│           └── tests/              #   wire-contract guards + module guards + equivalence guards
├── frontend/
│   ├── README.md                   # frontend directory notes (zero-change contract and snapshot discipline)
│   └── admin/                      # the pick-one frontends (react / vue-element / vue-vben, snapshots + dual manifests)
│       └── brand/                  # brand overlay (logo / favicon / sign-in art and copy)
├── docs/                           # project docs (tutorial / doc index / logging / binding-spec / development-plan / operator-matrix / brand / diagrams / screenshots)
├── .github/workflows/              # CI (contract sync gate + three frontend snapshot gates + fmt / clippy / test)
├── CONTRIBUTING.md                 # contributing guide (contract sync conventions, ownership rules, commit conventions)
├── SECURITY.md                     # security policy and vulnerability reporting
└── LICENSE                         # MIT
```

Ownership in one line: **upstream sync lands ONLY in `src/admin/` and `api/protos/`; everything you write lives in `src/modules/`, `api/fork/protos/`, and the assembly lines in `main.rs`.**

---

## Architecture

### The contract-driven generation chain

Protobuf is the single API contract: routes, the error-status table, service interfaces, mount glue are deterministically generated from the contract at build time, and the TypeScript clients are produced from the same contract by `api/gen-artifacts.sh` — fork-face artifacts are committed while the admin face is compatibility-checked against the upstream snapshot. The repo contains not a single hand-written route; change the contract once and the backend plus all three clients move together.

```text
backend/apps/admin/api/protos/   proto contract, admin tree (single source of truth, MANIFEST gate, never hand-edited)
backend/apps/admin/api/fork/     proto contracts of the fork's module trees (fork-owned, freely edited)
        │  ONE buf workspace compiles ONE annotated descriptor (one pool, one type per package)
        ▼
backend/apps/admin               generated by build.rs at build time (the crate::proto face)
        ├── ROUTES route table (additional_bindings included)
        ├── error-status table (reason → HTTP status mappings)
        ├── service traits + mount glue
        └── protojson codec (pinned by golden tests)
        ▼
backend/apps/admin/src/admin/    hand-written service implementations hung on the generated traits (the upstream sync landing)
backend/apps/admin/src/modules/  the fork's business modules (copy-rename the template to start)
frontend/admin/fork/             fork TS client + OpenAPI artifacts (generated by gen-artifacts.sh, not an upstream snapshot)
```

### Path of a request

```text
browser → edge (CORS / request budget) → binding layer (protojson body + form query; a bad bind is a 400, before any auth)
        → auth gate (JWT RS256 verify + Redis session check → tenant check → authz evaluation)
        → generated handler → Service (business logic) → Repo (query predicates derived from the Viewer)
        → storage-layer tenant rules (platform view sees all / tenant view forces tenant_id / system view bypasses) → PostgreSQL
```

None of these cross-cutting pieces live in business code: authentication is in the auth gate, row-level isolation in Viewer-derived query predicates, field-level permissions in response trimming, and the six audit categories in the middleware layer. Business code never sees them, but every request goes through them.

### One lifecycle, four transports

| Channel | Port | Purpose |
|------|------|------|
| REST | :7788 | all management-plane routes |
| SSE | :7789 `/events` | server push for internal messages / notifications; streams are ownership-checked per user and connections authenticate independently |
| Task worker | — (no listening port) | consumes the Postgres queue: message broadcast fan-out, task-system jobs (`backup` / `broadcast_message` / `script_task` currently only record the trigger and payload) and other async jobs |
| cron producer | — (no listening port) | periodic job delivery: tenant expiry scans, audit archiving, sys_tasks-driven user jobs |

### Generated vs. hand-written code

| Location | Produced by | Hand-editable |
|------|---------|---------|
| `backend/apps/admin/api/protos/**` | synced from the contract source by `sync-protos.sh` (MANIFEST gate) | ❌ re-sync after changing the source |
| `backend/apps/admin/api/fork/protos/**` | the fork's own contract trees | ✅ the modules' contract side |
| `backend/apps/admin/src/proto` generated face | deterministically regenerated by `build.rs` at build time | ❌ |
| frontend `src/api/generated/**` | TypeScript clients generated from the contract | ❌ |
| `backend/apps/admin/src/admin/services/**`, `backend/apps/admin/src/admin/data/**` | hand-written business logic and data layer (the upstream sync landing) | fork reads, never writes |
| `src/modules/**` | the fork's business modules | ✅ |

For a layer-by-layer walkthrough see [Tutorial chapter 1: architecture overview](./docs/tutorial/01-architecture-overview.md).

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

**In progress**

- Outbound delivery: EXT channel senders are missing; periodic alert scans and transactional emails rendered in each user's preferred language are not done
- SSE push: the message-management send side is wired; the notification-rule / alert-trigger side and fan-out over the broadcast queue are not
- Audit retention: the data-access collection surface is not wired (table and read surface are in place); archive export and expiry purge are placeholders
- Backup executor: the `backup` task type can be created and scheduled by cron, but the worker does not run a real backup
- File uploads into the knowledge base (UploadDocFile)

---

## Screenshots

<table>
    <tr>
        <td><img src="./docs/screenshots/console-login.png" alt="Sign-in screen"/></td>
        <td><img src="./docs/screenshots/console-dashboard.png" alt="Dashboard"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/console-users.png" alt="User management"/></td>
        <td><img src="./docs/screenshots/console-menus.png" alt="Menu management"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/console-op-audit.png" alt="Operation audit log"/></td>
        <td><img src="./docs/screenshots/console-online.png" alt="Online sessions"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/swagger-ui.png" alt="Built-in Swagger UI"/></td>
        <td><img src="./docs/screenshots/redoc.png" alt="Built-in ReDoc"/></td>
    </tr>
</table>

---

## Related Projects

- **[rushwind](https://github.com/tx7do/rushwind)** — the RushWind framework monorepo: http / http-binding / authn / transport-axum / gen-http crates, plus the approval-flow engine core rushwind-flow (zero third-party dependencies)
- **[rust-utils](https://github.com/tx7do/rust-utils)** — Rust utility library (`query_parser`, etc.)

---

## Community & Contribution

Contributions to RushWind Admin are welcome. These documents cover how to contribute code, report issues and file security vulnerabilities:

- [Contributing Guide](./CONTRIBUTING.md) — dev environment, contract sync conventions, ownership rules, commit conventions and the PR process
- [Security Policy](./SECURITY.md) — vulnerability reporting process and scope
- [Documentation Index](./docs/README.md) — entry point to the tutorial and reference layers
- Release notes: [v0.3.0](./docs/release-notes/RELEASE-NOTES-v0.3.0.md) · [v0.2.0](./docs/release-notes/RELEASE-NOTES-v0.2.0.md) · [v0.1.0](./docs/release-notes/RELEASE-NOTES-v0.1.0.md)

## Commercial Support

This project is open source under MIT and free to use — that will not change. Docs, the demo and Issues are open to everyone.

Beyond that, if you are evaluating it for an enterprise project, there is a faster route than grinding through the docs: talk to the maintainer. What can be taken on:

- **Private deployment**: end-to-end provisioning, tuning and upgrade plans across middleware, backend and frontend
- **MLPS 2.0 adaptation**: the built-in audit logs, MFA and password policies are designed against MLPS 2.0 technical requirements; landing consulting is available (it does not replace the assessment itself)
- **Custom business modules**: tailor-made modules on top of the scaffold (backend + any one of the three frontends)
- **On-prem AI**: private deployments of knowledge-base RAG (pgvector + local models) and other AI capabilities

Bug reports, feature requests and usage questions belong in [Issues](../../issues) — public discussion helps more people; business needs such as private deployment or custom development go through Contact below.

## Contact

- WeChat: `yang_lin_bo` (note: `rushwind-admin`)
- Official site: <https://www.gowind.cloud/rushwind/intro.html#_1-3-rushwind-admin-%E4%BC%81%E4%B8%9A%E7%BA%A7%E5%90%8E%E5%8F%B0>

## Acknowledgements

[![JetBrains](https://resources.jetbrains.com/storage/products/company/brand/logos/jb_beam.svg)](https://jb.gg/OpenSource)

Thanks to JetBrains for providing free open-source licenses.

## Star History

<a href="https://www.star-history.com/?repos=tx7do%2Frushwind-admin&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&legend=top-left" />
 </picture>
</a>

<div align="center">

**"Swift as the wind."** — Sun Tzu, *The Art of War* (「其疾如風」)

</div>
