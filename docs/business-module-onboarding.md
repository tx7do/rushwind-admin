# 业务模块注册与套餐白名单接入

> **定位**：业务模块标识从封闭枚举开放为字符串 code 的契约、业务模块注册表（`sys_business_modules`）与发现接口（`ListBusinessModules`）的机制说明，以及"新增一个业务模块（如 `MALL`）并放行给租户"的操作手册。

## 1. 机制总览

平台内置模块（如 `DASHBOARD`、`OPM`、`SYSTEM`、`WORKFLOW`、`PRINT`）定义在 `identity.service.v1.Module` 枚举里；下游业务模块（如 `MALL`、`ERP`、`TEMPLATE`）不应被强迫修改平台枚举或套餐白名单的硬编码清单。现在的契约是双轨并存：

| 维度 | 字符串 code（权威） | 旧枚举列（兼容兜底） |
|---|---|---|
| 套餐白名单 `sys_plan_modules` | `module_code` | `module` |
| 菜单 `sys_menus` | `module_code` | `module` |
| 接口 `sys_apis` | `business_module_code` | `business_module` |
| 业务模块注册表 `sys_business_modules` | `code` / `name` / `status` / `sort_order` | — |

**生效 code 规则**（服务读面与租户闸门共用同一函数）：

1. 显式字符串列（`module_code` / `business_module_code`）去空白后非空且不等于 `MODULE_UNSPECIFIED` → 生效；
2. 否则回退旧枚举列（如 `DICT`、`OPM`）→ 生效；
3. 两者皆空 → 未归类。

**写面规则**：

- 显式 `module_code` 字符串优先，自定义 code 原样透传（如 `ERP`、`MALL`），不写旧枚举列；
- 只给旧枚举字段（如 `module = Module_DICT`）时，映射为枚举名并**双写**字符串列与旧枚举列；
- 内置模块码同时满足"字符串 + 旧枚举列"双写；自定义 code 只落字符串列；
- 新建 `PlanModule` 时两者皆空 / `MODULE_UNSPECIFIED` 被拒绝（`module is required`）；
- 更新时携带 proto 零值（`MODULE_UNSPECIFIED`）表示"未指定、不更新该项"——不会把已存的自定义 code 抹掉。

旧数据无需回填：历史行只有旧枚举列，生效 code 自动回退到枚举名；新代码写出的行两列一致或只带字符串列。

## 2. 契约与接口

### 2.1 proto 新增字段与消息

- `identity.service.v1.PlanModule`：新增 `optional string module_code = 4`；
- `identity.service.v1.BusinessModule`：`code` / `name` / `status` / `sort`；
- `identity.service.v1.ListBusinessModulesResponse`：`repeated BusinessModule items`；
- `permission.service.v1.Menu`：新增 `optional string module_code = 17`；
- `permission.service.v1.Api`：新增 `optional string business_module_code = 11`；
- `admin.service.v1.PlanModuleService`：新增 `rpc ListBusinessModules(google.protobuf.Empty) returns (identity.service.v1.ListBusinessModulesResponse)`。

### 2.2 发现接口

```http
GET /admin/v1/business-modules
```

返回注册表全部条目（按 `sort_order`、`id` 升序）：

```json
{
  "items": [
    { "code": "DASHBOARD", "name": "仪表盘", "status": "ON", "sort": 1 },
    { "code": "TEMPLATE", "name": "公告", "status": "ON", "sort": 100 },
    { "code": "MALL", "name": "商城", "status": "ON", "sort": 200 }
  ]
}
```

三套前端的套餐管理"模块白名单"下拉都由该接口驱动：刷新后过滤 `status === "OFF"` 的条目，展示名取 `name`，缺省回退显示 `code`；接口尚未返回（或请求失败）时回退到内置 13 个模块的本地列表。**不再维护硬编码的套餐模块选项表**。

### 2.3 注册表 `sys_business_modules`

| 列 | 说明 |
|---|---|
| `code` | 模块编码，唯一索引 `uix_sys_business_modules_code`；内置模块枚举名或自定义业务模块 code |
| `name` | 展示名（缺省时前端回退显示 `code`） |
| `status` | `ON` / `OFF`；`OFF` 只影响下拉可选项，不改变已有白名单行的闸门判定 |
| `sort_order` | 下拉排序，按 `sort_order`、`id` 升序 |
| `remark` 与审计/时间列 | 标准 mixin 字段 |

## 3. 内置模块种子

启动种子按 `code` **fill-missing**（存在即跳过，幂等，不覆盖运营修改）写入 13 个内置模块：

| sort | code | name |
|---|---|---|
| 1 | `DASHBOARD` | 仪表盘 |
| 2 | `OPM` | 组织人员 |
| 3 | `SYSTEM` | 系统管理 |
| 4 | `DICT` | 数据字典 |
| 5 | `TENANT` | 租户管理 |
| 6 | `PERMISSION` | 权限管理 |
| 7 | `LOG` | 日志审计 |
| 8 | `INTERNAL_MESSAGE` | 站内消息 |
| 9 | `FILE` | 文件管理 |
| 10 | `TASK` | 任务管理 |
| 11 | `AI` | AI 助手 |
| 12 | `PRINT` | 打印模板 |
| 13 | `WORKFLOW` | 工作流 |

业务模块种子在同一个表追加登记自己的 code（例如 `template` 模块种子注册 `TEMPLATE` / 公告 / sort 100）。

## 4. 新增业务模块接入（以 `MALL` 为例）

四步全链路：**注册模块 code → 种子登记 API 与菜单归类 → 配置套餐白名单 → 验证**。

### 第 1 步：在业务模块种子中注册模块 code

在你的模块 `seed.rs` 里 append 一条 fill-missing 注册（与内置种子同表，不占固定 id）：

```rust
// 幂等：按 code 存在即跳过
async fn seed_business_module(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_business_modules as bm;
    if bm::Entity::find()
        .filter(bm::Column::Code.eq("MALL"))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(());
    }
    bm::ActiveModel {
        code: Set(Some("MALL".into())),
        name: Set(Some("商城".into())),
        status: Set(Some("ON".into())),
        sort_order: Set(Some(200)),
        ..Default::default()
    }
    .insert(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}
```

也可直接 SQL 登记（运营/迁移脚本）：

```sql
INSERT INTO sys_business_modules (code, name, status, sort_order, created_at, updated_at)
VALUES ('MALL', '商城', 'ON', 200, now(), now())
ON CONFLICT (code) DO NOTHING;
```

推荐 code 格式：大写 ASCII 字母/数字/下划线（`[A-Z0-9_]+`），与内置枚举命名一致；比较按去空白后的**精确字符串**匹配（区分大小写）。

### 第 2 步：种子登记路由与菜单的 `module_code`

- **API 路由归类**：模块种子把路由表按 `(path, method)` 幂等 upsert 进 `sys_apis`，写 `business_module_code = "MALL"`（无需也不应写旧枚举列；自定义 code 不映射枚举）：

```rust
sys_apis::ActiveModel {
    path: Set(Some(spec.path.to_string())),
    method: Set(Some(spec.method.to_string())),
    operation: Set(Some(spec.operation_id.to_string())),
    business_module_code: Set(Some("MALL".into())),
    scope: Set(Some("ADMIN".into())),
    status: Set(Some("ON".into())),
    ..Default::default()
}
```

  租户闸门对未登记路由 fail-closed；启动期 admin 接口同步只负责 `/admin/...` 面，不会删除非 admin 前缀的业务路由行。

- **菜单归类**：模块种子的菜单行写 `module_code = "MALL"`（同样可以不写旧枚举列）。管理台 `GetNavigation` 的套餐白名单过滤按生效 code 比对；菜单侧未归类（生效 code 为空）保持 fail-open（目录/容器不受影响）。

### 第 3 步：配置套餐白名单

管理台 → 租户管理 → 套餐管理 → 选择套餐 → 模块白名单多选：

- 下拉数据源是 `GET /admin/v1/business-modules`，会直接出现"商城（MALL）"（`status = OFF` 的不展示）；
- 勾选保存时前端提交 `moduleCode: "MALL"`（`CreatePlanModule`），删除时按生效 code 匹配已有行；
- 对应的 `sys_plan_modules` 行：`module_code = 'MALL'`、旧枚举列 `module = NULL`；
- 也可以通过 RPC / SQL 配置：

```sql
INSERT INTO sys_plan_modules (plan_id, module_code, created_at, updated_at)
VALUES (<plan_id>, 'MALL', now(), now());
```

**这是刻意不种子化的一步**：哪个套餐能开哪个业务模块是运营/商业决定，不是代码决定。

### 第 4 步：验证

1. 注册表发现接口返回新模块：`GET /admin/v1/business-modules`（平台管理员）中可见 `{code:"MALL", name:"商城", status:"ON", sort:200}`；
2. 路由与菜单：`sys_apis.business_module_code = 'MALL'` 且菜单 `module_code = 'MALL'`；
3. 白名单生效：绑定该套餐的租户调用 `/mall/v1/...` 路由返回成功（不再 403 `module not allowed`）；
4. 未加入白名单的套餐租户调用同一路由 → 403，reason/message 为 `module not allowed`；
5. 自检命令：

```bash
cd backend
cargo test -p admin module_code          # 字符串 code 与套餐白名单回归
cargo test -p admin list_business_modules # 注册表发现接口
```

## 5. 租户闸门判定（API 面）

`TenantAccessChecker` 第 3 段读取路由行的**生效 code**（`business_module_code` 优先，回退 `business_module`），再取该租户套餐 `sys_plan_modules` 全部行的**生效 code**（`module_code` 优先，回退 `module`）做集合包含判定：

- 生效 code 为空或 `MODULE_UNSPECIFIED` → `module not allowed`；
- 租户未挂套餐 → `no subscription plan`；
- 套餐白名单为空 → `tenant plan has no whitelisted modules`；
- 生效 code 不在套餐白名单 → `module not allowed`；
- 兼容旧行：只有枚举列的路由行与只有枚举列的旧白名单行按枚举名正常比对；新旧混配（旧路由枚举列 + 新白名单 `module_code`）按同名放行。

菜单侧 `GetNavigation` 使用同样口径按生效 code 过滤（未归类菜单保留）。

## 6. 升级与兼容

- **表结构迁移**：升级时幂等补列（`ALTER TABLE ... ADD COLUMN IF NOT EXISTS`）并创建 `sys_business_modules`；全新库由实体目录直接建齐；
- **历史数据**：所有旧枚举行原样工作，无需回填；服务读面总会把生效 code 放在 `module_code` / `business_module_code` 返回（旧行如 `DICT` 读回 `module_code = "DICT"`，同时枚举字段保留 `DICT` 对应值）；
- **服务写面**：写内置模块仍双写两列；写自定义 code 只写字符串列；proto 零值不覆盖已存自定义 code；
- **注册表状态**：`status = OFF` 仅从下拉隐藏，不拦截闸门（闸门只认套餐白名单）；需要停止某模块给租户使用，请从相关套餐白名单移除其行或删除套餐绑定；
- **前端兼容**：注册表 RPC 未返回或失败时，三端套餐抽屉回退内置 13 项并仍按 i18n 展示；注册表返回自定义 code 时缺展示名回退显示 `code`。

## 7. 边界

- 目前注册表只有发现接口（`ListBusinessModules`），没有管理台 CRUD RPC；登记/改名/停用通过业务模块种子或数据库运维完成；
- 新增业务模块**不需要**修改 `identity.service.v1.Module` 枚举、套餐白名单硬编码清单或三端前端源码；
- 三棵前端快照与契约快照受清单门保护：升级前端/契约只走整树同步与生成链路，不手改快照文件。
