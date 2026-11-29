//! AI repos — provider (the tenant face) and usage-log (the platform ledger, read-only).

use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::ColumnTrait;
use sea_orm::Condition;
use sea_orm::DatabaseConnection;
use sea_orm::EntityTrait;
use sea_orm::QueryFilter;
use sea_orm::QuerySelect;

use crate::admin::data::sys_ai_providers as provider;
use crate::admin::data::sys_ai_usage_logs as usage;
use crate::admin::data::Viewer;
use crate::admin::state::{db_err, StatusError};

pub struct AiProviderRepo<'a> {
    pub db: &'a DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> AiProviderRepo<'a> {
    pub fn new(db: &'a DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    fn condition(&self) -> Condition {
        match self.viewer.tenant_scope() {
            Some(tid) => Condition::all().add(provider::Column::TenantId.eq(tid)),
            None => Condition::all(),
        }
    }

    pub async fn paged_list(
        &self,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<provider::Model>, u64), StatusError> {
        crate::admin::paging::fetch_paged(
            self.db,
            provider::Entity::find().filter(self.condition()),
            req,
        )
        .await
    }

    pub async fn find_scoped(&self, id: i64) -> Result<Option<provider::Model>, StatusError> {
        let mut query = provider::Entity::find_by_id(id);
        if let Some(tid) = self.viewer.tenant_scope() {
            query = query.filter(provider::Column::TenantId.eq(tid));
        }
        query.one(self.db).await.map_err(db_err)
    }

    /// The default provider (the send-chain data anchor).
    pub async fn find_default(&self) -> Result<Option<provider::Model>, StatusError> {
        let mut query = provider::Entity::find().filter(provider::Column::IsDefault.eq(true));
        if let Some(tid) = self.viewer.tenant_scope() {
            query = query.filter(provider::Column::TenantId.eq(tid));
        }
        query.one(self.db).await.map_err(db_err)
    }

    /// The chat-chain data predicate (the ownership gate): this tenant's
    /// providers plus platform-shared ones (tenant 0). The original chat
    /// chain fetched rows via `Viewer::system()` — any user could reference
    /// a foreign tenant's provider_id and burn its API key/quota. Chat's
    /// visibility rule is a deliberate superset (own tenant + platform
    pub async fn find_for_chat(
        &self,
        id: i64,
        tenant_id: i64,
    ) -> Result<Option<provider::Model>, StatusError> {
        provider::Entity::find_by_id(id)
            .filter(
                Condition::any()
                    .add(provider::Column::TenantId.eq(tenant_id))
                    .add(provider::Column::TenantId.eq(0)),
            )
            .one(self.db)
            .await
            .map_err(db_err)
    }

    /// The chat chain's default provider: the tenant default first, falling back to the platform-shared default.
    pub async fn find_default_for_chat(
        &self,
        tenant_id: i64,
    ) -> Result<Option<provider::Model>, StatusError> {
        let own = provider::Entity::find()
            .filter(provider::Column::IsDefault.eq(true))
            .filter(provider::Column::TenantId.eq(tenant_id))
            .one(self.db)
            .await
            .map_err(db_err)?;
        if own.is_some() || tenant_id == 0 {
            return Ok(own);
        }
        provider::Entity::find()
            .filter(provider::Column::IsDefault.eq(true))
            .filter(provider::Column::TenantId.eq(0))
            .one(self.db)
            .await
            .map_err(db_err)
    }
}

pub struct AiUsageLogRepo<'a> {
    pub db: &'a DatabaseConnection,
}

impl<'a> AiUsageLogRepo<'a> {
    pub fn new(db: &'a DatabaseConnection) -> Self {
        Self { db }
    }

    /// Ledger writes (the send chain books usage here).
    pub async fn insert(&self, row: usage::ActiveModel) -> Result<usage::Model, StatusError> {
        use sea_orm::ActiveModelTrait;
        row.insert(self.db).await.map_err(db_err)
    }

    pub async fn paged_list(
        &self,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<usage::Model>, u64), StatusError> {
        crate::admin::paging::fetch_paged(self.db, usage::Entity::find(), req).await
    }

    /// The current month's (UTC wall clock) usage totals: tokens and call counts.
    pub async fn month_summary(&self) -> Result<(u32, u32), StatusError> {
        use chrono::Datelike as _;
        let month_start = crate::admin::data::now()
            .date_naive()
            .with_day(1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|dt| dt.and_utc().fixed_offset())
            .unwrap_or_else(crate::admin::data::now);
        let row = usage::Entity::find()
            .filter(usage::Column::CreatedAt.gte(month_start))
            .select_only()
            .column_as(usage::Column::TotalTokens.sum(), "tokens")
            .column_as(usage::Column::Id.count(), "calls")
            .into_tuple::<(Option<i64>, i64)>()
            .one(self.db)
            .await
            .map_err(db_err)?;
        Ok(match row {
            Some((tokens, calls)) => (tokens.unwrap_or(0).max(0) as u32, calls.max(0) as u32),
            None => (0, 0),
        })
    }

    /// The tenant's monthly AI_TOKENS quota ceiling: tenant.plan_id → the
    pub async fn tenant_token_quota_limit(
        &self,
        tenant_id: i64,
    ) -> Result<Option<i64>, StatusError> {
        use sea_orm::QueryOrder as _;
        if tenant_id == 0 {
            return Ok(None);
        }
        let plan_id = crate::admin::data::sys_tenants::Entity::find_by_id(tenant_id)
            .one(self.db)
            .await
            .map_err(db_err)?
            .and_then(|t| t.plan_id);
        let Some(plan_id) = plan_id else {
            return Ok(None);
        };
        let quotas = crate::admin::data::sys_plan_quotas::Entity::find()
            .filter(crate::admin::data::sys_plan_quotas::Column::PlanId.eq(plan_id))
            .filter(crate::admin::data::sys_plan_quotas::Column::QuotaType.eq("AI_TOKENS"))
            .order_by_asc(crate::admin::data::sys_plan_quotas::Column::Id)
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok(quotas.into_iter().find_map(|q| q.quota_value))
    }

    /// A tenant's token total since monthStart (for the quota check; the
    pub async fn sum_tokens_by_tenant_since(
        &self,
        tenant_id: i64,
        month_start: DateTimeWithTimeZone,
    ) -> Result<u32, StatusError> {
        let row = usage::Entity::find()
            .filter(usage::Column::CreatedAt.gte(month_start))
            .filter(usage::Column::TenantId.eq(tenant_id))
            .select_only()
            .column_as(usage::Column::TotalTokens.sum(), "tokens")
            .into_tuple::<Option<i64>>()
            .one(self.db)
            .await
            .map_err(db_err)?;
        Ok(row.flatten().unwrap_or(0).max(0) as u32)
    }
}

pub struct AiConversationRepo<'a> {
    pub db: &'a DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> AiConversationRepo<'a> {
    pub fn new(db: &'a DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    fn condition(&self) -> Condition {
        match self.viewer.tenant_scope() {
            Some(tid) => Condition::all()
                .add(crate::admin::data::sys_ai_conversations::Column::TenantId.eq(tid)),
            None => Condition::all(),
        }
    }

    pub async fn paged_list(
        &self,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<crate::admin::data::sys_ai_conversations::Model>, u64), StatusError> {
        crate::admin::paging::fetch_paged(
            self.db,
            crate::admin::data::sys_ai_conversations::Entity::find().filter(self.condition()),
            req,
        )
        .await
    }

    pub async fn find_scoped(
        &self,
        id: i64,
    ) -> Result<Option<crate::admin::data::sys_ai_conversations::Model>, StatusError> {
        let mut query = crate::admin::data::sys_ai_conversations::Entity::find_by_id(id);
        if let Some(tid) = self.viewer.tenant_scope() {
            query =
                query.filter(crate::admin::data::sys_ai_conversations::Column::TenantId.eq(tid));
        }
        query.one(self.db).await.map_err(db_err)
    }
}

pub struct AiMessageRepo<'a> {
    pub db: &'a DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> AiMessageRepo<'a> {
    pub fn new(db: &'a DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    /// Messages belong to a tenant via their conversation (the message table has no tenant column).
    fn condition(&self) -> Condition {
        match self.viewer.tenant_scope() {
            Some(tid) => Condition::all()
                .add(crate::admin::data::sys_ai_conversations::Column::TenantId.eq(tid)),
            None => Condition::all(),
        }
    }

    pub async fn paged_list(
        &self,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<crate::admin::data::sys_ai_messages::Model>, u64), StatusError> {
        let conv_ids = crate::admin::data::sys_ai_conversations::Entity::find()
            .filter(self.condition())
            .select_only()
            .column(crate::admin::data::sys_ai_conversations::Column::Id)
            .into_tuple::<u32>()
            .all(self.db)
            .await
            .map_err(db_err)?;
        crate::admin::paging::fetch_paged(
            self.db,
            crate::admin::data::sys_ai_messages::Entity::find().filter(
                crate::admin::data::sys_ai_messages::Column::ConversationId.is_in(conv_ids),
            ),
            req,
        )
        .await
    }

    pub async fn find_scoped(
        &self,
        id: i64,
    ) -> Result<Option<crate::admin::data::sys_ai_messages::Model>, StatusError> {
        crate::admin::data::sys_ai_messages::Entity::find_by_id(id)
            .one(self.db)
            .await
            .map_err(db_err)
    }
}

/// The AI Agent version-snapshot thin repo: insert-only (deletes ride the
pub struct AiAgentRevisionRepo<'a> {
    pub db: &'a DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> AiAgentRevisionRepo<'a> {
    pub fn new(db: &'a DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    fn condition(&self) -> Condition {
        use crate::admin::data::sys_ai_agent_revisions as rev;
        match self.viewer.tenant_scope() {
            Some(tid) => Condition::all().add(rev::Column::TenantId.eq(tid)),
            None => Condition::all(),
        }
    }

    /// one snapshot row. tenant_id comes from the snapshotted app.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        tenant_id: Option<i64>,
        app_id: i64,
        graph: Option<String>,
        source: &str,
        created_by: i64,
    ) -> Result<(), StatusError> {
        use crate::admin::data::sys_ai_agent_revisions as rev;
        use sea_orm::ActiveModelTrait;
        use sea_orm::Set;
        rev::ActiveModel {
            tenant_id: Set(tenant_id),
            app_id: Set(Some(app_id)),
            graph: Set(graph),
            source: Set(Some(source.to_string())),
            created_by: Set(Some(created_by)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(self.db)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Paged snapshots by app (newest first: created_at DESC, id DESC).
    pub async fn list_paged(
        &self,
        app_id: i64,
        page: Option<u32>,
        page_size: Option<u32>,
    ) -> Result<(Vec<crate::admin::data::sys_ai_agent_revisions::Model>, u64), StatusError> {
        use crate::admin::data::sys_ai_agent_revisions as rev;
        use sea_orm::{PaginatorTrait, QueryOrder, QuerySelect};
        let page_no = page.filter(|p| *p > 0).unwrap_or(1);
        let size = page_size.filter(|s| *s > 0).unwrap_or(20);
        let base = rev::Entity::find()
            .filter(self.condition())
            .filter(rev::Column::AppId.eq(app_id));
        let total = base.clone().count(self.db).await.map_err(db_err)?;
        let rows = base
            .order_by_desc(rev::Column::CreatedAt)
            .order_by_desc(rev::Column::Id)
            .offset((page_no - 1) as u64 * size as u64)
            .limit(size as u64)
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok((rows, total))
    }

    /// One snapshot (ownership checked on restore).
    pub async fn find_scoped(
        &self,
        id: i64,
    ) -> Result<Option<crate::admin::data::sys_ai_agent_revisions::Model>, StatusError> {
        use crate::admin::data::sys_ai_agent_revisions as rev;
        rev::Entity::find_by_id(id)
            .filter(self.condition())
            .one(self.db)
            .await
            .map_err(db_err)
    }

    /// The cascade cleanup on main-table delete.
    pub async fn delete_for_app(&self, app_id: i64) -> Result<(), StatusError> {
        use crate::admin::data::sys_ai_agent_revisions as rev;
        use sea_orm::EntityTrait;
        rev::Entity::delete_many()
            .filter(rev::Column::AppId.eq(app_id))
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}
