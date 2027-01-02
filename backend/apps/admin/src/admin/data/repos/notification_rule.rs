//! NotificationRuleRepo — event → channel + channel parameters + audience.
//!
//! One table plays two roles by `tenant_id`: 0 = platform routing rule
//! (built-in events resolved by SendDirect), >0 = tenant subscription rule
//! (business events fanned out per rule). The audience columns are the
//! collapsed subscription entity — dispatch treats a rule exactly like the
//! old subscription row.
//!
//! The viewer predicate is hand-rolled rather than `repo_shell!`: platform
//! rules (tid 0) must stay visible to tenant viewers so a tenant can point
//! its own rule at the same event, while tenant rules stay private.

use sea_orm::sea_query::SimpleExpr;
use sea_orm::{ColumnTrait, EntityTrait, ExprTrait, QueryFilter};

use crate::admin::data::sys_notification_rules as entity;
use crate::admin::data::Viewer;
use crate::admin::state::{db_err, not_found, StatusError};

pub struct NotificationRuleRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> NotificationRuleRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    /// Tenant viewers see their own rows plus the platform's; platform
    /// (tid 0) and system viewers see everything.
    fn condition(&self) -> Result<sea_orm::Condition, StatusError> {
        let mut cond = sea_orm::Condition::all();
        // Tenant viewers also see the platform's rows (tenant 0 / NULL) —
        // the rule registry shares platform rules downward; the raw id
        // is the tenant_id_of shape because the strict guard conjunction
        // cannot express the OR.
        if let Some(tid) = crate::privacy::tenant_id_of(&self.viewer) {
            cond = cond.add(
                SimpleExpr::from(entity::Column::TenantId.eq(tid))
                    .or(entity::Column::TenantId.is_null())
                    .or(entity::Column::TenantId.eq(0)),
            );
        }
        Ok(cond)
    }

    /// Paged listing over the PagingRequest contract: returns (rows, total).
    pub async fn paged_list(
        &self,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<entity::Model>, u64), StatusError> {
        crate::paging::fetch_paged(
            self.db,
            entity::Entity::find().filter(self.condition()?),
            req,
        )
        .await
    }

    /// The row by id under the viewer scope: 404 when absent or foreign.
    pub async fn get_scoped(&self, id: i64) -> Result<entity::Model, StatusError> {
        entity::Entity::find_by_id(id)
            .filter(self.condition()?)
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("notification rule"))
    }

    /// Soft delete under the viewer scope (the table carries tombstones).
    pub async fn delete_scoped(&self, id: i64) -> Result<(), StatusError> {
        entity::Entity::delete_many()
            .filter(self.condition()?.add(entity::Column::Id.eq(id)))
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// The platform routing rule for one event (`tenant_id` 0/null) — the
    /// SendDirect lookup; the old unique event_type key became ambiguous
    /// once tenant rules share the table, so the platform scope is explicit.
    pub async fn find_platform_by_event_type(
        &self,
        event_type: &str,
    ) -> Result<Option<entity::Model>, StatusError> {
        entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::EventType.eq(event_type))
                    .add(
                        SimpleExpr::from(entity::Column::TenantId.eq(0))
                            .or(entity::Column::TenantId.is_null()),
                    ),
            )
            .one(self.db)
            .await
            .map_err(db_err)
    }

    /// Fan-out read for platform-level events: every tenant's enabled rows.
    /// Runs under the system context — a viewer here would drop other
    /// tenants' rows.
    pub async fn list_enabled_by_event_type(
        &self,
        event_type: &str,
    ) -> Result<Vec<entity::Model>, StatusError> {
        entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::EventType.eq(event_type))
                    .add(entity::Column::IsEnabled.eq(true)),
            )
            .all(self.db)
            .await
            .map_err(db_err)
    }

    /// The same read pinned to one tenant (tenant 5's plan expiry must not
    /// ring tenant 6's webhook). `tenant_id <= 0` answers an empty list —
    /// the platform itself has no plan or quota.
    pub async fn list_enabled_by_event_type_for_tenant(
        &self,
        tenant_id: i64,
        event_type: &str,
    ) -> Result<Vec<entity::Model>, StatusError> {
        if tenant_id <= 0 {
            return Ok(Vec::new());
        }
        entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::EventType.eq(event_type))
                    .add(entity::Column::IsEnabled.eq(true)),
            )
            .all(self.db)
            .await
            .map_err(db_err)
    }

    /// The live webhook account behind a WEBHOOK rule: the rule's own
    /// `webhook_url`, or — when the rule carries none — the referenced
    /// channel row's, read at dispatch time (never a snapshot). Type
    /// mismatch or a deleted row errors out: the failure lands in the
    /// ledger, never a silent unsigned drop.
    pub async fn webhook_target(&self, rule: &entity::Model) -> Result<String, StatusError> {
        if let Some(url) = rule.webhook_url.as_deref() {
            if !url.trim().is_empty() {
                return Ok(url.to_string());
            }
        }
        let channel_id = rule.channel_id.unwrap_or(0);
        if channel_id == 0 {
            return Err(crate::admin::state::status_error(
                "BAD_REQUEST",
                "the rule has no webhook_url and references no channel",
            ));
        }
        use crate::admin::data::sys_notification_channels as chan;
        let row = chan::Entity::find_by_id(channel_id)
            .one(self.db)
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
