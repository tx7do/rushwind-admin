//! TaskRepo — tenant-scoped queries with
//! all predicates owned here (never ad-hoc in services).

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::admin::data::sys_tasks as entity;
use crate::admin::state::{db_err, not_found, StatusError};

repo_shell!(tenant TaskRepo, entity);

impl<'a> TaskRepo<'a> {
    pub async fn get_by_id(&self, id: i64) -> Result<entity::Model, StatusError> {
        crate::privacy::find_by_id_scoped::<entity::Entity>(&self.viewer, id)?
            .filter(entity::Column::DeletedAt.is_null())
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("task"))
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
