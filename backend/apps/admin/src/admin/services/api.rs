//! ApiService — service layer:
//! `sys_apis` CRUD plus SyncApis (the (path, method)-keyed MERGE against the
//! vendored OpenAPI document — ids stable, bindings endpoint-snapshotted) and
//! GetWalkRouteData.

use std::sync::Arc;

use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, Set,
};

use crate::admin::state::{
    db_err, internal_error, not_found, operator_of, require_platform_admin, AppState, StatusError,
};
use crate::proto::pagination::PagingRequest;
use crate::proto::permission::service::v1::{
    Api, CreateApiRequest, DeleteApiRequest, GetApiRequest, ListApiResponse, UpdateApiRequest,
};
use pbjson_types::Empty;

/// The `ServiceTagToBusinessModule` map
/// (pkg/constants/module): tag → module string.
fn tag_to_module(tag: &str) -> &'static str {
    match tag {
        "AdminPortalService" | "DashboardService" | "AuthenticationService" => "DASHBOARD",
        "UserService" | "OrgUnitService" | "PositionService" | "UserProfileService"
        | "RoleService" => "OPM",
        "MenuService" | "ApiService" | "PermissionService" | "PermissionGroupService" => {
            "PERMISSION"
        }
        "DictTypeService" | "DictEntryService" => "DICT",
        "LanguageService"
        | "LoginPolicyService"
        | "ConfigService"
        | "AccessKeyService"
        | "ServerMonitorService"
        | "OnlineSessionService" => "SYSTEM",
        "FileService" | "FileTransferService" => "FILE",
        "TaskService" => "TASK",
        "TenantService"
        | "PlanService"
        | "PlanQuotaService"
        | "PlanModuleService"
        | "MyTenantUsageService" => "TENANT",
        "ApiAuditLogService"
        | "LoginAuditLogService"
        | "OperationAuditLogService"
        | "DataAccessAuditLogService"
        | "PermissionAuditLogService"
        | "PolicyEvaluationLogService"
        | "RedisCacheMonitorService" => "LOG",
        "InternalMessageService"
        | "InternalMessageCategoryService"
        | "InternalMessageRecipientService"
        | "NotificationPreferenceService"
        // Channel tenant-ization: the channel roster joins the
        // internal-message module (the subscription's ammunition — a
        // tenant without the in-app module configures no channels), the
        // same doctrine as the subscription face below it.
        | "NotificationChannelService"
        // The rule face (tenant rules = subscriptions) rides the
        // internal-message module in the plan whitelist (same doctrine as
        // the preference service: a tenant without the in-app module has
        // no subscription entry).
        | "NotificationRuleService" => "INTERNAL_MESSAGE",
        "AiProviderService"
        | "AiConversationService"
        | "AiMessageService"
        | "AiChatService"
        | "AiUsageLogService"
        | "AiKnowledgeBaseService"
        | "AiQueryService"
        | "AiAgentService"
        | "AiContentService" => "AI",
        "TaskMonitorService" => "TASK",
        // Explicit (previously the SYSTEM fallback): ported domains without a dedicated Module enum value
        "MonitorAlertService"
        | "ScriptService"
        | "ScriptLogService"
        | "BiDashboardService"
        | "MfaService" => "SYSTEM",
        // The PRINT module (2026-11-09 upstream: print templates opened to tenants)
        "PrintTemplateService" => "PRINT",
        // The WORKFLOW module (approval center, definitions, the demo ticket
        // face that rides it)
        "WorkflowService" | "LeaveRequestService" => "WORKFLOW",
        _ => "SYSTEM",
    }
}

/// Whether a `sys_apis` row sits on the admin face — the surface this
/// sync derives from and therefore owns for removal. The vendored
/// OpenAPI's paths all ride the `/admin` prefix; business-module
/// registrations (`/template/v1/…`, downstream faces) live beside it in
/// the same table under their own seeds' lifecycle.
fn is_admin_face_api(path: &str) -> bool {
    path == "/admin" || path.starts_with("/admin/")
}

fn api_proto(r: crate::admin::data::sys_apis::Model) -> Api {
    let code = crate::admin::services::module_code::effective(
        r.business_module_code.as_deref(),
        r.business_module.as_deref(),
    );
    Api {
        id: Some(r.id),
        operation: r.operation,
        path: r.path,
        method: r.method,
        module: r.module,
        module_description: r.module_description,
        business_module: if code.is_empty() {
            None
        } else {
            crate::admin::services::module_code::enum_value(&code)
        },
        business_module_code: (!code.is_empty()).then_some(code),
        description: r.description,
        scope: r.scope.as_deref().map(|s| if s == "APP" { 2 } else { 1 }),
        status: r
            .status
            .as_deref()
            .map(crate::admin::state::status_to_proto),
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct ApiService {
    pub state: Arc<AppState>,
}

impl ApiService {
    /// The MERGE body (called inside one transaction): the derived set (the
    /// OpenAPI endpoint list) aligns with the stored rows by (path, method) —
    /// hit → in-place update (same id, authorization bindings zero-drift) /
    /// missing → insert (auto id) / extra → delete the row and cascade-clear
    pub(crate) async fn sync_merge_in_txn(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        rows: Vec<super::api::DerivedApiRow>,
        operator_id: i64,
    ) -> Result<(), StatusError> {
        let existing = crate::admin::data::sys_apis::Entity::find()
            .all(txn)
            .await
            .map_err(db_err)?;
        let mut existing_by_key: std::collections::HashMap<(String, String), i64> =
            std::collections::HashMap::with_capacity(existing.len());
        let mut row_by_id: std::collections::HashMap<i64, &crate::admin::data::sys_apis::Model> =
            std::collections::HashMap::with_capacity(existing.len());
        for row in &existing {
            let (Some(path), Some(method)) = (row.path.clone(), row.method.clone()) else {
                continue;
            };
            existing_by_key.insert((path, method.to_uppercase()), row.id);
            row_by_id.insert(row.id, row);
        }

        let mut spec_keys = std::collections::HashSet::with_capacity(rows.len());
        for row in rows {
            let key = (row.path.clone(), row.method.clone());
            if !spec_keys.insert(key) {
                continue; // defensive skip of duplicate keys within one spec
            }
            let (path, method, operation, module) =
                (&row.path, &row.method, &row.operation, &row.module);
            let business = tag_to_module_by_operation(operation);
            match existing_by_key.get(&(path.clone(), method.clone())) {
                Some(&exist_id) => {
                    let exist = row_by_id[&exist_id];
                    let next_business = Some(business.to_string());
                    if exist.operation.as_deref() == Some(operation.as_str())
                        && exist.module.as_deref() == Some(module.as_str())
                        && exist.business_module == next_business
                        && exist.business_module_code.as_deref() == Some(business)
                        && exist.description == row.description
                        && exist.module_description == row.module_description
                    {
                        continue; // identical metadata: a no-op
                    }
                    let mut a: crate::admin::data::sys_apis::ActiveModel = exist.clone().into();
                    a.operation = Set(Some(operation.clone()));
                    a.module = Set(Some(module.clone()));
                    a.business_module = Set(next_business);
                    a.business_module_code = Set(Some(business.to_string()));
                    a.description = Set(row.description.clone());
                    a.module_description = Set(row.module_description.clone());
                    crate::stamp_update!(a, operator_id);
                    a.update(txn).await.map_err(db_err)?;
                }
                None => {
                    crate::admin::data::sys_apis::ActiveModel {
                        path: Set(Some(path.clone())),
                        method: Set(Some(method.clone())),
                        operation: Set(Some(operation.clone())),
                        module: Set(Some(module.clone())),
                        business_module: Set(Some(business.to_string())),
                        business_module_code: Set(Some(business.to_string())),
                        description: Set(row.description.clone()),
                        module_description: Set(row.module_description.clone()),
                        scope: Set(Some("ADMIN".into())),
                        status: Set(Some("ON".into())),
                        created_by: Set(Some(operator_id)),
                        created_at: Set(Some(crate::admin::data::now())),
                        updated_at: Set(Some(crate::admin::data::now())),
                        ..Default::default()
                    }
                    .insert(txn)
                    .await
                    .map_err(db_err)?;
                }
            }
        }

        // The removal segment owns the admin face only: stored admin-face rows
        // the derived set no longer carries (a retired contract endpoint).
        // Business-module registrations (the fork seeds' /module/v1/... rows)
        // and identity-less legacy rows are NOT this sync's property — they
        // would never be in the admin derived set, and deleting them here
        // wipes the runtime gate's route registry and cascade-clears the
        // authorization bindings on every boot; their owning module's
        // seed/migration cleans them up.
        let gone: Vec<&crate::admin::data::sys_apis::Model> = existing
            .iter()
            .filter(|row| {
                let (Some(path), Some(method)) = (row.path.clone(), row.method.clone()) else {
                    return false;
                };
                is_admin_face_api(&path) && !spec_keys.contains(&(path, method.to_uppercase()))
            })
            .collect();
        if !gone.is_empty() {
            let gone_ids: Vec<i64> = gone.iter().map(|r| r.id).collect();
            for row in &gone {
                let path = row.path.clone().unwrap_or_default();
                let method = row.method.clone().unwrap_or_default();
                if !path.is_empty() && !method.is_empty() {
                    crate::admin::data::sys_permission_apis::Entity::delete_many()
                        .filter(
                            Condition::all()
                                .add(
                                    crate::admin::data::sys_permission_apis::Column::EndpointPath
                                        .eq(&path),
                                )
                                .add(
                                    crate::admin::data::sys_permission_apis::Column::EndpointMethod
                                        .eq(method.to_uppercase()),
                                ),
                        )
                        .exec(txn)
                        .await
                        .map_err(db_err)?;
                }
            }
            crate::admin::data::sys_permission_apis::Entity::delete_many()
                .filter(
                    crate::admin::data::sys_permission_apis::Column::ApiId.is_in(gone_ids.clone()),
                )
                .exec(txn)
                .await
                .map_err(db_err)?;
            crate::admin::data::sys_apis::Entity::delete_many()
                .filter(crate::admin::data::sys_apis::Column::Id.is_in(gone_ids))
                .exec(txn)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::ApiServiceHandlers for ApiService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListApiResponse, StatusError> {
        let repo = crate::admin::data::repos::ApiRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListApiResponse {
            items: rows.into_iter().map(api_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetApiRequest,
    ) -> Result<Api, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::get_api_request::QueryBy
        );
        let row = crate::admin::data::sys_apis::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("api"))?;
        Ok(api_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateApiRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "api")?;
        let data = crate::admin::state::require_data(req.data)?;
        let code = crate::admin::services::module_code::requested(
            data.business_module_code.as_deref(),
            data.business_module,
        );
        crate::admin::data::sys_apis::ActiveModel {
            operation: Set(data.operation),
            path: Set(data.path),
            method: Set(data.method),
            module: Set(data.module),
            module_description: Set(data.module_description),
            business_module: Set(
                crate::admin::services::module_code::is_builtin(&code).then(|| code.clone())
            ),
            business_module_code: Set((!code.is_empty()).then_some(code)),
            description: Set(data.description),
            scope: Set(Some(if data.scope == Some(2) {
                "APP".into()
            } else {
                "ADMIN".into()
            })),
            status: Set(Some("ON".into())),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateApiRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "api")?;
        let row = crate::admin::data::sys_apis::Entity::find_by_id(req.id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("api"))?;
        let mut a: crate::admin::data::sys_apis::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // Field writes go through the update_mask whitelist gate (field-level
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, path, data.path, |v: &String| Some(v.clone()));
            crate::set_masked!(opt mask, a, method, data.method, |v: &String| Some(v.clone()));
            crate::set_masked!(opt mask, a, operation, data.operation, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, status, data.status, |v: &i32| Some(if *v == 0 {
                "OFF".into()
            } else {
                "ON".into()
            }));
            if mask.touches("business_module_code") || mask.touches("business_module") {
                let code = crate::admin::services::module_code::requested(
                    data.business_module_code.as_deref(),
                    data.business_module.filter(|v| *v != 0),
                );
                if !code.is_empty() {
                    a.business_module_code = Set(Some(code.clone()));
                    a.business_module =
                        Set(crate::admin::services::module_code::is_builtin(&code).then_some(code));
                }
            }
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteApiRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "api")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::delete_api_request::QueryBy
        );
        // Fetch the row first for its endpoint identity: after the delete,
        let row = crate::admin::data::sys_apis::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_permission_apis::Entity::delete_many()
            .filter(crate::admin::data::sys_permission_apis::Column::ApiId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        if let Some(row) = row {
            let path = row.path.clone().unwrap_or_default();
            let method = row.method.clone().unwrap_or_default();
            if !path.is_empty() && !method.is_empty() {
                crate::admin::data::sys_permission_apis::Entity::delete_many()
                    .filter(
                        Condition::all()
                            .add(
                                crate::admin::data::sys_permission_apis::Column::EndpointPath
                                    .eq(&path),
                            )
                            .add(
                                crate::admin::data::sys_permission_apis::Column::EndpointMethod
                                    .eq(method.to_uppercase()),
                            ),
                    )
                    .exec(&self.state.db)
                    .await
                    .map_err(db_err)?;
            }
        }
        crate::admin::data::sys_apis::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn sync_apis(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "api")?;
        let rows = derived_api_rows().map_err(internal_error)?;

        // MERGE aligns incrementally inside one transaction on the natural key
        use sea_orm::TransactionTrait as _;
        let txn = self.state.db.begin().await.map_err(db_err)?;
        let result = self.sync_merge_in_txn(&txn, rows, payload.user_id).await;
        match result {
            Ok(()) => txn.commit().await.map_err(db_err)?,
            Err(_) => {
                let _ = txn.rollback().await;
            }
        }
        if result.is_ok() {
            crate::admin::authorizer::reset_policies(&self.state).await;
        }
        result.map(|_| Empty {})
    }

    async fn get_walk_route_data(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<ListApiResponse, StatusError> {
        // The debug surface: the live route table (id-path-method only).
        let rows = crate::admin::data::sys_apis::Entity::find()
            .order_by_asc(crate::admin::data::sys_apis::Column::Id)
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(ListApiResponse {
            items: rows.into_iter().map(api_proto).collect(),
            total: 0,
        })
    }
}

fn tag_to_module_by_operation(operation: &str) -> &'static str {
    let service = operation.split('_').next().unwrap_or("");
    tag_to_module(service)
}

/// A derived endpoint row: (path, method) is the identity; operation/module
#[derive(Debug, Clone)]
pub(crate) struct DerivedApiRow {
    pub path: String,
    pub method: String,
    pub operation: String,
    pub module: String,
    pub description: Option<String>,
    pub module_description: Option<String>,
}

/// The derived endpoint list: parses the embedded OpenAPI document (the
pub(crate) fn derived_api_rows() -> Result<Vec<DerivedApiRow>, String> {
    let doc: serde_yaml::Value = serde_yaml::from_str(crate::admin::assets::OPENAPI_DATA)
        .map_err(|e| format!("openapi parse: {e}"))?;
    // Service-level descriptions: the top tags section's name → description
    let mut tag_desc: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    if let Some(tags) = doc.get("tags").and_then(|t| t.as_sequence()) {
        for tag in tags {
            if let (Some(name), Some(desc)) = (
                tag.get("name").and_then(|v| v.as_str()),
                tag.get("description").and_then(|v| v.as_str()),
            ) {
                tag_desc.insert(name, desc.to_string());
            }
        }
    }
    let mut rows: Vec<DerivedApiRow> = Vec::new();
    let paths = doc
        .get("paths")
        .and_then(|p| p.as_mapping())
        .ok_or("openapi paths missing")?;
    for (path, methods) in paths {
        let Some(methods) = methods.as_mapping() else {
            continue;
        };
        for (method, op) in methods {
            let (Some(path), Some(method), Some(op)) =
                (path.as_str(), method.as_str(), op.as_mapping())
            else {
                continue;
            };
            let method = method.to_uppercase();
            if !["GET", "POST", "PUT", "DELETE", "PATCH"].contains(&method.as_str()) {
                continue;
            }
            let operation = op
                .get(serde_yaml::Value::from("operationId"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let tag = op
                .get(serde_yaml::Value::from("tags"))
                .and_then(|v| v.as_sequence())
                .and_then(|seq| seq.first())
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let module = tag_to_module(&tag).to_string();
            let description = op
                .get(serde_yaml::Value::from("description"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .filter(|s| !s.is_empty());
            let module_description = tag_desc.get(tag.as_str()).cloned();
            rows.push(DerivedApiRow {
                path: path.to_string(),
                method,
                operation,
                module,
                description,
                module_description,
            });
        }
    }
    rows.sort_by_key(|a| (a.path.clone(), a.method.clone()));
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tag→module mapping pinned in full (the reference
    #[test]
    fn tag_to_module_table_pinned_whole() {
        let expected: Vec<(&str, &str)> = vec![
            ("AdminPortalService", "DASHBOARD"),
            ("DashboardService", "DASHBOARD"),
            ("AuthenticationService", "DASHBOARD"),
            ("UserService", "OPM"),
            ("OrgUnitService", "OPM"),
            ("PositionService", "OPM"),
            ("UserProfileService", "OPM"),
            ("RoleService", "OPM"),
            ("MenuService", "PERMISSION"),
            ("ApiService", "PERMISSION"),
            ("PermissionService", "PERMISSION"),
            ("PermissionGroupService", "PERMISSION"),
            ("DictTypeService", "DICT"),
            ("DictEntryService", "DICT"),
            ("LanguageService", "SYSTEM"),
            ("FileService", "FILE"),
            ("FileTransferService", "FILE"),
            ("TaskService", "TASK"),
            ("TaskMonitorService", "TASK"),
            ("LoginPolicyService", "SYSTEM"),
            ("ConfigService", "SYSTEM"),
            ("AccessKeyService", "SYSTEM"),
            ("AiProviderService", "AI"),
            ("AiConversationService", "AI"),
            ("AiMessageService", "AI"),
            ("AiChatService", "AI"),
            ("AiUsageLogService", "AI"),
            ("AiKnowledgeBaseService", "AI"),
            ("AiQueryService", "AI"),
            ("AiAgentService", "AI"),
            ("AiContentService", "AI"),
            ("TenantService", "TENANT"),
            ("PlanService", "TENANT"),
            ("PlanQuotaService", "TENANT"),
            ("PlanModuleService", "TENANT"),
            ("MyTenantUsageService", "TENANT"),
            ("ApiAuditLogService", "LOG"),
            ("LoginAuditLogService", "LOG"),
            ("OperationAuditLogService", "LOG"),
            ("DataAccessAuditLogService", "LOG"),
            ("PermissionAuditLogService", "LOG"),
            ("PolicyEvaluationLogService", "LOG"),
            ("RedisCacheMonitorService", "LOG"),
            ("ServerMonitorService", "SYSTEM"),
            ("MonitorAlertService", "SYSTEM"),
            ("NotificationChannelService", "INTERNAL_MESSAGE"),
            ("NotificationService", "SYSTEM"),
            ("NotificationTemplateService", "SYSTEM"),
            ("OnlineSessionService", "SYSTEM"),
            ("InternalMessageService", "INTERNAL_MESSAGE"),
            ("InternalMessageCategoryService", "INTERNAL_MESSAGE"),
            ("InternalMessageRecipientService", "INTERNAL_MESSAGE"),
            ("NotificationPreferenceService", "INTERNAL_MESSAGE"),
            ("NotificationRuleService", "INTERNAL_MESSAGE"),
            ("ScriptService", "SYSTEM"),
            ("ScriptLogService", "SYSTEM"),
            ("BiDashboardService", "SYSTEM"),
            ("PrintTemplateService", "PRINT"),
            ("WorkflowService", "WORKFLOW"),
            ("LeaveRequestService", "WORKFLOW"),
            ("MfaService", "SYSTEM"),
        ];
        for (tag, module) in &expected {
            assert_eq!(tag_to_module(tag), *module, "{tag}");
        }
        // An unregistered tag falls to the SYSTEM fallback (the widest tenant-whitelist domain; no false rejection)
        assert_eq!(tag_to_module("UnknownService"), "SYSTEM");
    }
}

#[cfg(test)]
mod description_tests {
    use super::*;
    use crate::testsupport::test_state;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, TransactionTrait as _};

    /// Derived rows carry the OpenAPI operation and tag descriptions
    #[test]
    fn derived_rows_carry_descriptions() {
        let rows = derived_api_rows().expect("openapi parse");
        assert!(rows.len() > 200, "endpoint count sanity: {}", rows.len());
        let listed = rows
            .iter()
            .find(|r| r.path == "/admin/v1/access-keys" && r.method == "GET")
            .expect("access-key list endpoint present");
        assert_eq!(
            listed.description.as_deref(),
            Some("分页查询访问凭证列表"),
            "operation description extracted"
        );
        assert_eq!(
            listed.module_description.as_deref(),
            Some("OpenAPI 访问凭证（AK/SK）管理 — BFF"),
            "tag description becomes module_description"
        );
        assert!(rows.iter().filter(|r| r.description.is_some()).count() > 200);
    }

    /// The sync stores them: the insert branch writes the description
    #[tokio::test]
    async fn sync_writes_and_repairs_descriptions() {
        let state = test_state().await;
        let svc = ApiService {
            state: state.clone(),
        };
        let rows = derived_api_rows().expect("openapi parse");
        let txn = state.db.begin().await.unwrap();
        svc.sync_merge_in_txn(&txn, rows.clone(), 0).await.unwrap();
        txn.commit().await.unwrap();

        let row = crate::data::sys_apis::Entity::find()
            .filter(crate::data::sys_apis::Column::Path.eq("/admin/v1/access-keys"))
            .filter(crate::data::sys_apis::Column::Method.eq("GET"))
            .one(&state.db)
            .await
            .unwrap()
            .expect("endpoint synced");
        assert_eq!(row.description.as_deref(), Some("分页查询访问凭证列表"));
        assert_eq!(
            row.module_description.as_deref(),
            Some("OpenAPI 访问凭证（AK/SK）管理 — BFF")
        );

        // Description externally cleared (the legacy dirty shape) → re-running the sync heals it.
        let wiped = crate::data::sys_apis::ActiveModel {
            description: Set(None),
            module_description: Set(None),
            ..row.into()
        };
        wiped.update(&state.db).await.unwrap();
        let txn = state.db.begin().await.unwrap();
        svc.sync_merge_in_txn(&txn, rows, 0).await.unwrap();
        txn.commit().await.unwrap();
        let repaired = crate::data::sys_apis::Entity::find()
            .filter(crate::data::sys_apis::Column::Path.eq("/admin/v1/access-keys"))
            .filter(crate::data::sys_apis::Column::Method.eq("GET"))
            .one(&state.db)
            .await
            .unwrap()
            .expect("endpoint survives");
        assert_eq!(
            repaired.description.as_deref(),
            Some("分页查询访问凭证列表")
        );
    }
}

#[cfg(test)]
mod removal_scope_tests {
    use super::*;
    use crate::admin::data::sys_apis as apis;
    use crate::admin::data::sys_permission_apis as perm_apis;
    use crate::testsupport::test_state;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, TransactionTrait as _};

    async fn plant_api(
        db: &sea_orm::DatabaseConnection,
        path: &str,
        method: &str,
        business_module: Option<&str>,
    ) -> apis::Model {
        apis::ActiveModel {
            path: Set(Some(path.into())),
            method: Set(Some(method.into())),
            business_module: Set(business_module.map(str::to_string)),
            scope: Set(Some("ADMIN".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plant_binding(
        db: &sea_orm::DatabaseConnection,
        api_id: i64,
        path: &str,
        method: &str,
    ) -> perm_apis::Model {
        perm_apis::ActiveModel {
            api_id: Set(Some(api_id)),
            endpoint_path: Set(Some(path.into())),
            endpoint_method: Set(Some(method.into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn count_apis(db: &sea_orm::DatabaseConnection, path: &str) -> usize {
        apis::Entity::find()
            .filter(apis::Column::Path.eq(path))
            .all(db)
            .await
            .unwrap()
            .len()
    }

    async fn count_bindings(db: &sea_orm::DatabaseConnection, path: &str) -> usize {
        perm_apis::Entity::find()
            .filter(perm_apis::Column::EndpointPath.eq(path))
            .all(db)
            .await
            .unwrap()
            .len()
    }

    async fn run_sync(state: &std::sync::Arc<crate::admin::state::AppState>) {
        let svc = ApiService {
            state: std::sync::Arc::clone(state),
        };
        let rows = derived_api_rows().expect("openapi parse");
        let txn = state.db.begin().await.unwrap();
        svc.sync_merge_in_txn(&txn, rows, 0).await.unwrap();
        txn.commit().await.unwrap();
    }

    /// A business module's route registration and its authorization
    /// binding survive the admin sync (issue #28): the module face is
    /// not this sync's derived set, and the seed that owns it re-runs
    /// beside this sync at every boot.
    #[tokio::test]
    async fn business_module_rows_and_bindings_survive_the_sync() {
        let state = test_state().await;
        let db = &state.db;
        let row = plant_api(db, "/fots/v1/pipelines", "GET", Some("FOTS")).await;
        plant_binding(db, row.id, "/fots/v1/pipelines", "GET").await;

        run_sync(&state).await;

        assert_eq!(
            count_apis(db, "/fots/v1/pipelines").await,
            1,
            "the business row survives the admin sync"
        );
        assert_eq!(
            count_bindings(db, "/fots/v1/pipelines").await,
            1,
            "the business binding survives the admin sync"
        );
    }

    /// Identity-less legacy rows are nobody's business here: the sync
    /// cannot classify them, and their owning module's seed purges them
    /// (the template seed's purge step).
    #[tokio::test]
    async fn identityless_rows_survive_the_admin_sync() {
        let state = test_state().await;
        let db = &state.db;
        apis::ActiveModel {
            business_module: Set(Some("TEMPLATE".into())),
            operation: Set(Some("/notice.service.v1.NoticeService/List".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        run_sync(&state).await;

        let orphaned = apis::Entity::find()
            .filter(apis::Column::Path.is_null())
            .filter(apis::Column::BusinessModule.eq("TEMPLATE"))
            .all(db)
            .await
            .unwrap();
        assert_eq!(
            orphaned.len(),
            1,
            "the identity-less row is left for its owning module's cleanup"
        );
    }

    /// The removal segment still works on its own face: an admin-path
    /// row the derived set no longer carries is deleted together with
    /// its authorization binding.
    #[tokio::test]
    async fn retired_admin_face_rows_and_bindings_are_still_removed() {
        let state = test_state().await;
        let db = &state.db;
        let row = plant_api(db, "/admin/v1/legacy-endpoint", "GET", None).await;
        plant_binding(db, row.id, "/admin/v1/legacy-endpoint", "GET").await;

        run_sync(&state).await;

        assert_eq!(
            count_apis(db, "/admin/v1/legacy-endpoint").await,
            0,
            "the retired admin row is removed"
        );
        assert_eq!(
            count_bindings(db, "/admin/v1/legacy-endpoint").await,
            0,
            "its binding is cascade-cleared"
        );
    }
}

#[cfg(test)]
mod update_mask_tests {
    use super::*;
    use crate::data::sys_apis as apis;
    use crate::proto::gen::services::ApiServiceHandlers as _;
    use crate::testsupport::{ctx_admin, test_state};

    async fn plant(db: &sea_orm::DatabaseConnection, path: &str, method: &str) -> apis::Model {
        apis::ActiveModel {
            path: Set(Some(path.into())),
            method: Set(Some(method.into())),
            description: Set(Some("原始描述".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> apis::Model {
        apis::Entity::find_by_id(id).one(db).await.unwrap().unwrap()
    }

    fn update_req(id: i64, data: Api, paths: &[&str]) -> UpdateApiRequest {
        UpdateApiRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = ApiService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "/admin/v1/access-keys", "GET").await;

        svc.update(
            me,
            update_req(
                row.id,
                Api {
                    description: Some("新描述".into()),
                    path: Some("/evil".into()),
                    ..Default::default()
                },
                &["description"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.description.as_deref(),
            Some("新描述"),
            "masked field lands"
        );
        assert_eq!(
            fresh.path.as_deref(),
            Some("/admin/v1/access-keys"),
            "unmasked path is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = ApiService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "/admin/v1/access-keys", "GET").await;

        // No mask: None leaves the column alone (only method changes; description untouched).
        svc.update(
            ctx_admin(0, 1, true),
            UpdateApiRequest {
                id: row.id,
                data: Some(Api {
                    method: Some("PUT".into()),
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
        assert_eq!(fresh.method.as_deref(), Some("PUT"), "unmasked Some lands");

        // Selected: None clears the column.
        svc.update(
            ctx_admin(0, 1, true),
            update_req(row.id, Api::default(), &["description"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.description.is_none(),
            "masked None explicitly clears the column"
        );
    }

    /// A custom business-module code round-trips through the API RPC face
    /// (issue #29): business_module_code passes through, the legacy enum
    /// column stays empty, built-in codes dual-write.
    #[tokio::test]
    async fn business_module_code_custom_round_trips() {
        use crate::proto::permission::service::v1::{
            get_api_request::QueryBy as ApiQueryBy, CreateApiRequest, GetApiRequest,
        };
        let state = test_state().await;
        let svc = ApiService {
            state: state.clone(),
        };
        let db = &state.db;
        let me = ctx_admin(0, 1, true);

        svc.create(
            me.clone(),
            CreateApiRequest {
                data: Some(Api {
                    operation: Some("/erp.v1.OrderService/List".into()),
                    path: Some("/erp/v1/orders".into()),
                    method: Some("GET".into()),
                    business_module_code: Some("ERP".into()),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();

        let row = apis::Entity::find()
            .filter(apis::Column::Path.eq("/erp/v1/orders"))
            .one(db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.business_module_code.as_deref(), Some("ERP"));
        assert_eq!(
            row.business_module, None,
            "custom code leaves the legacy enum column empty"
        );

        let got = svc
            .get(
                me.clone(),
                GetApiRequest {
                    query_by: Some(ApiQueryBy::Id(row.id)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(got.business_module_code.as_deref(), Some("ERP"));
        assert_eq!(
            got.business_module, None,
            "a custom code does not collapse to an enum value"
        );

        svc.update(
            me.clone(),
            update_req(
                row.id,
                Api {
                    business_module_code: Some("FOTS".into()),
                    ..Default::default()
                },
                &["business_module_code"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.business_module_code.as_deref(), Some("FOTS"));
        assert_eq!(fresh.business_module, None);

        svc.update(
            me.clone(),
            update_req(
                row.id,
                Api {
                    business_module: crate::admin::mapping::menu_module_of("LOG"),
                    ..Default::default()
                },
                &["business_module"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.business_module_code.as_deref(), Some("LOG"));
        assert_eq!(fresh.business_module.as_deref(), Some("LOG"));
    }
}
