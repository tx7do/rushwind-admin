//! The tenant privacy face: the registry of tenant-scoped entities and
//! the application's error mapping for guard refusals.
//!
//! Tenancy declaration lives here and nowhere else — the same
//! single-source shape the reference keeps in its schema mixins. The
//! guards (`rushwind_storage_seaorm_privacy`) resolve the viewer's
//! tenancy against this registry on every statement: a tenant-scoped
//! table reached without a viewer identity is a server fault (fail
//! closed, never a silently dropped predicate); a tenant viewer's
//! statements conjoin `tenant_id`; platform/system viewers pass;
//! entities absent from the registry are global and pass unrestricted.
//!
//! Deliberately unregistered despite carrying a `tenant_id` column:
//! `sys_notification_channels` and `sys_notification_rules` — the
//! dispatch paths reach them without a request viewer, and their tenant
//! clamping stays the services' explicit-parameter job (the same shape
//! the reference keeps for those two tables).

use std::sync::OnceLock;

use rushwind_storage::Tenancy;
use rushwind_storage_seaorm_privacy::{PrivacyError, PrivacyRegistry};
use sea_orm::{ActiveModelTrait, Condition, DeleteMany, EntityTrait, Select, UpdateMany};

use crate::admin::data as entities;
use crate::data::Viewer;
use crate::state::{internal_error, not_found, StatusError};

/// The tenant-scoped entity registry, built once and shared for the
/// process lifetime. Registration panics on an entity without an integer
/// `tenant_id` column — a startup programming error the unit suite
/// catches long before a request arrives.
pub fn registry() -> &'static PrivacyRegistry {
    static REGISTRY: OnceLock<PrivacyRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        PrivacyRegistry::new()
            .tenant::<entities::sys_ai_agent_apps::Entity>()
            .tenant::<entities::sys_ai_agent_revisions::Entity>()
            .tenant::<entities::sys_ai_agent_runs::Entity>()
            .tenant::<entities::sys_ai_chunks::Entity>()
            .tenant::<entities::sys_ai_conversations::Entity>()
            .tenant::<entities::sys_ai_docs::Entity>()
            .tenant::<entities::sys_ai_knowledge_bases::Entity>()
            .tenant::<entities::sys_ai_messages::Entity>()
            .tenant::<entities::sys_ai_providers::Entity>()
            .tenant::<entities::sys_ai_usage_logs::Entity>()
            .tenant::<entities::sys_access_keys::Entity>()
            .tenant::<entities::sys_api_audit_logs::Entity>()
            .tenant::<entities::bi_dashboard_revisions::Entity>()
            .tenant::<entities::bi_dashboards::Entity>()
            .tenant::<entities::sys_data_access_audit_logs::Entity>()
            .tenant::<entities::sys_dict_entries::Entity>()
            .tenant::<entities::sys_dict_entry_i18n::Entity>()
            .tenant::<entities::sys_dict_types::Entity>()
            .tenant::<entities::files::Entity>()
            .tenant::<entities::internal_message_categories::Entity>()
            .tenant::<entities::internal_message_recipients::Entity>()
            .tenant::<entities::internal_messages::Entity>()
            .tenant::<entities::sys_leave_requests::Entity>()
            .tenant::<entities::sys_login_audit_logs::Entity>()
            .tenant::<entities::sys_login_policies::Entity>()
            .tenant::<entities::sys_operation_audit_logs::Entity>()
            .tenant::<entities::sys_org_units::Entity>()
            .tenant::<entities::sys_permission_audit_logs::Entity>()
            .tenant::<entities::sys_policy_evaluation_logs::Entity>()
            .tenant::<entities::sys_positions::Entity>()
            .tenant::<entities::print_templates::Entity>()
            .tenant::<entities::sys_role_field_permissions::Entity>()
            .tenant::<entities::sys_role_metadata::Entity>()
            .tenant::<entities::sys_role_org_units::Entity>()
            .tenant::<entities::sys_role_permissions::Entity>()
            .tenant::<entities::sys_roles::Entity>()
            .tenant::<entities::sys_tasks::Entity>()
            .tenant::<entities::sys_user_credentials::Entity>()
            .tenant::<entities::sys_user_mfa_factors::Entity>()
            .tenant::<entities::sys_user_org_units::Entity>()
            .tenant::<entities::sys_user_positions::Entity>()
            .tenant::<entities::sys_user_roles::Entity>()
            .tenant::<entities::sys_users::Entity>()
            .tenant::<entities::workflow_definitions::Entity>()
            .tenant::<entities::workflow_delegations::Entity>()
            .tenant::<entities::workflow_instances::Entity>()
            .tenant::<entities::workflow_logs::Entity>()
            .tenant::<entities::workflow_tasks::Entity>()
            // The fork's business module tables join the registry with
            // the same single declaration the admin tree uses.
            .tenant::<crate::modules::template::data::notices::Entity>()
    })
}

/// The guard's predicate resolution with the application's error
/// mapping. Every repository face funnels through here, so the
/// refusal shapes stay uniform: the missing-viewer fault is a 500
/// (a request chain lost its identity), an invisible row is a 404.
pub fn tenant_condition<E: EntityTrait>(viewer: &Viewer) -> Result<Option<Condition>, StatusError> {
    rushwind_storage_seaorm_privacy::tenant_condition::<E>(registry(), viewer).map_err(reject)
}

// The scoped statement builders with the registry baked in — the face
// repositories and services call. Each resolves the tenancy first and
// refuses (fail closed) before any statement exists.

/// A `SELECT` over the whole table, scoped; compose further filters and
/// finish with the usual `.all`/`.one`/`.count` awaits.
pub fn find_all_scoped<E: EntityTrait>(viewer: &Viewer) -> Result<Select<E>, StatusError> {
    rushwind_storage_seaorm_privacy::find_all_scoped::<E>(registry(), viewer).map_err(reject)
}

/// A `SELECT` restricted by the caller's filter, scoped.
pub fn find_one_scoped<E: EntityTrait>(
    viewer: &Viewer,
    filter: Condition,
) -> Result<Select<E>, StatusError> {
    rushwind_storage_seaorm_privacy::find_one_scoped::<E>(registry(), viewer, filter)
        .map_err(reject)
}

/// A `SELECT` by primary-key address, scoped: another tenant's row reads
/// exactly like an absent one.
pub fn find_by_id_scoped<E: EntityTrait>(
    viewer: &Viewer,
    id: i64,
) -> Result<Select<E>, StatusError> {
    rushwind_storage_seaorm_privacy::find_by_id_scoped::<E>(registry(), viewer, id).map_err(reject)
}

/// A `DELETE ... WHERE <filter>` scoped: a tenant actor cannot delete
/// outside its tenancy even when the filter names foreign ids.
pub fn delete_many_scoped<E: EntityTrait>(
    viewer: &Viewer,
    filter: Condition,
) -> Result<DeleteMany<E>, StatusError> {
    rushwind_storage_seaorm_privacy::delete_many_scoped::<E>(registry(), viewer, filter)
        .map_err(reject)
}

/// A `DELETE` by primary-key address, scoped.
pub fn delete_by_id_scoped<E: EntityTrait>(
    viewer: &Viewer,
    id: i64,
) -> Result<DeleteMany<E>, StatusError> {
    rushwind_storage_seaorm_privacy::delete_by_id_scoped::<E>(registry(), viewer, id)
        .map_err(reject)
}

/// An `UPDATE ... WHERE <filter>` scoped; the caller adds the column
/// expressions and executes.
pub fn update_many_scoped<E: EntityTrait>(
    viewer: &Viewer,
    filter: Condition,
) -> Result<UpdateMany<E>, StatusError> {
    rushwind_storage_seaorm_privacy::update_many_scoped::<E>(registry(), viewer, filter)
        .map_err(reject)
}

/// The refusal → error-envelope mapping.
pub fn reject(error: PrivacyError) -> StatusError {
    match error {
        PrivacyError::MissingViewer { table } => internal_error(format!(
            "missing viewer identity for tenant-scoped table `{table}`"
        )),
        PrivacyError::Invisible => not_found("record"),
    }
}

/// The invisible-row mapping with the caller's noun — the guards report
/// out-of-tenancy rows exactly like missing ones, and the caller knows
/// what the row was called.
pub fn invisible(what: &str) -> StatusError {
    not_found(what)
}

/// The create stamp as the plain i64 the entity columns carry: the
/// tenant viewer's id; platform/system rows stamp tenant 0. An
/// unidentified viewer is the guard refusal — a create with no identity
/// never silently lands in tenant 0.
pub fn stamp_or_zero<E: EntityTrait>(viewer: &Viewer) -> Result<i64, StatusError> {
    match rushwind_storage_seaorm_privacy::stamp_value::<E>(registry(), viewer).map_err(reject)? {
        Some(sea_orm::Value::BigInt(Some(id))) => Ok(id),
        _ => Ok(0),
    }
}

/// The create stamp applied to an assembled model: a tenant viewer's id
/// overrides whatever the payload carried (a tenant actor cannot create
/// into another tenant by writing the column itself); platform/system
/// keep the payload's explicit value.
pub fn stamp<E, A>(viewer: &Viewer, model: &mut A) -> Result<(), StatusError>
where
    E: EntityTrait,
    A: ActiveModelTrait<Entity = E>,
{
    rushwind_storage_seaorm_privacy::stamp::<E, A>(registry(), viewer, model).map_err(reject)
}

/// The viewer's tenant id when it is a tenant member — the raw id for
/// the special "own rows plus the platform's" predicates (notification
/// rules share platform rules downward), where the guard's strict
/// conjunction cannot express the OR. Platform/system answer `None`,
/// the same pass-through shape the guards use.
pub fn tenant_id_of(viewer: &Viewer) -> Option<i64> {
    match viewer.tenancy {
        Tenancy::Tenant(tid) if tid > 0 => Some(tid),
        _ => None,
    }
}
