//! WorkflowService — definition CRUD, submission, approval, withdrawal,
//! delegation, and the todo/done/own-application views.
//!
//! The engine carries the state machine; this file is the RPC contract
//! adapter. Every transition runs inside one `flow_store` transaction so the
//! instance, tokens, tasks and history move together.
//!
//! Definition immutability is the load-bearing rule: an ENABLED definition can
//! only flip status, never content — editing means a new version. Publishing
//! is gated by the engine's own validator, which is the sole referee.

use std::sync::Arc;

use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};

use crate::admin::data::flow_store::{flow_id_of, FlowStore};
use crate::admin::data::repos::{
    WorkflowDefinitionRepo, WorkflowDelegationRepo, WorkflowInstanceRepo, WorkflowLogRepo,
    WorkflowResolverRepo, WorkflowTaskRepo,
};
use crate::admin::data::Viewer;
use crate::admin::state::{operator_of, require_data, status_error, AppState, StatusError};
use crate::proto::pagination::PagingRequest;
use crate::proto::workflow::service::v1::{
    workflow_definition, workflow_instance, workflow_log, AuditAction, AuditTaskRequest,
    CreateWorkflowDefinitionRequest, DeleteWorkflowDelegationRequest, GetApplyFormRequest,
    GetApplyFormResponse, GetMyTasksRequest, GetMyTasksResponse, GetTaskRequest, GetTaskResponse,
    GetWorkflowDefinitionRequest, ListType, ListWorkflowDelegationResponse, SubmitApplyRequest,
    SubmitApplyResponse, UpdateWorkflowDefinitionRequest, WithdrawApplyRequest, WorkflowDefinition,
    WorkflowDelegation,
};
use pbjson_types::Empty;
use rushwind_flow::spi::Store as _;

/// The quota key the instance gate meters.
const QUOTA_TYPE: &str = "WORKFLOW_INSTANCE";

/// The service.
pub struct WorkflowService {
    /// Shared application state (pool, engine handles).
    pub state: Arc<AppState>,
}

/// The caller's `(tenant, user)`; a missing viewer or user 0 fails closed.
fn caller_of(ctx: &rushwind_http_binding::ctx::RequestContext) -> Result<(i64, i64), StatusError> {
    let payload = operator_of(ctx)?;
    if payload.user_id == 0 {
        return Err(status_error("FORBIDDEN", "missing viewer context"));
    }
    Ok((payload.tenant_id, payload.user_id))
}

/// Map an engine error to a status error.
///
/// A not-found engine error is a 404, an invalid state a 409, a forbidden
/// actor a 403; everything else the engine rejects is the caller's fault.
fn map_engine_error(err: rushwind_flow::FlowError) -> StatusError {
    use rushwind_flow::FlowError as F;
    tracing::warn!(error = ?err, "workflow engine error");
    match err {
        F::NotFound(_) => status_error("NOT_FOUND", "workflow object not found"),
        F::InvalidState(_) => status_error("CONFLICT", "invalid workflow state"),
        F::Forbidden(_) => status_error("FORBIDDEN", "not your pending task"),
        F::InvalidDefinition(_) | F::Expression(_) | F::Script(_) | F::NotConfigured(_) => {
            status_error("BAD_REQUEST", "invalid workflow operation")
        }
        other => status_error("INTERNAL", format!("{other:?}")),
    }
}

/// The engine, or a 500 when the host did not wire it.
fn engine_of(state: &AppState) -> Result<Arc<rushwind_flow::Engine>, StatusError> {
    state
        .workflow_engine
        .get()
        .cloned()
        .ok_or_else(|| status_error("INTERNAL", "workflow engine not configured"))
}

/// The store, or a 500.
fn store_of(state: &AppState) -> Arc<FlowStore> {
    Arc::clone(
        state
            .flow_store
            .get()
            .expect("flow store wired at bootstrap"),
    )
}

/// A definition row → the DTO.
fn definition_proto(row: &crate::admin::data::workflow_definitions::Model) -> WorkflowDefinition {
    WorkflowDefinition {
        id: Some(row.id),
        code: row.code.clone(),
        version: row.version,
        definition_status: row
            .definition_status
            .as_deref()
            .and_then(workflow_definition::DefinitionStatus::from_str_name)
            .map(|s| s as i32),
        node_config: row.node_config.clone(),
        form_schema: row.form_schema.clone(),
        remark: row.remark.clone(),
        tenant_id: row.tenant_id,
        created_by: row.created_by,
        created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: row.updated_at.and_then(crate::admin::state::datetime_to_ts),
        ..Default::default()
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::WorkflowServiceHandlers for WorkflowService {
    // ===================== definitions =====================

    async fn create_workflow_definition(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateWorkflowDefinitionRequest,
    ) -> Result<WorkflowDefinition, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        // A platform-wide view (tenant 0) would land definitions that can
        // never be started: resolution is per tenant.
        if tenant_id == 0 {
            return Err(status_error(
                "FORBIDDEN",
                "definitions require a tenant context: select a tenant first",
            ));
        }
        let data = require_data(req.data)?;
        let code = data
            .code
            .clone()
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| status_error("BAD_REQUEST", "code is required"))?;
        let repo = WorkflowDefinitionRepo::new(&self.state.db, Viewer::from_ctx(&ctx));
        // The version is the server's: the instance store looks the
        // definition back up by (tenant, code, version), so a client-chosen
        // version would break every start.
        let version = repo.next_version(tenant_id, &code).await?;
        let mut data = data;
        data.code = Some(code);
        data.tenant_id = Some(tenant_id);
        let row = repo.create(&data, version, user_id).await?;
        Ok(definition_proto(&row))
    }

    async fn list_workflow_definition(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<crate::proto::workflow::service::v1::ListWorkflowDefinitionResponse, StatusError>
    {
        let _ = caller_of(&ctx)?;
        let repo = WorkflowDefinitionRepo::new(&self.state.db, Viewer::from_ctx(&ctx));
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(
            crate::proto::workflow::service::v1::ListWorkflowDefinitionResponse {
                items: rows.iter().map(definition_proto).collect(),
                total: i64::try_from(total).unwrap_or(i64::MAX),
            },
        )
    }

    async fn get_workflow_definition(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetWorkflowDefinitionRequest,
    ) -> Result<WorkflowDefinition, StatusError> {
        let _ = caller_of(&ctx)?;
        let id = match req.query_by {
            Some(
                crate::proto::workflow::service::v1::get_workflow_definition_request::QueryBy::Id(
                    id,
                ),
            ) => id,
            None => return Err(status_error("BAD_REQUEST", "id is required")),
        };
        let _ = id;
        let repo = WorkflowDefinitionRepo::new(&self.state.db, Viewer::from_ctx(&ctx));
        Ok(definition_proto(&repo.get_scoped(id).await?))
    }

    async fn update_workflow_definition(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateWorkflowDefinitionRequest,
    ) -> Result<Empty, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        let data = require_data(req.data)?;
        let paths = req
            .update_mask
            .map(|m| m.paths)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| status_error("BAD_REQUEST", "update mask required"))?;
        for path in &paths {
            if !matches!(
                path.as_str(),
                "definition_status" | "node_config" | "form_schema" | "remark"
            ) {
                return Err(status_error(
                    "BAD_REQUEST",
                    format!("field {path:?} is not updatable"),
                ));
            }
        }

        let content_edit = paths
            .iter()
            .any(|p| matches!(p.as_str(), "node_config" | "form_schema" | "remark"));
        if content_edit && paths.iter().any(|p| p == "definition_status") {
            // Mixing the two would make the DRAFT guard ambiguous.
            return Err(status_error(
                "BAD_REQUEST",
                "split status change and content edit into separate calls",
            ));
        }

        let repo = WorkflowDefinitionRepo::new(&self.state.db, Viewer::from_ctx(&ctx));
        let row = repo.get_scoped(req.id).await?;

        if content_edit && row.definition_status.as_deref() != Some("DRAFT") {
            return Err(status_error(
                "BAD_REQUEST",
                "only DRAFT definitions can be edited; create a new version instead",
            ));
        }

        // A live definition is immutable history: reverting ENABLED to DRAFT
        // would strand the instances already running on it — new versions,
        // not unpublishes, are the evolution path.
        if paths.iter().any(|p| p == "definition_status")
            && row.definition_status.as_deref() == Some("ENABLED")
            && data.definition_status == Some(workflow_definition::DefinitionStatus::Draft as i32)
        {
            return Err(status_error(
                "BAD_REQUEST",
                "ENABLED definition cannot revert to DRAFT; create a new version instead",
            ));
        }

        // Publishing: the engine's validator is the sole referee and has no
        // side effects, so a failure surfaces verbatim with its node ids.
        let publishing = paths.iter().any(|p| p == "definition_status")
            && data.definition_status
                == Some(workflow_definition::DefinitionStatus::Enabled as i32);
        if publishing {
            let Some(text) = row.node_config.clone().filter(|c| !c.is_empty()) else {
                return Err(status_error(
                    "BAD_REQUEST",
                    "definition has no content to publish",
                ));
            };
            let mut def = crate::admin::data::flow_store::parse_definition_text(&text)
                .map_err(map_engine_error)?;
            def.key = row.code.clone().unwrap_or_default();
            def.tenant_id = flow_id_of(tenant_id);
            def.version = row.version.unwrap_or(0);
            rushwind_flow::validate_definition(&def)
                .map_err(|e| status_error("BAD_REQUEST", format!("invalid definition: {e}")))?;
        }

        repo.update(row.id, &data, &paths, user_id).await?;
        Ok(Empty {})
    }

    // ===================== submission =====================

    async fn submit_apply(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: SubmitApplyRequest,
    ) -> Result<SubmitApplyResponse, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        if tenant_id == 0 {
            return Err(status_error(
                "FORBIDDEN",
                "approval requires a tenant context: select a tenant first",
            ));
        }
        check_instance_quota(&self.state, tenant_id).await?;

        // The definition must exist and be live; the engine only knows what
        // is stored.
        let repo = WorkflowDefinitionRepo::new(&self.state.db, Viewer::from_ctx(&ctx));
        let def = repo.get_by_code_version(&req.code, req.version).await?;
        if def.definition_status.as_deref() != Some("ENABLED") {
            return Err(status_error("BAD_REQUEST", "definition not enabled"));
        }
        let version = def
            .version
            .filter(|v| *v > 0)
            .ok_or_else(|| status_error("CONFLICT", "definition version missing"))?;

        let vars: rushwind_flow::Vars =
            crate::admin::services::workflow_engine::decode_form_vars(&req.form_data)
                .map_err(|_| status_error("BAD_REQUEST", "form data is not valid json"))?
                .into_iter()
                .collect();

        let engine = engine_of(&self.state)?;
        let store = store_of(&self.state);
        let business_type = req.business_type.clone().unwrap_or_default();
        let business_id = req.business_id.unwrap_or(0);
        let code = req.code.clone();

        let instance_id = store
            .with_tx(|_tx| {
                let (inst, _) = engine.start(rushwind_flow::StartRequest {
                    tenant_id: flow_id_of(tenant_id),
                    key: code,
                    version,
                    business_key: flow_id_of(business_id),
                    business_type,
                    starter_id: flow_id_of(user_id),
                    variables: vars,
                    parent_instance_id: String::new(),
                    parent_token_id: String::new(),
                })?;
                Ok(crate::admin::data::flow_store::from_flow_id_or_zero(
                    &inst.id,
                ))
            })
            .map_err(map_engine_error)?;

        Ok(SubmitApplyResponse { instance_id })
    }

    async fn get_apply_form(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetApplyFormRequest,
    ) -> Result<GetApplyFormResponse, StatusError> {
        let _ = caller_of(&ctx)?;
        if req.code.trim().is_empty() || req.version == 0 {
            return Err(status_error("BAD_REQUEST", "invalid parameter"));
        }
        let repo = WorkflowDefinitionRepo::new(&self.state.db, Viewer::from_ctx(&ctx));
        let def = repo.get_by_code_version(&req.code, req.version).await?;
        if def.definition_status.as_deref() != Some("ENABLED") {
            return Err(status_error("BAD_REQUEST", "definition not enabled"));
        }
        Ok(GetApplyFormResponse {
            form_schema: def.form_schema.unwrap_or_default(),
        })
    }

    // ===================== approval =====================

    async fn audit_task(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: AuditTaskRequest,
    ) -> Result<Empty, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        let engine = engine_of(&self.state)?;
        let store = store_of(&self.state);
        let task_id = req.task_id;

        match AuditAction::try_from(req.action).unwrap_or(AuditAction::Approve) {
            AuditAction::Approve | AuditAction::Reject => {
                let outcome = if req.action == AuditAction::Reject as i32 {
                    rushwind_flow::Outcome::Reject
                } else {
                    rushwind_flow::Outcome::Approve
                };
                store
                    .with_tx(|_tx| {
                        engine.complete_task(rushwind_flow::CompleteTaskRequest {
                            task_id: flow_id_of(task_id),
                            actor_id: flow_id_of(user_id),
                            outcome: Some(outcome),
                            comment: req.comment.clone(),
                            variables: Default::default(),
                            local_variables: Default::default(),
                        })
                    })
                    .map_err(map_engine_error)?;
                Ok(Empty {})
            }

            AuditAction::Forward => {
                let target = i64::from(req.forward_to);
                if target == 0 || target == user_id {
                    return Err(status_error("BAD_REQUEST", "invalid forward target"));
                }
                let resolver = WorkflowResolverRepo::new(&self.state.db);
                if !resolver.user_is_active(tenant_id, target).await? {
                    return Err(status_error(
                        "BAD_REQUEST",
                        "forward target user is unavailable",
                    ));
                }
                let task_repo = WorkflowTaskRepo::new(&self.state.db);
                let (assignee, pending, instance_id, node_id) =
                    task_repo.state(task_id, tenant_id).await?;
                if assignee != user_id || !pending {
                    return Err(status_error("FORBIDDEN", "not your pending task"));
                }
                store
                    .with_tx(|tx| {
                        engine.forward_task(
                            &flow_id_of(task_id),
                            &flow_id_of(user_id),
                            &flow_id_of(target),
                        )?;
                        // The engine's history sink does not record FORWARD.
                        let now = chrono::Utc::now();
                        tx.store().history().append(&rushwind_flow::HistoryEvent {
                            id: String::new(),
                            instance_id: flow_id_of(instance_id),
                            kind: rushwind_flow::EventType::TaskForwarded,
                            node_id: node_id.clone(),
                            task_id: flow_id_of(task_id),
                            actor_id: flow_id_of(user_id),
                            payload: rushwind_flow::Vars::new(),
                            created_at: now,
                        })?;
                        Ok(())
                    })
                    .map_err(map_engine_error)?;
                self.notifier().notify(
                    tenant_id,
                    &[target],
                    "您有被转办的任务",
                    "请登录系统查看待审批事项",
                );
                Ok(Empty {})
            }

            AuditAction::AddApprover => {
                let target = i64::from(req.additional_approver);
                if target == 0 || target == user_id {
                    return Err(status_error("BAD_REQUEST", "invalid additional approver"));
                }
                let resolver = WorkflowResolverRepo::new(&self.state.db);
                if !resolver.user_is_active(tenant_id, target).await? {
                    return Err(status_error(
                        "BAD_REQUEST",
                        "additional approver user is unavailable",
                    ));
                }
                let task_repo = WorkflowTaskRepo::new(&self.state.db);
                let (_, pending, instance_id, node_id) =
                    task_repo.state(task_id, tenant_id).await?;
                if !pending {
                    return Err(status_error("FORBIDDEN", "not your pending task"));
                }
                let created = store
                    .with_tx(|_tx| {
                        let tasks = engine.add_task_approvers(
                            &flow_id_of(task_id),
                            &flow_id_of(user_id),
                            &[flow_id_of(target)],
                        )?;
                        // The repo call is async; the transaction lives on the
                        // worker thread, so drive it there.
                        crate::admin::services::workflow_identity::blocking({
                            let db = self.state.db.clone();
                            let node_id = node_id.clone();
                            async move {
                                WorkflowLogRepo::new(&db)
                                    .create(
                                        tenant_id,
                                        user_id,
                                        instance_id,
                                        &node_id,
                                        workflow_log::LogAction::Forward,
                                        "加签：新增审批人",
                                    )
                                    .await
                            }
                        })
                        .map_err(|e| rushwind_flow::FlowError::Store(e.to_string()))?;
                        Ok(tasks
                            .iter()
                            .map(|t| {
                                crate::admin::data::flow_store::from_flow_id_or_zero(&t.assignee)
                            })
                            .filter(|id| *id != 0)
                            .collect::<Vec<_>>())
                    })
                    .map_err(map_engine_error)?;
                self.notifier().notify(
                    tenant_id,
                    &created,
                    "您有被加签的任务",
                    "请登录系统查看待审批事项",
                );
                Ok(Empty {})
            }
        }
    }

    // ===================== withdrawal =====================

    async fn withdraw_apply(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: WithdrawApplyRequest,
    ) -> Result<Empty, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        let instance_id = req.instance_id;
        if instance_id == 0 {
            return Err(status_error("BAD_REQUEST", "invalid parameter"));
        }
        // Read the pending assignees before the cascade cancels them: they
        // still have to be told.
        let pending = WorkflowTaskRepo::new(&self.state.db)
            .pending_assignees(tenant_id, instance_id)
            .await?;

        let engine = engine_of(&self.state)?;
        let store = store_of(&self.state);
        store
            .with_tx(|tx| {
                engine.withdraw(&flow_id_of(instance_id), &flow_id_of(user_id))?;
                // The engine's history sink does not record WITHDRAW.
                let now = chrono::Utc::now();
                tx.store().history().append(&rushwind_flow::HistoryEvent {
                    id: String::new(),
                    instance_id: flow_id_of(instance_id),
                    kind: rushwind_flow::EventType::ProcessEnded,
                    node_id: String::new(),
                    task_id: String::new(),
                    actor_id: flow_id_of(user_id),
                    payload: rushwind_flow::Vars::new(),
                    created_at: now,
                })?;
                Ok(())
            })
            .map_err(map_engine_error)?;

        self.notifier().notify(
            tenant_id,
            &pending,
            "待审批申请已被撤回",
            "申请人已撤回该申请，无需继续处理",
        );
        Ok(Empty {})
    }

    // ===================== views =====================

    async fn get_my_tasks(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetMyTasksRequest,
    ) -> Result<GetMyTasksResponse, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        let page = req.page.unwrap_or(1);
        let page_size = req.page_size.unwrap_or(10);
        let (items, total) = match ListType::try_from(req.list_type).unwrap_or(ListType::Pending) {
            ListType::Pending => {
                WorkflowTaskRepo::new(&self.state.db)
                    .list_pending_by_assignee(tenant_id, user_id, page, page_size)
                    .await?
            }
            ListType::Done => {
                WorkflowLogRepo::new(&self.state.db)
                    .list_by_actor(tenant_id, user_id, page, page_size)
                    .await?
            }
            ListType::Submitted => {
                WorkflowInstanceRepo::new(&self.state.db)
                    .list_by_creator(tenant_id, user_id, page, page_size)
                    .await?
            }
        };
        Ok(GetMyTasksResponse { items, total })
    }

    async fn get_task(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetTaskRequest,
    ) -> Result<GetTaskResponse, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        let log_repo = WorkflowLogRepo::new(&self.state.db);
        let instance_repo = WorkflowInstanceRepo::new(&self.state.db);

        // Instance view: the done/own-application rows carry no task id.
        if let Some(crate::proto::workflow::service::v1::get_task_request::QueryBy::InstanceId(
            instance_id,
        )) = req.query_by
        {
            let (creator, _, _) = instance_repo.meta(instance_id, tenant_id).await?;
            let logs = log_repo.list_by_instance(tenant_id, instance_id).await?;
            // Only the starter or somebody in the trail may look.
            let participant = creator == user_id
                || logs
                    .iter()
                    .any(|l| l.created_by == Some(user_id) && user_id != 0);
            if !participant {
                return Err(status_error(
                    "FORBIDDEN",
                    "not a participant of this instance",
                ));
            }
            let form_data = instance_repo.form_data(instance_id, tenant_id).await?;
            return Ok(GetTaskResponse {
                form_data: Some(form_data),
                logs,
                ..Default::default()
            });
        }

        let Some(crate::proto::workflow::service::v1::get_task_request::QueryBy::Id(task_id)) =
            req.query_by
        else {
            return Err(status_error("BAD_REQUEST", "id or instance_id is required"));
        };
        // Re-check ownership defensively: only the assignee sees a pending
        // task.
        let (row, instance_id) = WorkflowTaskRepo::new(&self.state.db)
            .detail_by_assignee(task_id, tenant_id, user_id)
            .await?;
        let logs = log_repo.list_by_instance(tenant_id, instance_id).await?;
        let form_data = instance_repo.form_data(instance_id, tenant_id).await?;
        Ok(GetTaskResponse {
            task: Some(crate::proto::workflow::service::v1::WorkflowTask {
                id: Some(row.id),
                node_id: row.node_id,
                assignee_user_id: row.assignee_user_id,
                task_status: row
                    .task_status
                    .as_deref()
                    .map(crate::admin::data::repos::task_status_from_db)
                    .map(|s| s as i32),
                tenant_id: row.tenant_id,
                created_by: row.created_by,
                updated_by: row.updated_by,
                created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
                updated_at: row.updated_at.and_then(crate::admin::state::datetime_to_ts),
                ..Default::default()
            }),
            logs,
            form_data: Some(form_data),
        })
    }

    // ===================== delegation =====================

    async fn set_workflow_delegation(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: crate::proto::workflow::service::v1::SetWorkflowDelegationRequest,
    ) -> Result<WorkflowDelegation, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        let data = require_data(req.data)?;
        let delegator = data.delegator_user_id.unwrap_or(0);
        let delegate = data.delegate_user_id.unwrap_or(0);
        if delegator == 0 || delegate == 0 {
            return Err(status_error(
                "BAD_REQUEST",
                "delegator and delegate user id required",
            ));
        }
        if delegator == delegate {
            return Err(status_error("BAD_REQUEST", "cannot delegate to self"));
        }
        // Only your own delegation.
        if delegator != user_id {
            return Err(status_error(
                "FORBIDDEN",
                "can only set delegation for yourself",
            ));
        }
        if !WorkflowResolverRepo::new(&self.state.db)
            .user_is_active(tenant_id, delegate)
            .await?
        {
            return Err(status_error("BAD_REQUEST", "delegate user is not active"));
        }
        let row = WorkflowDelegationRepo::new(&self.state.db)
            .upsert(tenant_id, user_id, delegator, delegate)
            .await?;
        Ok(row)
    }

    async fn list_workflow_delegation(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListWorkflowDelegationResponse, StatusError> {
        let (tenant_id, _) = caller_of(&ctx)?;
        let page = WorkflowDelegationRepo::new(&self.state.db)
            .list(tenant_id, Some(&req))
            .await?;
        Ok(page)
    }

    async fn delete_workflow_delegation(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteWorkflowDelegationRequest,
    ) -> Result<Empty, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        WorkflowDelegationRepo::new(&self.state.db)
            .delete(tenant_id, user_id, req.id)
            .await?;
        Ok(Empty {})
    }
}

impl WorkflowService {
    fn notifier(&self) -> Arc<crate::admin::services::workflow_engine::WorkflowNotifier> {
        Arc::clone(
            self.state
                .workflow_notifier
                .get()
                .expect("workflow notifier wired at bootstrap"),
        )
    }
}

/// The `WORKFLOW_INSTANCE` monthly quota gate.
///
/// Fail-open like the other quota gates: no plan, no quota row, or a metering
/// failure all let the submission through. Refusal happens only when a limit
/// exists and is already reached.
async fn check_instance_quota(state: &Arc<AppState>, tenant_id: i64) -> Result<(), StatusError> {
    // The tenant's plan quota row; any failure is fail-open.
    let Ok(Some(plan_id)) = crate::admin::data::sys_tenants::Entity::find_by_id(tenant_id)
        .one(&state.db)
        .await
        .map(|row| row.and_then(|t| t.plan_id))
    else {
        return Ok(());
    };
    let limit = crate::admin::data::sys_plan_quotas::Entity::find()
        .filter(crate::admin::data::sys_plan_quotas::Column::PlanId.eq(plan_id))
        .filter(crate::admin::data::sys_plan_quotas::Column::QuotaType.eq(QUOTA_TYPE))
        .one(&state.db)
        .await
        .ok()
        .flatten()
        .and_then(|q| q.quota_value);
    let Some(limit) = limit else {
        return Ok(());
    };
    let month_start = {
        use chrono::Datelike as _;
        let now = chrono::Utc::now();
        chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, now.year(), now.month(), 1, 0, 0, 0)
            .single()
            .map(|t| t.fixed_offset())
            .unwrap_or_else(crate::admin::data::now)
    };
    let current = WorkflowInstanceRepo::new(&state.db)
        .count_by_tenant_since(tenant_id, month_start)
        .await
        .unwrap_or(0);
    if current >= limit {
        crate::admin::services::notification_dispatch::notify_quota_rejected_async(
            state, tenant_id, QUOTA_TYPE, limit, current,
        )
        .await;
        return Err(status_error(
            "RESOURCE_EXHAUSTED",
            format!("quota {QUOTA_TYPE} exceeded: {current}/{limit}"),
        ));
    }
    Ok(())
}

/// Unused anchor: the proto status enum is referenced by the quota notice.
const _: fn(workflow_instance::InstanceStatus) = |_s| {};
/// Unused anchor: `Set` is used by the definition writer path.
const _: fn() = || {
    let _ = Set::<i64>(0);
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::data::{sys_users, workflow_definitions};
    use crate::testsupport::{ctx, file_db, schema};

    const LINEAR: &str = r#"{"version":2,"nodes":[
        {"id":"s","type":"START"},
        {"id":"t","type":"TASK","approvers":[{"type":"USER","id":2}]},
        {"id":"e","type":"END"}
    ],"edges":[
        {"from":"s","to":"t"},
        {"from":"t","to":"e"}
    ]}"#;

    async fn state(tag: &str) -> Arc<AppState> {
        let db = Arc::new(file_db(tag).await);
        schema(&db).await;
        for id in [1_i64, 2] {
            sys_users::Entity::insert(sys_users::ActiveModel {
                id: Set(id),
                tenant_id: Set(Some(1)),
                username: Set(format!("u{id}")),
                status: Set(Some("ON".to_owned())),
                ..Default::default()
            })
            .exec(&*db)
            .await
            .expect("insert user");
        }
        crate::testsupport::test_state_with_db((*db).clone()).await
    }

    async fn definition(state: &Arc<AppState>, status: &str) -> i64 {
        workflow_definitions::Entity::insert(workflow_definitions::ActiveModel {
            tenant_id: Set(Some(1)),
            code: Set(Some("leave".to_owned())),
            version: Set(Some(1)),
            node_config: Set(Some(LINEAR.to_owned())),
            definition_status: Set(Some(status.to_owned())),
            ..Default::default()
        })
        .exec(&state.db)
        .await
        .expect("insert definition")
        .last_insert_id
    }

    use crate::proto::gen::services::WorkflowServiceHandlers as _;

    fn service(state: &Arc<AppState>) -> WorkflowService {
        WorkflowService {
            state: Arc::clone(state),
        }
    }

    #[tokio::test]
    async fn a_definition_needs_a_tenant_context() {
        let state = state("wf_create_tenant").await;
        let err = service(&state)
            .create_workflow_definition(
                ctx(0, 1),
                CreateWorkflowDefinitionRequest {
                    data: Some(WorkflowDefinition {
                        code: Some("leave".to_owned()),
                        ..Default::default()
                    }),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 403);
    }

    #[tokio::test]
    async fn a_new_definition_takes_the_next_version() {
        let state = state("wf_create_version").await;
        let id = definition(&state, "DRAFT").await;
        let _ = id;
        let created = service(&state)
            .create_workflow_definition(
                ctx(1, 1),
                CreateWorkflowDefinitionRequest {
                    data: Some(WorkflowDefinition {
                        code: Some("leave".to_owned()),
                        node_config: Some(LINEAR.to_owned()),
                        ..Default::default()
                    }),
                },
            )
            .await
            .unwrap();
        assert_eq!(created.version, Some(2));
        assert_eq!(
            created.definition_status,
            Some(workflow_definition::DefinitionStatus::Draft as i32)
        );
    }

    #[tokio::test]
    async fn only_a_draft_can_be_edited() {
        let state = state("wf_edit_gate").await;
        let id = definition(&state, "ENABLED").await;
        let err = service(&state)
            .update_workflow_definition(
                ctx(1, 1),
                UpdateWorkflowDefinitionRequest {
                    id,
                    data: Some(WorkflowDefinition {
                        node_config: Some(LINEAR.to_owned()),
                        ..Default::default()
                    }),
                    update_mask: Some(pbjson_types::FieldMask {
                        paths: vec!["node_config".to_owned()],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
        assert!(err.message.contains("new version"));
    }

    #[tokio::test]
    async fn publishing_runs_the_validator() {
        let state = state("wf_publish").await;
        // Two end events and no start: the validator must refuse.
        let id = definition(&state, "DRAFT").await;
        let broken = r#"{"version":2,"nodes":[{"id":"e","type":"END"}],"edges":[]}"#;
        service(&state)
            .update_workflow_definition(
                ctx(1, 1),
                UpdateWorkflowDefinitionRequest {
                    id,
                    data: Some(WorkflowDefinition {
                        node_config: Some(broken.to_owned()),
                        ..Default::default()
                    }),
                    update_mask: Some(pbjson_types::FieldMask {
                        paths: vec!["node_config".to_owned()],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let err = service(&state)
            .update_workflow_definition(
                ctx(1, 1),
                UpdateWorkflowDefinitionRequest {
                    id,
                    data: Some(WorkflowDefinition {
                        definition_status: Some(
                            workflow_definition::DefinitionStatus::Enabled as i32,
                        ),
                        ..Default::default()
                    }),
                    update_mask: Some(pbjson_types::FieldMask {
                        paths: vec!["definition_status".to_owned()],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
        assert!(err.message.contains("invalid definition"));
    }

    #[tokio::test]
    async fn status_and_content_edits_do_not_mix() {
        let state = state("wf_mixed").await;
        let id = definition(&state, "DRAFT").await;
        let err = service(&state)
            .update_workflow_definition(
                ctx(1, 1),
                UpdateWorkflowDefinitionRequest {
                    id,
                    data: Some(WorkflowDefinition::default()),
                    update_mask: Some(pbjson_types::FieldMask {
                        paths: vec!["node_config".to_owned(), "definition_status".to_owned()],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
    }

    #[tokio::test]
    async fn submitting_requires_an_enabled_definition() {
        let state = state("wf_submit_gate").await;
        definition(&state, "DRAFT").await;
        let err = service(&state)
            .submit_apply(
                ctx(1, 1),
                SubmitApplyRequest {
                    code: "leave".to_owned(),
                    version: 1,
                    form_data: "{}".to_owned(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
        assert!(err.message.contains("not enabled"));
    }

    #[tokio::test]
    async fn an_unknown_definition_is_a_404() {
        let state = state("wf_submit_missing").await;
        let err = service(&state)
            .submit_apply(
                ctx(1, 1),
                SubmitApplyRequest {
                    code: "nope".to_owned(),
                    version: 1,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 404);
    }

    #[tokio::test]
    async fn a_submission_starts_a_task_for_the_approver() {
        let state = state("wf_submit_ok").await;
        definition(&state, "ENABLED").await;
        let response = service(&state)
            .submit_apply(
                ctx(1, 1),
                SubmitApplyRequest {
                    code: "leave".to_owned(),
                    version: 1,
                    form_data: r#"{"reason":"trip"}"#.to_owned(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(response.instance_id > 0);
        let tasks = WorkflowTaskRepo::new(&state.db)
            .list_pending_by_assignee(1, 2, 1, 10)
            .await
            .unwrap();
        assert_eq!(tasks.0.len(), 1);
    }

    #[tokio::test]
    async fn approving_finishes_the_instance() {
        let state = state("wf_approve").await;
        definition(&state, "ENABLED").await;
        let response = service(&state)
            .submit_apply(
                ctx(1, 1),
                SubmitApplyRequest {
                    code: "leave".to_owned(),
                    version: 1,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let (tasks, _) = WorkflowTaskRepo::new(&state.db)
            .list_pending_by_assignee(1, 2, 1, 10)
            .await
            .unwrap();
        service(&state)
            .audit_task(
                ctx(1, 2),
                AuditTaskRequest {
                    task_id: tasks[0].task_id.unwrap_or(0),
                    action: AuditAction::Approve as i32,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let status = WorkflowInstanceRepo::new(&state.db)
            .status(response.instance_id, 1)
            .await
            .unwrap();
        assert_eq!(
            status,
            crate::proto::workflow::service::v1::workflow_instance::InstanceStatus::Approved
        );
    }

    #[tokio::test]
    async fn somebody_else_cannot_approve() {
        let state = state("wf_foreign").await;
        definition(&state, "ENABLED").await;
        service(&state)
            .submit_apply(
                ctx(1, 1),
                SubmitApplyRequest {
                    code: "leave".to_owned(),
                    version: 1,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let (tasks, _) = WorkflowTaskRepo::new(&state.db)
            .list_pending_by_assignee(1, 2, 1, 10)
            .await
            .unwrap();
        let err = service(&state)
            .audit_task(
                ctx(1, 1),
                AuditTaskRequest {
                    task_id: tasks[0].task_id.unwrap_or(0),
                    action: AuditAction::Approve as i32,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 403);
    }

    #[tokio::test]
    async fn the_starter_can_withdraw() {
        let state = state("wf_withdraw").await;
        definition(&state, "ENABLED").await;
        let response = service(&state)
            .submit_apply(
                ctx(1, 1),
                SubmitApplyRequest {
                    code: "leave".to_owned(),
                    version: 1,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        service(&state)
            .withdraw_apply(
                ctx(1, 1),
                WithdrawApplyRequest {
                    instance_id: response.instance_id,
                },
            )
            .await
            .unwrap();
        let status = WorkflowInstanceRepo::new(&state.db)
            .status(response.instance_id, 1)
            .await
            .unwrap();
        assert_eq!(
            status,
            crate::proto::workflow::service::v1::workflow_instance::InstanceStatus::Withdrawn
        );
    }

    #[tokio::test]
    async fn a_delegation_cannot_point_at_itself() {
        let state = state("wf_delegation").await;
        let err = service(&state)
            .set_workflow_delegation(
                ctx(1, 1),
                crate::proto::workflow::service::v1::SetWorkflowDelegationRequest {
                    data: Some(WorkflowDelegation {
                        delegator_user_id: Some(1),
                        delegate_user_id: Some(1),
                        ..Default::default()
                    }),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
    }

    #[tokio::test]
    async fn a_delegation_needs_an_active_delegate() {
        let state = state("wf_delegation_missing").await;
        let err = service(&state)
            .set_workflow_delegation(
                ctx(1, 1),
                crate::proto::workflow::service::v1::SetWorkflowDelegationRequest {
                    data: Some(WorkflowDelegation {
                        delegator_user_id: Some(1),
                        delegate_user_id: Some(99),
                        ..Default::default()
                    }),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
    }
}
