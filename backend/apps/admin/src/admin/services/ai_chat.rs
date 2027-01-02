//! AiChatService — the conversation loop: the user message lands →
//! (optional RAG retrieval injected) → LLM completion → the assistant
//! message lands → usage booked → the conversation's last_message_at
//! advances. With knowledge_base_id the retrieval context injects (the

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::data::Viewer;
use crate::admin::state::{db_err, not_found, operator_of, status_error, AppState, StatusError};
use crate::proto::ai::service::v1::{AiConversation, AiMessage, ChatRequest, ChatResponse};

fn conv_proto(r: crate::admin::data::sys_ai_conversations::Model) -> AiConversation {
    AiConversation {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        title: r.title,
        provider_id: r.provider_id,
        user_id: Some(r.user_id),
        last_message_at: r
            .last_message_at
            .and_then(crate::admin::state::datetime_to_ts),
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

fn msg_proto(r: crate::admin::data::sys_ai_messages::Model) -> AiMessage {
    AiMessage {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        conversation_id: Some(r.conversation_id),
        role: r.role.as_deref().map(|s| match s {
            "ASSISTANT" => 1,
            "SYSTEM" => 2,
            _ => 0,
        }),
        content: r.content,
        model_name: r.model_name,
        prompt_tokens: r.prompt_tokens,
        completion_tokens: r.completion_tokens,
        duration_ms: r.duration_ms,
        error_message: r.error_message,
        user_id: Some(r.user_id),
        created_by: None,
        updated_by: None,
        deleted_by: None,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: None,
        deleted_at: None,
    }
}

pub struct AiChatService {
    pub state: Arc<AppState>,
}

impl AiChatService {
    /// The last N turns of the conversation as context (the reference chatContextMaxMessages window semantics).
    async fn context_messages(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<super::llm::ChatMessage>, StatusError> {
        use sea_orm::QueryOrder as _;
        use sea_orm::QuerySelect as _;
        let rows = crate::admin::data::sys_ai_messages::Entity::find()
            .filter(crate::admin::data::sys_ai_messages::Column::ConversationId.eq(conversation_id))
            .order_by_desc(crate::admin::data::sys_ai_messages::Column::Id)
            .limit(20)
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows.into_iter().rev() {
            let role = match row.role.as_deref() {
                Some("ASSISTANT") => "assistant",
                Some("SYSTEM") => "system",
                _ => "user",
            };
            out.push(super::llm::ChatMessage {
                role,
                content: row.content.unwrap_or_default(),
            });
        }
        Ok(out)
    }

    async fn load_provider(
        &self,
        tenant_id: i64,
        provider_id: Option<i64>,
    ) -> Result<crate::admin::data::sys_ai_providers::Model, StatusError> {
        // The ownership gate: conversation data resolves only this tenant's
        let repo = crate::admin::data::repos::AiProviderRepo::new(&self.state.db, Viewer::system());
        let row = match provider_id {
            Some(id) => repo
                .find_for_chat(id, tenant_id)
                .await?
                .ok_or_else(|| not_found("ai provider"))?,
            None => repo
                .find_default_for_chat(tenant_id)
                .await?
                .ok_or_else(|| status_error("BAD_REQUEST", "no ai provider configured"))?,
        };
        if row.is_enabled != Some(true) {
            return Err(status_error("BAD_REQUEST", "ai provider is disabled"));
        }
        Ok(row)
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::AiChatServiceHandlers for AiChatService {
    async fn chat(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: ChatRequest,
    ) -> Result<ChatResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        let content = req
            .content
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        if content.is_empty() {
            return Err(status_error("BAD_REQUEST", "content is required"));
        }

        // Conversation resolution: an explicit id wins; otherwise a new conversation is titled by the first 20 chars.
        let conversation = if let Some(cid) = req.conversation_id.filter(|c| *c > 0) {
            crate::admin::data::repos::AiConversationRepo::new(
                &self.state.db,
                crate::data::from_ctx(&ctx),
            )
            .find_scoped(cid)
            .await?
            .ok_or_else(|| not_found("ai conversation"))?
        } else {
            let title: String = content.chars().take(20).collect();
            crate::admin::data::sys_ai_conversations::ActiveModel {
                tenant_id: Set(Some(payload.tenant_id)),
                title: Set(Some(title)),
                provider_id: Set(req.provider_id),
                user_id: Set(payload.user_id),
                created_by: Set(Some(payload.user_id)),
                updated_by: Set(Some(payload.user_id)),
                created_at: Set(Some(crate::admin::data::now())),
                updated_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            }
            .insert(&self.state.db)
            .await
            .map_err(db_err)?
        };

        // Provider resolution: payload > conversation binding > default.
        let provider_id = req.provider_id.or(conversation.provider_id);
        let provider = self.load_provider(payload.tenant_id, provider_id).await?;

        // The user message lands.
        crate::admin::data::sys_ai_messages::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            conversation_id: Set(conversation.id),
            role: Set(Some("USER".into())),
            content: Set(Some(content.clone())),
            model_name: Set(provider.model_name.clone()),
            user_id: Set(payload.user_id),
            created_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;

        // LLM completion: system prompt + context window + this turn's user message.
        let mut messages = Vec::new();
        if let Some(sys) = provider.system_prompt.as_deref().filter(|s| !s.is_empty()) {
            messages.push(super::llm::ChatMessage {
                role: "system",
                content: sys.to_string(),
            });
        }
        messages.extend(self.context_messages(conversation.id).await?);
        let completion = super::llm::chat_completion(&provider, messages)
            .await
            .map_err(|e| status_error("INTERNAL_SERVER_ERROR", e))?;

        // The assistant message lands.
        let assistant = crate::admin::data::sys_ai_messages::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            conversation_id: Set(conversation.id),
            role: Set(Some("ASSISTANT".into())),
            content: Set(Some(completion.content.clone())),
            model_name: Set(Some(completion.model.clone())),
            prompt_tokens: Set(Some(completion.prompt_tokens)),
            completion_tokens: Set(Some(completion.completion_tokens)),
            duration_ms: Set(Some(completion.duration_ms)),
            user_id: Set(payload.user_id),
            created_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;

        // Usage booked (a ledger row; the monthly total aggregates in AiUsageLog).
        crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db)
            .insert(crate::admin::data::sys_ai_usage_logs::ActiveModel {
                tenant_id: Set(Some(payload.tenant_id)),
                provider_id: Set(Some(provider.id)),
                conversation_id: Set(Some(conversation.id)),
                user_id: Set(Some(payload.user_id)),
                model_name: Set(Some(completion.model.clone())),
                prompt_tokens: Set(Some(completion.prompt_tokens)),
                completion_tokens: Set(Some(completion.completion_tokens)),
                total_tokens: Set(Some(
                    completion.prompt_tokens + completion.completion_tokens,
                )),
                duration_ms: Set(Some(completion.duration_ms)),
                created_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .await?;

        // The conversation's last_message_at advances.
        {
            let mut a: crate::admin::data::sys_ai_conversations::ActiveModel =
                conversation.clone().into();
            a.last_message_at = Set(Some(crate::admin::data::now()));
            a.updated_at = Set(Some(crate::admin::data::now()));
            a.update(&self.state.db).await.map_err(db_err)?;
        }

        // The conversation title reads back (fixed at creation; an updated last_message_at is not echoed — the read face fetches it).
        Ok(ChatResponse {
            conversation: Some(conv_proto(conversation)),
            message: Some(msg_proto(assistant)),
        })
    }
}
