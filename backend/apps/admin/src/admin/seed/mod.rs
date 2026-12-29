//! Boot seeds: the non-derived defaults (languages, config keys, built-in
//! roles + metadata, system permission groups + `sys:*` permissions + role
//! grants, notification rules, built-in BI templates, platform admin user).
//!
//! Every section is a natural-key "fill-missing" upsert: partial databases
//! self-heal and administrator edits are never overwritten. Code-owned data
//! (APIs, menus, derived permissions, default role bindings) is converged by
//! [`sync_surface`] after the seeds and every module seed have run.

use std::collections::HashMap;
use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, Set};

use crate::admin::state::AppState;

pub mod sync;

const DEFAULT_USER_PASSWORD: &str = "Abcd@1234";

/// One seed insert — the uniform stringly error path every seed row
/// builder shares. Value-consuming inserts keep the plain chain.
macro_rules! insert_seed {
    ($db:expr, $row:expr) => {{
        $row.insert($db).await.map_err(|e| e.to_string())?
    }};
}

/// Non-derived bootstrap seed (idempotent per natural key). Runs before any
/// module seed and before [`sync_surface`].
pub async fn run(state: &Arc<AppState>) -> Result<(), String> {
    seed_languages(state).await?;
    seed_configs(state).await?;
    seed_roles(state).await?;
    seed_permission_groups(state).await?;
    seed_permissions(state).await?;
    seed_notification_rules(state).await?;
    seed_bi_dashboards(state).await?;
    seed_business_modules(state).await?;
    seed_admin_user(state).await?;
    // Sequence alignment: legacy explicit-id seeding did not advance the
    // serial; realign so the boot convergence syncs never collide on pkey.
    for table in [
        "sys_roles",
        "sys_menus",
        "sys_permissions",
        "sys_permission_groups",
        "sys_users",
        "sys_tenants",
        "sys_org_units",
        "sys_positions",
        "sys_plans",
        "sys_dict_types",
        "sys_languages",
        "sys_notification_channels",
        "sys_notification_rules",
        "notification_templates",
        "sys_bi_dashboards",
        "sys_print_templates",
    ] {
        realign_sequence(&state.db, table).await?;
    }
    Ok(())
}

/// Code-surface convergence: admin API sync → menu manifest sync → permission
/// derivation → semantic default role bindings. Called after all module seeds.
pub async fn sync_surface(state: &Arc<AppState>) -> Result<(), String> {
    sync::sync_surface(state).await
}

/// Sequence alignment: push a table's id serial to the current max(id)
/// (1 when empty). A missing table skips silently (old-database shape).
pub(crate) async fn realign_sequence(
    db: &sea_orm::DatabaseConnection,
    table: &str,
) -> Result<(), String> {
    use sea_orm::ConnectionTrait as _;
    if db.get_database_backend() != sea_orm::DatabaseBackend::Postgres {
        return Ok(());
    }
    let exists = db
        .query_one_raw(sea_orm::Statement::from_string(
            db.get_database_backend(),
            format!(
                "SELECT 1 AS ok FROM information_schema.tables \
                 WHERE table_schema = 'public' AND table_name = '{table}'"
            ),
        ))
        .await
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Ok(());
    }
    db.execute_unprepared(&format!(
        "SELECT setval(pg_get_serial_sequence('{table}', 'id'), \
         GREATEST((SELECT COALESCE(MAX(id), 0) FROM {table}), 1))"
    ))
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The startup API sync: MERGE the embedded OpenAPI endpoint list into
/// `sys_apis` by `(path, method)` — the authorizer's route gate fails closed
/// on unregistered endpoints, so a new contract without this sync 403s the
/// whole tenant face. Errors propagate to the boot sequence.
async fn sync_apis(state: &Arc<AppState>) -> Result<(), String> {
    use sea_orm::TransactionTrait as _;
    let rows = crate::admin::services::api::derived_api_rows()?;
    let svc = crate::admin::services::ApiService {
        state: Arc::clone(state),
    };
    let txn = state.db.begin().await.map_err(|e| e.to_string())?;
    let result = svc.sync_merge_in_txn(&txn, rows, 0).await;
    match result {
        Ok(()) => txn.commit().await.map_err(|e| e.to_string()),
        Err(error) => {
            let _ = txn.rollback().await;
            Err(format!("admin api sync: {}", error.message))
        }
    }
}

/// Built-in BI templates (baseline dashboard layouts): fill-missing-by-code.
async fn seed_bi_dashboards(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::bi_dashboards as dash;
    const CODE: &str = "builtin.bi.basic";
    if dash::Entity::find()
        .filter(dash::Column::Code.eq(CODE))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(());
    }
    insert_seed!(
        &state.db,
        dash::ActiveModel {
            tenant_id: Set(Some(0)),
            name: Set("基础仪表盘模板".into()),
            code: Set(CODE.into()),
            kind: Set(Some("TEMPLATE".into())),
            remark: Set(Some("内置基线：一张柱状图，复制后换成自己的数据集即可".into())),
            payload: Set(Some(
                r#"{"schemaVersion":2,"name":"builtin.bi.basic","grid":{"columns":12,"rowHeight":80,"gap":8},"datasets":[{"id":"ds_sales","name":"月度销售额","type":"static","rows":[{"month":"1月","sales":120},{"month":"2月","sales":180},{"month":"3月","sales":150}]}],"charts":[{"id":"c_bar","title":"月度销售额","datasetId":"ds_sales","type":"bar","x":0,"y":0,"w":6,"h":4,"encoding":{"dimension":"month","measure":"sales"},"aggregation":"sum"}]}"#.into()
            )),
            chart_count: Set(Some(1)),
            is_built_in: Set(Some(true)),
            is_enabled: Set(Some(true)),
            sort_order: Set(Some(1)),
            version: Set(Some(1)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
    );
    Ok(())
}

/// Built-in business-module registry rows (issue #29): fill-missing by code
/// — the plan whitelist dropdown and the tenant gate compare these codes.
/// Custom business modules seed into the same table (appending their rows).
async fn seed_business_modules(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_business_modules as bm;
    let rows = [
        ("DASHBOARD", "仪表盘", 1u32),
        ("OPM", "组织人员", 2),
        ("SYSTEM", "系统管理", 3),
        ("DICT", "数据字典", 4),
        ("TENANT", "租户管理", 5),
        ("PERMISSION", "权限管理", 6),
        ("LOG", "日志审计", 7),
        ("INTERNAL_MESSAGE", "站内消息", 8),
        ("FILE", "文件管理", 9),
        ("TASK", "任务管理", 10),
        ("AI", "AI 助手", 11),
        ("PRINT", "打印模板", 12),
        ("WORKFLOW", "工作流", 13),
    ];
    for (code, name, sort) in rows {
        let exists = bm::Entity::find()
            .filter(bm::Column::Code.eq(code))
            .one(&state.db)
            .await
            .map_err(|e| e.to_string())?
            .is_some();
        if exists {
            continue;
        }
        insert_seed!(
            &state.db,
            bm::ActiveModel {
                code: Set(Some(code.into())),
                name: Set(Some(name.into())),
                status: Set(Some("ON".into())),
                sort_order: Set(Some(sort)),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }
    Ok(())
}

async fn seed_languages(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_languages as langs;
    let rows = [
        ("zh-CN", "简体中文", "简体中文", true, 0u32),
        ("zh-TW", "繁體中文", "繁體中文", false, 0),
        ("en-US", "English", "English", false, 1),
        ("ja-JP", "日本語", "日本語", false, 100),
        ("ko-KR", "한국어", "한국어", false, 100),
        ("es-ES", "Español", "Español", false, 100),
        ("fr-FR", "Français", "Français", false, 100),
    ];
    for (code, name, native, is_default, sort) in rows {
        let exists = langs::Entity::find()
            .filter(langs::Column::LanguageCode.eq(code))
            .count(&state.db)
            .await
            .map_err(|e| e.to_string())?
            > 0;
        if exists {
            continue;
        }
        insert_seed!(
            &state.db,
            langs::ActiveModel {
                language_code: Set(code.into()),
                language_name: Set(name.into()),
                native_name: Set(Some(native.into())),
                is_default: Set(Some(is_default)),
                is_enabled: Set(Some(true)),
                sort_order: Set(Some(sort)),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }
    Ok(())
}

async fn seed_configs(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_configs as configs;
    let seeds = [
        ("密码最小长度", "sys.password.minLen", "8", "INT"),
        (
            "密码最大有效期（天）",
            "sys.password.maxAgeDays",
            "90",
            "INT",
        ),
        ("密码历史记录数", "sys.password.historyCount", "3", "INT"),
    ];
    for (name, key, value, value_type) in seeds {
        let exists = configs::Entity::find()
            .filter(configs::Column::Key.eq(key))
            .count(&state.db)
            .await
            .map_err(|e| e.to_string())?
            > 0;
        if exists {
            continue;
        }
        insert_seed!(
            &state.db,
            configs::ActiveModel {
                name: Set(name.into()),
                key: Set(key.into()),
                value: Set(Some(value.into())),
                value_type: Set(Some(value_type.into())),
                is_built_in: Set(Some(true)),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }
    Ok(())
}

async fn seed_roles(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_role_metadata as role_meta;
    use crate::admin::data::sys_roles as roles;
    struct RoleSeed {
        code: &'static str,
        name: &'static str,
        type_column: &'static str,
        sort_order: u32,
        is_template: bool,
        template_for: Option<&'static str>,
        scope: &'static str,
    }
    let seeds = [
        RoleSeed {
            code: "platform:admin",
            name: "平台管理员",
            type_column: "SYSTEM",
            sort_order: 1,
            is_template: false,
            template_for: None,
            scope: "PLATFORM",
        },
        RoleSeed {
            code: "template:tenant:manager",
            name: "租户管理员模板",
            type_column: "TEMPLATE",
            sort_order: 2,
            is_template: true,
            template_for: Some("tenant:manager"),
            scope: "TENANT",
        },
    ];
    for seed in seeds {
        let existing = roles::Entity::find()
            .filter(roles::Column::Code.eq(seed.code))
            .filter(roles::Column::TenantId.eq(Some(0)))
            .one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        let role_id = match existing {
            Some(row) => row.id,
            None => {
                insert_seed!(
                    &state.db,
                    roles::ActiveModel {
                        tenant_id: Set(Some(0)),
                        name: Set(seed.name.into()),
                        code: Set(seed.code.into()),
                        is_protected: Set(Some(true)),
                        type_column: Set(Some(seed.type_column.into())),
                        data_scope: Set(Some("ALL".into())),
                        status: Set(Some("ON".into())),
                        sort_order: Set(Some(seed.sort_order)),
                        created_at: Set(Some(crate::admin::data::now())),
                        updated_at: Set(Some(crate::admin::data::now())),
                        ..Default::default()
                    }
                )
                .id
            }
        };
        let meta_exists = role_meta::Entity::find()
            .filter(role_meta::Column::RoleId.eq(Some(role_id)))
            .count(&state.db)
            .await
            .map_err(|e| e.to_string())?
            > 0;
        if meta_exists {
            continue;
        }
        insert_seed!(
            &state.db,
            role_meta::ActiveModel {
                tenant_id: Set(Some(0)),
                role_id: Set(Some(role_id)),
                is_template: Set(Some(seed.is_template)),
                template_for: Set(seed.template_for.map(String::from)),
                template_version: Set(Some(1)),
                sync_policy: Set(Some("AUTO".into())),
                scope: Set(Some(seed.scope.into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }
    Ok(())
}

async fn seed_permission_groups(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_permission_groups as groups;
    let rows: [(&str, &str, Option<&str>); 5] = [
        ("sys", "系统管理", None),
        ("sys.permission", "系统权限", Some("sys")),
        ("sys.tenant", "租户管理", Some("sys")),
        ("sys.audit", "审计管理", Some("sys")),
        ("sys.security", "安全管理", Some("sys")),
    ];
    let mut ids: HashMap<&str, i64> = HashMap::new();
    for (code, name, parent_code) in rows {
        let parent_id = parent_code.and_then(|p| ids.get(p).copied());
        let existing = groups::Entity::find()
            .filter(groups::Column::Code.eq(code))
            .one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        let id = match existing {
            Some(row) => row.id,
            None => {
                let row = groups::ActiveModel {
                    code: Set(Some(code.into())),
                    name: Set(name.into()),
                    module: Set(Some("sys".into())),
                    parent_id: Set(parent_id),
                    path: Set(parent_id.map(|p| format!("/{p}/"))),
                    status: Set(Some("ON".into())),
                    created_at: Set(Some(crate::admin::data::now())),
                    updated_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                }
                .insert(&state.db)
                .await
                .map_err(|e| e.to_string())?;
                let path = match parent_id {
                    Some(pid) => format!("/{pid}/{}/", row.id),
                    None => "/".to_string(),
                };
                let new_id = row.id;
                let mut a: groups::ActiveModel = row.into();
                a.path = Set(Some(path));
                a.update(&state.db).await.map_err(|e| e.to_string())?;
                new_id
            }
        };
        ids.insert(code, id);
    }
    Ok(())
}

async fn seed_permissions(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_permission_groups as groups;
    use crate::admin::data::sys_permissions as perms;
    use crate::admin::data::sys_role_permissions as role_perms;
    use crate::admin::data::sys_roles as roles;

    let group_ids: HashMap<String, i64> = groups::Entity::find()
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|g| g.code.clone().map(|c| (c, g.id)))
        .collect();
    let rows: [(&str, &str, &str); 5] = [
        ("访问后台", "sys:access_backend", "sys"),
        ("平台管理员", "sys:platform_admin", "sys.permission"),
        ("租户管理员", "sys:tenant_manager", "sys.permission"),
        ("租户管理", "sys:manage_tenants", "sys.tenant"),
        ("审计日志", "sys:audit_logs", "sys.audit"),
    ];
    for (name, code, group_code) in rows {
        let exists = perms::Entity::find()
            .filter(perms::Column::Code.eq(code))
            .count(&state.db)
            .await
            .map_err(|e| e.to_string())?
            > 0;
        if exists {
            continue;
        }
        insert_seed!(
            &state.db,
            perms::ActiveModel {
                name: Set(name.into()),
                code: Set(code.into()),
                group_id: Set(group_ids.get(group_code).copied()),
                origin: Set(Some("SYSTEM".into())),
                status: Set(Some("ON".into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }

    // Role grants resolve dynamically by code; missing codes error loudly so
    // a partial seed cannot silently lock the admin account out.
    let perm_id_by_code: HashMap<String, i64> = perms::Entity::find()
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|r| (r.code.clone(), r.id))
        .collect();
    let role_id_by_code: HashMap<String, i64> = roles::Entity::find()
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|r| (r.code.clone(), r.id))
        .collect();
    for (role_code, codes) in [
        (
            "platform:admin",
            vec![
                "sys:access_backend",
                "sys:platform_admin",
                "sys:manage_tenants",
            ],
        ),
        (
            "template:tenant:manager",
            vec!["sys:access_backend", "sys:tenant_manager"],
        ),
    ] {
        let Some(&role_id) = role_id_by_code.get(role_code) else {
            return Err(format!("seed: role code {role_code} missing"));
        };
        for code in codes {
            let Some(&perm) = perm_id_by_code.get(code) else {
                return Err(format!("seed: permission code {code} missing"));
            };
            let exists = role_perms::Entity::find()
                .filter(role_perms::Column::RoleId.eq(Some(role_id)))
                .filter(role_perms::Column::PermissionId.eq(Some(perm)))
                .count(&state.db)
                .await
                .map_err(|e| e.to_string())?
                > 0;
            if exists {
                continue;
            }
            insert_seed!(
                &state.db,
                role_perms::ActiveModel {
                    tenant_id: Set(Some(0)),
                    role_id: Set(Some(role_id)),
                    permission_id: Set(Some(perm)),
                    effect: Set(Some("ALLOW".into())),
                    status: Set(Some("ON".into())),
                    created_at: Set(Some(crate::admin::data::now())),
                    updated_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                }
            );
        }
    }
    Ok(())
}

/// The reference eventChannels static table, seeded (four platform rules,
/// one-to-one); fill-missing per (event_type, channel).
async fn seed_notification_rules(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_notification_rules as rules;
    let rows = [
        ("PASSWORD_RESET_CODE", "EMAIL", true),
        ("CONTACT_BIND_CODE", "EMAIL", true),
        ("CHANNEL_TEST_EMAIL", "EMAIL", false),
        ("INTERNAL_MESSAGE", "INTERNAL", false),
    ];
    for (event_type, channel, is_async) in rows {
        let exists = rules::Entity::find()
            .filter(rules::Column::TenantId.eq(Some(0)))
            .filter(rules::Column::EventType.eq(event_type))
            .filter(rules::Column::Channel.eq(channel))
            .count(&state.db)
            .await
            .map_err(|e| e.to_string())?
            > 0;
        if exists {
            continue;
        }
        insert_seed!(
            &state.db,
            rules::ActiveModel {
                tenant_id: Set(Some(0)),
                event_type: Set(Some(event_type.into())),
                channel: Set(Some(channel.into())),
                is_async: Set(Some(is_async)),
                is_enabled: Set(Some(true)),
                remark: Set(Some("初始路由".into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }
    Ok(())
}

async fn seed_admin_user(state: &Arc<AppState>) -> Result<(), String> {
    use crate::admin::data::sys_user_credentials as credentials;
    use crate::admin::data::sys_user_roles as user_roles;
    use crate::admin::data::sys_users as users;
    let existing = users::Entity::find()
        .filter(users::Column::TenantId.eq(Some(0)))
        .filter(users::Column::Username.eq("admin"))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let user_id = match existing {
        Some(user) => user.id,
        None => {
            insert_seed!(
                &state.db,
                users::ActiveModel {
                    tenant_id: Set(Some(0)),
                    username: Set("admin".into()),
                    realname: Set(Some("喵个咪".into())),
                    nickname: Set(Some("鹳狸猿".into())),
                    region: Set(Some("中国".into())),
                    email: Set(Some("admin@gmail.com".into())),
                    gender: Set(Some("SECRET".into())),
                    status: Set(Some("NORMAL".into())),
                    created_at: Set(Some(crate::admin::data::now())),
                    updated_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                }
            )
            .id
        }
    };
    let cred_exists = credentials::Entity::find()
        .filter(credentials::Column::UserId.eq(Some(user_id)))
        .filter(credentials::Column::IdentityType.eq(Some("USERNAME")))
        .filter(credentials::Column::Identifier.eq("admin"))
        .filter(credentials::Column::CredentialType.eq(Some("PASSWORD_HASH")))
        .count(&state.db)
        .await
        .map_err(|e| e.to_string())?
        > 0;
    if !cred_exists {
        insert_seed!(
            &state.db,
            credentials::ActiveModel {
                tenant_id: Set(Some(0)),
                user_id: Set(Some(user_id)),
                identity_type: Set(Some("USERNAME".into())),
                identifier: Set("admin".into()),
                credential_type: Set(Some("PASSWORD_HASH".into())),
                credential: Set(crate::admin::crypto::hash_password(DEFAULT_USER_PASSWORD)?),
                is_primary: Set(Some(true)),
                status: Set(Some("ENABLED".into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }
    let role_id = crate::admin::data::sys_roles::Entity::find()
        .filter(crate::admin::data::sys_roles::Column::Code.eq("platform:admin"))
        .one(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .map(|r| r.id)
        .ok_or_else(|| "seed: platform:admin role missing".to_string())?;
    let binding_exists = user_roles::Entity::find()
        .filter(user_roles::Column::UserId.eq(Some(user_id)))
        .filter(user_roles::Column::RoleId.eq(Some(role_id)))
        .count(&state.db)
        .await
        .map_err(|e| e.to_string())?
        > 0;
    if !binding_exists {
        insert_seed!(
            &state.db,
            user_roles::ActiveModel {
                tenant_id: Set(Some(0)),
                user_id: Set(Some(user_id)),
                role_id: Set(Some(role_id)),
                is_primary: Set(Some(true)),
                status: Set(Some("ACTIVE".into())),
                assigned_at: Set(Some(crate::admin::data::now())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::test_state;

    /// The full boot chain (admin seed → template module seed → code-surface
    /// convergence) runs twice idempotently and converges the DB to the
    /// canonical manifest / derivation.
    #[tokio::test]
    async fn boot_converges_twice_with_stable_counts() {
        let state = test_state().await;

        let boot = || async {
            run(&state).await.expect("admin seed");
            crate::modules::template::seed::run(&state)
                .await
                .expect("template seed");
            sync_surface(&state).await.expect("code surface sync");
        };
        boot().await;

        macro_rules! rows_of {
            ($entity:ident) => {{
                use sea_orm::EntityTrait as _;
                crate::data::$entity::Entity::find()
                    .all(&state.db)
                    .await
                    .expect("query after seed")
                    .len()
            }};
        }

        let manifest = crate::admin::menu_manifest::parse().unwrap();
        let expected_menus = manifest.parents.len() + 2; // + /notice module menus
        let languages = rows_of!(sys_languages);
        let configs = rows_of!(sys_configs);
        let roles = rows_of!(sys_roles);
        let permissions = rows_of!(sys_permissions);
        let menus = rows_of!(sys_menus);
        let users = rows_of!(sys_users);
        let apis = rows_of!(sys_apis);
        let business_modules = rows_of!(sys_business_modules);

        assert_eq!(languages, 7, "the language catalog seeds in full");
        assert_eq!(configs, 3, "the three password config keys");
        assert_eq!(roles, 2, "platform admin + tenant manager template");
        assert_eq!(menus, expected_menus, "manifest menus + module menu");
        assert_eq!(users, 1, "exactly the platform admin");
        assert!(permissions >= 5, "sys permissions + derived permissions");
        assert!(apis > 0, "the contract route table syncs into sys_apis");
        assert_eq!(
            business_modules, 14,
            "the 13 built-in business modules plus the template module register"
        );
        {
            use sea_orm::EntityTrait as _;
            let codes: std::collections::HashSet<String> =
                crate::data::sys_business_modules::Entity::find()
                    .all(&state.db)
                    .await
                    .expect("business modules after seed")
                    .into_iter()
                    .filter_map(|m| m.code)
                    .collect();
            assert!(
                codes.contains("DASHBOARD")
                    && codes.contains("WORKFLOW")
                    && codes.contains("PRINT")
            );
        }

        // No duplicate full paths in the converged menu tree.
        let rows = crate::data::sys_menus::Entity::find()
            .all(&state.db)
            .await
            .expect("menus after boot");
        let paths = sync::menu_full_paths(&rows);
        let unique: std::collections::HashSet<&String> = paths.values().collect();
        assert_eq!(unique.len(), rows.len(), "menu full paths are unique");

        // The admin owner rows are all manifest-owned; the template module
        // rows carry their MODULE origin.
        let origins = crate::data::sys_permissions::Entity::find()
            .all(&state.db)
            .await
            .unwrap()
            .into_iter()
            .filter(|p| p.code.starts_with("sys:"))
            .collect::<Vec<_>>();
        assert!(origins
            .iter()
            .all(|p| p.origin.as_deref() == Some("SYSTEM")));

        // platform:admin permission carries all menus + all APIs; tenant
        // manager template carries the tenant-visible menu subset + non-denied
        // APIs.
        let platform = crate::data::sys_permissions::Entity::find()
            .filter(crate::data::sys_permissions::Column::Code.eq("sys:platform_admin"))
            .one(&state.db)
            .await
            .unwrap()
            .unwrap();
        let platform_menus = crate::data::sys_permission_menus::Entity::find()
            .filter(crate::data::sys_permission_menus::Column::PermissionId.eq(Some(platform.id)))
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(
            platform_menus.len(),
            menus,
            "platform admin gets every menu"
        );
        let platform_apis = crate::data::sys_permission_apis::Entity::find()
            .filter(crate::data::sys_permission_apis::Column::PermissionId.eq(Some(platform.id)))
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(platform_apis.len(), apis, "platform admin gets every API");

        let tenant = crate::data::sys_permissions::Entity::find()
            .filter(crate::data::sys_permissions::Column::Code.eq("sys:tenant_manager"))
            .one(&state.db)
            .await
            .unwrap()
            .unwrap();
        let tenant_menu_paths: std::collections::HashSet<String> =
            crate::data::sys_permission_menus::Entity::find()
                .filter(crate::data::sys_permission_menus::Column::PermissionId.eq(Some(tenant.id)))
                .all(&state.db)
                .await
                .unwrap()
                .into_iter()
                .filter_map(|b| b.full_path)
                .collect();
        assert!(tenant_menu_paths.contains("/opm/users"));
        assert!(tenant_menu_paths.contains("/analytics"));
        assert!(
            !tenant_menu_paths.contains("/log/login-audit-logs"),
            "platform-only menus stay out of the tenant-manager binding"
        );
        let tenant_api_paths: std::collections::HashSet<String> =
            crate::data::sys_permission_apis::Entity::find()
                .filter(crate::data::sys_permission_apis::Column::PermissionId.eq(Some(tenant.id)))
                .all(&state.db)
                .await
                .unwrap()
                .into_iter()
                .filter_map(|b| b.endpoint_path)
                .collect();
        assert!(tenant_api_paths.contains("/admin/v1/users"));
        assert!(
            !tenant_api_paths.contains("/admin/v1/tenants"),
            "denied API prefixes stay out of the tenant-manager binding"
        );

        // Permission state: no legacy stale menu codes, no template twin codes;
        // the module permission is module-owned and bound to its menu; the
        // group taxonomy reuses the seeded sys group instead of duplicating it.
        let codes: std::collections::HashSet<String> = crate::data::sys_permissions::Entity::find()
            .all(&state.db)
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.code)
            .collect();
        assert!(codes.contains("opm:user:view"), "manifest menu derives");
        assert!(codes.contains("template:manage_notice"));
        assert!(!codes.contains("system:user:view"), "legacy seed code gone");
        assert!(!codes.contains("notice:dir"), "template twin code gone");
        assert!(
            !codes.contains("notice:notice:view"),
            "template twin code gone"
        );
        let groups: Vec<crate::data::sys_permission_groups::Model> =
            crate::data::sys_permission_groups::Entity::find()
                .all(&state.db)
                .await
                .unwrap();
        assert!(
            groups.iter().any(|g| g.code.as_deref() == Some("sys")),
            "seeded sys group exists"
        );
        assert!(
            !groups.iter().any(|g| g.code.as_deref() == Some("system")),
            "no duplicate system group beside the seeded sys group"
        );
        let module_permission = crate::data::sys_permissions::Entity::find()
            .filter(crate::data::sys_permissions::Column::Code.eq("template:manage_notice"))
            .one(&state.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(module_permission.origin.as_deref(), Some("MODULE:TEMPLATE"));
        let template_menu = crate::data::sys_menus::Entity::find()
            .filter(crate::data::sys_menus::Column::Path.eq("/notice/notices"))
            .one(&state.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(template_menu.origin.as_deref(), Some("MODULE:TEMPLATE"));
        assert!(crate::data::sys_permission_menus::Entity::find()
            .filter(
                crate::data::sys_permission_menus::Column::PermissionId
                    .eq(Some(module_permission.id))
            )
            .filter(crate::data::sys_permission_menus::Column::MenuId.eq(Some(template_menu.id)))
            .one(&state.db)
            .await
            .unwrap()
            .is_some());

        // Second boot: idempotent.
        boot().await;
        assert_eq!(rows_of!(sys_languages), languages);
        assert_eq!(rows_of!(sys_configs), configs);
        assert_eq!(rows_of!(sys_roles), roles);
        assert_eq!(rows_of!(sys_permissions), permissions);
        assert_eq!(rows_of!(sys_menus), menus);
        assert_eq!(rows_of!(sys_users), users);
        assert_eq!(
            rows_of!(sys_apis),
            apis,
            "sync_apis MERGE adds no duplicates"
        );
        assert_eq!(
            rows_of!(sys_business_modules),
            business_modules,
            "business-module seed adds no duplicates"
        );
    }

    /// Legacy convergence: old fixed-ID seed rows, old template rows and old
    /// derived permissions converge on boot; operator rows and module rows
    /// survive.
    #[tokio::test]
    async fn legacy_seed_rows_converge_and_manual_rows_survive() {
        use crate::admin::data::{sys_menus as menus, sys_permissions as perms};
        use sea_orm::EntityTrait as _;
        let state = test_state().await;

        // Old fixed-ID seed leftovers (NULL origin).
        for (name, path, menu_type, title) in [
            ("dict", "/dict", "CATALOG", "字典管理"),
            ("dictType", "/dict/type", "MENU", "字典类型"),
            ("message", "/message", "CATALOG", "消息管理"),
            ("user", "/system/user", "MENU", "用户管理"),
            (
                "subscriptions",
                "/notification/subscriptions",
                "MENU",
                "通知订阅",
            ),
        ] {
            menus::ActiveModel {
                name: Set(name.into()),
                path: Set(Some(path.into())),
                type_column: Set(Some(menu_type.into())),
                status: Set(Some("ON".into())),
                meta: Set(Some(serde_json::json!({ "title": title }))),
                ..Default::default()
            }
            .insert(&state.db)
            .await
            .unwrap();
        }
        // Legacy template rows (NULL origin, module TEMPLATE) + derived twin.
        let catalog = menus::ActiveModel {
            name: Set("Notice".into()),
            path: Set(Some("/notice".into())),
            type_column: Set(Some("CATALOG".into())),
            module: Set(Some("TEMPLATE".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();
        let page = menus::ActiveModel {
            name: Set("NoticeList".into()),
            path: Set(Some("/notice/notices".into())),
            parent_id: Set(Some(catalog.id)),
            type_column: Set(Some("EMBEDDED".into())),
            module: Set(Some("TEMPLATE".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();
        for code in [
            "system:user:view",
            "notice:dir",
            "notice:notice:view",
            "template:manage_notice",
        ] {
            perms::ActiveModel {
                name: Set(code.into()),
                code: Set(code.into()),
                status: Set(Some("ON".into())),
                ..Default::default()
            }
            .insert(&state.db)
            .await
            .unwrap();
        }
        // Operator-created manual menu (NULL origin, unknown path) must survive.
        let manual = menus::ActiveModel {
            name: Set("CustomLink".into()),
            path: Set(Some("/custom/link".into())),
            type_column: Set(Some("LINK".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();
        let _ = page;

        run(&state).await.unwrap();
        crate::modules::template::seed::run(&state).await.unwrap();
        sync_surface(&state).await.unwrap();

        let rows = menus::Entity::find().all(&state.db).await.unwrap();
        let paths: std::collections::HashSet<String> =
            rows.iter().filter_map(|r| r.path.clone()).collect();
        for gone in [
            "/dict",
            "/dict/type",
            "/message",
            "/system/user",
            "/notification/subscriptions",
        ] {
            assert!(
                !paths.contains(gone),
                "legacy seed row {gone} converges away"
            );
        }
        assert!(paths.contains("/opm/users"), "manifest rows inserted");
        let notice = rows
            .iter()
            .find(|r| r.path.as_deref() == Some("/notice/notices"))
            .expect("template page menu survives");
        assert_eq!(notice.origin.as_deref(), Some("MODULE:TEMPLATE"));
        let manual_row = menus::Entity::find_by_id(manual.id)
            .one(&state.db)
            .await
            .unwrap()
            .expect("manual menu survives");
        assert_eq!(manual_row.origin.as_deref(), Some("MANUAL"));
        let codes: std::collections::HashSet<String> = perms::Entity::find()
            .all(&state.db)
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.code)
            .collect();
        assert!(!codes.contains("system:user:view"));
        assert!(!codes.contains("notice:notice:view"));
        assert!(codes.contains("template:manage_notice"));
        assert!(codes.contains("opm:user:view"));
    }

    /// Operator-controlled menu status is preserved across boots.
    #[tokio::test]
    async fn disabled_menu_status_survives_boot_convergence() {
        use crate::admin::data::sys_menus as menus;
        use sea_orm::EntityTrait as _;
        let state = test_state().await;
        run(&state).await.unwrap();
        crate::modules::template::seed::run(&state).await.unwrap();
        sync_surface(&state).await.unwrap();

        let row = menus::Entity::find()
            .filter(menus::Column::Path.eq("/opm/users"))
            .one(&state.db)
            .await
            .unwrap()
            .unwrap();
        let mut a: menus::ActiveModel = row.into();
        a.status = Set(Some("OFF".into()));
        a.update(&state.db).await.unwrap();

        run(&state).await.unwrap();
        crate::modules::template::seed::run(&state).await.unwrap();
        sync_surface(&state).await.unwrap();

        let row = menus::Entity::find()
            .filter(menus::Column::Path.eq("/opm/users"))
            .one(&state.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status.as_deref(), Some("OFF"));
    }
}
