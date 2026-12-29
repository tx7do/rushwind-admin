//! Plan / PlanModule / PlanQuota services — //! module, module and service:
//! subscription-plan CRUD with their module-whitelist and quota children.

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, require_platform_admin, status_error, AppState, StatusError,
};
use crate::proto::identity::service::v1::{
    CreatePlanModuleRequest, CreatePlanQuotaRequest, CreatePlanRequest, DeletePlanModuleRequest,
    DeletePlanQuotaRequest, DeletePlanRequest, GetPlanModuleRequest, GetPlanRequest,
    ListPlanModuleResponse, ListPlanQuotaResponse, ListPlanResponse, Plan, PlanModule, PlanQuota,
    UpdatePlanModuleRequest, UpdatePlanQuotaRequest, UpdatePlanRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

/// Unknown rows read as FREE.
fn plan_version_to_str(v: i32) -> String {
    mapping::plan_version_str(v).unwrap_or("FREE").into()
}

fn plan_version_to_proto(s: &str) -> i32 {
    mapping::plan_version_of(s).unwrap_or(0)
}

/// Unknown rows read as READONLY.
fn expiry_policy_to_proto(s: &str) -> i32 {
    mapping::plan_expiry_policy_of(s).unwrap_or(0)
}

fn expiry_policy_to_str(v: i32) -> String {
    mapping::plan_expiry_policy_str(v)
        .unwrap_or("READONLY")
        .into()
}

/// Unknown rows read as USER_LIMIT.
fn quota_type_to_str(v: i32) -> String {
    mapping::plan_quota_type_str(v)
        .unwrap_or("USER_LIMIT")
        .into()
}

fn plan_proto(r: crate::admin::data::sys_plans::Model) -> Plan {
    Plan {
        id: Some(r.id),
        name: Some(r.name),
        version: r.version.as_deref().map(plan_version_to_proto),
        expiry_policy: r.expiry_policy.as_deref().map(expiry_policy_to_proto),
        data_retention_days: r.data_retention_days,
        description: r.description,
        remark: r.remark,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

fn plan_module_proto(r: crate::admin::data::sys_plan_modules::Model) -> PlanModule {
    let code = crate::admin::services::module_code::effective(
        r.module_code.as_deref(),
        r.module.as_deref(),
    );
    PlanModule {
        id: Some(r.id),
        plan_id: Some(r.plan_id),
        module: if code.is_empty() {
            None
        } else {
            crate::admin::services::module_code::enum_value(&code)
        },
        module_code: (!code.is_empty()).then_some(code),
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

fn plan_quota_proto(r: crate::admin::data::sys_plan_quotas::Model) -> PlanQuota {
    PlanQuota {
        id: Some(r.id),
        plan_id: Some(r.plan_id),
        quota_type: r
            .quota_type
            .as_deref()
            .map(|s| mapping::plan_quota_type_of(s).unwrap_or(0)),
        quota_value: r.quota_value.map(|v| v as u64),
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct PlanService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::PlanServiceHandlers for PlanService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListPlanResponse, StatusError> {
        let repo = crate::admin::data::repos::PlanRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListPlanResponse {
            items: rows.into_iter().map(plan_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetPlanRequest,
    ) -> Result<Plan, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::identity::service::v1::get_plan_request::QueryBy
        );
        let row = crate::admin::data::sys_plans::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("plan"))?;
        Ok(plan_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreatePlanRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The plan definitions are the billing/tenant-gate source data:
        // platform admin only (the reference "plan management" gate).
        require_platform_admin(&payload, "plan management")?;
        let data = crate::admin::state::require_data(req.data)?;
        crate::admin::data::sys_plans::ActiveModel {
            name: Set(data.name.unwrap_or_default()),
            version: Set(Some(plan_version_to_str(data.version.unwrap_or(0)))),
            expiry_policy: Set(Some(expiry_policy_to_str(data.expiry_policy.unwrap_or(0)))),
            data_retention_days: Set(data.data_retention_days),
            description: Set(data.description),
            remark: Set(data.remark),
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
        req: UpdatePlanRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The plan definitions are the billing/tenant-gate source data:
        // platform admin only (the reference "plan management" gate).
        require_platform_admin(&payload, "plan management")?;
        let row = crate::admin::data::sys_plans::Entity::find_by_id(req.id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("plan"))?;
        let mut a: crate::admin::data::sys_plans::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // The update_mask whitelist gate (field-level update semantics): no
            // mask = the legacy full-commit; with a mask only selected fields move.
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
            crate::set_masked!(opt mask, a, version, data.version, |v: &i32| Some(
                plan_version_to_str(*v)
            ));
            crate::set_masked!(opt mask, a, expiry_policy, data.expiry_policy, |v: &i32| Some(
                expiry_policy_to_str(*v)
            ));
            crate::set_masked!(opt mask, a, data_retention_days, data.data_retention_days, |v: &u32| Some(
                *v
            ));
            crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, remark, data.remark, |v: &String| Some(
                v.clone()
            ));
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeletePlanRequest,
    ) -> Result<Empty, StatusError> {
        // The plan definitions are the billing/tenant-gate source data:
        // platform admin only (the reference "plan management" gate).
        require_platform_admin(&operator_of(&ctx)?, "plan management")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::identity::service::v1::delete_plan_request::QueryBy
        );
        // CASCADE children.
        crate::admin::data::sys_plan_modules::Entity::delete_many()
            .filter(crate::admin::data::sys_plan_modules::Column::PlanId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_plan_quotas::Entity::delete_many()
            .filter(crate::admin::data::sys_plan_quotas::Column::PlanId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_plans::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }
}

pub struct PlanModuleService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::PlanModuleServiceHandlers for PlanModuleService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListPlanModuleResponse, StatusError> {
        let repo = crate::admin::data::repos::PlanModuleRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListPlanModuleResponse {
            items: rows.into_iter().map(plan_module_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetPlanModuleRequest,
    ) -> Result<PlanModule, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::identity::service::v1::get_plan_module_request::QueryBy
        );
        let row = crate::admin::data::sys_plan_modules::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("plan module"))?;
        Ok(plan_module_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreatePlanModuleRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The plan/quota/whitelist definitions are the billing/tenant-gate
        // source data: platform admin only (the reference "plan management"
        // gate).
        require_platform_admin(&payload, "plan management")?;
        let data = crate::admin::state::require_data(req.data)?;
        // Effective module code: an explicit module_code wins (custom business
        // module codes pass through as-is); a built-in enum is the fallback;
        // an empty result is rejected (issue #29).
        let code = crate::admin::services::module_code::requested(
            data.module_code.as_deref(),
            data.module,
        );
        if code.is_empty() {
            return Err(status_error("BAD_REQUEST", "module is required"));
        }
        let legacy = crate::admin::services::module_code::is_builtin(&code).then(|| code.clone());
        crate::admin::data::sys_plan_modules::ActiveModel {
            plan_id: Set(data.plan_id.unwrap_or(0)),
            module: Set(legacy),
            module_code: Set(Some(code)),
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
        req: UpdatePlanModuleRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The plan/quota/whitelist definitions are the billing/tenant-gate
        // source data: platform admin only (the reference "plan management"
        // gate).
        require_platform_admin(&payload, "plan management")?;
        let row = crate::admin::data::sys_plan_modules::Entity::find_by_id(req.id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("plan module"))?;
        let mut a: crate::admin::data::sys_plan_modules::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // The update_mask whitelist gate (field-level update semantics): no
            // mask = the legacy full-commit; with a mask only selected fields move.
            // The proto zero (MODULE_UNSPECIFIED) skips the write — the
            // reference's repo explicitly does not update the field on the zero
            // value, and writing it here would wipe a stored custom
            // business-module code on a drawer re-save (issue #29).
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            if mask.touches("module_code") || mask.touches("module") {
                let code = crate::admin::services::module_code::requested(
                    data.module_code.as_deref(),
                    data.module.filter(|v| *v != 0),
                );
                if !code.is_empty() {
                    a.module_code = Set(Some(code.clone()));
                    a.module =
                        Set(crate::admin::services::module_code::is_builtin(&code).then_some(code));
                }
            }
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn list_business_modules(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<crate::proto::identity::service::v1::ListBusinessModulesResponse, StatusError> {
        let rows = crate::admin::data::sys_business_modules::Entity::find()
            .order_by_asc(crate::admin::data::sys_business_modules::Column::SortOrder)
            .order_by_asc(crate::admin::data::sys_business_modules::Column::Id)
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        let items = rows
            .into_iter()
            .map(|r| crate::proto::identity::service::v1::BusinessModule {
                code: r.code,
                name: r.name,
                status: r.status,
                sort: r.sort_order.map(|v| v as i32),
            })
            .collect();
        Ok(crate::proto::identity::service::v1::ListBusinessModulesResponse { items })
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeletePlanModuleRequest,
    ) -> Result<Empty, StatusError> {
        // The plan definitions are the billing/tenant-gate source data:
        // platform admin only (the reference "plan management" gate).
        require_platform_admin(&operator_of(&ctx)?, "plan management")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::identity::service::v1::delete_plan_module_request::QueryBy
        );
        crate::admin::data::sys_plan_modules::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }
}

pub struct PlanQuotaService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::PlanQuotaServiceHandlers for PlanQuotaService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListPlanQuotaResponse, StatusError> {
        let repo = crate::admin::data::repos::PlanQuotaRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListPlanQuotaResponse {
            items: rows.into_iter().map(plan_quota_proto).collect(),
            total: total as i64,
        })
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreatePlanQuotaRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The plan/quota/whitelist definitions are the billing/tenant-gate
        // source data: platform admin only (the reference "plan management"
        // gate).
        require_platform_admin(&payload, "plan management")?;
        let data = crate::admin::state::require_data(req.data)?;
        crate::admin::data::sys_plan_quotas::ActiveModel {
            plan_id: Set(data.plan_id.unwrap_or(0)),
            quota_type: Set(Some(quota_type_to_str(data.quota_type.unwrap_or(0)))),
            quota_value: Set(data.quota_value.map(|v| v as i64)),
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
        req: UpdatePlanQuotaRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The plan/quota/whitelist definitions are the billing/tenant-gate
        // source data: platform admin only (the reference "plan management"
        // gate).
        require_platform_admin(&payload, "plan management")?;
        let row = crate::admin::data::sys_plan_quotas::Entity::find_by_id(req.id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("plan quota"))?;
        let mut a: crate::admin::data::sys_plan_quotas::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // The update_mask whitelist gate (field-level update semantics): no
            // mask = the legacy full-commit; with a mask only selected fields move.
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            crate::set_masked!(opt mask, a, quota_value, data.quota_value, |v: &u64| Some(
                *v as i64
            ));
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeletePlanQuotaRequest,
    ) -> Result<Empty, StatusError> {
        // The plan definitions are the billing/tenant-gate source data:
        // platform admin only (the reference "plan management" gate).
        require_platform_admin(&operator_of(&ctx)?, "plan management")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::identity::service::v1::delete_plan_quota_request::QueryBy
        );
        crate::admin::data::sys_plan_quotas::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{sys_plan_modules, sys_plan_quotas, sys_plans};
    use crate::proto::gen::services::{
        PlanModuleServiceHandlers as _, PlanQuotaServiceHandlers as _, PlanServiceHandlers as _,
    };
    use crate::testsupport::{ctx_admin, test_state};
    use sea_orm::EntityTrait;

    async fn plant_plan(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        remark: &str,
    ) -> sys_plans::Model {
        sys_plans::ActiveModel {
            name: Set(name.into()),
            version: Set(Some("STANDARD".into())),
            expiry_policy: Set(Some("READONLY".into())),
            data_retention_days: Set(Some(30)),
            description: Set(Some("旧描述".into())),
            remark: Set(Some(remark.into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plant_module(
        db: &sea_orm::DatabaseConnection,
        plan_id: i64,
        module: &str,
    ) -> sys_plan_modules::Model {
        sys_plan_modules::ActiveModel {
            plan_id: Set(plan_id),
            module: Set(Some(module.into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plant_quota(
        db: &sea_orm::DatabaseConnection,
        plan_id: i64,
        quota_value: i64,
    ) -> sys_plan_quotas::Model {
        sys_plan_quotas::ActiveModel {
            plan_id: Set(plan_id),
            quota_type: Set(Some("USER_LIMIT".into())),
            quota_value: Set(Some(quota_value)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plan_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> sys_plans::Model {
        sys_plans::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    async fn module_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> sys_plan_modules::Model {
        sys_plan_modules::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    async fn quota_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> sys_plan_quotas::Model {
        sys_plan_quotas::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn field_mask(paths: &[&str]) -> Option<pbjson_types::FieldMask> {
        Some(pbjson_types::FieldMask {
            paths: paths.iter().map(|s| s.to_string()).collect(),
        })
    }

    /// The update_mask whitelist gate (plan): with only name selected, extra
    /// payload remark and data_retention_days must not land.
    #[tokio::test]
    async fn plan_mask_gates_unlisted_fields() {
        let state = test_state().await;
        let svc = PlanService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant_plan(db, "基础版", "旧备注").await;

        svc.update(
            me,
            UpdatePlanRequest {
                id: row.id,
                data: Some(Plan {
                    name: Some("专业版".into()),
                    remark: Some("越权备注".into()),
                    data_retention_days: Some(99),
                    ..Default::default()
                }),
                update_mask: field_mask(&["name"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();

        let fresh = plan_by_id(db, row.id).await;
        assert_eq!(fresh.name, "专业版", "masked field lands");
        assert_eq!(
            fresh.remark.as_deref(),
            Some("旧备注"),
            "unmasked remark is not writable through the gate"
        );
        assert_eq!(
            fresh.data_retention_days,
            Some(30),
            "unmasked data_retention_days is not writable through the gate"
        );
    }

    /// plan: selected + None payload = explicit clear (the nullable clear
    /// channel); a NOT NULL column (name) selected at the same time skips
    /// the clear; without a mask None still means "leave it".
    #[tokio::test]
    async fn plan_masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = PlanService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant_plan(db, "基础版", "待清备注").await;

        // No mask: None leaves the column alone (full-commit semantics never regress).
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanRequest {
                id: row.id,
                data: Some(Plan {
                    description: Some("新描述".into()),
                    ..Default::default()
                }),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = plan_by_id(db, row.id).await;
        assert_eq!(fresh.description.as_deref(), Some("新描述"));
        assert_eq!(
            fresh.remark.as_deref(),
            Some("待清备注"),
            "no mask keeps the whole-submit semantics"
        );

        // name + remark selected, payload all None: the nullable remark clears,
        // the NOT NULL name stays.
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanRequest {
                id: row.id,
                data: Some(Plan::default()),
                update_mask: field_mask(&["name", "remark"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = plan_by_id(db, row.id).await;
        assert!(
            fresh.remark.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(fresh.name, "基础版", "NOT NULL column never clears");
    }

    /// The update_mask whitelist gate (plan_module): with only plan_id
    /// selected, a payload module must not land.
    #[tokio::test]
    async fn plan_module_mask_gates_unlisted_fields() {
        let state = test_state().await;
        let svc = PlanModuleService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant_module(db, 1, "DASHBOARD").await;

        svc.update(
            me,
            UpdatePlanModuleRequest {
                id: row.id,
                data: Some(PlanModule {
                    plan_id: Some(99),
                    module: Some(5),
                    ..Default::default()
                }),
                update_mask: field_mask(&["plan_id"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();

        let fresh = module_by_id(db, row.id).await;
        assert_eq!(
            fresh.module.as_deref(),
            Some("DASHBOARD"),
            "unmasked module is not writable through the gate"
        );
        assert_eq!(
            fresh.plan_id, 1,
            "plan_id stays (not an update-writable column)"
        );
    }

    /// plan_module: selected + None payload = explicit clear; without a mask
    /// None still means "leave it" (full-commit semantics never regress).
    #[tokio::test]
    async fn plan_module_masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = PlanModuleService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant_module(db, 1, "DASHBOARD").await;

        // No mask: None leaves the column alone.
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanModuleRequest {
                id: row.id,
                data: Some(PlanModule::default()),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = module_by_id(db, row.id).await;
        assert_eq!(
            fresh.module.as_deref(),
            Some("DASHBOARD"),
            "no mask keeps the whole-submit semantics"
        );

        // module selected with the proto zero: the write SKIPS (unset means
        // no update — writing the zero would wipe a stored custom
        // business-module code, issue #29).
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanModuleRequest {
                id: row.id,
                data: Some(PlanModule {
                    module: Some(0),
                    ..Default::default()
                }),
                update_mask: field_mask(&["module"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = module_by_id(db, row.id).await;
        assert_eq!(
            fresh.module.as_deref(),
            Some("DASHBOARD"),
            "the proto zero never overwrites the stored module code"
        );
    }

    /// A custom business-module code survives a drawer re-save round trip:
    /// the read collapses it to UNSPECIFIED on the wire (closed enum), and
    /// the masked re-save must not wipe it (issue #29).
    #[tokio::test]
    async fn plan_module_custom_code_survives_unspecified_resave() {
        let state = test_state().await;
        let svc = PlanModuleService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant_module(db, 1, "ERP").await;

        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanModuleRequest {
                id: row.id,
                // What the drawer resubmits after the read collapsed ERP →
                // MODULE_UNSPECIFIED.
                data: Some(PlanModule {
                    module: Some(0),
                    ..Default::default()
                }),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = module_by_id(db, row.id).await;
        assert_eq!(
            fresh.module.as_deref(),
            Some("ERP"),
            "custom business-module code survives the UNSPECIFIED re-save"
        );
    }

    /// Creating a whitelist row without a real module is rejected — a
    /// "MODULE_UNSPECIFIED" row matches nothing and only pads the plan.
    #[tokio::test]
    async fn plan_module_create_rejects_unspecified_module() {
        let state = test_state().await;
        let svc = PlanModuleService {
            state: state.clone(),
        };
        let err = svc
            .create(
                ctx_admin(0, 1, true),
                CreatePlanModuleRequest {
                    data: Some(PlanModule {
                        plan_id: Some(1),
                        module: Some(0),
                        ..Default::default()
                    }),
                },
            )
            .await
            .unwrap_err();
        assert!(
            format!("{err}").contains("module is required"),
            "unspecified module create is rejected: {err}"
        );
    }

    /// The update_mask whitelist gate (plan_quota): with only quota_type
    /// selected, a payload quota_value must not land.
    #[tokio::test]
    async fn plan_quota_mask_gates_unlisted_fields() {
        let state = test_state().await;
        let svc = PlanQuotaService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant_quota(db, 1, 100).await;

        svc.update(
            me,
            UpdatePlanQuotaRequest {
                id: row.id,
                data: Some(PlanQuota {
                    quota_value: Some(500),
                    ..Default::default()
                }),
                update_mask: field_mask(&["quota_type"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();

        let fresh = quota_by_id(db, row.id).await;
        assert_eq!(
            fresh.quota_value,
            Some(100),
            "unmasked quota_value is not writable through the gate"
        );
    }

    /// plan_quota: selected + None payload = explicit clear; without a mask
    /// None still means "leave it" (full-commit semantics never regress).
    #[tokio::test]
    async fn plan_quota_masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = PlanQuotaService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant_quota(db, 1, 100).await;

        // No mask: None leaves the column alone.
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanQuotaRequest {
                id: row.id,
                data: Some(PlanQuota::default()),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = quota_by_id(db, row.id).await;
        assert_eq!(
            fresh.quota_value,
            Some(100),
            "no mask keeps the whole-submit semantics"
        );

        // quota_value selected, payload None: the nullable quota_value clears.
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanQuotaRequest {
                id: row.id,
                data: Some(PlanQuota::default()),
                update_mask: field_mask(&["quota_value"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = quota_by_id(db, row.id).await;
        assert!(
            fresh.quota_value.is_none(),
            "masked None explicitly clears the column"
        );
    }

    /// A custom business-module code round-trips through the plan-module RPC
    /// face (issue #29): create/read/list keep the string code, the legacy
    /// enum column stays empty, and built-in enum writes still dual-write.
    #[tokio::test]
    async fn plan_module_custom_code_round_trips_through_rpc() {
        let state = test_state().await;
        let svc = PlanModuleService {
            state: state.clone(),
        };
        let db = &state.db;

        svc.create(
            ctx_admin(0, 1, true),
            CreatePlanModuleRequest {
                data: Some(PlanModule {
                    plan_id: Some(1),
                    module_code: Some("ERP".into()),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();

        let row = sys_plan_modules::Entity::find()
            .one(db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.module_code.as_deref(), Some("ERP"));
        assert!(
            row.module.is_none(),
            "custom business-module codes leave the legacy enum column empty"
        );

        let got = svc
            .get(
                ctx_admin(0, 1, true),
                GetPlanModuleRequest {
                    query_by: Some(
                        crate::proto::identity::service::v1::get_plan_module_request::QueryBy::Id(
                            row.id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(got.module_code.as_deref(), Some("ERP"));
        assert_eq!(
            got.module, None,
            "a custom code does not collapse to a wire enum value"
        );

        let listed = svc
            .list(ctx_admin(0, 1, true), PagingRequest::default())
            .await
            .unwrap();
        assert_eq!(listed.items.len(), 1);
        assert_eq!(listed.items[0].module_code.as_deref(), Some("ERP"));
        assert_eq!(listed.items[0].module, None);

        // Re-saving with another custom code updates module_code.
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanModuleRequest {
                id: row.id,
                data: Some(PlanModule {
                    module_code: Some("FOTS".into()),
                    ..Default::default()
                }),
                update_mask: field_mask(&["module_code"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = module_by_id(db, row.id).await;
        assert_eq!(fresh.module_code.as_deref(), Some("FOTS"));
        assert!(fresh.module.is_none());

        // A built-in enum write falls back to its name and dual-writes the
        // legacy enum column.
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePlanModuleRequest {
                id: row.id,
                data: Some(PlanModule {
                    module: mapping::menu_module_of("DICT"),
                    ..Default::default()
                }),
                update_mask: field_mask(&["module"]),
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = module_by_id(db, row.id).await;
        assert_eq!(fresh.module_code.as_deref(), Some("DICT"));
        assert_eq!(fresh.module.as_deref(), Some("DICT"));
    }

    /// The business-module registry RPC lists rows ordered by sort_order then
    /// id, passing code/name/status/sort through.
    #[tokio::test]
    async fn list_business_modules_orders_the_registry() {
        use crate::data::sys_business_modules as bm;
        let state = test_state().await;
        let svc = PlanModuleService {
            state: state.clone(),
        };
        for (code, name, status, sort) in [
            ("ERP", "企业资源计划", "ON", 20u32),
            ("DASHBOARD", "仪表盘", "ON", 1u32),
            ("LEGACY", "已停用模块", "OFF", 5u32),
        ] {
            bm::ActiveModel {
                code: Set(Some(code.into())),
                name: Set(Some(name.into())),
                status: Set(Some(status.into())),
                sort_order: Set(Some(sort)),
                ..Default::default()
            }
            .insert(&state.db)
            .await
            .unwrap();
        }

        let resp = svc
            .list_business_modules(ctx_admin(0, 1, true), Empty {})
            .await
            .unwrap();
        let codes: Vec<&str> = resp
            .items
            .iter()
            .filter_map(|m| m.code.as_deref())
            .collect();
        assert_eq!(codes, vec!["DASHBOARD", "LEGACY", "ERP"]);
        assert_eq!(resp.items[0].name.as_deref(), Some("仪表盘"));
        assert_eq!(resp.items[0].sort, Some(1));
        assert_eq!(resp.items[1].status.as_deref(), Some("OFF"));
    }
}
