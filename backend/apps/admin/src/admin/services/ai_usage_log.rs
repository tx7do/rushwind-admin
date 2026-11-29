//! AiUsageLogService — the usage ledger (read-only) + the current-month totals.

use std::sync::Arc;

use crate::admin::state::{AppState, StatusError};
use crate::proto::ai::service::v1::{AiUsageLog, ListAiUsageLogResponse, UsageSummaryResponse};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

fn log_proto(r: crate::admin::data::sys_ai_usage_logs::Model) -> AiUsageLog {
    AiUsageLog {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        provider_id: r.provider_id,
        conversation_id: r.conversation_id,
        user_id: r.user_id,
        model_name: r.model_name,
        prompt_tokens: r.prompt_tokens,
        completion_tokens: r.completion_tokens,
        total_tokens: r.total_tokens,
        duration_ms: r.duration_ms,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct AiUsageLogService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::AiUsageLogServiceHandlers for AiUsageLogService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListAiUsageLogResponse, StatusError> {
        let repo = crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListAiUsageLogResponse {
            items: rows.into_iter().map(log_proto).collect(),
            total: total as i64,
        })
    }

    async fn get_usage_summary(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<UsageSummaryResponse, StatusError> {
        // quota_configured: the quota face lands with the billing milestone; the ledger answers tokens/calls honestly for now.
        let (month_tokens, month_calls) =
            crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db)
                .month_summary()
                .await?;
        Ok(UsageSummaryResponse {
            month_tokens,
            month_calls,
            quota_configured: false,
            quota_limit: 0,
        })
    }
}
