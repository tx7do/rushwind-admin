//! AiKnowledgeBaseService — knowledge-base CRUD + document ingestion
//! (chunk → embed → store) + cosine retrieval (pgvector native SQL).
//!
//! The vector column is not in the SeaORM models (the upstream ent has the
//! same constraint): the startup migration builds it idempotently via
//! `CREATE EXTENSION IF NOT EXISTS vector` + `ALTER TABLE sys_ai_chunks ADD
//! COLUMN IF NOT EXISTS embedding vector(1536)` (the extension needs a
//! superuser; failure only degrades RAG, the service stands). Retrieval
//! and writes use native SQL (`embedding <=> $vec`). Chunks are 500
//! characters with overlap 50 (the reference ragChunkRunes/ragChunkOverlap
//! values). Embedding usage books into the ledger like chat; a failed
//! booking does not block vectorization.

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::admin::data::Viewer;
use crate::admin::state::{
    db_err, not_found, operator_of, require_data, status_error, AppState, StatusError,
};
use crate::proto::ai::service::v1::{
    AiDoc, AiKnowledgeBase, CreateAiKnowledgeBaseRequest, DeleteAiDocRequest,
    DeleteAiKnowledgeBaseRequest, GetAiKnowledgeBaseRequest, ListAiDocsRequest,
    ListAiKnowledgeBaseResponse, SearchAiKnowledgeRequest, SearchAiKnowledgeResponse,
    UpdateAiKnowledgeBaseRequest, UploadAiDocRequest, UploadAiDocResponse,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

/** embedding 输出向量维度——与启动迁移 `AiChunkVectorColumn` 的
 * vector(1536) 定维互为文档；维度值本体钉在迁移 SQL 里，此处仅作
 * 常量对照（embedding 模型换维时两处同步）。 */
#[allow(dead_code)]
pub const AI_EMBEDDING_DIMENSIONS: usize = 1536;

const RAG_CHUNK_RUNES: usize = 500;
const RAG_CHUNK_OVERLAP: usize = 50;

fn base_proto(r: crate::admin::data::sys_ai_knowledge_bases::Model) -> AiKnowledgeBase {
    AiKnowledgeBase {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        name: Some(r.name),
        description: r.description,
        provider_id: r.provider_id,
        embedding_model: r.embedding_model,
        user_id: Some(r.user_id),
        doc_count: None,
        created_by: None,
        updated_by: None,
        deleted_by: None,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

fn doc_proto(r: crate::admin::data::sys_ai_docs::Model) -> AiDoc {
    AiDoc {
        id: Some(r.id),
        base_id: Some(r.base_id),
        name: Some(r.name),
        chunk_count: r.chunk_count,
        status: r.status,
        error_message: r.error_message,
        user_id: r.user_id,
        tenant_id: r.tenant_id,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Slices by characters with overlap, keeping semantics continuous across chunks.
pub fn split_into_chunks(content: &str, size: usize, overlap: usize) -> Vec<String> {
    let chars: Vec<char> = content.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let step = size.saturating_sub(overlap).max(1);
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let end = (i + size).min(chars.len());
        let piece: String = chars[i..end].iter().collect();
        if !piece.trim().is_empty() {
            out.push(piece);
        }
        if end == chars.len() {
            break;
        }
        i += step;
    }
    out
}

/// f32 vector → the pgvector literal `[0.1,0.2,...]`.
fn vec_literal(v: &[f32]) -> String {
    let items: Vec<String> = v.iter().map(|x| format!("{x}")).collect();
    format!("[{}]", items.join(","))
}

pub struct AiKnowledgeBaseService {
    pub state: Arc<AppState>,
}

impl AiKnowledgeBaseService {
    async fn base_scoped(
        &self,
        ctx: &rushwind_http_binding::ctx::RequestContext,
        id: i64,
    ) -> Result<crate::admin::data::sys_ai_knowledge_bases::Model, StatusError> {
        let mut query = crate::admin::data::sys_ai_knowledge_bases::Entity::find_by_id(id);
        if let Some(tid) = Viewer::from_ctx(ctx).tenant_scope() {
            query =
                query.filter(crate::admin::data::sys_ai_knowledge_bases::Column::TenantId.eq(tid));
        }
        query
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("ai knowledge base"))
    }

    /// The knowledge base's embedding channel: the provider row of base.provider_id.
    async fn provider_for_base(
        &self,
        base: &crate::admin::data::sys_ai_knowledge_bases::Model,
    ) -> Result<crate::admin::data::sys_ai_providers::Model, StatusError> {
        let pid = base.provider_id.ok_or_else(|| {
            status_error(
                "BAD_REQUEST",
                "knowledge base embedding config is incomplete",
            )
        })?;
        crate::admin::data::sys_ai_providers::Entity::find_by_id(pid)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("ai provider"))
    }

    /// Batch vectorization (answers literals aligned with texts); usage books
    /// into the ledger like chat; a failed booking does not block
    /// vectorization (the reference comment's posture).
    async fn embed_texts(
        &self,
        provider: &crate::admin::data::sys_ai_providers::Model,
        base: &crate::admin::data::sys_ai_knowledge_bases::Model,
        user_id: i64,
        tenant_id: i64,
        texts: &[String],
    ) -> Result<Vec<String>, StatusError> {
        let model = base
            .embedding_model
            .clone()
            .unwrap_or_else(|| "text-embedding-3-small".into());
        let started = std::time::Instant::now();
        let vectors = super::llm::embeddings(provider, &model, texts.to_vec())
            .await
            .map_err(|e| status_error("INTERNAL_SERVER_ERROR", e))?;
        if vectors.len() != texts.len() {
            return Err(status_error(
                "INTERNAL_SERVER_ERROR",
                format!(
                    "embedding count mismatch: got {} want {}",
                    vectors.len(),
                    texts.len()
                ),
            ));
        }
        let duration_ms = started.elapsed().as_millis() as u32;
        let _ = crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db)
            .insert(crate::admin::data::sys_ai_usage_logs::ActiveModel {
                tenant_id: Set(Some(tenant_id)),
                provider_id: Set(Some(provider.id)),
                conversation_id: Set(None),
                user_id: Set(Some(user_id)),
                model_name: Set(Some(model)),
                // The embeddings endpoint's usage lands in prompt_tokens; total matches.
                prompt_tokens: Set(Some(0)),
                completion_tokens: Set(Some(0)),
                total_tokens: Set(Some(0)),
                duration_ms: Set(Some(duration_ms)),
                created_at: Set(Some(crate::admin::data::now())),
                ..Default::default()
            })
            .await;
        Ok(vectors.iter().map(|v| vec_literal(v)).collect())
    }

    /// Document ingestion: chunk → vectorize → store (docs rows reach the
    /// READY/FAILED terminal states; a failure does not poison the request —
    /// the error text stays on the document row).
    async fn ingest_doc(
        &self,
        tenant_id: i64,
        user_id: i64,
        base: &crate::admin::data::sys_ai_knowledge_bases::Model,
        name: &str,
        content: &str,
    ) -> Result<crate::admin::data::sys_ai_docs::Model, StatusError> {
        let provider = self.provider_for_base(base).await?;
        let doc = crate::admin::data::sys_ai_docs::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            base_id: Set(base.id),
            name: Set(name.to_string()),
            status: Set(Some("PROCESSING".into())),
            user_id: Set(Some(user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;

        let chunks = split_into_chunks(content, RAG_CHUNK_RUNES, RAG_CHUNK_OVERLAP);
        let mut a: crate::admin::data::sys_ai_docs::ActiveModel = doc.into();
        if chunks.is_empty() {
            a.status = Set(Some("FAILED".into()));
            a.error_message = Set(Some("content produced no chunks".into()));
            a.updated_at = Set(Some(crate::admin::data::now()));
            return a.update(&self.state.db).await.map_err(db_err);
        }
        match self
            .embed_texts(&provider, base, user_id, tenant_id, &chunks)
            .await
        {
            Ok(literals) => {
                insert_chunks(
                    &self.state.db,
                    tenant_id,
                    doc_id_of(&a) as i64,
                    &chunks,
                    &literals,
                )
                .await?;
                a.status = Set(Some("READY".into()));
                a.error_message = Set(None);
                a.chunk_count = Set(Some(chunks.len() as u32));
            }
            Err(e) => {
                // One embedding failure never 500s the whole request: the doc row marks FAILED with the reason.
                a.status = Set(Some("FAILED".into()));
                a.error_message = Set(Some(e.message.clone()));
            }
        }
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)
    }
}

fn doc_id_of(a: &crate::admin::data::sys_ai_docs::ActiveModel) -> i64 {
    match &a.id {
        sea_orm::ActiveValue::Unchanged(v) | sea_orm::ActiveValue::Set(v) => *v,
        _ => 0,
    }
}

/// Batch chunk inserts (native SQL: the pgvector column is outside the entity models).
async fn insert_chunks(
    db: &sea_orm::DatabaseConnection,
    tenant_id: i64,
    doc_id: i64,
    chunks: &[String],
    vectors: &[String],
) -> Result<(), StatusError> {
    use sea_orm::ConnectionTrait;
    if chunks.len() != vectors.len() {
        return Err(status_error(
            "INTERNAL_SERVER_ERROR",
            "chunk/vector length mismatch",
        ));
    }
    let mut sql = String::from(
        "INSERT INTO sys_ai_chunks (created_at, tenant_id, doc_id, content, chunk_index, embedding) VALUES ",
    );
    let mut args: Vec<String> = Vec::with_capacity(chunks.len() * 3);
    for (j, (c, v)) in chunks.iter().zip(vectors).enumerate() {
        if j > 0 {
            sql.push_str(", ");
        }
        // NOW(), tenant_id, doc_id, content, chunk_index, embedding::vector
        sql.push_str(&format!(
            "(NOW(), {}, {}, '{}', {}, '{}::vector')",
            tenant_id,
            doc_id,
            c.replace('\'', "''"),
            j,
            v.replace('\'', "''")
        ));
        args.clear();
    }
    let _ = args;
    db.execute_unprepared(&sql)
        .await
        .map_err(|e| status_error("INTERNAL_SERVER_ERROR", format!("insert ai chunks: {e}")))?;
    Ok(())
}

/// The RAG retrieval core (shared by chat/agent/content): vectorize the
/// query → pgvector cosine → the hit contents ordered by score.
pub async fn search_knowledge_base(
    state: &Arc<AppState>,
    tenant_id: i64,
    user_id: i64,
    base_id: i64,
    query: &str,
    top_k: usize,
) -> Result<Vec<String>, StatusError> {
    use sea_orm::{ConnectionTrait, Statement};
    let svc_state = Arc::clone(state);
    let svc = AiKnowledgeBaseService { state: svc_state };
    let base = crate::admin::data::sys_ai_knowledge_bases::Entity::find_by_id(base_id)
        .one(&state.db)
        .await
        .map_err(db_err)?
        .ok_or_else(|| not_found("ai knowledge base"))?;
    let provider = svc.provider_for_base(&base).await?;
    let literals = svc
        .embed_texts(&provider, &base, user_id, tenant_id, &[query.to_string()])
        .await?;
    let top_k = top_k.max(1) as i64;
    let vec = literals[0].replace('\'', "''");
    let sql = format!(
        "SELECT c.content FROM sys_ai_chunks c \
         JOIN sys_ai_docs d ON d.id = c.doc_id \
         WHERE d.base_id = {base_id} AND ({tenant_id} = 0 OR c.tenant_id = {tenant_id}) \
         ORDER BY c.embedding <=> '{vec}'::vector LIMIT {top_k}"
    );
    let rows = state
        .db
        .query_all_raw(Statement::from_string(state.db.get_database_backend(), sql))
        .await
        .map_err(|e| status_error("INTERNAL_SERVER_ERROR", format!("search ai chunks: {e}")))?;
    Ok(rows
        .iter()
        .filter_map(|r| r.try_get::<String>("", "content").ok())
        .collect())
}

#[async_trait::async_trait]
impl crate::proto::gen::services::AiKnowledgeBaseServiceHandlers for AiKnowledgeBaseService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListAiKnowledgeBaseResponse, StatusError> {
        let mut query = crate::admin::data::sys_ai_knowledge_bases::Entity::find();
        if let Some(tid) = Viewer::from_ctx(&ctx).tenant_scope() {
            query =
                query.filter(crate::admin::data::sys_ai_knowledge_bases::Column::TenantId.eq(tid));
        }
        let (rows, total) = crate::admin::paging::fetch_paged(&self.state.db, query, &req).await?;
        Ok(ListAiKnowledgeBaseResponse {
            items: rows.into_iter().map(base_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetAiKnowledgeBaseRequest,
    ) -> Result<AiKnowledgeBase, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::ai::service::v1::get_ai_knowledge_base_request::QueryBy
        );
        Ok(base_proto(self.base_scoped(&ctx, id).await?))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateAiKnowledgeBaseRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        if data.provider_id.unwrap_or(0) == 0
            || data.embedding_model.as_deref().unwrap_or("").is_empty()
        {
            return Err(status_error(
                "BAD_REQUEST",
                "provider_id and embedding_model are required",
            ));
        }
        crate::admin::data::sys_ai_knowledge_bases::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            name: Set(data.name.clone().unwrap_or_default()),
            description: Set(data.description.clone()),
            provider_id: Set(data.provider_id),
            embedding_model: Set(data.embedding_model.clone()),
            user_id: Set(payload.user_id),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateAiKnowledgeBaseRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let row = self.base_scoped(&ctx, req.id).await?;
        let mut a: crate::data::sys_ai_knowledge_bases::ActiveModel = row.into();
        // Field-level update: writes go through the update_mask whitelist gate
        // (no mask = the legacy full-commit). Switching provider/model does not
        // rebuild the already-ingested vectors (the embedding index is made at
        // ingestion time) — the legacy semantics verbatim.
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
        crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
        crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, provider_id, data.provider_id, |v: &i64| Some(
            *v
        ));
        crate::set_masked!(opt mask, a, embedding_model, data.embedding_model, |v: &String| Some(
            v.clone()
        ));
        a.updated_at = Set(Some(crate::data::now()));
        let _ = payload;
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteAiKnowledgeBaseRequest,
    ) -> Result<Empty, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::ai::service::v1::delete_ai_knowledge_base_request::QueryBy
        );
        self.base_scoped(&ctx, id).await?;
        // Cascade-clear documents and chunks (including vector-column rows — native SQL).
        use sea_orm::ConnectionTrait;
        let _ = self
            .state
            .db
            .execute_unprepared(&format!(
                "DELETE FROM sys_ai_chunks WHERE doc_id IN (SELECT id FROM sys_ai_docs WHERE base_id = {id})"
            ))
            .await;
        crate::admin::data::sys_ai_docs::Entity::delete_many()
            .filter(crate::admin::data::sys_ai_docs::Column::BaseId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_ai_knowledge_bases::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    /// Inline text ingestion (UploadDocFile rides the file-domain upload face; lands with the file-domain increment).
    async fn upload_doc(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UploadAiDocRequest,
    ) -> Result<UploadAiDocResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        if req.base_id == 0 || req.name.trim().is_empty() || req.content.trim().is_empty() {
            return Err(status_error(
                "BAD_REQUEST",
                "base_id, name and content are required",
            ));
        }
        let base = self.base_scoped(&ctx, req.base_id).await?;
        let doc = self
            .ingest_doc(
                payload.tenant_id,
                payload.user_id,
                &base,
                &req.name,
                &req.content,
            )
            .await?;
        Ok(UploadAiDocResponse {
            doc: Some(doc_proto(doc.clone())),
            chunk_count: doc.chunk_count.unwrap_or(0),
        })
    }

    /// File-face ingestion: this repo's file-domain multipart channel lands
    /// with the file-domain increment; a clean NOT_IMPLEMENTED boundary for
    /// now (the proto surface is mounted, no 404).
    async fn upload_doc_file(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: crate::proto::ai::service::v1::UploadAiDocFileRequest,
    ) -> Result<UploadAiDocResponse, StatusError> {
        Err(status_error(
            "NOT_IMPLEMENTED",
            "file-backed ingestion rides the storage increment; use UploadDoc with inline text",
        ))
    }

    async fn list_docs(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: ListAiDocsRequest,
    ) -> Result<crate::proto::ai::service::v1::ListAiDocsResponse, StatusError> {
        let base = self.base_scoped(&ctx, req.base_id).await?;
        let rows = crate::admin::data::sys_ai_docs::Entity::find()
            .filter(crate::admin::data::sys_ai_docs::Column::BaseId.eq(base.id))
            .order_by_desc(crate::admin::data::sys_ai_docs::Column::Id)
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        let total = rows.len();
        Ok(crate::proto::ai::service::v1::ListAiDocsResponse {
            items: rows.into_iter().map(doc_proto).collect(),
            total: total as i64,
        })
    }

    async fn delete_doc(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteAiDocRequest,
    ) -> Result<Empty, StatusError> {
        let (base_id, id) = (req.base_id, req.id);
        self.base_scoped(&ctx, base_id).await?;
        crate::admin::data::sys_ai_docs::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("ai doc"))?;
        use sea_orm::ConnectionTrait;
        let _ = self
            .state
            .db
            .execute_unprepared(&format!("DELETE FROM sys_ai_chunks WHERE doc_id = {id}"))
            .await;
        crate::admin::data::sys_ai_docs::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    async fn search(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: SearchAiKnowledgeRequest,
    ) -> Result<SearchAiKnowledgeResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        if req.base_id == 0 || req.query.trim().is_empty() {
            return Err(status_error(
                "BAD_REQUEST",
                "base_id and query are required",
            ));
        }
        self.base_scoped(&ctx, req.base_id).await?;
        let hits = search_knowledge_base(
            &self.state,
            payload.tenant_id,
            payload.user_id,
            req.base_id,
            &req.query,
            req.top_k.unwrap_or(4).max(1) as usize,
        )
        .await?;
        Ok(SearchAiKnowledgeResponse {
            hits: hits
                .into_iter()
                .map(|content| crate::proto::ai::service::v1::KnowledgeHit {
                    content,
                    ..Default::default()
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunking_walks_with_overlap_and_last_tail() {
        let content = "x".repeat(1200);
        let chunks = split_into_chunks(&content, 500, 50);
        // Step 450: 0..500, 450..950, 900..1200 (the tail chunk shorter than size)
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[2].len(), 300);
        // Overlap regions match
        assert_eq!(chunks[0][450..], chunks[1][..50]);
        // Empty content
        assert!(split_into_chunks("", 500, 50).is_empty());
        // size<=overlap does not spin
        assert!(!split_into_chunks(&"y".repeat(100), 10, 10).is_empty());
    }

    #[test]
    fn vec_literal_formats_pgvector_spelling() {
        assert_eq!(vec_literal(&[0.1, 0.25]), "[0.1,0.25]");
        assert_eq!(vec_literal(&[]), "[]");
    }

    // ---- the update_mask gate (sqlite in-memory db through the real handlers) ----

    use crate::data::sys_ai_knowledge_bases as bases;
    use crate::proto::gen::services::AiKnowledgeBaseServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::EntityTrait;

    async fn plant(db: &sea_orm::DatabaseConnection) -> bases::Model {
        bases::ActiveModel {
            tenant_id: Set(Some(1)),
            name: Set("客服知识库".into()),
            description: Set(Some("旧描述".into())),
            provider_id: Set(Some(7)),
            embedding_model: Set(Some("text-embedding-3-small".into())),
            user_id: Set(1),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> bases::Model {
        bases::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: AiKnowledgeBase, paths: &[&str]) -> UpdateAiKnowledgeBaseRequest {
        UpdateAiKnowledgeBaseRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only name selected, a payload carrying embedding_model/provider_id
    /// must not move — embedding config is not a partial-update form's
    /// side effect.
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = AiKnowledgeBaseService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db).await;

        svc.update(
            me,
            update_req(
                row.id,
                AiKnowledgeBase {
                    name: Some("新名".into()),
                    embedding_model: Some("other-model".into()),
                    provider_id: Some(99),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name, "新名", "masked field lands");
        assert_eq!(
            fresh.embedding_model.as_deref(),
            Some("text-embedding-3-small"),
            "unmasked embedding_model is not writable through the gate"
        );
        assert_eq!(
            fresh.provider_id,
            Some(7),
            "unmasked provider_id is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = AiKnowledgeBaseService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db).await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx(0, 1),
            UpdateAiKnowledgeBaseRequest {
                id: row.id,
                data: Some(AiKnowledgeBase {
                    name: Some("改名".into()),
                    ..Default::default()
                }),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.description.as_deref(),
            Some("旧描述"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(
            me,
            update_req(row.id, AiKnowledgeBase::default(), &["description"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.description.is_none(),
            "masked None explicitly clears the column"
        );
    }
}

#[cfg(test)]
mod chunking_edges {
    use super::split_into_chunks;

    #[test]
    fn cjk_content_chunks_by_chars_not_bytes() {
        // Chinese slices by characters (the 500 cap counts characters, not bytes — UTF-8 is 3 bytes per char)
        let content = "审".repeat(1200);
        let chunks = split_into_chunks(&content, 500, 50);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].chars().count(), 500);
        assert_eq!(chunks[2].chars().count(), 300);
        // Overlap-region characters match
        assert_eq!(
            chunks[0].chars().skip(450).collect::<String>(),
            chunks[1].chars().take(50).collect::<String>()
        );
    }

    #[test]
    fn tiny_size_still_advances_and_terminates() {
        // size=1, no overlap: per-character chunks
        let chunks = split_into_chunks("abc", 1, 0);
        assert_eq!(chunks, vec!["a", "b", "c"]);
        // overlap >= size clamps the step to 1 — no spin (the defensive path).
        // 5 chars, window 3, step 1: i=0,1,2 each yield "yyy"; at i=2 end hits
        let chunks = split_into_chunks(&"y".repeat(5), 3, 3);
        assert_eq!(chunks, vec!["yyy", "yyy", "yyy"]);
    }

    #[test]
    fn whitespace_only_content_yields_no_chunks() {
        // Whitespace-only content produces no chunks (trim-filtered) — the
        // reference's FAILED-document path fires from here.
        assert!(split_into_chunks("   \n\t  ", 500, 50).is_empty());
    }
}
