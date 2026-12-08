//! WorkflowLogRepo — the audit ledger: submissions, approvals, rejects,
//! forwards, withdrawals, plus the actor's "done" list.
//!
//! The engine's history sink writes through `flow_store`; this repo is the
//! service layer's face (explicit audit appends, the done list, and the
//! per-instance trail an approver sees).

use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Set,
};

use crate::admin::data::workflow_logs as entity;
use crate::admin::state::{db_err, not_found, StatusError};
use crate::proto::workflow::service::v1 as proto;

pub struct WorkflowLogRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
}

impl<'a> WorkflowLogRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }

    /// Append one audit row. `actor` 0 marks a system action (the timeout
    /// escalation writes its forward note that way).
    pub async fn create(
        &self,
        tenant_id: i64,
        actor: i64,
        instance_id: i64,
        node_id: &str,
        action: proto::workflow_log::LogAction,
        comment: &str,
    ) -> Result<i64, StatusError> {
        let now = crate::admin::data::now();
        let row = entity::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            instance_id: Set(Some(instance_id)),
            node_id: Set(Some(node_id.to_owned())),
            log_action: Set(action.as_str_name().to_owned().into()),
            comment: Set(Some(comment.to_owned())),
            created_by: Set(Some(actor)),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
            ..Default::default()
        }
        .insert(self.db)
        .await
        .map_err(db_err)?;
        Ok(row.id)
    }

    /// The actor's done list.
    pub async fn list_by_actor(
        &self,
        tenant_id: i64,
        actor: i64,
        page: i32,
        page_size: i32,
    ) -> Result<(Vec<proto::MyTaskItem>, i64), StatusError> {
        let query = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::CreatedBy.eq(actor))
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .order_by_desc(entity::Column::Id);
        let total = query.clone().count(self.db).await.map_err(db_err)?;

        let rows = if page_size > 0 {
            query
                .paginate(self.db, u64::try_from(page_size).unwrap_or(1))
                .fetch_page(u64::try_from(page.max(1)).unwrap_or(1) - 1)
                .await
                .map_err(db_err)?
        } else {
            query.all(self.db).await.map_err(db_err)?
        };

        let items = rows
            .iter()
            .filter(|row| row.instance_id.is_some_and(|v| v != 0))
            .map(|row| proto::MyTaskItem {
                instance_id: row.instance_id,
                created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
                status_label: row
                    .log_action
                    .as_deref()
                    .map(action_label)
                    .map(str::to_owned),
                audit_action: Some(
                    row.log_action
                        .as_deref()
                        .and_then(proto::workflow_log::LogAction::from_str_name)
                        .unwrap_or_default() as i32,
                ),
                ..Default::default()
            })
            .collect();
        Ok((items, i64::try_from(total).unwrap_or(i64::MAX)))
    }

    /// The instance's whole trail, oldest first.
    pub async fn list_by_instance(
        &self,
        tenant_id: i64,
        instance_id: i64,
    ) -> Result<Vec<proto::WorkflowLog>, StatusError> {
        // The instance must belong to the tenant: a foreign id must not leak
        // its trail.
        crate::admin::data::workflow_instances::Entity::find_by_id(instance_id)
            .filter(
                sea_orm::Condition::all()
                    .add(crate::admin::data::workflow_instances::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::workflow_instances::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("workflow instance"))?;

        let rows = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .order_by_asc(entity::Column::Id)
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok(rows.iter().map(to_proto).collect())
    }
}

fn to_proto(row: &entity::Model) -> proto::WorkflowLog {
    proto::WorkflowLog {
        id: Some(row.id),
        node_id: row.node_id.clone(),
        log_action: row
            .log_action
            .as_deref()
            .and_then(proto::workflow_log::LogAction::from_str_name)
            .map(|a| a as i32),
        comment: row.comment.clone(),
        tenant_id: row.tenant_id,
        created_by: row.created_by,
        created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: row.updated_at.and_then(crate::admin::state::datetime_to_ts),
        ..Default::default()
    }
}

/// The legacy text label (empty for unknown).
fn action_label(action: &str) -> &'static str {
    match action {
        "SUBMIT" => "已提交",
        "APPROVE" => "已审批通过",
        "REJECT" => "已审批驳回",
        "FORWARD" => "已转办",
        "WITHDRAW" => "已撤回",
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

    async fn instance(db: &DatabaseConnection, tenant_id: i64) -> i64 {
        crate::admin::data::workflow_instances::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            definition_key: Set(Some("leave".to_owned())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("seed instance")
        .id
    }

    async fn log(
        db: &DatabaseConnection,
        tenant_id: i64,
        instance_id: i64,
        actor: i64,
        action: &str,
    ) {
        entity::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            instance_id: Set(Some(instance_id)),
            created_by: Set(Some(actor)),
            log_action: Set(Some(action.to_owned())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("seed log");
    }

    #[tokio::test]
    async fn the_done_list_is_the_actors_own() {
        let db = db().await;
        let id = instance(&db, 1).await;
        log(&db, 1, id, 7, "APPROVE").await;
        log(&db, 1, id, 8, "REJECT").await;

        let repo = WorkflowLogRepo::new(&db);
        let (items, total) = repo.list_by_actor(1, 7, 1, 10).await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(items[0].status_label.as_deref(), Some("已审批通过"));
        assert_eq!(
            items[0].audit_action,
            Some(proto::workflow_log::LogAction::Approve as i32)
        );
        // Another tenant sees nothing.
        assert_eq!(repo.list_by_actor(2, 7, 1, 10).await.unwrap().1, 0);
    }

    #[tokio::test]
    async fn the_trail_is_oldest_first_and_tenant_gated() {
        let db = db().await;
        let id = instance(&db, 1).await;
        log(&db, 1, id, 7, "SUBMIT").await;
        log(&db, 1, id, 8, "APPROVE").await;

        let repo = WorkflowLogRepo::new(&db);
        let trail = repo.list_by_instance(1, id).await.unwrap();
        assert_eq!(trail.len(), 2);
        assert_eq!(
            trail[0].log_action,
            Some(proto::workflow_log::LogAction::Submit as i32)
        );
        assert!(repo.list_by_instance(2, id).await.is_err());
    }
}
