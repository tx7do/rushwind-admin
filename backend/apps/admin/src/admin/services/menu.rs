//! MenuService — service layer:
//! menu CRUD over `sys_menus` plus SyncMenus — the posted route tree merges
//! in REPLACE mode (wipe + rebuild) or MERGE mode (full-path identity
//! merge that keeps ids and role bindings), both inside one transaction.

use std::collections::HashMap;
use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set, TransactionTrait};

use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, require_platform_admin, status_error, AppState, StatusError,
};
use crate::proto::pagination::PagingRequest;
use crate::proto::permission::service::v1::{
    CreateMenuRequest, DeleteMenuRequest, GetMenuRequest, ListMenuResponse, Menu, SyncMenusRequest,
    UpdateMenuRequest,
};
use pbjson_types::Empty;

/// Unknown rows read as MENU, the wire enum's default variant.
fn type_to_proto(s: &str) -> i32 {
    mapping::menu_type_of(s).unwrap_or(1)
}

fn type_to_str(v: i32) -> String {
    mapping::menu_type_str(v).unwrap_or("MENU").into()
}

/// Unknown rows read as SYSTEM.
fn module_to_str(v: i32) -> String {
    mapping::menu_module_str(v).unwrap_or("SYSTEM").into()
}

/// Component path → business-module derivation (the base ComponentToModule
/// doctrine): hyphens normalize to underscores (the react page dirs use
/// hyphens; the seed and the other two frontends use underscores), then a
/// prefix table matches; `BasicLayout`/empty/unregistered prefixes land
fn module_for_component(component: &str) -> Option<String> {
    let c = component.replace('-', "_");
    if c.is_empty() || c == "BasicLayout" {
        return None;
    }
    // The PRINT prefix must sort before SYSTEM (longer prefix wins; the base uses the same order).
    const PREFIXES: &[(&str, i32)] = &[
        ("dashboard/", 1),
        ("app/opm/", 2),
        ("app/system/print_template/", 12),
        ("app/system/", 3),
        ("app/dict/", 4),
        ("app/tenant/", 5),
        ("app/permission/", 6),
        ("app/log/", 7),
        ("app/internal_message/", 8),
        ("app/file/", 9),
        ("app/task/", 10),
        ("app/ai/", 11),
    ];
    for (prefix, module) in PREFIXES {
        if c.starts_with(prefix) {
            return Some(module_to_str(*module));
        }
    }
    None
}

/// The synced menu's module columns: an explicit module_code wins over the
/// component-derived built-in module. Returns (module_code, legacy module).
fn sync_menu_module(data: &Menu) -> (Option<String>, Option<String>) {
    let code = match data
        .module_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(code) => code.to_string(),
        None => module_for_component(data.component.as_deref().unwrap_or("")).unwrap_or_default(),
    };
    if code.is_empty() {
        return (None, None);
    }
    let legacy = crate::admin::services::module_code::is_builtin(&code).then(|| code.clone());
    (Some(code), legacy)
}

fn menu_proto(r: crate::admin::data::sys_menus::Model) -> Menu {
    let code = crate::admin::services::module_code::effective(
        r.module_code.as_deref(),
        r.module.as_deref(),
    );
    Menu {
        id: Some(r.id),
        status: r
            .status
            .as_deref()
            .map(crate::admin::state::status_to_proto),
        r#type: r.type_column.as_deref().map(type_to_proto),
        path: r.path,
        redirect: r.redirect,
        alias: r.alias,
        name: Some(r.name),
        component: r.component,
        meta: r.meta.as_ref().and_then(menu_meta_from_json),
        module: if code.is_empty() {
            None
        } else {
            crate::admin::services::module_code::enum_value(&code)
        },
        module_code: (!code.is_empty()).then_some(code),
        parent_id: r.parent_id,
        children: Vec::new(),
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct MenuService {
    pub state: Arc<AppState>,
}

impl MenuService {
    /// Whether parent falls inside node's subtree (cycle-guarded — dirty
    async fn is_menu_descendant(&self, node: i64, parent: i64) -> Result<bool, StatusError> {
        let rows = crate::admin::data::sys_menus::Entity::find()
            .all(&self.state.db)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|m| (m.id, m.parent_id))
            .collect::<Vec<_>>();
        Ok(crate::admin::data::collect_subtree_ids(&rows, node).contains(&{ parent }))
    }

    /// Field writes go through the update_mask whitelist gate (field-level
    /// update semantics; no mask = the legacy full-commit). A whole-column
    /// meta write is the "top-level meta mask / no mask" form; the dotted-path
    fn apply_fields(
        a: &mut crate::data::sys_menus::ActiveModel,
        data: &Menu,
        mask: &crate::fieldmask::FieldMask,
    ) {
        crate::set_masked!(opt mask, a, path, data.path, |v: &String| Some(v.clone()));
        crate::set_masked!(opt mask, a, redirect, data.redirect, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, alias, data.alias, |v: &String| Some(v.clone()));
        crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
        crate::set_masked!(opt mask, a, component, data.component, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt_named mask, a, type_column, "type", data.r#type, |v: &i32| Some(
            type_to_str(*v)
        ));
        crate::set_masked!(opt mask, a, status, data.status, |v: &i32| Some(if *v == 0 {
            "OFF".into()
        } else {
            "ON".into()
        }));
        // An explicit module_code wins; otherwise a built-in enum maps to its
        // enum name. Built-in codes also write the legacy enum column; custom
        // codes only land in module_code (issue #29).
        if mask.touches("module_code") || mask.touches("module") {
            let code = crate::admin::services::module_code::requested(
                data.module_code.as_deref(),
                data.module.filter(|v| *v != 0),
            );
            if !code.is_empty() {
                a.module_code = Set(Some(code.clone()));
                a.module =
                    Set(crate::admin::services::module_code::is_builtin(&code).then_some(code));
            }
        }
        crate::set_masked!(opt mask, a, parent_id, data.parent_id, |v: &i64| if *v == 0 {
            None
        } else {
            Some(*v)
        });
        // meta does not take the opt-clear form: when the mask selects only a
        // dotted subpath (meta.title), touches("meta") is true but
        // selects_whole is false — an absent payload meta means "not carried"
        // (the column stays; the merge domain takes over); only a whole-domain
        if mask.touches("meta") {
            match &data.meta {
                Some(m) => a.meta = Set(Some(menu_meta_to_json(m))),
                None => {
                    if mask.selects_whole("meta") {
                        a.meta = Set(None);
                    }
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::MenuServiceHandlers for MenuService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListMenuResponse, StatusError> {
        let repo = crate::admin::data::repos::MenuRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListMenuResponse {
            items: rows.into_iter().map(menu_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetMenuRequest,
    ) -> Result<Menu, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::get_menu_request::QueryBy
        );
        let row = crate::admin::data::sys_menus::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("menu"))?;
        Ok(menu_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateMenuRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "menu")?;
        let data = crate::admin::state::require_data(req.data)?;
        let mut a = crate::admin::data::sys_menus::ActiveModel {
            name: Set(data.name.clone().unwrap_or_default()),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            origin: Set(Some("MANUAL".into())),
            ..Default::default()
        };
        Self::apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked());
        crate::ensure_default!(a, status, "ON".to_string());
        a.insert(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateMenuRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "menu")?;
        let row = crate::admin::data::sys_menus::Entity::find_by_id(req.id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("menu"))?;
        // The stored meta is fetched first (the row moves into the ActiveModel
        let existing_meta = row.meta.clone();
        let mut a: crate::admin::data::sys_menus::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // Cycle detection first (the tree hardening): reparenting to self
            if let Some(parent) = data.parent_id.filter(|v| *v != 0 && *v != req.id) {
                if self.is_menu_descendant(req.id, parent).await? {
                    return Err(status_error(
                        "BAD_REQUEST",
                        "menu parent cannot be moved under its own subtree",
                    ));
                }
            }
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            Self::apply_fields(&mut a, data, &mask);
            // The upstream dcaa4fa9d semantics: the update_mask meta.* dotted paths
            // no longer replace the whole column — selected subfields merge into
            // the stored jsonb (unselected keys preserved; a selected-but-empty key
            // writes explicit null to clear the residue), and a NULL column starts
            // from {}. A top-level meta (or no mask) keeps the whole-column
            // replacement semantics (apply_fields already wrote); with both forms
            let meta_leaves: Vec<&str> = req
                .update_mask
                .as_ref()
                .map(|m| {
                    m.paths
                        .iter()
                        .filter_map(|p| p.strip_prefix("meta.").filter(|l| !l.is_empty()))
                        .collect()
                })
                .unwrap_or_default();
            if !meta_leaves.is_empty() {
                if let Some(meta) = &data.meta {
                    let base = existing_meta
                        .clone()
                        .unwrap_or_else(|| serde_json::json!({}));
                    a.meta = Set(Some(merge_meta_fields(base, meta, &meta_leaves)));
                }
            }
            crate::stamp_update!(a, payload.user_id);
            a.update(&self.state.db).await.map_err(db_err)?;
        }
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteMenuRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "menu")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::permission::service::v1::delete_menu_request::QueryBy
        );
        // The tree-delete hardening (the upstream ce5de829 semantics): collect
        let rows = crate::admin::data::sys_menus::Entity::find()
            .all(&self.state.db)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|m| (m.id, m.parent_id))
            .collect::<Vec<_>>();
        let ids = crate::admin::data::collect_subtree_ids(&rows, id);
        use sea_orm::TransactionTrait as _;
        let txn = self.state.db.begin().await.map_err(db_err)?;
        crate::admin::data::sys_permission_menus::Entity::delete_many()
            .filter(crate::admin::data::sys_permission_menus::Column::MenuId.is_in(ids.clone()))
            .exec(&txn)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_menus::Entity::delete_many()
            .filter(crate::admin::data::sys_menus::Column::Id.is_in(ids))
            .exec(&txn)
            .await
            .map_err(db_err)?;
        txn.commit().await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn sync_menus(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: SyncMenusRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "menu")?;
        // The two-mode contract (the base semantics): REPLACE (default) = clear
        // and rebuild (menu ids all change; role grants survive on the
        // full_path snapshots); MERGE = incremental merge by full path (ids
        let txn = self.state.db.begin().await.map_err(db_err)?;
        if req.mode == Some(1) {
            collapse_duplicate_menu_paths(&txn).await?;
            let existing = build_full_path_index(&txn).await?;
            sync_merge_tree(&txn, &req.items, None, "", &existing, payload.user_id).await?;
        } else {
            // REPLACE full rebuild: role-menu grants clear with the menus (the
            crate::admin::data::sys_permission_menus::Entity::delete_many()
                .exec(&txn)
                .await
                .map_err(db_err)?;
            crate::admin::data::sys_menus::Entity::delete_many()
                .exec(&txn)
                .await
                .map_err(db_err)?;
            sync_insert_tree(&txn, &req.items, None, payload.user_id).await?;
        }
        txn.commit().await.map_err(db_err)?;
        // After explicit-id inserts the sequence may lag — align once so the first API insert does not hit the pkey
        let _ = crate::admin::seed::realign_sequence(&self.state.db, "sys_menus").await;
        Ok(Empty {})
    }
}

/// The menu full-path identity key: a child's relative path appends to the
/// parent chain with a separator, an absolute child re-roots, an empty path
/// inherits the parent's path. The single doctrine every full-path consumer
/// shares (menu sync identity, permission full-path snapshots, permission
/// code derivation).
pub(crate) fn join_menu_full_path(parent_full_path: &str, path: &str) -> String {
    let path = path.trim();
    if path.is_empty() {
        return parent_full_path.to_string();
    }
    if path.starts_with('/') {
        return path.to_string();
    }
    if parent_full_path.is_empty() || parent_full_path == "/" {
        return format!("/{path}");
    }
    format!("{}/{}", parent_full_path.trim_end_matches('/'), path)
}

/// Full path → the existing menu row. Loads all menus and walks the parent
async fn build_full_path_index<C>(
    db: &C,
) -> Result<HashMap<String, crate::admin::data::sys_menus::Model>, StatusError>
where
    C: sea_orm::ConnectionTrait,
{
    use crate::admin::data::sys_menus as menus;
    let rows = menus::Entity::find().all(db).await.map_err(db_err)?;
    let mut children_of: HashMap<i64, Vec<menus::Model>> = HashMap::new();
    let mut roots: Vec<menus::Model> = Vec::new();
    for row in rows {
        match row.parent_id {
            Some(pid) if pid > 0 => children_of.entry(pid).or_default().push(row),
            _ => roots.push(row),
        }
    }
    let mut by_path = HashMap::new();
    // A (node, full_path) stack DFS; visited guards cycles.
    let mut visited: Vec<i64> = Vec::new();
    let mut stack: Vec<(menus::Model, String)> = roots
        .into_iter()
        .map(|r| {
            let fp = join_menu_full_path("", r.path.as_deref().unwrap_or(""));
            (r, fp)
        })
        .collect();
    while let Some((row, full_path)) = stack.pop() {
        if visited.contains(&row.id) {
            continue;
        }
        visited.push(row.id);
        by_path.insert(full_path.clone(), row.clone());
        for child in children_of.remove(&row.id).unwrap_or_default() {
            let fp = join_menu_full_path(&full_path, child.path.as_deref().unwrap_or(""));
            stack.push((child, fp));
        }
    }
    Ok(by_path)
}

/// Pre-MERGE convergence: duplicate rows left by the historical id-upsert
/// (same full path, same chain) converge onto the smallest id — children
/// re-point to the keeper, permission bindings pointing at duplicates are
pub(crate) async fn collapse_duplicate_menu_paths<C>(db: &C) -> Result<(), StatusError>
where
    C: sea_orm::ConnectionTrait,
{
    use crate::admin::data::sys_menus as menus;
    use crate::admin::data::sys_permission_menus as permission_menus;
    let rows = menus::Entity::find().all(db).await.map_err(db_err)?;
    // One pass resolves full-path keys in id order (seed/sync both insert parents before children; one pass suffices).
    let mut key_by_id: HashMap<i64, String> = HashMap::new();
    for row in &rows {
        let Some(path) = row.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) else {
            continue;
        };
        let key = match row.parent_id.and_then(|pid| key_by_id.get(&pid)) {
            Some(pk) => join_menu_full_path(pk, path),
            None => join_menu_full_path("", path),
        };
        key_by_id.insert(row.id, key);
    }
    let mut grouped: HashMap<&str, Vec<i64>> = HashMap::new();
    for (id, key) in &key_by_id {
        grouped.entry(key.as_str()).or_default().push(*id);
    }
    let mut repoint: HashMap<i64, i64> = HashMap::new();
    let mut dup_ids: Vec<i64> = Vec::new();
    for (_key, mut ids) in grouped {
        if ids.len() < 2 {
            continue;
        }
        ids.sort_unstable();
        let (kept, dups) = ids.split_first().expect("len >= 2");
        for dup in dups {
            repoint.insert(*dup, *kept);
            dup_ids.push(*dup);
        }
    }
    if dup_ids.is_empty() {
        return Ok(());
    }
    // Duplicate rows' children re-point to the keeper (a re-pointing map cannot express in one UPDATE; row-by-row is fine).
    for dup in &dup_ids {
        if let Some(kept) = repoint.get(dup) {
            menus::Entity::update_many()
                .col_expr(
                    menus::Column::ParentId,
                    sea_orm::sea_query::Expr::value(*kept),
                )
                .filter(menus::Column::ParentId.eq(*dup))
                .exec(db)
                .await
                .map_err(db_err)?;
        }
    }
    permission_menus::Entity::delete_many()
        .filter(permission_menus::Column::MenuId.is_in(dup_ids.clone()))
        .exec(db)
        .await
        .map_err(db_err)?;
    menus::Entity::delete_many()
        .filter(menus::Column::Id.is_in(dup_ids))
        .exec(db)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// The REPLACE-mode tree insert: insert the parent for its id, then recurse.
async fn sync_insert_tree<C>(
    db: &C,
    items: &[Menu],
    parent_id: Option<i64>,
    operator_id: i64,
) -> Result<(), StatusError>
where
    C: sea_orm::ConnectionTrait,
{
    for data in items {
        let mut a = crate::admin::data::sys_menus::ActiveModel {
            name: Set(data.name.clone().unwrap_or_default()),
            parent_id: Set(parent_id),
            origin: Set(Some("ADMIN".into())),
            created_by: Set(Some(operator_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        MenuService::apply_fields(&mut a, data, &crate::fieldmask::FieldMask::unmasked());
        a.parent_id = Set(parent_id); // apply_fields only writes on Some; the tree parent follows the recursion chain
        let (mc, legacy) = sync_menu_module(data);
        a.module_code = Set(mc);
        a.module = Set(legacy);
        if data.status.is_none() {
            a.status = Set(Some("ON".into()));
        }
        let inserted = a.insert(db).await.map_err(db_err)?;
        if !data.children.is_empty() {
            Box::pin(sync_insert_tree(
                db,
                &data.children,
                Some(inserted.id),
                operator_id,
            ))
            .await?;
        }
    }
    Ok(())
}

/// The MERGE-mode incremental merge: match by full path — existing rows
#[allow(clippy::too_many_arguments)]
async fn sync_merge_tree<C>(
    db: &C,
    items: &[Menu],
    parent_id: Option<i64>,
    parent_full_path: &str,
    existing: &HashMap<String, crate::admin::data::sys_menus::Model>,
    operator_id: i64,
) -> Result<(), StatusError>
where
    C: sea_orm::ConnectionTrait,
{
    for data in items {
        let full_path = join_menu_full_path(parent_full_path, data.path.as_deref().unwrap_or(""));
        if full_path.is_empty() {
            continue;
        }
        let row_id = match existing.get(&full_path) {
            Some(row) => {
                // Hit: in-place update keeping the id (an unmasked apply_fields
                let mut a: crate::admin::data::sys_menus::ActiveModel = row.clone().into();
                MenuService::apply_fields(&mut a, data, &crate::fieldmask::FieldMask::unmasked());
                a.parent_id = Set(parent_id);
                let (mc, legacy) = sync_menu_module(data);
                a.module_code = Set(mc);
                a.module = Set(legacy);
                crate::stamp_update!(a, operator_id);
                a.update(db).await.map_err(db_err)?;
                row.id
            }
            None => {
                let mut a = crate::admin::data::sys_menus::ActiveModel {
                    name: Set(data.name.clone().unwrap_or_default()),
                    parent_id: Set(parent_id),
                    origin: Set(Some("ADMIN".into())),
                    created_by: Set(Some(operator_id)),
                    created_at: Set(Some(crate::admin::data::now())),
                    updated_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                };
                MenuService::apply_fields(&mut a, data, &crate::fieldmask::FieldMask::unmasked());
                a.parent_id = Set(parent_id);
                let (mc, legacy) = sync_menu_module(data);
                a.module_code = Set(mc);
                a.module = Set(legacy);
                if data.status.is_none() {
                    a.status = Set(Some("ON".into()));
                }
                let inserted = a.insert(db).await.map_err(db_err)?;
                inserted.id
            }
        };
        if !data.children.is_empty() {
            Box::pin(sync_merge_tree(
                db,
                &data.children,
                Some(row_id),
                &full_path,
                existing,
                operator_id,
            ))
            .await?;
        }
    }
    Ok(())
}

/// entity jsonb (protojson keys) → MenuMeta proto.
pub(crate) fn menu_meta_from_json(
    value: &serde_json::Value,
) -> Option<crate::proto::permission::service::v1::MenuMeta> {
    let obj = value.as_object()?;
    let str_at = |k: &str| obj.get(k).and_then(|v| v.as_str()).map(String::from);
    let bool_at = |k: &str| obj.get(k).and_then(|v| v.as_bool());
    let i32_at = |k: &str| obj.get(k).and_then(|v| v.as_i64()).map(|v| v as i32);
    Some(crate::proto::permission::service::v1::MenuMeta {
        active_icon: str_at("activeIcon"),
        active_path: str_at("activePath"),
        affix_tab: bool_at("affixTab"),
        affix_tab_order: i32_at("affixTabOrder"),
        authority: obj
            .get("authority")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        badge: str_at("badge"),
        badge_type: str_at("badgeType"),
        badge_variants: str_at("badgeVariants"),
        hide_children_in_menu: bool_at("hideChildrenInMenu"),
        hide_in_breadcrumb: bool_at("hideInBreadcrumb"),
        hide_in_menu: bool_at("hideInMenu"),
        hide_in_tab: bool_at("hideInTab"),
        icon: str_at("icon"),
        iframe_src: str_at("iframeSrc"),
        ignore_access: bool_at("ignoreAccess"),
        keep_alive: bool_at("keepAlive"),
        link: str_at("link"),
        loaded: bool_at("loaded"),
        max_num_of_open_tab: i32_at("maxNumOfOpenTab"),
        menu_visible_with_forbidden: bool_at("menuVisibleWithForbidden"),
        open_in_new_window: bool_at("openInNewWindow"),
        order: i32_at("order"),
        title: str_at("title"),
    })
}

/// MenuMeta proto → the jsonb shape (protojson camelCase keys).
pub(crate) fn menu_meta_to_json(
    meta: &crate::proto::permission::service::v1::MenuMeta,
) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    let put_str =
        |obj: &mut serde_json::Map<String, serde_json::Value>, key: &str, v: &Option<String>| {
            if let Some(v) = v {
                obj.insert(key.to_string(), serde_json::Value::String(v.clone()));
            }
        };
    let put_bool =
        |obj: &mut serde_json::Map<String, serde_json::Value>, key: &str, v: Option<bool>| {
            if let Some(v) = v {
                obj.insert(key.to_string(), serde_json::Value::Bool(v));
            }
        };
    let put_i32 =
        |obj: &mut serde_json::Map<String, serde_json::Value>, key: &str, v: Option<i32>| {
            if let Some(v) = v {
                obj.insert(key.to_string(), serde_json::json!(v));
            }
        };
    put_str(&mut obj, "activeIcon", &meta.active_icon);
    put_str(&mut obj, "activePath", &meta.active_path);
    put_bool(&mut obj, "affixTab", meta.affix_tab);
    put_i32(&mut obj, "affixTabOrder", meta.affix_tab_order);
    if !meta.authority.is_empty() {
        obj.insert("authority".into(), serde_json::json!(meta.authority));
    }
    put_str(&mut obj, "badge", &meta.badge);
    put_str(&mut obj, "badgeType", &meta.badge_type);
    put_str(&mut obj, "badgeVariants", &meta.badge_variants);
    put_bool(&mut obj, "hideChildrenInMenu", meta.hide_children_in_menu);
    put_bool(&mut obj, "hideInBreadcrumb", meta.hide_in_breadcrumb);
    put_bool(&mut obj, "hideInMenu", meta.hide_in_menu);
    put_bool(&mut obj, "hideInTab", meta.hide_in_tab);
    put_str(&mut obj, "icon", &meta.icon);
    put_str(&mut obj, "iframeSrc", &meta.iframe_src);
    put_bool(&mut obj, "ignoreAccess", meta.ignore_access);
    put_bool(&mut obj, "keepAlive", meta.keep_alive);
    put_str(&mut obj, "link", &meta.link);
    put_bool(&mut obj, "loaded", meta.loaded);
    put_i32(&mut obj, "maxNumOfOpenTab", meta.max_num_of_open_tab);
    put_bool(
        &mut obj,
        "menuVisibleWithForbidden",
        meta.menu_visible_with_forbidden,
    );
    put_bool(&mut obj, "openInNewWindow", meta.open_in_new_window);
    put_i32(&mut obj, "order", meta.order);
    put_str(&mut obj, "title", &meta.title);
    serde_json::Value::Object(obj)
}

/// update_mask leaves (snake or camel) → the protojson camelCase key.
/// protojson FieldMask paths are snake originals while the frontend
/// makeUpdateMask may send camel form keys — the normalized
fn meta_field_json_key(field: &str) -> Option<&'static str> {
    const KEYS: &[&str] = &[
        "activeIcon",
        "activePath",
        "affixTab",
        "affixTabOrder",
        "authority",
        "badge",
        "badgeType",
        "badgeVariants",
        "hideChildrenInMenu",
        "hideInBreadcrumb",
        "hideInMenu",
        "hideInTab",
        "icon",
        "iframeSrc",
        "ignoreAccess",
        "keepAlive",
        "link",
        "loaded",
        "maxNumOfOpenTab",
        "menuVisibleWithForbidden",
        "openInNewWindow",
        "order",
        "title",
    ];
    let want = field.trim().replace('_', "").to_ascii_lowercase();
    KEYS.iter()
        .copied()
        .find(|k| k.to_ascii_lowercase() == want)
}

/// The update_mask dotted-path-selected meta subfields merge into the
fn merge_meta_fields(
    base: serde_json::Value,
    meta: &crate::proto::permission::service::v1::MenuMeta,
    leaves: &[&str],
) -> serde_json::Value {
    let mut obj = match base {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let converted = menu_meta_to_json(meta);
    for leaf in leaves {
        let Some(key) = meta_field_json_key(leaf) else {
            continue;
        };
        let value = converted
            .get(key)
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        obj.insert(key.to_string(), value);
    }
    serde_json::Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::data::sys_menus as menus;
    use crate::proto::gen::services::MenuServiceHandlers as _;
    use crate::testsupport::{ctx_admin, test_state};
    use sea_orm::{EntityTrait, PaginatorTrait};

    fn menu(name: &str, path: &str, catalog: bool, children: Vec<Menu>) -> Menu {
        Menu {
            name: Some(name.into()),
            path: Some(path.into()),
            r#type: Some(mapping::menu_type_of(if catalog { "CATALOG" } else { "MENU" }).unwrap()),
            children,
            ..Default::default()
        }
    }

    async fn row_by_path(db: &sea_orm::DatabaseConnection, path: &str) -> Option<menus::Model> {
        menus::Entity::find()
            .filter(menus::Column::Path.eq(path))
            .one(db)
            .await
            .unwrap()
    }

    async fn total(db: &sea_orm::DatabaseConnection) -> u64 {
        menus::Entity::find().count(db).await.unwrap()
    }

    async fn plant(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        path: &str,
        parent: Option<i64>,
    ) -> menus::Model {
        menus::ActiveModel {
            name: Set(name.into()),
            path: Set(Some(path.into())),
            type_column: Set(Some(if path.split('/').count() > 2 {
                "MENU".into()
            } else {
                "CATALOG".into()
            })),
            parent_id: Set(parent),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn set_meta(db: &sea_orm::DatabaseConnection, id: i64, meta: serde_json::Value) {
        let row = menus::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap();
        let mut a: menus::ActiveModel = row.into();
        a.meta = Set(Some(meta));
        a.update(db).await.unwrap();
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> menus::Model {
        menus::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: Menu, paths: &[&str]) -> UpdateMenuRequest {
        UpdateMenuRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// meta.* dotted paths = subfield-merge semantics (the upstream
    #[tokio::test]
    async fn dotted_meta_mask_merges_instead_of_replacing() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "dashboard", "/dashboard", None).await;
        set_meta(
            db,
            row.id,
            serde_json::json!({"title": "仪表盘", "icon": "lucide:home", "keepAlive": true}),
        )
        .await;

        svc.update(
            me,
            update_req(
                row.id,
                Menu {
                    meta: Some(crate::proto::permission::service::v1::MenuMeta {
                        icon: Some("lucide:layout-dashboard".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &["meta.icon"],
            ),
        )
        .await
        .unwrap();

        let meta = row_by_id(db, row.id).await.meta.expect("meta present");
        assert_eq!(
            meta.get("icon").and_then(|v| v.as_str()),
            Some("lucide:layout-dashboard"),
            "masked leaf updated"
        );
        assert_eq!(
            meta.get("title").and_then(|v| v.as_str()),
            Some("仪表盘"),
            "unmasked title survives the merge"
        );
        assert_eq!(
            meta.get("keepAlive").and_then(|v| v.as_bool()),
            Some(true),
            "unmasked keepAlive survives the merge"
        );
    }

    /// Mask-selected but empty value → write explicit json null (the
    #[tokio::test]
    async fn dotted_meta_mask_writes_null_for_masked_empty_fields() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "dashboard", "/dashboard", None).await;
        set_meta(
            db,
            row.id,
            serde_json::json!({"title": "仪表盘", "icon": "lucide:home"}),
        )
        .await;

        svc.update(
            me,
            update_req(
                row.id,
                Menu {
                    meta: Some(crate::proto::permission::service::v1::MenuMeta::default()),
                    ..Default::default()
                },
                &["meta.icon"],
            ),
        )
        .await
        .unwrap();

        let meta = row_by_id(db, row.id).await.meta.expect("meta present");
        assert_eq!(
            meta.get("icon"),
            Some(&serde_json::Value::Null),
            "masked-but-empty leaf written as explicit null"
        );
        assert_eq!(
            meta.get("title").and_then(|v| v.as_str()),
            Some("仪表盘"),
            "unmasked title still survives"
        );
    }

    /// A NULL meta column (API-built / legacy rows) merges dotted paths as
    #[tokio::test]
    async fn merge_tolerates_null_meta_column() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        // plant without meta → the column stays NULL
        let row = plant(db, "legacy", "/legacy", None).await;

        svc.update(
            me,
            update_req(
                row.id,
                Menu {
                    meta: Some(crate::proto::permission::service::v1::MenuMeta {
                        title: Some("新标题".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &["meta.title"],
            ),
        )
        .await
        .unwrap();

        let meta = row_by_id(db, row.id).await.meta.expect("meta present");
        assert_eq!(
            meta,
            serde_json::json!({"title": "新标题"}),
            "NULL column coalesced to an empty object before the merge"
        );
    }

    /// A top-level meta mask (or no mask) keeps the whole-column replacement — the old behavior does not regress.
    #[tokio::test]
    async fn top_level_meta_mask_keeps_whole_replace() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "dashboard", "/dashboard", None).await;
        set_meta(
            db,
            row.id,
            serde_json::json!({"title": "旧", "icon": "old:icon"}),
        )
        .await;

        svc.update(
            me,
            update_req(
                row.id,
                Menu {
                    meta: Some(crate::proto::permission::service::v1::MenuMeta {
                        title: Some("新".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &["meta"],
            ),
        )
        .await
        .unwrap();

        let meta = row_by_id(db, row.id).await.meta.expect("meta present");
        assert_eq!(
            meta,
            serde_json::json!({"title": "新"}),
            "whole replace: unmentioned icon gone"
        );
    }

    /// A mask mixing scalars with meta dotted paths: scalars land as usual, meta subfields merge as usual.
    #[tokio::test]
    async fn mixed_scalar_and_dotted_meta_mask_lands_both() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "dashboard", "/dashboard", None).await;
        set_meta(db, row.id, serde_json::json!({"icon": "lucide:home"})).await;

        svc.update(
            me,
            update_req(
                row.id,
                Menu {
                    name: Some("工作台".into()),
                    meta: Some(crate::proto::permission::service::v1::MenuMeta {
                        title: Some("工作台标题".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &["name", "meta.title"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name, "工作台", "scalar field lands");
        let meta = fresh.meta.expect("meta present");
        assert_eq!(
            meta.get("title").and_then(|v| v.as_str()),
            Some("工作台标题"),
            "dotted meta leaf lands"
        );
        assert_eq!(
            meta.get("icon").and_then(|v| v.as_str()),
            Some("lucide:home"),
            "other meta keys preserved"
        );
    }

    /// A mask with meta dotted paths but no data.meta → the reference
    #[tokio::test]
    async fn dotted_mask_without_meta_payload_is_noop() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "dashboard", "/dashboard", None).await;
        set_meta(db, row.id, serde_json::json!({"title": "保留"})).await;

        svc.update(me, update_req(row.id, Menu::default(), &["meta.title"]))
            .await
            .unwrap();

        let meta = row_by_id(db, row.id).await.meta.expect("meta present");
        assert_eq!(
            meta.get("title").and_then(|v| v.as_str()),
            Some("保留"),
            "meta untouched when the payload omits it"
        );
    }

    /// MERGE matches by full path (issue #7): an id-less pushed tree hits
    #[tokio::test]
    async fn merge_matches_by_full_path_and_stays_idempotent() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let seed_row = plant(db, "dashboard", "/dashboard", None).await;

        let request = SyncMenusRequest {
            items: vec![Menu {
                meta: Some(crate::proto::permission::service::v1::MenuMeta {
                    title: Some("仪表盘".into()),
                    ..Default::default()
                }),
                ..menu(
                    "Dashboard",
                    "/dashboard",
                    true,
                    vec![menu("Console", "/dashboard/console", false, vec![])],
                )
            }],
            mode: Some(
                crate::proto::permission::service::v1::sync_menus_request::Mode::Merge as i32,
            ),
        };
        svc.sync_menus(me.clone(), request.clone()).await.unwrap();

        assert_eq!(
            total(db).await,
            2,
            "matched row updated in place, child inserted"
        );
        let kept = row_by_path(db, "/dashboard").await.expect("row survives");
        assert_eq!(kept.id, seed_row.id, "the seed row keeps its id");
        assert_eq!(
            kept.name, "Dashboard",
            "in-place update applies the pushed name"
        );
        assert_eq!(
            kept.meta
                .as_ref()
                .and_then(|m| m.get("title"))
                .and_then(|t| t.as_str()),
            Some("仪表盘"),
            "meta refreshed from the pushed tree"
        );
        let child = row_by_path(db, "/dashboard/console")
            .await
            .expect("child inserted");
        assert_eq!(
            child.parent_id,
            Some(seed_row.id),
            "child rides the matched parent"
        );

        // Second sync: existing rows hit + children present — zero inserts.
        svc.sync_menus(me, request).await.unwrap();
        assert_eq!(total(db).await, 2, "second sync inserts nothing");
    }

    /// Stored duplicate convergence: same-path rows left by historical syncs
    #[tokio::test]
    async fn merge_converges_preexisting_duplicates() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let seed_row = plant(db, "dashboard", "/dashboard", None).await;
        let dup = plant(db, "Dashboard", "/dashboard", None).await;
        let orphan_child = plant(db, "console", "console", Some(dup.id)).await;
        crate::admin::data::sys_permission_menus::ActiveModel {
            menu_id: Set(Some(dup.id)),
            permission_id: Set(Some(9)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        svc.sync_menus(
            me,
            SyncMenusRequest {
                items: vec![menu("Dashboard", "/dashboard", true, vec![])],
                mode: Some(
                    crate::proto::permission::service::v1::sync_menus_request::Mode::Merge as i32,
                ),
            },
        )
        .await
        .unwrap();

        assert_eq!(
            total(db).await,
            2,
            "dup row removed, child repointed survives"
        );
        assert!(row_by_path(db, "/dashboard").await.unwrap().id == seed_row.id);
        let child = menus::Entity::find_by_id(orphan_child.id)
            .one(db)
            .await
            .unwrap()
            .expect("child survives");
        assert_eq!(
            child.parent_id,
            Some(seed_row.id),
            "child repointed to the kept row"
        );
        let bindings = crate::admin::data::sys_permission_menus::Entity::find()
            .filter(crate::admin::data::sys_permission_menus::Column::MenuId.eq(dup.id))
            .all(db)
            .await
            .unwrap();
        assert!(
            bindings.is_empty(),
            "dup-row bindings dropped (rebuilt by permission sync)"
        );
    }

    /// REPLACE full rebuild: menus and bindings clear, the pushed tree re-inserts, parent chains resolve by key.
    #[tokio::test]
    async fn replace_rebuilds_the_tree() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let old = plant(db, "legacy", "/legacy", None).await;
        crate::admin::data::sys_permission_menus::ActiveModel {
            menu_id: Set(Some(old.id)),
            permission_id: Set(Some(3)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        svc.sync_menus(
            me,
            SyncMenusRequest {
                items: vec![menu(
                    "Dashboard",
                    "/dashboard",
                    true,
                    vec![menu("Console", "/dashboard/console", false, vec![])],
                )],
                mode: Some(
                    crate::proto::permission::service::v1::sync_menus_request::Mode::Replace as i32,
                ),
            },
        )
        .await
        .unwrap();

        assert_eq!(
            total(db).await,
            2,
            "legacy rows and bindings wiped, tree rebuilt"
        );
        let root = row_by_path(db, "/dashboard").await.expect("root rebuilt");
        let child = row_by_path(db, "/dashboard/console")
            .await
            .expect("child rebuilt");
        assert_eq!(child.parent_id, Some(root.id));
        assert!(
            crate::admin::data::sys_permission_menus::Entity::find()
                .filter(crate::admin::data::sys_permission_menus::Column::MenuId.eq(old.id))
                .all(db)
                .await
                .unwrap()
                .is_empty(),
            "stale bindings do not survive a rebuild"
        );
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only name selected, a payload carrying path must not move — an open
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "dashboard", "/dashboard", None).await;

        svc.update(
            me,
            update_req(
                row.id,
                Menu {
                    name: Some("工作台".into()),
                    path: Some("/evil".into()),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name, "工作台", "masked field lands");
        assert_eq!(
            fresh.path.as_deref(),
            Some("/dashboard"),
            "unmasked path is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        let row = plant(db, "dashboard", "/dashboard", None).await;
        menus::ActiveModel {
            id: Set(row.id),
            alias: Set(Some("/dash".into())),
            ..Default::default()
        }
        .update(db)
        .await
        .unwrap();

        // No mask: None leaves the column alone.
        svc.update(
            ctx_admin(0, 1, true),
            UpdateMenuRequest {
                id: row.id,
                data: Some(Menu {
                    name: Some("dashboard".into()),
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
            fresh.alias.as_deref(),
            Some("/dash"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(me, update_req(row.id, Menu::default(), &["alias"]))
            .await
            .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.alias.is_none(),
            "masked None explicitly clears the column"
        );
    }

    /// A custom business-module code round-trips through the menu RPC face
    /// (issue #29): module_code passes through verbatim, the legacy enum
    /// column stays empty, built-in codes dual-write, and legacy rows fall
    /// back to the enum column on read.
    #[tokio::test]
    async fn module_code_custom_round_trips_through_rpc() {
        let state = test_state().await;
        let svc = MenuService {
            state: state.clone(),
        };
        let db = &state.db;

        svc.create(
            ctx_admin(0, 1, true),
            CreateMenuRequest {
                data: Some(Menu {
                    name: Some("erpOrders".into()),
                    path: Some("/erp/orders".into()),
                    r#type: Some(mapping::menu_type_of("MENU").unwrap()),
                    module_code: Some("ERP".into()),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();

        let row = row_by_path(db, "/erp/orders").await.unwrap();
        assert_eq!(row.module_code.as_deref(), Some("ERP"));
        assert!(
            row.module.is_none(),
            "custom code leaves the legacy enum column empty"
        );

        let got = svc
            .get(
                ctx_admin(0, 1, true),
                GetMenuRequest {
                    query_by: Some(
                        crate::proto::permission::service::v1::get_menu_request::QueryBy::Id(
                            row.id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(got.module_code.as_deref(), Some("ERP"));
        assert_eq!(
            got.module, None,
            "a custom code is not collapsed to an enum value"
        );

        // A built-in code dual-writes the legacy enum column.
        svc.update(
            ctx_admin(0, 1, true),
            update_req(
                row.id,
                Menu {
                    module_code: Some("OPM".into()),
                    ..Default::default()
                },
                &["module_code"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.module_code.as_deref(), Some("OPM"));
        assert_eq!(fresh.module.as_deref(), Some("OPM"));

        // A legacy row (enum column only) reads back through module_code.
        let legacy = menus::ActiveModel {
            name: Set("legacy".into()),
            path: Set(Some("/legacy".into())),
            module: Set(Some("DICT".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        let legacy_proto = svc
            .get(
                ctx_admin(0, 1, true),
                GetMenuRequest {
                    query_by: Some(
                        crate::proto::permission::service::v1::get_menu_request::QueryBy::Id(
                            legacy.id,
                        ),
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(legacy_proto.module_code.as_deref(), Some("DICT"));
        assert_eq!(legacy_proto.module, mapping::menu_module_of("DICT"));
    }
}
