//! PrintTemplateRepo — tenant-scoped print templates; code is the
//! business-side reference anchor.

use sea_orm::ColumnTrait;
use sea_orm::EntityTrait;
use sea_orm::QueryFilter;

use crate::admin::data::print_templates as entity;
use crate::admin::state::{db_err, StatusError};

repo_shell!(tenant PrintTemplateRepo, entity);

impl<'a> PrintTemplateRepo<'a> {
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
