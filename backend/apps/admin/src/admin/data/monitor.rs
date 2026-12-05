//! Monitor-alert entity table: threshold rules with evaluator state.

pub mod sys_monitor_alert_rules {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "monitor_alert_rules")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        #[sea_orm(
            comment = "enum(GO_GOROUTINES,GO_MEM_ALLOC_MB,DB_OPEN_CONNECTIONS,DB_PING_FAIL,REDIS_DB_SIZE)."
        )]
        pub metric: Option<String>,
        #[sea_orm(comment = "enum(GE,LE); DB_PING_FAIL ignores op/threshold (a boolean metric).")]
        pub op: Option<String>,
        pub threshold: Option<f64>,
        #[sea_orm(comment = "Repeat-alert cooldown (minutes), default 30.")]
        #[sea_orm(default_value = 30)]
        pub cooldown_minutes: Option<u32>,
        #[sea_orm(
            comment = "enum(EMAIL,SMS,WEBHOOK,INTERNAL) — explicit point-to-point, bypassing the route table."
        )]
        pub channel: Option<String>,
        #[sea_orm(comment = "EMAIL recipient / WEBHOOK callback URL / SMS phone number.")]
        pub target: String,
        #[sea_orm(default_value = true)]
        pub is_enabled: Option<bool>,
        pub remark: Option<String>,
        #[sea_orm(comment = "—— evaluator-written state below (the read-only face) ——")]
        #[sea_orm(default_value = false)]
        pub last_firing: Option<bool>,
        pub last_value: Option<f64>,
        pub last_alerted_at: Option<DateTimeWithTimeZone>,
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
