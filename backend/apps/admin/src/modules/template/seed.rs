//! The module's boot seeds — idempotent by natural key (never by
//! fixed id, so they never collide with the admin seeds' id space or
//! need sequence realignment):
//!
//! * menus — one catalog + one page under module `TEMPLATE`, keyed by
//!   the page row's existence;
//! * permission — `template:manage_notice` bound to the platform-admin
//!   and tenant-manager-template roles (looked up by code, skipped
//!   when absent);
//! * sys_apis — the module's route table upserted by (path, method);
//!   the runtime gate (TenantAccessChecker) rejects unregistered
//!   routes fail-closed, so this sync is what makes the module's
//!   routes reachable for tenant viewers.
//!
//! Order in the assembly binary: AFTER the admin seeds (the roles and
//! the menus table must exist).

use std::sync::Arc;

use crate::admin::state::AppState;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, Set};

/// The plan-module registration is an OPERATOR step, deliberately not
/// seeded: which plans may open `TEMPLATE` is a business decision
/// (admin console → plan management). Until registered, tenant viewers get
/// 403 on the module's routes (platform viewers bypass the plan
/// stage).
pub const BUSINESS_MODULE: &str = "TEMPLATE";

pub async fn run(state: &Arc<AppState>) -> Result<(), String> {
    seed_business_module(state).await?;
    seed_menu(state).await?;
    seed_permission(state).await?;
    sync_apis(state).await?;
    Ok(())
}

/// Registers the module code in the business-module registry (issue #29):
/// plan whitelists and the discovery RPC (`ListBusinessModules`) read this
/// table, so a custom module code appears in the plan-whitelist dropdown
/// without touching any platform enum. Idempotent by code (fill-missing).
async fn seed_business_module(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_business_modules as bm;
    let exists = bm::Entity::find()
        .filter(bm::Column::Code.eq(BUSINESS_MODULE))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .is_some();
    if exists {
        return Ok(());
    }
    bm::ActiveModel {
        code: Set(Some(BUSINESS_MODULE.into())),
        name: Set(Some("公告".into())),
        status: Set(Some("ON".into())),
        sort_order: Set(Some(100)),
        created_at: Set(Some(crate::admin::data::now())),
        updated_at: Set(Some(crate::admin::data::now())),
        ..Default::default()
    }
    .insert(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// One catalog + one page menu, keyed by their absolute paths and owned by
/// the module (`origin = MODULE:<module>`) so the admin manifest convergence
/// never deletes or overwrites them. The page's component matches the
/// frontend module convention (`notice/notices/index`).
async fn seed_menu(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_menus as menus;
    let meta = |title: &str, order: i32| {
        serde_json::json!({
            "title": title, "icon": "lucide:megaphone", "order": order,
        })
    };
    let origin = format!("MODULE:{BUSINESS_MODULE}");
    let catalog = match menus::Entity::find()
        .filter(menus::Column::Module.eq(BUSINESS_MODULE))
        .filter(menus::Column::Path.eq("/notice"))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?
    {
        Some(row) => {
            let mut a: menus::ActiveModel = row.into();
            a.parent_id = Set(None);
            a.type_column = Set(Some("CATALOG".into()));
            a.name = Set("Notice".into());
            a.component = Set(Some("".into()));
            a.meta = Set(Some(meta("公告", 200)));
            a.module = Set(Some(BUSINESS_MODULE.into()));
            a.module_code = Set(Some(BUSINESS_MODULE.into()));
            a.origin = Set(Some(origin.clone()));
            a.updated_at = Set(Some(crate::admin::data::now()));
            a.update(&state.db).await.map_err(|e| e.to_string())?
        }
        None => menus::ActiveModel {
            parent_id: Set(None),
            type_column: Set(Some("CATALOG".into())),
            path: Set(Some("/notice".into())),
            name: Set("Notice".into()),
            component: Set(Some("".into())),
            module: Set(Some(BUSINESS_MODULE.into())),
            module_code: Set(Some(BUSINESS_MODULE.into())),
            meta: Set(Some(meta("公告", 200))),
            status: Set(Some("ON".into())),
            origin: Set(Some(origin.clone())),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .map_err(|e| e.to_string())?,
    };
    match menus::Entity::find()
        .filter(menus::Column::Module.eq(BUSINESS_MODULE))
        .filter(menus::Column::Path.eq("/notice/notices"))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?
    {
        Some(row) => {
            let mut a: menus::ActiveModel = row.into();
            a.parent_id = Set(Some(catalog.id));
            a.type_column = Set(Some("EMBEDDED".into()));
            a.name = Set("NoticeList".into());
            a.component = Set(Some("notice/notices/index".into()));
            a.meta = Set(Some(meta("公告管理", 1)));
            a.module = Set(Some(BUSINESS_MODULE.into()));
            a.module_code = Set(Some(BUSINESS_MODULE.into()));
            a.origin = Set(Some(origin));
            a.updated_at = Set(Some(crate::admin::data::now()));
            a.update(&state.db).await.map_err(|e| e.to_string())?;
        }
        None => {
            menus::ActiveModel {
                parent_id: Set(Some(catalog.id)),
                type_column: Set(Some("EMBEDDED".into())),
                path: Set(Some("/notice/notices".into())),
                name: Set("NoticeList".into()),
                component: Set(Some("notice/notices/index".into())),
                module: Set(Some(BUSINESS_MODULE.into())),
                module_code: Set(Some(BUSINESS_MODULE.into())),
                meta: Set(Some(meta("公告管理", 1))),
                status: Set(Some("ON".into())),
                origin: Set(Some(origin)),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The manage permission, bound to the platform-admin role and the
/// tenant-manager TEMPLATE role (both looked up by code — the roles
/// ride the admin seeds).
async fn seed_permission(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_permissions as perms;
    use crate::admin::data::sys_role_permissions as role_perms;
    use crate::admin::data::sys_roles as roles;
    const CODE: &str = "template:manage_notice";

    let existing = perms::Entity::find()
        .filter(perms::Column::Code.eq(CODE))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let origin = format!("MODULE:{BUSINESS_MODULE}");
    let permission_id = match existing {
        Some(p) => {
            let mut a: perms::ActiveModel = p.clone().into();
            a.origin = Set(Some(origin.clone()));
            a.updated_at = Set(Some(crate::admin::data::now()));
            a.update(&state.db).await.map_err(|e| e.to_string())?;
            p.id
        }
        None => {
            perms::ActiveModel {
                name: Set("公告管理".into()),
                code: Set(CODE.into()),
                group_id: Set(None),
                origin: Set(Some(origin)),
                status: Set(Some("ON".into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(&state.db)
            .await
            .map_err(|e| e.to_string())?
            .id
        }
    };

    // Bind the module page menu to the module permission so role navigation
    // and permission views resolve the same ownership chain as admin menus.
    if let Some(menu) = crate::admin::data::sys_menus::Entity::find()
        .filter(crate::admin::data::sys_menus::Column::Module.eq(BUSINESS_MODULE))
        .filter(crate::admin::data::sys_menus::Column::Path.eq("/notice/notices"))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?
    {
        let bound = crate::admin::data::sys_permission_menus::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(
                        crate::admin::data::sys_permission_menus::Column::PermissionId
                            .eq(Some(permission_id)),
                    )
                    .add(
                        crate::admin::data::sys_permission_menus::Column::MenuId.eq(Some(menu.id)),
                    ),
            )
            .count(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        if bound == 0 {
            crate::admin::data::sys_permission_menus::ActiveModel {
                permission_id: Set(Some(permission_id)),
                menu_id: Set(Some(menu.id)),
                full_path: Set(Some("/notice/notices".into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        }
    }

    for role_code in ["platform:admin", "template:tenant:manager"] {
        let Some(role) = roles::Entity::find()
            .filter(roles::Column::Code.eq(role_code))
            .one(&state.db)
            .await
            .map_err(|e| e.to_string())?
        else {
            continue;
        };
        let bound = role_perms::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(role_perms::Column::RoleId.eq(Some(role.id)))
                    .add(role_perms::Column::PermissionId.eq(Some(permission_id))),
            )
            .count(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        if bound > 0 {
            continue;
        }
        role_perms::ActiveModel {
            tenant_id: Set(Some(0)),
            role_id: Set(Some(role.id)),
            permission_id: Set(Some(permission_id)),
            effect: Set(Some("ALLOW".into())),
            status: Set(Some("ON".into())),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The module's route table upserted by (path, method): every
/// non-shadowed generated route lands as a sys_apis row with
/// `business_module = TEMPLATE` — the runtime gate reads that column
/// to classify the route into the plan-module whitelist. Idempotent:
/// existing rows are updated in place (a stale business_module
/// self-heals on the next boot). Legacy identity-less rows (planted by
/// the pre-fix seed that skipped path/method) are purged first with
/// their api_id bindings — the upsert could never match them.
async fn sync_apis(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_apis;
    purge_identityless_rows(state).await?;
    for spec in crate::proto::gen::template::routes::ROUTES {
        if spec.shadowed {
            continue;
        }
        let existing = sys_apis::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_apis::Column::Path.eq(spec.path))
                    .add(sys_apis::Column::Method.eq(spec.method)),
            )
            .one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        let payload = sys_apis::ActiveModel {
            path: Set(Some(spec.path.to_string())),
            method: Set(Some(spec.method.to_string())),
            operation: Set(Some(spec.operation_id.to_string())),
            module: Set(Some(BUSINESS_MODULE.into())),
            business_module: Set(Some(BUSINESS_MODULE.into())),
            business_module_code: Set(Some(BUSINESS_MODULE.into())),
            scope: Set(Some("ADMIN".into())),
            status: Set(Some("ON".into())),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        match existing {
            Some(row) => {
                let mut a: sys_apis::ActiveModel = row.into();
                a.operation = payload.operation;
                a.module = payload.module;
                a.business_module = payload.business_module;
                a.business_module_code = payload.business_module_code;
                a.scope = payload.scope;
                a.status = payload.status;
                a.updated_at = payload.updated_at;
                a.update(&state.db).await.map_err(|e| e.to_string())?;
            }
            None => {
                payload.insert(&state.db).await.map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// The legacy bad rows: the pre-fix seed inserted without path/method,
/// so they carry no endpoint identity — the upsert's natural-key lookup
/// can never match them and they accumulated one set per boot. This
/// module owns them: purge by the module tag, cascading the api_id
/// bindings (endpoint-keyed bindings cannot exist for identity-less
/// rows). The admin face's sync deliberately leaves them alone.
async fn purge_identityless_rows(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_apis;
    use crate::admin::data::sys_permission_apis;
    let bad = sys_apis::Entity::find()
        .filter(
            sea_orm::Condition::all()
                .add(sys_apis::Column::BusinessModule.eq(BUSINESS_MODULE))
                .add(
                    sea_orm::Condition::any()
                        .add(sys_apis::Column::Path.is_null())
                        .add(sys_apis::Column::Method.is_null()),
                ),
        )
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    if bad.is_empty() {
        return Ok(());
    }
    let bad_ids: Vec<i64> = bad.iter().map(|r| r.id).collect();
    sys_permission_apis::Entity::delete_many()
        .filter(sys_permission_apis::Column::ApiId.is_in(bad_ids.clone()))
        .exec(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    sys_apis::Entity::delete_many()
        .filter(sys_apis::Column::Id.is_in(bad_ids))
        .exec(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::data::sys_apis as apis;
    use crate::admin::data::sys_permission_apis as perm_apis;
    use crate::testsupport::test_state;
    use std::collections::BTreeSet;

    fn expected_routes() -> BTreeSet<(String, String)> {
        crate::proto::gen::template::routes::ROUTES
            .iter()
            .filter(|spec| !spec.shadowed)
            .map(|spec| (spec.path.to_string(), spec.method.to_string()))
            .collect()
    }

    /// Module ownership: the two menu rows carry `MODULE:TEMPLATE` and the
    /// module permission is module-owned and bound to the page menu; repeated
    /// boots do not duplicate any of them.
    #[tokio::test]
    async fn seed_owns_its_menu_permission_and_menu_binding() {
        use crate::admin::data::{
            sys_menus as menus, sys_permission_menus as perm_menus, sys_permissions as perms,
        };
        use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
        let state = test_state().await;
        run(&state).await.unwrap();
        run(&state).await.unwrap();

        let rows = menus::Entity::find()
            .filter(menus::Column::Module.eq(BUSINESS_MODULE))
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "catalog + page only");
        assert!(rows
            .iter()
            .all(|m| m.origin.as_deref() == Some("MODULE:TEMPLATE")));
        let page = rows
            .iter()
            .find(|m| m.path.as_deref() == Some("/notice/notices"))
            .expect("page menu");
        let perms = perms::Entity::find()
            .filter(perms::Column::Code.eq("template:manage_notice"))
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(perms.len(), 1, "permission not duplicated across boots");
        let perm = &perms[0];
        assert_eq!(perm.origin.as_deref(), Some("MODULE:TEMPLATE"));
        let bindings = perm_menus::Entity::find()
            .filter(perm_menus::Column::PermissionId.eq(Some(perm.id)))
            .filter(perm_menus::Column::MenuId.eq(Some(page.id)))
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(bindings.len(), 1, "page menu bound exactly once");
        assert_eq!(bindings[0].full_path.as_deref(), Some("/notice/notices"));
    }

    /// The seed is idempotent and registers the real routes: two boots
    /// in a row leave exactly the module's route set, every row carrying
    /// its (path, method) identity (issue #27 — the pre-fix seed planted
    /// identity-less rows one set per boot and the real routes never
    /// registered, so the tenant gate answered 403 for the whole module).
    #[tokio::test]
    async fn seed_run_is_idempotent_and_registers_real_routes() {
        let state = test_state().await;
        run(&state).await.unwrap();
        run(&state).await.unwrap();

        let rows = apis::Entity::find()
            .filter(apis::Column::BusinessModule.eq(BUSINESS_MODULE))
            .all(&state.db)
            .await
            .unwrap();
        let expected = expected_routes();
        assert_eq!(rows.len(), expected.len(), "no orphan rows accumulate");
        let mut seen = BTreeSet::new();
        for row in &rows {
            let path = row.path.as_deref().expect("path registered");
            let method = row.method.as_deref().expect("method registered");
            assert!(!path.is_empty() && !method.is_empty());
            assert!(
                seen.insert((path.to_string(), method.to_uppercase())),
                "duplicate (path, method): {path} {method}"
            );
        }
        assert_eq!(seen, expected, "the registered set is the route table");
        for row in &rows {
            assert_eq!(
                row.business_module_code.as_deref(),
                Some(BUSINESS_MODULE),
                "the module code column mirrors the legacy enum column"
            );
        }
        let registry = crate::admin::data::sys_business_modules::Entity::find()
            .filter(crate::admin::data::sys_business_modules::Column::Code.eq(BUSINESS_MODULE))
            .one(&state.db)
            .await
            .unwrap();
        assert!(
            registry.is_some(),
            "the module registers itself in sys_business_modules"
        );
    }

    /// The purge sweeps the pre-fix legacy rows (NULL identity) together
    /// with their api_id bindings, then registers the real routes.
    #[tokio::test]
    async fn purge_sweeps_legacy_identityless_rows() {
        let state = test_state().await;
        let bad = apis::ActiveModel {
            business_module: Set(Some(BUSINESS_MODULE.into())),
            operation: Set(Some("/notice.service.v1.NoticeService/List".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();
        perm_apis::ActiveModel {
            api_id: Set(Some(bad.id)),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();

        run(&state).await.unwrap();

        assert!(
            apis::Entity::find_by_id(bad.id)
                .one(&state.db)
                .await
                .unwrap()
                .is_none(),
            "the legacy identity-less row is purged"
        );
        let bound = perm_apis::Entity::find()
            .filter(perm_apis::Column::ApiId.eq(bad.id))
            .all(&state.db)
            .await
            .unwrap();
        assert!(bound.is_empty(), "its api_id bindings are cascade-cleared");
        let rows = apis::Entity::find()
            .filter(apis::Column::BusinessModule.eq(BUSINESS_MODULE))
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(rows.len(), expected_routes().len());
    }
}
