# 审批流与请假单（workflow.md）

> **定位**：审批流子系统（引擎宿主、定义发布门禁、实例生命周期、审批办理、委托、超时巡检）与请假单示例业务的唯一权威说明。
> **什么时候读**：动 `services/workflow_*.rs`、`services/leave_request.rs`、`data/flow_store.rs`、`data/workflow.rs` 之前；给新业务接审批流之前；排查"审批卡住 / 单据状态不对"之前。

---

## 0. 一句话形状

引擎内核在**框架仓** crate `rushwind-flow`（令牌状态机 + 图遍历 + 网关 / 子流程语义，零第三方依赖），本仓只写宿主侧 SPI 适配。引擎**无锁**、按实例串行化、状态机由持久化驱动——所以持久化层是语义的一部分，不是可替换的细节。

```
RPC (WorkflowService / LeaveRequestService)
        │
        ├── 定义发布门禁（DRAFT 独占编辑、发布跑引擎校验器）
        ├── 配额闸门（WORKFLOW_INSTANCE 月配额，fail-open）
        ▼
Engine（rushwind-flow）── SPI ──┬── FlowStore      事务 + 六 store 适配（data/flow_store.rs）
                                ├── WorkflowIdentity 办理人解析（services/workflow_identity.rs）
                                ├── WorkflowListener 自审自动通过（services/workflow_engine.rs）
                                └── WorkflowNotifier 通知（services/workflow_engine.rs）
                                        │
                                        ▼
                                 终结回调 → 业务 hook（leave 回写单据）
```

## 1. 引擎内核的归属与理由

引擎是进程内领域内核，宿主直接驱动；SPI 的持久化、身份、通知全在宿主侧实现。放框架仓而非本仓或独立仓：与其余框架 crate 同一条 lint / 测试基线，不引入仓间版本钉。依赖钉框架仓 tag `v0.1.0`（首发随该 crate 落地）。

**`rushwind-workflow` 不能替换它**——两者语义不同（前者是编排调度抽象，后者是 BPMN 式令牌状态机）。

**admin 是二进制侧，`forbid(unsafe_code)` 不适用于它**：`data/flow_store.rs` 用 `unsafe` 做 id 写回（`std::ptr::from_ref(..).cast_mut()`）与线程局部事务指针还原，每处都附 SAFETY 注释。

## 2. 保留键与定义格式

定义是 `windjson`：`version: 2`，节点类型串 `START` / `END` / `TASK` / `USER_TASK`，边字段 `from` / `to`，审批人 `approvers: [{type, id | code}]`。

| `type` | 解析 |
|---|---|
| `USER` | `id` 是用户 id |
| `STARTER` | 发起人 |
| `LEADER` | 发起人主管（无值） |
| `POSITION` | **`code` 里放岗位 id** |
| `ROLE` | **`code` 里放角色 id**（自举定义经 `resolve_role_id_by_code` 把编码换成 id 再写入） |
| `EXPR` / `GROUP` | 内核定义了，但**宿主与上游都尚未实现**——命中即 `unsupported approver rule` 报错 |

> **坑（最常踩）**：v2 分支只认 `approvers: [{type, id|code}]` 数组。三种常见错形状的结果都不一样：
> - `approver: {rules: [...]}`（对象）——`approver` 字段是 `i64`，**整份解析失败**（`invalid node config json`），不是丢字段；
> - `approver_type` + `approver: <数字>`（单值）——解析能过，但 v2 分支下 rules 为空，**运行期 `no approver rules`**（legacy 数组分支才读这对字段）；
> - 缺 `approvers`——同上，空 rules，运行期报错。
>
> **发布校验不查审批人在不在**，所以后两种能发布成功，到提交推进到该节点才炸。定义落库后先跑一次提交验证。
>
> `backend/sql/workflow_seed_demo.sql` 的三个 demo 定义是正确形状参照。

> **坑**：`POSITION` / `ROLE` 虽然字段名叫 `code`，值必须是**数字 id**（上游 `FromFlowIDOrZero` 同款）。设计器存的是编码时得先换成 id。

未知 `type` fail-closed（拒绝解析，不静默跳过）；`POSITION` / `ROLE` 缺值或非数字时同样报错，不静默变成空审批人。

解析出办理人后统一做两件事：**剔除发起人本人**（审批人含发起人时自动跳过），剔除后若为空则**保留发起人**（由监听器代其立即通过，等价自动通过分支）；命中委托则把办理人改派受托人（`resolve_delegate`，无委托返回原人）。

## 3. 定义生命周期

- 创建强制落 **DRAFT**，忽略客户端传入状态；`code` 租户内唯一，**版本号服务端自增**（`NextVersion`）。
- 内容编辑（`node_config` / `form_schema` / `remark`）**仅 DRAFT**：ENABLED 定义不可变，改动须新建版本。
- 状态切换与内容编辑**不能混在同一次 `update_mask`**——分开两次调用，否则 DRAFT 门禁语义含糊。
- `DRAFT → ENABLED` 是发布门禁：解析 + 引擎全量校验（`validate_definition`），零副作用，失败原样透出且错误带节点 ID（设计器据此定位画布元素）。校验规则：恰 1 个 startEvent 且它 0 进 1 出；至少 1 个 endEvent 且它 ≥1 进 0 出；userTask 恰 1 进 1 出；每条边两端必须是已声明节点；节点必须有 id。

**实例 Save 按 `(tenant, code, version)` 精确反查定义**——这就是版本号必须由服务端定、且提交时传**已解析的**版本号的原因（`version=0` 直传会让实例带 v0，Save 必 miss）。

## 4. 提交与实例创建

`SubmitApply` 顺序固定：

1. 租户上下文门禁（平台视图 `tid=0` 明确拒绝——定义按租户隔离，tid=0 的定义永远无法被发起，属死数据）。
2. **配额闸门**：`WORKFLOW_INSTANCE` 当月实例数上限。fail-open 同 `quota_enforcer` 口径——无套餐 / 无配额条目 / 计量失败一律放行，只有"配额明确存在且已用满"才拒。拒绝时即时通知（双层冷却）。
3. 取定义并校验 **ENABLED**（定义状态门禁在业务侧，引擎只认已存在的定义）。
4. 表单 JSON → 实例变量。**网关条件与动态办理人共享这一命名空间**。
5. 引擎启动实例：实例 / 令牌 / 任务 / 日志一次事务落库，推进到首个阻塞点。

实例状态取引擎的 `Running / Approved / Rejected / Withdrawn / Aborted`。**flow 层没有 SUSPENDED / ABORTED**：SUSPENDED 读作 RUNNING；ABORTED 落库按 REJECTED 处理（fail-closed，宁可当驳回也不当通过）。proto 的 `InstanceStatus` 有 `Pending`，映射时读作 `Running`。

## 5. 办理

`AuditTask` 三个分支：

| 动作 | 门禁 | 副作用 |
|---|---|---|
| `APPROVE` / `REJECT` | 引擎校验 assignee 与任务待办态 | 推进或终结实例 |
| `FORWARD` | 目标非 0、非本人、在职；先按 `(assignee, pending)` 校验 | 补 `TaskForwarded` 历史 + 通知被转办人 |
| `ADD_APPROVER` | 同上（文案不同） | 新增任务 + `FORWARD` 动作日志「加签：新增审批人」+ 通知被加签人 |

引擎的历史 sink 只记 `SUBMIT` / `APPROVE` / `REJECT`；`FORWARD` 与 `WITHDRAW` 由服务层在**同一事务内**显式补，漏补就是历史断档。

**自审自动通过**：审批人等于发起人时引擎直接放行，级联深度上限 64 级（`AUTO_APPROVE_MAX_DEPTH`），超过则记 error 并停在待办，防自环定义把线程打爆。判定依据是任务 assignee 等于实例 starter；自动通过落注释「审批人为申请人本人，自动通过」。

## 6. 撤回

仅申请人本人可撤回（引擎校验 StarterID），仅进行中实例可撤回（引擎校验 Live）。撤回级联取消全部待办与令牌；**原待办人列表必须在级联前取**，否则没人可通知。

终态（WITHDRAWN）由终结回调统一落，服务层不自己写——两条写路径只留一条。回调同样可能早于单据绑定，所以撤回后也走一次 `reconcile_terminal`。

## 7. 终结回调与业务 hook

回调按 `business_type` 注册，终结时以 `(tenant, instance_id, business_id, status)` 调用。hook 必须**自己再校验单据 ↔ 实例关联**：实例上的 `business` 字段是客户端传的，不可信。

`settle_leave` 三道校验后回写，任何一道不过只记日志、不上抛（回调失败不影响状态机结果，单据侧卡住的 PENDING 就是排障入口）：单据存在且属当事租户 → 单据 `instance_id` 与回调一致 → 单据仍 PENDING（幂等，重放 / 并发终结不覆盖已有结论）。

**发起即终结**（自审自动通过）时引擎在 `SubmitApply` 内部就跑完了，回调早于 `set_instance_id`，必然查不到单据。那条路径靠提交后 `reconcile_terminal` 按实例状态补写回——只动 PENDING，幂等。

## 8. 委托

一人一条，`upsert` 语义。受托人须在职、不可指向自身、只能设置自己的委托。引擎解析办理人时先查委托，命中则改派受托人。

## 9. 超时巡检

`workflow_timeout_scan`，cron `0 * * * *`（每小时整点），在 `server/apalis.rs` 注册，`spawn_blocking` 驱动（扫描自带线程，tick 保持短）。

24h 催办、72h 升级；`reminded_at` / `escalated_at` 防重。升级覆盖催办（双方都被告知，升级态不再补催办）。扫描是全租户全表（`list_all_pending`，无租户谓词——巡检属平台动作），多实例部署下每实例都会各扫一遍，靠 `reminded_at` / `escalated_at` 收敛重复通知。扫描末尾还驱动引擎计时器链（`resume_due_timers` / `check_due_tasks`），失败只记日志。

## 10. 持久化层约定（`data/flow_store.rs`）

- 六个 store trait 全实现；`run_tx` 是全部操作的唯一入口。
- 事务用 **`BEGIN IMMEDIATE`**（`SqliteTransactionMode::Immediate`）：WAL 下 deferred 读升级写会撞 `database is locked`。
- 每个 store 操作在**新线程 + 新 runtime** 上驱动（`async_block!`），避免 `block_on` 重入 panic；`with_tx` 用 `std::thread::scope` + mpsc。
- `FlowStoreTx::store()` 借 `ACTIVE_TX` 线程局部路由回本事务，历史写入走 `tx.store().history().append(...)`。
- 时间列一律 `.fixed_offset()`。

**测试**：SPI 自驱线程的测试必须用 `testsupport::file_db`（临时文件 sqlite，WAL + busy_timeout）+ `test_state_with_db`；`sqlite::memory:` 每连接独立库，多线程会丢表。

## 11. 请假单（`services/leave_request.rs`）

示例业务，业务类型 `leave`，定义编码 `leave-demo`（与上游一致）。

- 事由必填、起止倒置拒绝、跨度上限 **366 天**、按**日历日**计天数（含首尾）。
- 表单快照是上游形状：`business` / `leaveType`（字符串）/ `YYYY-MM-DD` 日期 / `days` / `reason` / `requestId`。
- 提交失败把单据标 REJECTED（fail-closed，留痕）；成功才 `set_instance_id`。
- 定义自举（`ensure_definition`）每租户一次，直走 repo 建 ENABLED 定义（服务入口强制 DRAFT 发布门禁，demo 必须首提即跑）；自举失败**只记日志不阻断**——提交自身会报出准确原因。
- 列表批量 `resolve_usernames` 回填 `applicant_name`，失败留空不失败读。
- `APPROVED` 单据不可删（可能已扣假 / 同步下游）；PENDING / REJECTED / WITHDRAWN 都是可清理的痕迹。

## 12. 服务层通用约定

- repo 读必须用 `Viewer::from_ctx(&ctx)`，**不能用 `Viewer::system()`**——system viewer 没有 `tenant_scope()`，`get_by_code_version` 会返 403 `missing viewer context`。引擎回调线程没有 viewer，走显式租户谓词。
- 引擎 / 存储 / 通知器 / 巡检器挂在 `AppState` 的 `OnceLock` 上（依赖 `Arc<AppState>` 自身，`connect` 内无法构造），`workflow_engine::assemble` 统一装配，`main.rs` 与 `testsupport.rs` 共用。
- `with_tx` 闭包签名 `FnOnce(&FlowStoreTx) -> FlowResult<T>`，闭包内错误必须是 `FlowError`。
- 未知定义 404；越权办理 403。

## 13. 深读锚点

| 位置 | 内容 |
|---|---|
| `services/workflow_service.rs` | 13 个 RPC 的实现与门禁顺序 |
| `services/workflow_engine.rs` | 装配、监听器、终结回调注册表、超时巡检 |
| `services/workflow_identity.rs` | 办理人解析与 fail-closed |
| `services/leave_request.rs` | 示例业务与回写 |
| `data/flow_store.rs` | 六 store 适配与事务模型 |
| `backend/sql/workflow_seed_demo.sql` | 三个 demo 定义（正确形状参照） |
