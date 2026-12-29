//! WorkflowDelegationRepo — one standing delegate per delegator (a
//! delegation has no window; the row is live until deleted).
//!
//! The pending task stays on the delegator: [`resolve_delegate`] is what the
//! SPI consults to widen the claim set, so history keeps naming the original
//! approver.

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::admin::data::workflow_delegations as entity;
use crate::admin::state::{db_err, not_found, StatusError};
use crate::proto::workflow::service::v1 as proto;

pub struct WorkflowDelegationRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
}

impl<'a> WorkflowDelegationRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }

    /// Create or replace the delegator's delegation.
    pub async fn upsert(
        &self,
        tenant_id: i64,
        actor: i64,
        delegator_user_id: i64,
        delegate_user_id: i64,
    ) -> Result<proto::WorkflowDelegation, StatusError> {
        let existing = self.row(tenant_id, delegator_user_id).await?;
        let now = crate::admin::data::now();
        let row = match existing {
            Some(row) => entity::ActiveModel {
                id: Set(row.id),
                delegate_user_id: Set(Some(delegate_user_id)),
                updated_by: Set(Some(actor)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .update(self.db)
            .await
            .map_err(db_err)?,
            None => entity::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                delegator_user_id: Set(Some(delegator_user_id)),
                delegate_user_id: Set(Some(delegate_user_id)),
                created_by: Set(Some(actor)),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(self.db)
            .await
            .map_err(db_err)?,
        };
        Ok(to_proto(&row))
    }

    /// The tenant's delegations, newest first, in the paging envelope.
    pub async fn list(
        &self,
        tenant_id: i64,
        paging: Option<&crate::proto::pagination::PagingRequest>,
    ) -> Result<proto::ListWorkflowDelegationResponse, StatusError> {
        let query = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .order_by_desc(entity::Column::Id);

        // A paging request with `no_paging` set lists everything.
        let paged = paging.is_some_and(|p| p.no_paging != Some(true));
        let rows = if paged {
            crate::paging::fetch_paged(self.db, query, paging.unwrap()).await?
        } else {
            let rows = query.all(self.db).await.map_err(db_err)?;
            let total = rows.len() as u64;
            (rows, total)
        };
        Ok(proto::ListWorkflowDelegationResponse {
            items: rows.0.iter().map(to_proto).collect(),
            total: rows.1 as i64,
        })
    }

    /// Delete one delegation: 404 when absent or foreign. Only the
    /// delegator's own row is deletable (the caller's uid joins the
    /// predicate — another user's id is indistinguishable from a missing one).
    pub async fn delete(&self, tenant_id: i64, uid: i64, id: i64) -> Result<(), StatusError> {
        let found = entity::Entity::find_by_id(id)
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DelegatorUserId.eq(uid))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("workflow delegation"))?;
        entity::ActiveModel {
            id: Set(found.id),
            deleted_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .update(self.db)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// The delegator's current delegate, 0 when there is none.
    pub async fn resolve_delegate(
        &self,
        tenant_id: i64,
        delegator_user_id: i64,
    ) -> Result<i64, StatusError> {
        Ok(self
            .row(tenant_id, delegator_user_id)
            .await?
            .and_then(|r| r.delegate_user_id)
            .unwrap_or(0))
    }

    async fn row(
        &self,
        tenant_id: i64,
        delegator_user_id: i64,
    ) -> Result<Option<entity::Model>, StatusError> {
        // Newest row wins: legacy duplicate delegations (one per delegator is
        // the invariant now) resolve deterministically to the latest.
        entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DelegatorUserId.eq(delegator_user_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .order_by_desc(entity::Column::Id)
            .one(self.db)
            .await
            .map_err(db_err)
    }
}

fn to_proto(row: &entity::Model) -> proto::WorkflowDelegation {
    proto::WorkflowDelegation {
        id: Some(row.id),
        tenant_id: row.tenant_id,
        delegator_user_id: row.delegator_user_id,
        delegate_user_id: row.delegate_user_id,
        created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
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

    #[tokio::test]
    async fn one_delegate_per_delegator() {
        let db = db().await;
        let repo = WorkflowDelegationRepo::new(&db);
        repo.upsert(1, 1, 7, 20).await.unwrap();
        repo.upsert(1, 1, 7, 21).await.unwrap();
        let list = repo.list(1, None).await.unwrap();
        assert_eq!(list.total, 1);
        assert_eq!(list.items[0].delegate_user_id, Some(21));
        assert_eq!(repo.resolve_delegate(1, 7).await.unwrap(), 21);
    }

    #[tokio::test]
    async fn resolution_is_tenant_scoped_and_a_deleted_row_is_gone() {
        let db = db().await;
        let repo = WorkflowDelegationRepo::new(&db);
        let row = repo.upsert(1, 1, 7, 20).await.unwrap();
        assert_eq!(repo.resolve_delegate(2, 7).await.unwrap(), 0);

        repo.delete(1, 7, row.id.unwrap()).await.unwrap();
        assert_eq!(repo.resolve_delegate(1, 7).await.unwrap(), 0);
        assert_eq!(repo.list(1, None).await.unwrap().total, 0);
    }
}
