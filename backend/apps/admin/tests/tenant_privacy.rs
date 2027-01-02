//! The tenant-privacy structural locks: the registry's coverage and the
//! purge's coverage, both pinned against the source of truth (the entity
//! catalog's `tenant_id` columns) so a new tenant-scoped table cannot
//! slip past either net.
//!
//! These are source-text tests the same shape the reference keeps
//! (TestTenantCleanupCoversAllTenantTables): the failure they catch is a
//! *declaration* someone forgot, not a runtime behavior.

use std::collections::HashSet;
use std::path::PathBuf;

/// The entity tables deliberately outside the registry despite carrying
/// a `tenant_id` column: the notification dispatch paths reach them
/// without a request viewer, and their tenant clamping stays the
/// services' explicit-parameter job (the reference's own two tables).
const REGISTRY_EXCEPTIONS: &[&str] = &["sys_notification_channels", "sys_notification_rules"];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// (table name, has a `tenant_id` column) for every entity declared in
/// one source file — each `#[sea_orm(table_name = ...)]` opens a segment
/// whose Model either carries the column or not.
fn tables_with_tenant_column(src: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for segment in src.split("#[sea_orm(table_name = ").skip(1) {
        let table = segment
            .split('"')
            .nth(1)
            .expect("table_name attribute carries a quoted name")
            .to_string();
        let body_end = segment
            .find("#[sea_orm(table_name = ")
            .unwrap_or(segment.len());
        let body = &segment[..body_end];
        out.push((table, body.contains("pub tenant_id")));
    }
    out
}

/// Every entity with a `tenant_id` column is in the registry (or on the
/// explicit exception list), and everything registered actually carries
/// the column.
#[test]
fn registry_covers_every_tenant_column_table() {
    let mut with_tenant: HashSet<String> = HashSet::new();
    let mut all_tables: HashSet<String> = HashSet::new();

    let mut scan = |rel: &str| {
        let path = manifest_dir().join(rel);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for (table, has_tenant) in tables_with_tenant_column(&src) {
            if has_tenant {
                with_tenant.insert(table.clone());
            }
            all_tables.insert(table);
        }
    };
    for file in [
        "src/admin/data/ai.rs",
        "src/admin/data/audit.rs",
        "src/admin/data/bi.rs",
        "src/admin/data/dict.rs",
        "src/admin/data/identity.rs",
        "src/admin/data/message.rs",
        "src/admin/data/monitor.rs",
        "src/admin/data/notification.rs",
        "src/admin/data/ops.rs",
        "src/admin/data/platform.rs",
        "src/admin/data/print.rs",
        "src/admin/data/rbac.rs",
        "src/admin/data/workflow.rs",
        "src/modules/template/data.rs",
    ] {
        scan(file);
    }

    let registered: HashSet<String> = admin::privacy::registry()
        .tables()
        .map(String::from)
        .collect();

    for table in &with_tenant {
        let covered = registered.contains(table) || REGISTRY_EXCEPTIONS.contains(&table.as_str());
        assert!(
            covered,
            "table `{table}` carries a tenant_id column but is neither registered \
             in the privacy registry nor on the exception list — tenancy would be \
             unenforced on every face",
        );
    }
    for table in &registered {
        assert!(
            all_tables.contains(table) || table == "biz_notices",
            "registry names `{table}` but no entity declares it",
        );
        assert!(
            with_tenant.contains(table) || table == "biz_notices",
            "registry entry `{table}` does not carry a tenant_id column",
        );
    }
}

/// The purge covers every registered admin-catalog table —
/// `wipe!(<module>)` in the cleanup. The one entity whose module name
/// differs from its table name is mapped explicitly; the fork's
/// `biz_notices` is exempt here (module-owned purge seam — the admin
/// core cleanup must not reach into fork schemas; wiring a module purge
/// hook is the follow-up).
#[test]
fn tenant_purge_covers_every_registered_table() {
    const PURGE_EXCEPTIONS: &[&str] = &["biz_notices"];
    let module_overrides: &[(&str, &str)] =
        &[("sys_bi_dashboard_revisions", "bi_dashboard_revisions")];
    let src = std::fs::read_to_string(manifest_dir().join("src/admin/services/tenant.rs"))
        .expect("tenant service source");
    for table in admin::privacy::registry().tables() {
        if PURGE_EXCEPTIONS.contains(&table) {
            continue;
        }
        let module = module_overrides
            .iter()
            .find(|(t, _)| t == &table)
            .map(|(_, m)| *m)
            .unwrap_or(table);
        let token = format!("wipe!({module})");
        assert!(
            src.contains(&token),
            "tenant purge misses registered table `{table}` — its rows would              dangle after a purge",
        );
    }
}
