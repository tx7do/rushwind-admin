//! BiDashboardRepo — tenant-scoped dashboard/screen/template rows;
//! code is unique per tenant, version is the optimistic-lock handle.
//! BiDashboardRevisionRepo — the version-snapshot thin repo: insert-only
//! (deletes cascade with the dashboard), three actions only.

use sea_orm::ActiveModelTrait;
use sea_orm::ColumnTrait;
use sea_orm::Condition;
use sea_orm::DatabaseConnection;
use sea_orm::EntityTrait;
use sea_orm::PaginatorTrait;
use sea_orm::QueryFilter;
use sea_orm::QueryOrder;
use sea_orm::QuerySelect;

use crate::admin::data::bi_dashboard_revisions as revision;
use crate::admin::data::bi_dashboards as entity;
use crate::admin::data::Viewer;
use crate::admin::state::{db_err, StatusError};

repo_shell!(tenant BiDashboardRepo, entity);

impl<'a> BiDashboardRepo<'a> {
    /// The scoped row lookup — tenant viewers see own-tenant rows only,
    /// platform/system viewers any named row; the registry resolves the
    /// axis and refuses an unidentified viewer outright.
    pub async fn find_scoped(&self, id: i64) -> Result<Option<entity::Model>, StatusError> {
        crate::privacy::find_by_id_scoped::<entity::Entity>(&self.viewer, id)?
            .filter(entity::Column::DeletedAt.is_null())
            .one(self.db)
            .await
            .map_err(db_err)
    }

    /// Code uniqueness within the tenant (business-side lookup anchor).
    pub async fn find_by_code(&self, code: &str) -> Result<Option<entity::Model>, StatusError> {
        crate::privacy::find_one_scoped::<entity::Entity>(
            &self.viewer,
            sea_orm::Condition::all()
                .add(entity::Column::DeletedAt.is_null())
                .add(entity::Column::Code.eq(code)),
        )?
        .one(self.db)
        .await
        .map_err(db_err)
    }
}

/// The version-snapshot thin repo: insert-only (deletes ride the main
/// table cascade) with exactly three actions — snapshot insert, paged
pub struct BiDashboardRevisionRepo<'a> {
    pub db: &'a DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> BiDashboardRevisionRepo<'a> {
    pub fn new(db: &'a DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    fn condition(&self) -> Result<Condition, StatusError> {
        let mut cond = Condition::all();
        if let Some(tenant) = crate::privacy::tenant_condition::<revision::Entity>(&self.viewer)? {
            cond = cond.add(tenant);
        }
        Ok(cond)
    }

    /// one snapshot row. The caller (the service layer) already holds the
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        tenant_id: Option<i64>,
        dashboard_id: i64,
        version: Option<u32>,
        name: Option<String>,
        payload: Option<String>,
        source: &str,
        created_by: i64,
    ) -> Result<(), StatusError> {
        revision::ActiveModel {
            tenant_id: sea_orm::Set(tenant_id),
            dashboard_id: sea_orm::Set(Some(dashboard_id)),
            version: sea_orm::Set(version),
            name: sea_orm::Set(name),
            payload: sea_orm::Set(payload),
            source: sea_orm::Set(Some(source.to_string())),
            created_by: sea_orm::Set(Some(created_by)),
            created_at: sea_orm::Set(Some(crate::admin::data::now())),
            updated_at: sea_orm::Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(self.db)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Paged snapshots by dashboard (newest first: version DESC, id DESC —
    pub async fn list_paged(
        &self,
        dashboard_id: i64,
        page: Option<u32>,
        page_size: Option<u32>,
    ) -> Result<(Vec<revision::Model>, u64), StatusError> {
        let page_no = page.filter(|p| *p > 0).unwrap_or(1);
        let size = page_size.filter(|s| *s > 0).unwrap_or(20);
        let base = revision::Entity::find()
            .filter(self.condition()?)
            .filter(revision::Column::DashboardId.eq(dashboard_id));
        let total = base.clone().count(self.db).await.map_err(db_err)?;
        let rows = base
            .order_by_desc(revision::Column::Version)
            .order_by_desc(revision::Column::Id)
            .offset((page_no - 1) as u64 * size as u64)
            .limit(size as u64)
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok((rows, total))
    }

    /// One snapshot (ownership checked on restore).
    pub async fn find_scoped(&self, id: i64) -> Result<Option<revision::Model>, StatusError> {
        revision::Entity::find_by_id(id)
            .filter(self.condition()?)
            .one(self.db)
            .await
            .map_err(db_err)
    }

    /// The cascade cleanup on main-table delete (SeaORM has no DB-level cascade; run explicitly in the delete flow).
    pub async fn delete_for_dashboard(&self, dashboard_id: i64) -> Result<(), StatusError> {
        revision::Entity::delete_many()
            .filter(revision::Column::DashboardId.eq(dashboard_id))
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}
