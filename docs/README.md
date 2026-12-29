# 文档索引（docs/）

本目录是 RushWind Admin 的全部项目文档入口。文档分**两层**，各有分工：

| 层 | 位置 | 定位 | 读者 |
|---|---|---|---|
| **教程层** | [`tutorial/`](./tutorial/) | 循序渐进的学习路径：每章一个目标，讲清概念与链路，细节链接到参考层 | 从零接手本项目的开发者（采用者 / 新成员） |
| **参考层** | 本目录下各专题文档 + 工程档案 | 每篇一个主题的**唯一权威**说明：完整机制、约定、运维边界 | 动手改对应子系统前必读（维护者 / 贡献者） |

**规则：两层冲突时，以参考层与代码为准，修教程层。** 教程承载**可跟随的操作与代码细节**（每章以"读者能照着做、照着查"为深度标准：真实命令、真实代码锚点、真实响应形状）；参考层仍是唯一权威规格（完整机制与契约字节的最终裁决面）。教程加深时同步核对参考层指针仍然成立。

---

## 教程层（按序学习）

| 章 | 主题 | 前置 | 你将得到 |
|---|---|---|---|
| [01 架构全景](./tutorial/01-architecture-overview.md) | 仓库布局、一次请求的完整路径、横切系统地图、生成物边界 | 无 | 知道代码都在哪、请求怎么流 |
| [02 从零跑起来](./tutorial/02-get-it-running.md) | 本地开发环境（中间件 + 后端 + 前端）到登录进系统 | 01 | 一个可调试的本地环境 |
| [03 契约与生成链路](./tutorial/03-codegen-chain.md) | proto 同步、构建期双面编译、路由/错误表/服务 trait 的生成与边界 | 02 | 知道哪些代码是生成的、哪些是手写的 |
| [04 第一个服务模块](./tutorial/04-first-service-module.md) | 以真实小模块为例，端到端走一遍服务实现闭环 | 03 | 亲手跑通一遍完整开发闭环 |
| [05 权限模型](./tutorial/05-permission-model.md) | 鉴权门四阶段、令牌与声明、authz 评估、菜单/字段可见性 | 04 | 理解"谁能看到什么、调到什么" |
| [06 多租户与行级隔离](./tutorial/06-multi-tenant-isolation.md) | 租户 HTTP 闸门、数据层 Viewer 三态、套餐与到期策略 | 05 | 理解"行级谁的数据"与部署闸门 |
| [07 审计与等保](./tutorial/07-audit-compliance.md) | 六类审计日志的采集与留存、身份鉴别三件套、MFA | 01 | 知道审计能力怎么用、边界在哪 |
| [08 部署上线](./tutorial/08-deployment.md) | 配置模型、装配文档、生产密钥、启动序列、上线检查单 | 02 | 把系统安全地放到生产 |
| [09 写下游：加你的第一个业务模块](./tutorial/09-write-your-first-module.md) | fork 工作流、template 解剖、main.rs 四行装配、跟进上游 SOP | 04, 06 | 业务模块以独立目录长在基座上，且与上游零冲突可合并 |
| [10 日志与可观测](./tutorial/10-logging.md) | 框架插件化多路输出（`logger.yaml`：stdout/文件/数据库/fluent/HTTP/归档等）、事件面与 target、`RUST_LOG` 过滤、请求 ID 关联、生产收日志与告警 | 02, 08 | 能从一行日志定位请求/故障，并把日志接进生产采集 |

### 按角色的推荐路线

- **全栈采用者**：01 → 02 → 03 → 04 → 05 → 06 → 08 → 09；07 按需；接审批流时读 [workflow.md](./workflow.md)。
- **后端开发者**：01 → 02 → 03 → 04 → 06 → 07，再按子系统读参考层。
- **前端开发者**：01 → 02 → 03（重点 TS 客户端面）→ 05，再读 `frontend/admin/react` 内的说明文档。
- **运维 / 安全**：01 → 02 → 07 → 08 → 10。
- **给本仓提 PR 的贡献者**：全部教程 + 根 [`CONTRIBUTING.md`](../CONTRIBUTING.md)。

---

## 参考层（按主题查阅）

### 工程档案（对齐基准与计划，技术锚点）

| 文档 | 主题 | 什么时候读 |
|---|---|---|
| [binding-spec.md](./binding-spec.md) | **线上字节契约基准**：路由模型、请求绑定、响应序列化、错误信封、CORS、SSE 通道的对齐规格，差分测试以它为验收面 | 改绑定 / 序列化 / 错误信封 / CORS / SSE 前后 |
| [operator-matrix.md](./operator-matrix.md) | **列表查询协议算子矩阵**：前端别名 × 过滤语法的映射、丢弃与拒绝三集，服务层 `query` 参数处理的输入契约 | 写列表查询、动过滤算子、定差分豁免前 |
| [logging.md](./logging.md) | **进程日志与可观测边界**：框架 `rushwind-logging` 插件架构与 `logging-*` features、`logger.yaml` 多路输出（stdout/stderr/file/database/fluent/http/syslog/loki/otlp/journald/redis/discard/memory/archive/nats/sampling/rate_limit）、database 插件自动建表、框架/应用/sqlx 事件面、`RUST_LOG` 语义、关联 ID 差异、生产收集与告警锚点 | 接日志采集、排障、加日志点、评估 metrics/OTLP 前 |
| [workflow.md](./workflow.md) | **审批流与请假单**：引擎归属与为什么放框架仓、windjson 定义形状与审批人类型、定义发布门禁、提交的配额闸门、办理三分支、撤回、终结回调与业务 hook（含自审窗口的对账）、委托、超时巡检、持久化事务模型、请假单语义 | 动 workflow / leave 服务、给新业务接审批流、排查卡单前 |
| [business-module-onboarding.md](./business-module-onboarding.md) | **业务模块注册与套餐白名单接入**：字符串 `module_code` 契约与旧枚举兼容规则、`sys_business_modules` 注册表与 `ListBusinessModules` 发现接口、新增业务模块四步接入（注册 code / 种子登记路由菜单 / 配置套餐白名单 / 验证） | 新增业务模块、动套餐白名单或租户模块闸门、排查 `module not allowed` 前 |
| [architecture-decisions.md](./architecture-decisions.md) | **架构决策与演进路线**：单应用形态的定稿依据与已否决替代、契约双区制与 BFF 投影层（i_* 规则）、业务域按需打包的分级路线（部署级 feature 门 / 分发级三 crate）与触发条件 | 动仓库布局前、评估"业务域要不要拆独立 lib"前、全量上游同步前 |
| [services-evolution.md](./services-evolution.md) | **服务演进路线**：从单体模块到多服务的五级阶梯（触发信号与反信号）、rushwind-cms 参考形态解剖（core 纯域 + BFF 生成代理 + 契约双面）、单体产物到服务的迁移映射 | 某个域长出单体边界（独立伸缩/部署/团队）时；规划多服务拓扑时 |
| [development-plan.md](./development-plan.md) | 开发评估与分阶段计划：硬约束、能力映射、差距决策、里程碑与风险登记册、各会话回填 | 了解项目路线与既有决策前 |
| [release-notes/](./release-notes/) | **版本更新日志**：一版一份（v0.1.0 起），契约面指标、新增能力、破坏性变化与迁移指引 | 发版前撰写新篇、升级部署前核对破坏性变化 |
| [backend/testbed/README.md](../backend/testbed/README.md) | 差分回归台架：组件、语料与判定契约、运行步骤、探针方法学陷阱 | 跑台架、登记豁免、动契约面前 |
| [frontend/README.md](../frontend/README.md) | 前端目录说明（React 版随仓，Vue 两版上游维护） | 动前端前 |

### 品牌与截图资产

| 目录 | 内容 |
|---|---|
| [brand/](./brand/) | 品牌资产（rushwind-icon.svg 全量标 + rushwind-icon-favicon.svg favicon 变体） |
| [diagrams/](./diagrams/) | 核心架构图（三语各一张 SVG，根 README 顶部引用：`core-architecture.{zh-CN,en-US,ja-JP}.svg`；生成物勿手改，改 `scripts/gen-readme-architecture.mjs` 后重跑） |
| [screenshots/](./screenshots/) | 界面预览图（根 README 引用，可再生） |

### 规划中的参考层专题

子系统参考文档随其行为面稳定逐篇落位，规划覆盖：认证与令牌链路、租户隔离与套餐管控、任务调度、SSE 推送架构、六类审计生产者、文件上传链路、列表查询协议。审批流已落位（[workflow.md](./workflow.md)）。新增专题时加入本清单，并在对应教程章补深读链接。

---

## 维护约定

1. **功能变更时**：改参考层对应文档；检查教程层的链接是否仍成立；叙述性内容尽量不动。
2. **发现教程与代码不符**：以代码与参考层为准修教程，并在 PR 里注明。
3. **新增专题文档**：加入参考层清单表格；如属于某个教程章的深读范围，在对应章补链接。
4. **新增教程章**：更新本索引与 `tutorial/README.md` 的地图，保持前置依赖标注准确。
