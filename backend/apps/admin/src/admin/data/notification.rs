//! Notification entity tables: channels, routing rules, the delivery ledger.

pub mod sys_notification_channels {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_notification_channels")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        #[sea_orm(comment = "enum(EMAIL,WEBHOOK) default EMAIL.")]
        #[sea_orm(column_name = "type")]
        pub type_column: Option<String>,
        pub smtp_host: Option<String>,
        pub smtp_port: Option<u32>,
        pub smtp_username: Option<String>,
        pub smtp_password: Option<String>,
        pub smtp_from: Option<String>,
        #[sea_orm(comment = "enum(NONE,START_TLS,SSL) default START_TLS.")]
        pub smtp_tls: Option<String>,
        pub webhook_url: Option<String>,
        pub webhook_secret: Option<String>,
        #[sea_orm(comment = "enum(CUSTOM,NONE,DINGTALK,FEISHU,WECOM).")]
        pub webhook_sign_style: Option<String>,
        pub webhook_payload_template: Option<String>,
        #[sea_orm(comment = "The EXT_* extended channels' full settings package (settings JSON).")]
        pub settings: Option<String>,
        #[sea_orm(comment = "SMS provider: enum(ALIYUN,TENCENT).")]
        pub sms_provider: Option<String>,
        pub sms_access_key_id: Option<String>,
        #[sea_orm(
            comment = "Sensitive: the echo carries only the has boolean (same rule as smtp_password/webhook_secret)."
        )]
        pub sms_access_secret: Option<String>,
        pub sms_sign_name: Option<String>,
        pub sms_template_code: Option<String>,
        pub sms_app_id: Option<String>,
        pub sms_region: Option<String>,
        pub smtp_from_name: Option<String>,
        pub remark: Option<String>,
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
pub mod sys_notification_rules {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_notification_rules")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(
            comment = "enum(PASSWORD_RESET_CODE,CONTACT_BIND_CODE,CHANNEL_TEST_EMAIL,INTERNAL_MESSAGE) unique."
        )]
        pub event_type: Option<String>,
        #[sea_orm(comment = "enum(EMAIL,SMS,WEBHOOK,INTERNAL).")]
        pub channel: Option<String>,
        #[sea_orm(default_value = false)]
        pub is_async: Option<bool>,
        #[sea_orm(default_value = true)]
        pub is_enabled: Option<bool>,
        pub remark: Option<String>,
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
pub mod sys_notification_deliveries {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_notification_deliveries")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(
            comment = "enum(PASSWORD_RESET_CODE,CONTACT_BIND_CODE,CHANNEL_TEST_EMAIL,INTERNAL_MESSAGE)."
        )]
        pub event_type: Option<String>,
        #[sea_orm(comment = "enum(EMAIL,SMS,WEBHOOK,INTERNAL).")]
        pub channel: Option<String>,
        pub channel_id: Option<i64>,
        pub recipient_user_id: Option<i64>,
        pub related_id: Option<i64>,
        pub target: Option<String>,
        #[sea_orm(comment = "enum(SENDING,SENT,FAILED,SKIPPED) default SENDING.")]
        pub status: Option<String>,
        pub last_error: Option<String>,
        pub request_id: Option<String>,
        #[sea_orm(default_value = 0)]
        pub attempts: Option<u32>,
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
pub mod sys_notification_preferences {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "notification_preferences")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(
            comment = "The owning user — one row per user (unique). Deliberately tenant-free: preferences follow the person, not the tenant (broadcast reads cross tenants under the system context)."
        )]
        #[sea_orm(unique)]
        pub user_id: i64,
        #[sea_orm(default_value = false)]
        pub quiet_enabled: Option<bool>,
        #[sea_orm(
            comment = "Minutes from local midnight; defaults 22:00 → 08:00 (crossing midnight is legal: start > end)."
        )]
        #[sea_orm(default_value = 1320)]
        pub quiet_start_minute: Option<i32>,
        #[sea_orm(default_value = 480)]
        pub quiet_end_minute: Option<i32>,
        #[sea_orm(
            comment = "Unsubscribed internal-message category ids (JSON array); only constrains all-hands broadcasts, never direct sends."
        )]
        pub muted_category_ids: Option<Json>,
        pub created_by: Option<i64>,
        pub updated_by: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}
pub mod sys_notification_templates {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "notification_templates")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: Option<String>,
        #[sea_orm(comment = "Global-unique reference anchor (senders cite template_code).")]
        pub code: Option<String>,
        #[sea_orm(
            comment = "`{{var}}` placeholder templates; unknown placeholders fail at render time, never silently."
        )]
        pub title_template: Option<String>,
        pub content_template: Option<String>,
        #[sea_orm(default_value = true)]
        pub is_enabled: Option<bool>,
        pub remark: Option<String>,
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
