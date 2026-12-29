//! Boot-time convergence of the code-owned RBAC surface:
//!
//! 1. admin API sync (OpenAPI asset → `sys_apis`);
//! 2. menu manifest sync (canonical catalog → `sys_menus`, with `origin`
//!    ownership and legacy seed convergence);
//! 3. permission derivation (menus + APIs → `sys_permissions` / groups);
//! 4. semantic default role bindings (platform admin = all menus + APIs;
//!    tenant manager template = manifest tenant-visible menus + APIs minus
//!    the platform-only prefix denylist).
//!
//! Every step is idempotent and runs on every boot: upgrades converge without
//! operator action, while `origin` keeps module-owned and manual rows safe.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set, TransactionTrait};

use crate::admin::data::sys_menus;
use crate::admin::state::AppState;

/// The retired fixed-ID seed menu paths (the pre-manifest catalog): rows still
/// carrying one of these paths with a NULL origin are legacy seed leftovers
/// and converge away. Rows on these paths with an explicit `MANUAL`/`MODULE:`
/// origin are operator/module data and stay untouched.
pub(crate) const LEGACY_SEED_MENU_PATHS: &[&str] = &[
    "/dashboard",
    "/dashboard/console",
    "/system",
    "/system/user",
    "/system/role",
    "/system/menu",
    "/system/org",
    "/system/position",
    "/system/api",
    "/system/permission",
    "/system/permission-group",
    "/system/policy",
    "/system/permission-audit",
    "/dict",
    "/dict/type",
    "/dict/entry",
    "/dict/language",
    "/dict/i18n",
    "/tenant",
    "/tenant/list",
    "/tenant/plan",
    "/log",
    "/log/login",
    "/log/api",
    "/log/operation",
    "/log/data-access",
    "/log/script",
    "/message",
    "/message/list",
    "/message/category",
    "/notification",
    "/notification/channels",
    "/notification/rules",
    "/notification/deliveries",
    "/notification/templates",
    "/notification/subscriptions",
    // Old template-module seed paths (module seed now claims them as MODULE;
    // listed here so their legacy derived permission codes converge too).
    "/notice",
    "/notice/notices",
];

/// Legacy menu rows used to compute the previously derived permission codes
/// (path, menu type, title). Delete-segment ownership: codes derived from
/// these rows but absent from the current derivation are legacy leftovers.
pub(crate) const LEGACY_SEED_MENU_ROWS: &[(&str, &str, &str)] = &[
    ("/dashboard", "CATALOG", "仪表盘"),
    ("/dashboard/console", "MENU", "控制台"),
    ("/system", "CATALOG", "系统管理"),
    ("/system/user", "MENU", "用户管理"),
    ("/system/role", "MENU", "角色管理"),
    ("/system/menu", "MENU", "菜单管理"),
    ("/system/org", "MENU", "组织管理"),
    ("/system/position", "MENU", "职位管理"),
    ("/system/api", "MENU", "接口管理"),
    ("/system/permission", "MENU", "权限管理"),
    ("/system/permission-group", "MENU", "权限组"),
    ("/system/policy", "MENU", "策略日志"),
    ("/system/permission-audit", "MENU", "权限审计"),
    ("/dict", "CATALOG", "字典管理"),
    ("/dict/type", "MENU", "字典类型"),
    ("/dict/entry", "MENU", "字典条目"),
    ("/dict/language", "MENU", "语言管理"),
    ("/dict/i18n", "MENU", "国际化"),
    ("/tenant", "CATALOG", "租户管理"),
    ("/tenant/list", "MENU", "租户列表"),
    ("/tenant/plan", "MENU", "套餐管理"),
    ("/log", "CATALOG", "日志管理"),
    ("/log/login", "MENU", "登录日志"),
    ("/log/api", "MENU", "API日志"),
    ("/log/operation", "MENU", "操作日志"),
    ("/log/data-access", "MENU", "数据访问日志"),
    ("/log/script", "MENU", "脚本日志"),
    ("/message", "CATALOG", "消息管理"),
    ("/message/list", "MENU", "消息列表"),
    ("/message/category", "MENU", "消息分类"),
    ("/notification", "CATALOG", "通知管理"),
    ("/notification/channels", "MENU", "通知渠道"),
    ("/notification/rules", "MENU", "通知规则"),
    ("/notification/deliveries", "MENU", "投递台账"),
    ("/notification/templates", "MENU", "通知模板"),
    ("/notification/subscriptions", "MENU", "通知订阅"),
    ("/notice", "CATALOG", "公告"),
    ("/notice/notices", "EMBEDDED", "公告管理"),
];

/// APIs the tenant-manager template is NOT granted (platform-only faces).
/// Modeled on the menu authority gates: everything else is granted (fail-open
/// for new tenant-visible endpoints, explicit denylist for platform domains).
pub(crate) const TENANT_MANAGER_DENIED_API_PREFIXES: &[&str] = &[
    "/admin/v1/tenants",
    "/admin/v1/plans",
    "/admin/v1/plan-modules",
    "/admin/v1/plan-quotas",
    "/admin/v1/permissions",
    "/admin/v1/perm-codes",
    "/admin/v1/permission-groups",
    "/admin/v1/menus",
    "/admin/v1/apis",
    "/admin/v1/login-audit-logs",
    "/admin/v1/api-audit-logs",
    "/admin/v1/operation-audit-logs",
    "/admin/v1/permission-audit-logs",
    "/admin/v1/data-access-audit-logs",
    "/admin/v1/policy-evaluation-logs",
    "/admin/v1/notification-rules",
    "/admin/v1/notification-templates",
    "/admin/v1/notification-deliveries",
    "/admin/v1/dict",
    "/admin/v1/login-policies",
    "/admin/v1/configs",
    "/admin/v1/access-keys",
    "/admin/v1/scripts",
    "/admin/v1/script",
    "/admin/v1/online-session",
    "/admin/v1/server-monitor",
    "/admin/v1/monitor-alert-rules",
    "/admin/v1/redis-cache-monitor",
    "/admin/v1/system-tasks",
    "/admin/v1/ai/providers",
    "/admin/v1/ai/query",
];

pub(crate) fn is_tenant_manager_denied_api_path(path: &str) -> bool {
    TENANT_MANAGER_DENIED_API_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

/// Menu-sync report (counts for the boot summary log and tests).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MenuSyncReport {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
}

/// Computes every row's full path from its stored parent chain with the one
/// shared join doctrine (`join_menu_full_path`). Cycles and missing parents
/// fall back to the row's own path so a dirty tree cannot hang the boot.
pub(crate) fn menu_full_paths(rows: &[sys_menus::Model]) -> HashMap<i64, String> {
    let by_id: HashMap<i64, &sys_menus::Model> = rows.iter().map(|r| (r.id, r)).collect();
    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        let mut parts: Vec<String> = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();
        let mut cur = Some(row.id);
        let mut broken = false;
        while let Some(id) = cur {
            if !seen.insert(id) {
                broken = true;
                break;
            }
            let Some(node) = by_id.get(&id) else {
                broken = true;
                break;
            };
            parts.push(node.path.clone().unwrap_or_default());
            cur = node.parent_id;
        }
        let full = if broken {
            row.path.clone().unwrap_or_default()
        } else {
            parts.reverse();
            let mut full = String::new();
            for part in &parts {
                full = crate::admin::services::menu::join_menu_full_path(&full, part);
            }
            full
        };
        out.insert(row.id, full);
    }
    out
}

/// Boot convergence step 2: converge `sys_menus` to the canonical manifest.
pub async fn sync_menu_manifest(state: &Arc<AppState>) -> Result<MenuSyncReport, String> {
    let manifest = crate::admin::menu_manifest::parse()?;
    let manifest_paths: HashSet<&str> = manifest
        .parents
        .iter()
        .map(|m| m.full_path.as_str())
        .collect();
    let legacy_paths: HashSet<&str> = LEGACY_SEED_MENU_PATHS.iter().copied().collect();

    let txn = state.db.begin().await.map_err(|e| e.to_string())?;
    let result = sync_menu_manifest_in_txn(&txn, &manifest, &manifest_paths, &legacy_paths).await;
    match result {
        Ok(report) => {
            txn.commit().await.map_err(|e| e.to_string())?;
            Ok(report)
        }
        Err(error) => {
            let _ = txn.rollback().await;
            Err(error)
        }
    }
}

async fn sync_menu_manifest_in_txn(
    txn: &sea_orm::DatabaseTransaction,
    manifest: &crate::admin::menu_manifest::Manifest,
    manifest_paths: &HashSet<&str>,
    legacy_paths: &HashSet<&str>,
) -> Result<MenuSyncReport, String> {
    // Duplicate full paths converge onto the smallest id before anything else.
    crate::admin::services::menu::collapse_duplicate_menu_paths(txn)
        .await
        .map_err(|e| format!("menu sync: collapse duplicates: {}", e.message))?;

    let rows = sys_menus::Entity::find()
        .all(txn)
        .await
        .map_err(|e| e.to_string())?;
    let full_paths = menu_full_paths(&rows);

    let now = crate::admin::data::now();
    let mut remove_ids: Vec<i64> = Vec::new();
    let mut adopt_origins: Vec<(i64, String)> = Vec::new();
    for row in &rows {
        let full_path = full_paths.get(&row.id).map(String::as_str).unwrap_or("");
        let in_manifest = manifest_paths.contains(full_path);
        let origin = row.origin.as_deref();
        if in_manifest {
            // Adopted by the manifest upsert below (sets origin = ADMIN).
            continue;
        }
        match origin {
            Some("ADMIN") => remove_ids.push(row.id),
            Some(o) if o.starts_with("MODULE:") || o == "MANUAL" => {}
            Some(_) => {}
            None => {
                if legacy_paths.contains(full_path) {
                    remove_ids.push(row.id);
                } else if row.module.as_deref() == Some("TEMPLATE") {
                    adopt_origins.push((row.id, "MODULE:TEMPLATE".into()));
                } else {
                    // Unknown legacy row: preserve as operator data.
                    adopt_origins.push((row.id, "MANUAL".into()));
                }
            }
        }
    }
    let remove_set: HashSet<i64> = remove_ids.iter().copied().collect();

    // Surviving children of removed rows are re-rooted and keep their identity
    // (their absolute path becomes the stored path).
    for row in &rows {
        if remove_set.contains(&row.id) {
            continue;
        }
        if let Some(parent) = row.parent_id {
            if remove_set.contains(&parent) {
                let full = full_paths
                    .get(&row.id)
                    .cloned()
                    .unwrap_or_else(|| row.path.clone().unwrap_or_default());
                let mut a: sys_menus::ActiveModel = row.clone().into();
                a.parent_id = Set(None);
                a.path = Set(Some(full));
                a.updated_at = Set(Some(now));
                a.update(txn).await.map_err(|e| e.to_string())?;
            }
        }
    }

    if !remove_ids.is_empty() {
        crate::admin::data::sys_permission_menus::Entity::delete_many()
            .filter(
                crate::admin::data::sys_permission_menus::Column::MenuId.is_in(remove_ids.clone()),
            )
            .exec(txn)
            .await
            .map_err(|e| e.to_string())?;
        sys_menus::Entity::delete_many()
            .filter(sys_menus::Column::Id.is_in(remove_ids.clone()))
            .exec(txn)
            .await
            .map_err(|e| e.to_string())?;
    }
    for (id, origin) in &adopt_origins {
        if let Some(row) = sys_menus::Entity::find_by_id(*id)
            .one(txn)
            .await
            .map_err(|e| e.to_string())?
        {
            let mut a: sys_menus::ActiveModel = row.into();
            a.origin = Set(Some(origin.clone()));
            a.updated_at = Set(Some(now));
            a.update(txn).await.map_err(|e| e.to_string())?;
        }
    }

    // Manifest upsert (pre-order: parents before children).
    let remaining = sys_menus::Entity::find()
        .all(txn)
        .await
        .map_err(|e| e.to_string())?;
    let remaining_paths = menu_full_paths(&remaining);
    let mut by_path: HashMap<String, sys_menus::Model> = HashMap::new();
    for row in remaining {
        if let Some(fp) = remaining_paths.get(&row.id) {
            by_path.entry(fp.clone()).or_insert(row);
        }
    }
    let mut ids_by_path: HashMap<String, i64> = HashMap::new();
    let mut added = 0usize;
    let mut updated = 0usize;
    for menu in &manifest.parents {
        let parent_id = menu
            .parent_full_path
            .as_ref()
            .and_then(|p| ids_by_path.get(p).copied());
        if let Some(existing) = by_path.get(&menu.full_path) {
            let mut a: sys_menus::ActiveModel = existing.clone().into();
            a.parent_id = Set(parent_id);
            a.type_column = Set(Some(menu.menu_type.clone()));
            a.path = Set(Some(menu.full_path.clone()));
            a.name = Set(menu.name.clone());
            a.component = Set(menu.component.clone());
            a.meta = Set(Some(menu.meta.clone()));
            a.module = Set(menu.module.clone());
            a.module_code = Set(menu.module.clone());
            a.origin = Set(Some("ADMIN".into()));
            a.updated_at = Set(Some(now));
            a.update(txn).await.map_err(|e| e.to_string())?;
            ids_by_path.insert(menu.full_path.clone(), existing.id);
            updated += 1;
        } else {
            let inserted = sys_menus::ActiveModel {
                parent_id: Set(parent_id),
                type_column: Set(Some(menu.menu_type.clone())),
                path: Set(Some(menu.full_path.clone())),
                name: Set(menu.name.clone()),
                component: Set(menu.component.clone()),
                meta: Set(Some(menu.meta.clone())),
                module: Set(menu.module.clone()),
                module_code: Set(menu.module.clone()),
                status: Set(Some("ON".into())),
                origin: Set(Some("ADMIN".into())),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(txn)
            .await
            .map_err(|e| e.to_string())?;
            ids_by_path.insert(menu.full_path.clone(), inserted.id);
            added += 1;
        }
    }

    Ok(MenuSyncReport {
        added,
        updated,
        removed: remove_ids.len(),
    })
}

/// Boot convergence step 4: refresh the semantic default role bindings on
/// every boot so new menus/APIs are granted to the platform superuser and the
/// tenant-manager template without manual UI steps.
pub async fn refresh_default_role_bindings(state: &Arc<AppState>) -> Result<(), String> {
    let txn = state.db.begin().await.map_err(|e| e.to_string())?;
    let result = refresh_default_role_bindings_in_txn(&txn).await;
    match result {
        Ok(()) => txn.commit().await.map_err(|e| e.to_string()),
        Err(error) => {
            let _ = txn.rollback().await;
            Err(error)
        }
    }
}

async fn refresh_default_role_bindings_in_txn(
    txn: &sea_orm::DatabaseTransaction,
) -> Result<(), String> {
    use crate::admin::data::{
        sys_apis, sys_permission_apis, sys_permission_menus, sys_permissions,
    };
    let now = crate::admin::data::now();
    let menus = sys_menus::Entity::find()
        .all(txn)
        .await
        .map_err(|e| e.to_string())?;
    let menu_paths = menu_full_paths(&menus);
    let apis = sys_apis::Entity::find()
        .all(txn)
        .await
        .map_err(|e| e.to_string())?;
    let manifest = crate::admin::menu_manifest::parse();
    let tenant_visible = manifest
        .as_ref()
        .map(|m| m.tenant_visible_paths())
        .unwrap_or_default();

    for (code, is_platform) in [("sys:platform_admin", true), ("sys:tenant_manager", false)] {
        let Some(perm) = sys_permissions::Entity::find()
            .filter(sys_permissions::Column::Code.eq(code))
            .one(txn)
            .await
            .map_err(|e| e.to_string())?
        else {
            tracing::warn!(
                target: "rushwind.admin.seed",
                code,
                "default role binding skipped: permission row missing"
            );
            continue;
        };

        // Whole-binding replacement: the default permission owns its binding set.
        sys_permission_menus::Entity::delete_many()
            .filter(sys_permission_menus::Column::PermissionId.eq(Some(perm.id)))
            .exec(txn)
            .await
            .map_err(|e| e.to_string())?;
        sys_permission_apis::Entity::delete_many()
            .filter(sys_permission_apis::Column::PermissionId.eq(Some(perm.id)))
            .exec(txn)
            .await
            .map_err(|e| e.to_string())?;

        for menu in &menus {
            let full_path = menu_paths.get(&menu.id).cloned().unwrap_or_default();
            let allowed = if is_platform {
                true
            } else {
                tenant_visible.contains(&full_path)
            };
            if !allowed {
                continue;
            }
            sys_permission_menus::ActiveModel {
                permission_id: Set(Some(perm.id)),
                menu_id: Set(Some(menu.id)),
                full_path: Set((!full_path.is_empty()).then_some(full_path)),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(txn)
            .await
            .map_err(|e| e.to_string())?;
        }

        for api in &apis {
            let (Some(path), Some(method)) = (api.path.clone(), api.method.clone()) else {
                continue;
            };
            if !is_platform && is_tenant_manager_denied_api_path(&path) {
                continue;
            }
            sys_permission_apis::ActiveModel {
                permission_id: Set(Some(perm.id)),
                api_id: Set(Some(api.id)),
                endpoint_path: Set(Some(path)),
                endpoint_method: Set(Some(method.to_uppercase())),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(txn)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// One-time legacy convergence helper for permission rows, shared with the
/// permission service delete segment: the codes the retired seed menu rows
/// used to derive. Such rows (legacy NULL origin) are leftovers unless the
/// current derivation still produces the code.
pub(crate) fn legacy_derived_codes() -> HashSet<String> {
    LEGACY_SEED_MENU_ROWS
        .iter()
        .map(|(path, menu_type, title)| {
            crate::admin::services::permission::menu_code(path, title, menu_type)
        })
        .collect()
}

/// Boot convergence entrypoint (called after the admin seed and every module
/// seed have run): API sync → menu manifest sync → permission sync → default
/// role bindings.
pub async fn sync_surface(state: &Arc<AppState>) -> Result<(), String> {
    // Step 1: admin API sync (template module seeds its own routes).
    super::sync_apis(state).await?;

    // Step 2: menu manifest convergence.
    let menu_report = sync_menu_manifest(state).await?;

    // Step 3: derived permissions (groups / codes / bindings).
    let permission_service = crate::admin::services::PermissionService {
        state: Arc::clone(state),
    };
    permission_service
        .sync_from_sources(0)
        .await
        .map_err(|e| format!("permission sync: {}", e.message))?;

    // Step 4: semantic default role bindings.
    refresh_default_role_bindings(state).await?;

    tracing::info!(
        target: "rushwind.admin.seed",
        menus_added = menu_report.added,
        menus_updated = menu_report.updated,
        menus_removed = menu_report.removed,
        "boot convergence complete"
    );
    Ok(())
}
