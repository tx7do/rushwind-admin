//! UserService — service layer:
//! tenant-scoped user CRUD (list/get/create/update/delete/exists) plus the
//! forced password reset (EditUserPassword). Passwords arrive
//! base64(AES-CBC) like the login flow and are stored as bcrypt.

use std::sync::Arc;

use sea_orm::sea_query::Condition;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Set,
    TransactionTrait,
};

use crate::admin::data::repos::UserRepo;
use crate::admin::data::sys_users as users;
use crate::admin::mapping;
use crate::admin::state::{
    db_err, internal_error, not_found, operator_of, status_error, tenant_of, AppState, StatusError,
};
use crate::proto::identity::service::v1::{
    CreateUserRequest, DeleteUserRequest, EditUserPasswordRequest, GetUserRequest,
    ListUserResponse, UpdateUserRequest, User, UserExistsRequest, UserExistsResponse,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

pub struct UserService {
    pub state: Arc<AppState>,
}

/// The platform seed account (issue #23): it belongs to the platform tenant
/// (tenant 0) and owns the protected platform:admin role. Tenant-side user
/// management must neither list it nor rewrite/delete it — the platform
/// admin's own edits (tenant 0) stay open.
const PLATFORM_SEED_USERNAME: &str = "admin";

impl UserService {
    /// The viewer-driven repo: tenancy predicates live in the repo, not here.
    fn repo<'a>(&'a self, ctx: &rushwind_http_binding::ctx::RequestContext) -> UserRepo<'a> {
        UserRepo::new(&self.state.db, crate::data::from_ctx(ctx))
    }

    /// The seed-account gate: true when the operator is NOT on the platform
    /// tenant (a tenant member) and the row is the platform seed account.
    fn is_foreign_seed_user(
        payload: &crate::admin::token::UserTokenPayload,
        row: &crate::admin::data::sys_users::Model,
    ) -> bool {
        payload.tenant_id != 0 && row.username == PLATFORM_SEED_USERNAME
    }

    /// The per-tenant identity uniqueness check (email/mobile): explicit
    /// tenant because the platform admin creates into a judged tenant —
    /// the viewer scope would be too wide for that judgement.
    async fn identity_taken(
        &self,
        tenant_id: i64,
        column: users::Column,
        value: &str,
    ) -> Result<bool, StatusError> {
        Ok(crate::admin::data::sys_users::Entity::find()
            .filter(
                Condition::all()
                    .add(users::Column::TenantId.eq(tenant_id))
                    .add(column.eq(value)),
            )
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .is_some())
    }

    async fn find_by_username(
        &self,
        tenant_id: i64,
        username: &str,
    ) -> Result<Option<crate::admin::data::sys_users::Model>, StatusError> {
        crate::admin::data::sys_users::Entity::find()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_users::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::sys_users::Column::Username.eq(username)),
            )
            .one(&self.state.db)
            .await
            .map_err(db_err)
    }

    /// The credential row create/update used by create + password edits.
    /// The transport-form unified entry (the rsa-v1 envelope first, legacy AES
    /// for compatibility), with a **plaintext fallback**: the reference base's
    /// prepareCredential accepts plaintext directly (the create-user form's
    /// historical shape) — when decryption fails the raw string processes as
    /// plaintext, so both frontend forms land on the same bcrypt hash.
    async fn upsert_credential<C>(
        db: &C,
        tenant_id: i64,
        user_id: i64,
        username: &str,
        encrypted_password: Option<&str>,
    ) -> Result<(), StatusError>
    where
        C: sea_orm::ConnectionTrait,
    {
        let Some(encrypted) = encrypted_password.filter(|v| !v.is_empty()) else {
            return Ok(());
        };
        let plain = match crate::admin::crypto::decrypt_transfer_password(encrypted) {
            Ok(plain) => plain,
            // The plaintext fallback: only two legal transport-ciphertext spellings
            // exist; everything else accepts as plaintext (the base's semantics:
            Err(_) => encrypted.to_string(),
        };
        let hash = crate::admin::crypto::hash_password(&plain).map_err(internal_error)?;
        let existing = crate::admin::data::sys_user_credentials::Entity::find()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_user_credentials::Column::TenantId.eq(tenant_id))
                    .add(
                        crate::admin::data::sys_user_credentials::Column::IdentityType
                            .eq("USERNAME"),
                    )
                    .add(crate::admin::data::sys_user_credentials::Column::Identifier.eq(username)),
            )
            .one(db)
            .await
            .map_err(db_err)?;
        match existing {
            Some(row) => {
                let mut a: crate::admin::data::sys_user_credentials::ActiveModel = row.into();
                a.credential = Set(hash);
                a.updated_at = Set(Some(crate::admin::data::now()));
                a.update(db).await.map_err(db_err)?;
            }
            None => {
                crate::admin::data::sys_user_credentials::ActiveModel {
                    tenant_id: Set(Some(tenant_id)),
                    user_id: Set(Some(user_id)),
                    identity_type: Set(Some("USERNAME".into())),
                    identifier: Set(username.to_string()),
                    credential_type: Set(Some("PASSWORD_HASH".into())),
                    credential: Set(hash),
                    is_primary: Set(Some(true)),
                    status: Set(Some("ENABLED".into())),
                    created_at: Set(Some(crate::admin::data::now())),
                    updated_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                }
                .insert(db)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    /// The role binding for create/update (role_ids on the payload).
    /// The ownership gate: validate that role_ids all belong to the operator's
    /// tenant BEFORE storing bindings — without the check the payload could
    /// reference foreign-tenant (platform-side included) role ids, and
    /// resolve_authority looks up bindings by UserId only, so the next
    /// login/refresh would grant by foreign-tenant roles (the cross-tenant
    /// escalation entry). Duplicate ids dedupe before the count comparison.
    async fn sync_roles<C>(
        db: &C,
        tenant_id: i64,
        user_id: i64,
        role_ids: &[i64],
    ) -> Result<(), StatusError>
    where
        C: sea_orm::ConnectionTrait,
    {
        let unique: Vec<i64> = role_ids
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        if !unique.is_empty() {
            let owned = crate::admin::data::sys_roles::Entity::find()
                .filter(
                    Condition::all()
                        .add(crate::admin::data::sys_roles::Column::TenantId.eq(tenant_id))
                        .add(crate::admin::data::sys_roles::Column::Id.is_in(unique.clone())),
                )
                .count(db)
                .await
                .map_err(db_err)?;
            if owned as usize != unique.len() {
                return Err(status_error(
                    "BAD_REQUEST",
                    "role_ids contain a role outside the operator tenant",
                ));
            }
        }
        crate::admin::data::sys_user_roles::Entity::delete_many()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_user_roles::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::sys_user_roles::Column::UserId.eq(user_id)),
            )
            .exec(db)
            .await
            .map_err(db_err)?;
        for role_id in &unique {
            crate::admin::data::sys_user_roles::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                user_id: Set(Some(user_id)),
                role_id: Set(Some(*role_id)),
                status: Set(Some("ACTIVE".into())),
                assigned_at: Set(Some(crate::admin::data::now())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(db)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Org-unit bindings (shared by create/update; delete-then-insert rebuilds
    /// the whole set). An empty list = this request does not touch bindings
    /// (neither clear nor create); non-empty = clear then rebuild fully, rows
    async fn sync_org_units<C>(
        db: &C,
        tenant_id: i64,
        user_id: i64,
        org_unit_ids: &[i64],
        operator_id: i64,
    ) -> Result<(), StatusError>
    where
        C: sea_orm::ConnectionTrait,
    {
        let unique: Vec<i64> = org_unit_ids
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        if unique.is_empty() {
            return Ok(());
        }
        crate::admin::data::sys_user_org_units::Entity::delete_many()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_user_org_units::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::sys_user_org_units::Column::UserId.eq(user_id)),
            )
            .exec(db)
            .await
            .map_err(db_err)?;
        let now = crate::admin::data::now();
        for org_unit_id in &unique {
            crate::admin::data::sys_user_org_units::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                user_id: Set(Some(user_id)),
                org_unit_id: Set(Some(*org_unit_id)),
                is_primary: Set(Some(true)),
                status: Set(Some("ACTIVE".into())),
                assigned_at: Set(Some(now)),
                start_at: Set(Some(now)),
                created_by: Set(Some(operator_id)),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(db)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Position bindings (the org-unit's delete-then-insert semantics).
    async fn sync_positions<C>(
        db: &C,
        tenant_id: i64,
        user_id: i64,
        position_ids: &[i64],
        operator_id: i64,
    ) -> Result<(), StatusError>
    where
        C: sea_orm::ConnectionTrait,
    {
        let unique: Vec<i64> = position_ids
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        if unique.is_empty() {
            return Ok(());
        }
        crate::admin::data::sys_user_positions::Entity::delete_many()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_user_positions::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::sys_user_positions::Column::UserId.eq(user_id)),
            )
            .exec(db)
            .await
            .map_err(db_err)?;
        let now = crate::admin::data::now();
        for position_id in &unique {
            crate::admin::data::sys_user_positions::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                user_id: Set(Some(user_id)),
                position_id: Set(Some(*position_id)),
                is_primary: Set(Some(true)),
                status: Set(Some("ACTIVE".into())),
                assigned_at: Set(Some(now)),
                start_at: Set(Some(now)),
                created_by: Set(Some(operator_id)),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(db)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Relation-id collection: single values fold into the plural sets (>0 to
    /// collect, deduped) — the reference CreateWithTx/Update collection
    /// semantics (any of RoleId/OrgUnitId/PositionId inside the mask puts
    fn merge_relation_ids(plural: &[i64], singular: Option<i64>) -> Vec<i64> {
        let mut ids = plural.to_vec();
        if let Some(id) = singular.filter(|v| *v > 0) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    /// Field writes go through the update_mask whitelist gate (field-level
    /// update semantics): create and the other unmasked entries pass
    /// [`crate::fieldmask::FieldMask::unmasked`] — the legacy full-commit
    /// semantics; update passes the request mask and only selected fields move.
    fn apply_user_fields(
        a: &mut crate::data::sys_users::ActiveModel,
        data: &User,
        mask: &crate::fieldmask::FieldMask,
    ) {
        crate::set_masked!(req mask, a, username, data.username, |v: &String| v.clone());
        crate::set_masked!(opt mask, a, nickname, data.nickname, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, realname, data.realname, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, email, data.email, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, mobile, data.mobile, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, telephone, data.telephone, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, avatar, data.avatar, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, address, data.address, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, region, data.region, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, locale, data.locale, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, remark, data.remark, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, gender, data.gender, |v: &i32| Some(
            match v {
                1 => "MALE".to_string(),
                2 => "FEMALE".to_string(),
                _ => "SECRET".to_string(),
            }
        ));
        crate::set_masked!(opt mask, a, status, data.status, |v: &i32| Some(
            match v {
                1 => "NORMAL".to_string(),
                2 => "PENDING".to_string(),
                3 => "LOCKED".to_string(),
                4 => "EXPIRED".to_string(),
                9 => "CLOSED".to_string(),
                _ => "DISABLED".to_string(),
            }
        ));
        crate::set_masked!(opt mask, a, locked_until, data.locked_until, |v: &pbjson_types::Timestamp| {
            crate::state::ts_to_datetime(v)
        });
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::UserServiceHandlers for UserService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListUserResponse, StatusError> {
        let tid = tenant_of(&ctx);
        let (rows, total) = self.repo(&ctx).paged_list(tid, &req).await?;
        // The platform seed account is hidden from every tenant-side listing (issue #23).
        let hide_seed = operator_of(&ctx).map(|p| p.tenant_id != 0).unwrap_or(false);
        let (rows, total) = if hide_seed {
            let before = rows.len();
            let kept: Vec<_> = rows
                .into_iter()
                .filter(|r| r.username != PLATFORM_SEED_USERNAME)
                .collect();
            let total = total.saturating_sub((before - kept.len()) as u64);
            (kept, total)
        } else {
            (rows, total)
        };
        let items = load_user_views(&self.state, rows).await?;
        Ok(ListUserResponse {
            items,
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetUserRequest,
    ) -> Result<User, StatusError> {
        let payload = operator_of(&ctx)?;
        let tid = payload.tenant_id;
        let row = match req.query_by {
            Some(crate::proto::identity::service::v1::get_user_request::QueryBy::Id(id)) => {
                // The Id-path ownership gate: the original looked rows up by bare id
                // across the whole database (a cross-tenant PII read). Platform
                let found = crate::admin::data::sys_users::Entity::find_by_id(id)
                    .one(&self.state.db)
                    .await
                    .map_err(db_err)?;
                match found {
                    // A tenant member reading the platform seed account by id is
                    // allowed only for detail views, but its edits are locked
                    // (issue #23) — reads stay open so the drawer can show it.
                    Some(r)
                        if payload.is_platform_admin == Some(true)
                            || r.tenant_id.unwrap_or(0) == tid
                            || r.username == PLATFORM_SEED_USERNAME =>
                    {
                        Some(r)
                    }
                    _ => None,
                }
            }
            Some(crate::proto::identity::service::v1::get_user_request::QueryBy::Username(
                name,
            )) => match self.find_by_username(tid, &name).await? {
                Some(r) => Some(r),
                None if name == PLATFORM_SEED_USERNAME => {
                    crate::admin::data::sys_users::Entity::find()
                        .filter(
                            Condition::all()
                                .add(crate::admin::data::sys_users::Column::Username.eq(name))
                                .add(crate::admin::data::sys_users::Column::TenantId.eq(0)),
                        )
                        .one(&self.state.db)
                        .await
                        .map_err(db_err)?
                }
                None => None,
            },
            None => None,
        }
        .ok_or_else(|| not_found("user"))?;
        let mut view = load_user_views(&self.state, vec![row]).await?;
        view.pop().ok_or_else(|| not_found("user"))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateUserRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = crate::admin::state::require_data(req.data)?;
        let username = data.username.clone().unwrap_or_default();
        if username.is_empty() {
            return Err(status_error("BAD_REQUEST", "username required"));
        }
        if self
            .find_by_username(payload.tenant_id, &username)
            .await?
            .is_some()
        {
            return Err(status_error("BAD_REQUEST", "username already exists"));
        }
        // Email and mobile carry the same per-tenant uniqueness the schema
        // pins (the unique indexes are the hard net; these checks give
        // the clean 400 instead of a raw conflict).
        if let Some(email) = data.email.as_deref().filter(|e| !e.is_empty()) {
            if self
                .identity_taken(payload.tenant_id, users::Column::Email, email)
                .await?
            {
                return Err(status_error("BAD_REQUEST", "email already exists"));
            }
        }
        if let Some(mobile) = data.mobile.as_deref().filter(|m| !m.is_empty()) {
            if self
                .identity_taken(payload.tenant_id, users::Column::Mobile, mobile)
                .await?
            {
                return Err(status_error("BAD_REQUEST", "mobile already exists"));
            }
        }
        // The plan USER_LIMIT hard gate: tenant user creation refuses at
        // the cap (the platform has no plan; metering failure is
        // fail-open). The judged tenant follows the operator — a tenant
        // admin is always judged on their own tenant; a platform admin
        // is judged on the DTO's tenant. Rejection also fires the instant
        // quota notice (the cooldown + async fan-out live in the seam) —
        // subscribers learn "the first user could not be created" the
        // moment it happens, not at the next daily watermark scan.
        let target_tenant_id = if payload.tenant_id > 0 {
            payload.tenant_id
        } else {
            data.tenant_id.unwrap_or(0)
        };
        if target_tenant_id > 0 {
            let usage =
                crate::admin::services::tenant::usage_for(&self.state, target_tenant_id).await?;
            let limit = usage
                .quotas
                .iter()
                .find(|q| {
                    crate::admin::mapping::plan_quota_type_str(q.quota_type) == Some("USER_LIMIT")
                })
                .map(|q| q.quota_value as i64);
            if let Some(limit) = limit {
                if usage.user_count >= limit {
                    crate::admin::services::notification_dispatch::notify_quota_rejected_async(
                        &self.state,
                        target_tenant_id,
                        "USER_LIMIT",
                        limit,
                        usage.user_count,
                    )
                    .await;
                    return Err(status_error(
                        "FORBIDDEN",
                        format!(
                            "plan quota exceeded: USER_LIMIT limit {limit} reached (current {})",
                            usage.user_count
                        ),
                    ));
                }
            }
        }
        let mut a = crate::admin::data::sys_users::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            username: Set(username.clone()),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        Self::apply_user_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked());
        crate::ensure_default!(a, status, "NORMAL".to_string());
        // Single values fold into the plural sets (a single > 0 collects).
        let role_ids = Self::merge_relation_ids(&data.role_ids, data.role_id);
        let org_unit_ids = Self::merge_relation_ids(&data.org_unit_ids, data.org_unit_id);
        let position_ids = Self::merge_relation_ids(&data.position_ids, data.position_id);
        // One transaction: the user row + credentials + role/org/position
        // bindings land atomically — any failure rolls the whole thing back,
        let txn = self.state.db.begin().await.map_err(db_err)?;
        let inserted = a.insert(&txn).await.map_err(db_err)?;
        Self::upsert_credential(
            &txn,
            payload.tenant_id,
            inserted.id,
            &username,
            req.password.as_deref(),
        )
        .await?;
        Self::sync_roles(&txn, payload.tenant_id, inserted.id, &role_ids).await?;
        Self::sync_org_units(
            &txn,
            payload.tenant_id,
            inserted.id,
            &org_unit_ids,
            payload.user_id,
        )
        .await?;
        Self::sync_positions(
            &txn,
            payload.tenant_id,
            inserted.id,
            &position_ids,
            payload.user_id,
        )
        .await?;
        txn.commit().await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateUserRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let row = crate::admin::data::sys_users::Entity::find_by_id(req.id)
            .filter(crate::admin::data::sys_users::Column::TenantId.eq(payload.tenant_id))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("user"))?;
        // The platform seed account is read-only for tenant members (issue #23):
        // it carries the platform identity, so a tenant-side edit would fork it.
        if Self::is_foreign_seed_user(&payload, &row) {
            return Err(status_error(
                "FORBIDDEN",
                "the platform seed account is read-only for tenant users",
            ));
        }
        let mut a: crate::admin::data::sys_users::ActiveModel = row.into();
        let username_before = a.username.clone().unwrap().clone();
        let mut password_set = false;
        // One transaction: field updates + role bindings + password credentials
        // atomically — the original ran role bindings on a bare connection,
        let txn = self.state.db.begin().await.map_err(db_err)?;
        if let Some(data) = &req.data {
            // The update_mask whitelist gate (field-level update semantics): no
            // mask = the legacy full-commit; with a mask only selected fields
            // move. The password credential is a sub-resource write and keeps
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            Self::apply_user_fields(&mut a, data, &mask);
            crate::stamp_update!(a, payload.user_id);
            // A pure-relation update (a mask selecting only *_ids, no scalar
            // column change) is legal: the empty-SET RecordNotUpdated is not an
            if let Err(e) = a.update(&txn).await {
                if !matches!(e, sea_orm::DbErr::RecordNotUpdated) {
                    return Err(db_err(e));
                }
            }
            // The relation rebuild (roles/org/positions) = delete-then-insert
            // replacing the whole set, collected only when the field genuinely
            // belongs to this update (mask-selected or unmasked full commit) —
            // a narrow mask's partial-update payload carrying stale values must
            // not wipe existing bindings. An empty set = untouched this time;
            let role_ids = if mask.touches("role_ids") || mask.touches("role_id") {
                Self::merge_relation_ids(&data.role_ids, data.role_id)
            } else {
                Vec::new()
            };
            let org_unit_ids = if mask.touches("org_unit_ids") || mask.touches("org_unit_id") {
                Self::merge_relation_ids(&data.org_unit_ids, data.org_unit_id)
            } else {
                Vec::new()
            };
            let position_ids = if mask.touches("position_ids") || mask.touches("position_id") {
                Self::merge_relation_ids(&data.position_ids, data.position_id)
            } else {
                Vec::new()
            };
            Self::sync_roles(&txn, payload.tenant_id, req.id, &role_ids).await?;
            Self::sync_org_units(
                &txn,
                payload.tenant_id,
                req.id,
                &org_unit_ids,
                payload.user_id,
            )
            .await?;
            Self::sync_positions(
                &txn,
                payload.tenant_id,
                req.id,
                &position_ids,
                payload.user_id,
            )
            .await?;
        }
        if req.password.as_deref().is_some_and(|v| !v.is_empty()) {
            Self::upsert_credential(
                &txn,
                payload.tenant_id,
                req.id,
                &username_before,
                req.password.as_deref(),
            )
            .await?;
            password_set = true;
        }
        txn.commit().await.map_err(db_err)?;
        if password_set {
            self.state.tokens.revoke_user_token(req.id).await;
        }
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteUserRequest,
    ) -> Result<Empty, StatusError> {
        let tid = tenant_of(&ctx);
        let id = match req.query_by {
            Some(crate::proto::identity::service::v1::delete_user_request::QueryBy::Id(id)) => id,
            Some(crate::proto::identity::service::v1::delete_user_request::QueryBy::Username(
                name,
            )) => self
                .find_by_username(tid, &name)
                .await?
                .map(|r| r.id)
                .ok_or_else(|| not_found("user"))?,
            None => return Err(status_error("BAD_REQUEST", "query_by required")),
        };
        // The Id-path ownership gate: the original delete_by_id removed any
        // tenant's user directly (cross-tenant account deletion + platform-side
        // deletes). Platform admins pass; everyone else is limited to their
        let row = crate::admin::data::sys_users::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("user"))?;
        let row_tid = row.tenant_id.unwrap_or(0);
        let payload = operator_of(&ctx)?;
        let is_platform = payload.is_platform_admin == Some(true);
        // The platform seed account is undeletable for tenant members (issue #23):
        // its row sits on the platform tenant, so it would otherwise read as a
        // plain cross-tenant NOT_FOUND and look like a bug in the list.
        if Self::is_foreign_seed_user(&payload, &row) {
            return Err(status_error(
                "FORBIDDEN",
                "the platform seed account is read-only for tenant users",
            ));
        }
        if !is_platform && row_tid != payload.tenant_id {
            return Err(not_found("user"));
        }
        // One transaction: credentials + role/org/position bindings + the user row cleared atomically.
        let txn = self.state.db.begin().await.map_err(db_err)?;
        crate::admin::data::sys_user_credentials::Entity::delete_many()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_user_credentials::Column::TenantId.eq(row_tid))
                    .add(crate::admin::data::sys_user_credentials::Column::UserId.eq(id)),
            )
            .exec(&txn)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_user_roles::Entity::delete_many()
            .filter(crate::admin::data::sys_user_roles::Column::UserId.eq(id))
            .exec(&txn)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_user_org_units::Entity::delete_many()
            .filter(crate::admin::data::sys_user_org_units::Column::UserId.eq(id))
            .exec(&txn)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_user_positions::Entity::delete_many()
            .filter(crate::admin::data::sys_user_positions::Column::UserId.eq(id))
            .exec(&txn)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_users::Entity::delete_by_id(id)
            .exec(&txn)
            .await
            .map_err(db_err)?;
        txn.commit().await.map_err(db_err)?;
        self.state.tokens.revoke_user_token(id).await;
        Ok(Empty {})
    }

    async fn user_exists(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UserExistsRequest,
    ) -> Result<UserExistsResponse, StatusError> {
        let tid = tenant_of(&ctx);
        let exist = match req.query_by {
            Some(crate::proto::identity::service::v1::user_exists_request::QueryBy::Id(id)) => {
                // The Id-path ownership gate: a cross-tenant id does not report
                // existence (anti-enumeration); platform admins pass.
                let payload = operator_of(&ctx)?;
                let found = crate::admin::data::sys_users::Entity::find_by_id(id)
                    .one(&self.state.db)
                    .await
                    .map_err(db_err)?;
                matches!(
                    found,
                    Some(r)
                        if payload.is_platform_admin == Some(true)
                            || r.tenant_id.unwrap_or(0) == tid
                )
            }
            Some(crate::proto::identity::service::v1::user_exists_request::QueryBy::Username(
                name,
            )) => self.find_by_username(tid, &name).await?.is_some(),
            None => false,
        };
        Ok(UserExistsResponse { exist })
    }

    async fn edit_user_password(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: EditUserPasswordRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The ownership gate: self-change, a platform admin changing on behalf,
        // or an operation within the same tenant (fine-grained in-tenant
        // permissions stay with the authorization engine; cross-tenant changes
        // and platform-side account changes close shut). The original had no
        // checks at all — any logged-in user could reset any user_id's password
        let target = crate::admin::data::sys_users::Entity::find_by_id(req.user_id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("user"))?;
        let target_tid = target.tenant_id.unwrap_or(0);
        let allowed = payload.user_id == target.id
            || payload.is_platform_admin == Some(true)
            || (target_tid != 0 && target_tid == payload.tenant_id);
        // The platform seed account is the platform's own identity: a tenant
        // member cannot rewrite its password (issue #23).
        if !allowed || Self::is_foreign_seed_user(&payload, &target) {
            return Err(status_error(
                "FORBIDDEN",
                "cannot edit a password outside the operator tenant",
            ));
        }
        // Plaintext over the wire here (the proto validates 8..=128);
        // complexity mirrors the policy checks.
        let min_len = crate::admin::data::sys_configs::Entity::find()
            .filter(crate::admin::data::sys_configs::Column::Key.eq("sys.password.minLen"))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .and_then(|r| r.value)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(8);
        if (req.new_password.len() as i64) < min_len {
            return Err(status_error(
                "BAD_REQUEST",
                "password does not meet complexity requirements",
            ));
        }
        let hash =
            crate::admin::crypto::hash_password(&req.new_password).map_err(internal_error)?;
        // The credential lookup carries the tenant predicate: the original searched rows by (USERNAME, user_id) database-wide.
        let cred = crate::admin::data::sys_user_credentials::Entity::find()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_user_credentials::Column::TenantId.eq(target_tid))
                    .add(
                        crate::admin::data::sys_user_credentials::Column::IdentityType
                            .eq("USERNAME"),
                    )
                    .add(crate::admin::data::sys_user_credentials::Column::UserId.eq(req.user_id)),
            )
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("user credential"))?;
        let mut a: crate::admin::data::sys_user_credentials::ActiveModel = cred.into();
        a.credential = Set(hash);
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        self.state.tokens.revoke_user_token(req.user_id).await;
        Ok(Empty {})
    }
}

/// Loads the operator's user row with role codes resolved (the `/me`
/// shape).
pub(crate) async fn load_user(
    state: &AppState,
    uid: i64,
) -> Result<(crate::admin::data::sys_users::Model, Vec<String>), crate::admin::state::StatusError> {
    let user = crate::admin::data::sys_users::Entity::find_by_id(uid)
        .one(&state.db)
        .await
        .map_err(|e| internal_error(format!("db: {e}")))?
        .ok_or_else(|| status_error("USER_NOT_FOUND", "user not found"))?;
    let role_ids: Vec<i64> = crate::admin::data::sys_user_roles::Entity::find()
        .filter(crate::admin::data::sys_user_roles::Column::UserId.eq(uid))
        .all(&state.db)
        .await
        .map_err(|e| internal_error(format!("db: {e}")))?
        .iter()
        .filter_map(|r| r.role_id)
        .collect();
    let codes = if role_ids.is_empty() {
        Vec::new()
    } else {
        crate::admin::data::sys_roles::Entity::find()
            .filter(crate::admin::data::sys_roles::Column::Id.is_in(role_ids))
            .all(&state.db)
            .await
            .map_err(|e| internal_error(format!("db: {e}")))?
            .into_iter()
            .map(|r| r.code)
            .collect()
    };
    Ok((user, codes))
}

/// The user response's binding face: binding id sets + name/code backfills (the user-view assembly's product).
pub(crate) struct UserBindings {
    pub role_ids: Vec<i64>,
    pub role_codes: Vec<String>,
    pub role_names: Vec<String>,
    pub org_unit_ids: Vec<i64>,
    pub org_unit_names: Vec<String>,
    pub position_ids: Vec<i64>,
    pub position_names: Vec<String>,
    pub tenant_name: Option<String>,
}

impl UserBindings {
    /// Roles-only face (the portal/profile views keep the existing line's shape; org/position stay empty).
    pub(crate) fn roles_only(codes: Vec<String>) -> Self {
        Self {
            role_ids: Vec::new(),
            role_codes: codes,
            role_names: Vec::new(),
            org_unit_ids: Vec::new(),
            org_unit_names: Vec::new(),
            position_ids: Vec::new(),
            position_names: Vec::new(),
            tenant_name: None,
        }
    }
}

/// User row → proto User (the identity fields; the binding ids ride their
/// `*_ids` lists, names ride the `*_names` lists, role codes the `roles`
/// list).
pub(crate) fn user_to_proto(
    user: crate::admin::data::sys_users::Model,
    bindings: UserBindings,
) -> User {
    let UserBindings {
        role_ids,
        role_codes,
        role_names,
        org_unit_ids,
        org_unit_names,
        position_ids,
        position_names,
        tenant_name,
    } = bindings;
    User {
        home_path: None,
        id: Some(user.id),
        tenant_id: user.tenant_id,
        username: Some(user.username),
        nickname: user.nickname,
        realname: user.realname,
        avatar: user.avatar,
        email: user.email,
        mobile: user.mobile,
        telephone: user.telephone,
        gender: user
            .gender
            .as_deref()
            .map(|g| mapping::user_gender_of(g).unwrap_or(0)),
        address: user.address,
        region: user.region,
        locale: user.locale,
        description: user.description,
        last_login_at: user
            .last_login_at
            .and_then(crate::admin::state::datetime_to_ts),
        last_login_ip: user.last_login_ip,
        status: user
            .status
            .as_deref()
            .map(|s| mapping::user_status_of(s).unwrap_or(0)),
        locked_until: user
            .locked_until
            .and_then(crate::admin::state::datetime_to_ts),
        created_by: user.created_by,
        updated_by: user.updated_by,
        deleted_by: user.deleted_by,
        created_at: user
            .created_at
            .and_then(crate::admin::state::datetime_to_ts),
        updated_at: user
            .updated_at
            .and_then(crate::admin::state::datetime_to_ts),
        deleted_at: user
            .deleted_at
            .and_then(crate::admin::state::datetime_to_ts),
        tenant_name,
        org_unit_id: None,
        org_unit_ids,
        org_unit_name: None,
        org_unit_names,
        position_id: None,
        position_ids,
        position_name: None,
        position_names,
        role_id: None,
        role_ids,
        roles: role_codes,
        role_names,
        remark: user.remark,
    }
}

/// User-view assembly: binding id sets (roles/org/positions) load per user
/// in batch, names and codes fetched in one query per deduplicated id set —
/// shared by Get-single and List-batch (the counterpart of the reference's
pub(crate) async fn load_user_views(
    state: &Arc<AppState>,
    rows: Vec<crate::admin::data::sys_users::Model>,
) -> Result<Vec<User>, StatusError> {
    use std::collections::{BTreeMap, BTreeSet};

    let user_ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let mut role_of: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut org_of: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut pos_of: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    if !user_ids.is_empty() {
        let role_rows = crate::admin::data::sys_user_roles::Entity::find()
            .filter(crate::admin::data::sys_user_roles::Column::UserId.is_in(&user_ids))
            .order_by_asc(crate::admin::data::sys_user_roles::Column::Id)
            .all(&state.db)
            .await
            .map_err(db_err)?;
        for r in role_rows
            .into_iter()
            .filter_map(|r| match (r.user_id, r.role_id) {
                (Some(u), Some(v)) => Some((u, v)),
                _ => None,
            })
        {
            role_of.entry(r.0).or_default().push(r.1);
        }
        let org_rows = crate::admin::data::sys_user_org_units::Entity::find()
            .filter(crate::admin::data::sys_user_org_units::Column::UserId.is_in(&user_ids))
            .order_by_asc(crate::admin::data::sys_user_org_units::Column::Id)
            .all(&state.db)
            .await
            .map_err(db_err)?;
        for r in org_rows
            .into_iter()
            .filter_map(|r| match (r.user_id, r.org_unit_id) {
                (Some(u), Some(v)) => Some((u, v)),
                _ => None,
            })
        {
            org_of.entry(r.0).or_default().push(r.1);
        }
        let pos_rows = crate::admin::data::sys_user_positions::Entity::find()
            .filter(crate::admin::data::sys_user_positions::Column::UserId.is_in(&user_ids))
            .order_by_asc(crate::admin::data::sys_user_positions::Column::Id)
            .all(&state.db)
            .await
            .map_err(db_err)?;
        for r in pos_rows
            .into_iter()
            .filter_map(|r| match (r.user_id, r.position_id) {
                (Some(u), Some(v)) => Some((u, v)),
                _ => None,
            })
        {
            pos_of.entry(r.0).or_default().push(r.1);
        }
    }

    // Name/code backfills: each face's deduplicated ids fetch in one id-IN
    // query (a binding id referencing a deleted row silently omits the name,
    let role_ids: BTreeSet<i64> = role_of.values().flatten().copied().collect();
    let roles: BTreeMap<i64, (String, String)> = if role_ids.is_empty() {
        BTreeMap::new()
    } else {
        crate::admin::data::sys_roles::Entity::find()
            .filter(crate::admin::data::sys_roles::Column::Id.is_in(role_ids))
            .all(&state.db)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|r| (r.id, (r.name, r.code)))
            .collect()
    };
    let org_ids: BTreeSet<i64> = org_of.values().flatten().copied().collect();
    let orgs: BTreeMap<i64, String> = if org_ids.is_empty() {
        BTreeMap::new()
    } else {
        crate::admin::data::sys_org_units::Entity::find()
            .filter(crate::admin::data::sys_org_units::Column::Id.is_in(org_ids))
            .all(&state.db)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|r| (r.id, r.name))
            .collect()
    };
    let pos_ids: BTreeSet<i64> = pos_of.values().flatten().copied().collect();
    let positions: BTreeMap<i64, String> = if pos_ids.is_empty() {
        BTreeMap::new()
    } else {
        crate::admin::data::sys_positions::Entity::find()
            .filter(crate::admin::data::sys_positions::Column::Id.is_in(pos_ids))
            .all(&state.db)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|r| (r.id, r.name))
            .collect()
    };
    let tenant_ids: BTreeSet<i64> = rows.iter().filter_map(|r| r.tenant_id).collect();
    let tenants: BTreeMap<i64, String> = if tenant_ids.is_empty() {
        BTreeMap::new()
    } else {
        crate::admin::data::sys_tenants::Entity::find()
            .filter(crate::admin::data::sys_tenants::Column::Id.is_in(tenant_ids))
            .all(&state.db)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|r| (r.id, r.name))
            .collect()
    };

    Ok(rows
        .into_iter()
        .map(|user| {
            let role_ids = role_of.remove(&user.id).unwrap_or_default();
            let role_codes: Vec<String> = role_ids
                .iter()
                .filter_map(|id| roles.get(id).map(|(_, code)| code.clone()))
                .collect();
            let role_names: Vec<String> = role_ids
                .iter()
                .filter_map(|id| roles.get(id).map(|(name, _)| name.clone()))
                .collect();
            let org_unit_ids = org_of.remove(&user.id).unwrap_or_default();
            let org_unit_names: Vec<String> = org_unit_ids
                .iter()
                .filter_map(|id| orgs.get(id).cloned())
                .collect();
            let position_ids = pos_of.remove(&user.id).unwrap_or_default();
            let position_names: Vec<String> = position_ids
                .iter()
                .filter_map(|id| positions.get(id).cloned())
                .collect();
            let tenant_name = user.tenant_id.and_then(|tid| tenants.get(&tid).cloned());
            user_to_proto(
                user,
                UserBindings {
                    role_ids,
                    role_codes,
                    role_names,
                    org_unit_ids,
                    org_unit_names,
                    position_ids,
                    position_names,
                    tenant_name,
                },
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sys_users as users;
    use crate::proto::gen::services::UserServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use rushwind_http_binding::ctx::RequestContext;
    use sea_orm::EntityTrait;

    async fn plant(db: &sea_orm::DatabaseConnection, username: &str) -> users::Model {
        users::ActiveModel {
            tenant_id: Set(Some(1)),
            username: Set(username.into()),
            nickname: Set(Some("旧昵称".into())),
            mobile: Set(Some("13800000000".into())),
            status: Set(Some("NORMAL".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> users::Model {
        users::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: User, paths: &[&str]) -> UpdateUserRequest {
        UpdateUserRequest {
            id,
            data: Some(data),
            password: None,
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// The update_mask whitelist gate: with only email selected, extra payload
    /// mobile and nickname must not land.
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let me = ctx(1, 9);
        let db = &state.db;
        let row = plant(db, "alice").await;

        svc.update(
            me,
            update_req(
                row.id,
                User {
                    email: Some("alice@corp.dev".into()),
                    mobile: Some("19999999999".into()),
                    nickname: Some("越权昵称".into()),
                    ..Default::default()
                },
                &["email"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.email.as_deref(),
            Some("alice@corp.dev"),
            "masked field lands"
        );
        assert_eq!(
            fresh.mobile.as_deref(),
            Some("13800000000"),
            "unmasked mobile is not writable through the gate"
        );
        assert_eq!(
            fresh.nickname.as_deref(),
            Some("旧昵称"),
            "unmasked nickname is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the nullable clear channel);
    /// a NOT NULL column (username) selected at the same time skips the
    /// clear; without a mask None still means "leave it".
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "bob").await;

        // No mask: None leaves the column alone (full-commit semantics never regress).
        svc.update(
            ctx(1, 9),
            UpdateUserRequest {
                id: row.id,
                data: Some(User {
                    nickname: Some("新昵称".into()),
                    ..Default::default()
                }),
                password: None,
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.nickname.as_deref(), Some("新昵称"));
        assert_eq!(
            fresh.mobile.as_deref(),
            Some("13800000000"),
            "no mask keeps the whole-submit semantics"
        );

        // username + mobile selected, payload all None: the nullable mobile
        // clears, the NOT NULL username stays.
        svc.update(
            ctx(1, 9),
            update_req(row.id, User::default(), &["username", "mobile"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.mobile.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(fresh.username, "bob", "NOT NULL column never clears");
    }

    /// create omitting the optional field (status) must not panic (the
    /// ensure_default! regression): the default path is exactly where the old
    /// `a.status.clone().unwrap()` exploded on NotSet — with status absent the
    /// value stays NotSet, and the unwrap blew the handler on its intended
    #[tokio::test]
    async fn create_without_optional_fields_defaults_status() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        svc.create(
            ctx(1, 9),
            CreateUserRequest {
                data: Some(User {
                    username: Some("carol".into()),
                    ..Default::default()
                }),
                password: None,
            },
        )
        .await
        .expect("omitted optional fields must not panic");
        let row = users::Entity::find()
            .filter(users::Column::Username.eq("carol"))
            .one(&state.db)
            .await
            .unwrap()
            .expect("user row");
        assert_eq!(row.status.as_deref(), Some("NORMAL"), "default status");
    }

    /// The role-binding ownership gate (C1): role_ids referencing foreign-
    /// tenant (platform-side) roles → BAD_REQUEST, with the single-transaction
    /// rollback leaving no half-created user row — the original blindly
    /// inserted any role_id, resolve_authority looked bindings up by UserId
    /// only, and the next login granted by platform roles (cross-tenant
    #[tokio::test]
    async fn create_rejects_foreign_tenant_roles() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let platform_role = crate::admin::data::sys_roles::ActiveModel {
            tenant_id: Set(Some(0)),
            name: Set("平台管理员".into()),
            code: Set("platform:admin".into()),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();

        let err = svc
            .create(
                ctx(1, 9),
                CreateUserRequest {
                    data: Some(User {
                        username: Some("mallory".into()),
                        role_ids: vec![platform_role.id],
                        ..Default::default()
                    }),
                    password: None,
                },
            )
            .await
            .expect_err("foreign tenant role must be rejected");
        assert_eq!(err.reason, "BAD_REQUEST", "ownership gate fires");
        let row = users::Entity::find()
            .filter(users::Column::Username.eq("mallory"))
            .one(&state.db)
            .await
            .unwrap();
        assert!(
            row.is_none(),
            "transaction rolled back, no half-created row"
        );
    }

    /// The edit_user_password ownership gate (C2): cross-tenant targets answer
    /// FORBIDDEN, same-tenant passes, platform admins span everything — the
    /// original had no checks; any logged-in user could reset any user_id's
    /// password and revoke all their sessions.
    #[tokio::test]
    async fn edit_user_password_is_tenant_gated() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let platform_user = users::ActiveModel {
            tenant_id: Set(Some(0)),
            username: Set("root".into()),
            status: Set(Some("NORMAL".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        plant_credential(db, 0, platform_user.id, "root").await;
        let target = plant(db, "bob").await;
        plant_credential(db, 1, target.id, "bob").await;

        // Cross-tenant: a tenant-1 operator changing a platform user → FORBIDDEN.
        let err = svc
            .edit_user_password(
                ctx(1, 9),
                EditUserPasswordRequest {
                    user_id: platform_user.id,
                    new_password: "Str0ngPass!".into(),
                },
            )
            .await
            .expect_err("cross-tenant password edit must be rejected");
        assert_eq!(err.reason, "FORBIDDEN");

        // Same tenant: passes (in-tenant fine-grained permissions belong to the authorization engine).
        svc.edit_user_password(
            ctx(1, 9),
            EditUserPasswordRequest {
                user_id: target.id,
                new_password: "Str0ngPass!".into(),
            },
        )
        .await
        .expect("same-tenant password edit passes");

        // Platform admin: spans everything.
        let mut admin = ctx(0, 1);
        if let Some(claims) = admin.claims.as_mut() {
            claims.insert("ipa".into(), serde_json::json!(true));
        }
        svc.edit_user_password(
            admin,
            EditUserPasswordRequest {
                user_id: platform_user.id,
                new_password: "Str0ngPass!".into(),
            },
        )
        .await
        .expect("platform admin passes");
    }

    /// The get Id-path ownership gate (C3): a cross-tenant id answers
    /// not_found (blocking PII reads and enumeration), the own tenant answers
    /// normally, platform admins span everything — the original searched rows
    #[tokio::test]
    async fn get_id_path_is_tenant_scoped() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let mine = plant(db, "alice").await;
        let foreign = users::ActiveModel {
            tenant_id: Set(Some(2)),
            username: Set("eve".into()),
            status: Set(Some("NORMAL".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        let u = svc
            .get(
                ctx(1, 9),
                GetUserRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_user_request::QueryBy::Id(mine.id),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(u.username, Some("alice".into()));

        let err = svc
            .get(
                ctx(1, 9),
                GetUserRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_user_request::QueryBy::Id(
                            foreign.id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .expect_err("cross-tenant id must not resolve");
        assert_eq!(err.reason, "NOT_FOUND");

        let mut admin = ctx(0, 1);
        if let Some(claims) = admin.claims.as_mut() {
            claims.insert("ipa".into(), serde_json::json!(true));
        }
        let u = svc
            .get(
                admin,
                GetUserRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_user_request::QueryBy::Id(
                            foreign.id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(u.username, Some("eve".into()));
    }

    /// The platform seed account is hidden from tenant-side listings and its
    /// writes are locked, while the platform view keeps it (issue #23).
    #[tokio::test]
    async fn platform_seed_account_is_hidden_and_locked_for_tenants() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let seed = users::ActiveModel {
            tenant_id: Set(Some(0)),
            username: Set("admin".into()),
            status: Set(Some("NORMAL".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        plant(db, "alice").await;

        // Listing: a tenant member does not see the seed row, the platform does.
        let list = |c: RequestContext| {
            svc.list(
                c,
                PagingRequest {
                    page: Some(1),
                    page_size: Some(50),
                    ..Default::default()
                },
            )
        };
        let tenant_list = list(ctx(1, 9)).await.unwrap();
        assert!(!tenant_list
            .items
            .iter()
            .any(|u| u.username.as_deref() == Some("admin")));
        let platform_list = list(ctx(0, 1)).await.unwrap();
        assert!(platform_list
            .items
            .iter()
            .any(|u| u.username.as_deref() == Some("admin")));

        // Reads by id / username still resolve for the tenant (drawer detail).
        let by_id = |c: RequestContext| {
            svc.get(
                c,
                GetUserRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_user_request::QueryBy::Id(seed.id),
                    ),
                    ..Default::default()
                },
            )
        };
        assert_eq!(
            by_id(ctx(1, 9)).await.unwrap().username,
            Some("admin".into())
        );

        // Writes are rejected for the tenant, open for the platform.
        let del = |c: RequestContext| {
            svc.delete(
                c,
                DeleteUserRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::delete_user_request::QueryBy::Id(
                            seed.id,
                        ),
                    ),
                },
            )
        };
        assert_eq!(del(ctx(1, 9)).await.unwrap_err().reason, "FORBIDDEN");
        del(ctx(0, 1)).await.unwrap();
    }

    /// The credential row seed (edit_user_password's addressing prerequisite).
    async fn plant_credential(
        db: &sea_orm::DatabaseConnection,
        tenant_id: i64,
        user_id: i64,
        username: &str,
    ) {
        crate::admin::data::sys_user_credentials::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            user_id: Set(Some(user_id)),
            identity_type: Set(Some("USERNAME".into())),
            identifier: Set(username.into()),
            credential_type: Set(Some("PASSWORD_HASH".into())),
            credential: Set("seed".into()),
            is_primary: Set(Some(true)),
            status: Set(Some("ENABLED".into())),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
    }

    async fn plant_org(
        db: &sea_orm::DatabaseConnection,
        tenant_id: i64,
        name: &str,
    ) -> crate::admin::data::sys_org_units::Model {
        crate::admin::data::sys_org_units::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            name: Set(name.into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plant_position(
        db: &sea_orm::DatabaseConnection,
        tenant_id: i64,
        name: &str,
    ) -> crate::admin::data::sys_positions::Model {
        crate::admin::data::sys_positions::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            name: Set(name.into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn org_bindings_of(db: &sea_orm::DatabaseConnection, user_id: i64) -> Vec<i64> {
        crate::admin::data::sys_user_org_units::Entity::find()
            .filter(crate::admin::data::sys_user_org_units::Column::UserId.eq(user_id))
            .all(db)
            .await
            .unwrap()
            .iter()
            .filter_map(|r| r.org_unit_id)
            .collect()
    }

    async fn position_bindings_of(db: &sea_orm::DatabaseConnection, user_id: i64) -> Vec<i64> {
        crate::admin::data::sys_user_positions::Entity::find()
            .filter(crate::admin::data::sys_user_positions::Column::UserId.eq(user_id))
            .all(db)
            .await
            .unwrap()
            .iter()
            .filter_map(|r| r.position_id)
            .collect()
    }

    /// create: the payload's orgUnitIds/positionIds land in the binding tables
    /// (previously this whole relation class was silently dropped — the
    #[tokio::test]
    async fn create_persists_org_and_position_bindings() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let org_a = plant_org(db, 1, "总部").await;
        let org_b = plant_org(db, 1, "研发部").await;
        let position = plant_position(db, 1, "工程师").await;

        svc.create(
            ctx(1, 9),
            CreateUserRequest {
                data: Some(User {
                    username: Some("alice".into()),
                    org_unit_ids: vec![org_a.id],
                    org_unit_id: Some(org_b.id),
                    position_ids: vec![position.id],
                    ..Default::default()
                }),
                password: None,
            },
        )
        .await
        .unwrap();

        let user = users::Entity::find()
            .filter(users::Column::Username.eq("alice"))
            .one(db)
            .await
            .unwrap()
            .unwrap();
        let mut orgs = org_bindings_of(db, user.id).await;
        orgs.sort();
        assert_eq!(orgs, vec![org_a.id, org_b.id], "singular merged into set");
        assert_eq!(position_bindings_of(db, user.id).await, vec![position.id]);
    }

    /// get: the binding id sets and name faces (orgUnitNames/positionNames/
    /// roleIds/roles/roleNames) backfill with the response — previously the
    #[tokio::test]
    async fn get_backfills_binding_ids_and_names() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let org = plant_org(db, 1, "财务部").await;
        let position = plant_position(db, 1, "主管").await;
        let role = crate::admin::data::sys_roles::ActiveModel {
            tenant_id: Set(Some(1)),
            name: Set("会计角色".into()),
            code: Set("tenant:accountant".into()),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        svc.create(
            ctx(1, 9),
            CreateUserRequest {
                data: Some(User {
                    username: Some("carol".into()),
                    org_unit_ids: vec![org.id],
                    position_ids: vec![position.id],
                    role_ids: vec![role.id],
                    ..Default::default()
                }),
                password: None,
            },
        )
        .await
        .unwrap();
        let user = users::Entity::find()
            .filter(users::Column::Username.eq("carol"))
            .one(db)
            .await
            .unwrap()
            .unwrap();

        let u = svc
            .get(
                ctx(1, 9),
                GetUserRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_user_request::QueryBy::Id(user.id),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(u.org_unit_ids, vec![org.id]);
        assert_eq!(u.org_unit_names, vec!["财务部".to_string()]);
        assert_eq!(u.position_ids, vec![position.id]);
        assert_eq!(u.position_names, vec!["主管".to_string()]);
        assert_eq!(u.role_ids, vec![role.id]);
        assert_eq!(u.roles, vec!["tenant:accountant".to_string()]);
        assert_eq!(u.role_names, vec!["会计角色".to_string()]);
    }

    /// A narrow-mask partial update: a payload carrying empty orgUnitIds must
    /// not wipe existing bindings (the relation rebuild collects only when
    #[tokio::test]
    async fn narrow_mask_update_keeps_existing_bindings() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let org = plant_org(db, 1, "运营部").await;
        svc.create(
            ctx(1, 9),
            CreateUserRequest {
                data: Some(User {
                    username: Some("dave".into()),
                    org_unit_ids: vec![org.id],
                    ..Default::default()
                }),
                password: None,
            },
        )
        .await
        .unwrap();
        let user = users::Entity::find()
            .filter(users::Column::Username.eq("dave"))
            .one(db)
            .await
            .unwrap()
            .unwrap();

        svc.update(
            ctx(1, 9),
            update_req(
                user.id,
                User {
                    nickname: Some("新昵称".into()),
                    org_unit_ids: vec![], // the edit drawer's full-form shape: stale/empty values ride the payload
                    ..Default::default()
                },
                &["nickname"],
            ),
        )
        .await
        .unwrap();
        assert_eq!(
            org_bindings_of(db, user.id).await,
            vec![org.id],
            "narrow mask must not clobber bindings"
        );
    }

    /// org_unit_ids selected by the mask: a non-empty list = replace the whole
    /// set; an empty list = untouched this time (the reference
    #[tokio::test]
    async fn masked_org_update_replaces_or_keeps_set() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let org_a = plant_org(db, 1, "A").await;
        let org_b = plant_org(db, 1, "B").await;
        svc.create(
            ctx(1, 9),
            CreateUserRequest {
                data: Some(User {
                    username: Some("erin".into()),
                    org_unit_ids: vec![org_a.id],
                    ..Default::default()
                }),
                password: None,
            },
        )
        .await
        .unwrap();
        let user = users::Entity::find()
            .filter(users::Column::Username.eq("erin"))
            .one(db)
            .await
            .unwrap()
            .unwrap();

        // Non-empty replaces.
        svc.update(
            ctx(1, 9),
            update_req(
                user.id,
                User {
                    org_unit_ids: vec![org_b.id],
                    ..Default::default()
                },
                &["org_unit_ids"],
            ),
        )
        .await
        .unwrap();
        assert_eq!(org_bindings_of(db, user.id).await, vec![org_b.id]);

        // An empty list = untouched (no clearing).
        svc.update(
            ctx(1, 9),
            update_req(
                user.id,
                User {
                    org_unit_ids: vec![],
                    ..Default::default()
                },
                &["org_unit_ids"],
            ),
        )
        .await
        .unwrap();
        assert_eq!(org_bindings_of(db, user.id).await, vec![org_b.id]);
    }

    /// delete: credentials + role/org/position bindings + the user row clear
    /// together (the reference removeUserRelations' three-face cleanup).
    #[tokio::test]
    async fn delete_cleans_all_relation_rows() {
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let org = plant_org(db, 1, "临时部").await;
        let position = plant_position(db, 1, "临时岗").await;
        svc.create(
            ctx(1, 9),
            CreateUserRequest {
                data: Some(User {
                    username: Some("frank".into()),
                    org_unit_ids: vec![org.id],
                    position_ids: vec![position.id],
                    ..Default::default()
                }),
                password: None,
            },
        )
        .await
        .unwrap();
        let user = users::Entity::find()
            .filter(users::Column::Username.eq("frank"))
            .one(db)
            .await
            .unwrap()
            .unwrap();

        svc.delete(
            ctx(1, 9),
            DeleteUserRequest {
                query_by: Some(
                    crate::proto::identity::service::v1::delete_user_request::QueryBy::Id(user.id),
                ),
            },
        )
        .await
        .unwrap();
        assert!(
            org_bindings_of(db, user.id).await.is_empty(),
            "org bindings wiped with the user"
        );
        assert!(
            position_bindings_of(db, user.id).await.is_empty(),
            "position bindings wiped with the user"
        );
    }

    /// The paged query's relation-key filter: org_unit_id hits users bound to
    /// that org; the key strips from the generic filter pipeline (previously
    #[tokio::test]
    async fn list_filters_users_by_org_unit_query_key() {
        use crate::proto::pagination::paging_request::FilteringType;
        let state = test_state().await;
        let svc = UserService {
            state: state.clone(),
        };
        let db = &state.db;
        let org = plant_org(db, 1, "命中部").await;
        plant(db, "gina").await;
        svc.create(
            ctx(1, 9),
            CreateUserRequest {
                data: Some(User {
                    username: Some("hunter".into()),
                    org_unit_ids: vec![org.id],
                    ..Default::default()
                }),
                password: None,
            },
        )
        .await
        .unwrap();

        let req = PagingRequest {
            filtering_type: Some(FilteringType::Query(r#"{"org_unit_id":"1"}"#.into())),
            ..Default::default()
        };
        let resp = svc.list(ctx(1, 9), req).await.unwrap();
        let names: Vec<String> = resp
            .items
            .iter()
            .filter_map(|u| u.username.clone())
            .collect();
        assert_eq!(names, vec!["hunter".to_string()]);
        assert_eq!(resp.total, 1);
    }
}
