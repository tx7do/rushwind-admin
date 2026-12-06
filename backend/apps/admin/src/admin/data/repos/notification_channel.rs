//! NotificationChannelRepo — the channel roster with all predicates
//! owned here (never ad-hoc in services). The table carries a plain
//! `tenant_id` column (channel tenant-ization) but deliberately no
//! viewer-driven policy: the async dispatch context has no viewer and
//! transactional mail reads the platform pool across tenants — the
//! tenant predicate is an explicit per-call argument.

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::admin::data::sys_notification_channels as entity;

repo_shell!(global NotificationChannelRepo, entity, "notification channel");

impl<'a> NotificationChannelRepo<'a> {
    /// The listing with the tenant scope pinned by the caller: `0` =
    /// everything (the platform view), a positive id = that tenant's own
    /// rows (the tenant-admin view).
    pub async fn paged_list_for_tenant(
        &self,
        tenant_id: i64,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<entity::Model>, u64), crate::admin::state::StatusError> {
        let query = if tenant_id > 0 {
            entity::Entity::find()
                .filter(entity::Column::TenantId.eq(tenant_id))
                .filter(entity::Column::DeletedAt.is_null())
        } else {
            entity::Entity::find().filter(entity::Column::DeletedAt.is_null())
        };
        crate::paging::fetch_paged(self.db, query, req).await
    }
}
