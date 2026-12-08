//! Workflow entity tables: definitions, instances, tasks, tokens, audit
//! logs, delegations — plus the demo business ticket (`leave_requests`).
//!
//! The engine itself lives in the `rushwind-flow` crate; these tables are
//! the persistent face of its `Store` traits (one row per engine state
//! transition). `instance_id` is a plain column with a cascade FK declared
//! here rather than a SeaORM relation: the engine's store adapter reads and
//! writes by id and never needs traversal.

pub mod workflow_definitions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "workflow_definitions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        #[sea_orm(comment = "Flow code; a definition version chain is (tenant, code, version).")]
        pub code: Option<String>,
        #[sea_orm(comment = "Version; bumped per edit — an ENABLED definition is immutable.")]
        pub version: Option<i32>,
        #[sea_orm(comment = "Node config (JSON text, go-wind-flow windjson).")]
        pub node_config: Option<String>,
        #[sea_orm(comment = "Form schema (JSON text).")]
        pub form_schema: Option<String>,
        #[sea_orm(comment = "enum(DRAFT,ENABLED,DISABLED) default DRAFT.")]
        pub definition_status: Option<String>,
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

pub mod workflow_instances {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "workflow_instances")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub definition_id: Option<i64>,
        #[sea_orm(comment = "enum(PENDING,APPROVED,REJECTED,WITHDRAWN) default PENDING.")]
        pub instance_status: Option<String>,
        #[sea_orm(comment = "Apply form data (JSON text; carries the engine's flow:* vars).")]
        pub form_data: Option<String>,
        #[sea_orm(comment = "Business ticket type (terminal callback key).")]
        pub business_type: Option<String>,
        pub business_id: Option<i64>,
        #[sea_orm(comment = "Definition code as resolved by the engine at start.")]
        pub definition_key: Option<String>,
        #[sea_orm(comment = "Definition version pinned for the in-flight instance.")]
        pub definition_version: Option<i32>,
        pub parent_instance_id: Option<i64>,
        pub parent_token_id: Option<i64>,
        pub ended_at: Option<DateTimeWithTimeZone>,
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

pub mod workflow_tasks {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "workflow_tasks")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub instance_id: Option<i64>,
        pub node_id: Option<String>,
        pub assignee_user_id: Option<i64>,
        #[sea_orm(comment = "Last timeout reminder; non-null suppresses a repeat.")]
        pub reminded_at: Option<DateTimeWithTimeZone>,
        #[sea_orm(comment = "Timeout escalation stamp; non-null suppresses a repeat.")]
        pub escalated_at: Option<DateTimeWithTimeZone>,
        #[sea_orm(comment = "enum(PENDING,APPROVED,REJECTED,CANCELLED) default PENDING.")]
        pub task_status: Option<String>,
        pub token_id: Option<i64>,
        pub task_name: Option<String>,
        pub outcome: Option<String>,
        pub comment: Option<String>,
        pub due_at: Option<DateTimeWithTimeZone>,
        pub ended_at: Option<DateTimeWithTimeZone>,
        #[sea_orm(comment = "Candidate groups (JSON string array).")]
        pub candidate_groups: Option<Json>,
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

/// Engine-internal execution cursors: no tenant/operator columns, tenancy
/// rides the owning instance.
pub mod workflow_tokens {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "workflow_tokens")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub instance_id: Option<i64>,
        pub node_id: Option<String>,
        #[sea_orm(comment = "enum(RUNNING,WAITING,ENDED) default RUNNING.")]
        pub token_status: Option<String>,
        pub parent_id: Option<i64>,
        pub child_instance_id: Option<i64>,
        pub due_at: Option<DateTimeWithTimeZone>,
        #[sea_orm(comment = "Token-local variables (JSON text, isolates parallel branches).")]
        pub locals: Option<String>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod workflow_logs {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "workflow_logs")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub instance_id: Option<i64>,
        pub node_id: Option<String>,
        #[sea_orm(comment = "enum(SUBMIT,APPROVE,REJECT,FORWARD,WITHDRAW) default SUBMIT.")]
        pub log_action: Option<String>,
        pub comment: Option<String>,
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

pub mod workflow_delegations {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "workflow_delegations")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        #[sea_orm(comment = "Delegator (the original approver).")]
        pub delegator_user_id: Option<i64>,
        #[sea_orm(comment = "Delegate (who receives the pending task instead).")]
        pub delegate_user_id: Option<i64>,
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

pub mod sys_leave_requests {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_leave_requests")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        #[sea_orm(comment = "enum(PERSONAL,ANNUAL,SICK,COMPENSATORY).")]
        pub leave_type: Option<String>,
        pub start_date: DateTimeWithTimeZone,
        pub end_date: DateTimeWithTimeZone,
        #[sea_orm(default_value = 0.0)]
        pub days: f64,
        #[sea_orm(default_value = "")]
        pub reason: String,
        #[sea_orm(comment = "enum(PENDING,APPROVED,REJECTED,WITHDRAWN) default PENDING.")]
        pub status: Option<String>,
        #[sea_orm(comment = "Linked workflow instance; written back after SubmitApply.")]
        pub instance_id: Option<i64>,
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
