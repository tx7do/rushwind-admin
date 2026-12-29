//! Identity & access entities: users, credentials, MFA factors, org
//! units, positions, tenants, plans.

pub mod sys_users {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_users")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        #[sea_orm(
            comment = "Login name (unique per tenant; the platform seed account is `admin`)."
        )]
        pub username: String,
        pub nickname: Option<String>,
        pub realname: Option<String>,
        pub email: Option<String>,
        #[sea_orm(default_value = "")]
        #[sea_orm(comment = "Mobile number.")]
        pub mobile: Option<String>,
        #[sea_orm(default_value = "")]
        #[sea_orm(comment = "Landline number.")]
        pub telephone: Option<String>,
        pub avatar: Option<String>,
        #[sea_orm(default_value = "")]
        pub address: Option<String>,
        #[sea_orm(default_value = "")]
        pub region: Option<String>,
        #[sea_orm(comment = "Preferred language (zh-CN/en-US; empty = follow the request's")]
        pub locale: Option<String>,
        pub description: Option<String>,
        #[sea_orm(comment = "enum(SECRET,MALE,FEMALE) default SECRET.")]
        pub gender: Option<String>,
        pub last_login_at: Option<DateTimeWithTimeZone>,
        pub last_login_ip: Option<String>,
        pub locked_until: Option<DateTimeWithTimeZone>,
        #[sea_orm(comment = "enum(NORMAL,DISABLED,PENDING,LOCKED,EXPIRED,CLOSED) default NORMAL.")]
        pub status: Option<String>,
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
pub mod sys_user_credentials {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_user_credentials")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub user_id: Option<i64>,
        #[sea_orm(comment = "enum(USERNAME,USERID,EMAIL,PHONE,… ) default USERNAME.")]
        pub identity_type: Option<String>,
        pub identifier: String,
        #[sea_orm(comment = "enum(PASSWORD_HASH,API_KEY,…) default PASSWORD_HASH.")]
        pub credential_type: Option<String>,
        pub credential: String,
        #[sea_orm(default_value = false)]
        pub is_primary: Option<bool>,
        #[sea_orm(comment = "enum(DISABLED,ENABLED,…) default ENABLED.")]
        pub status: Option<String>,
        #[sea_orm(comment = "jsonb: {\"password_history\": [\"<bcrypt>\", …]}.")]
        pub extra_info: Option<Json>,
        pub provider: Option<String>,
        pub provider_account_id: Option<String>,
        pub activate_token_hash: Option<String>,
        pub activate_token_expires_at: Option<DateTimeWithTimeZone>,
        pub activate_token_used_at: Option<DateTimeWithTimeZone>,
        pub reset_token_hash: Option<String>,
        pub reset_token_expires_at: Option<DateTimeWithTimeZone>,
        pub reset_token_used_at: Option<DateTimeWithTimeZone>,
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
pub mod sys_user_mfa_factors {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_user_mfa_factors")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub user_id: Option<i64>,
        #[sea_orm(comment = "enum(TOTP,SMS,EMAIL,WEBAUTHN) default TOTP.")]
        pub method: Option<String>,
        #[sea_orm(comment = "AES-GCM ciphertext (`enc:` prefix) or plaintext.")]
        pub secret_hash: String,
        pub display_name: Option<String>,
        #[sea_orm(comment = "enum(DISABLED,ENABLED) default ENABLED.")]
        pub status: Option<String>,
        pub last_used_at: Option<DateTimeWithTimeZone>,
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
pub mod sys_user_roles {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_user_roles")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub user_id: Option<i64>,
        pub role_id: Option<i64>,
        pub start_at: Option<DateTimeWithTimeZone>,
        pub end_at: Option<DateTimeWithTimeZone>,
        pub assigned_at: Option<DateTimeWithTimeZone>,
        pub assigned_by: Option<i64>,
        #[sea_orm(default_value = false)]
        pub is_primary: Option<bool>,
        #[sea_orm(comment = "enum(PENDING,ACTIVE,DISABLED,EXPIRED) default ACTIVE.")]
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
pub mod sys_user_org_units {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_user_org_units")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub user_id: Option<i64>,
        pub org_unit_id: Option<i64>,
        #[sea_orm(
            comment = "Denormalized position column (the position context brought in with the org; nullable)."
        )]
        pub position_id: Option<i64>,
        pub start_at: Option<DateTimeWithTimeZone>,
        pub end_at: Option<DateTimeWithTimeZone>,
        pub assigned_at: Option<DateTimeWithTimeZone>,
        pub assigned_by: Option<i64>,
        #[sea_orm(default_value = false)]
        pub is_primary: Option<bool>,
        #[sea_orm(comment = "enum(ACTIVE,PENDING,INACTIVE,SUSPENDED,EXPIRED) default ACTIVE.")]
        pub status: Option<String>,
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
pub mod sys_user_positions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_user_positions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub user_id: Option<i64>,
        pub position_id: Option<i64>,
        pub is_primary: Option<bool>,
        pub start_at: Option<DateTimeWithTimeZone>,
        pub end_at: Option<DateTimeWithTimeZone>,
        pub assigned_at: Option<DateTimeWithTimeZone>,
        pub assigned_by: Option<i64>,
        #[sea_orm(comment = "enum(PROBATION,ACTIVE,LEAVE,TERMINATED,EXPIRED) default ACTIVE.")]
        pub status: Option<String>,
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
pub mod sys_org_units {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_org_units")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub parent_id: Option<i64>,
        pub name: String,
        pub code: Option<String>,
        pub leader_id: Option<i64>,
        #[sea_orm(comment = "enum(COMPANY,DIVISION,DEPARTMENT,TEAM,…) default DEPARTMENT.")]
        #[sea_orm(column_name = "type")]
        pub type_column: Option<String>,
        #[sea_orm(comment = "jsonb []string.")]
        pub business_scopes: Option<Json>,
        pub external_id: Option<String>,
        #[sea_orm(default_value = false)]
        pub is_legal_entity: Option<bool>,
        pub registration_number: Option<String>,
        pub tax_id: Option<String>,
        pub legal_entity_org_id: Option<i64>,
        pub address: Option<String>,
        pub phone: Option<String>,
        pub email: Option<String>,
        pub timezone: Option<String>,
        pub country: Option<String>,
        pub latitude: Option<f64>,
        pub longitude: Option<f64>,
        pub start_at: Option<DateTimeWithTimeZone>,
        pub end_at: Option<DateTimeWithTimeZone>,
        pub contact_user_id: Option<i64>,
        #[sea_orm(comment = "jsonb []string.")]
        pub permission_tags: Option<Json>,
        pub path: Option<String>,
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
pub mod sys_positions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_positions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub name: String,
        pub code: Option<String>,
        pub org_unit_id: Option<i64>,
        pub reports_to_position_id: Option<i64>,
        pub description: Option<String>,
        pub job_family: Option<String>,
        pub job_grade: Option<String>,
        pub level: Option<i32>,
        #[sea_orm(default_value = 0)]
        pub headcount: Option<u32>,
        #[sea_orm(default_value = false)]
        pub is_key_position: Option<bool>,
        #[sea_orm(comment = "enum(REGULAR,MANAGER,LEAD,INTERN,CONTRACT,OTHER) default REGULAR.")]
        #[sea_orm(column_name = "type")]
        pub type_column: Option<String>,
        pub start_at: Option<DateTimeWithTimeZone>,
        pub end_at: Option<DateTimeWithTimeZone>,
        pub remark: Option<String>,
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
pub mod sys_tenants {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_tenants")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub code: String,
        pub logo_url: Option<String>,
        pub domain: Option<String>,
        pub industry: Option<String>,
        pub admin_user_id: Option<i64>,
        #[sea_orm(comment = "enum(ON,OFF,EXPIRED,FREEZE) default ON.")]
        pub status: Option<String>,
        #[sea_orm(comment = "enum(TRIAL,PAID,INTERNAL,PARTNER,CUSTOM) default PAID.")]
        #[sea_orm(column_name = "type")]
        pub type_column: Option<String>,
        #[sea_orm(comment = "enum(PENDING,APPROVED,REJECTED) default PENDING.")]
        pub audit_status: Option<String>,
        pub subscription_at: Option<DateTimeWithTimeZone>,
        pub unsubscribe_at: Option<DateTimeWithTimeZone>,
        pub subscription_plan: Option<String>,
        pub expired_at: Option<DateTimeWithTimeZone>,
        pub plan_id: Option<i64>,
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
pub mod sys_plans {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_plans")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        #[sea_orm(comment = "enum(FREE,STANDARD,ENTERPRISE) default FREE.")]
        pub version: Option<String>,
        #[sea_orm(comment = "enum(READONLY,BLOCK_LOGIN,FREEZE) default READONLY.")]
        pub expiry_policy: Option<String>,
        pub data_retention_days: Option<u32>,
        pub description: Option<String>,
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
pub mod sys_plan_modules {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_plan_modules")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub plan_id: i64,
        #[sea_orm(
            comment = "enum(DASHBOARD,OPM,SYSTEM,DICT,TENANT,PERMISSION,LOG,INTERNAL_MESSAGE,FILE,TASK)."
        )]
        pub module: Option<String>,
        pub module_code: Option<String>,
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
pub mod sys_business_modules {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_business_modules")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(comment = "模块编码（内置模块枚举名或自定义业务模块 code）")]
        pub code: Option<String>,
        #[sea_orm(comment = "模块展示名")]
        pub name: Option<String>,
        #[sea_orm(comment = "enum(OFF,ON) default ON.")]
        pub status: Option<String>,
        #[sea_orm(default_value = 0)]
        pub sort_order: Option<u32>,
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
pub mod sys_plan_quotas {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_plan_quotas")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub plan_id: i64,
        #[sea_orm(comment = "enum(USER_LIMIT,STORAGE,API_CALL).")]
        pub quota_type: Option<String>,
        pub quota_value: Option<i64>,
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
