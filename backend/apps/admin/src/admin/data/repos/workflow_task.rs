//! WorkflowTaskRepo — the approval tasks: the todo/done views, the guard
//! reads a transition needs, and the bulk cancels the walker drives.
//!
//! Engine task writes go through the `Store` adapter; this repo is the
//! service layer's face over the same table.

use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Set,
};

use crate::admin::data::workflow_tasks as entity;
use crate::admin::state::{db_err, not_found, status_error, StatusError};
use crate::proto::workflow::service::v1 as proto;

/// The one live task status.
pub const PENDING: &str = "PENDING";
/// The status a cancelled task lands on.
pub const CANCELLED: &str = "CANCELLED";

/// A pending task plus what the timeout scheduler needs to judge it.
pub struct PendingTask {
    pub task_id: i64,
    pub instance_id: i64,
    pub tenant_id: i64,
    pub assignee: i64,
    pub node_id: String,
    pub created_at: chrono::DateTime<chrono::FixedOffset>,
    pub reminded_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    pub escalated_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}

pub struct WorkflowTaskRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
}

impl<'a> WorkflowTaskRepo<'a> {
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
            .ok_or_else(|| not_found("workflow task"))
    }

    /// The guard read for a transition: `(assignee, pending, instance_id,
    /// node_id)`.
    pub async fn state(
        &self,
        id: i64,
        tenant_id: i64,
    ) -> Result<(i64, bool, i64, String), StatusError> {
        let row = self.row(id, tenant_id).await?;
        let assignee = row
            .assignee_user_id
            .ok_or_else(|| status_error("CONFLICT", "task state corrupt"))?;
        let status = row
            .task_status
            .ok_or_else(|| status_error("CONFLICT", "task state corrupt"))?;
        let instance_id = row
            .instance_id
            .filter(|v| *v != 0)
            .ok_or_else(|| status_error("CONFLICT", "instance edge missing"))?;
        let node_id = row
            .node_id
            .filter(|v| !v.is_empty())
            .ok_or_else(|| status_error("CONFLICT", "task state corrupt"))?;
        Ok((assignee, status == PENDING, instance_id, node_id))
    }

    /// The assignee only (delegation widening).
    pub async fn assignee(&self, id: i64, tenant_id: i64) -> Result<i64, StatusError> {
        Ok(self.row(id, tenant_id).await?.assignee_user_id.unwrap_or(0))
    }

    /// Whether the caller is the assignee — the ownership guard.
    pub async fn is_assignee(
        &self,
        id: i64,
        tenant_id: i64,
        user_id: i64,
    ) -> Result<bool, StatusError> {
        Ok(self.assignee(id, tenant_id).await? == user_id)
    }

    /// Reassign (a forward keeps the task pending, so only the assignee moves).
    pub async fn update_assignee(
        &self,
        id: i64,
        tenant_id: i64,
        assignee: i64,
    ) -> Result<(), StatusError> {
        self.touch(
            id,
            tenant_id,
            entity::ActiveModel {
                assignee_user_id: Set(Some(assignee)),
                ..Default::default()
            },
        )
        .await
    }

    /// Record a timeout reminder; non-null suppresses a repeat.
    pub async fn mark_reminded(&self, id: i64, tenant_id: i64) -> Result<(), StatusError> {
        let now = crate::admin::data::now();
        self.touch(
            id,
            tenant_id,
            entity::ActiveModel {
                reminded_at: Set(Some(now)),
                ..Default::default()
            },
        )
        .await
    }

    /// Record a timeout escalation; non-null suppresses a repeat.
    pub async fn mark_escalated(&self, id: i64, tenant_id: i64) -> Result<(), StatusError> {
        let now = crate::admin::data::now();
        self.touch(
            id,
            tenant_id,
            entity::ActiveModel {
                escalated_at: Set(Some(now)),
                ..Default::default()
            },
        )
        .await
    }

    async fn touch(
        &self,
        id: i64,
        tenant_id: i64,
        changes: entity::ActiveModel,
    ) -> Result<(), StatusError> {
        self.row(id, tenant_id).await?;
        entity::ActiveModel {
            id: Set(id),
            updated_at: Set(Some(crate::admin::data::now())),
            ..changes
        }
        .update(self.db)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// The assignee's todo list.
    pub async fn list_pending_by_assignee(
        &self,
        tenant_id: i64,
        assignee: i64,
        page: i32,
        page_size: i32,
    ) -> Result<(Vec<proto::MyTaskItem>, i64), StatusError> {
        let query = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::AssigneeUserId.eq(assignee))
                    .add(entity::Column::TaskStatus.eq(PENDING))
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .order_by_desc(entity::Column::Id);
        let total = query.clone().count(self.db).await.map_err(db_err)?;
        let rows = slice(self.db, query, page, page_size).await?;

        let items = rows
            .iter()
            .map(|row| proto::MyTaskItem {
                task_id: Some(row.id),
                instance_id: row.instance_id,
                created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
                status_label: Some("待办".to_owned()),
                ..Default::default()
            })
            .collect();
        Ok((items, i64::try_from(total).unwrap_or(i64::MAX)))
    }

    /// The task behind an assignee's todo entry, with its instance id.
    pub async fn detail_by_assignee(
        &self,
        id: i64,
        tenant_id: i64,
        assignee: i64,
    ) -> Result<(entity::Model, i64), StatusError> {
        let row = entity::Entity::find_by_id(id)
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::AssigneeUserId.eq(assignee))
                    .add(entity::Column::TaskStatus.eq(PENDING))
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("workflow task"))?;
        let instance_id = row
            .instance_id
            .filter(|v| *v != 0)
            .ok_or_else(|| status_error("CONFLICT", "instance edge missing"))?;
        Ok((row, instance_id))
    }

    /// Every task status on one node (all/any counters).
    pub async fn node_statuses(
        &self,
        tenant_id: i64,
        instance_id: i64,
        node_id: &str,
    ) -> Result<Vec<String>, StatusError> {
        let rows = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::NodeId.eq(node_id))
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok(rows.into_iter().filter_map(|r| r.task_status).collect())
    }

    /// Cancel the node's pending tasks (an any-strategy winner, a reject, a
    /// withdraw). `exclude` 0 excludes nothing.
    pub async fn cancel_pending_on_node(
        &self,
        tenant_id: i64,
        instance_id: i64,
        node_id: &str,
        exclude: i64,
    ) -> Result<(), StatusError> {
        let mut cond = sea_orm::Condition::all()
            .add(entity::Column::InstanceId.eq(instance_id))
            .add(entity::Column::NodeId.eq(node_id))
            .add(entity::Column::TaskStatus.eq(PENDING))
            .add(entity::Column::TenantId.eq(tenant_id));
        if exclude != 0 {
            cond = cond.add(entity::Column::Id.ne(exclude));
        }
        entity::Entity::update_many()
            .set(entity::ActiveModel {
                task_status: Set(Some(CANCELLED.to_owned())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .filter(cond)
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Cancel every pending task of the instance (withdraw).
    pub async fn cancel_all_pending(
        &self,
        tenant_id: i64,
        instance_id: i64,
    ) -> Result<(), StatusError> {
        entity::Entity::update_many()
            .set(entity::ActiveModel {
                task_status: Set(Some(CANCELLED.to_owned())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::TaskStatus.eq(PENDING))
                    .add(entity::Column::TenantId.eq(tenant_id)),
            )
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Cancel the node's tasks in every status. A back edge can re-enter a
    /// node, and last round's terminal rows would poison the all/any counter,
    /// so they go before the new tasks are created.
    pub async fn cancel_all_on_node(
        &self,
        tenant_id: i64,
        instance_id: i64,
        node_id: &str,
    ) -> Result<(), StatusError> {
        entity::Entity::update_many()
            .set(entity::ActiveModel {
                task_status: Set(Some(CANCELLED.to_owned())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::NodeId.eq(node_id))
                    .add(entity::Column::TenantId.eq(tenant_id)),
            )
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// The instance's pending assignees (notification fan-out).
    pub async fn pending_assignees(
        &self,
        tenant_id: i64,
        instance_id: i64,
    ) -> Result<Vec<i64>, StatusError> {
        let rows = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::TaskStatus.eq(PENDING))
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .filter_map(|r| r.assignee_user_id.filter(|v| *v != 0))
            .collect())
    }

    /// Whether the instance has any pending task (liveness probe).
    pub async fn has_pending(&self, tenant_id: i64, instance_id: i64) -> Result<bool, StatusError> {
        let count = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::TaskStatus.eq(PENDING))
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .count(self.db)
            .await
            .map_err(db_err)?;
        Ok(count > 0)
    }

    /// Every pending task across tenants, for the timeout sweep.
    pub async fn list_all_pending(&self) -> Result<Vec<PendingTask>, StatusError> {
        let rows = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TaskStatus.eq(PENDING))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let instance_id = row.instance_id.filter(|v| *v != 0)?;
                let tenant_id = row.tenant_id?;
                let assignee = row.assignee_user_id.filter(|v| *v != 0)?;
                let node_id = row.node_id.filter(|v| !v.is_empty())?;
                Some(PendingTask {
                    task_id: row.id,
                    instance_id,
                    tenant_id,
                    assignee,
                    node_id,
                    created_at: row.created_at.unwrap_or_else(crate::admin::data::now),
                    reminded_at: row.reminded_at,
                    escalated_at: row.escalated_at,
                })
            })
            .collect())
    }
}

/// Page when `page_size > 0`, else the whole set.
async fn slice(
    db: &sea_orm::DatabaseConnection,
    query: sea_orm::Select<entity::Entity>,
    page: i32,
    page_size: i32,
) -> Result<Vec<entity::Model>, StatusError> {
    if page_size <= 0 {
        return query.all(db).await.map_err(db_err);
    }
    query
        .paginate(db, u64::try_from(page_size).unwrap_or(1))
        .fetch_page(u64::try_from(page.max(1)).unwrap_or(1) - 1)
        .await
        .map_err(db_err)
}

/// The stored string → proto enum (unknown reads as PENDING).
pub fn status_from_db(status: &str) -> proto::workflow_task::TaskStatus {
    use proto::workflow_task::TaskStatus as S;
    match status {
        "APPROVED" => S::Approved,
        "REJECTED" => S::Rejected,
        "CANCELLED" => S::Cancelled,
        _ => S::Pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{mem_db, schema};
    use sea_orm::{ActiveModelTrait, DatabaseConnection};

    async fn db() -> DatabaseConnection {
        let db = mem_db().await;
        schema(&db).await;
        db
    }

    async fn seed(
        db: &DatabaseConnection,
        tenant_id: i64,
        instance_id: i64,
        node: &str,
        assignee: i64,
    ) -> i64 {
        entity::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            instance_id: Set(Some(instance_id)),
            node_id: Set(Some(node.to_owned())),
            assignee_user_id: Set(Some(assignee)),
            task_status: Set(Some(PENDING.to_owned())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("seed task")
        .id
    }

    #[tokio::test]
    async fn state_carries_the_transition_guard() {
        let db = db().await;
        let id = seed(&db, 1, 5, "n1", 9).await;
        let repo = WorkflowTaskRepo::new(&db);
        let (assignee, pending, instance_id, node) = repo.state(id, 1).await.unwrap();
        assert_eq!(
            (assignee, pending, instance_id, node.as_str()),
            (9, true, 5, "n1")
        );
        assert!(repo.is_assignee(id, 1, 9).await.unwrap());
        assert!(!repo.is_assignee(id, 1, 8).await.unwrap());
    }

    #[tokio::test]
    async fn an_any_winner_cancels_its_siblings_but_not_itself() {
        let db = db().await;
        let winner = seed(&db, 1, 5, "n1", 1).await;
        let sibling = seed(&db, 1, 5, "n1", 2).await;
        let other_node = seed(&db, 1, 5, "n2", 3).await;
        let repo = WorkflowTaskRepo::new(&db);

        repo.cancel_pending_on_node(1, 5, "n1", winner)
            .await
            .unwrap();

        assert!(repo.state(winner, 1).await.unwrap().1);
        assert!(!repo.state(sibling, 1).await.unwrap().1);
        assert!(repo.state(other_node, 1).await.unwrap().1);
        assert_eq!(repo.node_statuses(1, 5, "n1").await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_withdraw_clears_the_whole_instance() {
        let db = db().await;
        seed(&db, 1, 5, "n1", 1).await;
        seed(&db, 1, 5, "n2", 2).await;
        let repo = WorkflowTaskRepo::new(&db);
        assert!(repo.has_pending(1, 5).await.unwrap());
        repo.cancel_all_pending(1, 5).await.unwrap();
        assert!(!repo.has_pending(1, 5).await.unwrap());
        assert!(repo.pending_assignees(1, 5).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_sweep_sees_only_complete_pending_rows() {
        let db = db().await;
        let good = seed(&db, 1, 5, "n1", 9).await;
        // A row missing its assignee is skipped, not guessed at.
        entity::ActiveModel {
            tenant_id: Set(Some(1)),
            instance_id: Set(Some(5)),
            node_id: Set(Some("n2".to_owned())),
            task_status: Set(Some(PENDING.to_owned())),
            ..Default::default()
        }
        .insert(&db)
        .await
        .unwrap();

        let repo = WorkflowTaskRepo::new(&db);
        let rows = repo.list_all_pending().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].task_id, good);
        assert_eq!(rows[0].assignee, 9);
    }

    #[tokio::test]
    async fn a_reminder_marker_suppresses_the_repeat() {
        let db = db().await;
        let id = seed(&db, 1, 5, "n1", 9).await;
        let repo = WorkflowTaskRepo::new(&db);
        repo.mark_reminded(id, 1).await.unwrap();
        repo.mark_escalated(id, 1).await.unwrap();
        let row = repo.list_all_pending().await.unwrap();
        assert!(row[0].reminded_at.is_some());
        assert!(row[0].escalated_at.is_some());
    }
}
