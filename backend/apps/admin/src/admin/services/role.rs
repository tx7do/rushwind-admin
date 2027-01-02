//! RoleService — service layer:
//! role CRUD with permission / org-unit / field-permission bindings; the
//! template (tenant:manager) role is copied when a tenant is provisioned
//! (TenantService.WithAdmin).

use std::sync::Arc;

use sea_orm::sea_query::Condition;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::data::repos::RoleRepo;
use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, status_error, tenant_of, AppState, StatusError,
};
use crate::proto::pagination::PagingRequest;
use crate::proto::permission::service::v1::{
    CreateRoleRequest, DeleteRoleRequest, GetRoleRequest, ListRoleResponse, Role,
    RoleFieldPermission, UpdateRoleRequest,
};
use pbjson_types::Empty;

fn scope_to_str(v: i32) -> String {
    mapping::role_scope_str(v).unwrap_or("ALL").into()
}

/// Unknown rows read as the zero variant.
fn scope_to_proto(s: &str) -> i32 {
    mapping::role_scope_of(s).unwrap_or(0)
}

/// Unknown rows read as the zero variant (the enum has no CUSTOM arm).
fn type_to_proto(s: &str) -> i32 {
    mapping::role_type_of(s).unwrap_or(0)
}

async fn role_proto(state: &AppState, r: crate::admin::data::sys_roles::Model) -> Role {
    let perm_ids: Vec<i64> = crate::admin::data::sys_role_permissions::Entity::find()
        .filter(crate::admin::data::sys_role_permissions::Column::RoleId.eq(r.id))
        .all(&state.db)
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|row| row.permission_id)
        .collect();
    let org_units: Vec<i64> = crate::admin::data::sys_role_org_units::Entity::find()
        .filter(crate::admin::data::sys_role_org_units::Column::RoleId.eq(r.id))
        .all(&state.db)
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|row| row.org_unit_id)
        .collect();
    // The proto groups hidden fields per resource; the rows are flat.
    let mut field_permissions: Vec<RoleFieldPermission> = Vec::new();
    for row in crate::admin::data::sys_role_field_permissions::Entity::find()
        .filter(crate::admin::data::sys_role_field_permissions::Column::RoleId.eq(r.id))
        .all(&state.db)
        .await
        .unwrap_or_default()
    {
        let (Some(resource), Some(field)) = (row.resource, row.field_name) else {
            continue;
        };
        match field_permissions
            .iter_mut()
            .find(|fp| fp.resource == resource)
        {
            Some(fp) => fp.hidden_fields.push(field),
            None => field_permissions.push(RoleFieldPermission {
                resource,
                hidden_fields: vec![field],
            }),
        }
    }
    // The parent-role name backfill (the response readability face; the inheritance constraint lives on the write side).
    let parent_name = match r.parent_id {
        Some(pid) => crate::admin::data::sys_roles::Entity::find_by_id(pid)
            .one(&state.db)
            .await
            .ok()
            .flatten()
            .map(|p| p.name),
        None => None,
    };
    // The tenant-name backfill (the reference enrichRelations TenantName face; best-effort).
    let tenant_name = match r.tenant_id {
        Some(tid) if tid > 0 => crate::admin::data::sys_tenants::Entity::find_by_id(tid)
            .one(&state.db)
            .await
            .ok()
            .flatten()
            .map(|t| t.name),
        _ => None,
    };
    Role {
        id: Some(r.id),
        name: Some(r.name),
        code: Some(r.code),
        parent_id: r.parent_id,
        parent_name,
        home_path: r.home_path.clone(),
        sort_order: r.sort_order,
        status: r
            .status
            .as_deref()
            .map(crate::admin::state::status_to_proto),
        description: r.description,
        is_protected: r.is_protected,
        r#type: r.type_column.as_deref().map(type_to_proto),
        data_scope: r.data_scope.as_deref().map(scope_to_proto),
        permissions: perm_ids.to_vec(),
        org_units: org_units.to_vec(),
        field_permissions,
        tenant_id: r.tenant_id,
        tenant_name,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct RoleService {
    pub state: Arc<AppState>,
}

impl RoleService {
    /// Field writes go through the update_mask whitelist gate (field-level
    /// update semantics; no mask = the legacy full-commit): name/code are
    /// NOT NULL columns on the req form (None never writes, no clear
    /// semantics); selected + None payload = explicit clear of the nullable
    /// columns; an unmasked None leaves the column alone. create rides
    fn apply_fields(
        a: &mut crate::data::sys_roles::ActiveModel,
        data: &Role,
        mask: &crate::fieldmask::FieldMask,
    ) {
        crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
        crate::set_masked!(req mask, a, code, data.code, |v: &String| v.clone());
        crate::set_masked!(opt mask, a, parent_id, data.parent_id, |v: &i64| Some(
            *v
        ));
        // home_path (the default landing route, issue #12) landed after the
        // branches forked — the mask form fills in: an empty string clears the
        crate::set_masked!(opt mask, a, home_path, data.home_path, |v: &String| {
            if v.is_empty() { None } else { Some(v.clone()) }
        });
        crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, is_protected, data.is_protected, |v: &bool| Some(
            *v
        ));
        crate::set_masked!(opt mask, a, status, data.status, |v: &i32| Some(if *v == 0 {
            "OFF".into()
        } else {
            "ON".into()
        }));
        crate::set_masked!(opt mask, a, sort_order, data.sort_order, |v: &u32| Some(
            *v
        ));
        crate::set_masked!(opt mask, a, data_scope, data.data_scope, |v: &i32| Some(
            scope_to_str(*v)
        ));
    }

    fn type_to_str(v: i32) -> String {
        mapping::role_type_str(v).unwrap_or("TENANT").into()
    }

    /// Reserved role codes (the reference IsReservedRoleCode doctrine): the
    /// platform: / template: namespaces and the built-in tenant:manager carry
    /// identity semantics by code value in the login chain and the authz
    /// engine (the token's admin flags match codes exactly, template
    /// instantiation queries by code, authz policies take codes as subjects);
    /// user-created roles must never occupy them — otherwise a self-made
    /// platform:admin plus a login yields the platform-admin flag
    /// (privilege escalation). The legitimate reserved-code roles can only
    fn is_reserved_role_code(code: &str) -> bool {
        code == "tenant:manager" || code.starts_with("platform:") || code.starts_with("template:")
    }

    /// The Update-side gate (issues #21/#22): the blacklist holds for
    /// user-created roles, but a reserved-code row editing ITSELF keeps its
    /// own code — the edit form resubmits the stored code unchanged, so
    /// the identity seeds (platform:admin / template:tenant:manager /
    /// tenant:manager) became unsaveable. A reserved row switching to
    /// another reserved code is still rejected: the stored code lives in
    /// the login chain and the authz engine.
    fn reserved_code_rejected(stored_code: &str, incoming_code: &str) -> bool {
        Self::is_reserved_role_code(incoming_code) && incoming_code != stored_code
    }

    /// The parent role's bound permission set (the inheritance constraint's capacity face).
    async fn parent_perm_ids(&self, parent_id: i64) -> Result<Vec<i64>, StatusError> {
        Ok(crate::admin::data::sys_role_permissions::Entity::find()
            .filter(crate::admin::data::sys_role_permissions::Column::RoleId.eq(parent_id))
            .all(&self.state.db)
            .await
            .map_err(db_err)?
            .iter()
            .filter_map(|row| row.permission_id)
            .collect())
    }

    /// The parent-child binding validation (the permission-inheritance core
    /// constraint, edit-time validation semantics). parent_id of 0/None
    /// means a root role and passes directly. Checks:
    ///   1. the parent exists;
    ///   2. the parent and this role share a tenant;
    ///   3. wantPerms ⊆ the parent's bound permission set.
    ///   2. the parent and this role share a tenant;
    ///   3. wantPerms ⊆ the parent's bound permission set.
    async fn validate_parent_binding(
        &self,
        parent_id: i64,
        tenant_id: i64,
        want_perms: &[i64],
    ) -> Result<(), StatusError> {
        if parent_id == 0 {
            return Ok(());
        }
        let parent = crate::admin::data::sys_roles::Entity::find_by_id(parent_id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| status_error("BAD_REQUEST", "parent role not found"))?;
        if parent.tenant_id.unwrap_or(0) != tenant_id {
            return Err(status_error(
                "FORBIDDEN",
                "parent role must belong to the same tenant",
            ));
        }
        if want_perms.is_empty() {
            return Ok(());
        }
        let cap_set: std::collections::HashSet<i64> =
            self.parent_perm_ids(parent_id).await?.into_iter().collect();
        let exceeding = want_perms
            .iter()
            .filter(|p| !cap_set.contains(&{ **p }))
            .count();
        if exceeding > 0 {
            return Err(status_error(
                "FORBIDDEN",
                format!(
                    "{exceeding} permission(s) exceed the parent role's granted permission set"
                ),
            ));
        }
        Ok(())
    }

    /// Walks candidate parents upward to detect a hierarchy cycle (Update
    /// changing the parent): reaching self from the candidate parent means a
    /// cycle — reject. The upward depth has a ceiling against dirty-data
    /// spin. A broken upward chain (missing parent) does not error here;
    async fn ensure_no_role_cycle(&self, role_id: i64, parent_id: i64) -> Result<(), StatusError> {
        const MAX_DEPTH: u32 = 32;
        let mut current = parent_id;
        for _ in 0..MAX_DEPTH {
            if current == 0 {
                return Ok(());
            }
            if current == role_id {
                return Err(status_error(
                    "FORBIDDEN",
                    "circular role hierarchy detected",
                ));
            }
            let parent = crate::admin::data::sys_roles::Entity::find_by_id(current)
                .one(&self.state.db)
                .await
                .map_err(db_err)?;
            match parent {
                Some(p) => current = p.parent_id.unwrap_or(0),
                None => return Ok(()),
            }
        }
        Ok(())
    }

    /// This role's currently bound permission set (the Update-side effective perms' stored values).
    async fn own_perm_ids(&self, role_id: i64) -> Result<Vec<i64>, StatusError> {
        Ok(crate::admin::data::sys_role_permissions::Entity::find()
            .filter(crate::admin::data::sys_role_permissions::Column::RoleId.eq(role_id))
            .all(&self.state.db)
            .await
            .map_err(db_err)?
            .iter()
            .filter_map(|row| row.permission_id)
            .collect())
    }

    /// Tenant operators cannot grant what they do not hold: the requested
    /// permission set must ⊆ the union of the operator's own role bindings.
    /// Root roles (parent_id = 0) bypass the parent-binding check, so this
    /// closes the enumeration gap; platform context is exempt.
    async fn validate_tenant_operator_permissions(
        &self,
        payload: &crate::admin::token::UserTokenPayload,
        want: &[i64],
    ) -> Result<(), StatusError> {
        if payload.tenant_id <= 0 || want.is_empty() {
            return Ok(());
        }
        let role_ids: Vec<i64> = crate::admin::data::sys_roles::Entity::find()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_roles::Column::TenantId.eq(payload.tenant_id))
                    .add(crate::admin::data::sys_roles::Column::Code.is_in(payload.roles.clone())),
            )
            .all(&self.state.db)
            .await
            .map_err(db_err)?
            .iter()
            .map(|r| r.id)
            .collect();
        let allowed: std::collections::HashSet<i64> = if role_ids.is_empty() {
            Default::default()
        } else {
            crate::admin::data::sys_role_permissions::Entity::find()
                .filter(crate::admin::data::sys_role_permissions::Column::RoleId.is_in(role_ids))
                .all(&self.state.db)
                .await
                .map_err(db_err)?
                .iter()
                .filter_map(|row| row.permission_id)
                .collect()
        };
        let exceeding = want.iter().filter(|id| !allowed.contains(id)).count();
        if exceeding > 0 {
            return Err(status_error(
                "FORBIDDEN",
                format!("{exceeding} permission(s) exceed the operator's granted permission set"),
            ));
        }
        Ok(())
    }

    /// Sync the role's permission/org-unit/field-permission bindings.
    async fn sync_bindings(
        &self,
        tenant_id: i64,
        role_id: i64,
        data: &Role,
    ) -> Result<(), StatusError> {
        self.sync_permissions(tenant_id, role_id, &data.permissions)
            .await?;
        self.sync_org_units(tenant_id, role_id, &data.org_units)
            .await?;
        self.sync_field_permissions(tenant_id, role_id, &data.field_permissions)
            .await?;
        Ok(())
    }

    /// The update-path relation sync (the reference Update relation-storage
    /// semantics): a non-empty payload array replaces the stored rows, an
    /// empty array skips (keeping the original). prost's repeated fields
    /// cannot distinguish "unset" from "explicitly empty", so an explicit
    /// clear is not expressible on this contract face — the same trade-off
    /// as update()'s effective_perms. Binding tables are sub-resource
    /// writes and stand outside the update_mask whitelist gate (the gate
    async fn sync_bindings_update(
        &self,
        tenant_id: i64,
        role_id: i64,
        data: &Role,
    ) -> Result<(), StatusError> {
        if !data.permissions.is_empty() {
            self.sync_permissions(tenant_id, role_id, &data.permissions)
                .await?;
        }
        if !data.org_units.is_empty() {
            self.sync_org_units(tenant_id, role_id, &data.org_units)
                .await?;
        }
        if !data.field_permissions.is_empty() {
            self.sync_field_permissions(tenant_id, role_id, &data.field_permissions)
                .await?;
        }
        Ok(())
    }

    async fn sync_permissions(
        &self,
        tenant_id: i64,
        role_id: i64,
        permissions: &[i64],
    ) -> Result<(), StatusError> {
        crate::admin::data::sys_role_permissions::Entity::delete_many()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_role_permissions::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::sys_role_permissions::Column::RoleId.eq(role_id)),
            )
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        for perm in permissions {
            crate::admin::data::sys_role_permissions::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                role_id: Set(Some(role_id)),
                permission_id: Set(Some(*perm)),
                effect: Set(Some("ALLOW".into())),
                status: Set(Some("ON".into())),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(&self.state.db)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    async fn sync_org_units(
        &self,
        tenant_id: i64,
        role_id: i64,
        units: &[i64],
    ) -> Result<(), StatusError> {
        crate::admin::data::sys_role_org_units::Entity::delete_many()
            .filter(crate::admin::data::sys_role_org_units::Column::RoleId.eq(role_id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        for unit in units {
            crate::admin::data::sys_role_org_units::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                role_id: Set(Some(role_id)),
                org_unit_id: Set(Some(*unit)),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(&self.state.db)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    async fn sync_field_permissions(
        &self,
        tenant_id: i64,
        role_id: i64,
        fps: &[crate::proto::permission::service::v1::RoleFieldPermission],
    ) -> Result<(), StatusError> {
        crate::admin::data::sys_role_field_permissions::Entity::delete_many()
            .filter(crate::admin::data::sys_role_field_permissions::Column::RoleId.eq(role_id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        for fp in fps {
            for field in &fp.hidden_fields {
                crate::admin::data::sys_role_field_permissions::ActiveModel {
                    tenant_id: Set(Some(tenant_id)),
                    role_id: Set(Some(role_id)),
                    resource: Set(Some(fp.resource.clone())),
                    field_name: Set(Some(field.clone())),
                    created_at: Set(Some(crate::admin::data::now())),
                    updated_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                }
                .insert(&self.state.db)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::RoleServiceHandlers for RoleService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListRoleResponse, StatusError> {
        // Listing rides the repo: tenancy predicates live in the data layer.
        let repo = RoleRepo::new(&self.state.db, crate::data::from_ctx(&ctx));
        let (rows, total) = repo.paged_list(&req).await?;
        let mut items = Vec::with_capacity(rows.len());
        for r in rows {
            items.push(role_proto(&self.state, r).await);
        }
        Ok(ListRoleResponse {
            items,
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetRoleRequest,
    ) -> Result<Role, StatusError> {
        let tid = tenant_of(&ctx);
        let row = match req.query_by {
            Some(crate::proto::permission::service::v1::get_role_request::QueryBy::Id(id)) => {
                let viewer = crate::data::from_ctx(&ctx);
                crate::privacy::find_by_id_scoped::<crate::admin::data::sys_roles::Entity>(
                    &viewer, id,
                )?
                .one(&self.state.db)
                .await
                .map_err(db_err)?
            }
            Some(crate::proto::permission::service::v1::get_role_request::QueryBy::Code(code)) => {
                crate::admin::data::sys_roles::Entity::find()
                    .filter(
                        Condition::all()
                            .add(crate::admin::data::sys_roles::Column::TenantId.eq(tid))
                            .add(crate::admin::data::sys_roles::Column::Code.eq(code)),
                    )
                    .one(&self.state.db)
                    .await
                    .map_err(db_err)?
            }
            Some(crate::proto::permission::service::v1::get_role_request::QueryBy::Name(name)) => {
                crate::admin::data::sys_roles::Entity::find()
                    .filter(
                        Condition::all()
                            .add(crate::admin::data::sys_roles::Column::TenantId.eq(tid))
                            .add(crate::admin::data::sys_roles::Column::Name.eq(name)),
                    )
                    .one(&self.state.db)
                    .await
                    .map_err(db_err)?
            }
            None => None,
        }
        .ok_or_else(|| not_found("role"))?;
        Ok(role_proto(&self.state, row).await)
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateRoleRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = crate::admin::state::require_data(req.data)?;
        // Reserved-role-code validation: built-in identity codes carry
        // identity semantics by code value in the login chain and the authz
        if Self::is_reserved_role_code(&data.code.clone().unwrap_or_default()) {
            return Err(status_error("BAD_REQUEST", "role code is reserved"));
        }
        // The parent-role binding validation (permission inheritance): the
        // child's permission set must ⊆ the parent's bound set, and the
        // parent shares this role's tenant. The owning tenant derives from
        // the operator context (the same doctrine as the tenant_id stored
        self.validate_parent_binding(
            data.parent_id.unwrap_or(0),
            payload.tenant_id,
            &data.permissions,
        )
        .await?;
        self.validate_tenant_operator_permissions(&payload, &data.permissions)
            .await?;
        let mut a = crate::admin::data::sys_roles::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            name: Set(data.name.clone().unwrap_or_default()),
            code: Set(data.code.clone().unwrap_or_default()),
            type_column: Set(Some(Self::type_to_str(data.r#type.unwrap_or(3)))),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        Self::apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked());
        crate::ensure_default!(a, status, "ON".to_string());
        let inserted = a.insert(&self.state.db).await.map_err(db_err)?;
        self.sync_bindings(payload.tenant_id, inserted.id as i64, &data)
            .await?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateRoleRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let row = crate::admin::data::sys_roles::Entity::find_by_id(req.id)
            .filter(crate::admin::data::sys_roles::Column::TenantId.eq(payload.tenant_id))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("role"))?;
        let row_parent_id = row.parent_id.unwrap_or(0);
        let stored_code = row.code.clone();
        let mut a: crate::admin::data::sys_roles::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // Reserved-role-code validation (the Create doctrine): a protected
            // role's code is caught by the blacklist semantics before
            // apply_fields — a normal role's code may change, but the path
            if data
                .code
                .as_deref()
                .is_some_and(|code| Self::reserved_code_rejected(&stored_code, code))
            {
                return Err(status_error("BAD_REQUEST", "role code is reserved"));
            }
            // The parent-role binding validation (permission inheritance,
            // edit-time semantics): the effective parent and permission set of
            // this request each take "payload if declared, stored value
            // otherwise" (changing permissions without the parent, or the
            let effective_parent = data.parent_id.unwrap_or(row_parent_id);
            let effective_perms = if data.permissions.is_empty() {
                self.own_perm_ids(req.id).await?
            } else {
                data.permissions.clone()
            };
            self.validate_parent_binding(effective_parent, payload.tenant_id, &effective_perms)
                .await?;
            // The mask decides whether the permission set is being touched
            // (no mask = the legacy full-commit, which may carry it); an
            // empty payload validates as the no-op it is.
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            if mask.unrestricted() || mask.touches("permissions") {
                self.validate_tenant_operator_permissions(&payload, &data.permissions)
                    .await?;
            }
            if effective_parent != row_parent_id {
                self.ensure_no_role_cycle(req.id, effective_parent).await?;
            }
            // Field writes go through the update_mask whitelist gate (field-level
            // update semantics; no mask = the legacy full-commit); the
            // reserved-code / parent-binding / cycle checks stay in place ahead
            // of the gate, and the binding rebuild below is a sub-resource
            Self::apply_fields(&mut a, data, &mask);
            crate::stamp_update!(a, payload.user_id);
            a.update(&self.state.db).await.map_err(db_err)?;
            self.sync_bindings_update(payload.tenant_id, req.id, data)
                .await?;
        }
        // The reference Edit's ResetPolicies sits outside the update_mask
        // branch: even a scalar-only change (no binding rebuild) reloads —
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteRoleRequest,
    ) -> Result<Empty, StatusError> {
        let tid = tenant_of(&ctx);
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::delete_role_request::QueryBy
        );
        let row = crate::admin::data::sys_roles::Entity::find_by_id(id)
            .filter(crate::admin::data::sys_roles::Column::TenantId.eq(tid))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("role"))?;
        if row.is_protected == Some(true) {
            return Err(status_error(
                "FORBIDDEN",
                "protected role cannot be deleted",
            ));
        }
        crate::admin::data::sys_role_permissions::Entity::delete_many()
            .filter(crate::admin::data::sys_role_permissions::Column::RoleId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_role_org_units::Entity::delete_many()
            .filter(crate::admin::data::sys_role_org_units::Column::RoleId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_role_field_permissions::Entity::delete_many()
            .filter(crate::admin::data::sys_role_field_permissions::Column::RoleId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_roles::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_role_codes_rejected_namespace_wide() {
        // Built-in identity codes and both namespaces fully reserved (impersonating a built-in identity is escalation)
        for reserved in [
            "platform:admin",
            "platform:auditor",
            "template:tenant:manager",
            "template:foo",
            "tenant:manager",
        ] {
            assert!(RoleService::is_reserved_role_code(reserved), "{reserved}");
        }
        // Normal tenant codes pass (the tenant: prefix itself is not reserved; only the built-in manager code is)
        for normal in ["tenant:ops", "tenant:viewer", "ops", "custom:role", ""] {
            assert!(!RoleService::is_reserved_role_code(normal), "{normal}");
        }
    }

    #[test]
    fn update_gate_lets_a_reserved_row_keep_its_own_code() {
        // Issues #21/#22: the edit form resubmits the stored code — self-keep passes
        for own in [
            "platform:admin",
            "template:tenant:manager",
            "tenant:manager",
        ] {
            assert!(
                !RoleService::reserved_code_rejected(own, own),
                "{own} must stay editable"
            );
        }
        // Switching a reserved row onto ANOTHER reserved code is still rejected
        assert!(RoleService::reserved_code_rejected(
            "platform:admin",
            "template:tenant:manager"
        ));
        // A normal row still cannot squat a reserved namespace
        assert!(RoleService::reserved_code_rejected(
            "tenant:ops",
            "platform:admin"
        ));
        // A normal row's ordinary code change passes
        assert!(!RoleService::reserved_code_rejected(
            "tenant:ops",
            "tenant:viewer"
        ));
    }

    #[test]
    fn scope_round_trip_with_default_all() {
        // All explicit values both ways (the number is the proto DataScope); unknown lands ALL/0 on both sides
        for (i, name) in [
            (1, "ALL"),
            (2, "SELF"),
            (3, "UNIT_ONLY"),
            (4, "UNIT_AND_CHILD"),
            (5, "SELECTED_UNITS"),
        ] {
            assert_eq!(scope_to_str(i), name);
            assert_eq!(scope_to_proto(name), i);
        }
        // Unknown → ALL; an unknown db string → 0
        assert_eq!(scope_to_str(99), "ALL");
        assert_eq!(scope_to_proto("GARBAGE"), 0);
    }

    #[test]
    fn type_mapping_defaults_to_tenant_on_unknown_rows() {
        // The number is the proto Role.Type; an unknown db string reads UNSPECIFIED(0)
        assert_eq!(type_to_proto("SYSTEM"), 0);
        assert_eq!(type_to_proto("TEMPLATE"), 1);
        assert_eq!(type_to_proto("TENANT"), 2);
        assert_eq!(type_to_proto("GARBAGE"), 0);
        // Reverse: 0/1/2 explicit, everything else lands TENANT
        assert_eq!(super::RoleService::type_to_str(0), "SYSTEM");
        assert_eq!(RoleService::type_to_str(1), "TEMPLATE");
        assert_eq!(RoleService::type_to_str(2), "TENANT");
        assert_eq!(RoleService::type_to_str(99), "TENANT");
    }
}

#[cfg(test)]
mod update_mask_tests {
    use super::*;
    use crate::data::sys_roles as roles;
    use crate::proto::gen::services::RoleServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::EntityTrait;

    async fn plant(db: &sea_orm::DatabaseConnection, name: &str, code: &str) -> roles::Model {
        roles::ActiveModel {
            tenant_id: Set(Some(0)),
            name: Set(name.into()),
            code: Set(code.into()),
            type_column: Set(Some("TENANT".into())),
            description: Set(Some("原始描述".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> roles::Model {
        roles::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: Role, paths: &[&str]) -> UpdateRoleRequest {
        UpdateRoleRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only name selected, a payload carrying code and description must not
    /// move — NOT NULL columns stand under the gate too.
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = RoleService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db, "运营", "ops").await;

        svc.update(
            me,
            update_req(
                row.id,
                Role {
                    name: Some("运营新名".into()),
                    code: Some("ops:evil".into()),
                    description: Some("不该落的描述".into()),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name, "运营新名", "masked field lands");
        assert_eq!(fresh.code, "ops", "unmasked code is not writable");
        assert_eq!(
            fresh.description.as_deref(),
            Some("原始描述"),
            "unmasked description is not writable"
        );
    }

    /// Selected + None payload = explicit clear of the nullable columns;
    /// without a mask None still means "leave it" (full-commit semantics
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = RoleService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "运营", "ops").await;

        // No mask: None leaves the column alone (only name changes; description untouched).
        svc.update(
            ctx(0, 1),
            UpdateRoleRequest {
                id: row.id,
                data: Some(Role {
                    name: Some("运营新名".into()),
                    ..Default::default()
                }),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.description.as_deref(),
            Some("原始描述"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(
            ctx(0, 1),
            update_req(row.id, Role::default(), &["description"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.description.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(fresh.name, "运营新名", "req column untouched by None");
    }

    /// The tenant-name backfill (the reference enrichRelations TenantName face) — previously hard-coded None.
    #[tokio::test]
    async fn get_backfills_tenant_name() {
        use crate::proto::gen::services::RoleServiceHandlers as _;
        use crate::testsupport::{ctx, test_state};
        let state = test_state().await;
        let svc = RoleService {
            state: state.clone(),
        };
        let db = &state.db;
        let tenant = crate::admin::data::sys_tenants::ActiveModel {
            name: Set("租户甲".into()),
            code: Set("tenant-a".into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        let role = crate::admin::data::sys_roles::ActiveModel {
            tenant_id: Set(Some(tenant.id)),
            name: Set("角色甲".into()),
            code: Set("tenant:role-a".into()),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        let r = svc
            .get(
                ctx(tenant.id, 9),
                crate::proto::permission::service::v1::GetRoleRequest {
                    query_by: Some(
                        crate::proto::permission::service::v1::get_role_request::QueryBy::Id(
                            role.id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(r.tenant_name.as_deref(), Some("租户甲"));
    }
}
