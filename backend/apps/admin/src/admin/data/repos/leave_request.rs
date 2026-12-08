//! LeaveRequestRepo — the demo business ticket the workflow drives.
//!
//! Every method takes the tenant explicitly: the terminal callback runs on the
//! engine's thread with no viewer, so isolation must not depend on implicit
//! injection.
//!
//! The write-back is idempotent by construction: it only touches rows still
//! `PENDING`, so a replayed or concurrent termination cannot overwrite a
//! conclusion that is already there.

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::admin::data::sys_leave_requests as entity;
use crate::admin::state::{db_err, not_found, status_error, StatusError};
use crate::proto::demo::service::v1 as proto;

/// The only status a write-back may move off.
const PENDING: &str = "PENDING";

pub struct LeaveRequestRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
}

impl<'a> LeaveRequestRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }

    /// Insert a PENDING ticket. `start`/`end` are already normalised to
    /// midnight by the service.
    pub async fn create(
        &self,
        tenant_id: i64,
        created_by: i64,
        data: &proto::ApplyLeaveRequest,
        start: chrono::DateTime<chrono::FixedOffset>,
        end: chrono::DateTime<chrono::FixedOffset>,
        days: f64,
    ) -> Result<i64, StatusError> {
        let now = crate::admin::data::now();
        let row = entity::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            leave_type: Set(leave_type_to_db(data.leave_type())),
            start_date: Set(start),
            end_date: Set(end),
            days: Set(days),
            reason: Set(data.reason.clone()),
            status: Set(Some(PENDING.to_owned())),
            created_by: Set(Some(created_by)),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
            ..Default::default()
        }
        .insert(self.db)
        .await
        .map_err(db_err)?;
        Ok(row.id)
    }

    /// Link the ticket to its instance once the start succeeded.
    pub async fn set_instance_id(
        &self,
        tenant_id: i64,
        id: i64,
        instance_id: i64,
    ) -> Result<(), StatusError> {
        entity::ActiveModel {
            id: Set(id),
            instance_id: Set(Some(instance_id)),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .update(self.db)
        .await
        .map_err(db_err)?;
        let _ = tenant_id;
        Ok(())
    }

    /// The terminal callback's write face: locate by instance, move off
    /// `PENDING` only.
    ///
    /// Returns the affected count — 0 means the ticket was already settled or
    /// the link is forged (the anti-forgery gate).
    pub async fn update_status_by_instance(
        &self,
        tenant_id: i64,
        instance_id: i64,
        status: proto::LeaveStatus,
    ) -> Result<u64, StatusError> {
        let result = entity::Entity::update_many()
            .set(entity::ActiveModel {
                status: Set(status_to_db(status)),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::Status.eq(PENDING)),
            )
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(result.rows_affected)
    }

    /// Fail a ticket by id (a submit that blew up leaves a REJECTED record).
    /// The `PENDING` guard keeps a terminal row from being rewritten.
    pub async fn update_status_by_id(
        &self,
        tenant_id: i64,
        id: i64,
        status: proto::LeaveStatus,
    ) -> Result<bool, StatusError> {
        let result = entity::Entity::update_many()
            .set(entity::ActiveModel {
                status: Set(status_to_db(status)),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::Id.eq(id))
                    .add(entity::Column::Status.eq(PENDING)),
            )
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(result.rows_affected > 0)
    }

    /// The ticket behind an instance, for the link check. `None` when there
    /// is none (not an error — the callback decides).
    pub async fn get_by_instance(
        &self,
        tenant_id: i64,
        instance_id: i64,
    ) -> Result<Option<entity::Model>, StatusError> {
        entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::InstanceId.eq(instance_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)
    }

    /// The ticket by id under the tenant: 404 when absent.
    pub async fn get(&self, tenant_id: i64, id: i64) -> Result<entity::Model, StatusError> {
        entity::Entity::find_by_id(id)
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("leave request"))
    }

    /// Paged listing, newest first.
    ///
    /// `applicant_name` is a transient DTO field with no column: it resolves
    /// to candidate user ids first (a contains match), and a zero hit list
    /// returns empty rather than silently dropping the filter.
    pub async fn list(
        &self,
        tenant_id: i64,
        paging: Option<&crate::proto::pagination::PagingRequest>,
    ) -> Result<(Vec<entity::Model>, i64), StatusError> {
        let query = entity::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::DeletedAt.is_null()),
            )
            .order_by_desc(entity::Column::CreatedAt);

        let query = match self.applicant_filter(tenant_id, paging).await? {
            Some(ids) if ids.is_empty() => return Ok((Vec::new(), 0)),
            Some(ids) => query.filter(entity::Column::CreatedBy.is_in(ids)),
            None => query,
        };

        let (rows, total) = match paging {
            Some(req) => crate::paging::fetch_paged(self.db, query, req).await?,
            None => {
                let rows = query.all(self.db).await.map_err(db_err)?;
                let total = rows.len() as u64;
                (rows, total)
            }
        };
        Ok((rows, i64::try_from(total).unwrap_or(i64::MAX)))
    }

    /// Resolve the transient `applicantName` filter into user ids.
    ///
    /// `None` = no filter; `Some(vec![])` = filter present, nothing matched.
    async fn applicant_filter(
        &self,
        tenant_id: i64,
        paging: Option<&crate::proto::pagination::PagingRequest>,
    ) -> Result<Option<Vec<i64>>, StatusError> {
        let Some(name) = paging
            .and_then(|p| match &p.filtering_type {
                Some(crate::proto::pagination::paging_request::FilteringType::Query(q)) => {
                    Some(q.trim().to_owned())
                }
                _ => None,
            })
            .filter(|n| !n.is_empty())
        else {
            return Ok(None);
        };
        let name = name.as_str();
        use sea_orm::QuerySelect as _;
        let ids = crate::admin::data::sys_users::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(crate::admin::data::sys_users::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::sys_users::Column::DeletedAt.is_null())
                    .add(
                        sea_orm::Condition::any()
                            .add(crate::admin::data::sys_users::Column::Username.contains(name))
                            .add(crate::admin::data::sys_users::Column::Nickname.contains(name)),
                    ),
            )
            .select_only()
            .column(crate::admin::data::sys_users::Column::Id)
            .into_tuple::<i64>()
            .all(self.db)
            .await
            .map_err(db_err)?;
        Ok(Some(ids))
    }

    /// Hard delete under the tenant; whether a row went.
    pub async fn delete(&self, tenant_id: i64, id: i64) -> Result<bool, StatusError> {
        let result = entity::Entity::delete_many()
            .filter(
                sea_orm::Condition::all()
                    .add(entity::Column::TenantId.eq(tenant_id))
                    .add(entity::Column::Id.eq(id)),
            )
            .exec(self.db)
            .await
            .map_err(db_err)?;
        Ok(result.rows_affected > 0)
    }
}

/// The proto enum → stored string.
pub fn leave_type_to_db(kind: proto::LeaveType) -> Option<String> {
    use proto::LeaveType as T;
    Some(
        match kind {
            T::Personal => "PERSONAL",
            T::Annual => "ANNUAL",
            T::Sick => "SICK",
            T::Compensatory => "COMPENSATORY",
        }
        .to_owned(),
    )
}

/// The stored string → proto enum (unknown reads as PERSONAL).
pub fn leave_type_from_db(kind: &str) -> proto::LeaveType {
    use proto::LeaveType as T;
    match kind {
        "ANNUAL" => T::Annual,
        "SICK" => T::Sick,
        "COMPENSATORY" => T::Compensatory,
        _ => T::Personal,
    }
}

/// The proto status → stored string.
pub fn status_to_db(status: proto::LeaveStatus) -> Option<String> {
    use proto::LeaveStatus as S;
    Some(
        match status {
            S::Pending => PENDING,
            S::Approved => "APPROVED",
            S::Rejected => "REJECTED",
            S::Withdrawn => "WITHDRAWN",
        }
        .to_owned(),
    )
}

/// The stored string → proto status (unknown reads as PENDING).
pub fn status_from_db(status: &str) -> proto::LeaveStatus {
    use proto::LeaveStatus as S;
    match status {
        "APPROVED" => S::Approved,
        "REJECTED" => S::Rejected,
        "WITHDRAWN" => S::Withdrawn,
        _ => S::Pending,
    }
}

/// The row → DTO.
pub fn to_proto(row: &entity::Model) -> proto::LeaveRequest {
    proto::LeaveRequest {
        id: Some(row.id),
        tenant_id: row.tenant_id,
        leave_type: row
            .leave_type
            .as_deref()
            .map(|k| leave_type_from_db(k) as i32),
        start_date: Some(crate::admin::state::datetime_to_ts(row.start_date).unwrap_or_default()),
        end_date: Some(crate::admin::state::datetime_to_ts(row.end_date).unwrap_or_default()),
        days: Some(row.days),
        reason: Some(row.reason.clone()),
        status: row.status.as_deref().map(|s| status_from_db(s) as i32),
        instance_id: row.instance_id,
        created_by: row.created_by,
        created_at: row.created_at.and_then(crate::admin::state::datetime_to_ts),
        remark: row.remark.clone(),
        ..Default::default()
    }
}

/// Guard helper used by the service: a ticket may only be acted on while
/// pending.
pub fn ensure_pending(row: &entity::Model) -> Result<(), StatusError> {
    if row.status.as_deref() == Some(PENDING) {
        Ok(())
    } else {
        Err(status_error("CONFLICT", "leave request is not pending"))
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

    fn ticket(_tenant_id: i64, _created_by: i64) -> proto::ApplyLeaveRequest {
        proto::ApplyLeaveRequest {
            leave_type: proto::LeaveType::Annual as i32,
            reason: "trip".to_owned(),
            ..Default::default()
        }
    }

    async fn seed_ticket(db: &DatabaseConnection, tenant_id: i64) -> i64 {
        let repo = LeaveRequestRepo::new(db);
        let now = crate::admin::data::now();
        repo.create(tenant_id, 7, &ticket(tenant_id, 7), now, now, 1.0)
            .await
            .expect("seed ticket")
    }

    #[tokio::test]
    async fn write_back_is_idempotent_and_guarded() {
        let db = db().await;
        let id = seed_ticket(&db, 1).await;
        let repo = LeaveRequestRepo::new(&db);
        repo.set_instance_id(1, id, 42).await.unwrap();

        // First settle wins.
        assert_eq!(
            repo.update_status_by_instance(1, 42, proto::LeaveStatus::Approved)
                .await
                .unwrap(),
            1
        );
        // A replay finds nothing pending and cannot overwrite the conclusion.
        assert_eq!(
            repo.update_status_by_instance(1, 42, proto::LeaveStatus::Rejected)
                .await
                .unwrap(),
            0
        );
        let row = repo.get(1, id).await.unwrap();
        assert_eq!(row.status.as_deref(), Some("APPROVED"));
    }

    #[tokio::test]
    async fn the_tenant_predicate_holds() {
        let db = db().await;
        let id = seed_ticket(&db, 1).await;
        let repo = LeaveRequestRepo::new(&db);
        repo.set_instance_id(1, id, 9).await.unwrap();

        // A foreign tenant cannot settle the ticket.
        assert_eq!(
            repo.update_status_by_instance(2, 9, proto::LeaveStatus::Approved)
                .await
                .unwrap(),
            0
        );
        assert!(repo.get(2, id).await.is_err());
        assert!(!repo.delete(2, id).await.unwrap());
    }

    #[tokio::test]
    async fn a_by_id_rewrite_stops_at_the_terminal_status() {
        let db = db().await;
        let id = seed_ticket(&db, 1).await;
        let repo = LeaveRequestRepo::new(&db);
        assert!(repo
            .update_status_by_id(1, id, proto::LeaveStatus::Rejected)
            .await
            .unwrap());
        assert!(!repo
            .update_status_by_id(1, id, proto::LeaveStatus::Withdrawn)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn an_applicant_filter_matches_by_name_or_returns_empty() {
        let db = db().await;
        seed_ticket(&db, 1).await;
        let repo = LeaveRequestRepo::new(&db);

        let paging = |name: &str| crate::proto::pagination::PagingRequest {
            filtering_type: Some(
                crate::proto::pagination::paging_request::FilteringType::Query(name.to_owned()),
            ),
            ..Default::default()
        };

        // Nobody matches the name yet — an empty page, not an ignored filter.
        assert_eq!(repo.list(1, Some(&paging("nobody"))).await.unwrap().1, 0);

        crate::admin::data::sys_users::ActiveModel {
            tenant_id: Set(Some(1)),
            username: Set("alice".to_owned()),
            ..Default::default()
        }
        .insert(&db)
        .await
        .expect("seed user");
        let applicant = crate::admin::data::sys_users::Entity::find()
            .one(&db)
            .await
            .unwrap()
            .expect("user")
            .id;

        let id = seed_ticket(&db, 1).await;
        // Bind the ticket to the applicant we just created.
        entity::ActiveModel {
            id: Set(id),
            created_by: Set(Some(applicant)),
            ..Default::default()
        }
        .update(&db)
        .await
        .unwrap();

        let (rows, total) = repo.list(1, Some(&paging("ali"))).await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows.len(), 1);
    }
}
