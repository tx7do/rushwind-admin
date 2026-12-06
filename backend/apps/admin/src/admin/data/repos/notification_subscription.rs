//! The notification-subscription repository: tenant-scoped reads/writes
//! over a table with no soft-delete column (hard delete), so it sits
//! outside the `repo_shell!` arms — the viewer predicate is hand-rolled
//! with the same semantics (tenant viewers constrained, platform/system
//! wide), plus the fan-out reads that never consult the viewer at all.

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::admin::data::sys_notification_subscriptions as subs;
use crate::admin::data::Viewer;
use crate::admin::state::{db_err, not_found, StatusError};

pub struct NotificationSubscriptionRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> NotificationSubscriptionRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    /// The tenancy predicate: tenant viewers see their own rows only;
    /// platform (tid 0) and system viewers see everything.
    fn condition(&self) -> sea_orm::Condition {
        match self.viewer.tenant_scope() {
            Some(tid) => sea_orm::Condition::all().add(subs::Column::TenantId.eq(tid)),
            None => sea_orm::Condition::all(),
        }
    }

    /// Paged listing over the PagingRequest contract: returns (rows, total).
    pub async fn paged_list(
        &self,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<subs::Model>, u64), StatusError> {
        crate::paging::fetch_paged(self.db, subs::Entity::find().filter(self.condition()), req)
            .await
    }

    /// The row by id under the viewer scope: 404 when absent or foreign.
    pub async fn get_scoped(&self, id: i64) -> Result<subs::Model, StatusError> {
        subs::Entity::find_by_id(id)
            .filter(self.condition())
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("notification subscription"))
    }

    /// Hard delete under the viewer scope (the table carries no tombstones).
    pub async fn delete_scoped(&self, id: i64) -> Result<(), StatusError> {
        subs::Entity::delete_many()
            .filter(self.condition().add(subs::Column::Id.eq(id)))
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}

/// The fan-out reads: explicit predicates, no viewer — the dispatch chain
/// runs under the system context and must reach every tenant's rows.
pub struct NotificationSubscriptionDispatchRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
}

impl<'a> NotificationSubscriptionDispatchRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }

    /// Every tenant's enabled rows for one event type (platform-level
    /// events). Callers run under the system context; a viewer context
    /// here would silently drop other tenants' rows.
    pub async fn list_enabled_by_event_type(
        &self,
        event_type: &str,
    ) -> Result<Vec<subs::Model>, StatusError> {
        subs::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(subs::Column::EventType.eq(event_type))
                    .add(subs::Column::IsEnabled.eq(true)),
            )
            .all(self.db)
            .await
            .map_err(db_err)
    }

    /// The same read pinned to one tenant (tenant-scoped events: tenant 5's
    /// plan expiry must not ring tenant 6's webhook). `tenant_id <= 0`
    /// answers an empty list — the platform itself has no plan or quota.
    pub async fn list_enabled_by_event_type_for_tenant(
        &self,
        tenant_id: i64,
        event_type: &str,
    ) -> Result<Vec<subs::Model>, StatusError> {
        if tenant_id <= 0 {
            return Ok(Vec::new());
        }
        subs::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(subs::Column::TenantId.eq(tenant_id))
                    .add(subs::Column::EventType.eq(event_type))
                    .add(subs::Column::IsEnabled.eq(true)),
            )
            .all(self.db)
            .await
            .map_err(db_err)
    }

    /// The live webhook account behind a subscription row: the referenced
    /// channel row's `webhook_url`, read at dispatch time (a subscription
    /// references the configuration, never a snapshot). Type mismatch or
    /// a deleted row errors out — the failure lands in the ledger, never
    /// a silent unsigned drop; an unconfigured URL is its own error.
    pub async fn webhook_account(
        db: &sea_orm::DatabaseConnection,
        channel_id: i64,
    ) -> Result<String, StatusError> {
        use crate::admin::data::sys_notification_channels as chan;
        let row = chan::Entity::find_by_id(channel_id)
            .one(db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| {
                crate::admin::state::status_error(
                    "BAD_REQUEST",
                    format!("channel [{channel_id}] not found"),
                )
            })?;
        if row.type_column.as_deref() != Some("WEBHOOK") {
            return Err(crate::admin::state::status_error(
                "BAD_REQUEST",
                format!(
                    "channel [{channel_id}] is a {} channel, not WEBHOOK",
                    row.type_column.as_deref().unwrap_or_default()
                ),
            ));
        }
        let url = row.webhook_url.unwrap_or_default();
        if url.trim().is_empty() {
            return Err(crate::admin::state::status_error(
                "BAD_REQUEST",
                format!("channel [{channel_id}] has no webhook_url configured"),
            ));
        }
        Ok(url)
    }
}
