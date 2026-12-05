//! Print entity table: designer print templates.

pub mod print_templates {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "print_templates")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub name: String,
        #[sea_orm(comment = "Code (the business-side reference anchor).")]
        pub code: String,
        #[sea_orm(comment = "Resource key (the template's storage-side location).")]
        pub resource_key: Option<String>,
        #[sea_orm(
            comment = "Template JSON (the designer schema verbatim; pass-through only, same doctrine as BI)."
        )]
        pub payload: Option<String>,
        #[sea_orm(default_value = false)]
        pub is_built_in: Option<bool>,
        #[sea_orm(
            comment = "Paper size name (A4/A5/Letter…; the renderer resolves it to mm width/height)."
        )]
        pub paper_size: Option<String>,
        #[sea_orm(comment = "enum(PORTRAIT,LANDSCAPE).")]
        pub orientation: Option<String>,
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
