//! AiContentService — content generation (scene prompts verbatim from the
//! reference) + menu semantic search (the sys_ai_search_index table:
//! rebuild = collect the menu tree → batch embedding → full table swap;
//! search = vectorize the query → pgvector cosine).
//!
//! The index table is not in the SeaORM models (same doctrine as the

use std::sync::Arc;

use sea_orm::{ConnectionTrait, EntityTrait, Statement};

use crate::admin::state::{operator_of, status_error, AppState, StatusError};
use crate::proto::ai::service::v1::{
    GenerateContentRequest, GenerateContentResponse, RebuildSearchIndexResponse,
    SemanticSearchItem, SemanticSearchRequest, SemanticSearchResponse,
};
use pbjson_types::Empty;

/// Scene → system prompt (verbatim from the reference aiContentScenePrompts; %s = the output language).
fn scene_prompt(scene: i32, lang: &str) -> String {
    match scene {
        1 => "你是企业后台的内容撰写助手。根据用户给出的主题，为后台管理系统的实体（角色/菜单/字典项/文件等）撰写一段简明的描述文字。要求：专业、简洁、准确，不超过 100 字。用%s输出，只输出正文。",
        2 => "你是企业后台的公告撰写助手。根据用户给出的主题，撰写一则面向全体员工的通知公告。要求：包含标题行、正文（背景/内容/要求），语气正式但不生硬，总长度不超过 300 字。用%s输出，只输出正文。",
        3 => "你是企业后台的客服回复助手。根据用户给出的问题或场景，撰写一段专业的回复文案。要求：语气友好、有条理、针对性强，不超过 200 字。用%s输出，只输出正文。",
        _ => "你是企业后台的智能写作助手。根据用户的指令生成内容。要求：直接输出结果，不要解释你的思考过程。用%s输出。",
    }
    .replace("%s", lang)
}

/// The documents collected for indexing (real menu ids + titles + routes).
struct MenuIndexDoc {
    menu_id: i64,
    title: String,
    route: String,
}

/// Collects indexable documents from menu rows: menus without id / path /
fn collect_menu_index_docs(rows: Vec<crate::admin::data::sys_menus::Model>) -> Vec<MenuIndexDoc> {
    rows.into_iter()
        .filter(|m| m.path.as_deref().map(|p| !p.is_empty()).unwrap_or(false))
        .map(|m| {
            // Reference semantics: a present-but-empty meta.title also falls back to name.
            let title = m
                .meta
                .as_ref()
                .and_then(|v| v.get("title"))
                .and_then(|t| t.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| m.name.clone());
            MenuIndexDoc {
                menu_id: m.id,
                title,
                route: m.path.unwrap_or_default(),
            }
        })
        .filter(|d| !d.title.is_empty())
        .collect()
}

pub struct AiContentService {
    pub state: Arc<AppState>,
}

impl AiContentService {
    /// The default-enabled provider (the data anchor shared by generation/indexing/retrieval).
    async fn default_provider(
        &self,
    ) -> Result<crate::admin::data::sys_ai_providers::Model, StatusError> {
        crate::admin::data::repos::AiProviderRepo::new(
            &self.state.db,
            crate::admin::data::Viewer::system(),
        )
        .find_default()
        .await?
        .ok_or_else(|| status_error("BAD_REQUEST", "no ai provider configured"))
    }

    /// Rebuild the index: TRUNCATE then batch-embed and write (the
    async fn rebuild_index_inner(&self, tenant_id: i64, user_id: i64) -> Result<u32, StatusError> {
        let menus = crate::admin::data::sys_menus::Entity::find()
            .all(&self.state.db)
            .await
            .map_err(crate::admin::state::db_err)?;
        let docs = collect_menu_index_docs(menus);
        self.state
            .db
            .execute_unprepared("TRUNCATE sys_ai_search_index")
            .await
            .map_err(|e| status_error("INTERNAL_SERVER_ERROR", format!("truncate index: {e}")))?;
        if docs.is_empty() {
            return Ok(0);
        }
        let provider = self.default_provider().await?;
        // Embedding model: the index face has no config of its own and
        let model = "text-embedding-3-small";
        let texts: Vec<String> = docs
            .iter()
            .map(|d| format!("{} {}", d.title, d.route))
            .collect();
        let started = std::time::Instant::now();
        let vectors = super::llm::embeddings(&provider, model, texts)
            .await
            .map_err(|e| status_error("INTERNAL_SERVER_ERROR", e))?;
        let duration_ms = started.elapsed().as_millis() as u32;
        let _ = crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db)
            .insert(crate::admin::data::sys_ai_usage_logs::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                provider_id: Set(Some(provider.id)),
                conversation_id: Set(None),
                user_id: Set(Some(user_id)),
                model_name: Set(Some(model.into())),
                prompt_tokens: Set(Some(0)),
                completion_tokens: Set(Some(0)),
                total_tokens: Set(Some(0)),
                duration_ms: Set(Some(duration_ms)),
                created_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .await;
        let mut inserted = 0u32;
        for (d, v) in docs.iter().zip(&vectors) {
            let vec = v
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "INSERT INTO sys_ai_search_index (item_type, item_id, title, route, embedding) \
                 VALUES ('menu', {}, '{}', '{}', '{}::vector')",
                d.menu_id,
                d.title.replace('\'', "''"),
                d.route.replace('\'', "''"),
                vec
            );
            self.state
                .db
                .execute_unprepared(&sql)
                .await
                .map_err(|e| status_error("INTERNAL_SERVER_ERROR", format!("index insert: {e}")))?;
            inserted += 1;
        }
        Ok(inserted)
    }
}

use sea_orm::Set;

#[async_trait::async_trait]
impl crate::proto::gen::services::AiContentServiceHandlers for AiContentService {
    /// Content generation: the scene prompt (verbatim upstream) + optional context injection, a direct LLM completion.
    async fn generate_content(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GenerateContentRequest,
    ) -> Result<GenerateContentResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        if req.topic.trim().is_empty() {
            return Err(status_error("BAD_REQUEST", "topic is required"));
        }
        let lang = req
            .lang
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("zh-CN");
        let provider = self.default_provider().await?;
        let mut messages = Vec::new();
        messages.push(super::llm::ChatMessage {
            role: "system",
            content: scene_prompt(req.scene, lang),
        });
        let mut user_text = req.topic.clone();
        if let Some(ctx_text) = req.context.as_deref().filter(|s| !s.is_empty()) {
            user_text.push_str("\n\n参考上下文：\n");
            user_text.push_str(ctx_text);
        }
        messages.push(super::llm::ChatMessage {
            role: "user",
            content: user_text,
        });
        let result = super::llm::chat_completion(&provider, messages)
            .await
            .map_err(|e| status_error("INTERNAL_SERVER_ERROR", e))?;
        if result.prompt_tokens + result.completion_tokens > 0 {
            let _ = crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db)
                .insert(crate::admin::data::sys_ai_usage_logs::ActiveModel {
                    tenant_id: Set(Some(payload.tenant_id)),
                    provider_id: Set(Some(provider.id)),
                    conversation_id: Set(None),
                    user_id: Set(Some(payload.user_id)),
                    model_name: Set(Some(result.model.clone())),
                    prompt_tokens: Set(Some(result.prompt_tokens)),
                    completion_tokens: Set(Some(result.completion_tokens)),
                    total_tokens: Set(Some(result.prompt_tokens + result.completion_tokens)),
                    duration_ms: Set(Some(result.duration_ms)),
                    created_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                })
                .await;
        }
        Ok(GenerateContentResponse {
            content: result.content,
            total_tokens: result.prompt_tokens + result.completion_tokens,
        })
    }

    /// Menu semantic search: vectorize the query → cosine over the index table (an empty index = an empty result, no error).
    async fn semantic_search(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: SemanticSearchRequest,
    ) -> Result<SemanticSearchResponse, StatusError> {
        let _payload = operator_of(&ctx)?;
        let query = req.query.trim();
        if query.is_empty() {
            return Err(status_error("BAD_REQUEST", "query is required"));
        }
        let limit = req.limit.unwrap_or(5).clamp(1, 20) as i64;
        // Empty index → the semantic face is not built; an empty answer (the frontend falls back to keyword search).
        let count = self
            .state
            .db
            .query_one_raw(Statement::from_string(
                self.state.db.get_database_backend(),
                "SELECT COUNT(*) AS cnt FROM sys_ai_search_index",
            ))
            .await
            .ok()
            .flatten()
            .and_then(|r| r.try_get::<i64>("", "cnt").ok())
            .unwrap_or(0);
        if count == 0 {
            return Ok(SemanticSearchResponse { items: Vec::new() });
        }
        let provider = self.default_provider().await?;
        let vectors =
            super::llm::embeddings(&provider, "text-embedding-3-small", vec![query.to_string()])
                .await
                .map_err(|e| status_error("INTERNAL_SERVER_ERROR", e))?;
        let vec = vec_literal_of(vectors.first());
        let rows = self
            .state
            .db
            .query_all_raw(Statement::from_string(
                self.state.db.get_database_backend(),
                format!(
                    "SELECT title, route, item_type, 1 - (embedding <=> '{vec}'::vector) AS score \
                     FROM sys_ai_search_index ORDER BY embedding <=> '{vec}'::vector LIMIT {limit}"
                ),
            ))
            .await
            .map_err(|e| status_error("INTERNAL_SERVER_ERROR", format!("semantic search: {e}")))?;
        Ok(SemanticSearchResponse {
            items: rows
                .iter()
                .filter_map(|r| {
                    Some(SemanticSearchItem {
                        title: r.try_get("", "title").ok()?,
                        route: r.try_get("", "route").ok()?,
                        item_type: r.try_get("", "item_type").ok()?,
                        score: r.try_get::<f32>("", "score").unwrap_or(0.0),
                    })
                })
                .collect(),
        })
    }

    /// Rebuilds the menu semantic index (management-page trigger; answers the indexed count).
    async fn rebuild_search_index(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<RebuildSearchIndexResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        let indexed = self
            .rebuild_index_inner(payload.tenant_id, payload.user_id)
            .await?;
        Ok(RebuildSearchIndexResponse {
            indexed_count: indexed,
        })
    }
}

fn vec_literal_of(v: Option<&Vec<f32>>) -> String {
    let items: Vec<String> = v
        .map(|xs| xs.iter().map(|x| x.to_string()).collect())
        .unwrap_or_default();
    format!("[{}]", items.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(
        id: i64,
        name: &str,
        path: Option<&str>,
        meta: Option<serde_json::Value>,
    ) -> crate::admin::data::sys_menus::Model {
        crate::admin::data::sys_menus::Model {
            id,
            parent_id: None,
            type_column: None,
            path: path.map(|p| p.to_string()),
            redirect: None,
            alias: None,
            name: name.to_string(),
            component: None,
            meta,
            module: None,
            module_code: None,
            remark: None,
            status: None,
            origin: None,
            created_by: None,
            updated_by: None,
            deleted_by: None,
            created_at: None,
            updated_at: None,
            deleted_at: None,
        }
    }

    #[test]
    fn scene_prompt_covers_all_four_scenes_and_language() {
        // Each of the 4 scenes has its own prompt; language interpolation works
        let zh = scene_prompt(1, "zh-CN");
        assert!(zh.contains("内容撰写助手"));
        assert!(zh.contains("zh-CN"));
        assert!(scene_prompt(2, "zh-CN").contains("公告撰写助手"));
        assert!(scene_prompt(3, "zh-CN").contains("客服回复助手"));
        assert!(scene_prompt(4, "zh-CN").contains("智能写作助手"));
        // An unspecified scene falls to GENERAL
        assert_eq!(scene_prompt(0, "zh-CN"), scene_prompt(4, "zh-CN"));
        assert_eq!(scene_prompt(99, "en-US"), scene_prompt(4, "en-US"));
        // Language substitution is total (no %s left behind)
        assert!(!scene_prompt(1, "en-US").contains("%s"));
    }

    #[test]
    fn menu_index_docs_filter_and_title_fallback() {
        let docs = collect_menu_index_docs(vec![
            // Normal: meta.title wins
            menu(
                1,
                "sys-name",
                Some("/sys"),
                Some(serde_json::json!({"title": "系统管理"})),
            ),
            // meta without a title → fall back to name
            menu(2, "fallback-name", Some("/fb"), Some(serde_json::json!({}))),
            // no path → skip
            menu(3, "no-path", None, Some(serde_json::json!({"title": "x"}))),
            // meta without title and empty name → skip
            menu(4, "", Some("/empty"), None),
            // an empty-string meta.title → fall back to name
            menu(
                5,
                "blank-title",
                Some("/blank"),
                Some(serde_json::json!({"title": ""})),
            ),
        ]);
        assert_eq!(docs.len(), 3);
        assert_eq!(
            (
                docs[0].menu_id,
                docs[0].title.as_str(),
                docs[0].route.as_str()
            ),
            (1, "系统管理", "/sys")
        );
        assert_eq!(docs[1].title, "fallback-name");
        assert_eq!(docs[2].title, "blank-title");
    }
}
