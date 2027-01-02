//! AuditRepo — audit-log repos (login, api,
//! operation, data-access, permission, policy-evaluation): newest-first
//! listing with paging and id-addressed reads over the six append-only
//! tables, every face resolved through the tenant privacy registry — a
//! tenant viewer reads its tenant's rows, platform/system read across,
//! and a viewer with no identity is a server fault.

use sea_orm::{DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, Select};

use crate::admin::paging as admin_paging;
use crate::admin::state::{db_err, StatusError};
use crate::data::Viewer;
use crate::proto::pagination::PagingRequest;

use crate::admin::data::{
    sys_api_audit_logs, sys_data_access_audit_logs, sys_login_audit_logs, sys_operation_audit_logs,
    sys_permission_audit_logs, sys_policy_evaluation_logs,
};

pub struct AuditRepo<'a> {
    pub db: &'a DatabaseConnection,
    pub viewer: Viewer,
}

impl<'a> AuditRepo<'a> {
    pub fn new(db: &'a DatabaseConnection, viewer: Viewer) -> Self {
        Self { db, viewer }
    }
}

macro_rules! audit_face {
    ($paged:ident, $get:ident, $entity:ident) => {
        /// Newest-first listing scoped by the viewer's tenancy.
        pub async fn $paged(
            &self,
            req: &PagingRequest,
        ) -> Result<(Vec<$entity::Model>, u64), StatusError> {
            let select = self
                .scoped_select::<$entity::Entity>()?
                .order_by_desc($entity::Column::CreatedAt);
            admin_paging::fetch_paged(self.db, select, req).await
        }

        /// The row by id under the viewer's tenancy: another tenant's log
        /// reads exactly like an absent one.
        pub async fn $get(&self, id: i64) -> Result<Option<$entity::Model>, StatusError> {
            crate::privacy::find_by_id_scoped::<$entity::Entity>(&self.viewer, id)?
                .one(self.db)
                .await
                .map_err(db_err)
        }
    };
}

impl<'a> AuditRepo<'a> {
    /// The base select with the tenant predicate conjoined (the audit
    /// tables are append-only — no `deleted_at`, the tenant axis is the
    /// only scope).
    fn scoped_select<E: EntityTrait>(&self) -> Result<Select<E>, StatusError> {
        let select = E::find();
        match crate::privacy::tenant_condition::<E>(&self.viewer)? {
            Some(tenant) => Ok(select.filter(tenant)),
            None => Ok(select),
        }
    }

    audit_face!(paged_login, get_login, sys_login_audit_logs);
    audit_face!(paged_api, get_api, sys_api_audit_logs);
    audit_face!(paged_operation, get_operation, sys_operation_audit_logs);
    audit_face!(
        paged_data_access,
        get_data_access,
        sys_data_access_audit_logs
    );
    audit_face!(paged_permission, get_permission, sys_permission_audit_logs);
    audit_face!(
        paged_policy_evaluation,
        get_policy_evaluation,
        sys_policy_evaluation_logs
    );
}
