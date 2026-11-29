//! AiQueryService — natural-language query (NL→SQL).
//!
//! The reference Ask chain is a security-critical face: NL→SQL generation
//! (with conversation history resolving references) + four guardrails
//! (read-only statements / a table whitelist / LIMIT clamping / a second
//! regex pass, plus a tenant-side tenant_id post-check that fails closed)
//! and execution in a read-only transaction. The guardrails' rigor IS the
//! injection defense — this repo declares an explicit NOT_IMPLEMENTED
//! boundary and will port the reference
//! ai_query_service.go (generateSQL / sanitizeSQLFor / executeReadOnly /
//! aiQueryTableWhitelist) in a dedicated milestone; the upload face shares
//! the same boundary semantics (UploadDocFile). The proto surface is
//! mounted — callers get a clean 501, not a 404.

use std::sync::Arc;

use crate::admin::state::{status_error, AppState, StatusError};
use crate::proto::ai::service::v1::{AskAiQueryRequest, AskAiQueryResponse};

pub struct AiQueryService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::AiQueryServiceHandlers for AiQueryService {
    async fn ask(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: AskAiQueryRequest,
    ) -> Result<AskAiQueryResponse, StatusError> {
        Err(status_error(
            "NOT_IMPLEMENTED",
            "nl2sql rides its own milestone: the read-only guard chain (whitelist tables / \
             limit clamp / statement read-only check / tenant post-filter) must land whole \
             before any generated sql executes",
        ))
    }
}
