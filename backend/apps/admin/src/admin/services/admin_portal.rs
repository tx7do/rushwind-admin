//! AdminPortalService: the
//! post-login surface (navigation tree from the roles' menus, permission
//! codes, and the combined initial context).

use std::sync::Arc;

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::proto::admin::service::v1::{
    InitialContextResponse, ListPermissionCodeResponse, ListRouteResponse,
};
use crate::proto::gen::services::AdminPortalServiceHandlers;
use crate::proto::permission::service::v1::MenuRouteItem;
use pbjson_types::Empty;

use crate::admin::state::{internal_error, AppState};

use super::menu::menu_meta_from_json;
use super::user::{load_user, user_to_proto, UserBindings};

pub struct AdminPortalService {
    pub state: Arc<AppState>,
}

impl AdminPortalService {
    /// The role-permitted menu ids → menu rows (non-BUTTON, status ON).
    async fn permitted_menus(
        &self,
        uid: i64,
    ) -> Result<Vec<crate::admin::data::sys_menus::Model>, crate::admin::state::StatusError> {
        let role_ids: Vec<i64> = crate::admin::data::sys_user_roles::Entity::find()
            .filter(crate::admin::data::sys_user_roles::Column::UserId.eq(uid))
            .all(&self.state.db)
            .await
            .map_err(|e| internal_error(format!("db: {e}")))?
            .iter()
            .filter_map(|r| r.role_id)
            .collect();
        let mut menu_ids: Vec<i64> = Vec::new();
        if !role_ids.is_empty() {
            let perm_ids: Vec<i64> = crate::admin::data::sys_role_permissions::Entity::find()
                .filter(crate::admin::data::sys_role_permissions::Column::RoleId.is_in(role_ids))
                .all(&self.state.db)
                .await
                .map_err(|e| internal_error(format!("db: {e}")))?
                .iter()
                .filter_map(|r| r.permission_id)
                .collect();
            if !perm_ids.is_empty() {
                menu_ids = crate::admin::data::sys_permission_menus::Entity::find()
                    .filter(
                        crate::admin::data::sys_permission_menus::Column::PermissionId
                            .is_in(perm_ids),
                    )
                    .all(&self.state.db)
                    .await
                    .map_err(|e| internal_error(format!("db: {e}")))?
                    .iter()
                    .filter_map(|r| r.menu_id)
                    .collect();
            }
        }
        let mut query = crate::admin::data::sys_menus::Entity::find()
            .filter(crate::admin::data::sys_menus::Column::Status.eq("ON"));
        // Platform operators see everything; tenant scope narrows to the
        // permitted set (empty set for tenant users → empty routes).
        if menu_ids.is_empty() {
            return Ok(Vec::new());
        }
        // Ancestor closure (issue #30): a role granted only a child page
        // must still see its parent catalogs, or build_route_tree (attach
        // from the None root) drops the orphaned child from the navigation.
        // The closure rides the ON menu set's own parent chains.
        let all = query
            .all(&self.state.db)
            .await
            .map_err(|e| internal_error(format!("db: {e}")))?;
        let parents: std::collections::HashMap<i64, Option<i64>> =
            all.iter().map(|m| (m.id, m.parent_id)).collect();
        let permitted: std::collections::HashSet<i64> = menu_ids
            .into_iter()
            .filter(|id| parents.contains_key(id))
            .collect();
        let mut keep = permitted.clone();
        for id in &permitted {
            let mut cur = *id;
            while let Some(parent) = parents.get(&cur).and_then(|p| *p) {
                if parent == 0 || !keep.insert(parent) {
                    break;
                }
                cur = parent;
            }
        }
        let mut rows: Vec<crate::admin::data::sys_menus::Model> =
            all.into_iter().filter(|m| keep.contains(&m.id)).collect();
        rows.sort_by_key(|m| m.id);
        Ok(rows)
    }

    fn build_route_tree(rows: &[crate::admin::data::sys_menus::Model]) -> Vec<MenuRouteItem> {
        fn item(row: &crate::admin::data::sys_menus::Model) -> MenuRouteItem {
            let meta = row.meta.as_ref().and_then(menu_meta_from_json);
            MenuRouteItem {
                path: row.path.clone(),
                redirect: row.redirect.clone(),
                alias: row.alias.clone(),
                name: Some(row.name.clone()),
                component: row.component.clone(),
                meta,
                children: Vec::new(),
            }
        }
        fn attach(
            rows: &[crate::admin::data::sys_menus::Model],
            parent: Option<i64>,
        ) -> Vec<MenuRouteItem> {
            rows.iter()
                .filter(|r| r.parent_id == parent)
                .map(|r| {
                    let mut node = item(r);
                    node.children = attach(rows, Some(r.id));
                    node
                })
                .collect()
        }
        attach(rows, None)
    }

    async fn permission_codes(
        &self,
        uid: i64,
    ) -> Result<Vec<String>, crate::admin::state::StatusError> {
        let role_ids: Vec<i64> = crate::admin::data::sys_user_roles::Entity::find()
            .filter(crate::admin::data::sys_user_roles::Column::UserId.eq(uid))
            .all(&self.state.db)
            .await
            .map_err(|e| internal_error(format!("db: {e}")))?
            .iter()
            .filter_map(|r| r.role_id)
            .collect();
        if role_ids.is_empty() {
            return Ok(Vec::new());
        }
        let perm_ids: Vec<i64> = crate::admin::data::sys_role_permissions::Entity::find()
            .filter(crate::admin::data::sys_role_permissions::Column::RoleId.is_in(role_ids))
            .all(&self.state.db)
            .await
            .map_err(|e| internal_error(format!("db: {e}")))?
            .iter()
            .filter_map(|r| r.permission_id)
            .collect();
        if perm_ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(crate::admin::data::sys_permissions::Entity::find()
            .filter(crate::admin::data::sys_permissions::Column::Id.is_in(perm_ids))
            .all(&self.state.db)
            .await
            .map_err(|e| internal_error(format!("db: {e}")))?
            .into_iter()
            .map(|p| p.code)
            .collect())
    }
}

#[async_trait::async_trait]
impl AdminPortalServiceHandlers for AdminPortalService {
    async fn get_navigation(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<ListRouteResponse, crate::admin::state::StatusError> {
        let payload = crate::admin::state::operator_of(&ctx)?;
        let rows = self.permitted_menus(payload.user_id).await?;
        Ok(ListRouteResponse {
            items: Self::build_route_tree(&rows),
        })
    }

    async fn get_my_permission_code(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<ListPermissionCodeResponse, crate::admin::state::StatusError> {
        let payload = crate::admin::state::operator_of(&ctx)?;
        let codes = self.permission_codes(payload.user_id).await?;
        Ok(ListPermissionCodeResponse {
            codes,
            hidden_fields: payload.hidden_fields,
        })
    }

    async fn get_initial_context(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<InitialContextResponse, crate::admin::state::StatusError> {
        let payload = crate::admin::state::operator_of(&ctx)?;
        let (user, role_codes) = load_user(&self.state, payload.user_id).await?;
        let rows = self.permitted_menus(payload.user_id).await?;
        let codes = self.permission_codes(payload.user_id).await?;
        let _ = user_to_proto(user, UserBindings::roles_only(role_codes));
        Ok(InitialContextResponse {
            menus: Self::build_route_tree(&rows),
            permissions: codes,
            hidden_fields: payload.hidden_fields,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{ActiveModelTrait, Set};

    use crate::testsupport::{ctx, test_state};

    async fn plant_navigation() -> (Arc<AppState>, i64) {
        let state = test_state().await;
        let db = &state.db;
        // A catalog and its child page; the role binds ONLY the child.
        let catalog = crate::admin::data::sys_menus::ActiveModel {
            id: Set(1),
            parent_id: Set(None),
            type_column: Set(Some("CATALOG".into())),
            path: Set(Some("/cat".into())),
            name: Set("目录".into()),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        let child = crate::admin::data::sys_menus::ActiveModel {
            id: Set(2),
            parent_id: Set(Some(catalog.id)),
            type_column: Set(Some("MENU".into())),
            path: Set(Some("/cat/child".into())),
            name: Set("子页".into()),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        let perm = crate::admin::data::sys_permissions::ActiveModel {
            id: Set(10),
            name: Set("子页权限".into()),
            code: Set("cat:child:view".into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        crate::admin::data::sys_permission_menus::ActiveModel {
            permission_id: Set(Some(perm.id)),
            menu_id: Set(Some(child.id)),
            full_path: Set(Some("/cat/child".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        let role = crate::admin::data::sys_roles::ActiveModel {
            id: Set(20),
            name: Set("角色".into()),
            code: Set("tenant:nav".into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        crate::admin::data::sys_role_permissions::ActiveModel {
            role_id: Set(Some(role.id)),
            permission_id: Set(Some(perm.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        crate::admin::data::sys_user_roles::ActiveModel {
            user_id: Set(Some(51)),
            role_id: Set(Some(role.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        (state, 51)
    }

    /// Issue #30: a role granted only a child page still sees the parent
    /// catalog, and the child mounts under it in the route tree — the
    /// ancestor closure runs over the ON menu set's parent chains.
    #[tokio::test]
    async fn navigation_includes_ancestors_of_granted_children() {
        let (state, uid) = plant_navigation().await;
        let svc = AdminPortalService { state };
        let resp = svc
            .get_navigation(ctx(1, uid), pbjson_types::Empty {})
            .await
            .unwrap();
        assert_eq!(resp.items.len(), 1, "the catalog is the single root");
        let root = &resp.items[0];
        assert_eq!(root.name.as_deref(), Some("目录"));
        assert_eq!(
            root.children
                .iter()
                .map(|c| c.name.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("子页")],
            "the granted child mounts under its catalog"
        );
    }
}
