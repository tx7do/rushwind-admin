//! RBAC entities: roles, role bindings, permissions, groups, menus, apis,
//! role metadata.

pub mod sys_roles {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_roles")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub name: String,
        pub code: String,
        #[sea_orm(
            comment = "Parent role (permission inheritance: the child's permission set must"
        )]
        pub parent_id: Option<i64>,
        #[sea_orm(
            comment = "Default landing route: the login landing page for this role's users;"
        )]
        pub home_path: Option<String>,
        #[sea_orm(default_value = false)]
        pub is_protected: Option<bool>,
        #[sea_orm(comment = "enum(SYSTEM,TEMPLATE,TENANT) default TENANT.")]
        #[sea_orm(column_name = "type")]
        pub type_column: Option<String>,
        #[sea_orm(comment = "enum(ALL,SELF,UNIT_ONLY,UNIT_AND_CHILD,SELECTED_UNITS) default ALL.")]
        pub data_scope: Option<String>,
        pub remark: Option<String>,
        pub description: Option<String>,
        #[sea_orm(comment = "enum(OFF,ON) default ON.")]
        pub status: Option<String>,
        #[sea_orm(default_value = 0)]
        pub sort_order: Option<u32>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_role_permissions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_role_permissions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub role_id: Option<i64>,
        pub permission_id: Option<i64>,
        #[sea_orm(comment = "enum(ALLOW,DENY) default ALLOW.")]
        pub effect: Option<String>,
        #[sea_orm(default_value = 0)]
        pub priority: Option<i32>,
        #[sea_orm(comment = "enum(OFF,ON) default ON.")]
        pub status: Option<String>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_role_metadata {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_role_metadata")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub role_id: Option<i64>,
        #[sea_orm(default_value = false)]
        pub is_template: Option<bool>,
        pub template_for: Option<String>,
        #[sea_orm(default_value = 1)]
        pub template_version: Option<i32>,
        pub last_synced_version: Option<i32>,
        pub last_synced_at: Option<DateTimeWithTimeZone>,
        #[sea_orm(comment = "enum(AUTO,MANUAL,BLOCKED) default AUTO.")]
        pub sync_policy: Option<String>,
        #[sea_orm(comment = "enum(PLATFORM,TENANT) default TENANT.")]
        pub scope: Option<String>,
        #[sea_orm(comment = "jsonb RoleOverride.")]
        pub custom_overrides: Option<Json>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_permissions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_permissions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub code: String,
        pub group_id: Option<i64>,
        pub description: Option<String>,
        #[sea_orm(
            comment = "Ownership marker: SYSTEM (seeded sys:*), DERIVED (permission sync), MODULE:<name>, MANUAL."
        )]
        pub origin: Option<String>,
        #[sea_orm(comment = "enum(OFF,ON) default ON.")]
        pub status: Option<String>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_permission_groups {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_permission_groups")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub parent_id: Option<i64>,
        pub name: String,
        #[sea_orm(
            comment = "Natural key (the sync MERGE alignment anchor): derived groups = menu full-path segments (\"system\", \"dashboard\", …), seeded groups ="
        )]
        pub code: Option<String>,
        pub module: Option<String>,
        pub path: Option<String>,
        pub description: Option<String>,
        #[sea_orm(comment = "enum(OFF,ON) default ON.")]
        pub status: Option<String>,
        #[sea_orm(default_value = 0)]
        pub sort_order: Option<u32>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_permission_apis {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_permission_apis")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub permission_id: Option<i64>,
        #[sea_orm(comment = "The legacy api_id binding (an id renumber was a drift); after the")]
        pub api_id: Option<i64>,
        #[sea_orm(
            comment = "The bound endpoint-identity snapshot — the same adjudication key the"
        )]
        pub endpoint_path: Option<String>,
        pub endpoint_method: Option<String>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_permission_menus {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_permission_menus")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub permission_id: Option<i64>,
        pub menu_id: Option<i64>,
        #[sea_orm(comment = "The menu full-path snapshot — binding key and identity share one")]
        pub full_path: Option<String>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_menus {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_menus")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub parent_id: Option<i64>,
        #[sea_orm(comment = "enum(CATALOG,MENU,BUTTON,EMBEDDED,LINK) default MENU.")]
        #[sea_orm(column_name = "type")]
        pub type_column: Option<String>,
        #[sea_orm(default_value = "")]
        pub path: Option<String>,
        pub redirect: Option<String>,
        pub alias: Option<String>,
        pub name: String,
        #[sea_orm(default_value = "")]
        pub component: Option<String>,
        #[sea_orm(comment = "jsonb MenuMeta.")]
        pub meta: Option<Json>,
        #[sea_orm(
            comment = "enum(DASHBOARD,OPM,SYSTEM,DICT,TENANT,PERMISSION,LOG,INTERNAL_MESSAGE,FILE,TASK)."
        )]
        pub module: Option<String>,
        pub module_code: Option<String>,
        pub remark: Option<String>,
        #[sea_orm(comment = "enum(OFF,ON) default ON.")]
        pub status: Option<String>,
        #[sea_orm(comment = "Ownership marker: ADMIN (menu manifest), MODULE:<name>, MANUAL.")]
        pub origin: Option<String>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_apis {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_apis")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub description: Option<String>,
        #[sea_orm(
            comment = "enum(DASHBOARD,OPM,SYSTEM,DICT,TENANT,PERMISSION,LOG,INTERNAL_MESSAGE,FILE,TASK)."
        )]
        pub module: Option<String>,
        pub module_description: Option<String>,
        pub business_module: Option<String>,
        pub business_module_code: Option<String>,
        pub operation: Option<String>,
        pub path: Option<String>,
        pub method: Option<String>,
        #[sea_orm(comment = "enum(ADMIN,APP) default ADMIN.")]
        pub scope: Option<String>,
        #[sea_orm(comment = "enum(OFF,ON) default ON.")]
        pub status: Option<String>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_role_org_units {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_role_org_units")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub role_id: Option<i64>,
        pub org_unit_id: Option<i64>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_role_field_permissions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_role_field_permissions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub role_id: Option<i64>,
        pub resource: Option<String>,
        pub field_name: Option<String>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub deleted_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
