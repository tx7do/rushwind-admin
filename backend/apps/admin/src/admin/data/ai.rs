//! AI entity tables: providers, agent apps/runs, conversations, messages,
//! knowledge bases, docs, chunks, usage logs.
//!
//! The pgvector embedding column does not ride the SeaORM model (matching
//! the upstream ent constraint): it is created by hand-written startup SQL
//! (CREATE EXTENSION vector + dimension-aware ALTER) and read/written via
//! raw SQL on the RAG lane only.

pub mod sys_ai_providers {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_providers")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub name: Option<String>,
        #[sea_orm(
            comment = "enum(OPENAI,AZURE_OPENAI,OLLAMA,OPENAI_COMPATIBLE,…) — the wire spelling the reference's ent enum carries."
        )]
        pub model_type: Option<String>,
        pub model_name: Option<String>,
        #[sea_orm(comment = "The cloud OpenAI-compatible API endpoint.")]
        pub base_url: Option<String>,
        pub organization: Option<String>,
        #[sea_orm(
            comment = "API key (stored AES-GCM-encrypted with the enc: prefix; the crypto key)."
        )]
        pub api_key: Option<String>,
        #[sea_orm(comment = "Redacted hint (e.g. sk-***abcd).")]
        pub api_key_hint: Option<String>,
        #[sea_orm(comment = "Local model (Ollama et al) host and port.")]
        pub local_host: Option<String>,
        pub local_port: Option<i32>,
        pub timeout_seconds: Option<i32>,
        #[sea_orm(comment = "The system prompt.")]
        pub system_prompt: Option<String>,
        #[sea_orm(default_value = false)]
        pub is_default: Option<bool>,
        pub remark: Option<String>,
        #[sea_orm(default_value = true)]
        pub is_enabled: Option<bool>,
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

pub mod sys_ai_agent_apps {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_agent_apps")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub name: String,
        pub description: Option<String>,
        #[sea_orm(
            comment = "Canvas graph (the node-orchestration JSON verbatim; pass-through only)."
        )]
        pub graph: Option<String>,
        #[sea_orm(default_value = true)]
        pub enabled: Option<bool>,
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

pub mod sys_ai_agent_runs {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_agent_runs")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub app_id: i64,
        #[sea_orm(comment = "enum(PENDING,RUNNING,SUCCESS,FAILED) (engine-written back).")]
        pub status: Option<String>,
        pub input: Option<String>,
        pub output: Option<String>,
        pub error: Option<String>,
        #[sea_orm(comment = "Node execution trace (JSON verbatim).")]
        pub trace: Option<String>,
        #[sea_orm(default_value = 0)]
        pub prompt_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub completion_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub total_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub duration_ms: Option<u32>,
        pub user_id: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sys_ai_conversations {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_conversations")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub title: Option<String>,
        pub provider_id: Option<i64>,
        pub user_id: i64,
        pub last_message_at: Option<DateTimeWithTimeZone>,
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

pub mod sys_ai_messages {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_messages")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub conversation_id: i64,
        #[sea_orm(comment = "enum(USER,ASSISTANT,SYSTEM).")]
        pub role: Option<String>,
        pub content: Option<String>,
        pub model_name: Option<String>,
        #[sea_orm(default_value = 0)]
        pub prompt_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub completion_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub duration_ms: Option<u32>,
        pub error_message: Option<String>,
        pub user_id: i64,
        pub created_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sys_ai_knowledge_bases {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_knowledge_bases")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub name: String,
        pub description: Option<String>,
        pub provider_id: Option<i64>,
        #[sea_orm(comment = "Embedding model name (called via the provider's /v1/embeddings).")]
        pub embedding_model: Option<String>,
        pub user_id: i64,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sys_ai_docs {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_docs")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub base_id: i64,
        pub name: String,
        #[sea_orm(default_value = 0)]
        pub chunk_count: Option<u32>,
        #[sea_orm(comment = "enum(PENDING,PROCESSING,READY,FAILED).")]
        pub status: Option<String>,
        pub error_message: Option<String>,
        pub user_id: Option<i64>,
        pub created_at: Option<DateTimeWithTimeZone>,
        pub updated_at: Option<DateTimeWithTimeZone>,
        pub deleted_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sys_ai_chunks {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_chunks")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub doc_id: Option<i64>,
        pub content: Option<String>,
        pub chunk_index: Option<u32>,
        #[sea_orm(comment = "The embedding vector column (pgvector vector(1536)) stays out of")]
        pub created_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sys_ai_usage_logs {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_usage_logs")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        pub provider_id: Option<i64>,
        pub conversation_id: Option<i64>,
        pub user_id: Option<i64>,
        pub model_name: Option<String>,
        #[sea_orm(default_value = 0)]
        pub prompt_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub completion_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub total_tokens: Option<u32>,
        #[sea_orm(default_value = 0)]
        pub duration_ms: Option<u32>,
        pub created_at: Option<DateTimeWithTimeZone>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sys_ai_agent_revisions {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "sys_ai_agent_revisions")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub tenant_id: Option<i64>,
        #[sea_orm(comment = "Owning application id.")]
        pub app_id: Option<i64>,
        #[sea_orm(comment = "The pre-update graph DSL snapshot.")]
        pub graph: Option<String>,
        #[sea_orm(
            comment = "Snapshot source (SAVE = a regular update; RESTORE = the pre-restore keeper)."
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
