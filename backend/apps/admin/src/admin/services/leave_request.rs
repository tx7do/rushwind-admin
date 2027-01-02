//! LeaveRequestService — the M4 demo business module wired end to end to the
//! workflow engine.
//!
//! The point is not leave itself but the wiring: the ticket is created
//! server-side, then submitted through the engine with `businessType` /
//! `businessId` filled by this service (the client cannot forge them), and the
//! engine's terminal callback writes the ticket status back. See
//! `workflow_engine` for the hook side.
//!
//! A failed submit leaves no dangling PENDING ticket: it is failed closed with
//! REJECTED and the instance id never lands.

use std::sync::Arc;

use chrono::{DateTime, Datelike as _, FixedOffset, TimeZone as _, Utc};

use crate::admin::data::repos::{
    ensure_leave_pending as ensure_pending, leave_to_proto as to_proto,
};
use crate::admin::data::repos::{
    leave_type_to_db, LeaveRequestRepo, WorkflowDefinitionRepo, WorkflowInstanceRepo,
    WorkflowResolverRepo,
};
use crate::admin::data::Viewer;
use crate::admin::state::{operator_of, status_error, AppState, StatusError};
use crate::proto::demo::service::v1::{
    ApplyLeaveRequest, ApplyLeaveResponse, DeleteLeaveRequestRequest, GetLeaveRequestRequest,
    LeaveRequest, LeaveStatus, LeaveType, ListLeaveRequestsResponse, WithdrawLeaveRequest,
};
use crate::proto::pagination::PagingRequest;
use crate::proto::workflow::service::v1::{
    SubmitApplyRequest, WithdrawApplyRequest, WorkflowDefinition,
};
use pbjson_types::Empty;

/// The business type the engine hooks dispatch on.
pub const BUSINESS_TYPE: &str = "leave";

/// The workflow definition the demo submits into.
const WORKFLOW_CODE: &str = "leave-demo";
/// The version of that definition (the seeded one).
const WORKFLOW_VERSION: i32 = 1;

/// The service.
pub struct LeaveRequestService {
    /// Shared application state.
    pub state: Arc<AppState>,
}

/// The caller's `(tenant, user)`.
fn caller_of(ctx: &rushwind_http_binding::ctx::RequestContext) -> Result<(i64, i64), StatusError> {
    let payload = operator_of(ctx)?;
    if payload.user_id == 0 {
        return Err(status_error("FORBIDDEN", "missing viewer context"));
    }
    Ok((payload.tenant_id, payload.user_id))
}

/// Midnight (local) of a timestamp's calendar day.
fn midnight(ts: &pbjson_types::Timestamp) -> Result<DateTime<FixedOffset>, StatusError> {
    let dt = crate::admin::state::ts_to_datetime(ts)
        .ok_or_else(|| status_error("BAD_REQUEST", "invalid date"))?;
    Utc.with_ymd_and_hms(dt.year(), dt.month(), dt.day(), 0, 0, 0)
        .single()
        .map(|t| t.fixed_offset())
        .ok_or_else(|| status_error("BAD_REQUEST", "invalid date"))
}

/// Inclusive calendar-day span between two midnights.
fn day_span(start: DateTime<FixedOffset>, end: DateTime<FixedOffset>) -> f64 {
    let days = (end - start).num_days() + 1;
    days as f64
}

#[async_trait::async_trait]
impl crate::proto::gen::services::LeaveRequestServiceHandlers for LeaveRequestService {
    async fn list_leave_requests(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListLeaveRequestsResponse, StatusError> {
        let (tenant_id, _) = caller_of(&ctx)?;
        let repo = LeaveRequestRepo::new(&self.state.db);
        let (rows, total) = repo.list(tenant_id, Some(&req)).await?;
        let items = name_them(&self.state, tenant_id, &rows).await;
        Ok(ListLeaveRequestsResponse { items, total })
    }

    async fn get_leave_request(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetLeaveRequestRequest,
    ) -> Result<LeaveRequest, StatusError> {
        let (tenant_id, _) = caller_of(&ctx)?;
        let repo = LeaveRequestRepo::new(&self.state.db);
        let row = repo.get(tenant_id, req.id).await?;
        Ok(
            name_them(&self.state, tenant_id, std::slice::from_ref(&row))
                .await
                .pop()
                .unwrap_or_else(|| to_proto(&row)),
        )
    }

    async fn apply_leave(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: ApplyLeaveRequest,
    ) -> Result<ApplyLeaveResponse, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        if tenant_id == 0 {
            return Err(status_error(
                "FORBIDDEN",
                "approval requires a tenant context: select a tenant first",
            ));
        }
        if req.reason.trim().is_empty() {
            return Err(status_error("BAD_REQUEST", "reason is required"));
        }
        let start_ts = req
            .start_date
            .as_ref()
            .ok_or_else(|| status_error("BAD_REQUEST", "start date is required"))?;
        let end_ts = req
            .end_date
            .as_ref()
            .ok_or_else(|| status_error("BAD_REQUEST", "end date is required"))?;
        let start = midnight(start_ts)?;
        let end = midnight(end_ts)?;
        if end < start {
            return Err(status_error("BAD_REQUEST", "end date is before start date"));
        }
        let days = day_span(start, end);
        // A year and a day is the ceiling: beyond it a ticket is a typo.
        if days > 366.0 {
            return Err(status_error("BAD_REQUEST", "invalid date range"));
        }

        // The demo definition is bootstrapped on the first apply per tenant. A
        // failure is logged, not fatal: the submit itself then reports the
        // accurate reason (a missing definition is a 404 from the engine).
        if let Err(e) = ensure_definition(&self.state, tenant_id, user_id).await {
            tracing::error!(error = ?e, "leave: definition bootstrap failed");
        }

        // The ticket lands first: the engine needs its id as the business key,
        // and a submit failure must leave a record behind.
        let repo = LeaveRequestRepo::new(&self.state.db);
        let id = repo
            .create(tenant_id, user_id, &req, start, end, days)
            .await?;

        let outcome = submit_into_engine(&self.state, &ctx, tenant_id, user_id, id, &req).await;
        let instance_id = match outcome {
            Ok(v) => v,
            Err(e) => {
                // Fail closed: no instance id, and the ticket does not linger
                // as PENDING waiting for an approval that will never come.
                let _ = repo
                    .update_status_by_id(tenant_id, id, LeaveStatus::Rejected)
                    .await;
                return Err(e);
            }
        };
        repo.set_instance_id(tenant_id, id, instance_id).await?;
        // Self-approval settles the instance inside the submit, before the
        // instance id lands — the terminal callback then finds no ticket and
        // skips. This is the one window to reconcile that.
        reconcile_terminal(&self.state, tenant_id, id, instance_id).await;
        Ok(ApplyLeaveResponse { id, instance_id })
    }

    async fn withdraw_leave(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: WithdrawLeaveRequest,
    ) -> Result<Empty, StatusError> {
        let (tenant_id, user_id) = caller_of(&ctx)?;
        let repo = LeaveRequestRepo::new(&self.state.db);
        let row = repo.get(tenant_id, req.id).await?;
        ensure_pending(&row)?;
        if row.created_by != Some(user_id) {
            return Err(status_error("FORBIDDEN", "only the applicant may withdraw"));
        }
        let instance_id = row
            .instance_id
            .filter(|v| *v != 0)
            .ok_or_else(|| status_error("CONFLICT", "ticket has no workflow instance"))?;

        // The engine settles the instance (and its own notification fan-out);
        // the ticket status is the business-side mirror.
        crate::proto::gen::services::WorkflowServiceHandlers::withdraw_apply(
            &crate::admin::services::WorkflowService {
                state: Arc::clone(&self.state),
            },
            ctx,
            WithdrawApplyRequest { instance_id },
        )
        .await?;

        repo.update_status_by_id(tenant_id, req.id, LeaveStatus::Withdrawn)
            .await?;
        Ok(Empty {})
    }

    async fn delete_leave_request(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteLeaveRequestRequest,
    ) -> Result<Empty, StatusError> {
        let (tenant_id, _) = caller_of(&ctx)?;
        let repo = LeaveRequestRepo::new(&self.state.db);
        // An approved ticket is a settled fact (leave may already be deducted
        // downstream); PENDING/REJECTED/WITHDRAWN are all cleanable traces.
        let row = repo.get(tenant_id, req.id).await?;
        if row.status.as_deref() == Some("APPROVED") {
            return Err(status_error(
                "BAD_REQUEST",
                "approved ticket cannot be deleted",
            ));
        }
        repo.delete(tenant_id, req.id).await?;
        Ok(Empty {})
    }
}

/// The submit leg: fills `businessType`/`businessId` server-side and starts
/// the instance, returning its id.
async fn submit_into_engine(
    state: &Arc<AppState>,
    ctx: &rushwind_http_binding::ctx::RequestContext,
    _tenant_id: i64,
    _user_id: i64,
    id: i64,
    req: &ApplyLeaveRequest,
) -> Result<i64, StatusError> {
    // The form is a snapshot of the ticket: the approver sees exactly these
    // fields in the task detail, so the shape matches the seed's form_schema.
    let kind = leave_type_to_db(req.leave_type()).unwrap_or_else(|| "PERSONAL".to_owned());
    let day = |ts: &pbjson_types::Timestamp| {
        chrono::DateTime::from_timestamp(ts.seconds, 0)
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    };
    let days = match (req.start_date.as_ref(), req.end_date.as_ref()) {
        (Some(a), Some(b)) => (b.seconds - a.seconds) / 86_400 + 1,
        _ => 1,
    };
    let form = serde_json::json!({
        "business": "请假申请",
        "leaveType": kind,
        "startDate": req.start_date.as_ref().map(day).unwrap_or_default(),
        "endDate": req.end_date.as_ref().map(day).unwrap_or_default(),
        "days": days,
        "reason": req.reason,
        "requestId": id,
    });
    let response = crate::proto::gen::services::WorkflowServiceHandlers::submit_apply(
        &crate::admin::services::WorkflowService {
            state: Arc::clone(state),
        },
        ctx.clone(),
        SubmitApplyRequest {
            code: WORKFLOW_CODE.to_owned(),
            version: WORKFLOW_VERSION,
            form_data: form.to_string(),
            business_type: Some(BUSINESS_TYPE.to_owned()),
            business_id: Some(id),
        },
    )
    .await?;
    Ok(response.instance_id)
}

/// Renders rows to proto with `applicant_name` resolved (a batch lookup; a
/// failed lookup only leaves the name empty, it never fails the read).
async fn name_them(
    state: &Arc<AppState>,
    tenant_id: i64,
    rows: &[crate::admin::data::sys_leave_requests::Model],
) -> Vec<LeaveRequest> {
    let ids: Vec<i64> = rows.iter().filter_map(|r| r.created_by).collect();
    let names = WorkflowResolverRepo::new(&state.db)
        .resolve_usernames(tenant_id, &ids)
        .await
        .unwrap_or_default();
    rows.iter()
        .map(|row| {
            let mut item = to_proto(row);
            if let Some(name) = row.created_by.and_then(|id| names.get(&id)) {
                item.applicant_name = Some(name.clone());
            }
            item
        })
        .collect()
}

/// Post-submit reconciliation: when the instance already ended (self-approval
/// runs to completion inside `submit_apply`), write the terminal status back
/// to the ticket — the callback could not. Idempotent: the write only lands on
/// a PENDING ticket, the same UPDATE the callback uses.
async fn reconcile_terminal(state: &Arc<AppState>, tenant_id: i64, id: i64, instance_id: i64) {
    let Ok(status) = WorkflowInstanceRepo::new(&state.db)
        .status(instance_id, tenant_id)
        .await
    else {
        return;
    };
    let Some(settled) = status_of(status) else {
        return; // still running: the callback owns the write-back
    };
    if let Err(e) = LeaveRequestRepo::new(&state.db)
        .update_status_by_id(tenant_id, id, settled)
        .await
    {
        tracing::error!(error = ?e, "leave reconcile: status write failed");
    }
}

/// The ticket status an instance terminal maps to; `None` while it runs.
fn status_of(
    status: crate::proto::workflow::service::v1::workflow_instance::InstanceStatus,
) -> Option<LeaveStatus> {
    use crate::proto::workflow::service::v1::workflow_instance::InstanceStatus as I;
    match status {
        I::Approved => Some(LeaveStatus::Approved),
        I::Rejected => Some(LeaveStatus::Rejected),
        I::Withdrawn => Some(LeaveStatus::Withdrawn),
        I::Pending | I::Suspended => None,
    }
}

/// The tenant-manager role code the bootstrapped definition prefers.
const TENANT_MANAGER_ROLE: &str = "tenant:manager";

/// Bootstraps the demo definition once per tenant (any existing version 1 is
/// left alone — a tenant's own shape is a decision, not a gap).
///
/// Straight through the repo rather than the service: the service entry point
/// forces DRAFT (the publishing gate), but the demo must run on the very first
/// apply. The approver defaults to the tenant-manager *role* — a demo cannot
/// assume an org chart — and falls back to LEADER; both failing leaves the
/// submit failing visibly ("no approver"), which the designer can fix.
async fn ensure_definition(
    state: &Arc<AppState>,
    tenant_id: i64,
    user_id: i64,
) -> Result<(), StatusError> {
    // A tenant-scoped viewer: repo reads resolve the tenant scope from it, and
    // a system viewer carries none.
    let viewer = Viewer {
        tenancy: rushwind_storage::Tenancy::Tenant(tenant_id),
        range: rushwind_storage::DataRange::All,
        actor_id: Some(user_id),
        ..Viewer::default()
    };
    let repo = WorkflowDefinitionRepo::new(&state.db, viewer);
    if repo
        .get_by_code_version(WORKFLOW_CODE, WORKFLOW_VERSION)
        .await
        .is_ok()
    {
        return Ok(());
    }
    let role_id = WorkflowResolverRepo::new(&state.db)
        .resolve_role_id_by_code(tenant_id, TENANT_MANAGER_ROLE)
        .await
        .unwrap_or(0);
    let rule = if role_id > 0 {
        serde_json::json!({"type": "ROLE", "code": role_id.to_string()})
    } else {
        serde_json::json!({"type": "LEADER"})
    };
    // The windjson shape the engine parses: `version: 2` and `approvers` with
    // `type` + `id`/`code` (the designer's `approver.rules` wrapper is not
    // part of it). ROLE rules resolve by id, so the code is the id here.
    let node_config = serde_json::json!({
        "version": 2,
        "key": WORKFLOW_CODE,
        "name": "请假申请",
        "nodes": [
            {"id": "start", "type": "START", "name": "提交"},
            {
                "id": "approve", "type": "TASK", "name": "审批",
                "approvers": [rule], "strategy": "ANY",
            },
            {"id": "end", "type": "END"},
        ],
        "edges": [
            {"from": "start", "to": "approve"},
            {"from": "approve", "to": "end"},
        ],
    });
    let form_schema = serde_json::json!([
        {"key": "leaveType", "label": "请假类型", "type": "select",
         "options": ["PERSONAL", "ANNUAL", "SICK", "COMPENSATORY"], "required": true},
        {"key": "startDate", "label": "开始日期", "type": "date", "required": true},
        {"key": "endDate", "label": "结束日期", "type": "date", "required": true},
        {"key": "reason", "label": "请假事由", "type": "textarea", "required": true},
    ]);
    let mut data = WorkflowDefinition {
        code: Some(WORKFLOW_CODE.to_owned()),
        version: Some(WORKFLOW_VERSION),
        node_config: Some(node_config.to_string()),
        form_schema: Some(form_schema.to_string()),
        definition_status: Some(
            crate::proto::workflow::service::v1::workflow_definition::DefinitionStatus::Enabled
                as i32,
        ),
        tenant_id: Some(tenant_id),
        created_by: Some(user_id),
        remark: Some(
            "LEAVE demo 自举定义：首次请假申请时自动创建（租户管理员审批，可在设计器改造）"
                .to_owned(),
        ),
        ..Default::default()
    };
    data.updated_by = Some(user_id);
    // A concurrent first apply may win the unique key: the submit's own
    // lookup then gives the accurate verdict, so a duplicate is not fatal.
    if let Err(e) = repo.create(&data, WORKFLOW_VERSION, user_id).await {
        if e.status != 409 && e.status != 500 {
            return Err(e);
        }
    }
    Ok(())
}

/// Unused anchor: the `Viewer` import keeps the repo convention visible.
const _: fn() -> Viewer = Viewer::system;

/// Unused anchor: `LeaveType` is referenced only through the proto accessor.
const _: fn(LeaveType) = |_t| {};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::data::repos::WorkflowTaskRepo;
    use crate::admin::data::{sys_roles, sys_user_roles, sys_users, workflow_definitions};
    use crate::proto::gen::services::{
        LeaveRequestServiceHandlers as _, WorkflowServiceHandlers as _,
    };
    use crate::testsupport::{ctx, file_db, schema, test_state_with_db};
    use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};

    async fn state(tag: &str) -> Arc<AppState> {
        let db = file_db(tag).await;
        schema(&db).await;
        for id in [1_i64, 2] {
            sys_users::Entity::insert(sys_users::ActiveModel {
                id: Set(id),
                tenant_id: Set(Some(1)),
                username: Set(format!("u{id}")),
                status: Set(Some("ON".to_owned())),
                ..Default::default()
            })
            .exec(&db)
            .await
            .expect("insert user");
        }
        // The tenant-manager role the bootstrapped definition targets (user 2).
        sys_roles::Entity::insert(sys_roles::ActiveModel {
            id: Set(1),
            tenant_id: Set(Some(1)),
            name: Set("租户管理员".to_owned()),
            code: Set("tenant:manager".to_owned()),
            ..Default::default()
        })
        .exec(&db)
        .await
        .expect("insert role");
        sys_user_roles::Entity::insert(sys_user_roles::ActiveModel {
            id: Set(1),
            tenant_id: Set(Some(1)),
            user_id: Set(Some(2)),
            role_id: Set(Some(1)),
            status: Set(Some("ACTIVE".to_owned())),
            ..Default::default()
        })
        .exec(&db)
        .await
        .expect("insert user role");
        // No definition: the service bootstraps its own on the first apply.
        test_state_with_db(db).await
    }

    fn service(state: &Arc<AppState>) -> LeaveRequestService {
        LeaveRequestService {
            state: Arc::clone(state),
        }
    }

    fn day(offset: i64) -> pbjson_types::Timestamp {
        pbjson_types::Timestamp {
            seconds: 1_800_000_000 + offset * 86_400,
            nanos: 0,
        }
    }

    fn apply() -> ApplyLeaveRequest {
        ApplyLeaveRequest {
            leave_type: LeaveType::Annual as i32,
            start_date: Some(day(0)),
            end_date: Some(day(1)),
            reason: "trip".to_owned(),
        }
    }

    #[tokio::test]
    async fn a_ticket_counts_its_calendar_days_inclusively() {
        let state = state("leave_days").await;
        let response = service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        let row = LeaveRequestRepo::new(&state.db)
            .get(1, response.id)
            .await
            .unwrap();
        assert_eq!(row.days, 2.0);
        assert_eq!(row.status.as_deref(), Some("PENDING"));
        assert_eq!(row.instance_id, Some(response.instance_id));
    }

    #[tokio::test]
    async fn the_definition_is_bootstrapped_once() {
        let state = state("leave_bootstrap").await;
        service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        let rows = workflow_definitions::Entity::find()
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "the bootstrap must not duplicate");
        assert_eq!(rows[0].definition_status.as_deref(), Some("ENABLED"));
    }

    #[tokio::test]
    async fn a_self_approving_definition_settles_on_submit() {
        let state = state("leave_self").await;
        // Applicant 1 is the approver: the instance ends inside the submit,
        // before the instance id lands, so the callback cannot write back.
        service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        // Rewrite the bootstrapped definition to route to the applicant.
        let row = workflow_definitions::Entity::find()
            .one(&state.db)
            .await
            .unwrap()
            .unwrap();
        let mut config: serde_json::Value =
            serde_json::from_str(row.node_config.as_deref().unwrap()).unwrap();
        config["nodes"][1]["approvers"] = serde_json::json!([{"type": "USER", "id": 1}]);
        let mut active: workflow_definitions::ActiveModel = row.into();
        active.node_config = Set(Some(config.to_string()));
        active.update(&state.db).await.unwrap();

        let response = service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        let row = LeaveRequestRepo::new(&state.db)
            .get(1, response.id)
            .await
            .unwrap();
        assert_eq!(row.status.as_deref(), Some("APPROVED"));
    }

    #[tokio::test]
    async fn an_inverted_span_is_refused() {
        let state = state("leave_inverted").await;
        let mut req = apply();
        req.start_date = Some(day(5));
        req.end_date = Some(day(1));
        let err = service(&state)
            .apply_leave(ctx(1, 1), req)
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
    }

    #[tokio::test]
    async fn a_reason_is_required() {
        let state = state("leave_reason").await;
        let mut req = apply();
        req.reason = "  ".to_owned();
        let err = service(&state)
            .apply_leave(ctx(1, 1), req)
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
    }

    #[tokio::test]
    async fn approval_settles_the_ticket_through_the_hook() {
        let state = state("leave_approve").await;
        let response = service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        let (tasks, _) = WorkflowTaskRepo::new(&state.db)
            .list_pending_by_assignee(1, 2, 1, 10)
            .await
            .unwrap();
        crate::admin::services::WorkflowService {
            state: Arc::clone(&state),
        }
        .audit_task(
            ctx(1, 2),
            crate::proto::workflow::service::v1::AuditTaskRequest {
                task_id: tasks[0].task_id.unwrap_or(0),
                action: crate::proto::workflow::service::v1::AuditAction::Approve as i32,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        // The hook runs on its own thread: wait for the write.
        let repo = LeaveRequestRepo::new(&state.db);
        let mut settled = None;
        for _ in 0..50 {
            let row = repo.get(1, response.id).await.unwrap();
            if row.status.as_deref() == Some("APPROVED") {
                settled = Some(row);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(settled.is_some(), "the hook never settled the ticket");
    }

    #[tokio::test]
    async fn only_the_applicant_may_withdraw() {
        let state = state("leave_withdraw").await;
        let response = service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        let err = service(&state)
            .withdraw_leave(ctx(1, 2), WithdrawLeaveRequest { id: response.id })
            .await
            .unwrap_err();
        assert_eq!(err.status, 403);
        if let Err(e) = service(&state)
            .withdraw_leave(ctx(1, 1), WithdrawLeaveRequest { id: response.id })
            .await
        {
            panic!("withdraw failed: {e:?}");
        }
        let row = LeaveRequestRepo::new(&state.db)
            .get(1, response.id)
            .await
            .unwrap();
        assert_eq!(row.status.as_deref(), Some("WITHDRAWN"));
    }

    #[tokio::test]
    async fn an_approved_ticket_cannot_be_deleted() {
        let state = state("leave_delete").await;
        let response = service(&state)
            .apply_leave(ctx(1, 1), apply())
            .await
            .unwrap();
        // Approve it through the engine, then try to delete.
        let (tasks, _) = WorkflowTaskRepo::new(&state.db)
            .list_pending_by_assignee(1, 2, 1, 10)
            .await
            .unwrap();
        crate::admin::services::WorkflowService {
            state: Arc::clone(&state),
        }
        .audit_task(
            ctx(1, 2),
            crate::proto::workflow::service::v1::AuditTaskRequest {
                task_id: tasks[0].task_id.unwrap_or(0),
                action: crate::proto::workflow::service::v1::AuditAction::Approve as i32,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        for _ in 0..50 {
            let row = LeaveRequestRepo::new(&state.db)
                .get(1, response.id)
                .await
                .unwrap();
            if row.status.as_deref() == Some("APPROVED") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let err = service(&state)
            .delete_leave_request(ctx(1, 1), DeleteLeaveRequestRequest { id: response.id })
            .await
            .unwrap_err();
        assert_eq!(err.status, 400);
    }
}
