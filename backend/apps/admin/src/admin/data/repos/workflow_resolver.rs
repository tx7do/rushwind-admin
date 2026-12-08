//! WorkflowResolverRepo — the identity sources the workflow SPI resolves
//! approvers from.
//!
//! `LEADER` / `POSITION` / `ROLE` walk the multi-hop foreign keys
//! (`sys_user_org_units` → `sys_org_units`, `sys_user_positions`,
//! `sys_user_roles`) by hand: the entities carry no `Relation`, so the chain
//! is stitched here.
//!
//! Everything is explicitly tenant-parameterized rather than viewer-scoped —
//! resolution runs off the instance's tenant, not the caller's viewer.

use sea_orm::sea_query::SimpleExpr;
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder};

use crate::admin::data::identity::{
    sys_org_units, sys_positions, sys_user_org_units, sys_user_positions, sys_user_roles, sys_users,
};
use crate::admin::data::rbac::sys_roles;
use crate::admin::state::{db_err, status_error, StatusError};

/// A resolution that came up empty: the instance fails here rather than
/// hanging on a task nobody can see.
fn unresolved(message: &str) -> StatusError {
    status_error("BAD_REQUEST", message)
}

/// Status values the resolvers treat as live.
const ACTIVE: &str = "ACTIVE";
/// The one user status a forward target may carry.
const USER_NORMAL: &str = "NORMAL";

pub struct WorkflowResolverRepo<'a> {
    pub db: &'a sea_orm::DatabaseConnection,
}

impl<'a> WorkflowResolverRepo<'a> {
    pub fn new(db: &'a sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }

    /// The leader of the user's primary org unit (`LEADER` approvers).
    ///
    /// Chain: active org links (primary first) → `sys_org_units.leader_id`.
    /// A user with no org, or an org with no leader, fails here rather than
    /// leaving the instance stuck.
    pub async fn resolve_org_leader(
        &self,
        tenant_id: i64,
        user_id: i64,
    ) -> Result<i64, StatusError> {
        let links = sys_user_org_units::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_user_org_units::Column::UserId.eq(user_id))
                    .add(sys_user_org_units::Column::Status.eq(ACTIVE))
                    .add(sys_user_org_units::Column::TenantId.eq(tenant_id))
                    .add(sys_user_org_units::Column::DeletedAt.is_null()),
            )
            .order_by_desc(sys_user_org_units::Column::IsPrimary)
            .all(self.db)
            .await
            .map_err(db_err)?;

        for link in links {
            let Some(org_unit_id) = link.org_unit_id.filter(|v| *v != 0) else {
                continue;
            };
            let unit = sys_org_units::Entity::find_by_id(org_unit_id)
                .filter(
                    sea_orm::Condition::all()
                        .add(sys_org_units::Column::TenantId.eq(tenant_id))
                        .add(sys_org_units::Column::DeletedAt.is_null()),
                )
                .one(self.db)
                .await
                .map_err(db_err)?;
            // A dangling link just means "try the next org".
            if let Some(leader) = unit.and_then(|u| u.leader_id).filter(|v| *v != 0) {
                return Ok(leader);
            }
        }
        Err(unresolved(
            "no org leader found for user",
        ))
    }

    /// Every user holding the role (`ROLE` approvers — the tenant admin's
    /// approval-group idiom). Role enablement is the login chain's business;
    /// resolution does not re-filter.
    pub async fn resolve_role_users(
        &self,
        tenant_id: i64,
        role_id: i64,
    ) -> Result<Vec<i64>, StatusError> {
        let links = sys_user_roles::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_user_roles::Column::RoleId.eq(role_id))
                    .add(sys_user_roles::Column::TenantId.eq(tenant_id))
                    .add(sys_user_roles::Column::DeletedAt.is_null()),
            )
            .all(self.db)
            .await
            .map_err(db_err)?;

        let mut user_ids: Vec<i64> = Vec::with_capacity(links.len());
        for link in links {
            if let Some(uid) = link.user_id.filter(|v| *v != 0) {
                if !user_ids.contains(&uid) {
                    user_ids.push(uid);
                }
            }
        }
        if user_ids.is_empty() {
            return Err(unresolved("no user found for role"));
        }
        Ok(user_ids)
    }

    /// The tenant's role id for a code; 0 when unknown (the caller decides the
    /// fallback). The definition bootstrap welds the id into `node_config`,
    /// because the SPI resolves `ROLE` rules by id.
    pub async fn resolve_role_id_by_code(
        &self,
        tenant_id: i64,
        code: &str,
    ) -> Result<i64, StatusError> {
        let row = sys_roles::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_roles::Column::TenantId.eq(tenant_id))
                    .add(sys_roles::Column::Code.eq(code))
                    .add(sys_roles::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)?;
        Ok(row.map_or(0, |r| r.id))
    }

    /// Batch name lookup for list rendering; unknown users are absent.
    pub async fn resolve_usernames(
        &self,
        tenant_id: i64,
        user_ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, String>, StatusError> {
        let mut names = std::collections::HashMap::with_capacity(user_ids.len());
        if user_ids.is_empty() {
            return Ok(names);
        }
        let rows = sys_users::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_users::Column::Id.is_in(user_ids.to_vec()))
                    .add(sys_users::Column::TenantId.eq(tenant_id))
                    .add(sys_users::Column::DeletedAt.is_null()),
            )
            .all(self.db)
            .await
            .map_err(db_err)?;
        for user in rows {
            if !user.username.is_empty() {
                names.insert(user.id, user.username);
            }
        }
        Ok(names)
    }

    /// Whether the target exists and is `NORMAL` — a forward must not land on
    /// a missing or disabled account.
    pub async fn user_is_active(
        &self,
        tenant_id: i64,
        user_id: i64,
    ) -> Result<bool, StatusError> {
        if user_id == 0 {
            return Ok(false);
        }
        let count = sys_users::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_users::Column::Id.eq(user_id))
                    .add(sys_users::Column::TenantId.eq(tenant_id))
                    .add(sys_users::Column::Status.eq(USER_NORMAL))
                    .add(sys_users::Column::DeletedAt.is_null()),
            )
            .count(self.db)
            .await
            .map_err(db_err)?;
        Ok(count > 0)
    }

    /// The position's active holders (`POSITION` approvers; may be several —
    /// they feed the all/any strategy).
    pub async fn resolve_position_holders(
        &self,
        tenant_id: i64,
        position_id: i64,
    ) -> Result<Vec<i64>, StatusError> {
        let links = sys_user_positions::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_user_positions::Column::PositionId.eq(position_id))
                    .add(sys_user_positions::Column::Status.eq(ACTIVE))
                    .add(sys_user_positions::Column::TenantId.eq(tenant_id))
                    .add(sys_user_positions::Column::DeletedAt.is_null()),
            )
            .all(self.db)
            .await
            .map_err(db_err)?;

        let user_ids: Vec<i64> = links
            .into_iter()
            .filter_map(|l| l.user_id.filter(|v| *v != 0))
            .collect();
        if user_ids.is_empty() {
            return Err(unresolved(
                "no active holder found for position",
            ));
        }
        Ok(user_ids)
    }

    /// The position's code→id for a tenant, 0 when unknown.
    pub async fn resolve_position_id_by_code(
        &self,
        tenant_id: i64,
        code: &str,
    ) -> Result<i64, StatusError> {
        let row = sys_positions::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(sys_positions::Column::TenantId.eq(tenant_id))
                    .add(SimpleExpr::from(sys_positions::Column::Code.eq(code)))
                    .add(sys_positions::Column::DeletedAt.is_null()),
            )
            .one(self.db)
            .await
            .map_err(db_err)?;
        Ok(row.map_or(0, |r| r.id))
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

    fn repo(db: &DatabaseConnection) -> WorkflowResolverRepo<'_> {
        WorkflowResolverRepo::new(db)
    }

    async fn org(db: &DatabaseConnection, tenant_id: i64, leader: Option<i64>) -> i64 {
        sys_org_units::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            name: Set("unit".to_owned()),
            leader_id: Set(leader),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("seed org")
        .id
    }

    async fn link(db: &DatabaseConnection, tenant_id: i64, user_id: i64, org_unit_id: i64, primary: bool) {
        sys_user_org_units::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            user_id: Set(Some(user_id)),
            org_unit_id: Set(Some(org_unit_id)),
            is_primary: Set(Some(primary)),
            status: Set(Some(ACTIVE.to_owned())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("seed link");
    }

    #[tokio::test]
    async fn the_primary_org_wins_but_a_dangling_one_falls_through() {
        let db = db().await;
        let headless = org(&db, 1, None).await;
        let led = org(&db, 1, Some(30)).await;
        link(&db, 1, 7, headless, true).await;
        link(&db, 1, 7, led, false).await;
        assert_eq!(repo(&db).resolve_org_leader(1, 7).await.unwrap(), 30);
    }

    #[tokio::test]
    async fn a_user_without_an_org_fails_rather_than_hanging() {
        let db = db().await;
        let err = repo(&db).resolve_org_leader(1, 7).await.unwrap_err();
        assert!(format!("{err:?}").contains("no org leader"));
    }

    #[tokio::test]
    async fn an_inactive_link_does_not_count() {
        let db = db().await;
        let led = org(&db, 1, Some(30)).await;
        sys_user_org_units::ActiveModel {
            tenant_id: Set(Some(1)),
            user_id: Set(Some(7)),
            org_unit_id: Set(Some(led)),
            status: Set(Some("DISABLED".to_owned())),
            ..Default::default()
        }
        .insert(&db)
        .await
        .unwrap();
        assert!(repo(&db).resolve_org_leader(1, 7).await.is_err());
    }

    #[tokio::test]
    async fn role_holders_come_back_deduped() {
        let db = db().await;
        for (user_id, role_id) in [(1_i64, 5_i64), (2, 5), (2, 5)] {
            sys_user_roles::ActiveModel {
                tenant_id: Set(Some(1)),
                user_id: Set(Some(user_id)),
                role_id: Set(Some(role_id)),
                ..Default::default()
            }
            .insert(&db)
            .await
            .unwrap();
        }
        let mut users = repo(&db).resolve_role_users(1, 5).await.unwrap();
        users.sort_unstable();
        assert_eq!(users, vec![1, 2]);
        // A role nobody holds fails.
        assert!(repo(&db).resolve_role_users(1, 9).await.is_err());
    }
}
