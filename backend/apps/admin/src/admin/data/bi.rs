//! BI entity tables: designer-produced dashboards / screens / templates
//! and their revision snapshots.

pub mod bi_dashboards {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "bi_dashboards")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub name: String,
        #[sea_orm(comment = "Code, unique per tenant; business callers address dashboards by it.")]
        pub code: String,
        #[sea_orm(comment = "enum(DASHBOARD,SCREEN,TEMPLATE).")]
        pub kind: Option<String>,
        pub remark: Option<String>,
        #[sea_orm(
            comment = "Dashboard JSON (the designer schema verbatim; pass-through only, same doctrine as print templates)."
        )]
        pub payload: Option<String>,
        #[sea_orm(
            comment = "Chart-count denormalized column (from payload.charts; listed directly without parsing)."
        )]
        #[sea_orm(default_value = 0)]
        pub chart_count: Option<u32>,
        #[sea_orm(comment = "Theme-preset denormalized column (from payload.theme.key).")]
        pub theme_key: Option<String>,
        #[sea_orm(comment = "Thumbnail URL (a designer-exported PNG upload; list-page preview).")]
        pub thumbnail: Option<String>,
        #[sea_orm(default_value = false)]
        pub is_built_in: Option<bool>,
        #[sea_orm(comment = "Whether shared within the tenant (false = creator-only visibility).")]
        #[sea_orm(default_value = false)]
        pub is_public: Option<bool>,
        #[sea_orm(
            comment = "Optimistic-lock version: updates echo the version they read, conflicts reject; +1 on a successful save."
        )]
        #[sea_orm(default_value = 1)]
        pub version: Option<u32>,
        #[sea_orm(default_value = true)]
        pub is_enabled: Option<bool>,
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

pub mod bi_dashboard_revisions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_bi_dashboard_revisions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        #[sea_orm(comment = "Owning dashboard id.")]
        pub dashboard_id: Option<i64>,
        #[sea_orm(
            comment = "The dashboard version this snapshot corresponds to (the pre-save old version)."
        )]
        #[sea_orm(default_value = 0)]
        pub version: Option<u32>,
        #[sea_orm(comment = "The pre-save name snapshot (written back together on restore).")]
        pub name: Option<String>,
        #[sea_orm(comment = "The pre-save dashboard JSON snapshot (pass-through only).")]
        pub payload: Option<String>,
        #[sea_orm(
            comment = "Snapshot source (SAVE = a regular save; RESTORE = the pre-restore keeper)."
        )]
        #[sea_orm(default_value = "SAVE")]
        pub source: Option<String>,
        pub created_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
