# v0.4.0 — 业务模块开放 + 启动收敛种子 + 基座同步 + 脚本 JS 引擎

v0.3.0 以来 33 个提交：业务模块标识开放为字符串 code（注册表 + 发现接口 + 三端白名单下拉
RPC 驱动，issue #29）、启动收敛取代菜单硬编码种子、基座同步至 `1df71309a`（dashboard 契约
升级 + 安全修复族 15 件 + 菜单清单对齐）、脚本引擎扩为 Lua + JS 双栈、打印输出链 v2 渲染前
钩子、权限码推导教义统一（#24/#25/#26）、issues #27/#28/#30/#31 修复、品牌全线换新。

## 契约面

| 指标 | 数值 |
|---|---|
| proto 文件 | 156（23 个模块域） |
| REST 操作 | 314（含 additional_bindings） |
| 服务接口 | 640（按 RPC 声明数计） |
| 同步基线 | 契约 `48007497b` · 三端前端 `079f2a287`（proto MANIFEST 门 + 前端快照门 + 菜单清单门 + codegen 门零漂移） |

## 业务模块开放（issue #29，本版头号特性）

新增自定义业务模块（如 ERP / MALL）不再需要修改平台模块枚举或套餐白名单硬编码：

- **契约**：`Menu.module_code` / `Api.business_module_code` / `PlanModule.module_code` 字符串
  字段与旧枚举列并存；生效规则 = 显式 code 优先、空值回退枚举列；内置模块写面双写两列，
  自定义 code 只落字符串列；更新对 `MODULE_UNSPECIFIED` 零值跳过不抹已存自定义码，创建
  拒绝空模块（`module is required`）。
- **注册表与发现接口**：新表 `sys_business_modules`（code 唯一 / name / status / sort_order）
  + 新 RPC `ListBusinessModules`（`GET /admin/v1/business-modules`），启动种子 fill-missing
  登记 13 个内置模块；业务模块 seed 在同表追加自定义 code 行即完成注册。
- **三端前端**：套餐白名单下拉改由注册表驱动——停用项过滤、缺展示名回退显示 code、RPC
  失败回退内置列表；白名单回显/新增/删除统一走 `moduleCode ?? module`。
- **闸门与导航**：租户模块闸门按路由生效 code ∈ 套餐白名单生效 code 集合判定；菜单导航
  过滤同步按生效 code；旧仅枚举行与新旧混配同名放行，零回填。
- **迁移**：`m20261230_000001_module_code_columns`（幂等补列）+
  `m20261230_000002_business_modules`（注册表建表），启动自动补齐。
- **文档**：新增《业务模块注册与套餐白名单接入》（`docs/business-module-onboarding.md`），
  更新租户隔离与下游模块教程。

## 新增能力

- **启动收敛取代菜单硬编码种子**：规范菜单清单成为单一真源，每次启动收敛菜单 / 权限派生 /
  语义化角色绑定（`origin` 所有权保护人工与模块行不被动）；CI 菜单清单漂移门同步落位。
- **脚本引擎 Lua + JS 双栈**：JavaScript 引擎并入（与 Lua 同一沙箱、配额与热重载面），渲染
  钩子与试运行跑在沙箱内，配套测试补齐。
- **打印输出链 v2 渲染前钩子**：`print_template.render` 渲染前脚本钩子；打印消毒升级覆盖
  CSS / SVG 资源地址面（style 属性、`<style>` 元素、SVG href 与绘制属性、表格行 background）。
- **基座同步（dashboard 契约升级）**：概览新增 8 字段、分布按 action/status 分组、趋势四序列
  拆分、新增 `GetTopRankings` 端点；三端仪表盘随同步整面带入。
- **基座同步（安全修复族 15 件移植）**：通知规则受众校验（掩码合并视图 + webhook secret 加密
  落库）、审批委托删除限本人、文件剥离客户端存储定位字段、角色赋权⊆自身权限集、站内信管理
  面管理员门 + 对象级授权、MFA 启用 TOTP 禁直撤、工作流 ENABLED 不可回退、agent graph 边自环
  拒绝 + http 节点 SSRF 逐跳复检、llm 空 choices 上抛、/me 停写 email/mobile、request-id 链首
  中间件、task name 三件套等。
- **菜单清单对齐**：`/analytics`、`/workspace` 提为顶层契约 URL；新增 `/monitor` 运维监控目录
  （在线会话 / 服务监控 / 监控告警 / Redis 监控）；语言管理租户可见；全目录 order 对位。

## 修复

- **权限码推导教义统一（#24/#25/#26）**：菜单码规范全路径（消冗余段）、多段路径首段豁免
  单数化、API 码三段化（`template:notice:create` 形，网关面 `/admin/v…` 钉旧形状）。
  **存量环境上线后需执行一次 SyncPermissions 重对齐角色授权**。
- **template seed 补落 path/method（#27）**：模块路由自愈注册 + 历史无身份行清扫。
- **SyncApis 移除段限定 admin 面（#28）**：业务模块面行与授权绑定不再每轮启动被误删。
- **计划面防损件（#29 前置）**：update 对 UNSPECIFIED 跳写防抹码、create 拒绝空模块、套餐 /
  白名单 / 配额九个变更方法补平台管理员门。
- **导航祖先闭包（#30）**：角色仅授权叶子页面时父级目录自动补全。
- **业务错误详情回显（#31）**：三端错误提取器对 4xx 拼接 message 详情（凭据/验证码/令牌族
  豁免、5xx 不外泄）。
- 订阅表迁移注册修复 + DSN 改 URL 形态（真启动事故回归钉）。

## 前端（三端）

- 三端整树重同步：react 533 / vue-element 597 / vue-vben 640 文件，品牌覆写全部落地，
  双清单门零漂移。
- 套餐模块白名单补齐 PRINT 选项与 i18n；白名单下拉改 `ListBusinessModules` 注册表驱动。
- dashboard 新版面、`/monitor` 运维监控目录页、导航祖先闭包与错误详情回显随同步带入。

## 品牌与文档

- 全线换新 RushWind 标志（几何单一源 + 栅格化管线，五仓铺开）；核心架构图重画为横带版面
  （生成器入仓）；三语 README 重写对齐统一骨架；发布说明迁 `docs/release-notes/`。

## 基建与质量

- admin 应用 494 项测试（lib 445 + 集成 49）本地全绿——唯一失败为依赖本机无头浏览器的 PDF
  渲染用例（环境性，干净树同败既有）。
- fmt / clippy（`--workspace --all-targets -D warnings`）零告警。
- 四类门禁全绿：proto MANIFEST、三端前端快照、菜单清单（59 可见路由）、fork codegen。

## 已知边界（显式声明，非缺漏）

- **智能问数（NL2SQL）**：NOT_IMPLEMENTED 桩（沿 v0.3.0）。
- **运行日志查询面**：走 fork 模块（上游契约面受快照门保护，不做手改）。
- 菜单管理界面的模块筛选仍按内置枚举呈现（存储与闸门已全按字符串 code 判定，不影响放行）。
