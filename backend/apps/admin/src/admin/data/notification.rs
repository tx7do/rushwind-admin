//! Notification entity tables: channels, routing rules, the delivery ledger.

pub mod sys_notification_channels {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_notification_channels")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        /// Owning tenant (0 = platform-global). Deliberately a plain
        /// column, no viewer-driven policy: the async dispatch context
        /// carries no viewer (a fail-closed auto policy would blank the
        /// channel resolution), transactional mail reads the platform
        /// SMTP pool across tenants, and the sender reads rows by id —
        /// tenant isolation lives in the service layer's manual
        /// predicates (the reference's schema-header doctrine).
        #[sea_orm(
            comment = "Owning tenant (0 = platform-global); tenant rows are WEBHOOK/EXT self-service configs."
        )]
        pub tenant_id: Option<i64>,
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

    /// One row = **event → channel + channel parameters + audience**: the
    /// single configuration point the upstream subscription merge collapsed
    /// into (a subscription is just a rule's audience). Two roles by
    /// `tenant_id`: 0 = platform routing rule (built-in events, resolved by
    /// SendDirect), >0 = tenant subscription rule (business events, fanned
    /// out per rule). Several rules may share one event type (multi-channel
    /// fan-out); the old unique index on event_type is dropped.
    /// Webhook parameters and the SMS template id ride the rule ("what shape
    /// this delivery takes" is the rule's business); the channel row keeps
    /// only account-level basics.
    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_notification_rules")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(
            comment = "enum(PASSWORD_RESET_CODE,CONTACT_BIND_CODE,CHANNEL_TEST_EMAIL,INTERNAL_MESSAGE,MONITOR_ALERT,CHANNEL_TEST_SMS,PHONE_BIND_CODE,CHANNEL_TEST_EXT,PLAN_EXPIRING,QUOTA_EXCEEDED,APPROVAL_FINISHED)."
        )]
        pub event_type: Option<String>,
        #[sea_orm(comment = "enum(EMAIL,SMS,WEBHOOK,INTERNAL,EXT).")]
        pub channel: Option<String>,
        #[sea_orm(comment = "The owning tenant (0 = platform routing rule).")]
        pub tenant_id: Option<i64>,
        #[sea_orm(
            comment = "Credential channel row (SMS/EMAIL/EXT); WEBHOOK rules carry their own URL."
        )]
        pub channel_id: Option<i64>,
        #[sea_orm(comment = "Webhook callback URL (WEBHOOK rules only).")]
        pub webhook_url: Option<String>,
        #[sea_orm(comment = "Webhook signing secret, encrypted at rest (WEBHOOK rules only).")]
        pub webhook_secret: Option<String>,
        #[sea_orm(
            comment = "enum(CUSTOM,NONE,DINGTALK,FEISHU,WECOM) default CUSTOM."
        )]
        pub webhook_sign_style: Option<String>,
        #[sea_orm(comment = "Webhook payload template; empty uses the style's built-in default.")]
        pub webhook_payload_template: Option<String>,
        #[sea_orm(comment = "SMS template id (SMS rules only; overrides the channel row).")]
        pub sms_template_code: Option<String>,
        #[sea_orm(comment = "INTERNAL audience: recipient user ids; one ledger row per user.")]
        pub user_ids: Option<Json>,
        #[sea_orm(comment = "EMAIL audience: bare addresses; one ledger row per address.")]
        pub emails: Option<Json>,
        #[sea_orm(comment = "SMS audience: bare phone numbers; one ledger row per number.")]
        pub phones: Option<Json>,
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
            comment = "enum(PASSWORD_RESET_CODE,CONTACT_BIND_CODE,CHANNEL_TEST_EMAIL,INTERNAL_MESSAGE,MONITOR_ALERT,CHANNEL_TEST_SMS,PHONE_BIND_CODE,CHANNEL_TEST_EXT,PLAN_EXPIRING,QUOTA_EXCEEDED)."
        )]
        pub event_type: Option<String>,
        #[sea_orm(comment = "enum(EMAIL,SMS,WEBHOOK,INTERNAL,EXT).")]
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
        #[sea_orm(comment = "Delivery completion time (SENT rows only).")]
        pub sent_at: Option<DateTimeWithTimeZone>,
        #[sea_orm(
            comment = "The provider-side message/request id (Aliyun RequestId, Tencent SerialNo) for reconciliation."
        )]
        pub provider_id: Option<String>,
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
