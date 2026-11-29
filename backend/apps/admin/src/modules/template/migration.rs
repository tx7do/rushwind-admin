//! The module's own migration chain — independent of the admin
//! service's chain, so the two evolve without touching each other's
//! history. Same facility as the admin schema bootstrap
//! (`rushwind-storage-seaorm-migration`): the table DDL derives from
//! the entity definitions, applied once and tracked by name.

use rushwind_storage_seaorm_migration::{EntityTables, MigrationTrait, MigratorTrait};
use sea_orm::DatabaseBackend;

use super::data;

pub struct Migrator;

impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        // The chain starter: the module's tables. Later columns land as
        // follow-up vintages (the admin chain's hand-written column
        // migrations — `impl MigrationName + MigrationTrait` with
        // `execute_unprepared` DDL — are the shape to copy), never by
        // editing this one.
        let init = EntityTables::new(
            "m20251110_000001_module_template_init",
            DatabaseBackend::Postgres,
        )
        .table::<data::notices::Entity>()
        .build();
        vec![Box::new(init)]
    }

    // Its own tracking table: the default `seaql_migrations` is the admin
    // main chain's ledger — two chains sharing one table make each chain's
    // "applied set" the other's missing entries, and the template chain on a
    // database already migrated by admin boots into "applied but its file is
    // missing". Per the chain-independence declared in this file's header,
    fn migration_table_name() -> sea_orm::sea_query::DynIden {
        use sea_orm::sea_query::IntoIden;
        sea_orm::sea_query::Alias::new("seaql_migrations_module_template").into_iden()
    }
}

/// Runs the module migration chain (the assembly binary calls this
/// after the admin chain, under the same `database.migrate` gate).
pub async fn run(db: &sea_orm::DatabaseConnection) -> Result<(), String> {
    Migrator::up(db, None).await.map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The module chain must keep its own ledger: the default
    /// `seaql_migrations` is the admin main chain's tracking table; two
    /// chains sharing one table make each chain's applied set the other's
    /// missing entries — the template chain on an admin-migrated database
    #[test]
    fn module_chain_keeps_its_own_ledger_table() {
        let ledger = <Migrator as MigratorTrait>::migration_table_name().to_string();
        assert_eq!(ledger, "seaql_migrations_module_template");
        // In-chain migration names always carry the module namespace — zero intersection with the admin chain's version numbers.
        for m in Migrator::migrations() {
            assert!(
                m.name().starts_with("m20251110_000001_module_template"),
                "migration name {} must be module-namespaced",
                m.name()
            );
        }
    }
}
