<div align="center">

<img src="docs/brand/rushwind-icon.svg" width="120" alt="RushWind Admin · 疾风" />

# RushWind Admin · 疾风

**开箱即用的企业级管理脚手架：Rust 后端 + 三选一前端（Vue3 Vben / Vue3 Element Plus / React19 Antd）**

[![License](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.81+-DEA584?logo=rust)](https://www.rust-lang.org/)
[![Vue](https://img.shields.io/badge/Vue-3.x-4FC08D?logo=vuedotjs)](https://vuejs.org/)
[![React](https://img.shields.io/badge/React-19.x-61DAFB?logo=react)](https://react.dev/)
[![Docker](https://img.shields.io/badge/Docker-Ready-2496ED?logo=docker)](https://www.docker.com/)
[![last commit](https://img.shields.io/github/last-commit/tx7do/rushwind-admin?label=last%20commit&color=8A8A2E)](https://github.com/tx7do/rushwind-admin/commits)
[![codecov](https://codecov.io/gh/tx7do/rushwind-admin/graph/badge.svg)](https://codecov.io/gh/tx7do/rushwind-admin)
[![PRs Welcome](https://img.shields.io/badge/PRs-Welcome-2EA043)](https://github.com/tx7do/rushwind-admin/pulls)

[English](./README.md) | **中文** | [日本語](./README.ja-JP.md)

</div>

---

## 30 秒看懂核心架构

<div align="center">
  <img src="./docs/diagrams/core-architecture.zh-CN.svg" width="960" alt="核心架构图：Protobuf 契约在构建期生成路由表、服务 trait、错误状态表和 TypeScript 客户端；Rust 单二进制承载 REST、SSE、任务 worker 与 cron；请求依次经过绑定层、鉴权门、生成 handler、Service、Repo；数据层按平台 / 租户 / 系统三态视图派生查询谓词做多租户隔离，落到 PostgreSQL、Redis、MinIO；前端为 React、Vue Element Plus、Vue Vben 三选一" />
</div>

四个要点：**契约**是唯一事实源，**后端**是一个 Rust 二进制，**隔离**落在数据层，**前端**三选一。逐层拆解见[架构](#架构)与[教程第一章：架构全景](./docs/tutorial/01-architecture-overview.md)。

---

## 项目亮点

- **前端三选一，不是三合一**：`Vue3 Vben`（Ant Design Vue）、`Vue3 Element Plus`、`React19 Antd` 是同一套后端的**三个并列实现**，为的是让用不同技术栈的团队都能拿到自己顺手的那一套——**每个团队只取一套，一次部署只跑一套**。三端各自独立包根、独立部署脚本、互不依赖，选定后另外两个目录可以直接删
- **企业级 RBAC**：支持多租户、多角色、多部门、菜单/按钮/数据级权限控制（策略存库、`ResetPolicies` 热更，策略引擎形态可切换：内置求值器 / OPA `rbac.rego`）
- **契约驱动的全链路代码生成**：Protobuf 是唯一 API 契约——构建期确定性生成路由表、错误状态表、服务 trait 与挂载胶水，仓库里没有一条手写路由；TypeScript 客户端由同一契约生成。契约改一处，后端与三端客户端同时生效
- **安全与等保合规**：按等保 2.0 技术要求内置六类审计日志、口令策略三件套、TOTP MFA、口令应用层加密、动态 RBAC 与多租户隔离，详见[安全与等保合规](#安全与等保合规)
- **生产就绪**：JWT RS256 鉴权、统一四字段错误信封、CORS、SSE 消息推送、异步任务队列、Swagger / ReDoc 文档服务、Docker 部署脚本
- **可观测开箱即用**：插件化多路日志输出（stdout / 文件 / 数据库 / fluent / HTTP / 归档）、请求 ID 关联、进程级 panic 上报
- **审批流引擎**：令牌状态机 + 图遍历 + 网关 / 子流程语义的独立引擎内核（[rushwind-flow](https://github.com/tx7do/rushwind)，零第三方依赖），设计器定义、发布校验、转办 / 加签、委托、超时催办升级全链落地，见[审批流](#审批流)

### 为什么是三套前端

**因为不同团队的技术栈不一样——而不是为了服务“同时需要 React 和 Vue 的某一个团队”。** 一套后端、一份接口契约、三种前端实现，各拿顺手的那套；三套都维护到可用是**上游**的成本，你只维护选中的一套，另外两个目录删掉即可。

---

## 从这里开始

- **想系统上手**：读 [文档索引](./docs/README.md)——文档分**教程层**（[渐进教程](./docs/tutorial/README.md) 10 章：从空环境走到独立开发业务模块、审计合规、安全部署上线）与**参考层**（每个子系统的唯一权威说明）两层，索引里按你的角色（全栈采用者 / 后端 / 前端 / 运维与安全）标好了推荐阅读路径。
- **想先看到它跑起来**：往下依次是[演示地址](#演示地址)与[快速开始](#快速开始)。

---

## 代码仓库

| 平台 | 地址 |
|------|------|
| GitHub | <https://github.com/tx7do/rushwind-admin> |

---

## 演示地址

三个地址是同一套后端能力的三个并列演示——**逐个点开对比，你只会要其中一套**：

| 前端版本 | 演示地址 |
|---------|--------|
| Vue3 Vben | <https://vben.admin.gowind.cloud> |
| Vue3 Element Plus | <https://ele.admin.gowind.cloud> |
| React | <https://react.admin.gowind.cloud> |

- 后端 Swagger：<https://api.demo.admin.gowind.cloud/docs/>
- 默认账号密码：`admin` / `Abcd@1234`

---

## 快速开始

### 环境要求

| 工具 | 版本 |
|------|------|
| Rust | stable（workspace `rust-version = 1.81`），需带 rustfmt / clippy 组件 |
| buf | 最新版，**必须在 PATH 上**（注解闭包由 `buf build` 编译）：`curl -fsSL https://buf.build/install.sh \| sh`，或 [GitHub releases](https://github.com/bufbuild/buf/releases) 单二进制 |
| bash | 运行同步 / 台架脚本（Windows 推荐 Git Bash） |
| Docker | 20.0+（本地中间件） |
| Node.js | `^20.19.0 \|\| >=22.12.0`——三端 `engines` 的交集由 vue-element 决定（vue-vben 只要求 `>=20.11.0`）。**21.x 不满足**，20.18 及以下也不满足 |
| pnpm | `>= 10.0.0`（vue-vben 另用 `packageManager` 钉死 `pnpm@11.18.0`：启用 corepack（`corepack enable`）即自动切换） |

### 依赖解析

框架与工具库依赖（RushWind 框架、rust-utils）以 Git 依赖按 revision 钉死，clone 本仓即可构建，无需兄弟仓。仅当需要本地迭代框架仓时，才将 `rushwind/` 克隆到同级目录，并通过 workspace 的 `[patch]` 段临时指向本地路径（框架贡献者工作流）。

> ⚠️ **Windows 必读**：JWT 引擎链会传递到 `aws-lc-sys`，它在 Windows MSVC 上从源码构建要走 NASM 汇编。本机没装 NASM 时构建会失败在它的 build script 处。把 `AWS_LC_SYS_PREBUILT_NASM=1` 前置到每个 cargo 命令（或写进用户级环境变量）即可：Git Bash 下 `export AWS_LC_SYS_PREBUILT_NASM=1`，PowerShell 下 `$env:AWS_LC_SYS_PREBUILT_NASM = "1"`。另外中间件地址一律写 `127.0.0.1`，不要写 `localhost`（会优先解析成 `::1`，表现为连接池超时的假象）。

### 起本地中间件

后端启动即连接 PostgreSQL 与 Redis，缺任一样启动即退出；MinIO 是软依赖——没有 oss 配置时对象存储面不启用，服务照常启动（文件服务落本地磁盘镜像）：

```shell
docker run -d --name rw-pg    -p 5432:5432 -e POSTGRES_PASSWORD='*Abcd123456' -e POSTGRES_DB=rushwind_admin postgres:16
docker run -d --name rw-redis -p 6379:6379 redis:7 redis-server --requirepass '*Abcd123456'
docker run -d --name rw-minio -p 9000:9000 -e MINIO_ROOT_USER=root -e MINIO_ROOT_PASSWORD='*Abcd123456' minio/minio server /data
```

凭据刻意与仓内 yaml 的默认值逐字一致，下面的环境变量覆盖只有地址是“新信息”。Redis 的 `--requirepass` 不能省：配置带密码，无密码的 Redis 会答 WRONGPASS/NOAUTH。

> 仓里另有一份 `backend/testbed/docker-compose.yml`——**那是差分回归台架的栈，不是本地开发栈**：它拉起 pg/redis/minio 加上 Go 参照后端，且三件基础设施一律不发布宿主端口，拿它喂本地开发后端只会得到连接超时。

### 后端启动

> 后端的配置在 `backend/apps/admin/configs/`（`server.yaml` / `auth.yaml` / `data.yaml` / `oss.yaml` / `logger.yaml`，**运行时读盘，改完重启即生效**）。yaml 里的中间件地址写的是容器主机名，本机直跑必须用环境变量覆盖地址（凭据沿用）：

```shell
cd backend

export AWS_LC_SYS_PREBUILT_NASM=1   # 仅 Windows 需要
export RUSHWIND_DATABASE_SOURCE="postgres://postgres:*Abcd123456@127.0.0.1:5432/rushwind_admin?sslmode=disable"
export RUSHWIND_REDIS_ADDR="127.0.0.1:6379"
export RUSHWIND_REDIS_PASSWORD="*Abcd123456"
export RUSHWIND_OSS_ENDPOINT="127.0.0.1:9000"

cargo run -p admin   # 二进制 admin，监听 REST :7788 + SSE :7789（业务模块面同进程）
```

- `RUSHWIND_DATABASE_SOURCE` 必须是 URL 形态（sqlx 不认 libpq 的 key=value 串），本机开发库追加 `?sslmode=disable`
- 配置目录可用 `RUSHWIND_CONFIG_DIR` 指定（设了就权威，目录里没有 `data.yaml` 直接启动失败）
- `configs/jwt_public_key.pem` 与 `auth.yaml` 内的密钥为**演示密钥**，生产部署必须更换
- 首次构建需数分钟；**启动到监听约 24–50 秒属正常**——启动序列包含迁移与种子（幂等），随后 REST（:7788）+ SSE（:7789，`/events`）+ 任务 worker + cron 四个 transport 一并起
- 全部环境变量清单、启动序列逐步与常见报错对照见[教程第 2 章](./docs/tutorial/02-get-it-running.md)

### 验证后端

```shell
# 门控路由未带令牌 → 统一四字段错误信封（code/reason/message/metadata）
curl -s http://127.0.0.1:7788/admin/v1/users
#   {"code":401,"reason":"UNAUTHORIZED","message":"missing bearer token",...}

# OpenAPI 规格（契约构建产物，内嵌；文档端点免鉴权）
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:7788/q/openapi.yaml

# SSE 通道无令牌探活 → 401：服务在线、门在工作（这正是预期形态）
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:7789/events
```

浏览器打开 <http://127.0.0.1:7788/q/swagger-ui> 或 `/q/redoc`——由 `server.yaml` 的 `enable_swagger` / `enable_redoc` 开关控制。

### 契约同步

proto 契约由脚本从上游契约源同步进本仓，并加 MANIFEST 校验门防止手改：

```shell
bash backend/apps/admin/api/sync-protos.sh          # 同步 proto 并重建 MANIFEST
bash backend/apps/admin/api/sync-protos.sh --check  # 校验门（与 CI 一致）
```

同步源的默认路径与覆盖方式见脚本头部说明。**不要手改** `backend/apps/admin/api/protos/`。

### 质量门

```shell
cd backend
cargo fmt -p auth -p admin -p admin-diff -p biz-proto-build -- --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
bash apps/admin/api/sync-protos.sh --check          # 契约同步校验门
```

四道门与 CI 一致（ubuntu + windows 矩阵）。CI 另有三道前端快照门（`bash frontend/admin/sync-frontend.sh <react|vue-element|vue-vben> --check`）与 fork 面生成物门（`bash backend/apps/admin/api/gen-artifacts.sh --check`）。提交前本地全绿是贡献前提。

### 前端启动

前端统一存放于 `frontend/admin` 目录。**下表与下面的启动命令都是"三选一"**：任选你团队顺手的一套执行即可（三套的依赖安装命令都是 `pnpm install`）：

| 前端版本 | 目录 | 启动命令 | 端口 |
|---------|------|---------|------|
| React | `frontend/admin/react` | `pnpm dev` | 15888 |
| Vue Element | `frontend/admin/vue-element` | `pnpm dev` | 15777 |
| Vue Vben | `frontend/admin/vue-vben` | `pnpm dev` | 15666 |

```shell
# 三选一：先 cd 进你选的那一端，再装依赖、再启动。
# 仓库根目录和 frontend/admin/ 下都没有 package.json，
# 在这两处跑 pnpm install 只会得到 ENOENT 报错。
cd frontend/admin/react
pnpm install
pnpm dev                    # 端口 15888

# 换成另外两端：
cd frontend/admin/vue-element && pnpm install && pnpm dev            # 端口 15777
cd frontend/admin/vue-vben   && pnpm install && pnpm dev             # 端口 15666
```

浏览器打开对应端口，用种子管理员 **`admin` / `Abcd@1234`** 登录（租户编号留空 = 平台登录）。三端 dev 代理默认已指向 `127.0.0.1:7788` 且不 rewrite（后端路由自带 `/admin/v1` 前缀），SSE 直连 `:7789/events` 不走代理。

---

## 技术栈

<table>
<tr><th>层级</th><th>技术</th></tr>
<tr><td><strong>后端框架</strong></td><td><code>Rust</code>（edition 2021 / MSRV 1.81） · <code>RushWind</code> 框架 · <code>axum 0.8</code> · <code>tokio</code></td></tr>
<tr><td><strong>契约链</strong></td><td><code>Protobuf</code> · <code>buf + protox</code> · <code>prost / prost-reflect / pbjson</code> · <code>rushwind-gen-http</code>（路由生成）</td></tr>
<tr><td><strong>存储层</strong></td><td><code>SeaORM</code> · <code>PostgreSQL</code> · <code>Redis</code>（会话 / 验证码 / 发布订阅） · <code>MinIO</code>（S3 兼容对象存储）</td></tr>
<tr><td><strong>认证授权</strong></td><td><code>JWT RS256</code>（rushwind-authn-jwt） · <code>动态 RBAC</code>（策略存库，<code>ResetPolicies</code> 热更，内置求值器 / OPA）</td></tr>
<tr><td><strong>实时通信</strong></td><td><code>SSE</code>（服务端推送） · Postgres 异步任务队列（worker + cron 生产者）</td></tr>
<tr><td><strong>可观测</strong></td><td>插件化多路日志（stdout / 文件 / 数据库 / fluent / HTTP / 归档） · <code>RUST_LOG</code> 过滤 · 请求 ID 关联</td></tr>
<tr><td><strong>前端</strong></td><td><strong>三选一</strong>——下面三行是并列选项，各取其一，不需要同时采用</td></tr>
<tr><td><strong>Vue Vben 版</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Ant Design Vue</code> · <code>Vben Admin</code></td></tr>
<tr><td><strong>Vue Element 版</strong></td><td><code>Vue 3</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Element Plus</code>（轻量纯净版）</td></tr>
<tr><td><strong>React 版</strong></td><td><code>React 19</code> · <code>TypeScript</code> · <code>Vite</code> · <code>Zustand</code> · <code>Ant Design V6</code>（无 UMI）</td></tr>
<tr><td><strong>部署运维</strong></td><td><code>Docker</code> · <code>Nginx</code>（CSP / X-Frame-Options / HSTS 下发） · <code>Swagger UI / ReDoc</code></td></tr>
<tr><td><strong>质量门禁</strong></td><td><code>cargo fmt / clippy / test</code> · 契约同步门 · 前端快照门 · <code>GitHub Actions</code>（ubuntu + windows 矩阵）</td></tr>
</table>

---

## 安全与等保合规

本项目的安全能力参照《网络安全等级保护 2.0》（二级/三级）技术要求设计，面向企业高隐私私有化部署场景开箱即用：

| 等保技术要求 | 落地实现 |
|------------|---------|
| **安全审计** | 六类审计日志（登录 / 操作 / API / 数据访问 / 权限变更 / 策略评估），记录客户端 IP 与请求号（`x-request-id` 三级回退）。留存口径：审计行只增不删（租户删除时 wipe 除外），归档作业面已接线（每日 03:30 `audit_log_archive`）——**超期导出与清理目前是占位实现**，容量规划按“审计表无限增长”估算 |
| **身份鉴别** | 口令复杂度（≥8 位、小写/大写/数字/符号四类取三）、历史口令复用检查（默认近 3 条）、口令有效期（默认 90 天），阈值经「参数管理」平台参数调整；TOTP 多因素认证（MFA）；渐进式图形验证码；登录失败限流（IP + 用户名双维度）；可配置登录限制策略 |
| **访问控制** | 动态 RBAC 权限引擎，角色—权限—接口映射存于数据库，权限变更经 `ResetPolicies` 即时热更新生效；菜单/按钮级权限控制，角色级行数据权限范围与字段级权限（黑名单字段自响应裁剪）；每次鉴权判定落策略评估日志可追溯 |
| **多租户隔离** | 存储层数据隔离：读查询自动注入租户过滤，写入防伪造租户、更新/删除强制租户谓词（跨租户变更命中 0 行）；租户请求按 `(path, method)` 经 Api 表 fail-closed 校验（缺权限点即拒绝）；套餐模块白名单与到期只读策略 |
| **数据保密性** | 登录口令应用层 RSA 信封加密传输、bcrypt 哈希存储；JWT RS256 非对称签名；refresh token 走 HttpOnly Cookie（路径钉死在刷新端点，`Secure` 随 TLS 自适应）；传输层 TLS 由部署层启用（后端配置或 nginx 终止） |
| **数据备份恢复** | 任务系统有 `backup` 任务类型可挂 cron 作触发入口，但 worker 侧执行器目前是占位（只记日志不跑 pg_dump）；生产备份请先落在 DB 侧工具 |
| **前端安全** | 三端各自附带 `scripts/deploy/nginx.conf`，生产侧下发 X-Frame-Options / HSTS / Content-Security-Policy 响应头；react 端另在构建期向 `index.html` 注入 CSP `<meta>`，换掉 web server 也仍有一层防护 |

> **说明**：等保测评除技术要求外，还包含管理制度、物理环境、人员组织等非软件范畴的内容。本项目覆盖的是技术措施部分，可为私有化部署的等保测评准备提供直接支撑，但不能替代完整的等保测评流程。

---

## 功能列表

> 各列表页（业务数据与审计日志）均支持按当前筛选条件分页聚合导出，格式可选 CSV / XLSX（上限 1 万行）。后端各模块的实现覆盖情况见[当前进度](#当前进度)。

### 组织与权限

| 功能 | 说明 |
|------|-----|
| 用户管理 | 管理和查询用户，支持高级查询和按部门联动用户，用户可禁用/启用、设置/取消主管、重置密码、配置多角色、多部门和上级主管、一键登录指定用户等功能 |
| 租户管理 | 管理租户，新增租户后自动初始化租户部门、默认角色和管理员。支持配置套餐、禁用/启用、一键登录租户管理员、租户回收站（删除即入回收站，平台门禁查看/恢复/彻底清除，purge 全域级联）功能 |
| 套餐与配额管理 | 管理租户订阅套餐及其资源配额（如模块白名单、用量上限），支持套餐与配额项的增删改查 |
| 角色管理 | 管理角色和角色分组，支持按角色联动用户，设置菜单授权、数据权限范围（五档 / 自定义组织单元集）与字段级权限（黑名单字段集），批量添加和移除员工；支持父子角色权限继承（子角色权限集必须落在父角色已授予集合内，改父/改权双向重对齐，沿父链防环） |
| 权限管理 | 管理权限分组、菜单、权限点，支持树形列表展示 |
| 组织管理 | 管理组织，支持树形列表展示 |
| 职位管理 | 用户职务管理，职务可作为用户的一个标签；支持 Excel 导入（客户端模板下载、逐行走既有创建接口、行级错误回报，所属组织列按组织名称精确匹配回填组织单元） |
| 菜单管理 | 配置系统菜单，操作权限，按钮权限标识等，包括目录、菜单、按钮；支持菜单同步（三端齐备，事务化清空重建或增量合并两种模式，合并模式按全路径匹配原位更新并保留既有菜单 ID 与角色授权） |

### 系统功能

| 功能 | 说明 |
|------|-----|
| 接口管理 | 管理接口，支持接口同步功能，主要用于新增权限点时选择接口，支持树形列表展示、操作日志请求参数和响应结果配置 |
| 字典管理 | 管理数据字典大类及其小类，支持按字典大类联动字典小类、服务端多列排序、数据导入和导出 |
| 任务调度 | 管理和查看任务及其任务运行日志，支持任务新增、修改、删除、启动、暂停、立即执行 |
| 文件管理 | 管理文件上传，支持文件查询、上传到 OSS 或本地、下载、复制文件地址、删除文件、图片支持查看大图功能 |
| 登录策略 | 管理登录限制策略，配置目标用户的限制类型、限制方式、限制值与限制原因 |
| 账号登录 | 支持用户名 / 邮箱 / 手机号多标识登录，可叠加图形验证码、登录策略与 TOTP 多因素认证；支持 OIDC 单点登录（SSO_OIDC_* 环境开启，discovery 缓存 + state 单次防重放 + 邮箱映射本地账号，可自动预置）与租户白标查询（登录前按租户编号取名称 / Logo，未命中与未配置同样回答防枚举） |
| 多因素认证（MFA） | 基于 TOTP 的多因素认证，含登录挑战、个人中心绑定管理，以及管理员救援重置用户 MFA 的解锁路径 |
| 找回密码 | 绑定邮箱验证码找回密码：验证码 10 分钟单次有效、重置成功即吊销全部会话，静默处理防用户枚举 |
| 通知渠道 | 管理通知渠道（EMAIL / WEBHOOK / SMS 与 39 个 EXT 扩展渠道），扩展渠道配置整包按 schema 动态渲染（敏感字段加密落库、回显脱敏、留空保留），测试发送前按类型做配置在场预检 |
| 通知模板 | 平台全局 `{{var}}` 占位模板管理，编码全局唯一，支持按变量集试渲染（未识别占位符按名报错） |
| 通知偏好 | 用户自助静音时段（支持跨零点窗口）与站内信分类退订，读写锚定为当前操作人 |
| 在线用户 | 查看当前在线会话（用户、租户、客户端类型、登录 IP、User-Agent、设备 ID、登录时间），支持关键词过滤、分页与单会话强制下线 |
| 服务监控 | 只读展示服务运行时指标（CPU 核数、内存、线程数、运行时长等），自动刷新 |
| 脚本系统 | 脚本级插件系统（Lua / JavaScript，数据库为事实源，管理页增改即时生效）：实体生命周期钩子（before 可否决 / after 异步）、定时任务、HTTP 出站（域名白名单 fail-closed）、试运行与执行日志 |
| 参数管理 | 平台全局系统参数的键值管理（区别于业务字典），内置参数启动时播种、禁删可改；服务侧经缓存 accessor 读取，多实例部署下参数变更经 Redis 发布订阅广播失效各实例缓存 |
| 机器凭证（AK/SK） | 租户级 AccessKey / SecretKey 管理：创建时 Secret 一次性展示，支持启停、删除与密钥轮换重置（轮换后旧 Secret 立即失效）；AK / Secret 可经令牌交换端点换取租户作用域机器 JWT（machine 角色、仅签发 access 令牌），交换端点按 IP + AK 接入尝试限流 |
| BI 仪表盘 | 管理设计器产出的仪表盘 / 大屏 / 模板，设计器 schema 原文透传，编码租户内唯一，更新带乐观锁版本校验，内置模板禁删、复制派生一键成租户资产，启动播种基线模板 |
| 打印模板 | 打印模板管理 + 服务端 PDF 渲染：前端内核产出最终文档 HTML，后端经本机 Chrome/Edge（`CHROME_PATH` 探测 / Edge 兜底）零边距打印，“预览即所得”，后端不重排不解析模板 |
| 监控告警 | 指标阈值告警规则（线程 / 内存 / DB 连接 / DB 连通 / Redis 容量），手动立即评估；告警→恢复成对通知、持续越限按冷却重发、采集失败轮不清 firing 状态（抖动不是恢复） |
| 系统任务巡检 | 系统级常驻任务只读巡检：调度条目（cron / 上次 / 下次入队）+ 各任务类型队列状态与最近失败明细，worker 未起过时回答空面而非报错 |
| AI 助手 | LLM 提供商管理（OpenAI 兼容 / 本地模型，API Key 加密落库 + 脱敏回显）、对话与消息、知识库（文档切片向量化入库、pgvector 余弦检索）、Agent 应用（五节点图编排引擎：start / knowledge / llm / condition / end，模板与条件表达式、执行轨迹与 token 用量落库）、内容生成（四场景）、用量台账与月度汇总；智能问数 NL2SQL 目前显式 NOT_IMPLEMENTED（四重只读护栏链未整链落地，不放行生成 SQL 执行） |
| 语言管理 | 管理系统支持的多语言，配置语言名称、语言代码、本地名称、启用与默认状态 |

### 审批流

| 功能 | 说明 |
|------|-----|
| 流程定义 | 设计器产出的画布 JSON 按租户落库，编码 + 版本唯一；服务端定版本号，强制以草稿创建；草稿独占内容编辑，发布前经引擎校验器全量校验（错误带节点 ID 供画布定位）；ENABLED 定义不可变，改动须新建版本 |
| 申请提交 | 按编码 + 版本取 ENABLED 定义发起，表单数据转为实例变量（网关条件与动态办理人共享该命名空间）；发起前过套餐月配额闸门（`WORKFLOW_INSTANCE`，无配额条目时 fail-open），超限即时通知 |
| 审批办理 | 通过 / 驳回终结或推进实例；转办与被转办人须在职、加签新增审批人并同步落审计与通知；自审自动通过带 64 级级联深度上限 |
| 撤回 | 仅申请人本人可撤回进行中的申请，级联取消全部待办与令牌，终结前先取原待办人列表补发通知 |
| 我的待办 / 已办 / 我发起的 | 三态列表，已办按审批日志、我发起的按实例创建人取数；详情含审批历史与申请表单，按实例查看时仅发起人与参与过审批者可读 |
| 审批委托 | 一人一条委托，受托人须在职、不可指向自身，仅能设置自己的委托 |
| 请假单 | 示例业务：事由必填、起止日期倒置拒绝、跨度上限 366 天，按日历日计天数；审批终结经回调回写单据（校验单据↔实例关联，幂等只动 PENDING），发起即终结的自审窗口靠提交后对账补写回，APPROVED 单据不可删 |
| 超时巡检 | 每小时扫描滞留待办，24h 催办、72h 升级，`reminded_at` / `escalated_at` 防重 |

### 消息与日志

| 功能 | 说明 |
|------|-----|
| 消息分类 | 管理消息分类，支持 2 级自定义消息分类，用于消息管理消息分类选择 |
| 消息管理 | 管理消息，支持按发送范围（全员 / 指定用户）发送与消息撤销，全员广播走异步任务队列投递（断点恢复、幂等），可查看用户是否已读和已读时间 |
| 站内信 | 站内消息管理，支持消息详细查看、删除、标为已读、全部已读功能 |
| 登录日志 | 登录日志列表查询，记录用户登录成功和失败日志，支持 IP 归属地记录 |
| 操作日志 | 操作日志列表查询，记录用户操作正常和异常日志，支持 IP 归属地记录与资源对象定位，查看操作日志详情 |
| API 日志 | API 日志列表查询，记录 API 请求的操作者、请求路径、方法与成功状态，支持 IP 归属地记录 |
| 数据日志 | 数据访问日志列表查询，记录数据访问行为，SQL 词法脱敏，自动提取涉及表名与数据分类（**读面就位，采集面未接线**，列表暂为空） |
| 权限日志 | 权限变更日志列表查询，记录权限变更的操作者、目标对象与原因，留存请求快照 |
| 策略评估日志 | 策略评估日志列表查询，记录每次鉴权判定的结果与评估上下文，支持 trace_id 关联排障 |
| Redis 缓存监控 | Redis 缓存监控，只读展示 Redis INFO、DBSIZE 与慢日志数据，不执行写操作 |

### 个人中心

| 功能 | 说明 |
|------|-----|
| 个人中心 | 个人信息展示和修改，查看最后登录信息，密码修改、邮箱绑定 / 换绑（验证码校验）等功能 |
| 我的活跃会话 | 查看本人当前在线的会话列表（登录 IP、设备、登录时间等），当前会话仅展示不可下线，其余会话可单独下线 |

---

## 项目结构

```text
rushwind-admin/
├── backend/
│   ├── crates/
│   │   ├── auth/                   # 鉴权门（框架 crate：门状态钉字面量，等值守卫在 app 侧）
│   │   └── biz-proto-build/        # 契约构建引擎（manifest_dir/api 布局，单池多 face）
│   ├── testbed/
│   │   └── admin-diff/             # URL 驱动的差分台架（对拍 Go 参考实现；corpus/exemptions/compose 同址）
│   ├── sql/                        # 演示数据 SQL（系统默认数据由服务启动时播种，别在 sql/ 找种子脚本）
│   └── apps/
│       └── admin/                  # 唯一的产品应用：一个 crate，一个二进制
│           ├── api/                # 应用的契约工作区（一个 buf.yaml + 一个 buf.lock）
│           │   ├── protos/         #   admin 契约树（上行同步落点，MANIFEST 校验门）
│           │   ├── fork/protos/    #   fork 模块契约树（fork 自有，自由编辑）
│           │   ├── sync-protos.sh  #   契约同步与校验脚本
│           │   └── gen-artifacts.sh#   fork 面 TS 客户端与 OpenAPI 资产生成
│           ├── configs/            # 运行时配置五 yaml（server/auth/data/oss/logger，读盘生效）
│           ├── src/
│           │   ├── main.rs         #   装配：迁移链→种子→route packs→cron/sse/tasks（每模块四行）
│           │   ├── proto/          #   契约面（生成：类型/池/gen 各 face）
│           │   ├── admin/          #   上行同步落点：服务 + 数据层 + 路由边 + 审计（fork 只读）
│           │   └── modules/        #   fork 自有代码（copy-rename template 起步）
│           └── tests/              #   线契约守卫 + 模板守卫 + 等值守卫
├── frontend/
│   ├── README.md                   # 前端目录说明（零改动兼容契约与快照纪律）
│   └── admin/                      # 三选一前端（react / vue-element / vue-vben，快照 + 双清单门）
│       └── brand/                  # 品牌覆写层（logo / favicon / 登录页插画与文案）
├── docs/                           # 项目文档（教程 tutorial / 索引 README / logging / binding-spec / development-plan / operator-matrix / brand / diagrams / screenshots）
├── .github/workflows/              # CI（契约同步门 + 三道前端快照门 + fmt / clippy / test）
├── CONTRIBUTING.md                 # 贡献指南（契约同步约定、所有权规则、提交规范）
├── SECURITY.md                     # 安全策略与漏洞上报
└── LICENSE                         # MIT
```

所有权规则：**上行同步只落 `src/admin/` 与 `api/protos/`；自己的代码写在 `src/modules/`、`api/fork/protos/` 和 `main.rs` 的装配行里。**

---

## 架构

### 契约驱动的生成链

Protobuf 是唯一 API 契约：路由、错误状态表、服务接口、挂载胶水在构建期从契约确定性生成；TypeScript 客户端由 `api/gen-artifacts.sh` 从同一契约生成——fork 面产物入库，admin 面对上游快照做兼容校验。仓库里没有一条手写路由；契约改一处，后端与客户端同时生效。

```text
backend/apps/admin/api/protos/   proto 契约·admin 树（唯一事实源，MANIFEST 校验门，禁手改）
backend/apps/admin/api/fork/     proto 契约·fork 模块树（fork 自有，自由编辑）
        │  一个 buf 工作区编译出一份注解描述符（一池一类型）
        ▼
backend/apps/admin               build.rs 构建期生成（crate::proto 面）
        ├── ROUTES 路由表（含 additional_bindings）
        ├── 错误状态表（reason → HTTP 状态映射）
        ├── 服务 trait + mounts 挂载胶水
        └── protojson 编解码（金样测试锁定）
        ▼
backend/apps/admin/src/admin/     手写服务实现挂到生成的 trait 上（上行同步落点）
backend/apps/admin/src/modules/   fork 业务模块（copy-rename template 起步）
frontend/admin/fork/              fork TS 客户端 + OpenAPI 资产（gen-artifacts.sh 生成，非上游快照）
```

### 一次请求的路径

```text
浏览器 → edge（CORS / 请求预算）→ 绑定层（protojson body + form query，绑定失败即 400，先于鉴权）
      → 鉴权门（JWT RS256 验签 + Redis 会话检查 → 租户检查 → authz 授权评估）
      → 生成 handler → Service（业务逻辑）→ Repo（查询谓词由 Viewer 派生）
      → 数据层租户规则（平台视图全见 / 租户视图强制 tenant_id / 系统视图旁路）→ PostgreSQL
```

这些横切逻辑都不在业务代码里：认证在鉴权门，行级隔离在 Viewer 派生的查询谓词，字段级权限在响应裁剪，六类审计在中间件层。业务代码里看不到它们，但每条请求都会经过。

### 一个生命周期，四个 transport

| 通道 | 端口 | 用途 |
|------|------|------|
| REST | :7788 | 全部管理面路由 |
| SSE | :7789 `/events` | 站内信 / 通知服务端推送，流按用户归属校验，连接独立鉴权 |
| 任务 worker | —（无监听端口） | 消费 Postgres 队列：消息广播扇出、任务系统作业（`backup` / `broadcast_message` / `script_task` 目前只记录触发与 payload）等异步任务 |
| cron 生产者 | —（无监听端口） | 周期投递任务：租户到期扫描、审计归档、sys_tasks 表驱动的用户任务 |

### 生成物与手写代码

| 位置 | 产生方式 | 能否手改 |
|------|---------|---------|
| `backend/apps/admin/api/protos/**` | `sync-protos.sh` 从契约源同步（MANIFEST 校验门） | ❌ 改契约源后重新同步 |
| `backend/apps/admin/api/fork/protos/**` | fork 自有契约树 | ✅ 模块契约面 |
| `backend/apps/admin/src/proto` 生成面 | `build.rs` 构建期确定性再生 | ❌ |
| 前端 `src/api/generated/**` | 从契约生成的 TypeScript 客户端 | ❌ |
| `backend/apps/admin/src/admin/services/**`、`backend/apps/admin/src/admin/data/**` | 手写业务逻辑与数据层（上行同步落点） | fork 只读 |
| `src/modules/**` | fork 业务模块 | ✅ |

逐层拆解与机制细节见[教程第一章：架构全景](./docs/tutorial/01-architecture-overview.md)。

---

## 当前进度

项目按 [docs/development-plan.md](./docs/development-plan.md) 的阶段推进，契约面已完成，服务实现按模块渐进落地。

**已落地**

- 契约流水线：proto 同步（MANIFEST 校验门 + 漂移检测）→ 注解描述符 → 构建期确定性生成路由 / 错误状态表 / 服务接口 / 挂载胶水
- REST :7788 装配：309 条路由、8 个免鉴权端点白名单、JWT RS256 鉴权门、CORS、统一四字段错误信封（code / reason / message / metadata）
- 编解码对齐：protojson 请求绑定与响应发射（64 位整数字符串化、presence 省略、well-known 类型语义），金样测试锁定
- 真实服务实现覆盖全部组织 / 权限 / 认证 / 消息 / 审计 / 监控域，并完整移植 ce8ab49 vintage 的新域：OIDC SSO 单点登录与租户白标、通知偏好与模板、渠道扩展（39 个 EXT 渠道 schema 注册表 + settings 存取）、监控告警（阈值评估器 + 冷却/恢复状态机）、系统任务巡检、BI 仪表盘（乐观锁 + 内置模板）、打印模板（服务端 HTML→PDF 渲染）、AI 全域（提供商 / 对话 / 消息 / 用量 / 知识库 RAG / Agent 图引擎 / 内容生成）
- 审批流引擎：框架仓 [rushwind-flow](https://github.com/tx7do/rushwind) 承载令牌状态机、图遍历、网关与子流程语义（零第三方依赖），本仓写宿主侧 SPI 适配——流程定义（设计器画布 JSON，发布前经引擎全量校验）、申请提交、审批（通过 / 驳回 / 转办 / 加签）、撤回、我的待办 / 已办 / 我发起的、审批委托、请假单示例业务。引擎无锁、按实例串行化、状态机由持久化驱动；每小时超时扫描按 24h 催办 / 72h 升级
- NL2SQL（智能问数）按显式边界声明 NOT_IMPLEMENTED：其四重只读护栏链（表白名单 / LIMIT 钳制 / 语句只读校验 / 租户后置 fail-closed）须整链落地后才放行生成 SQL 执行

**进行中**

- 出站投递：EXT 渠道 sender 未接；告警周期扫描、事务性邮件按用户偏好语言渲染未做
- SSE 下发：消息管理的发送面已接入；通知规则 / 告警触发面和全员广播队列投递的下发未做
- 审计留存：数据访问日志的采集面尚未接线（表与读面就位）；归档导出与超期清理仍是占位
- 备份执行器：任务类型 `backup` 已可建、可挂 cron，worker 侧不执行真实备份
- 文件上传入知识库（UploadDocFile）未做

---

## 截图展示

<table>
    <tr>
        <td><img src="./docs/screenshots/console-login.png" alt="登录界面"/></td>
        <td><img src="./docs/screenshots/console-dashboard.png" alt="仪表盘界面"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/console-users.png" alt="用户管理界面"/></td>
        <td><img src="./docs/screenshots/console-menus.png" alt="菜单管理界面"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/console-op-audit.png" alt="操作审计日志界面"/></td>
        <td><img src="./docs/screenshots/console-online.png" alt="在线用户界面"/></td>
    </tr>
    <tr>
        <td><img src="./docs/screenshots/swagger-ui.png" alt="后端内置 Swagger UI 界面"/></td>
        <td><img src="./docs/screenshots/redoc.png" alt="后端内置 ReDoc 界面"/></td>
    </tr>
</table>

---

## 配套工具

- **[rushwind](https://github.com/tx7do/rushwind)** —— RushWind 框架 monorepo：http / http-binding / authn / transport-axum / gen-http 等 crate，以及审批流引擎内核 rushwind-flow（零第三方依赖）
- **[rust-utils](https://github.com/tx7do/rust-utils)** —— Rust 工具库（`query_parser` 等）

---

## 社区与贡献

欢迎参与 RushWind Admin 的建设。以下文档说明如何贡献代码、报告问题与反馈安全漏洞：

- [贡献指南](./CONTRIBUTING.md) —— 开发环境、契约同步约定、所有权规则、提交规范与 PR 流程
- [安全策略](./SECURITY.md) —— 漏洞上报流程与覆盖范围
- [文档索引](./docs/README.md) —— 教程层与参考层文档入口
- 更新日志：[v0.3.0](./docs/release-notes/RELEASE-NOTES-v0.3.0.md) · [v0.2.0](./docs/release-notes/RELEASE-NOTES-v0.2.0.md) · [v0.1.0](./docs/release-notes/RELEASE-NOTES-v0.1.0.md)

## 商业支持 / 定制服务

本项目以 MIT 协议开源、免费使用，这一点不会变。文档、演示站与 Issue 都向所有人开放。

在此之上，若你在评估将它落地到企业项目，比起自己啃文档，还有一条更快的路——直接联系维护者。可承接的方向：

- **私有化部署**：从中间件、后端到前端的整套装机、调优与升级方案
- **等保 2.0 合规适配**：内置的审计日志、MFA、口令策略等技术措施按等保 2.0 技术要求设计，可提供落地咨询（不能替代等保测评本身）
- **业务模块定制开发**：基于脚手架按需定制业务模块（后端 + 三端任选其一）
- **AI 能力内网落地**：知识库 RAG（pgvector + 本地模型）等 AI 能力的私有化部署

Bug 反馈、功能建议与使用问题请走 [Issue](../../issues)——公开讨论，答案能让更多人受益；私有化部署、定制开发等商务需求再看下方「联系我们」。

## 联系我们

- 微信个人号：`yang_lin_bo`（备注：`rushwind-admin`）
- 官方网站：[RushWind Admin 介绍](https://www.gowind.cloud/rushwind/intro.html#_1-3-rushwind-admin-%E4%BC%81%E4%B8%9A%E7%BA%A7%E5%90%8E%E5%8F%B0)

## 致谢

[![JetBrains](https://resources.jetbrains.com/storage/products/company/brand/logos/jb_beam.svg)](https://jb.gg/OpenSource)

感谢 JetBrains 提供的免费开源授权。

## Star History

<a href="https://www.star-history.com/?repos=tx7do%2Frushwind-admin&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=tx7do%2Frushwind-admin&type=date&legend=top-left" />
 </picture>
</a>

<div align="center">

**其疾如风。**——《孙子兵法 · 军争篇》

</div>
