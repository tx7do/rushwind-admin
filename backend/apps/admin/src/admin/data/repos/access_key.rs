//! AccessKeyRepo — tenant-scoped queries with
//! all predicates owned here (never ad-hoc in services).

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::admin::data::sys_access_keys as entity;
use crate::admin::state::{db_err, not_found, StatusError};

repo_shell!(tenant AccessKeyRepo, entity);

impl<'a> AccessKeyRepo<'a> {
    pub async fn get_by_id(&self, id: i64) -> Result<entity::Model, StatusError> {
        crate::privacy::find_by_id_scoped::<entity::Entity>(&self.viewer, id)?
            .filter(entity::Column::DeletedAt.is_null())
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("access key"))
    }

    pub async fn delete_by_id(&self, id: i64) -> Result<(), StatusError> {
        crate::privacy::delete_by_id_scoped::<entity::Entity>(&self.viewer, id)?
            .filter(entity::Column::DeletedAt.is_null())
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}

impl<'a> AccessKeyRepo<'a> {
    /// The key lookup scoped to one tenant (Get's query_by=access_key).
    pub async fn find_by_access_key_for_tenant(
        &self,
        tenant_id: i64,
        ak: &str,
    ) -> Result<Option<entity::Model>, StatusError> {
        entity::Entity::find()
            .filter(entity::Column::TenantId.eq(tenant_id))
            .filter(entity::Column::AccessKey.eq(ak))
            .one(self.db)
            .await
            .map_err(db_err)
    }

    /// The unscoped key lookup (IssueToken's credential path — auth-time
    /// lookups cross tenants by design).
    pub async fn find_by_access_key(&self, ak: &str) -> Result<Option<entity::Model>, StatusError> {
        entity::Entity::find()
            .filter(entity::Column::AccessKey.eq(ak))
            .one(self.db)
            .await
            .map_err(db_err)
    }
}
