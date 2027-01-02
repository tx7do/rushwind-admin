//! Schema bootstrap — the framework's migration facility
//! (`rushwind-storage-seaorm-migration`) driven by this service's entity
//! catalog: every table derives from the definitions in [`crate::admin::data`],
//! applied once and tracked, at startup when the `database.migrate` gate
//! is on.

use rushwind_storage_seaorm_migration::{
    EntityTables, EntityTablesMigration, MigrationName, MigrationTrait, MigratorTrait,
    SchemaManager,
};
use sea_orm::{ConnectionTrait, DatabaseBackend};

use crate::admin::data;

pub struct Migrator;

/// Twelve entity-derived migrations (table list = the entity catalog),
/// backend-parameterized in dependency order. `Migrator` interleaves them
/// with the handwritten DDL migrations on Postgres in the original order;
/// the sqlite test face runs this list alone — entity tables already carry
/// the full current columns, and the init-following bare-SQL column/index
struct EntityMigrations {
    init: EntityTablesMigration,
    notification: EntityTablesMigration,
    notification_preference_template: EntityTablesMigration,
    monitor_alert: EntityTablesMigration,
    bi_dashboard: EntityTablesMigration,
    print_template: EntityTablesMigration,
    ai: EntityTablesMigration,
    bi_revisions: EntityTablesMigration,
    ai_agent_revisions: EntityTablesMigration,
    user_relations: EntityTablesMigration,
    workflow: EntityTablesMigration,
    business_modules: EntityTablesMigration,
}

impl EntityMigrations {
    fn new(backend: DatabaseBackend) -> Self {
        let init = EntityTables::new("m20250915_000001_init", backend)
            // audit
            .table::<data::sys_api_audit_logs::Entity>()
            .table::<data::sys_data_access_audit_logs::Entity>()
            .table::<data::sys_login_audit_logs::Entity>()
            .table::<data::sys_operation_audit_logs::Entity>()
            .table::<data::sys_permission_audit_logs::Entity>()
            .table::<data::sys_policy_evaluation_logs::Entity>()
            // identity
            .table::<data::sys_org_units::Entity>()
            .table::<data::sys_plan_modules::Entity>()
            .table::<data::sys_plan_quotas::Entity>()
            .table::<data::sys_plans::Entity>()
            .table::<data::sys_positions::Entity>()
            .table::<data::sys_tenants::Entity>()
            .table::<data::sys_user_credentials::Entity>()
            .table::<data::sys_user_mfa_factors::Entity>()
            .table::<data::sys_user_roles::Entity>()
            .table::<data::sys_users::Entity>()
            // misc
            .table::<data::files::Entity>()
            .table::<data::internal_message_categories::Entity>()
            .table::<data::internal_message_recipients::Entity>()
            .table::<data::internal_messages::Entity>()
            .table::<data::sys_access_keys::Entity>()
            .table::<data::sys_configs::Entity>()
            .table::<data::sys_dict_entries::Entity>()
            .table::<data::sys_dict_entry_i18n::Entity>()
            .table::<data::sys_dict_types::Entity>()
            .table::<data::sys_languages::Entity>()
            .table::<data::sys_login_policies::Entity>()
            .table::<data::sys_notification_channels::Entity>()
            .table::<data::sys_script_logs::Entity>()
            .table::<data::sys_scripts::Entity>()
            .table::<data::sys_tasks::Entity>()
            // rbac
            .table::<data::sys_apis::Entity>()
            .table::<data::sys_menus::Entity>()
            .table::<data::sys_permission_apis::Entity>()
            .table::<data::sys_permission_groups::Entity>()
            .table::<data::sys_permission_menus::Entity>()
            .table::<data::sys_permissions::Entity>()
            .table::<data::sys_role_field_permissions::Entity>()
            .table::<data::sys_role_metadata::Entity>()
            .table::<data::sys_role_org_units::Entity>()
            .table::<data::sys_role_permissions::Entity>()
            .table::<data::sys_roles::Entity>()
            .build();
        let notification = EntityTables::new("m20250923_000001_notification", backend)
            .table::<data::sys_notification_deliveries::Entity>()
            .table::<data::sys_notification_rules::Entity>()
            .build();
        let notification_preference_template =
            EntityTables::new("m20251105_000001_notification_preference_template", backend)
                .table::<data::sys_notification_preferences::Entity>()
                .table::<data::sys_notification_templates::Entity>()
                .build();
        let monitor_alert = EntityTables::new("m20251105_000003_monitor_alert", backend)
            .table::<data::sys_monitor_alert_rules::Entity>()
            .build();
        let bi_dashboard = EntityTables::new("m20251105_000006_bi_dashboard", backend)
            .table::<data::bi_dashboards::Entity>()
            .build();
        let print_template = EntityTables::new("m20251105_000007_print_template", backend)
            .table::<data::print_templates::Entity>()
            .build();
        let ai = EntityTables::new("m20251105_000008_ai", backend)
            .table::<data::sys_ai_providers::Entity>()
            .table::<data::sys_ai_agent_apps::Entity>()
            .table::<data::sys_ai_agent_runs::Entity>()
            .table::<data::sys_ai_conversations::Entity>()
            .table::<data::sys_ai_messages::Entity>()
            .table::<data::sys_ai_knowledge_bases::Entity>()
            .table::<data::sys_ai_docs::Entity>()
            .table::<data::sys_ai_chunks::Entity>()
            .table::<data::sys_ai_usage_logs::Entity>()
            .build();
        let bi_revisions = EntityTables::new("m20251105_000011_bi_revisions", backend)
            .table::<data::bi_dashboard_revisions::Entity>()
            .build();
        let ai_agent_revisions = EntityTables::new("m20251105_000015_ai_agent_revisions", backend)
            .table::<data::sys_ai_agent_revisions::Entity>()
            .build();
        // User-org/position relation tables: the entities landed after init
        // (existing environments rebuild via the new migration; fresh runs all).
        let user_relations = EntityTables::new("m20261126_000001_user_relations", backend)
            .table::<data::sys_user_org_units::Entity>()
            .table::<data::sys_user_positions::Entity>()
            .build();
        // Workflow engine tables (definitions → instances → tasks/tokens/logs)
        // plus the delegation table and the demo business ticket.
        let workflow = EntityTables::new("m20261208_000001_workflow", backend)
            .table::<data::workflow_definitions::Entity>()
            .table::<data::workflow_instances::Entity>()
            .table::<data::workflow_tasks::Entity>()
            .table::<data::workflow_tokens::Entity>()
            .table::<data::workflow_logs::Entity>()
            .table::<data::workflow_delegations::Entity>()
            .table::<data::sys_leave_requests::Entity>()
            .build();
        // The business-module registry (issue #29): the built-in enum modules
        // and custom business modules register by code here.
        let business_modules = EntityTables::new("m20261230_000002_business_modules", backend)
            .table::<data::sys_business_modules::Entity>()
            .build();
        Self {
            init,
            notification,
            notification_preference_template,
            monitor_alert,
            bi_dashboard,
            print_template,
            ai,
            bi_revisions,
            ai_agent_revisions,
            user_relations,
            workflow,
            business_modules,
        }
    }

    /// The list flattened in migration order. Consumers are the two sqlite
    /// test faces (the unit-test gated form and the integration pub form) —
    fn into_vec(self) -> Vec<EntityTablesMigration> {
        vec![
            self.init,
            self.notification,
            self.notification_preference_template,
            self.monitor_alert,
            self.bi_dashboard,
            self.print_template,
            self.ai,
            self.bi_revisions,
            self.ai_agent_revisions,
            self.user_relations,
            self.workflow,
            self.business_modules,
        ]
    }
}

impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        let EntityMigrations {
            init,
            notification,
            notification_preference_template,
            monitor_alert,
            bi_dashboard,
            print_template,
            ai,
            bi_revisions,
            ai_agent_revisions,
            user_relations,
            workflow,
            business_modules,
        } = EntityMigrations::new(DatabaseBackend::Postgres);
        vec![
            Box::new(init),
            Box::new(notification),
            Box::new(ChannelWebhookColumns),
            Box::new(notification_preference_template),
            Box::new(ChannelSettingsSmsColumns),
            Box::new(monitor_alert),
            Box::new(RoleParentColumn),
            Box::new(UserLocaleColumn),
            Box::new(RoleHomePathColumn),
            Box::new(bi_dashboard),
            Box::new(print_template),
            Box::new(ai),
            Box::new(AiChunkVectorColumn),
            Box::new(AiSearchIndexTable),
            Box::new(bi_revisions),
            Box::new(BiRevisionIndexes),
            Box::new(ai_agent_revisions),
            Box::new(AiAgentRevisionIndexes),
            Box::new(ApiEndpointIdentity),
            Box::new(PermissionMenuFullPath),
            Box::new(IdWidenU64),
            Box::new(PermissionGroupCode),
            Box::new(AiSearchIndexUtcTime),
            Box::new(user_relations),
            Box::new(workflow),
            Box::new(business_modules),
            Box::new(NotificationSubscriptionTable),
            Box::new(DeliveryReceiptColumns),
            Box::new(ChannelTenantIdColumn),
            Box::new(NotificationRuleMergeColumns),
            Box::new(TimestamptzColumns),
            Box::new(ColumnComments),
            Box::new(SeedOwnershipColumns),
            Box::new(TaskNameColumn),
            Box::new(ModuleCodeColumns),
            Box::new(TenantTenancyUniqueIndexes),
        ]
    }
}

/// The sqlite test face: runs the entity-derived list only (columns = the
/// current entity set) through sea-orm-migration's same tracked
#[cfg(test)]
pub(crate) struct SqliteTestMigrator;

/// The integration-reachable form of the same list: `#[cfg(test)]` items
/// are invisible to tests/ integration tests (those build only with lib
/// unit tests), so full-route integration tests build their database
pub struct SqliteIntegrationMigrator;

impl MigratorTrait for SqliteIntegrationMigrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        EntityMigrations::new(DatabaseBackend::Sqlite)
            .into_vec()
            .into_iter()
            .map(|m| Box::new(m) as Box<dyn MigrationTrait>)
            .collect()
    }
}

/// Builds the full entity schema for integration tests (a file-shaped
pub async fn sqlite_integration_schema(db: &sea_orm::DatabaseConnection) {
    SqliteIntegrationMigrator::up(db, None)
        .await
        .expect("sqlite integration schema up");
}

#[cfg(test)]
impl MigratorTrait for SqliteTestMigrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        EntityMigrations::new(DatabaseBackend::Sqlite)
            .into_vec()
            .into_iter()
            .map(|m| Box::new(m) as Box<dyn MigrationTrait>)
            .collect()
    }
}

/// The WEBHOOK outbound four columns the reference N/C contract added to
/// the channel tables (PG adds columns without backfill; legacy NULL rows
struct ChannelWebhookColumns;

impl MigrationName for ChannelWebhookColumns {
    fn name(&self) -> &str {
        "m20250923_000002_channel_webhook"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for ChannelWebhookColumns {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_notification_channels \
                 ADD COLUMN IF NOT EXISTS webhook_url varchar, \
                 ADD COLUMN IF NOT EXISTS webhook_secret varchar, \
                 ADD COLUMN IF NOT EXISTS webhook_sign_style varchar, \
                 ADD COLUMN IF NOT EXISTS webhook_payload_template varchar",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The ce8ab49 vintage EXT settings block + SMS outbound columns and
/// sender display-name columns added to the channel tables (PG adds
/// columns without backfill; legacy NULL rows mean "this face did not
struct ChannelSettingsSmsColumns;

impl MigrationName for ChannelSettingsSmsColumns {
    fn name(&self) -> &str {
        "m20251105_000002_channel_settings_sms"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for ChannelSettingsSmsColumns {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_notification_channels \
                 ADD COLUMN IF NOT EXISTS settings text, \
                 ADD COLUMN IF NOT EXISTS sms_provider varchar, \
                 ADD COLUMN IF NOT EXISTS sms_access_key_id varchar, \
                 ADD COLUMN IF NOT EXISTS sms_access_secret varchar, \
                 ADD COLUMN IF NOT EXISTS sms_sign_name varchar, \
                 ADD COLUMN IF NOT EXISTS sms_template_code varchar, \
                 ADD COLUMN IF NOT EXISTS sms_app_id varchar, \
                 ADD COLUMN IF NOT EXISTS sms_region varchar, \
                 ADD COLUMN IF NOT EXISTS smtp_from_name varchar",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The delivery-ledger receipt columns (the outbound-provider
/// reconciliation face): `sent_at` marks completion for SENT rows,
/// `provider_id` carries the provider-side message/request id. PG adds
/// columns without backfill; legacy NULL rows mean "no receipt recorded".
struct DeliveryReceiptColumns;

impl MigrationName for DeliveryReceiptColumns {
    fn name(&self) -> &str {
        "m20261206_000002_delivery_receipt_columns"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for DeliveryReceiptColumns {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_notification_deliveries \
                 ADD COLUMN IF NOT EXISTS sent_at timestamptz, \
                 ADD COLUMN IF NOT EXISTS provider_id varchar",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The channel tenant-ization column: owning tenant (0 = platform).
/// PG adds the column with a default so existing rows land at the
/// platform automatically; the (tenant_id, name) relaxation needs no
/// index surgery here — the entity-derived DDL never carried a name
/// unique index on this side (nothing to drop).
struct ChannelTenantIdColumn;

impl MigrationName for ChannelTenantIdColumn {
    fn name(&self) -> &str {
        "m20261206_000003_channel_tenant_id"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for ChannelTenantIdColumn {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_notification_channels                  ADD COLUMN IF NOT EXISTS tenant_id bigint DEFAULT 0",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The retired subscription table: created the standalone
/// `notification_subscriptions` table before the merge folded it into the
/// rule table. Databases that ran it still carry its row in
/// `seaql_migrations`, so the name must stay registered — the DDL is a
/// guarded no-op (the table is created if absent, then the merge migration
/// copies and drops it on the same run).
struct NotificationSubscriptionTable;

impl MigrationName for NotificationSubscriptionTable {
    fn name(&self) -> &str {
        "m20261206_000001_notification_subscription"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for NotificationSubscriptionTable {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE TABLE IF NOT EXISTS notification_subscriptions (\
                 id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, \
                 tenant_id bigint, event_type varchar, channel varchar, \
                 user_ids json, emails json, channel_id bigint, \
                 is_enabled boolean DEFAULT true, remark varchar, \
                 created_by bigint, updated_by bigint, \
                 created_at timestamptz, updated_at timestamptz)",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The subscription merge (upstream four-in-one): the rule table becomes the
/// single configuration point — it gains the tenant stamp, the webhook /
/// SMS parameter columns and the three audience columns, and the separate
/// subscription table goes away. Rules are the surviving row set, so the
/// old subscription rows are folded in before the drop: an environment that
/// already configured subscriptions keeps every recipient.
struct NotificationRuleMergeColumns;

impl MigrationName for NotificationRuleMergeColumns {
    fn name(&self) -> &str {
        "m20261207_000001_notification_rule_merge"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for NotificationRuleMergeColumns {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                r#"
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS tenant_id bigint DEFAULT 0;
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS channel_id bigint;
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS webhook_url varchar(512);
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS webhook_secret varchar(512);
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS webhook_sign_style varchar(32) DEFAULT 'CUSTOM';
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS webhook_payload_template text;
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS sms_template_code varchar(128);
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS user_ids jsonb;
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS emails jsonb;
                ALTER TABLE sys_notification_rules ADD COLUMN IF NOT EXISTS phones jsonb;
                "#,
            )
            .await?;
        // Fold the surviving subscription rows into the rule table. Guarded
        // on the table's existence so a fresh database (never carrying the
        // old table) skips the copy; the enum/text columns map 1:1 and the
        // rows keep their tenant stamp, so a tenant's audience stays its own.
        manager
            .get_connection()
            .execute_unprepared(
                r#"
                DO $$
                BEGIN
                    IF to_regclass('notification_subscriptions') IS NOT NULL THEN
                        INSERT INTO sys_notification_rules
                            (tenant_id, event_type, channel, channel_id, user_ids,
                             emails, is_enabled, remark, created_by, updated_by,
                             created_at, updated_at)
                        SELECT tenant_id, event_type, channel, channel_id, user_ids,
                               emails, is_enabled, remark, created_by, updated_by,
                               created_at, updated_at
                        FROM notification_subscriptions;
                        DROP TABLE notification_subscriptions;
                    END IF;
                END $$;
                "#,
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// Applies pending migrations. Called before seeding on startup.
/// Applies one migration per step: on failure the log carries the last
/// successful migration name — otherwise PG reports only an in-transaction
pub async fn run(db: &sea_orm::DatabaseConnection) -> Result<(), String> {
    let total = <Migrator as MigratorTrait>::migrations().len() as u32;
    let mut last_applied = String::from("<start>");
    for _ in 0..=total {
        let applied = <Migrator as MigratorTrait>::get_applied_migrations(db)
            .await
            .map_err(|e| format!("schema migrate list: {e}"))?;
        if applied.len() as u32 >= total {
            return Ok(());
        }
        let before: Vec<String> = applied.iter().map(|m| m.name().to_string()).collect();
        Migrator::up(db, Some(1)).await.map_err(|e| {
            tracing::error!(target: "rushwind.admin.migrate", "migrate failed right after {last_applied}");
            format!("schema migrate: {e}")
        })?;
        let applied = <Migrator as MigratorTrait>::get_applied_migrations(db)
            .await
            .map_err(|e| format!("schema migrate list: {e}"))?;
        // up(Some(1)) applies the OLDEST pending migration — the set
        // diff names it exactly. (max-by-name would print whichever
        // applied row sorts last lexicographically, which is not the
        // one this step ran: the failure anchor would then point the
        // operator at the wrong DDL.)
        if let Some(applied_now) = applied
            .iter()
            .map(|m| m.name().to_string())
            .find(|name| !before.contains(name))
        {
            tracing::info!(target: "rushwind.admin.migrate", "applied {applied_now}");
            last_applied = applied_now;
        }
    }
    Ok(())
}

/// The parent-role column ce8ab49's role-inheritance wave added to
struct RoleParentColumn;

impl MigrationName for RoleParentColumn {
    fn name(&self) -> &str {
        "m20251105_000004_role_parent"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for RoleParentColumn {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_roles \
                 ADD COLUMN IF NOT EXISTS parent_id integer",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The home-route column the per-role default landing wave (issue #12)
/// added to sys_roles (NULL = the system default landing; multi-role users
struct RoleHomePathColumn;

impl MigrationName for RoleHomePathColumn {
    fn name(&self) -> &str {
        "m20251119_000001_role_home_path"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for RoleHomePathColumn {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_roles \
                 ADD COLUMN IF NOT EXISTS home_path varchar",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The preferred-language column ce8ab49 added to sys_users (transactional
/// email renders by it; empty = follow the request's Accept-Language).
struct UserLocaleColumn;

impl MigrationName for UserLocaleColumn {
    fn name(&self) -> &str {
        "m20251105_000005_user_locale"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for UserLocaleColumn {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_users \
                 ADD COLUMN IF NOT EXISTS locale varchar",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// RAG vector column bootstrapping (idempotent): `CREATE EXTENSION IF NOT
/// EXISTS vector` + the fixed-dimension `sys_ai_chunks.embedding
/// vector(1536)`. The extension needs a superuser; any failure does NOT
/// block the migration chain (RAG degrades, everything else stands) — the
/// reference MigrateVectorColumn's log-only-failure semantics. Rebuilding
/// a legacy non-fixed/different-dimension column in place (vectors wiped
struct AiChunkVectorColumn;

impl MigrationName for AiChunkVectorColumn {
    fn name(&self) -> &str {
        "m20251105_000009_ai_chunk_vector"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AiChunkVectorColumn {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        let conn = manager.get_connection();
        // Migrations run inside a transaction: any failing statement aborts
        // the whole PG transaction with no way to swallow and continue —
        // "CREATE EXTENSION failed, still add the column" does not hold in
        // this execution model. So when the extension is absent (no
        let has_vector = conn
            .query_one_raw(sea_orm::Statement::from_string(
                manager.get_database_backend(),
                "SELECT 1 FROM pg_extension WHERE extname = 'vector'",
            ))
            .await
            .map(|r| r.is_some())
            .unwrap_or(false);
        tracing::info!(target: "rushwind.admin.migrate", "pg_extension vector present = {has_vector}");
        if !has_vector {
            return Ok(());
        }
        conn.execute_unprepared(
            "ALTER TABLE sys_ai_chunks ADD COLUMN IF NOT EXISTS embedding vector(1536)",
        )
        .await
        .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The menu semantic-search index table (isomorphic to the reference
/// buildSearchIndexSQL; the embedding dimension is fixed at 1536 — mixed
/// dimensions make `<=>` fail whole-query at read time; fixing the
/// dimension moves the failure to write time). The table needs the vector
struct AiSearchIndexTable;

impl MigrationName for AiSearchIndexTable {
    fn name(&self) -> &str {
        "m20251105_000010_ai_search_index"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AiSearchIndexTable {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        // Same as above: without the vector type (extension missing) the
        // table build errors out and the transaction cannot continue — skip
        let has_vector = manager
            .get_connection()
            .query_one_raw(sea_orm::Statement::from_string(
                manager.get_database_backend(),
                "SELECT 1 FROM pg_extension WHERE extname = 'vector'",
            ))
            .await
            .map(|r| r.is_some())
            .unwrap_or(false);
        if !has_vector {
            return Ok(());
        }
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE TABLE IF NOT EXISTS sys_ai_search_index (\
                 id BIGSERIAL PRIMARY KEY, \
                 created_at TIMESTAMP DEFAULT (NOW() AT TIME ZONE 'UTC'), \
                 item_type VARCHAR(20) NOT NULL DEFAULT 'menu', \
                 item_id BIGINT NOT NULL, \
                 title TEXT NOT NULL, \
                 route TEXT NOT NULL DEFAULT '', \
                 embedding vector(1536))",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The semantic-search index table's time-column normalization (a page
/// from the UTC clock-unification history): the build-time DDL declared
/// created_at TIMESTAMPTZ while the entity column family was then naive
/// timestamp, and this handwritten table was pulled back to naive for
/// family alignment. That direction was reversed wholesale in the
/// 2026-11-28 wave (the stored family is now timestamptz; this table's
struct AiSearchIndexUtcTime;

impl MigrationName for AiSearchIndexUtcTime {
    fn name(&self) -> &str {
        "m20251120_000001_ai_search_index_utc_time"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AiSearchIndexUtcTime {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        let conn = manager.get_connection();
        let is_timestamptz = conn
            .query_one_raw(sea_orm::Statement::from_string(
                manager.get_database_backend(),
                "SELECT 1 FROM information_schema.columns \
                 WHERE table_name = 'sys_ai_search_index' \
                 AND column_name = 'created_at' \
                 AND data_type = 'timestamp with time zone'",
            ))
            .await
            .map(|r| r.is_some())
            .unwrap_or(false);
        if !is_timestamptz {
            return Ok(());
        }
        conn.execute_unprepared(
            "ALTER TABLE sys_ai_search_index \
             ALTER COLUMN created_at \
               TYPE timestamp USING created_at AT TIME ZONE 'UTC', \
             ALTER COLUMN created_at SET DEFAULT (NOW() AT TIME ZONE 'UTC')",
        )
        .await
        .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The version-snapshot table's two indexes (the reference
/// uidx_bi_revisions_dash_version / idx_bi_revisions_dash_created): one
struct BiRevisionIndexes;

impl MigrationName for BiRevisionIndexes {
    fn name(&self) -> &str {
        "m20251105_000012_bi_revision_indexes"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for BiRevisionIndexes {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX IF NOT EXISTS uidx_bi_revisions_dash_version \
                 ON sys_bi_dashboard_revisions (dashboard_id, version); \
                 CREATE INDEX IF NOT EXISTS idx_bi_revisions_dash_created \
                 ON sys_bi_dashboard_revisions (dashboard_id, created_at)",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The authorization-binding identity migration (upstream 7eb7f9f0
/// semantics): the binding key moves from api_id to the (path, method)
/// endpoint snapshot. Dedupe sys_apis first (same (path,method) keeps the
/// smallest id — the old unique key (module,path,method,scope) allowed
struct ApiEndpointIdentity;

impl MigrationName for ApiEndpointIdentity {
    fn name(&self) -> &str {
        "m20251105_000013_api_endpoint_identity"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for ApiEndpointIdentity {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared(
            // Dedupe first: NULL/empty identity rows are not any endpoint and
            // stay out (GROUP BY lumps NULLs together; a whole-table NOT IN
            "DELETE FROM sys_apis \
             WHERE path IS NOT NULL AND path <> '' AND method IS NOT NULL AND method <> '' \
             AND id NOT IN ( \
               SELECT MIN(id) FROM sys_apis \
               WHERE path IS NOT NULL AND path <> '' AND method IS NOT NULL AND method <> '' \
               GROUP BY path, method)",
        )
        .await?;
        conn.execute_unprepared(
            "ALTER TABLE sys_permission_apis \
             ADD COLUMN IF NOT EXISTS endpoint_path varchar(255), \
             ADD COLUMN IF NOT EXISTS endpoint_method varchar(16)",
        )
        .await?;
        conn.execute_unprepared(
            "UPDATE sys_permission_apis p \
             SET endpoint_path = a.path, endpoint_method = a.method \
             FROM sys_apis a \
             WHERE p.api_id = a.id \
               AND (p.endpoint_path IS NULL OR p.endpoint_method IS NULL)",
        )
        .await?;
        conn.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS uidx_sys_apis_path_method \
             ON sys_apis (path, method); \
             CREATE INDEX IF NOT EXISTS idx_perm_api_endpoint \
             ON sys_permission_apis (endpoint_path, endpoint_method)",
        )
        .await
        .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The menu authorization-binding key migration (upstream 836334e3
/// semantics): menu_id → full-path snapshot. Backfill assembles full
struct PermissionMenuFullPath;

impl MigrationName for PermissionMenuFullPath {
    fn name(&self) -> &str {
        "m20251105_000014_permission_menu_full_path"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for PermissionMenuFullPath {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared(
            "ALTER TABLE sys_permission_menus \
             ADD COLUMN IF NOT EXISTS full_path varchar(512)",
        )
        .await?;
        conn.execute_unprepared(
            "WITH RECURSIVE walk AS ( \
               SELECT id, path, parent_id, path AS full_path \
                 FROM sys_menus WHERE parent_id IS NULL \
               UNION ALL \
               SELECT m.id, m.path, m.parent_id, w.full_path || m.path \
                 FROM sys_menus m JOIN walk w ON m.parent_id = w.id \
             ) \
             UPDATE sys_permission_menus pm \
                SET full_path = w.full_path \
               FROM walk w \
              WHERE pm.menu_id = w.id \
                AND (pm.full_path IS NULL OR pm.full_path = '')",
        )
        .await?;
        conn.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_perm_menu_full_path \
             ON sys_permission_menus (permission_id, full_path)",
        )
        .await
        .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The agent version-snapshot table's indexes (isomorphic to the
/// reference schema indexes): history lists by app, newest first.
struct AiAgentRevisionIndexes;

impl MigrationName for AiAgentRevisionIndexes {
    fn name(&self) -> &str {
        "m20251105_000016_ai_agent_revision_indexes"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AiAgentRevisionIndexes {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_ai_agent_revisions_app_created \
                 ON sys_ai_agent_revisions (app_id, created_at)",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The permission-group natural-key migration (issue #9): the `code`
/// column carries the sync MERGE alignment anchor. Existing rows backfill
/// 'g'||id as an upgrade marker — after a sync, "unreferenced g-code rows"
/// are exactly the legacy derived groups (the English-key era) plus manual
struct PermissionGroupCode;

impl MigrationName for PermissionGroupCode {
    fn name(&self) -> &str {
        "m20251117_000001_permission_group_code"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for PermissionGroupCode {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_permission_groups \
                 ADD COLUMN IF NOT EXISTS code varchar; \
                 UPDATE sys_permission_groups SET code = 'g' || id WHERE code IS NULL",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// b5b336d9's id upgrade chain: entity identity fields u32→u64, Postgres
/// column types int/serial → bigint/bigserial. Entity-driven table builds
/// are born bigint on fresh databases; this migration widens the same
/// named columns on existing ones (int→bigint is a pure widening, lossless
struct IdWidenU64;

impl MigrationName for IdWidenU64 {
    fn name(&self) -> &str {
        "m20251110_000001_id_widen_u64"
    }
}

/// (table, id-ish columns) — exported from the entity definitions (one-to-one
/// with crate::admin::data's u64 fields; metric/ordinal columns excluded).
const ID_WIDEN_TABLES: &[(&str, &[&str])] = &[
    (
        "sys_ai_providers",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_ai_agent_apps",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_ai_agent_runs",
        &["id", "tenant_id", "app_id", "user_id"],
    ),
    (
        "sys_ai_conversations",
        &[
            "id",
            "tenant_id",
            "provider_id",
            "user_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_ai_messages",
        &["id", "tenant_id", "conversation_id", "user_id"],
    ),
    (
        "sys_ai_knowledge_bases",
        &["id", "tenant_id", "provider_id", "user_id"],
    ),
    ("sys_ai_docs", &["id", "tenant_id", "base_id", "user_id"]),
    ("sys_ai_chunks", &["id", "tenant_id", "doc_id"]),
    (
        "sys_ai_usage_logs",
        &[
            "id",
            "tenant_id",
            "provider_id",
            "conversation_id",
            "user_id",
        ],
    ),
    (
        "sys_ai_agent_revisions",
        &["id", "tenant_id", "app_id", "created_by"],
    ),
    ("sys_api_audit_logs", &["id", "tenant_id", "user_id"]),
    ("sys_operation_audit_logs", &["id", "tenant_id", "user_id"]),
    ("sys_login_audit_logs", &["id", "tenant_id", "user_id"]),
    (
        "sys_data_access_audit_logs",
        &["id", "tenant_id", "user_id"],
    ),
    (
        "sys_permission_audit_logs",
        &["id", "tenant_id", "operator_id"],
    ),
    (
        "sys_policy_evaluation_logs",
        &[
            "id",
            "tenant_id",
            "user_id",
            "membership_id",
            "permission_id",
            "policy_id",
        ],
    ),
    (
        "bi_dashboards",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_bi_dashboard_revisions",
        &["id", "tenant_id", "dashboard_id", "created_by"],
    ),
    (
        "sys_dict_types",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_dict_entries",
        &[
            "id",
            "tenant_id",
            "type_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_dict_entry_i18n",
        &[
            "id",
            "tenant_id",
            "entry_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_languages",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_users",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_user_credentials",
        &[
            "id",
            "tenant_id",
            "user_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_user_mfa_factors",
        &[
            "id",
            "tenant_id",
            "user_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_user_roles",
        &[
            "id",
            "tenant_id",
            "user_id",
            "role_id",
            "assigned_by",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_org_units",
        &[
            "id",
            "tenant_id",
            "parent_id",
            "leader_id",
            "legal_entity_org_id",
            "contact_user_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_positions",
        &[
            "id",
            "tenant_id",
            "org_unit_id",
            "reports_to_position_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_tenants",
        &[
            "id",
            "admin_user_id",
            "plan_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_plans",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_plan_modules",
        &["id", "plan_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_plan_quotas",
        &["id", "plan_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "internal_messages",
        &[
            "id",
            "tenant_id",
            "sender_id",
            "category_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "internal_message_categories",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "internal_message_recipients",
        &[
            "id",
            "tenant_id",
            "message_id",
            "recipient_user_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "monitor_alert_rules",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_notification_channels",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_notification_rules",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_notification_deliveries",
        &[
            "id",
            "channel_id",
            "recipient_user_id",
            "related_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "notification_preferences",
        &["id", "user_id", "created_by", "updated_by"],
    ),
    (
        "notification_templates",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_tasks",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_scripts",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    ("sys_script_logs", &["id", "script_id"]),
    (
        "sys_access_keys",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_configs",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_login_policies",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "files",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "print_templates",
        &["id", "tenant_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_roles",
        &[
            "id",
            "tenant_id",
            "parent_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_role_permissions",
        &[
            "id",
            "tenant_id",
            "role_id",
            "permission_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_role_metadata",
        &[
            "id",
            "tenant_id",
            "role_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_permissions",
        &["id", "group_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_permission_groups",
        &["id", "parent_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_permission_apis",
        &[
            "id",
            "permission_id",
            "api_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_permission_menus",
        &[
            "id",
            "permission_id",
            "menu_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_menus",
        &["id", "parent_id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_apis",
        &["id", "created_by", "updated_by", "deleted_by"],
    ),
    (
        "sys_role_org_units",
        &[
            "id",
            "tenant_id",
            "role_id",
            "org_unit_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
    (
        "sys_role_field_permissions",
        &[
            "id",
            "tenant_id",
            "role_id",
            "created_by",
            "updated_by",
            "deleted_by",
        ],
    ),
];

#[async_trait::async_trait]
impl MigrationTrait for IdWidenU64 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        let conn = manager.get_connection();
        for (table, columns) in ID_WIDEN_TABLES {
            let alters = columns
                .iter()
                .map(|c| format!("ALTER COLUMN {c} TYPE bigint"))
                .collect::<Vec<_>>()
                .join(", ");
            conn.execute_unprepared(&format!("ALTER TABLE {table} {alters}"))
                .await?;
        }
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        // No down-path for the widening: the u64 contract is the forward direction.
        Ok(())
    }
}

/// The stored-column flip naive timestamp → timestamptz (2026-11-28, the
/// UTC clock-unification wave's storage revision): the column type itself
/// carries the instant and its offset — the tz-level redundancy line when
/// the app layer writes a wrong local time; a naive column cannot recover
/// the real time once wrong. The entity column family has moved wholesale
/// to `DateTimeWithTimeZone`; this migration aligns every still-naive
/// column on existing databases: `USING col AT TIME ZONE 'UTC'` reads the
struct TimestamptzColumns;

impl MigrationName for TimestamptzColumns {
    fn name(&self) -> &str {
        "m20261128_000001_timestamptz_columns"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for TimestamptzColumns {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        if manager.get_database_backend() != DatabaseBackend::Postgres {
            return Ok(());
        }
        let conn = manager.get_connection();
        let rows = conn
            .query_all_raw(sea_orm::Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT table_name, column_name, column_default \
                 FROM information_schema.columns \
                 WHERE table_schema = current_schema() \
                   AND data_type = 'timestamp without time zone' \
                 ORDER BY table_name, column_name",
            ))
            .await?;
        for row in &rows {
            let table: String = row.try_get("", "table_name")?;
            let column: String = row.try_get("", "column_name")?;
            let default: Option<String> = row.try_get("", "column_default")?;
            conn.execute_unprepared(&format!(
                "ALTER TABLE \"{table}\" ALTER COLUMN \"{column}\" TYPE timestamptz \
                 USING \"{column}\" AT TIME ZONE 'UTC'"
            ))
            .await?;
            // Naive-flavored defaults would follow the session timezone after
            // the flip; unified to now() (itself timestamptz, session-free).
            if default
                .as_deref()
                .is_some_and(|d| d.contains("AT TIME ZONE"))
            {
                conn.execute_unprepared(&format!(
                    "ALTER TABLE \"{table}\" ALTER COLUMN \"{column}\" SET DEFAULT now()"
                ))
                .await?;
            }
        }
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        // No down-path for the flip: timestamptz is the forward direction (naive has no defense line).
        Ok(())
    }
}

/// Table and column comments (issue #17): the go-wind → rushwind port
/// dropped every `COMMENT ON` the original DDL carried — the entity catalog
/// holds them as `#[sea_orm(comment = "…")]` (and the `///` docs above the
/// entity modules as table comments), but the framework's create-table
/// derivation does not forward them, so a fresh database comes up unlabelled.
/// This migration re-emits them from the entity catalog itself, which keeps
/// the comments single-sourced: editing an entity's doc/comment edits the
/// DDL. PostgreSQL only (sqlite has no COMMENT ON; its test face is covered
/// by the unit test below).
struct ColumnComments;

impl MigrationName for ColumnComments {
    fn name(&self) -> &str {
        "m20261129_000001_column_comments"
    }
}

/// `COMMENT ON` statements for one entity, read off sea-orm's JSON schema
/// view (the only public window onto the comment attributes).
fn comment_statements<E>() -> Vec<String>
where
    E: sea_orm::EntityTrait + Default,
{
    let table = E::default().to_string();
    let schema = sea_orm::Schema::new(sea_orm::DatabaseBackend::Postgres)
        .json_schema_from_entity(E::default());
    let escape = |s: &str| s.replace('\'', "''");
    let mut out = Vec::new();
    if let Some(comment) = schema.get("comment").and_then(|v| v.as_str()) {
        out.push(format!(
            "COMMENT ON TABLE \"{table}\" IS '{}'",
            escape(comment)
        ));
    }
    if let Some(columns) = schema.get("columns").and_then(|v| v.as_array()) {
        for column in columns {
            let (Some(name), Some(comment)) = (
                column.get("name").and_then(|v| v.as_str()),
                column.get("comment").and_then(|v| v.as_str()),
            ) else {
                continue;
            };
            out.push(format!(
                "COMMENT ON COLUMN \"{table}\".\"{name}\" IS '{}'",
                escape(comment)
            ));
        }
    }
    out
}

#[async_trait::async_trait]
impl MigrationTrait for ColumnComments {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        if manager.get_database_backend() != DatabaseBackend::Postgres {
            return Ok(());
        }
        let conn = manager.get_connection();
        let mut statements = Vec::new();
        macro_rules! collect {
            ($($entity:ty),* $(,)?) => {
                $(statements.extend(comment_statements::<$entity>());)*
            };
        }
        collect!(
            data::sys_api_audit_logs::Entity,
            data::sys_data_access_audit_logs::Entity,
            data::sys_login_audit_logs::Entity,
            data::sys_operation_audit_logs::Entity,
            data::sys_permission_audit_logs::Entity,
            data::sys_policy_evaluation_logs::Entity,
            data::sys_org_units::Entity,
            data::sys_plan_modules::Entity,
            data::sys_plan_quotas::Entity,
            data::sys_plans::Entity,
            data::sys_positions::Entity,
            data::sys_tenants::Entity,
            data::sys_user_credentials::Entity,
            data::sys_user_mfa_factors::Entity,
            data::sys_user_roles::Entity,
            data::sys_users::Entity,
            data::files::Entity,
            data::internal_message_categories::Entity,
            data::internal_message_recipients::Entity,
            data::internal_messages::Entity,
            data::sys_access_keys::Entity,
            data::sys_configs::Entity,
            data::sys_dict_entries::Entity,
            data::sys_dict_entry_i18n::Entity,
            data::sys_dict_types::Entity,
            data::sys_languages::Entity,
            data::sys_login_policies::Entity,
            data::sys_notification_channels::Entity,
            data::sys_script_logs::Entity,
            data::sys_scripts::Entity,
            data::sys_tasks::Entity,
            data::sys_apis::Entity,
            data::sys_menus::Entity,
            data::sys_permission_apis::Entity,
            data::sys_permission_groups::Entity,
            data::sys_permission_menus::Entity,
            data::sys_permissions::Entity,
            data::sys_role_field_permissions::Entity,
            data::sys_role_metadata::Entity,
            data::sys_role_org_units::Entity,
            data::sys_role_permissions::Entity,
            data::sys_roles::Entity,
            data::sys_notification_deliveries::Entity,
            data::sys_notification_rules::Entity,
            data::sys_notification_preferences::Entity,
            data::sys_notification_templates::Entity,
            data::sys_monitor_alert_rules::Entity,
            data::bi_dashboards::Entity,
            data::print_templates::Entity,
            data::sys_ai_providers::Entity,
            data::sys_ai_agent_apps::Entity,
            data::sys_ai_agent_runs::Entity,
            data::sys_ai_conversations::Entity,
            data::sys_ai_messages::Entity,
            data::sys_ai_knowledge_bases::Entity,
            data::sys_ai_docs::Entity,
            data::sys_ai_chunks::Entity,
            data::sys_ai_usage_logs::Entity,
            data::bi_dashboard_revisions::Entity,
            data::sys_ai_agent_revisions::Entity,
            data::sys_user_org_units::Entity,
            data::sys_user_positions::Entity,
        );
        for statement in statements {
            conn.execute_unprepared(&statement).await?;
        }
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        // Comments are metadata only; a down-path adds no value.
        Ok(())
    }
}

/// Ownership columns for boot convergence (2026-12-25): `sys_menus.origin`
/// separates manifest-owned rows (`ADMIN`), module-owned rows (`MODULE:<name>`)
/// and operator rows (`MANUAL`) so the boot sync can converge its own rows
/// without touching manual/module data; `sys_permissions.origin` does the same
/// for seeded `SYSTEM`, sync-derived `DERIVED`, module and manual rows.
/// Existing rows stay NULL (legacy) and are adopted by the boot convergence.
struct SeedOwnershipColumns;

impl MigrationName for SeedOwnershipColumns {
    fn name(&self) -> &str {
        "m20261225_000001_seed_ownership_columns"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for SeedOwnershipColumns {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared(
            "ALTER TABLE sys_menus \
             ADD COLUMN IF NOT EXISTS origin varchar; \
             ALTER TABLE sys_permissions \
             ADD COLUMN IF NOT EXISTS origin varchar; \
             UPDATE sys_permissions SET origin = 'SYSTEM' \
              WHERE origin IS NULL AND code LIKE 'sys:%'",
        )
        .await
        .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The human-readable display name on tasks (optional, client-facing label
/// distinct from the execution type name).
struct TaskNameColumn;

impl MigrationName for TaskNameColumn {
    fn name(&self) -> &str {
        "m20261229_000001_task_name_column"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for TaskNameColumn {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE sys_tasks ADD COLUMN IF NOT EXISTS name varchar")
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The string module-code columns (issue #29): custom business module codes
/// live beside the legacy built-in enum columns (module_code wins; legacy
/// rows fall back to the enum name).
struct ModuleCodeColumns;

impl MigrationName for ModuleCodeColumns {
    fn name(&self) -> &str {
        "m20261230_000001_module_code_columns"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for ModuleCodeColumns {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE sys_plan_modules ADD COLUMN IF NOT EXISTS module_code varchar; \
                 ALTER TABLE sys_menus ADD COLUMN IF NOT EXISTS module_code varchar; \
                 ALTER TABLE sys_apis ADD COLUMN IF NOT EXISTS business_module_code varchar",
            )
            .await
            .map(|_| ())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        Ok(())
    }
}

/// The tenant-tenancy natural keys (the reference schema's per-tenant
/// composite uniques): username and email within one tenant, role code
/// within one tenant, and the tenant registry's global code/name.
/// Existing duplicates lose the younger row (smallest id survives — the
/// rows an application-layer check would have refused to create), then
/// the unique indexes land. Postgres-only (`DELETE ... USING`); the
/// sqlite test face runs the entity list alone, whose models already
/// carry the discipline at the application layer.
struct TenantTenancyUniqueIndexes;

impl MigrationName for TenantTenancyUniqueIndexes {
    fn name(&self) -> &str {
        "m20270102_000001_tenant_tenancy_unique_indexes"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for TenantTenancyUniqueIndexes {
    async fn up(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        // Index-first, one statement per execute: the extended protocol
        // rejects multi-statement strings, and the ordering makes the
        // migration fail loud BEFORE any destructive step — a duplicate-
        // bearing database refuses here with Postgres naming the exact
        // duplicate keys (resolve them, then re-run); nothing deletes on
        // a failed pass. The per-tenant application checks (username /
        // email / mobile at create, role code at create) keep the clean
        // 400s; these indexes are the hard net underneath.
        let statements = [
            "CREATE UNIQUE INDEX IF NOT EXISTS uidx_sys_users_tenant_username              ON sys_users (tenant_id, username)",
            "CREATE UNIQUE INDEX IF NOT EXISTS uidx_sys_users_tenant_email              ON sys_users (tenant_id, email)",
            "CREATE UNIQUE INDEX IF NOT EXISTS uidx_sys_roles_tenant_code              ON sys_roles (tenant_id, code)",
            "CREATE UNIQUE INDEX IF NOT EXISTS uidx_sys_tenants_code ON sys_tenants (code)",
            "CREATE UNIQUE INDEX IF NOT EXISTS uidx_sys_tenants_name ON sys_tenants (name)",
        ];
        for stmt in statements {
            manager
                .get_connection()
                .execute_unprepared(stmt)
                .await
                .map(|_| ())?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), sea_orm::DbErr> {
        for index in [
            "uidx_sys_users_tenant_username",
            "uidx_sys_users_tenant_email",
            "uidx_sys_roles_tenant_code",
            "uidx_sys_tenants_code",
            "uidx_sys_tenants_name",
        ] {
            manager
                .get_connection()
                .execute_unprepared(&format!("DROP INDEX IF EXISTS {index}"))
                .await
                .map(|_| ())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::mem_db;
    /// The sqlite test face: the ten entity-derived migrations up in order,
    /// and every keyset table present. Entity tables are the source of the
    #[tokio::test]
    async fn sqlite_entity_migrations_up_in_order() {
        let db = mem_db().await;
        SqliteTestMigrator::up(&db, None)
            .await
            .expect("migrations up");

        let applied = <SqliteTestMigrator as MigratorTrait>::get_applied_migrations(&db)
            .await
            .expect("applied list");
        assert_eq!(applied.len(), 12);
        assert_eq!(
            applied[0].name(),
            "m20250915_000001_init",
            "the init migration carries the entity catalog"
        );

        // One representative table per migration segment (one from each of
        // the list's nine; names follow the entity declarations — the
        for table in [
            "sys_users",
            "sys_notification_rules",
            "notification_templates",
            "monitor_alert_rules",
            "bi_dashboards",
            "print_templates",
            "sys_ai_providers",
            "sys_bi_dashboard_revisions",
            "sys_ai_agent_revisions",
            "sys_user_org_units",
            "sys_user_positions",
            "sys_business_modules",
        ] {
            let hit = db
                .query_one_raw(sea_orm::Statement::from_string(
                    DatabaseBackend::Sqlite,
                    format!("SELECT 1 FROM sqlite_master WHERE type='table' AND name='{table}'"),
                ))
                .await
                .expect("sqlite_master probe");
            assert!(hit.is_some(), "table {table} missing after up");
        }
    }

    /// Repeated up is idempotent: the tracking table blocks replays — no rerun, no error.
    #[tokio::test]
    async fn sqlite_entity_migrations_reup_is_noop() {
        let db = mem_db().await;
        SqliteTestMigrator::up(&db, None).await.expect("first up");
        SqliteTestMigrator::up(&db, None)
            .await
            .expect("second up is a no-op");
        let applied = <SqliteTestMigrator as MigratorTrait>::get_applied_migrations(&db)
            .await
            .expect("applied list");
        assert_eq!(applied.len(), 12, "re-up must not duplicate tracker rows");
    }

    /// The comment migration re-emits the entity comments (issue #17): the
    /// statements are derived from the catalog, so a column that carries a
    /// comment produces a COMMENT ON with the identifier and escaped body.
    #[test]
    fn comment_statements_follow_the_entity_catalog() {
        let statements = comment_statements::<data::sys_users::Entity>();
        assert!(
            statements
                .iter()
                .any(|s| s.starts_with("COMMENT ON COLUMN \"sys_users\".\"username\" IS '")),
            "username comment missing: {statements:?}"
        );
        // Apostrophes double up instead of breaking the literal.
        assert!(statements
            .iter()
            .any(|s| s.contains("follow the request''s")));
        // Doubled quotes survive the escaping (the credential example carries …).
        let extra = comment_statements::<data::sys_user_credentials::Entity>();
        assert!(extra.iter().any(|s| s.contains("password_history")));
        assert!(
            extra.iter().all(|s| s.starts_with("COMMENT ON ")),
            "only COMMENT ON statements: {extra:?}"
        );
        // A table without comments yields nothing rather than a bare statement.
        assert!(comment_statements::<data::sys_role_metadata::Entity>()
            .iter()
            .all(|s| s.starts_with("COMMENT ON ")));
    }
}
