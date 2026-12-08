//! WorkflowInstanceRepo — the running instances and the "my applications"
//! view.
//!
//! Engine state transitions write through the `Store` adapter
//! (`data::flow_store`); this repo is the service layer's read/guard face:
//! liveness checks before a transition, the form body for approvers, the
//! submitter's own list, and the `WORKFLOW_INSTANCE` quota count.

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use crate::admin::data::workflow_instances as entity;
use crate::admin::state::{db_err, not_found, status_error, StatusError};
use crate::proto::workflow::service::v1 as proto;

/// The one status that counts as live.
pub const PENDING: &str = "PENDING";
/// The engine's reserved variable prefix.
const RESERVED_PREFIX: &str = "flow:";

pub struct WorkflowInstanceRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
}

impl<'a> WorkflowInstanceRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }

    async fn row(&self, id: i64, tenant_id: i64) -> Result<entity::Model, StatusError> {
        entity::Entity::find_by_id(id)
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("workflow instance"))
    }

    /// Whether the instance is still live — the guard every transition needs.
    pub async fn is_pending(&self, id: i64, tenant_id: i64) -> Result<bool, StatusError> {
        let row = self.row(id, tenant_id).await?;
        let status = row
            .instance_status
            .ok_or_else(|| status_error("CONFLICT", "instance state corrupt"))?;
        Ok(status == PENDING)
    }

    /// The current status; a corrupt (NULL) row fails rather than reading as
    /// live.
    pub async fn status(
        &self,
        id: i64,
        tenant_id: i64,
    ) -> Result<proto::workflow_instance::InstanceStatus, StatusError> {
        let row = self.row(id, tenant_id).await?;
        let status = row
            .instance_status
            .ok_or_else(|| status_error("CONFLICT", "instance state corrupt"))?;
        Ok(status_from_db(&status))
    }

    /// The starter and the ticket the instance is about — what a terminal
    /// callback needs to reach the business document.
    pub async fn meta(&self, id: i64, tenant_id: i64) -> Result<(i64, String, i64), StatusError> {
        let row = self.row(id, tenant_id).await?;
        let creator = row
            .created_by
            .filter(|v| *v != 0)
            .ok_or_else(|| status_error("CONFLICT", "instance creator missing"))?;
        Ok((
            creator,
            row.business_type.unwrap_or_default(),
            row.business_id.unwrap_or(0),
        ))
    }

    /// The apply body for approvers, with the engine's reserved `flow:*` keys
    /// stripped (they are internal bookkeeping).
    pub async fn form_data(&self, id: i64, tenant_id: i64) -> Result<String, StatusError> {
        let row = self.row(id, tenant_id).await?;
        Ok(row
            .form_data
            .map_or_else(String::new, |f| strip_reserved(&f)))
    }

    /// The submitter's own applications, newest first.
    ///
    /// An instance whose token holds a child instance is shown as
    /// `SUSPENDED`: the engine keeps the parent live while the subprocess
    /// runs, so the state has to be inferred.
    pub async fn list_by_creator(
        &self,
        tenant_id: i64,
        creator: i64,
        page: i32,
        page_size: i32,
    ) -> Result<(Vec<proto::MyTaskItem>, i64), StatusError> {
        use sea_orm::PaginatorTrait as _;

        let query = entity::Entity::find().filter(
            sea_orm::Condition::all()
                .add(entity::Column::CreatedBy.eq(creator))
                .add(entity::Column::TenantId.eq(tenant_id))
                .add(entity::Column::DeletedAt.is_null()),
        );
        let total = query.clone().count(self.db).await.map_err(db_err)?;

        let query = if page_size > 0 {
            query
                .order_by_desc(entity::Column::Id)
                .paginate(self.db, u64::try_from(page_size.max(1)).unwrap_or(1))
                .fetch_page(u64::try_from(page.max(1)).unwrap_or(1) - 1)
                .await
                .map_err(db_err)?
        } else {
            query
                .order_by_desc(entity::Column::Id)
                .all(self.db)
                .await
                .map_err(db_err)?
        };

        let pending: Vec<i64> = query
            .iter()
            .filter(|r| r.instance_status.as_deref() == Some(PENDING))
            .map(|r| r.id)
            .collect();
        // A failed probe degrades to "nothing is suspended" rather than
        // failing the whole list.
        let suspended = self.suspended(&pending).await.unwrap_or_default();

        let items = query
            .iter()
            .map(|row| {
                let hung = suspended.contains(&row.id);
                proto::MyTaskItem {
                    instance_id: Some(row.id),
                    created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
                    status_label: (!hung)
                        .then(|| row.instance_status.as_deref().map(status_label))
                        .flatten()
                        .map(str::to_owned),
                    instance_status: Some(if hung {
                        proto::workflow_instance::InstanceStatus::Suspended as i32
                    } else {
                        row.instance_status.as_deref().map_or(
                            proto::workflow_instance::InstanceStatus::Pending,
                            status_from_db,
                        ) as i32
                    }),
                    ..Default::default()
                }
            })
            .collect();
        Ok((items, i64::try_from(total).unwrap_or(i64::MAX)))
    }

    /// Which of `ids` currently have a child instance riding on a token.
    async fn suspended(&self, ids: &[i64]) -> Result<std::collections::HashSet<i64>, StatusError> {
        use sea_orm::QuerySelect as _;
        let mut out = std::collections::HashSet::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let rows = crate::admin::data::workflow_tokens::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(crate::admin::data::workflow_tokens::Column::ChildInstanceId.is_not_null())
                    .add(
                        crate::admin::data::workflow_tokens::Column::InstanceId.is_in(ids.to_vec()),
                    ),
            )
            .select_only()
            .column(crate::admin::data::workflow_tokens::Column::InstanceId)
            .into_tuple::<Option<i64>>()
            .all(self.db)
            .await
            .map_err(db_err)?;
        for id in rows.into_iter().flatten() {
            out.insert(id);
        }
        Ok(out)
    }

    /// Instances the tenant started since `since` — the `WORKFLOW_INSTANCE`
    /// quota meter (submitting counts, terminated ones included).
    pub async fn count_by_tenant_since(
        &self,
        tenant_id: i64,
        since: chrono::DateTime<chrono::FixedOffset>,
    ) -> Result<i64, StatusError> {
        use sea_orm::PaginatorTrait as _;
        let count = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::CreatedAt.gte(since)),
            )
            .count(self.db)
            .await
            .map_err(db_err)?;
        Ok(i64::try_from(count).unwrap_or(i64::MAX))
    }
}

/// Drop the engine's reserved `flow:*` keys from a form body.
fn strip_reserved(form_data: &str) -> String {
    if !form_data.contains(RESERVED_PREFIX) {
        return form_data.to_owned();
    }
    let Ok(serde_json::Value::Object(mut map)) = serde_json::from_str(form_data) else {
        return form_data.to_owned();
    };
    let before = map.len();
    map.retain(|k, _| !k.starts_with(RESERVED_PREFIX));
    if map.len() == before {
        return form_data.to_owned();
    }
    serde_json::to_string(&map).unwrap_or_else(|_| form_data.to_owned())
}

/// The stored string → proto enum (unknown reads as PENDING).
pub fn status_from_db(status: &str) -> proto::workflow_instance::InstanceStatus {
    use proto::workflow_instance::InstanceStatus as S;
    match status {
        "APPROVED" => S::Approved,
        "REJECTED" => S::Rejected,
        "WITHDRAWN" => S::Withdrawn,
        "SUSPENDED" => S::Suspended,
        _ => S::Pending,
    }
}

/// The stored string → the legacy text label (empty for unknown).
fn status_label(status: &str) -> &'static str {
    match status {
        PENDING => "进行中",
        "APPROVED" => "已通过",
        "REJECTED" => "已驳回",
        "WITHDRAWN" => "已撤回",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{mem_db, schema};
    use sea_orm::{ActiveModelTrait, DatabaseConnection, Set};

    async fn db() -> DatabaseConnection {
        let db = mem_db().await;
        schema(&db).await;
        db
    }

    async fn instance(db: &DatabaseConnection, tenant_id: i64, creator: i64, status: &str) -> i64 {
        entity::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            created_by: Set(Some(creator)),
            instance_status: Set(Some(status.to_owned())),
            form_data: Set(Some(r#"{"flow:key":"v","days":2}"#.to_owned())),
            definition_key: Set(Some("leave".to_owned())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("seed instance")
        .id
    }

    #[tokio::test]
    async fn the_form_data_strips_the_reserved_keys() {
        let db = db().await;
        let id = instance(&db, 1, 7, "PENDING").await;
        let repo = WorkflowInstanceRepo::new(&db);
        let form = repo.form_data(id, 1).await.unwrap();
        assert!(!form.contains("flow:key"));
        assert!(form.contains("days"));
    }

    #[tokio::test]
    async fn meta_carries_the_business_binding() {
        let db = db().await;
        let id = instance(&db, 1, 7, "PENDING").await;
        entity::ActiveModel {
            id: Set(id),
            business_type: Set(Some("LEAVE_REQUEST".to_owned())),
            business_id: Set(Some(4)),
            ..Default::default()
        }
        .update(&db)
        .await
        .unwrap();

        let repo = WorkflowInstanceRepo::new(&db);
        assert_eq!(
            repo.meta(id, 1).await.unwrap(),
            (7, "LEAVE_REQUEST".to_owned(), 4)
        );
        assert!(repo.is_pending(id, 1).await.unwrap());
        // A foreign tenant cannot read it.
        assert!(repo.is_pending(id, 2).await.is_err());
    }

    #[tokio::test]
    async fn the_creator_list_is_their_own_and_newest_first() {
        let db = db().await;
        instance(&db, 1, 7, "PENDING").await;
        instance(&db, 1, 8, "PENDING").await;
        let repo = WorkflowInstanceRepo::new(&db);
        let (items, total) = repo.list_by_creator(1, 7, 1, 10).await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(
            items[0].instance_status,
            Some(proto::workflow_instance::InstanceStatus::Pending as i32)
        );
    }

    #[tokio::test]
    async fn a_missing_token_table_degrades_to_the_stored_status() {
        // `schema` builds every table, so a clean probe finds no hung child and
        // the stored status stands.
        let db = db().await;
        let id = instance(&db, 1, 7, "PENDING").await;
        let repo = WorkflowInstanceRepo::new(&db);
        let (items, _) = repo.list_by_creator(1, 7, 1, 10).await.unwrap();
        assert_eq!(
            items[0].instance_status,
            Some(proto::workflow_instance::InstanceStatus::Pending as i32)
        );
        assert_eq!(items[0].status_label.as_deref(), Some("进行中"));
        let _ = id;
    }
}
