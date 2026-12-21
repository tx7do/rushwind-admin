# v0.3.0 — 审批流引擎 + 通知四合一 + 日志 sink 体系 + 可观测面

v0.2.0 以来 79 个提交：审批流与请假单整域移植（引擎内核落框架仓新 crate
`rushwind-flow`）、通知订阅并入规则的四合一重构、运行时日志插件 sink 族、
health/ready/metrics 探针、authz 可配置化、时间列 timestamptz 翻转、上游
8ff1a0e3 vintage 全量同步（契约 153 文件 + 三端前端 1741 文件）。

## 契约面

| 指标 | 数值 |
|---|---|
| proto 文件 | 153（23 个模块域） |
| REST 路由 | 309（含 additional_bindings） |
| 服务接口 | 608（按 RPC 声明数计） |
| 同步基线 | 上游 `8ff1a0e3`（proto MANIFEST 门 + 三端前端快照门，零漂移） |

破坏性变化：

- **通知订阅并入规则**（上游四合一）——`notification_subscription` 实体、
  契约、前端页面全部退役，规则同时承载模板 / 受众 / 渠道。迁移
  `m20261207_000001_notification_rule_merge` 搬数据并弃表；订阅页签从
  三端前端消失，订阅改在规则里配。
- **时间列 naive → timestamptz**——存量库经
  `m20261128_000001_timestamptz_columns` 按 `AT TIME ZONE 'UTC'` 幂等翻转。
  wire 面仍是 UTC 秒，客户端无感；直连库的报表 SQL 需按 timestamptz 取。
- **authz 引擎可配置**——配置选 `noop` / `casbin` / `opa`，运行时 yaml
  不再编进二进制。

## 新增能力

- **审批流引擎**（核心）：令牌状态机 + 图遍历 + 网关 / 子流程语义的内核
  放进框架仓新 crate `rushwind-flow`（零第三方依赖，51 项测试），本仓只写
  宿主侧 SPI 适配。流程定义（设计器画布 JSON，发布前经引擎全量校验）、
  申请提交（过 `WORKFLOW_INSTANCE` 月配额闸门）、通过 / 驳回 / 转办 / 加签、
  撤回、我的待办 / 已办 / 我发起的、审批委托、每小时超时巡检（24h 催办 /
  72h 升级）全部落地。
  - 定义 ENABLED 后不可变（改动新建版本），版本号服务端自增，实例 Save
    按 `(tenant, code, version)` 精确反查定义。
  - 自审自动通过带 64 级级联深度上限。
  - 终结回调按 `businessType` 注册，hook 自校验单据↔实例关联，幂等只动
    PENDING。
- **请假单示例业务**：事由必填、倒置区间拒绝、366 天上限、日历日计天；
  提交失败 fail-closed 留痕；自审窗口靠提交后对账补写回。
- **日志 sink 族完成**：框架 `rushwind-logging` 插件化多路输出（stdout /
  file / database / fluent / http / syslog+TLS / loki / otlp / journald /
  redis / discard / memory / archive+S3 上传 / NATS），采样与令牌桶限流
  装饰器、`redact_fields`、目标级作用域、归档保留与大小轮转。
- **可观测面**：`/healthz`、`/readyz`、`/metrics` 探针挂载，sink 计数器
  上报。
- **授权可配置**：noop / casbin / opa 三实现，策略快照从角色—端点绑定加载。
- **BI 仪表盘、打印模板、AI 全域、机器凭证**等域随上游同步整面带入（见
  v0.2.0 已声明的域在本版补齐缺口）。
- **fork 自有代码生成**：官方 buf 插件钉版，模块级 OpenAPI 与 TS 产物
  落 `assets/fork/` 与 `frontend/admin/fork/generated/`，CI `codegen` job
  查漂移。

## 前端（三端）

- 三端整树重同步至 `8ff1a0e3`：react 522 / vue-element 587 / vue-vben 632
  文件，品牌覆写 18 个 overlay 全部落地，双清单门零漂移。
- 审批中心页（待办 / 已办 / 我发起的 / 详情 / 审批弹窗）、流程设计器接入、
  请假单页随同步带入。
- 通知订阅页退役，订阅配置并入通知规则页。

## 基建与质量

- **测试 433 项全绿**：服务层新增 24 项（含审批经 hook 回写单据的端到端、
  自审 reconcile、越权 403、委托门禁），store 适配 6 项、repo 24 项。
- **sqlite 并发稳定化**：测试库转 WAL + `busy_timeout`，事务改
  `BEGIN IMMEDIATE`（WAL 下 deferred 读升级写会撞 `database is locked`）；
  freeze_hunter deadline 5s→10s（引擎自驱线程是新增并发源）。
- 全仓代码注释英文化（~2050 行 / 95 文件，代码未动）。
- 上游同步门与三端快照门全绿，`cargo check --all-targets` 零告警。

## 已知边界（显式声明，非缺漏）

- **智能问数（NL2SQL）**：NOT_IMPLEMENTED，四重只读护栏链未整链落地。
- **审批流 `EXPR` / `GROUP` 审批人**：内核有枚举，宿主与上游都未实现，
  命中即报错。
- **审批流无候选组模型**：任务必落到具体人，无「领取」态。
- **gRPC 面**：未提供（wire 面仅 REST/protojson）。
- **`cargo fmt` / `clippy`**：CI 装；本地未装时可只跑 `cargo test`。

## 升级说明

- 迁移链幂等追加（通知四合一、workflow 七表、timestamptz 翻转），启动
  自动应用。**timestamptz 迁移不可逆**，回滚需自备降级脚本。
- 通知订阅的自定义配置在迁移里并入规则；有订阅页签书签的前端用户需改走
  规则页。
- 新增依赖 `rushwind-flow`（框架仓，钉 tag `v0.1.0`；该 tag 与本版本同日发布）。
- 新增 cron `workflow_timeout_scan`（每小时整点）。
- 前端三快照升级后跑 `pnpm install`（brand 补丁 postinstall 幂等）。
