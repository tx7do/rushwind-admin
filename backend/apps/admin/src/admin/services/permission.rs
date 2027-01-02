//! PermissionService — //! internal/service/service: permission CRUD plus
//! SyncPermissions, the menu→permission rebuild (compose full menu
//! paths, convert to resource:action codes, CATALOG menus become
//! groups, enabled apis attach by converted path codes), then role
//! policy reload.

use std::collections::BTreeMap;
use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::proto::pagination::PagingRequest;
use crate::proto::permission::service::v1::{
    CreatePermissionRequest, DeletePermissionRequest, GetPermissionRequest, ListPermissionResponse,
    Permission, UpdatePermissionRequest,
};
use crate::state::{db_err, not_found, operator_of, require_platform_admin, AppState, StatusError};
use pbjson_types::Empty;

/// Row set → proto set, one IN query per binding/name face (issue #9d: the
/// old code ran 3 sequential SQL per row × the unpaginated full set ≈ a
/// thousand queries per permission-page refresh — the drawer's 10-second
async fn permission_protos(
    state: &AppState,
    rows: Vec<crate::data::sys_permissions::Model>,
) -> Vec<Permission> {
    if rows.is_empty() {
        return Vec::new();
    }
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let menu_rows: std::collections::HashMap<i64, Vec<i64>> =
        crate::data::sys_permission_menus::Entity::find()
            .filter(crate::data::sys_permission_menus::Column::PermissionId.is_in(ids.clone()))
            .all(&state.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .fold(std::collections::HashMap::new(), |mut acc, m| {
                if let Some(mid) = m.menu_id {
                    acc.entry(m.permission_id.unwrap_or(0))
                        .or_default()
                        .push(mid);
                }
                acc
            });
    let api_rows: std::collections::HashMap<i64, Vec<i64>> =
        crate::data::sys_permission_apis::Entity::find()
            .filter(crate::data::sys_permission_apis::Column::PermissionId.is_in(ids.clone()))
            .all(&state.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .fold(std::collections::HashMap::new(), |mut acc, m| {
                if let Some(aid) = m.api_id {
                    acc.entry(m.permission_id.unwrap_or(0))
                        .or_default()
                        .push(aid);
                }
                acc
            });
    let group_ids: Vec<i64> = rows.iter().filter_map(|r| r.group_id).collect();
    let group_names: std::collections::HashMap<i64, String> = if group_ids.is_empty() {
        Default::default()
    } else {
        crate::data::sys_permission_groups::Entity::find()
            .filter(crate::data::sys_permission_groups::Column::Id.is_in(group_ids))
            .all(&state.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|g| (g.id, g.name))
            .collect()
    };
    rows.into_iter()
        .map(|r| {
            let (menu_ids, api_ids) = (
                menu_rows.get(&r.id).cloned().unwrap_or_default(),
                api_rows.get(&r.id).cloned().unwrap_or_default(),
            );
            Permission {
                id: Some(r.id),
                name: Some(r.name),
                code: Some(r.code),
                description: r.description,
                status: r.status.as_deref().map(|s| if s == "OFF" { 0 } else { 1 }),
                group_id: r.group_id,
                group_name: r.group_id.and_then(|gid| group_names.get(&gid).cloned()),
                menu_ids,
                api_ids,
                created_by: r.created_by,
                updated_by: r.updated_by,
                deleted_by: r.deleted_by,
                created_at: r.created_at.and_then(crate::state::datetime_to_ts),
                updated_at: r.updated_at.and_then(crate::state::datetime_to_ts),
                deleted_at: r.deleted_at.and_then(crate::state::datetime_to_ts),
            }
        })
        .collect()
}

async fn permission_proto(state: &AppState, r: crate::data::sys_permissions::Model) -> Permission {
    permission_protos(state, vec![r])
        .await
        .pop()
        .expect("single-row batch yields one proto")
}

/// The naive English singularizer the converter relies on
/// (users→user, categories→category).
///
/// `sys` is pinned as an already-singular namespace (issue #25): the trailing
/// `s`-strip would bite it into `sy`, so the module prefix of the system face
/// would read `sy:user:view` instead of the `sys:user:view` everything else
/// (seeds, docs, role templates) spells.
fn singularize(word: &str) -> String {
    if word == "sys" {
        return word.to_string();
    }
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    if let Some(stem) = word.strip_suffix('s') {
        if !stem.is_empty() {
            return stem.to_string();
        }
    }
    word.to_string()
}

/// The BUTTON menu title→action keyword rule
/// (utils/converter/module:143-240).
fn button_action(title: &str) -> &'static str {
    let t = title.to_lowercase();
    for (keyword, action) in [
        ("新增", "create"),
        ("创建", "create"),
        ("添加", "create"),
        ("add", "create"),
        ("create", "create"),
        ("编辑", "edit"),
        ("修改", "edit"),
        ("edit", "edit"),
        ("update", "edit"),
        ("删除", "delete"),
        ("delete", "delete"),
        ("remove", "delete"),
        ("导入", "import"),
        ("import", "import"),
        ("导出", "export"),
        ("export", "export"),
    ] {
        if t.contains(keyword) {
            return action;
        }
    }
    "act"
}

/// Menu path → permission code (ConvertCode): keep every path segment as the
/// code body (the leading segment is the module namespace), skip `:param`
/// segments, join with `:`, append the type's action suffix.
///
/// Three defects of the old derivation are fixed here:
///   * issue #24 — a one-segment path such as `/users` has no leading segment
///     to shed, so dropping it left the resource behind and derived the
///     body-less `:view`;
///   * issue #25 — dropping the first segment everywhere made the module
///     namespace invisible and let same-named resources of different modules
///     collide (`/erp/products` and `/crm/products` both → `product:view`).
///     The namespace stays, so the codes read `sys:user:view` / `erp:product:view`
///     and no longer cross-collide. It also matches the `module:rest` shape
///     module-owned codes already carry (see `is_module_owned_permission`).
///   * the namespace is a proper noun — on multi-segment paths the leading
///     segment skips singularization, so `/fots/alarms` derives
///     `fots:alarm:view` and not `fot:alarm:view` (the trailing-s strip would
///     bite the module namespace, drifting it off the `fots:*` codes the
///     module seed declares). A single segment IS the resource (`/users` →
///     `user:view`) and still singularizes.
pub(crate) fn menu_code(path: &str, title: &str, menu_type: &str) -> String {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .filter(|s| !s.starts_with(':'))
        .collect();
    let rest: Vec<String> = segments
        .iter()
        .enumerate()
        .map(|(i, s)| match i {
            0 if segments.len() >= 2 => (*s).to_string(),
            _ => singularize(s),
        })
        .collect();
    let mut code = rest.join(":");
    if !code.is_empty() {
        code.push(':');
    }
    let suffix = match menu_type {
        "CATALOG" => "dir",
        "MENU" | "EMBEDDED" => "view",
        "LINK" => "jump",
        "BUTTON" => button_action(title),
        _ => "view",
    };
    format!("{code}{suffix}")
}

/// A `v<digits>` route-version segment (`v1`, `v2`) — the only thing
/// `api_code` is allowed to skip blindly. A word like `view` or `vouchers`
/// starts with `v` but is not a version.
fn is_version_segment(s: &str) -> bool {
    s.len() >= 2 && s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit())
}

/// Api path+method → permission code (ConvertCodeByPath): drop param
/// segments, singularize the resource; the action derives from the method.
///
/// Two faces:
///   * the admin gateway (`/admin/v…`) keeps its legacy shape — gateway +
///     version drop, the resource is the first remaining segment
///     (`/admin/v1/users` → `user:view`, as everything existing pins);
///   * any other route treats only version segments as skippable and the
///     first non-version segment is the module namespace, so the generated
///     module routes derive the namespace they live under
///     (`/template/v1/notices` → `template:notice:view`, not the
///     namespace-less `notice:view`). The old unconditional `skip(2)` ate
///     the module namespace as if it were a version — the API-face twin of
///     menu issue #25 (`/fots/v1/devices` and `/crm/v1/devices` both fell to
///     `device:view`, cross-colliding). The namespace is a proper noun and
///     skips singularization, matching `menu_code`.
fn api_code(method: &str, path: &str) -> String {
    let all: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .filter(|s| !s.starts_with('{') && !s.starts_with(':'))
        .collect();
    let (namespace, resource): (Option<&str>, Option<&str>) = if path.starts_with("/admin/v") {
        (None, all.get(2).copied())
    } else {
        // Version segments are not code material wherever they sit: the
        // module routes read /{module}/v{N}/{resource}, so the version sits
        // between the namespace and the resource.
        let kept: Vec<&str> = all.into_iter().filter(|s| !is_version_segment(s)).collect();
        match kept.as_slice() {
            [] => (None, None),
            [only] => (None, Some(only)),
            [ns, res, ..] => (Some(ns), Some(res)),
        }
    };
    let action = if path.ends_with("/list") && method == "GET" {
        "view"
    } else {
        match method {
            "GET" => "view",
            "POST" => "create",
            "PUT" | "PATCH" => "edit",
            "DELETE" => "delete",
            _ => "view",
        }
    };
    let resource = resource.map(singularize).unwrap_or_default();
    if resource.is_empty() {
        return action.to_string();
    }
    match namespace {
        Some(ns) => format!("{ns}:{resource}:{action}"),
        None => format!("{resource}:{action}"),
    }
}

/// Whole-binding replacement (the sync MERGE, in-transaction): each
/// permission in the derived set carries at most one menu / one endpoint
/// (the merged-per-code-family shape); an empty derivation clears that
async fn replace_menu_binding(
    txn: &sea_orm::DatabaseTransaction,
    permission_id: i64,
    menu: Option<(i64, String)>,
) -> Result<(), StatusError> {
    crate::data::sys_permission_menus::Entity::delete_many()
        .filter(crate::data::sys_permission_menus::Column::PermissionId.eq(permission_id))
        .exec(txn)
        .await
        .map_err(db_err)?;
    if let Some((menu_id, full_path)) = menu {
        crate::data::sys_permission_menus::ActiveModel {
            permission_id: Set(Some(permission_id)),
            menu_id: Set(Some(menu_id)),
            full_path: Set(Some(full_path)),
            created_at: Set(Some(crate::data::now())),
            updated_at: Set(Some(crate::data::now())),
            ..Default::default()
        }
        .insert(txn)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

/// The endpoint-binding replacement (the sync MERGE, in-transaction):
/// api_id and the (path, method) snapshot write together — the snapshot is
async fn replace_api_binding(
    txn: &sea_orm::DatabaseTransaction,
    permission_id: i64,
    api: &Option<(i64, String, String)>,
) -> Result<(), StatusError> {
    crate::data::sys_permission_apis::Entity::delete_many()
        .filter(crate::data::sys_permission_apis::Column::PermissionId.eq(permission_id))
        .exec(txn)
        .await
        .map_err(db_err)?;
    if let Some((api_id, path, method)) = api {
        crate::data::sys_permission_apis::ActiveModel {
            permission_id: Set(Some(permission_id)),
            api_id: Set(Some(*api_id)),
            endpoint_path: Set(Some(path.clone())),
            endpoint_method: Set(Some(method.clone())),
            created_at: Set(Some(crate::data::now())),
            updated_at: Set(Some(crate::data::now())),
            ..Default::default()
        }
        .insert(txn)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

/// The CRUD-path endpoint-binding write: resolves the endpoint identity by
/// api_id and lands the snapshot with it (a deleted api row lands a NULL
async fn bind_api_rows(
    db: &sea_orm::DatabaseConnection,
    permission_id: i64,
    api_ids: &[i64],
) -> Result<(), StatusError> {
    for api_id in api_ids {
        let row = crate::data::sys_apis::Entity::find_by_id(*api_id)
            .one(db)
            .await
            .map_err(db_err)?;
        let (path, method) = row
            .map(|r| {
                (
                    r.path.clone().unwrap_or_default(),
                    r.method.map(|m| m.to_uppercase()).unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        crate::data::sys_permission_apis::ActiveModel {
            permission_id: Set(Some(permission_id)),
            api_id: Set(Some(*api_id)),
            endpoint_path: Set((!path.is_empty()).then_some(path)),
            endpoint_method: Set((!method.is_empty()).then_some(method)),
            created_at: Set(Some(crate::data::now())),
            updated_at: Set(Some(crate::data::now())),
            ..Default::default()
        }
        .insert(db)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

/// Full paths for a batch of menu ids, computed in memory over the parent
/// chain at once (the CRUD binding writes; the old code walked the chain per
/// id with a query per step). The join is the one shared doctrine
/// (`join_menu_full_path`): a relative child appends with a separator, an
/// absolute child re-roots — snapshots read the same paths the sync derives.
async fn menu_full_paths(
    db: &sea_orm::DatabaseConnection,
    ids: &[i64],
) -> Result<std::collections::HashMap<i64, Option<String>>, StatusError> {
    use std::collections::{HashMap, HashSet};
    let menus = crate::data::sys_menus::Entity::find()
        .all(db)
        .await
        .map_err(db_err)?;
    let by_id: HashMap<i64, &crate::data::sys_menus::Model> =
        menus.iter().map(|m| (m.id, m)).collect();
    let mut out: HashMap<i64, Option<String>> = HashMap::new();
    for id in ids {
        if out.contains_key(id) {
            continue;
        }
        let mut parts: Vec<String> = Vec::new();
        let mut current = Some(*id);
        let mut walked: HashSet<i64> = HashSet::new();
        for _ in 0..32 {
            let Some(mid) = current else { break };
            let Some(row) = by_id.get(&mid) else {
                out.insert(*id, None);
                current = None;
                break;
            };
            if !walked.insert(mid) {
                break; // a cycle: fail-closed
            }
            parts.push(row.path.clone().unwrap_or_default());
            current = row.parent_id;
        }
        if current.is_some() {
            out.insert(*id, None); // cycle or over-deep: no path is assembled
            continue;
        }
        if !out.contains_key(id) {
            parts.reverse();
            // Fold root → leaf with the one shared join doctrine (relative
            // appends with a separator, an absolute segment re-roots) — the
            // raw `concat` here used to mirror the sync's old direct join and
            // double-joined the seed's absolute sub-paths.
            let mut full = String::new();
            for part in &parts {
                full = crate::admin::services::menu::join_menu_full_path(&full, part);
            }
            out.insert(*id, (!full.is_empty()).then_some(full));
        }
    }
    Ok(out)
}

pub struct PermissionService {
    pub state: Arc<AppState>,
}

impl PermissionService {
    /// Whether a stored permission is OWNED by a business module rather than
    /// derived by the sync (issue #18). Sync truncates anything it does not
    /// derive itself, which used to wipe module-declared codes such as
    /// `template:manage_notice` along with their role grants / menu / api
    /// bindings — and re-derive them under a menu-path code without the
    /// module prefix. A row is module-owned when
    ///   * its code carries a module namespace (`module:rest…`) — the system
    ///     face is `sys:`, already excluded from the merge domain; or
    ///   * it holds a menu binding whose full path sits under a path that
    ///     yields exactly its code (the tutorial 09 shape: a code mirroring
    ///     the module's own menu, e.g. `notice:notice:view`).
    ///
    /// Owned rows still MERGE in place when the derivation does hit their
    /// code; they just survive the delete segment. With the normalized
    /// full-path doctrine the tutorial 09 mirror is a hit, not a parallel
    /// row: the sync derives `/notice/notices` → `notice:notice:view`,
    /// exactly the module's own code, so the seeded row MERGES (id, role
    /// grants and bindings kept) instead of lingering beside a
    /// redundant-segment twin. Under the old direct join the derived code
    /// read `notice:notice:notice:view` and the mirror survived as an
    /// orphan — surviving is still the fallback for codes the derivation
    /// cannot see.
    fn is_module_owned_permission(r: &crate::data::sys_permissions::Model) -> bool {
        let Some((module, _)) = r.code.split_once(':') else {
            return false;
        };
        !(module.is_empty() || module == "sys")
    }

    /// A menu owned by a business module (`origin = MODULE:<name>`): its
    /// permission codes are declared and bound by that module's seed, so the
    /// admin derivation must neither derive twins from it nor treat its codes
    /// as admin alive codes.
    fn is_module_owned_menu(menu: &crate::data::sys_menus::Model) -> bool {
        menu.origin
            .as_deref()
            .is_some_and(|origin| origin.starts_with("MODULE:"))
    }

    /// SyncPermissions: truncate biz permissions + groups, rebuild from
    /// ON menus (codes per menu type; CATALOG → group) and from enabled
    /// apis (code by path, grouped under UncategorizedPermissionGroup
    pub(crate) async fn sync_from_sources(&self, operator_id: i64) -> Result<(), StatusError> {
        use sea_orm::TransactionTrait as _;
        let txn = self.state.db.begin().await.map_err(db_err)?;
        let result = self.sync_from_sources_in_txn(&txn, operator_id).await;
        match result {
            Ok(()) => {
                txn.commit().await.map_err(db_err)?;
            }
            Err(_) => {
                let _ = txn.rollback().await;
            }
        }
        result
    }

    /// Sync permissions — groups and permissions both fully MERGE-based (no
    /// delete-rebuild sync remains in this repo): the derived set (menus/apis
    /// → permission codes; CATALOG menus → groups) aligns on natural keys —
    ///   * permissions by code (ids kept: role grants and tenant template
    ///     copies reference with zero drift);
    ///   * groups MERGE on the code natural key (ids kept: the old
    ///     delete_many rebuild shuffled ids every run and wiped the seeded
    ///     groups, leaving sys:* permissions' group_id dangling — issues
    ///     #9a/#9b). Group names take the menu meta.title (Chinese rides the
    ///     menu data), falling back to menu.name; parent_id derives from the
    ///     CATALOG groups of the menu parent chain (hierarchy restored —
    ///     issue #9's grouped list tree);
    ///   * classification (issue #9c): a menu permission hangs off its
    ///     nearest CATALOG ancestor group (the old "permission-code prefix
    ///     matches the URL path" never matched → everything landed NULL); an
    ///     API permission hangs off the group of the menu its code family
    ///     hits (the old code nulled on a hit and fell back to the first
    ///     group on a miss — in user environments, Profile); when neither
    ///     hits, both land in the standalone "ungrouped" group (a permanent
    ///     member of the derived set) instead of the first-group fallback.
    ///
    /// The `sys:`-prefixed system permissions (the login chain's identity
    /// codes) are not in the derived set and do not participate. The delete
    /// segment runs last: permission deletes cascade their role grants /
    /// endpoint / menu bindings; group deletes converge only rows that are
    /// "g-coded (the migration backfill marker) + zero-referenced +
    /// non-derived" — seeded groups survive on their sys:* references, and
    /// manual groups (NULL/empty code) are never touched.
    async fn sync_from_sources_in_txn(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        operator_id: i64,
    ) -> Result<(), StatusError> {
        // —— The menu derivation base: ON non-module-owned menus in id order
        // (the manifest sync inserts parents before children); module-owned
        // menus carry their own seed-declared permissions and stay outside the
        // admin derivation entirely ——
        let all_menus = crate::data::sys_menus::Entity::find()
            .order_by_asc(crate::data::sys_menus::Column::Id)
            .all(txn)
            .await
            .map_err(db_err)?;
        let menus: Vec<crate::data::sys_menus::Model> = all_menus
            .iter()
            .filter(|m| {
                m.status.as_deref() == Some("ON") && !PermissionService::is_module_owned_menu(m)
            })
            .cloned()
            .collect();
        let manifest_meta = crate::admin::menu_manifest::parse().ok();
        let manifest_catalog_groups = manifest_meta
            .as_ref()
            .map(|m| m.catalog_groups.clone())
            .unwrap_or_default();
        let manifest_group_parents = manifest_meta
            .as_ref()
            .map(|m| m.catalog_group_parents.clone())
            .unwrap_or_default();

        // parent chain → full path, the NORMALIZED doctrine (the same join
        // `join_menu_full_path` uses for the menu sync identity): a relative
        // child appends with a separator, an absolute child re-roots — the
        // seed's absolute sub-paths derive the natural path
        // (/notification/channels), not a parent-chain double-join. Before
        // this the two maps coexisted (the direct join fed permission codes,
        // this one fed group codes) and every nested code carried a redundant
        // segment (dashboard:dashboard:console:view). Codes are natural keys:
        // that move = a full re-code = role-grant realignment via one
        // SyncPermissions run on existing environments.
        let mut path_by_id: BTreeMap<i64, String> = BTreeMap::new();
        for menu in &menus {
            let Some(path) = menu
                .path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            else {
                continue;
            };
            let parent_norm = menu
                .parent_id
                .and_then(|pid| path_by_id.get(&(pid)).cloned());
            let full = match (&parent_norm, path.starts_with('/')) {
                (None, _) | (_, true) => format!("/{}", path.trim_matches('/')),
                (Some(pp), false) => format!(
                    "{}/{}",
                    pp.trim_end_matches('/'),
                    path.trim_start_matches('/')
                ),
            };
            path_by_id.insert(menu.id, full);
        }
        // The menu path's last segment (singularized) index: the anchor matching API resource segment → menu → group.
        let segment_menu_by_resource: BTreeMap<String, i64> = menus
            .iter()
            .filter_map(|m| {
                let last = m
                    .path
                    .as_deref()?
                    .split('/')
                    .rev()
                    .find(|s| !s.is_empty())?
                    .to_string();
                Some((singularize(&last), m.id))
            })
            .collect();
        let type_by_id: std::collections::HashMap<i64, &str> = menus
            .iter()
            .map(|m| (m.id, m.type_column.as_deref().unwrap_or("MENU")))
            .collect();
        let parent_by_id: std::collections::HashMap<i64, i64> = menus
            .iter()
            .filter_map(|m| m.parent_id.map(|p| (m.id, p)))
            .collect();
        // Menu name → title (meta.title's Chinese wins, falling back to the route name — issue #9b).
        let title_of = |menu: &crate::data::sys_menus::Model| -> String {
            menu.meta
                .as_ref()
                .and_then(crate::admin::services::menu::menu_meta_from_json)
                .and_then(|m| m.title)
                .unwrap_or_else(|| menu.name.clone())
        };
        // The nearest CATALOG ancestor (cycle-guarded at 32 levels).
        let nearest_catalog = |start: i64| -> Option<i64> {
            let mut cur = parent_by_id.get(&start).copied();
            for _ in 0..32 {
                let mid = cur?;
                if type_by_id.get(&mid).copied() == Some("CATALOG") {
                    return Some(mid);
                }
                cur = parent_by_id.get(&mid).copied();
            }
            None
        };

        // —— The group derivation set: CATALOG menus become groups (code = the
        // menu full-path segment by default; manifest-managed CATALOG rows use
        // their explicit stable group_code so the seeded system groups merge
        // instead of duplicating); "ungrouped" stays resident ——
        struct DerivedGroup {
            code: String,
            name: String,
            module: Option<String>,
            parent_code: Option<String>,
        }
        let mut derived_groups: Vec<DerivedGroup> = Vec::new();
        let mut catalog_code_by_menu: std::collections::HashMap<i64, String> =
            std::collections::HashMap::new();
        for menu in &menus {
            if type_by_id.get(&(menu.id)).copied() != Some("CATALOG") {
                continue;
            }
            let norm_full = path_by_id.get(&(menu.id)).cloned().unwrap_or_default();
            if norm_full.is_empty() {
                continue;
            }
            let manifest_managed = menu.origin.as_deref() == Some("ADMIN");
            let code = if manifest_managed {
                manifest_catalog_groups
                    .get(&norm_full)
                    .cloned()
                    .unwrap_or_else(|| norm_full.trim_start_matches('/').to_string())
            } else {
                norm_full.trim_start_matches('/').to_string()
            };
            let parent_code = if manifest_managed {
                if let Some(parent) = manifest_group_parents.get(&norm_full) {
                    Some(parent.clone())
                } else if manifest_catalog_groups.contains_key(&norm_full) {
                    None
                } else {
                    nearest_catalog(menu.id).and_then(|mid| catalog_code_by_menu.get(&mid).cloned())
                }
            } else {
                nearest_catalog(menu.id).and_then(|mid| catalog_code_by_menu.get(&mid).cloned())
            };
            derived_groups.push(DerivedGroup {
                module: norm_full
                    .split('/')
                    .find(|s| !s.is_empty())
                    .map(str::to_string),
                name: title_of(menu),
                code: code.clone(),
                parent_code,
            });
            catalog_code_by_menu.insert(menu.id, code);
        }
        derived_groups.push(DerivedGroup {
            code: "ungrouped".into(),
            name: "未分组".into(),
            module: None,
            parent_code: None,
        });

        // Topological order: a mapped root group (e.g. /system → sys) may be
        // referenced by a CATALOG that appears earlier in id order.
        let mut ordered_groups: Vec<DerivedGroup> = Vec::with_capacity(derived_groups.len());
        let mut pending: Vec<DerivedGroup> = derived_groups;
        loop {
            let mut progressed = false;
            let known: std::collections::HashSet<String> =
                ordered_groups.iter().map(|g| g.code.clone()).collect();
            let mut next_pending = Vec::new();
            for g in pending {
                let ready = g
                    .parent_code
                    .as_ref()
                    .map(|p| known.contains(p))
                    .unwrap_or(true)
                    || g.parent_code.is_none();
                if ready {
                    ordered_groups.push(g);
                    progressed = true;
                } else {
                    next_pending.push(g);
                }
            }
            pending = next_pending;
            if pending.is_empty() {
                break;
            }
            if !progressed {
                // A dangling parent reference: keep the remainder as roots
                // rather than dropping groups.
                for mut g in pending {
                    g.parent_code = None;
                    ordered_groups.push(g);
                }
                break;
            }
        }

        // —— Group MERGE (natural key code; hit = in-place update keeping the id, miss = insert) ——
        let groups = crate::data::sys_permission_groups::Entity::find()
            .all(txn)
            .await
            .map_err(db_err)?;
        let existing_group_by_code: std::collections::HashMap<String, i64> = groups
            .iter()
            .filter_map(|g| g.code.clone().filter(|c| !c.is_empty()).map(|c| (c, g.id)))
            .collect();
        let mut group_id_by_code: BTreeMap<String, i64> = BTreeMap::new();
        let mut group_path_by_code: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for g in &ordered_groups {
            let parent_id = g
                .parent_code
                .as_ref()
                .and_then(|c| group_id_by_code.get(c).copied());
            let parent_path = g
                .parent_code
                .as_ref()
                .and_then(|c| group_path_by_code.get(c).cloned());
            let module = g.module.clone();
            match existing_group_by_code.get(&g.code) {
                Some(&gid) => {
                    let row = crate::data::sys_permission_groups::Entity::find_by_id(gid)
                        .one(txn)
                        .await
                        .map_err(db_err)?
                        .ok_or_else(|| not_found("permission group"))?;
                    let path = parent_path
                        .map(|pp| format!("{pp}{gid}/"))
                        .unwrap_or_else(|| format!("/{gid}/"));
                    let mut a: crate::data::sys_permission_groups::ActiveModel = row.into();
                    a.name = Set(g.name.clone());
                    a.module = Set(module);
                    a.path = Set(Some(path.clone()));
                    a.parent_id = Set(parent_id);
                    crate::stamp_update!(a, operator_id);
                    a.update(txn).await.map_err(db_err)?;
                    group_id_by_code.insert(g.code.clone(), gid);
                    group_path_by_code.insert(g.code.clone(), path);
                }
                None => {
                    let row = crate::data::sys_permission_groups::ActiveModel {
                        code: Set(Some(g.code.clone())),
                        name: Set(g.name.clone()),
                        module: Set(module),
                        parent_id: Set(parent_id),
                        status: Set(Some("ON".into())),
                        created_at: Set(Some(crate::data::now())),
                        updated_at: Set(Some(crate::data::now())),
                        ..Default::default()
                    }
                    .insert(txn)
                    .await
                    .map_err(db_err)?;
                    let new_gid = row.id;
                    let path = parent_path
                        .map(|pp| format!("{pp}{new_gid}/"))
                        .unwrap_or_else(|| format!("/{new_gid}/"));
                    let mut a: crate::data::sys_permission_groups::ActiveModel = row.into();
                    a.path = Set(Some(path.clone()));
                    a.update(txn).await.map_err(db_err)?;
                    group_id_by_code.insert(g.code.clone(), new_gid);
                    group_path_by_code.insert(g.code.clone(), path);
                }
            }
        }

        // —— The permission derivation set: (code, name, group_code, menu
        // binding, api binding snapshot). Menu permissions → the nearest
        // CATALOG ancestor group; API permissions → the group of the menu the
        type DerivedPermission = (
            String,
            String,
            Option<String>,
            Option<(i64, String)>,
            Option<(i64, String, String)>,
        );
        let mut derived: Vec<DerivedPermission> = Vec::new();
        let mut menu_code_by_menu: BTreeMap<i64, String> = BTreeMap::new();
        for menu in &menus {
            let menu_type = menu.type_column.clone().unwrap_or_default();
            let full_path = path_by_id.get(&(menu.id)).cloned().unwrap_or_default();
            if full_path.is_empty() {
                continue;
            }
            let code = menu_code(&full_path, &menu.name, &menu_type);
            let owner = if menu_type == "CATALOG" {
                Some(menu.id)
            } else {
                nearest_catalog(menu.id)
            };
            let group_code = owner
                .and_then(|mid| catalog_code_by_menu.get(&mid).cloned())
                .or_else(|| Some("ungrouped".into()));
            derived.push((
                code.clone(),
                menu.name.clone(),
                group_code,
                Some((menu.id, full_path.clone())),
                None,
            ));
            menu_code_by_menu.insert(menu.id, code);
        }

        let apis = crate::data::sys_apis::Entity::find()
            .filter(crate::data::sys_apis::Column::Status.eq("ON"))
            .all(txn)
            .await
            .map_err(db_err)?;
        for api in apis {
            let (Some(method), Some(path)) = (api.method.clone(), api.path.clone()) else {
                continue;
            };
            let code = api_code(&method, &path);
            let matched_menu = menu_code_by_menu.iter().find_map(|(menu_id, base)| {
                let base_root = base
                    .rsplit_once(':')
                    .map(|(r, _)| r.to_string())
                    .unwrap_or_else(|| base.clone());
                (code.starts_with(&base_root) || base_root.starts_with(&code)).then_some(*menu_id)
            });
            let group_code = matched_menu
                .and_then(|mid| {
                    let owner = if type_by_id.get(&mid).copied() == Some("CATALOG") {
                        Some(mid)
                    } else {
                        nearest_catalog(mid)
                    };
                    owner.and_then(|o| catalog_code_by_menu.get(&o).cloned())
                })
                // The fallback when the code family misses (namespace shapes
                // differ across the two faces — the gateway `user:view`
                // against the menu `system:user:view`, or a module
                // `template:notice:create` against the menu's own
                // `notice:notice:view`): the API resource segment
                // (singularized) matches the menu path's last segment
                .or_else(|| {
                    let resource = code.rsplit(':').nth(1).unwrap_or("");
                    (!resource.is_empty())
                        .then(|| segment_menu_by_resource.get(resource).copied())
                        .flatten()
                        .and_then(|mid| {
                            let owner = if type_by_id.get(&mid).copied() == Some("CATALOG") {
                                Some(mid)
                            } else {
                                nearest_catalog(mid)
                            };
                            owner.and_then(|o| catalog_code_by_menu.get(&o).cloned())
                        })
                })
                .or_else(|| Some("ungrouped".into()));
            derived.push((
                code.clone(),
                code.clone(),
                group_code,
                None,
                Some((api.id, path, method.to_uppercase())),
            ));
        }

        // Same-code dedupe of the derived set (first sight wins, menus before
        // apis): before issues #24/#25 the first-segment drop landed several
        // top-level CATALOGs on one bare "dir" code — the dedupe (and the
        // historical "dir" duplicates in user databases) come from there.
        // With the module prefix kept the codes are distinct, but the guard
        // stays: two menus can still share a path, and a single code must
        // never insert two permission rows.
        {
            let mut seen_codes: std::collections::HashSet<String> =
                std::collections::HashSet::with_capacity(derived.len());
            derived.retain(|(code, ..)| seen_codes.insert(code.clone()));
        }

        // —— The permission MERGE, three segments ——
        // The baseline: every permission outside the sys: reserved codes (the
        // business alignment domain). Same-code duplicates (legacy rows from
        // the historical double-derivation) converge onto the smallest id and
        // the rest cascade away in the delete segment — one code may hold only
        let mut existing = crate::data::sys_permissions::Entity::find()
            .filter(crate::data::sys_permissions::Column::Code.ne(""))
            .all(txn)
            .await
            .map_err(db_err)?
            .into_iter()
            .filter(|r| !r.code.starts_with("sys:"))
            .collect::<Vec<_>>();
        existing.sort_by_key(|r| r.id);
        let mut duplicate_ids: Vec<i64> = Vec::new();
        {
            let mut seen: std::collections::HashSet<String> =
                std::collections::HashSet::with_capacity(existing.len());
            existing.retain(|r| {
                if seen.insert(r.code.clone()) {
                    true
                } else {
                    duplicate_ids.push(r.id);
                    false
                }
            });
        }
        let existing_by_code: BTreeMap<String, crate::data::sys_permissions::Model> = existing
            .iter()
            .cloned()
            .map(|r| (r.code.clone(), r))
            .collect();

        let mut merge_hit: std::collections::HashSet<String> =
            std::collections::HashSet::with_capacity(derived.len());

        // The update segment: code exists → in-place update (id kept), bindings replaced wholesale from the derived set.
        for (code, name, group_code, menu_id, api_binding) in &derived {
            let Some(exist) = existing_by_code.get(code) else {
                continue;
            };
            let gid = group_code
                .as_ref()
                .and_then(|g| group_id_by_code.get(g).copied());
            let mut a: crate::data::sys_permissions::ActiveModel = exist.clone().into();
            a.name = Set(name.clone());
            a.group_id = Set(gid);
            a.origin = Set(Some(match exist.origin.as_deref() {
                Some(o) if o != "DERIVED" && !o.is_empty() => o.to_string(),
                _ => "DERIVED".to_string(),
            }));
            a.updated_at = Set(Some(crate::data::now()));
            a.update(txn).await.map_err(db_err)?;
            replace_menu_binding(txn, exist.id, menu_id.clone()).await?;
            replace_api_binding(txn, exist.id, api_binding).await?;
            merge_hit.insert(code.clone());
        }

        // The insert segment: in the derived set, missing from the database.
        for (code, name, group_code, menu_id, api_binding) in &derived {
            if merge_hit.contains(code) || existing_by_code.contains_key(code) {
                continue; // defensive: a hit always enters the update arm; the guard stays
            }
            let gid = group_code
                .as_ref()
                .and_then(|g| group_id_by_code.get(g).copied());
            let perm = crate::data::sys_permissions::ActiveModel {
                name: Set(name.clone()),
                code: Set(code.clone()),
                group_id: Set(gid),
                origin: Set(Some("DERIVED".into())),
                status: Set(Some("ON".into())),
                created_at: Set(Some(crate::data::now())),
                updated_at: Set(Some(crate::data::now())),
                ..Default::default()
            }
            .insert(txn)
            .await
            .map_err(db_err)?;
            replace_menu_binding(txn, perm.id as i64, menu_id.clone()).await?;
            replace_api_binding(txn, perm.id as i64, api_binding).await?;
        }

        // The permission delete segment: stored but neither derived nor alive
        // on any entry (disabled menus count as alive so toggling a menu never
        // wipes its permission/role grants) → delete the row and cascade its
        // role grants / endpoint / menu bindings. Ownership rules:
        //   * DERIVED / legacy NULL rows converge away unless still derivable
        //     (legacy NULL rows that are not legacy-derived module codes keep
        //     the historical module-owned protection);
        //   * SYSTEM / MODULE:<name> / MANUAL rows are never touched.
        let alive_codes: std::collections::HashSet<String> =
            crate::admin::seed::sync::menu_full_paths(&all_menus)
                .into_iter()
                .filter_map(|(id, full_path)| {
                    let menu = all_menus.iter().find(|m| m.id == id)?;
                    if PermissionService::is_module_owned_menu(menu) {
                        return None;
                    }
                    let menu_type = menu.type_column.as_deref().unwrap_or("MENU");
                    Some(menu_code(&full_path, &menu.name, menu_type))
                })
                .collect();
        let legacy_codes = crate::admin::seed::sync::legacy_derived_codes();
        let mut gone_ids: Vec<i64> = existing_by_code
            .iter()
            .filter(|(code, r)| {
                if merge_hit.contains(*code) || alive_codes.contains(*code) {
                    return false;
                }
                match r.origin.as_deref() {
                    Some("DERIVED") => true,
                    Some(o) if o.starts_with("MODULE:") || matches!(o, "MANUAL" | "SYSTEM") => {
                        false
                    }
                    Some(_) => false,
                    None => legacy_codes.contains(*code) || !Self::is_module_owned_permission(r),
                }
            })
            .map(|(_, r)| r.id)
            .collect();
        gone_ids.extend(duplicate_ids);
        if !gone_ids.is_empty() {
            crate::data::sys_role_permissions::Entity::delete_many()
                .filter(
                    crate::data::sys_role_permissions::Column::PermissionId.is_in(gone_ids.clone()),
                )
                .exec(txn)
                .await
                .map_err(db_err)?;
            crate::data::sys_permission_apis::Entity::delete_many()
                .filter(
                    crate::data::sys_permission_apis::Column::PermissionId.is_in(gone_ids.clone()),
                )
                .exec(txn)
                .await
                .map_err(db_err)?;
            crate::data::sys_permission_menus::Entity::delete_many()
                .filter(
                    crate::data::sys_permission_menus::Column::PermissionId.is_in(gone_ids.clone()),
                )
                .exec(txn)
                .await
                .map_err(db_err)?;
            crate::data::sys_permissions::Entity::delete_many()
                .filter(crate::data::sys_permissions::Column::Id.is_in(gone_ids))
                .exec(txn)
                .await
                .map_err(db_err)?;
        }

        // —— The group cleanup segment (legacy convergence, runs once): g-coded
        // (the migration backfill marker) or old path-slug derived groups +
        // zero-referenced + non-derived converge away; seeded system groups
        // survive on their sys:* references; NULL/empty-code manual groups
        // and derived groups never enter the candidates.
        let derived_ids: std::collections::HashSet<i64> =
            group_id_by_code.values().copied().collect();
        let referenced: std::collections::HashSet<i64> =
            crate::data::sys_permissions::Entity::find()
                .all(txn)
                .await
                .map_err(db_err)?
                .into_iter()
                .filter_map(|p| p.group_id)
                .collect();
        let legacy_group_codes: std::collections::HashSet<&str> = [
            "dashboard",
            "system",
            "dict",
            "tenant",
            "log",
            "message",
            "notification",
            "permission",
            "opm",
            "internal-message",
            "ai",
            "bi",
            "workflow",
        ]
        .into_iter()
        .collect();
        let stale_groups: Vec<i64> = groups
            .iter()
            .filter(|g| {
                let legacy = g
                    .code
                    .as_deref()
                    .is_some_and(|c| c.starts_with('g') || legacy_group_codes.contains(c));
                legacy && !derived_ids.contains(&g.id) && !referenced.contains(&g.id)
            })
            .map(|g| g.id)
            .collect();
        if !stale_groups.is_empty() {
            crate::data::sys_permission_groups::Entity::delete_many()
                .filter(crate::data::sys_permission_groups::Column::Id.is_in(stale_groups))
                .exec(txn)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::PermissionServiceHandlers for PermissionService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListPermissionResponse, StatusError> {
        let repo = crate::data::repos::PermissionRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        let items = permission_protos(&self.state, rows).await;
        Ok(ListPermissionResponse {
            items,
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetPermissionRequest,
    ) -> Result<Permission, StatusError> {
        let _ = &ctx;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::get_permission_request::QueryBy
        );
        let row = crate::data::sys_permissions::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("permission"))?;
        Ok(permission_proto(&self.state, row).await)
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreatePermissionRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "permission")?;
        let data = crate::state::require_data(req.data)?;
        let perm = crate::data::sys_permissions::ActiveModel {
            name: Set(data.name.clone().unwrap_or_default()),
            code: Set(data.code.clone().unwrap_or_default()),
            description: Set(data.description.clone()),
            group_id: Set(data.group_id),
            origin: Set(Some("MANUAL".into())),
            status: Set(Some("ON".into())),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::data::now())),
            updated_at: Set(Some(crate::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;
        let paths = menu_full_paths(&self.state.db, &data.menu_ids.to_vec()).await?;
        for menu_id in &data.menu_ids {
            crate::data::sys_permission_menus::ActiveModel {
                permission_id: Set(Some(perm.id)),
                menu_id: Set(Some(*menu_id)),
                full_path: Set(paths.get(&{ *menu_id }).cloned().flatten()),
                created_at: Set(Some(crate::data::now())),
                updated_at: Set(Some(crate::data::now())),
                ..Default::default()
            }
            .insert(&self.state.db)
            .await
            .map_err(db_err)?;
        }
        bind_api_rows(&self.state.db, perm.id as i64, &data.api_ids).await?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdatePermissionRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "permission")?;
        let row = crate::data::sys_permissions::Entity::find_by_id(req.id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("permission"))?;
        let mut a: crate::data::sys_permissions::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // Field writes go through the update_mask whitelist gate (field-level
            // update semantics; no mask = the legacy if-let-Some full-commit).
            // name/code are NOT NULL columns on the req form (None never
            // writes, no clear semantics); selected + None payload = explicit
            // clear of the nullable columns. The menu/api binding rebuild below
            // is a sub-resource write keeping its "replace only when non-empty"
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
            crate::set_masked!(req mask, a, code, data.code, |v: &String| v.clone());
            crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, group_id, data.group_id, |v: &i64| Some(
                *v
            ));
            crate::set_masked!(opt mask, a, status, data.status, |v: &i32| Some(if *v == 0 {
                "OFF".into()
            } else {
                "ON".into()
            }));
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        if let Some(data) = &req.data {
            if !data.menu_ids.is_empty() {
                crate::data::sys_permission_menus::Entity::delete_many()
                    .filter(crate::data::sys_permission_menus::Column::PermissionId.eq(req.id))
                    .exec(&self.state.db)
                    .await
                    .map_err(db_err)?;
                let paths = menu_full_paths(&self.state.db, &data.menu_ids.to_vec()).await?;
                for menu_id in &data.menu_ids {
                    crate::data::sys_permission_menus::ActiveModel {
                        permission_id: Set(Some(req.id)),
                        menu_id: Set(Some(*menu_id)),
                        full_path: Set(paths.get(&{ *menu_id }).cloned().flatten()),
                        created_at: Set(Some(crate::data::now())),
                        updated_at: Set(Some(crate::data::now())),
                        ..Default::default()
                    }
                    .insert(&self.state.db)
                    .await
                    .map_err(db_err)?;
                }
            }
            if !data.api_ids.is_empty() {
                crate::data::sys_permission_apis::Entity::delete_many()
                    .filter(crate::data::sys_permission_apis::Column::PermissionId.eq(req.id))
                    .exec(&self.state.db)
                    .await
                    .map_err(db_err)?;
                bind_api_rows(&self.state.db, req.id, &data.api_ids).await?;
            }
        }
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeletePermissionRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "permission")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::delete_permission_request::QueryBy
        );
        crate::data::sys_role_permissions::Entity::delete_many()
            .filter(crate::data::sys_role_permissions::Column::PermissionId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::data::sys_permission_menus::Entity::delete_many()
            .filter(crate::data::sys_permission_menus::Column::PermissionId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::data::sys_permission_apis::Entity::delete_many()
            .filter(crate::data::sys_permission_apis::Column::PermissionId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::data::sys_permissions::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }

    async fn sync_permissions(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "permission")?;
        self.sync_from_sources(payload.user_id).await?;
        crate::admin::authorizer::reset_policies(&self.state).await;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_code_derivation_covers_all_menu_types() {
        // Path segments: the leading segment is the module namespace and stays, parameter segments (:id) drop, the rest singularizes; the connector is :
        assert_eq!(menu_code("/sys/users", "用户", "MENU"), "sys:user:view");
        assert_eq!(menu_code("/sys/users/:id", "用户", "MENU"), "sys:user:view");
        // "sys" is pinned as an already-singular namespace — the trailing-s strip would bite it into "sy"
        assert_eq!(
            menu_code("/app/sys/users", "用户", "MENU"),
            "app:sys:user:view"
        );
        // CATALOG → dir; LINK → jump; EMBEDDED → view
        assert_eq!(
            menu_code("/app/system", "系统", "CATALOG"),
            "app:system:dir"
        );
        assert_eq!(
            menu_code("/app/system/links", "外链", "LINK"),
            "app:system:link:jump"
        );
        assert_eq!(
            menu_code("/app/system/embeds", "嵌入", "EMBEDDED"),
            "app:system:embed:view"
        );
        // Plural rules: ies → y (categories → category), strip a trailing s
        assert_eq!(
            menu_code("/app/system/categories", "分类", "MENU"),
            "app:system:category:view"
        );
        // Unknown types fall back to view
        assert_eq!(
            menu_code("/app/system/x", "x", "GARBAGE"),
            "app:system:x:view"
        );
    }

    #[test]
    fn menu_code_keeps_the_only_segment_of_single_segment_paths() {
        // Issue #24: a lone segment has nothing to shed — the old unconditional
        // skip(1) left the resource behind and derived the body-less `:view`.
        assert_eq!(menu_code("/users", "用户", "MENU"), "user:view");
        assert_eq!(menu_code("users", "用户", "MENU"), "user:view");
        assert_eq!(menu_code("/categories", "分类", "MENU"), "category:view");
        assert_eq!(menu_code("/system", "系统", "CATALOG"), "system:dir");
        assert_eq!(menu_code("/users", "新增用户", "BUTTON"), "user:create");
        // A lone parameter segment is still filtered, leaving the bare suffix
        assert_eq!(menu_code("/:id", "用户", "MENU"), "view");
    }

    #[test]
    fn menu_code_carries_the_module_prefix_so_modules_do_not_collide() {
        // Issue #25: the first segment is the module namespace and survives, so
        // the same resource name under two modules yields two distinct codes
        // instead of one shared `product:view`.
        assert_eq!(
            menu_code("/erp/products", "商品", "MENU"),
            "erp:product:view"
        );
        assert_eq!(
            menu_code("/crm/products", "商品", "MENU"),
            "crm:product:view"
        );
        assert_ne!(
            menu_code("/erp/products", "商品", "MENU"),
            menu_code("/crm/products", "商品", "MENU")
        );
        // The module namespace rides BUTTON menus too
        assert_eq!(
            menu_code("/erp/products", "新增商品", "BUTTON"),
            "erp:product:create"
        );
        // The namespace skips singularization (a proper noun): a trailing-s
        // module name keeps its s instead of drifting off the `module:*`
        // codes the module seed declares (`fots` must not become `fot`).
        assert_eq!(menu_code("/fots/alarms", "告警", "MENU"), "fots:alarm:view");
        assert_eq!(
            menu_code("/fots/alarms/:id", "告警", "MENU"),
            "fots:alarm:view"
        );
        // A lone segment is a resource, not a namespace — still singularized
        assert_eq!(menu_code("/fots", "告警", "MENU"), "fot:view");
    }

    #[test]
    fn button_action_keyword_rule() {
        // BUTTON menus take the action from title keywords (both Chinese and English paths)
        assert_eq!(
            menu_code("/app/system/users", "新增用户", "BUTTON"),
            "app:system:user:create"
        );
        assert_eq!(
            menu_code("/app/system/users", "编辑用户", "BUTTON"),
            "app:system:user:edit"
        );
        assert_eq!(
            menu_code("/app/system/users", "删除用户", "BUTTON"),
            "app:system:user:delete"
        );
        assert_eq!(
            menu_code("/app/system/users", "Add User", "BUTTON"),
            "app:system:user:create"
        );
        assert_eq!(
            menu_code("/app/system/users", "导出", "BUTTON"),
            "app:system:user:export"
        );
        // No keyword hit → act (the fallback; the reference fallback word is act)
        assert_eq!(
            menu_code("/app/system/users", "奇怪的按钮", "BUTTON"),
            "app:system:user:act"
        );
    }

    #[test]
    fn api_code_maps_method_to_action_and_strips_params() {
        // The /admin/v1 prefix stripped, parameter segments stripped, resource singularized
        assert_eq!(api_code("GET", "/admin/v1/users"), "user:view");
        assert_eq!(api_code("POST", "/admin/v1/users"), "user:create");
        assert_eq!(api_code("PUT", "/admin/v1/users/{id}"), "user:edit");
        assert_eq!(api_code("DELETE", "/admin/v1/users/{id}"), "user:delete");
        // A GET with a /list suffix is also view (no list:list produced)
        assert_eq!(api_code("GET", "/admin/v1/users/list"), "user:view");
        // Plural resources singularized
        assert_eq!(api_code("GET", "/admin/v1/categories"), "category:view");
        // Empty resource → the bare action
        assert_eq!(api_code("GET", "/admin/v1/"), "view");
    }

    #[test]
    fn api_code_carries_the_module_namespace_outside_the_gateway_face() {
        // Outside /admin/v… only version segments skip — the first
        // non-version segment is the module namespace (the API-face twin of
        // menu issue #25: the old unconditional skip(2) ate `template` as if
        // it were a version and derived the namespace-less notice:view).
        assert_eq!(
            api_code("POST", "/template/v1/notices"),
            "template:notice:create"
        );
        assert_eq!(
            api_code("GET", "/template/v1/notices"),
            "template:notice:view"
        );
        assert_eq!(
            api_code("PUT", "/template/v1/notices/{id}"),
            "template:notice:edit"
        );
        assert_eq!(
            api_code("GET", "/template/v1/notices/list"),
            "template:notice:view"
        );
        // The namespace is a proper noun — no singularization
        assert_eq!(api_code("DELETE", "/fots/v1/devices"), "fots:device:delete");
        // A v-word that is not a version never skips
        assert_eq!(api_code("GET", "/fots/viewpoints"), "fots:viewpoint:view");
        // Version-less module routes still carry the namespace
        assert_eq!(api_code("GET", "/fots/alarms"), "fots:alarm:view");
        // A lone non-version segment is a bare resource (no namespace)
        assert_eq!(api_code("GET", "/devices"), "device:view");
        // Version-only → the bare action
        assert_eq!(api_code("GET", "/v1/"), "view");
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use crate::data::{
        sys_apis as apis, sys_menus as menus, sys_permission_groups as groups,
        sys_permissions as perms,
    };
    use crate::testsupport::{ctx_admin, test_state};
    use sea_orm::EntityTrait;

    use crate::proto::gen::services::PermissionServiceHandlers as _;

    async fn plant_menu(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        path: &str,
        menu_type: &str,
        parent: Option<i64>,
        title: &str,
    ) -> menus::Model {
        menus::ActiveModel {
            name: Set(name.into()),
            path: Set(Some(path.into())),
            type_column: Set(Some(menu_type.into())),
            parent_id: Set(parent),
            status: Set(Some("ON".into())),
            meta: Set(Some(serde_json::json!({ "title": title }))),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plant_api(db: &sea_orm::DatabaseConnection, method: &str, path: &str) -> apis::Model {
        apis::ActiveModel {
            path: Set(Some(path.into())),
            method: Set(Some(method.into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plant_group(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        code: Option<&str>,
    ) -> groups::Model {
        groups::ActiveModel {
            name: Set(name.into()),
            code: Set(code.map(String::from)),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn plant_perm(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        code: &str,
        group_id: Option<i64>,
    ) -> perms::Model {
        perms::ActiveModel {
            name: Set(name.into()),
            code: Set(code.into()),
            group_id: Set(group_id),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn group_map(
        db: &sea_orm::DatabaseConnection,
    ) -> std::collections::HashMap<String, groups::Model> {
        groups::Entity::find()
            .all(db)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|g| g.code.clone().map(|c| (c, g)))
            .collect()
    }

    async fn perm_group(db: &sea_orm::DatabaseConnection, code: &str) -> Option<String> {
        let gid = perms::Entity::find()
            .filter(perms::Column::Code.eq(code))
            .one(db)
            .await
            .unwrap()
            .and_then(|p| p.group_id)?;
        groups::Entity::find_by_id(gid)
            .one(db)
            .await
            .unwrap()
            .map(|g| g.name)
    }

    /// Group MERGE + classification fix + legacy convergence (issues #9a/b/c):
    ///   * groups MERGE on the code natural key — ids stable across syncs,
    ///     names from meta.title's Chinese;
    ///   * CATALOG menus become groups (hierarchy follows the parent chain);
    ///     menu permissions hang off CATALOG ancestors, API permissions off
    ///     the group of the menu their code family hits, misses land in the
    ///     standalone "ungrouped";
    ///   * seeded groups (g codes + sys:* references) survive; unreferenced
    ///     g-coded leftover groups converge away; NULL-code manual groups are
    ///     never touched.
    #[tokio::test]
    async fn sync_merges_groups_and_distributes_permissions() {
        let state = test_state().await;
        let svc = PermissionService {
            state: state.clone(),
        };
        let db = &state.db;
        let me = ctx_admin(0, 1, true);

        // The menu tree: two CATALOGs + three MENUs.
        let system = plant_menu(db, "system", "/system", "CATALOG", None, "系统管理").await;
        let _user = plant_menu(
            db,
            "user",
            "/system/user",
            "MENU",
            Some(system.id),
            "用户管理",
        )
        .await;
        let _positions = plant_menu(
            db,
            "positions",
            "/system/positions",
            "MENU",
            Some(system.id),
            "岗位",
        )
        .await;
        let dashboard = plant_menu(db, "dashboard", "/dashboard", "CATALOG", None, "仪表盘").await;
        let _console = plant_menu(
            db,
            "console",
            "/dashboard/console",
            "MENU",
            Some(dashboard.id),
            "控制台",
        )
        .await;

        // The legacy shape: a g-coded seeded group (sys:* referenced), a
        // g-coded leftover derived group (unreferenced), a NULL-code manual
        let seed_group = plant_group(db, "系统管理", Some("g1")).await;
        plant_perm(db, "访问后台", "sys:access_backend", Some(seed_group.id)).await;
        let legacy_group = plant_group(db, "profile", Some("g9")).await;
        plant_perm(db, "遗留权限", "legacy:thing", Some(legacy_group.id)).await;
        plant_group(db, "手工组", None).await;

        // APIs: one code family hits a menu (position:create →
        // /system/positions), one misses (access-key:view).
        plant_api(db, "POST", "/admin/v1/positions").await;
        plant_api(db, "GET", "/admin/v1/access-keys").await;

        svc.sync_permissions(me.clone(), Empty {}).await.unwrap();
        let first = group_map(db).await;
        assert_eq!(
            first.len(),
            5,
            "dashboard+system+ungrouped+手工组+g9（模块码组保留）: {:?}",
            first.keys()
        );
        assert_eq!(first["dashboard"].name, "仪表盘", "组名取 meta.title");
        assert_eq!(first["system"].name, "系统管理");
        assert_eq!(first["ungrouped"].name, "未分组");
        assert_eq!(first["dashboard"].parent_id, None, "顶层 CATALOG 组无父");

        // Classification: menu permissions hang off the ancestor CATALOG
        // group; a CATALOG hangs off its own group. Permission codes follow
        // the unified doctrine — normalized full paths (a relative child
        // appends with a separator, an absolute child re-roots) + every
        // segment kept as the module namespace (issues #24/#25): /system/user
        // → "system:user:view", /system → "system:dir" — the two top-level
        // CATALOGs no longer collide on a bare "dir" code, and the seed's
        // absolute sub-paths no longer double-join (/dashboard +
        // /dashboard/console → "dashboard:console:view", no redundant
        // segment). API permissions join by code-family hit, misses go to
        // the ungrouped bucket.
        assert_eq!(
            perm_group(db, "system:dir").await.as_deref(),
            Some("系统管理")
        );
        assert_eq!(
            perm_group(db, "dashboard:dir").await.as_deref(),
            Some("仪表盘")
        );
        assert_eq!(
            perm_group(db, "dashboard:console:view").await.as_deref(),
            Some("仪表盘")
        );
        assert_eq!(
            perm_group(db, "system:user:view").await.as_deref(),
            Some("系统管理")
        );
        assert_eq!(
            perm_group(db, "position:create").await.as_deref(),
            Some("系统管理")
        );
        assert_eq!(
            perm_group(db, "access-key:view").await.as_deref(),
            Some("未分组")
        );

        // Module-owned codes survive (issue #18): the g9 group and its
        // `legacy:thing` row stay; the seeded group (sys:* referenced) and the
        // manual group are untouched.
        assert!(groups::Entity::find_by_id(legacy_group.id)
            .one(db)
            .await
            .unwrap()
            .is_some());
        assert!(groups::Entity::find_by_id(seed_group.id)
            .one(db)
            .await
            .unwrap()
            .is_some());
        assert!(perms::Entity::find()
            .filter(perms::Column::Code.eq("legacy:thing"))
            .one(db)
            .await
            .unwrap()
            .is_some());
        assert!(perms::Entity::find()
            .filter(perms::Column::Code.eq("sys:access_backend"))
            .one(db)
            .await
            .unwrap()
            .is_some());
        assert!(
            !group_map(db).await.contains_key("手工组"),
            "手工组 NULL 码不入 code 索引（行本身幸存，见下）"
        );
        assert!(groups::Entity::find()
            .filter(groups::Column::Name.eq("手工组"))
            .one(db)
            .await
            .unwrap()
            .is_some());

        // Second sync: group ids stable (MERGE keeps ids), row counts stop growing.
        svc.sync_permissions(me, Empty {}).await.unwrap();
        let second = group_map(db).await;
        assert_eq!(
            first["dashboard"].id, second["dashboard"].id,
            "组 id 跨同步稳定"
        );
        assert_eq!(first["system"].id, second["system"].id);
        assert_eq!(second.len(), first.len(), "二次同步不新增组");
    }

    /// Module-owned business codes survive the sync (issue #18): the module
    /// prefix (`template:manage_notice`) and a menu-bound custom code that the
    /// derivation mangles (`/notice/notices` derives `notice:view`) must both
    /// keep their rows, role grants and menu bindings — while an unbound,
    /// prefix-less leftover is still converged away.
    #[tokio::test]
    async fn module_owned_permissions_survive_sync() {
        let state = test_state().await;
        let svc = PermissionService {
            state: state.clone(),
        };
        let db = &state.db;
        let me = ctx_admin(0, 1, true);

        let module_group = plant_group(db, "公告管理", Some("template:notice")).await;
        let notice = plant_menu(db, "notice", "/notice", "CATALOG", None, "公告管理").await;
        let notices = plant_menu(
            db,
            "notices",
            "/notice/notices",
            "MENU",
            Some(notice.id),
            "公告列表",
        )
        .await;

        // The tutorial 09 shapes: a prefixed module code and a code mirroring
        // the module's own menu, both menu-bound.
        let prefixed = plant_perm(
            db,
            "公告维护",
            "template:manage_notice",
            Some(module_group.id),
        )
        .await;
        let menu_mirror = plant_perm(db, "公告查看", "notice:notice:view", None).await;
        for (perm_id, menu_id) in [(&prefixed, notices.id), (&menu_mirror, notices.id)] {
            crate::data::sys_permission_menus::ActiveModel {
                permission_id: Set(Some(perm_id.id)),
                menu_id: Set(Some(menu_id)),
                ..Default::default()
            }
            .insert(db)
            .await
            .unwrap();
        }
        let role = crate::data::sys_roles::ActiveModel {
            tenant_id: Set(Some(0)),
            name: Set("运维".into()),
            code: Set("tenant:ops".into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        crate::data::sys_role_permissions::ActiveModel {
            tenant_id: Set(Some(0)),
            role_id: Set(Some(role.id)),
            permission_id: Set(Some(prefixed.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        // A prefix-less, unbound leftover: still converges away.
        plant_perm(db, "遗留权限", "stray", None).await;

        svc.sync_permissions(me.clone(), Empty {}).await.unwrap();

        let codes: Vec<String> = perms::Entity::find()
            .all(db)
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.code)
            .collect();
        assert!(
            codes.contains(&"template:manage_notice".to_string()),
            "模块前缀码幸存: {codes:?}"
        );
        assert!(
            codes.contains(&"notice:notice:view".to_string()),
            "镜像菜单的模块码幸存: {codes:?}"
        );
        // The normalized full-path doctrine derives the mirror code itself,
        // so the derivation hits the seeded row instead of planting a
        // redundant-segment twin beside it (the old direct join produced
        // notice:notice:notice:view for the same menu).
        assert!(
            !codes.contains(&"notice:notice:notice:view".to_string()),
            "直拼冗余段码不再派生: {codes:?}"
        );
        assert!(
            !codes.contains(&"stray".to_string()),
            "无前缀无绑定的遗留仍被收敛"
        );

        // The role grant and the menu binding of the prefixed code survive too.
        assert!(crate::data::sys_role_permissions::Entity::find()
            .filter(crate::data::sys_role_permissions::Column::PermissionId.eq(prefixed.id))
            .one(db)
            .await
            .unwrap()
            .is_some());
        assert!(crate::data::sys_permission_menus::Entity::find()
            .filter(crate::data::sys_permission_menus::Column::PermissionId.eq(prefixed.id))
            .one(db)
            .await
            .unwrap()
            .is_some());

        // A second sync stays stable.
        svc.sync_permissions(me.clone(), Empty {}).await.unwrap();
        let again: Vec<String> = perms::Entity::find()
            .all(db)
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.code)
            .collect();
        assert!(again.contains(&"template:manage_notice".to_string()));
    }

    /// Disabling a menu must not delete its derived permission (and the
    /// permission's role grants): the delete baseline counts every menu's
    /// derivable code, not only the enabled ones.
    #[tokio::test]
    async fn disabled_menu_keeps_its_derived_permission_alive() {
        let state = test_state().await;
        let svc = PermissionService {
            state: state.clone(),
        };
        let db = &state.db;
        let me = ctx_admin(0, 1, true);

        let menu = menus::ActiveModel {
            name: Set("user".into()),
            path: Set(Some("/system/user".into())),
            type_column: Set(Some("MENU".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        svc.sync_permissions(me.clone(), Empty {}).await.unwrap();
        let perm = perms::Entity::find()
            .filter(perms::Column::Code.eq("system:user:view"))
            .one(db)
            .await
            .unwrap()
            .expect("derived permission created");

        let mut a: menus::ActiveModel = menu.into();
        a.status = Set(Some("OFF".into()));
        a.update(db).await.unwrap();
        svc.sync_permissions(me, Empty {}).await.unwrap();

        assert!(
            perms::Entity::find_by_id(perm.id)
                .one(db)
                .await
                .unwrap()
                .is_some(),
            "disabled menu keeps its permission alive"
        );
    }

    /// The permission_protos batch face (issue #9d): bindings and group names
    /// in three IN queries, the row-set shape identical to the per-row form.
    #[tokio::test]
    async fn batched_protos_carry_bindings_and_group_names() {
        let state = test_state().await;
        let db = &state.db;
        let g = plant_group(db, "系统管理", Some("sys")).await;
        let perm = plant_perm(db, "用户查看", "user:view", Some(g.id)).await;
        let m = plant_menu(db, "user", "/system/user", "MENU", None, "用户管理").await;
        let a = plant_api(db, "GET", "/admin/v1/users").await;
        crate::data::sys_permission_menus::ActiveModel {
            permission_id: Set(Some(perm.id)),
            menu_id: Set(Some(m.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        crate::data::sys_permission_apis::ActiveModel {
            permission_id: Set(Some(perm.id)),
            api_id: Set(Some(a.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        let rows = perms::Entity::find().all(db).await.unwrap();
        let protos = permission_protos(&state, rows).await;
        assert_eq!(protos.len(), 1);
        let p = &protos[0];
        assert_eq!(p.menu_ids, vec![m.id]);
        assert_eq!(p.api_ids, vec![a.id]);
        assert_eq!(p.group_name.as_deref(), Some("系统管理"));
    }
}

#[cfg(test)]
mod update_mask_tests {
    use super::*;
    use crate::data::sys_permissions as perms;
    use crate::proto::gen::services::PermissionServiceHandlers as _;
    use crate::testsupport::{ctx_admin, test_state};

    async fn plant(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        code: &str,
        description: Option<&str>,
    ) -> perms::Model {
        perms::ActiveModel {
            name: Set(name.into()),
            code: Set(code.into()),
            description: Set(description.map(String::from)),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> perms::Model {
        perms::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: Permission, paths: &[&str]) -> UpdatePermissionRequest {
        UpdatePermissionRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only name selected, a payload carrying code and description must not
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = PermissionService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "用户查看", "user:view", Some("原始描述")).await;

        svc.update(
            me,
            update_req(
                row.id,
                Permission {
                    name: Some("用户新查看".into()),
                    code: Some("evil:code".into()),
                    description: Some("不该落的描述".into()),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name, "用户新查看", "masked field lands");
        assert_eq!(fresh.code, "user:view", "unmasked code is not writable");
        assert_eq!(
            fresh.description.as_deref(),
            Some("原始描述"),
            "unmasked description is not writable"
        );
    }

    /// Selected + None payload = explicit clear of the nullable columns;
    /// without a mask None still means "leave it" (full-commit semantics
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = PermissionService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "用户查看", "user:view", Some("原始描述")).await;

        // No mask: None leaves the column alone (only name changes; description untouched).
        svc.update(
            ctx_admin(0, 1, true),
            UpdatePermissionRequest {
                id: row.id,
                data: Some(Permission {
                    name: Some("用户新查看".into()),
                    ..Default::default()
                }),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.description.as_deref(),
            Some("原始描述"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(
            ctx_admin(0, 1, true),
            update_req(row.id, Permission::default(), &["description"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.description.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(fresh.name, "用户新查看", "req column untouched by None");
    }
}
