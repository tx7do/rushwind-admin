//! The canonical admin menu manifest: the single source of truth for the
//! persisted admin menu tree. The YAML asset mirrors the menu-visible static
//! routes of the frontends; boot-time convergence ([`crate::admin::seed::sync_surface`])
//! owns the resulting `sys_menus` rows, permission-group taxonomy and default
//! role bindings.
//!
//! Hidden auxiliary routes (profile / inbox / detail pages) are intentionally
//! absent: they carry no menu identity and must not derive permission rows.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use crate::admin::assets::MENU_MANIFEST_DATA;

const ALLOWED_TYPES: &[&str] = &["CATALOG", "MENU", "BUTTON", "EMBEDDED", "LINK"];
const ALLOWED_MODULES: &[&str] = &[
    "DASHBOARD",
    "OPM",
    "SYSTEM",
    "DICT",
    "TENANT",
    "PERMISSION",
    "LOG",
    "INTERNAL_MESSAGE",
    "FILE",
    "TASK",
    "AI",
    "PRINT",
    "WORKFLOW",
];

#[derive(Debug, Clone, Deserialize)]
struct ManifestDoc {
    version: u32,
    menus: Vec<ManifestNode>,
}

#[derive(Debug, Clone, Deserialize)]
struct ManifestNode {
    name: String,
    path: String,
    #[serde(rename = "type")]
    menu_type: String,
    component: Option<String>,
    module: Option<String>,
    group_code: Option<String>,
    group_parent: Option<String>,
    title: Option<String>,
    icon: Option<String>,
    order: Option<i32>,
    #[serde(default)]
    affix_tab: bool,
    #[serde(default)]
    authority: Vec<String>,
    #[serde(default)]
    children: Vec<ManifestNode>,
}

/// One flattened manifest row (pre-order: parents always precede children).
#[derive(Debug, Clone)]
pub struct ManifestMenu {
    pub full_path: String,
    pub parent_full_path: Option<String>,
    pub name: String,
    pub menu_type: String,
    pub component: Option<String>,
    pub module: Option<String>,
    pub title: String,
    pub icon: Option<String>,
    pub order: Option<i32>,
    pub authority: Vec<String>,
    /// The persisted `meta` jsonb payload (protojson camelCase keys).
    pub meta: serde_json::Value,
    /// Permission-group code for CATALOG nodes (stable natural key).
    pub group_code: Option<String>,
    /// Optional explicit parent group code for CATALOG nodes (the seeded
    /// system groups live under `sys`, derived root catalogs do not).
    pub group_parent: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub version: u32,
    pub parents: Vec<ManifestMenu>,
    /// full path → group code for CATALOG rows (used by the group derivation).
    pub catalog_groups: HashMap<String, String>,
    /// full path → explicit group parent code for CATALOG rows.
    pub catalog_group_parents: HashMap<String, String>,
}

impl Manifest {
    /// A menu is tenant-visible when its authority gate is empty (any
    /// authenticated user) or explicitly admits `sys:tenant_manager`.
    pub fn tenant_visible(&self, menu: &ManifestMenu) -> bool {
        menu.authority.is_empty() || menu.authority.iter().any(|a| a == "sys:tenant_manager")
    }

    /// The tenant-manager menu set: every tenant-visible node plus its
    /// ancestor catalog nodes (a catalog with a visible child must ride).
    pub fn tenant_visible_paths(&self) -> HashSet<String> {
        let mut visible: HashSet<String> = self
            .parents
            .iter()
            .filter(|m| self.tenant_visible(m))
            .map(|m| m.full_path.clone())
            .collect();
        // Close over ancestors (manifest parents first).
        loop {
            let mut added = false;
            for menu in &self.parents {
                if !visible.contains(&menu.full_path) {
                    continue;
                }
                if let Some(parent) = &menu.parent_full_path {
                    if visible.insert(parent.clone()) {
                        added = true;
                    }
                }
            }
            if !added {
                break;
            }
        }
        visible
    }
}

/// Parse and validate the embedded manifest.
pub fn parse() -> Result<Manifest, String> {
    let doc: ManifestDoc = serde_yaml::from_str(MENU_MANIFEST_DATA)
        .map_err(|e| format!("menu manifest parse: {e}"))?;
    if doc.version != 1 {
        return Err(format!(
            "menu manifest: unsupported version {} (expected 1)",
            doc.version
        ));
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for node in &doc.menus {
        flatten(node, None, &mut rows, &mut seen)?;
    }
    let mut catalog_groups = HashMap::new();
    let mut catalog_group_parents = HashMap::new();
    let mut group_owner = HashMap::new();
    for menu in &rows {
        if menu.menu_type != "CATALOG" {
            continue;
        }
        let code = menu.group_code.clone().ok_or_else(|| {
            format!(
                "menu manifest: CATALOG {} missing group_code",
                menu.full_path
            )
        })?;
        if let Some(prev) = group_owner.insert(code.clone(), menu.full_path.clone()) {
            return Err(format!(
                "menu manifest: duplicate group_code {code} ({} and {})",
                prev, menu.full_path
            ));
        }
        catalog_groups.insert(menu.full_path.clone(), code);
        if let Some(parent) = &menu.group_parent {
            catalog_group_parents.insert(menu.full_path.clone(), parent.clone());
        }
    }
    for menu in &rows {
        if let Some(parent) = &menu.group_parent {
            if !group_owner.contains_key(parent) {
                return Err(format!(
                    "menu manifest: CATALOG {} references unknown group_parent {parent}",
                    menu.full_path
                ));
            }
        }
    }
    Ok(Manifest {
        version: doc.version,
        parents: rows,
        catalog_groups,
        catalog_group_parents,
    })
}

fn flatten(
    node: &ManifestNode,
    parent_full_path: Option<&str>,
    rows: &mut Vec<ManifestMenu>,
    seen: &mut HashSet<String>,
) -> Result<(), String> {
    let path = node.path.trim();
    if !path.starts_with('/') || path.len() < 2 {
        return Err(format!(
            "menu manifest: path {path:?} must be an absolute non-root path"
        ));
    }
    if path.ends_with('/') {
        return Err(format!(
            "menu manifest: path {path:?} must not end with '/'"
        ));
    }
    if !ALLOWED_TYPES.contains(&node.menu_type.as_str()) {
        return Err(format!(
            "menu manifest: menu {path} has unsupported type {}",
            node.menu_type
        ));
    }
    if let Some(module) = &node.module {
        if !ALLOWED_MODULES.contains(&module.as_str()) {
            return Err(format!(
                "menu manifest: menu {path} has unsupported module {module}"
            ));
        }
    }
    let component = node
        .component
        .clone()
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty());
    if node.menu_type == "MENU" && component.is_none() {
        return Err(format!("menu manifest: MENU {path} requires component"));
    }
    if node.menu_type == "CATALOG" && component.as_deref() != Some("BasicLayout") {
        return Err(format!(
            "menu manifest: CATALOG {path} component must be BasicLayout"
        ));
    }
    // The tree parent (nav grouping) is independent of the URL shape: the
    // reference seed serves /analytics as a /dashboard child while react
    // aliases the nested URL — so no under-parent containment requirement.
    let full_path = path.to_string();
    if !seen.insert(full_path.clone()) {
        return Err(format!("menu manifest: duplicate full_path {full_path}"));
    }
    let title = node
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| node.name.clone());
    let meta = build_meta(node, &title);
    rows.push(ManifestMenu {
        full_path: full_path.clone(),
        parent_full_path: parent_full_path.map(str::to_string),
        name: node.name.clone(),
        menu_type: node.menu_type.clone(),
        component,
        module: node.module.clone(),
        title,
        icon: node.icon.clone(),
        order: node.order,
        authority: node.authority.clone(),
        meta,
        group_code: node.group_code.clone(),
        group_parent: node.group_parent.clone(),
    });
    for child in &node.children {
        flatten(child, Some(&full_path), rows, seen)?;
    }
    Ok(())
}

fn build_meta(node: &ManifestNode, title: &str) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("title".into(), serde_json::Value::String(title.to_string()));
    if let Some(icon) = node.icon.as_ref().filter(|i| !i.is_empty()) {
        obj.insert("icon".into(), serde_json::Value::String(icon.clone()));
    }
    if let Some(order) = node.order {
        obj.insert("order".into(), serde_json::json!(order));
    }
    if !node.authority.is_empty() {
        obj.insert(
            "authority".into(),
            serde_json::json!(node.authority.clone()),
        );
    }
    if node.affix_tab {
        obj.insert("affixTab".into(), serde_json::Value::Bool(true));
    }
    serde_json::Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_manifest_parses_and_is_well_formed() {
        let manifest = parse().expect("embedded manifest must parse");
        assert!(
            manifest.parents.len() >= 40,
            "manifest carries the full tree"
        );
        assert!(
            manifest
                .parents
                .iter()
                .all(|m| m.full_path.starts_with('/')),
            "every path is absolute"
        );
        let visible = manifest.tenant_visible_paths();
        assert!(visible.contains("/dashboard"));
        assert!(visible.contains("/opm/users"));
        assert!(visible.contains("/permission/roles"));
        assert!(!visible.contains("/log/login-audit-logs"));
        assert!(
            manifest
                .parents
                .iter()
                .all(|m| !m.full_path.contains(":id")),
            "hidden detail routes stay out of the catalog"
        );
        assert!(
            manifest
                .parents
                .iter()
                .all(|m| !m.full_path.contains("subscription")),
            "retired subscription menu is not in the catalog"
        );
    }

    #[test]
    fn catalog_groups_merge_into_the_seeded_system_taxonomy() {
        let manifest = parse().unwrap();
        assert_eq!(
            manifest.catalog_groups.get("/system").map(String::as_str),
            Some("sys")
        );
        assert_eq!(
            manifest
                .catalog_groups
                .get("/permission")
                .map(String::as_str),
            Some("sys.permission")
        );
        assert_eq!(
            manifest
                .catalog_group_parents
                .get("/permission")
                .map(String::as_str),
            Some("sys")
        );
        assert_eq!(manifest.catalog_groups.len(), 12);
        // The operations-monitoring catalog absorbs the infrastructure pages
        // (sessions / server / alerts / redis) at their canonical paths.
        for path in [
            "/monitor/online-sessions",
            "/monitor/server-monitor",
            "/monitor/monitor-alerts",
            "/monitor/redis-cache-monitor",
        ] {
            assert!(
                manifest.parents.iter().any(|m| m.full_path == path),
                "monitor catalog carries {path}"
            );
        }
        // The reference seed's tree-parent ≠ URL shape: /analytics rides the
        // /dashboard catalog at a top-level URL.
        let analytics = manifest
            .parents
            .iter()
            .find(|m| m.full_path == "/analytics")
            .expect("analytics menu at the canonical top-level path");
        assert_eq!(analytics.parent_full_path.as_deref(), Some("/dashboard"));
    }
}
