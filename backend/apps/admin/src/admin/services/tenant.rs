//! TenantService — //! internal/service/service: tenant CRUD, the with-admin
//! provisioning (tenant + template role + admin user + credential in one
//! transaction, then AssignTenantAdmin semantics), TenantExists (code OR
//! name), usage counts, and CleanupData (wipe tenant-scoped rows, park
//! the tenant OFF, revoke every user's sessions).

use std::sync::Arc;

use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, Set,
    TransactionTrait,
};

use crate::admin::mapping;
use crate::admin::state::{
    db_err, internal_error, not_found, operator_of, status_error, AppState, StatusError,
};
use crate::proto::identity::service::v1::{
    CleanupTenantDataRequest, CreateTenantRequest, CreateTenantWithAdminUserRequest,
    DeleteTenantRequest, GetTenantRequest, GetTenantUsageRequest, ListTenantResponse, QuotaUsage,
    Tenant, TenantExistsRequest, TenantExistsResponse, TenantUsage, UpdateTenantRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

/// Unknown rows read as ON.
fn status_to_proto(s: &str) -> i32 {
    mapping::tenant_status_of(s).unwrap_or(1)
}

fn status_to_str(v: i32) -> String {
    mapping::tenant_status_str(v).unwrap_or("ON").into()
}

/// Unknown rows read as PAID.
fn type_to_proto(s: &str) -> i32 {
    mapping::tenant_type_of(s).unwrap_or(1)
}

fn type_to_str(v: i32) -> String {
    mapping::tenant_type_str(v).unwrap_or("PAID").into()
}

/// Unknown rows read as PENDING (the column default).
fn audit_status_to_proto(s: &str) -> i32 {
    mapping::tenant_audit_status_of(s).unwrap_or(1)
}

fn audit_status_to_str(v: i32) -> String {
    mapping::tenant_audit_status_str(v)
        .unwrap_or("PENDING")
        .into()
}

fn tenant_proto(r: crate::admin::data::sys_tenants::Model) -> Tenant {
    Tenant {
        id: Some(r.id),
        name: Some(r.name),
        code: Some(r.code),
        domain: r.domain,
        logo_url: r.logo_url,
        industry: r.industry,
        r#type: r.type_column.as_deref().map(type_to_proto),
        remark: r.remark,
        admin_user_id: r.admin_user_id,
        admin_user_name: None,
        subscription_at: r
            .subscription_at
            .and_then(crate::admin::state::datetime_to_ts),
        unsubscribe_at: r
            .unsubscribe_at
            .and_then(crate::admin::state::datetime_to_ts),
        expired_at: r.expired_at.and_then(crate::admin::state::datetime_to_ts),
        subscription_plan: r.subscription_plan,
        plan_id: r.plan_id,
        member_count: None,
        status: r.status.as_deref().map(status_to_proto),
        audit_status: r.audit_status.as_deref().map(audit_status_to_proto),
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// The admin-name backfill (the reference enrichRelations AdminUserName
/// face, the username form; best-effort). The recycle-bin face
async fn bind_admin_user_names(state: &AppState, items: &mut [Tenant]) {
    let ids: std::collections::BTreeSet<i64> =
        items.iter().filter_map(|t| t.admin_user_id).collect();
    if ids.is_empty() {
        return;
    }
    let users: std::collections::HashMap<i64, String> =
        crate::admin::data::sys_users::Entity::find()
            .filter(crate::admin::data::sys_users::Column::Id.is_in(ids))
            .all(&state.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|u| (u.id, u.username))
            .collect();
    for t in items {
        if let Some(uid) = t.admin_user_id {
            t.admin_user_name = users.get(&uid).cloned();
        }
    }
}

pub struct TenantService {
    pub state: Arc<AppState>,
}

impl TenantService {
    /// The platform-admin gate (the requirePlatformAdmin semantics): the
    /// tenant directory / detail / existence checks are platform-only read
    async fn require_platform_admin(
        &self,
        ctx: &rushwind_http_binding::ctx::RequestContext,
        action: &str,
    ) -> Result<(), StatusError> {
        let payload = crate::admin::state::operator_of(ctx)?;
        if payload.is_platform_admin != Some(true) {
            return Err(status_error(
                "FORBIDDEN",
                format!("only platform admin can {action}"),
            ));
        }
        Ok(())
    }

    async fn find(
        &self,
        query: crate::proto::identity::service::v1::get_tenant_request::QueryBy,
    ) -> Result<Option<crate::admin::data::sys_tenants::Model>, StatusError> {
        use crate::proto::identity::service::v1::get_tenant_request::QueryBy;
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        match query {
            QueryBy::Id(id) => repo.find_by_id(id).await,
            QueryBy::Code(code) => repo.find_by_code(&code).await,
            QueryBy::Name(name) => repo.find_by_name(&name).await,
        }
    }

    /// The with-admin provisioning inside one transaction.
    async fn provision_with_admin(
        &self,
        txn: &DatabaseTransaction,
        tenant_data: Tenant,
        admin_user: crate::proto::identity::service::v1::User,
        password: &str,
        operator_id: i64,
    ) -> Result<(), StatusError> {
        // 1. tenant row.
        let tenant = crate::admin::data::sys_tenants::ActiveModel {
            name: Set(tenant_data.name.clone().unwrap_or_default()),
            code: Set(tenant_data.code.clone().unwrap_or_default()),
            domain: Set(tenant_data.domain.clone()),
            logo_url: Set(tenant_data.logo_url.clone()),
            industry: Set(tenant_data.industry.clone()),
            type_column: Set(Some(
                tenant_data
                    .r#type
                    .map(type_to_str)
                    .unwrap_or_else(|| "PAID".into()),
            )),
            status: Set(Some("ON".into())),
            audit_status: Set(Some("APPROVED".into())),
            remark: Set(tenant_data.remark.clone()),
            expired_at: Set(tenant_data
                .expired_at
                .as_ref()
                .and_then(crate::admin::state::ts_to_datetime)),
            plan_id: Set(tenant_data.plan_id),
            created_by: Set(Some(operator_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(txn)
        .await
        .map_err(db_err)?;

        // 2. the tenant-manager role copied from the template.
        let template = crate::admin::data::sys_roles::Entity::find()
            .filter(crate::admin::data::sys_roles::Column::Code.eq("template:tenant:manager"))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| internal_error("tenant-manager role template missing"))?;
        let role = crate::admin::data::sys_roles::ActiveModel {
            tenant_id: Set(Some(tenant.id)),
            name: Set(template.name.clone()),
            code: Set("tenant:manager".into()),
            is_protected: Set(Some(true)),
            type_column: Set(Some("TENANT".into())),
            data_scope: Set(template.data_scope.clone()),
            home_path: Set(template.home_path.clone()),
            status: Set(Some("ON".into())),
            sort_order: Set(template.sort_order),
            created_by: Set(Some(operator_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(txn)
        .await
        .map_err(db_err)?;
        // Template permissions ride the copy.
        let template_perms = crate::admin::data::sys_role_permissions::Entity::find()
            .filter(crate::admin::data::sys_role_permissions::Column::RoleId.eq(template.id))
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        for perm in template_perms {
            crate::admin::data::sys_role_permissions::ActiveModel {
                tenant_id: Set(Some(tenant.id)),
                role_id: Set(Some(role.id)),
                permission_id: Set(perm.permission_id),
                effect: Set(Some("ALLOW".into())),
                status: Set(Some("ON".into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(txn)
            .await
            .map_err(db_err)?;
        }

        // 3. the admin user (+ credential with the plaintext password).
        let username = admin_user.username.clone().unwrap_or_default();
        let user = crate::admin::data::sys_users::ActiveModel {
            tenant_id: Set(Some(tenant.id)),
            username: Set(username.clone()),
            realname: Set(admin_user.realname.clone()),
            nickname: Set(admin_user.nickname.clone()),
            email: Set(admin_user.email.clone()),
            mobile: Set(admin_user.mobile.clone()),
            status: Set(Some("NORMAL".into())),
            created_by: Set(Some(operator_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(txn)
        .await
        .map_err(db_err)?;
        crate::admin::data::sys_user_credentials::ActiveModel {
            tenant_id: Set(Some(tenant.id)),
            user_id: Set(Some(user.id)),
            identity_type: Set(Some("USERNAME".into())),
            identifier: Set(username),
            credential_type: Set(Some("PASSWORD_HASH".into())),
            credential: Set(crate::admin::crypto::hash_password(password).map_err(internal_error)?),
            is_primary: Set(Some(true)),
            status: Set(Some("ENABLED".into())),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(txn)
        .await
        .map_err(db_err)?;

        // 4. AssignTenantAdmin: primary binding + back-pointer.
        crate::admin::data::sys_user_roles::ActiveModel {
            tenant_id: Set(Some(tenant.id)),
            user_id: Set(Some(user.id)),
            role_id: Set(Some(role.id)),
            is_primary: Set(Some(true)),
            status: Set(Some("ACTIVE".into())),
            assigned_by: Set(Some(operator_id)),
            assigned_at: Set(Some(crate::admin::data::now())),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(txn)
        .await
        .map_err(db_err)?;
        let mut tenant_update: crate::admin::data::sys_tenants::ActiveModel = tenant.into();
        tenant_update.admin_user_id = Set(Some(user.id));
        tenant_update.update(txn).await.map_err(db_err)?;
        Ok(())
    }

    /// CleanupData: delete every tenant-scoped row, keep the tenant row
    /// parked OFF, then revoke every user's sessions.
    async fn cleanup_rows(&self, tenant_id: i64) -> Result<(), StatusError> {
        use crate::admin::data::*;
        macro_rules! wipe {
            ($($entity:ident)::+) => {
                $($entity)::+::Entity::delete_many()
                    .filter($($entity)::+::Column::TenantId.eq(tenant_id))
                    .exec(&self.state.db)
                    .await
                    .map_err(db_err)?;
            };
        }
        wipe!(sys_user_roles);
        wipe!(sys_user_org_units);
        wipe!(sys_user_positions);
        wipe!(sys_user_credentials);
        wipe!(sys_user_mfa_factors);
        wipe!(sys_roles);
        wipe!(sys_role_permissions);
        wipe!(sys_role_org_units);
        wipe!(sys_role_field_permissions);
        wipe!(sys_role_metadata);
        wipe!(sys_users);
        wipe!(sys_org_units);
        wipe!(sys_positions);
        wipe!(sys_dict_types);
        wipe!(sys_dict_entries);
        wipe!(sys_dict_entry_i18n);
        wipe!(sys_tasks);
        wipe!(sys_login_policies);
        wipe!(sys_access_keys);
        // The per-tenant rows of the ai/bi/print faces were missing from the
        // wipe list — their tenant_id dangled after a delete (issue #3 purge
        // must not leave cross-face residue either).
        wipe!(sys_ai_providers);
        wipe!(sys_ai_agent_apps);
        wipe!(sys_ai_agent_runs);
        wipe!(sys_ai_conversations);
        wipe!(sys_ai_messages);
        wipe!(sys_ai_knowledge_bases);
        wipe!(sys_ai_docs);
        wipe!(sys_ai_chunks);
        wipe!(sys_ai_usage_logs);
        wipe!(sys_ai_agent_revisions);
        wipe!(bi_dashboards);
        wipe!(bi_dashboard_revisions);
        wipe!(print_templates);
        wipe!(internal_message_recipients);
        wipe!(internal_messages);
        wipe!(internal_message_categories);
        wipe!(files);
        // The audit tables live under the audit submodule.
        use crate::admin::data::{
            sys_api_audit_logs, sys_data_access_audit_logs, sys_login_audit_logs,
            sys_operation_audit_logs, sys_permission_audit_logs, sys_policy_evaluation_logs,
        };
        wipe!(sys_api_audit_logs);
        wipe!(sys_operation_audit_logs);
        wipe!(sys_login_audit_logs);
        wipe!(sys_data_access_audit_logs);
        wipe!(sys_permission_audit_logs);
        wipe!(sys_policy_evaluation_logs);
        // The workflow, leave-request and notification-rule faces were
        // missing from the wipe list — their tenant_id dangled after a
        // purge (the reference cleanup covers every tenant-scoped table,
        // pinned by TestTenantCleanupCoversAllTenantTables; the
        // tenant_privacy coverage test pins the same invariant here).
        wipe!(workflow_definitions);
        wipe!(workflow_instances);
        wipe!(workflow_tasks);
        wipe!(workflow_logs);
        wipe!(workflow_delegations);
        wipe!(sys_leave_requests);
        wipe!(sys_notification_channels);
        wipe!(sys_notification_rules);
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::TenantServiceHandlers for TenantService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListTenantResponse, StatusError> {
        // The tenant directory carries the whole platform's customer names /
        // statuses / expiry / plans — a platform-only read face (the P2 gate;
        self.require_platform_admin(&ctx, "tenant list").await?;
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        let mut items: Vec<Tenant> = rows.into_iter().map(tenant_proto).collect();
        bind_admin_user_names(&self.state, &mut items).await;
        Ok(ListTenantResponse {
            items,
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetTenantRequest,
    ) -> Result<Tenant, StatusError> {
        // A platform-only read face (the P2 gate, the same doctrine as list).
        self.require_platform_admin(&ctx, "tenant detail").await?;
        let Some(query) = req.query_by else {
            return Err(status_error("BAD_REQUEST", "query_by required"));
        };
        let row = self.find(query).await?.ok_or_else(|| not_found("tenant"))?;
        let mut tenant = tenant_proto(row);
        bind_admin_user_names(&self.state, std::slice::from_mut(&mut tenant)).await;
        Ok(tenant)
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateTenantRequest,
    ) -> Result<Empty, StatusError> {
        // A platform-only write face (the P2 gate completion): tenants are platform assets; both faces take the same doctrine.
        self.require_platform_admin(&ctx, "tenant create").await?;
        let payload = operator_of(&ctx)?;
        let data = crate::admin::state::require_data(req.data)?;
        // The exists gate: code OR name.
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        if let Some(code) = &data.code {
            if repo.find_by_code(code).await?.is_some() {
                return Err(status_error("BAD_REQUEST", "tenant already exists"));
            }
        }
        if let Some(name) = &data.name {
            if repo.find_by_name(name).await?.is_some() {
                return Err(status_error("BAD_REQUEST", "tenant already exists"));
            }
        }
        crate::admin::data::sys_tenants::ActiveModel {
            name: Set(data.name.clone().unwrap_or_default()),
            code: Set(data.code.clone().unwrap_or_default()),
            domain: Set(data.domain.clone()),
            logo_url: Set(data.logo_url.clone()),
            industry: Set(data.industry.clone()),
            type_column: Set(Some(
                data.r#type
                    .map(type_to_str)
                    .unwrap_or_else(|| "PAID".into()),
            )),
            status: Set(Some("ON".into())),
            // The drawer's selection wins; API callers omitting the field keep
            // the historical admin-created default (APPROVED).
            audit_status: Set(Some(
                data.audit_status
                    .filter(|v| *v != 0)
                    .map(audit_status_to_str)
                    .unwrap_or_else(|| "APPROVED".into()),
            )),
            remark: Set(data.remark.clone()),
            expired_at: Set(data
                .expired_at
                .as_ref()
                .and_then(crate::admin::state::ts_to_datetime)),
            plan_id: Set(data.plan_id),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateTenantRequest,
    ) -> Result<Empty, StatusError> {
        // A platform-only write face (the P2 gate completion): the original
        // checked identity only — any logged-in user could rewrite any
        self.require_platform_admin(&ctx, "tenant update").await?;
        let _ = operator_of(&ctx)?;
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        let row = repo
            .find_by_id(req.id)
            .await?
            .ok_or_else(|| not_found("tenant"))?;
        let mut a: crate::admin::data::sys_tenants::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // The update_mask whitelist gate (field-level update semantics): no
            // mask = the legacy full-commit; with a mask only selected fields move.
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
            crate::set_masked!(opt mask, a, domain, data.domain, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, logo_url, data.logo_url, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, industry, data.industry, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, remark, data.remark, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt_named mask, a, type_column, "type", data.r#type, |v: &i32| Some(
                type_to_str(*v)
            ));
            crate::set_masked!(opt mask, a, status, data.status, |v: &i32| Some(
                status_to_str(*v)
            ));
            // UNSPECIFIED (0) carries no opinion on a partial update — a
            // filtered payload None (including 0) writes no column under a
            crate::set_masked!(
                req_named mask,
                a,
                audit_status,
                "audit_status",
                data.audit_status.filter(|v| *v != 0),
                |v: &i32| Some(audit_status_to_str(*v))
            );
            crate::set_masked!(opt mask, a, plan_id, data.plan_id, |v: &i64| Some(
                *v
            ));
            crate::set_masked!(opt mask, a, expired_at, data.expired_at, |v: &pbjson_types::Timestamp| {
                crate::state::ts_to_datetime(v)
            });
        }
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteTenantRequest,
    ) -> Result<Empty, StatusError> {
        // A platform-only write face (the P2 gate completion): delete triggers
        // the cleanup_rows cascade — the single most destructive opening in
        self.require_platform_admin(&ctx, "tenant delete").await?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::identity::service::v1::delete_tenant_request::QueryBy
        );
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        let row = repo
            .find_by_id(id)
            .await?
            .ok_or_else(|| not_found("tenant"))?;
        // Cleanup semantics ride along: the tenants themselves are parked,
        // not deleted (module Delete → cleanup + OFF). deleted_by stamps the
        // operator so the recycle-bin face can show who parked it (issue #3).
        let payload = operator_of(&ctx)?;
        self.cleanup_rows(row.id).await?;
        let mut a: crate::admin::data::sys_tenants::ActiveModel = row.into();
        a.status = Set(Some("OFF".into()));
        a.deleted_by = Set(Some(payload.user_id));
        a.deleted_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    /// The recycle-bin list: parked rows (deleted_at set), deletion time
    /// descending (issue #3). A platform-only read face, the same doctrine
    async fn list_deleted_tenants(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListTenantResponse, StatusError> {
        self.require_platform_admin(&ctx, "tenant trash list")
            .await?;
        let repo = crate::data::repos::TenantRepo::new(&self.state.db);
        let (rows, total) = repo.paged_deleted(&req).await?;
        Ok(ListTenantResponse {
            items: rows.into_iter().map(tenant_proto).collect(),
            total: total as i64,
        })
    }

    /// Recycle-bin restore: clear the deletion marks and return to active
    /// (issue #3). A restored parked tenant is an empty shell (the delete
    /// trail) — after a platform-admin restore the admin must be re-provisioned
    /// separately (create_tenant_with_admin targets new tenants; it does not
    /// apply). Before restoring, the alive domain's code/name dedupe guards
    async fn restore_tenant(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: crate::proto::identity::service::v1::RestoreTenantRequest,
    ) -> Result<Empty, StatusError> {
        self.require_platform_admin(&ctx, "tenant restore").await?;
        let payload = operator_of(&ctx)?;
        let repo = crate::data::repos::TenantRepo::new(&self.state.db);
        let row = repo
            .find_by_id_unfiltered(req.id)
            .await?
            .ok_or_else(|| not_found("tenant"))?;
        if row.deleted_at.is_none() {
            return Err(status_error("BAD_REQUEST", "tenant is not parked"));
        }
        // The alive-domain dedupe: code/name occupied by an active tenant rejects (the create wording).
        if !row.code.is_empty() && repo.find_by_code(&row.code).await?.is_some() {
            return Err(status_error("BAD_REQUEST", "tenant already exists"));
        }
        if !row.name.is_empty() && repo.find_by_name(&row.name).await?.is_some() {
            return Err(status_error("BAD_REQUEST", "tenant already exists"));
        }
        let mut a: crate::data::sys_tenants::ActiveModel = row.into();
        a.status = Set(Some("ON".into()));
        a.deleted_at = Set(None);
        a.deleted_by = Set(None);
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    /// The recycle-bin purge: cascades the remaining relation rows then hard-
    /// deletes the tenant row — irreversible (issue #3). Only parked rows;
    async fn purge_tenant(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: crate::proto::identity::service::v1::PurgeTenantRequest,
    ) -> Result<Empty, StatusError> {
        self.require_platform_admin(&ctx, "tenant purge").await?;
        let repo = crate::data::repos::TenantRepo::new(&self.state.db);
        let row = repo
            .find_by_id_unfiltered(req.id)
            .await?
            .ok_or_else(|| not_found("tenant"))?;
        if row.deleted_at.is_none() {
            return Err(status_error(
                "BAD_REQUEST",
                "tenant is not parked; delete it first",
            ));
        }
        self.cleanup_rows(row.id).await?;
        crate::data::sys_tenants::Entity::delete_by_id(row.id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    async fn create_tenant_with_admin_user(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateTenantWithAdminUserRequest,
    ) -> Result<Empty, StatusError> {
        // A platform-only write face (the P2 gate completion): the create doctrine.
        self.require_platform_admin(&ctx, "tenant create").await?;
        let payload = operator_of(&ctx)?;
        let tenant_data = req
            .tenant
            .clone()
            .ok_or_else(|| status_error("BAD_REQUEST", "tenant required"))?;
        let admin = req
            .user
            .clone()
            .ok_or_else(|| status_error("BAD_REQUEST", "user required"))?;
        if req.password.is_empty() {
            return Err(status_error("BAD_REQUEST", "password required"));
        }
        // The exists gate (code OR name).
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        let exists = repo
            .exists_values_any(
                &tenant_data.code.clone().unwrap_or_default(),
                &tenant_data.name.clone().unwrap_or_default(),
            )
            .await?;
        if exists {
            return Err(status_error("BAD_REQUEST", "tenant already exists"));
        }
        let txn = self.state.db.begin().await.map_err(db_err)?;
        if let Err(e) = self
            .provision_with_admin(&txn, tenant_data, admin, &req.password, payload.user_id)
            .await
        {
            txn.rollback().await.map_err(db_err)?;
            return Err(e);
        }
        txn.commit().await.map_err(db_err)?;
        // The reference CreateTenantWithAdminUser's defer (silently `_ =` after
        // a successful commit): this path copies template-role permission
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn tenant_exists(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: TenantExistsRequest,
    ) -> Result<TenantExistsResponse, StatusError> {
        // The only consumer is the platform admin's tenant-drawer code/name dedupe; gated together with the reads.
        self.require_platform_admin(&ctx, "tenant exists").await?;
        // OR semantics.
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        let exist = repo.exists_any(&req.code, &req.name).await?;
        Ok(TenantExistsResponse { exist })
    }

    async fn get_usage(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetTenantUsageRequest,
    ) -> Result<TenantUsage, StatusError> {
        // The ownership gate: platform admins see any tenant's usage; tenant
        // members only their own (blocking cross-tenant usage probing).
        let payload = operator_of(&ctx)?;
        let tid = req.id;
        if payload.is_platform_admin != Some(true) && payload.tenant_id != tid {
            return Err(status_error(
                "FORBIDDEN",
                "cannot read another tenant's usage",
            ));
        }
        usage_for(&self.state, tid).await
    }

    async fn cleanup_data(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CleanupTenantDataRequest,
    ) -> Result<Empty, StatusError> {
        // A platform-only write face (the P2 gate completion): cleanup_rows cascades over 30+ tables.
        self.require_platform_admin(&ctx, "tenant cleanup").await?;
        let _ = operator_of(&ctx)?;
        self.cleanup_rows(req.id).await?;
        // Park the tenant, keep the row.
        let repo = crate::admin::data::repos::TenantRepo::new(&self.state.db);
        if let Some(row) = repo.find_by_id(req.id).await? {
            let mut a: crate::admin::data::sys_tenants::ActiveModel = row.into();
            a.status = Set(Some("OFF".into()));
            a.updated_at = Set(Some(crate::admin::data::now()));
            a.update(&self.state.db).await.map_err(db_err)?;
        }
        Ok(Empty {})
    }
}

/// Usage and quota computation: the platform-admin per-tenant query
/// (TenantService.GetUsage) and the tenant self-service query
/// (MyTenantUsageService.GetMyTenantUsage) share one core — and the
/// same metering sources the hard-limit gates and the watermark scan
/// read, so display and enforcement can never disagree.
pub(crate) async fn usage_for(
    state: &Arc<AppState>,
    tenant_id: i64,
) -> Result<TenantUsage, StatusError> {
    let repo = crate::admin::data::repos::TenantRepo::new(&state.db);
    let user_count = repo.user_count(tenant_id).await;
    let storage_used = repo.storage_used_bytes(tenant_id).await;
    let api_calls = repo.api_call_count(tenant_id).await;
    let tenant = repo.find_by_id(tenant_id).await?;
    // The plan's quota rows: (type, value) pairs from sys_plan_quotas,
    // unmapped type names skipped (the reference drops nil pairs too).
    let quotas: Vec<QuotaUsage> = match tenant.as_ref().and_then(|t| t.plan_id) {
        Some(pid) => crate::admin::data::sys_plan_quotas::Entity::find()
            .filter(crate::admin::data::sys_plan_quotas::Column::PlanId.eq(pid))
            .all(&state.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|q| {
                let kind = q.quota_type.as_deref()?;
                Some(QuotaUsage {
                    quota_type: crate::admin::mapping::plan_quota_type_of(kind)?,
                    quota_value: u64::try_from(q.quota_value?).unwrap_or(0),
                })
            })
            .collect(),
        None => Vec::new(),
    };
    let plan_name = match tenant.as_ref().and_then(|t| t.plan_id) {
        Some(pid) => crate::admin::data::sys_plans::Entity::find_by_id(pid)
            .one(&state.db)
            .await
            .ok()
            .flatten()
            .map(|p| p.name),
        None => None,
    };
    Ok(TenantUsage {
        tenant_id,
        user_count: user_count as i64,
        storage_used_bytes: storage_used,
        api_call_count: api_calls,
        plan_id: tenant.and_then(|t| t.plan_id),
        plan_name,
        quotas,
    })
}

/// The plan quota ceilings for one tenant: the same rows `usage_for`
/// renders, keyed by the stored quota type name (`USER_LIMIT`, …).
/// Fail-open: no plan or a read failure answers an empty map — the
/// gates treat a missing quota type as "not metered".
pub(crate) async fn plan_quota_limits(
    state: &Arc<AppState>,
    tenant_id: i64,
) -> std::collections::HashMap<String, i64> {
    let mut limits = std::collections::HashMap::new();
    let Some(plan_id) = crate::admin::data::sys_tenants::Entity::find_by_id(tenant_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()
        .and_then(|t| t.plan_id)
    else {
        return limits;
    };
    let rows = crate::admin::data::sys_plan_quotas::Entity::find()
        .filter(crate::admin::data::sys_plan_quotas::Column::PlanId.eq(plan_id))
        .all(&state.db)
        .await
        .unwrap_or_default();
    for q in rows {
        if let (Some(kind), Some(value)) = (q.quota_type.clone(), q.quota_value) {
            limits.insert(kind, value);
        }
    }
    limits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::gen::services::TenantServiceHandlers as _;
    use crate::proto::identity::service::v1::delete_tenant_request::QueryBy as DeleteQueryBy;
    use crate::testsupport::{ctx, test_state};

    /// A platform-admin ctx (tid=0 + ipa=true): the tenant directory/detail are platform-only reads.
    fn admin_ctx() -> rushwind_http_binding::ctx::RequestContext {
        let mut c = ctx(0, 1);
        if let Some(claims) = c.claims.as_mut() {
            claims.insert("ipa".into(), serde_json::json!(true));
        }
        c
    }

    fn tenant(name: &str, audit: Option<i32>) -> Tenant {
        Tenant {
            name: Some(name.into()),
            code: Some(name.into()),
            audit_status: audit,
            ..Default::default()
        }
    }

    /// The audit-status full round trip (issue #6a): create honors the input,
    /// reads answer the proto enum verbatim (1=PENDING/2=APPROVED/3=REJECTED),
    /// and update may change it — a saved APPROVED stops showing as PENDING.
    /// Delete parks rather than erases: the list no longer shows it (issue #6b).
    #[tokio::test]
    async fn audit_status_round_trip_and_parked_invisibility() {
        let state = test_state().await;
        let svc = TenantService {
            state: state.clone(),
        };
        let me = admin_ctx();

        svc.create(
            me.clone(),
            CreateTenantRequest {
                data: Some(tenant("acme", Some(2))),
            },
        )
        .await
        .unwrap();
        svc.create(
            me.clone(),
            CreateTenantRequest {
                data: Some(tenant("globex", Some(1))),
            },
        )
        .await
        .unwrap();

        let listed = svc
            .list(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        let acme = listed
            .items
            .iter()
            .find(|t| t.code.as_deref() == Some("acme"))
            .expect("acme listed");
        assert_eq!(
            acme.audit_status,
            Some(2),
            "created APPROVED reads APPROVED"
        );
        let globex = listed
            .items
            .iter()
            .find(|t| t.code.as_deref() == Some("globex"))
            .expect("globex listed");
        assert_eq!(
            globex.audit_status,
            Some(1),
            "created PENDING reads PENDING"
        );
        let acme_id = acme.id.unwrap() as i64;

        // The drawer's change sticks: APPROVED -> REJECTED.
        svc.update(
            me.clone(),
            UpdateTenantRequest {
                id: acme_id,
                data: Some(Tenant {
                    audit_status: Some(3),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let reread = svc
            .get(
                me.clone(),
                GetTenantRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_tenant_request::QueryBy::Id(
                            acme_id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(reread.audit_status, Some(3), "update audit_status persists");

        // Delete parks the row: list and the exists gate both forget it.
        svc.delete(
            me.clone(),
            DeleteTenantRequest {
                query_by: Some(DeleteQueryBy::Id(acme_id)),
            },
        )
        .await
        .unwrap();
        let after = svc
            .list(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        assert_eq!(after.total, 1, "parked tenant leaves the list");
        assert!(after.items.iter().all(|t| t.id != Some(acme_id)));
        // Recreating the parked tenant's code passes the exists gate.
        svc.create(
            me.clone(),
            CreateTenantRequest {
                data: Some(tenant("acme", Some(2))),
            },
        )
        .await
        .expect("parked code/name is reusable");
    }

    /// The recycle-bin trio end to end (issue #3): delete parks → the trash
    /// list shows it → restore rejects while an active tenant holds the code →
    /// purge hard-deletes (invisible even to unfiltered, relation rows
    /// cascaded away) → purging an active row directly is denied.
    #[tokio::test]
    async fn recycle_bin_chain() {
        let state = test_state().await;
        let svc = TenantService {
            state: state.clone(),
        };
        let me = admin_ctx();

        svc.create(
            me.clone(),
            CreateTenantRequest {
                data: Some(tenant("acme", Some(2))),
            },
        )
        .await
        .unwrap();
        let listed = svc
            .list(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        let acme_id = listed.items[0].id.unwrap() as i64;

        // Parked.
        svc.delete(
            me.clone(),
            DeleteTenantRequest {
                query_by: Some(DeleteQueryBy::Id(acme_id)),
            },
        )
        .await
        .unwrap();

        // Visible in the trash list.
        let trash = svc
            .list_deleted_tenants(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        assert_eq!(trash.total, 1, "parked tenant shows in trash");
        assert_eq!(trash.items[0].id, Some(acme_id));
        assert!(trash.items[0].deleted_by.is_some(), "deleted_by stamped");

        // The active contrast: the occupant shares acme's code/name (it could
        // only be created after parking freed the uniqueness — exactly #6b's
        svc.create(
            me.clone(),
            CreateTenantRequest {
                data: Some(tenant("acme", Some(1))),
            },
        )
        .await
        .expect("parked code/name is reusable");
        let alive = svc
            .list(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        let occupant_id = alive.items[0].id.unwrap() as i64;

        // Purging an active row directly is denied.
        let err = svc
            .purge_tenant(
                me.clone(),
                crate::proto::identity::service::v1::PurgeTenantRequest { id: occupant_id },
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.reason, "BAD_REQUEST",
            "purging a live tenant is rejected"
        );

        // Restore rejects while an active tenant holds the code.
        let err = svc
            .restore_tenant(
                me.clone(),
                crate::proto::identity::service::v1::RestoreTenantRequest { id: acme_id },
            )
            .await
            .unwrap_err();
        assert_eq!(err.reason, "BAD_REQUEST", "occupied code blocks restore");

        // After purging the occupant, restore succeeds.
        svc.delete(
            me.clone(),
            DeleteTenantRequest {
                query_by: Some(DeleteQueryBy::Id(occupant_id)),
            },
        )
        .await
        .unwrap();
        svc.purge_tenant(
            me.clone(),
            crate::proto::identity::service::v1::PurgeTenantRequest { id: occupant_id },
        )
        .await
        .unwrap();
        let raw = crate::data::repos::TenantRepo::new(&state.db)
            .find_by_id_unfiltered(occupant_id)
            .await
            .unwrap();
        assert!(raw.is_none(), "purged row is gone even unfiltered");
        svc.restore_tenant(
            me.clone(),
            crate::proto::identity::service::v1::RestoreTenantRequest { id: acme_id },
        )
        .await
        .unwrap();
        let restored = svc
            .list(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        assert_eq!(
            restored.total, 1,
            "acme back on the alive face, occupant purged"
        );
        assert_eq!(
            restored.items[0].deleted_by, None,
            "restore clears the deletion stamp"
        );
        assert_eq!(
            restored.items[0].status,
            Some(1),
            "restored tenant reads ON"
        );
        // The empty-shell semantics: the relation rows cascaded away at parking time.
        let repo = crate::data::repos::TenantRepo::new(&state.db);
        assert_eq!(repo.user_count(acme_id).await, 0, "restore is a shell");
    }

    /// All three recycle-bin operations gate on platform admin: non-admins answer 403 (aligned with list/get's P2 gate).
    #[tokio::test]
    async fn recycle_bin_is_platform_gated() {
        let state = test_state().await;
        let svc = TenantService {
            state: state.clone(),
        };
        let me = ctx(7, 1); // not ipa
        for err in [
            svc.list_deleted_tenants(me.clone(), PagingRequest::default())
                .await
                .unwrap_err()
                .reason,
            svc.restore_tenant(
                me.clone(),
                crate::proto::identity::service::v1::RestoreTenantRequest { id: 1 },
            )
            .await
            .unwrap_err()
            .reason,
            svc.purge_tenant(
                me.clone(),
                crate::proto::identity::service::v1::PurgeTenantRequest { id: 1 },
            )
            .await
            .unwrap_err()
            .reason,
        ] {
            assert_eq!(err, "FORBIDDEN");
        }
    }

    /// The update_mask whitelist gate: with only domain selected, extra
    /// payload industry/remark must not land.
    #[tokio::test]
    async fn mask_gates_unlisted_tenant_fields() {
        let state = test_state().await;
        let svc = TenantService {
            state: state.clone(),
        };
        let me = admin_ctx();

        svc.create(
            me.clone(),
            CreateTenantRequest {
                data: Some(tenant("acme", Some(2))),
            },
        )
        .await
        .unwrap();
        let listed = svc
            .list(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        let acme_id = listed.items[0].id.unwrap();

        svc.update(
            me.clone(),
            UpdateTenantRequest {
                id: acme_id,
                data: Some(Tenant {
                    domain: Some("acme.dev".into()),
                    industry: Some("越权行业".into()),
                    remark: Some("越权备注".into()),
                    ..Default::default()
                }),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["domain".into()],
                }),
                allow_missing: None,
            },
        )
        .await
        .unwrap();

        let fresh = svc
            .get(
                me,
                GetTenantRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_tenant_request::QueryBy::Id(
                            acme_id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            fresh.domain.as_deref(),
            Some("acme.dev"),
            "masked field lands"
        );
        assert_eq!(
            fresh.industry, None,
            "unmasked industry is not writable through the gate"
        );
        assert_eq!(
            fresh.remark, None,
            "unmasked remark is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear; audit_status's UNSPECIFIED(0)
    /// still writes no column under a mask (no clear semantics for the audit
    #[tokio::test]
    async fn masked_none_clears_nullable_tenant_column() {
        let state = test_state().await;
        let svc = TenantService {
            state: state.clone(),
        };
        let me = admin_ctx();

        svc.create(
            me.clone(),
            CreateTenantRequest {
                data: Some(tenant("globex", Some(2))),
            },
        )
        .await
        .unwrap();
        let listed = svc
            .list(me.clone(), PagingRequest::default())
            .await
            .unwrap();
        let globex_id = listed.items[0].id.unwrap();

        // No mask: None leaves the column alone (full-commit semantics never
        // regress) — remark may write, but absent fields do not mis-clear.
        svc.update(
            me.clone(),
            UpdateTenantRequest {
                id: globex_id,
                data: Some(Tenant {
                    remark: Some("待清备注".into()),
                    ..Default::default()
                }),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = svc
            .get(
                me.clone(),
                GetTenantRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_tenant_request::QueryBy::Id(
                            globex_id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            fresh.remark.as_deref(),
            Some("待清备注"),
            "no mask keeps the whole-submit semantics"
        );

        // remark + audit_status selected: the nullable remark clears; an
        // audit_status payload of 0 (UNSPECIFIED) still writes no column — the
        svc.update(
            me.clone(),
            UpdateTenantRequest {
                id: globex_id,
                data: Some(Tenant {
                    audit_status: Some(0),
                    ..Default::default()
                }),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["remark".into(), "audit_status".into()],
                }),
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = svc
            .get(
                me,
                GetTenantRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_tenant_request::QueryBy::Id(
                            globex_id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            fresh.remark.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(
            fresh.audit_status,
            Some(2),
            "UNSPECIFIED audit_status never writes under the mask"
        );
    }

    /// The platform-only write faces (the C4 gate completion): non-platform
    /// operators' create/update/delete/cleanup_data all answer FORBIDDEN —
    /// the P2 wave only gated the reads, while delete/cleanup_data trigger
    #[tokio::test]
    async fn tenant_writes_require_platform_admin() {
        let state = test_state().await;
        let svc = TenantService {
            state: state.clone(),
        };
        let me = ctx(7, 1); // not ipa
        for err in [
            svc.create(
                me.clone(),
                CreateTenantRequest {
                    data: Some(tenant("acme9", None)),
                },
            )
            .await
            .unwrap_err()
            .reason,
            svc.update(
                me.clone(),
                UpdateTenantRequest {
                    id: 1,
                    data: Some(Tenant {
                        name: Some("越权改名".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err()
            .reason,
            svc.delete(
                me.clone(),
                DeleteTenantRequest {
                    query_by: Some(DeleteQueryBy::Id(1)),
                },
            )
            .await
            .unwrap_err()
            .reason,
            svc.cleanup_data(me.clone(), CleanupTenantDataRequest { id: 1 })
                .await
                .unwrap_err()
                .reason,
        ] {
            assert_eq!(err, "FORBIDDEN");
        }
        // Platform admins pass as usual (the existing flow does not regress).
        svc.create(
            admin_ctx(),
            CreateTenantRequest {
                data: Some(tenant("acme10", None)),
            },
        )
        .await
        .unwrap();
    }

    /// The admin-name backfill (the reference enrichRelations AdminUserName
    /// face); the recycle-bin list (ListDeletedTenants) stays bare, as the
    #[tokio::test]
    async fn get_backfills_admin_user_name() {
        use sea_orm::Set;
        let state = test_state().await;
        let svc = TenantService {
            state: state.clone(),
        };
        let db = &state.db;
        let admin = crate::admin::data::sys_users::ActiveModel {
            tenant_id: Set(Some(0)),
            username: Set("tenantboss".into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        let row = crate::admin::data::sys_tenants::ActiveModel {
            name: Set("有名租户".into()),
            code: Set("named-tenant".into()),
            admin_user_id: Set(Some(admin.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        let t = svc
            .get(
                admin_ctx(),
                crate::proto::identity::service::v1::GetTenantRequest {
                    view_mask: None,
                    query_by: Some(
                        crate::proto::identity::service::v1::get_tenant_request::QueryBy::Id(
                            row.id,
                        ),
                    ),
                },
            )
            .await
            .unwrap();
        assert_eq!(t.admin_user_name.as_deref(), Some("tenantboss"));
    }
}
