//! WorkflowDefinitionRepo — the versioned flow definitions.
//!
//! A definition is immutable once `ENABLED`: an edit forks a new version
//! ([`next_version`]). The instance store looks a definition up by exact
//! `(tenant, code, version)`, so `version` must always be written — a NULL
//! version row is unreachable from a running instance.
//!
//! Reads are viewer-scoped; [`get_by_code_version`] resolves `version <= 0`
//! to the newest *enabled* version, because a fresh draft must not shadow the
//! version that is actually live.

use sea_orm::sea_query::SimpleExpr;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::admin::data::workflow_definitions as entity;
use crate::admin::data::Viewer;
use crate::admin::state::{db_err, not_found, status_error, StatusError};
use crate::proto::workflow::service::v1 as proto;

/// The status a definition must carry before it may be started.
pub const ENABLED: &str = "ENABLED";

pub struct WorkflowDefinitionRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> WorkflowDefinitionRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }

    fn condition(&self) -> Result<sea_orm::Condition, StatusError> {
        let mut cond = sea_orm::Condition::all().add(entity::Column::DeletedAt.is_null());
        if let Some(tenant) = crate::privacy::tenant_condition::<entity::Entity>(&self.viewer)? {
            cond = cond.add(tenant);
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
            entity::Entity::find()
                .filter(self.condition()?)
                .order_by_desc(entity::Column::Id),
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
            .ok_or_else(|| not_found("workflow definition"))
    }

    /// The next version number for a `(tenant, code)` chain: latest + 1, or 1.
    ///
    /// Ordered by id rather than version so a legacy NULL-version row still
    /// yields a sane answer. Two concurrent creates can collide on a version;
    /// definitions are low-traffic, so the loser just retries.
    pub async fn next_version(&self, tenant_id: i64, code: &str) -> Result<i32, StatusError> {
        let latest = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::Code.eq(code)),
            )
            .order_by_desc(entity::Column::Id)
            .one(self.db)
            .await
            .map_err(db_err)?;
        Ok(latest.and_then(|r| r.version).unwrap_or(0) + 1)
    }

    /// Insert a definition as given. `version` is filled by the caller (see
    /// [`next_version`]) and is never left NULL.
    pub async fn create(
        &self,
        data: &proto::WorkflowDefinition,
        version: i32,
        actor: i64,
    ) -> Result<entity::Model, StatusError> {
        let now = crate::admin::data::now();
        let status = data
            .definition_status
            .map_or_else(|| "DRAFT".to_owned(), status_to_db);
        let mut model = entity::ActiveModel {
            tenant_id: Set(data.tenant_id),
            code: Set(data.code.clone()),
            version: Set(Some(version)),
            node_config: Set(data.node_config.clone()),
            form_schema: Set(data.form_schema.clone()),
            definition_status: Set(Some(status)),
            remark: Set(data.remark.clone()),
            created_by: Set(Some(actor)),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
            ..Default::default()
        };
        // The tenant stamp overrides any payload value for tenant viewers
        // (a tenant actor cannot create into another tenant by writing
        // the column); platform/system keep the explicit address.
        crate::privacy::stamp::<entity::Entity, _>(&self.viewer, &mut model)?;
        if let Some(id) = data.id.filter(|v| *v != 0) {
            model.id = Set(id);
        }
        model.insert(self.db).await.map_err(db_err)
    }

    /// Apply the update mask's supported paths: `definition_status`,
    /// `node_config`, `form_schema`, `remark`.
    pub async fn update(
        &self,
        id: i64,
        data: &proto::WorkflowDefinition,
        paths: &[String],
        actor: i64,
    ) -> Result<(), StatusError> {
        self.get_scoped(id).await?;
        let mut model = entity::ActiveModel {
            id: Set(id),
            updated_by: Set(Some(actor)),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        for path in paths {
            match path.as_str() {
                "definition_status" => {
                    model.definition_status = Set(data.definition_status.map(status_to_db));
                }
                "node_config" => model.node_config = Set(data.node_config.clone()),
                "form_schema" => model.form_schema = Set(data.form_schema.clone()),
                "remark" => model.remark = Set(data.remark.clone()),
                _ => {}
            }
        }
        model.update(self.db).await.map_err(db_err)?;
        Ok(())
    }

    /// Flip the status only (the publish gate's write face).
    pub async fn update_status(
        &self,
        id: i64,
        status: &str,
        actor: i64,
    ) -> Result<(), StatusError> {
        self.get_scoped(id).await?;
        entity::ActiveModel {
            id: Set(id),
            definition_status: Set(Some(status.to_owned())),
            updated_by: Set(Some(actor)),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .update(self.db)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Resolve the definition a start refers to.
    ///
    /// `version > 0` is an exact match (the caller still checks the status);
    /// `version <= 0` means "the newest enabled version", because drafts and
    /// disabled versions may not be started.
    pub async fn get_by_code_version(
        &self,
        code: &str,
        version: i32,
    ) -> Result<entity::Model, StatusError> {
        if code.is_empty() {
            return Err(status_error("BAD_REQUEST", "invalid parameter"));
        }
        let tid = crate::privacy::tenant_id_of(&self.viewer)
            .ok_or_else(|| status_error("FORBIDDEN", "missing viewer context"))?;

        let mut query = entity::Entity::find().filter(
            sea_orm::Condition::all()
                .add(entity::Column::Code.eq(code))
                .add(entity::Column::TenantId.eq(tid))
                .add(entity::Column::DeletedAt.is_null()),
        );
        if version > 0 {
            query = query.filter(entity::Column::Version.eq(version));
        } else {
            query = query
                .filter(SimpleExpr::from(
                    entity::Column::DefinitionStatus.eq(ENABLED),
                ))
                .order_by_desc(entity::Column::Version);
        }

        query
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("workflow definition"))
    }
}

/// The proto enum (as the wire `i32`) → stored string; unknown reads as DRAFT.
pub fn status_to_db(status: i32) -> String {
    let Ok(status) = proto::workflow_definition::DefinitionStatus::try_from(status) else {
        return "DRAFT".to_owned();
    };
    use proto::workflow_definition::DefinitionStatus as S;
    match status {
        S::Enabled => ENABLED,
        S::Disabled => "DISABLED",
        S::Draft => "DRAFT",
    }
    .to_owned()
}

/// The stored string → proto enum (unknown reads as DRAFT).
#[allow(dead_code)]
pub fn status_from_db(status: &str) -> proto::workflow_definition::DefinitionStatus {
    use proto::workflow_definition::DefinitionStatus as S;
    match status {
        ENABLED => S::Enabled,
        "DISABLED" => S::Disabled,
        _ => S::Draft,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{mem_db, schema};
    use sea_orm::DatabaseConnection;

    async fn db() -> DatabaseConnection {
        let db = mem_db().await;
        schema(&db).await;
        db
    }

    /// The pre-privacy helper shape: 0 means the platform viewer.
    fn viewer(tenant_id: i64) -> Viewer {
        if tenant_id > 0 {
            Viewer::tenant(tenant_id)
        } else {
            Viewer::all()
        }
    }

    async fn seed(db: &DatabaseConnection, tenant_id: i64, code: &str, version: i32, status: &str) {
        entity::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            code: Set(Some(code.to_owned())),
            version: Set(Some(version)),
            definition_status: Set(Some(status.to_owned())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("seed definition");
    }

    #[tokio::test]
    async fn next_version_counts_from_the_latest_row() {
        let db = db().await;
        let repo = WorkflowDefinitionRepo::new(&db, viewer(1));
        assert_eq!(repo.next_version(1, "leave").await.unwrap(), 1);
        seed(&db, 1, "leave", 3, "DRAFT").await;
        assert_eq!(repo.next_version(1, "leave").await.unwrap(), 4);
        // Another code is its own chain.
        assert_eq!(repo.next_version(1, "expense").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn version_zero_resolves_the_newest_enabled_one() {
        let db = db().await;
        seed(&db, 1, "leave", 1, "ENABLED").await;
        seed(&db, 1, "leave", 2, "ENABLED").await;
        // A newer draft must not shadow the live version.
        seed(&db, 1, "leave", 3, "DRAFT").await;

        let repo = WorkflowDefinitionRepo::new(&db, viewer(1));
        let row = repo.get_by_code_version("leave", 0).await.unwrap();
        assert_eq!(row.version, Some(2));
        // An explicit version is exact, whatever its status.
        let row = repo.get_by_code_version("leave", 3).await.unwrap();
        assert_eq!(row.version, Some(3));
    }

    #[tokio::test]
    async fn reads_are_tenant_scoped() {
        let db = db().await;
        seed(&db, 1, "leave", 1, "ENABLED").await;
        seed(&db, 2, "leave", 1, "ENABLED").await;
        let repo = WorkflowDefinitionRepo::new(&db, viewer(1));
        assert_eq!(repo.paged_list(&Default::default()).await.unwrap().1, 1);
    }
}
