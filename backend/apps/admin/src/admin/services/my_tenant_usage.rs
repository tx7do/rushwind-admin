//! MyTenantUsageService — the tenant's self-service usage: a tenant admin
//! sees this tenant's plan usage and quotas. Complements
//! TenantService.GetUsage (platform admins query any tenant by id) — this
//! service pins the tenant id to the operator's own and accepts no client
//! parameter.
//!
//! Why it exists: once hard quota limits land, a tenant user hitting 403
//! plan quota exceeded needs somewhere to see "how much used / what the
//! ceiling is" — an error with no explanation is a dead end.

use std::sync::Arc;

use crate::admin::state::{operator_of, AppState, StatusError};
use crate::proto::identity::service::v1::TenantUsage;
use pbjson_types::Empty;

pub struct MyTenantUsageService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::MyTenantUsageServiceHandlers for MyTenantUsageService {
    /// Answers the current operator's tenant usage and quotas. Platform users
    /// (tenantId==0) have no plan semantics and get an empty Usage (the
    async fn get_my_tenant_usage(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<TenantUsage, StatusError> {
        let payload = operator_of(&ctx)?;
        let tenant_id = payload.tenant_id;
        if tenant_id == 0 {
            return Ok(TenantUsage {
                tenant_id: 0,
                ..Default::default()
            });
        }
        super::tenant::usage_for(&self.state, tenant_id).await
    }
}
