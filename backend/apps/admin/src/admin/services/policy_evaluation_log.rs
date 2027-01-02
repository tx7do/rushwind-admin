//! PolicyEvaluationLogService — List/Get over
//! `sys_policy_evaluation_logs` (
//! module; lives in the permission module).

use std::sync::Arc;

use crate::admin::state::{db_err, not_found, AppState, StatusError};
use crate::proto::pagination::PagingRequest;
use crate::proto::permission::service::v1::{
    GetPolicyEvaluationLogRequest, ListPolicyEvaluationLogResponse, PolicyEvaluationLog,
};

fn log_proto(r: crate::admin::data::sys_policy_evaluation_logs::Model) -> PolicyEvaluationLog {
    PolicyEvaluationLog {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        user_id: r.user_id,
        membership_id: r.membership_id,
        permission_id: r.permission_id,
        policy_id: r.policy_id,
        request_path: r.request_path,
        request_method: r.request_method,
        result: r.result,
        effect_details: r.effect_details,
        scope_sql: r.scope_sql,
        ip_address: r.ip_address,
        trace_id: r.trace_id,
        evaluation_context: r.evaluation_context,
        log_hash: r.log_hash,
        signature: r.signature,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct PolicyEvaluationLogService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::PolicyEvaluationLogServiceHandlers
    for PolicyEvaluationLogService
{
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListPolicyEvaluationLogResponse, StatusError> {
        let repo =
            crate::admin::data::repos::AuditRepo::new(&self.state.db, crate::data::from_ctx(&ctx));
        let (rows, total) = repo.paged_policy_evaluation(&req).await?;
        Ok(ListPolicyEvaluationLogResponse {
            items: rows.into_iter().map(log_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetPolicyEvaluationLogRequest,
    ) -> Result<PolicyEvaluationLog, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::get_policy_evaluation_log_request::QueryBy
        );
        let viewer = crate::data::from_ctx(&ctx);
        let row = crate::privacy::find_by_id_scoped::<
            crate::admin::data::sys_policy_evaluation_logs::Entity,
        >(&viewer, id)?
        .one(&self.state.db)
        .await
        .map_err(db_err)?
        .ok_or_else(|| not_found("policy evaluation log"))?;
        Ok(log_proto(row))
    }
}
