//! AiAgentService — agent-app CRUD + graph runs. A non-empty graph must
//! parse and pass static validation (a graph the canvas cannot even draw

use std::collections::BTreeMap;
use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::data::Viewer;
use crate::admin::state::{
    db_err, not_found, operator_of, require_data, status_error, AppState, StatusError,
};
use crate::proto::ai::service::v1::{
    AiAgentApp, AiAgentRevision, AiAgentRun, CreateAiAgentAppRequest, DeleteAiAgentAppRequest,
    GetAiAgentAppRequest, GetAiAgentRunRequest, ListAiAgentAppsResponse,
    ListAiAgentRevisionsRequest, ListAiAgentRevisionsResponse, ListAiAgentRunsResponse,
    RestoreAiAgentRevisionRequest, RunAiAgentAppRequest, UpdateAiAgentAppRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

use super::agent_graph;

fn app_proto(r: crate::admin::data::sys_ai_agent_apps::Model) -> AiAgentApp {
    AiAgentApp {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        name: Some(r.name),
        description: r.description,
        graph: r.graph,
        enabled: r.enabled,
        created_by: r.created_by,
        updated_by: r.updated_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

fn run_proto(r: crate::admin::data::sys_ai_agent_runs::Model) -> AiAgentRun {
    AiAgentRun {
        id: Some(r.id),
        app_id: Some(r.app_id),
        status: Some(match r.status.as_deref() {
            Some("SUCCEEDED") => 2,
            Some("FAILED") => 3,
            _ => 1, // RUNNING (PENDING and the other intermediate states included)
        }),
        input: r.input,
        output: r.output,
        error: r.error,
        trace: r.trace,
        prompt_tokens: r.prompt_tokens,
        completion_tokens: r.completion_tokens,
        total_tokens: r.total_tokens,
        duration_ms: r.duration_ms,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Field writes go through the update_mask whitelist gate (field-level
fn apply_fields(
    a: &mut crate::data::sys_ai_agent_apps::ActiveModel,
    data: &AiAgentApp,
    mask: &crate::fieldmask::FieldMask,
) -> Result<(), StatusError> {
    crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
    crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
        v.clone()
    ));
    if mask.touches("graph") {
        if let Some(v) = &data.graph {
            // A non-empty graph must parse and pass static validation (rejected before write, no column clearing).
            if !v.trim().is_empty() {
                let g = agent_graph::parse_agent_graph(v)
                    .map_err(|e| status_error("BAD_REQUEST", e))?;
                agent_graph::validate_agent_graph(&g)
                    .map_err(|e| status_error("BAD_REQUEST", e))?;
            }
        }
    }
    crate::set_masked!(opt mask, a, graph, data.graph, |v: &String| Some(v.clone()));
    crate::set_masked!(opt mask, a, enabled, data.enabled, |v: &bool| Some(*v));
    Ok(())
}

pub struct AiAgentService {
    pub state: Arc<AppState>,
}

impl AiAgentService {
    async fn app_scoped(
        &self,
        ctx: &rushwind_http_binding::ctx::RequestContext,
        id: i64,
    ) -> Result<crate::admin::data::sys_ai_agent_apps::Model, StatusError> {
        let mut query = crate::admin::data::sys_ai_agent_apps::Entity::find_by_id(id);
        if let Some(tid) = Viewer::from_ctx(ctx).tenant_scope() {
            query = query.filter(crate::admin::data::sys_ai_agent_apps::Column::TenantId.eq(tid));
        }
        query
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("ai agent app"))
    }

    async fn run_scoped(
        &self,
        ctx: &rushwind_http_binding::ctx::RequestContext,
        id: i64,
    ) -> Result<crate::admin::data::sys_ai_agent_runs::Model, StatusError> {
        let mut query = crate::admin::data::sys_ai_agent_runs::Entity::find_by_id(id);
        if let Some(tid) = Viewer::from_ctx(ctx).tenant_scope() {
            query = query.filter(crate::admin::data::sys_ai_agent_runs::Column::TenantId.eq(tid));
        }
        query
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("ai agent run"))
    }

    /// The LLM-node real implementation: provider resolution (the node
    async fn run_llm_for_agent(
        &self,
        tenant_id: i64,
        user_id: i64,
        node: &agent_graph::AgentGraphNode,
        system: &str,
        user: &str,
    ) -> Result<(String, agent_graph::AgentUsage), String> {
        let provider = {
            let viewer = Viewer::system();
            let repo = crate::admin::data::repos::AiProviderRepo::new(&self.state.db, viewer);
            let pid = agent_graph::data_i64(&node.data, "providerId", 0);
            let row = if pid > 0 {
                repo.find_scoped(pid)
                    .await
                    .map_err(|e| e.message.clone())?
                    .ok_or_else(|| format!("ai provider [{pid}] not found"))?
            } else {
                repo.find_default()
                    .await
                    .map_err(|e| e.message.clone())?
                    .ok_or_else(|| "no enabled default ai provider".to_string())?
            };
            if row.is_enabled != Some(true) {
                return Err(format!("ai provider [{}] is disabled", row.id));
            }
            row
        };
        // A node may name its model (empty = the provider's).
        let model_override = {
            let m = node
                .data
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            (!m.is_empty()).then(|| m.to_string())
        };
        let mut provider_for_call = provider.clone();
        if let Some(m) = model_override {
            provider_for_call.model_name = Some(m);
        }

        let mut messages = Vec::new();
        if !system.trim().is_empty() {
            messages.push(super::llm::ChatMessage {
                role: "system",
                content: system.to_string(),
            });
        }
        messages.push(super::llm::ChatMessage {
            role: "user",
            content: user.to_string(),
        });

        let result = super::llm::chat_completion(&provider_for_call, messages).await?;

        // One usage row per LLM node (a non-conversation call).
        if result.prompt_tokens + result.completion_tokens > 0 {
            let _ = crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db)
                .insert(crate::admin::data::sys_ai_usage_logs::ActiveModel {
                    tenant_id: Set(Some(tenant_id)),
                    provider_id: Set(Some(provider.id)),
                    conversation_id: Set(None),
                    user_id: Set(Some(user_id)),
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
        Ok((
            result.content,
            agent_graph::AgentUsage {
                prompt: result.prompt_tokens,
                completion: result.completion_tokens,
                total: result.prompt_tokens + result.completion_tokens,
            },
        ))
    }

    /// The knowledge-node real implementation: reuses the chat RAG chain
    async fn search_knowledge_for_agent(
        &self,
        tenant_id: i64,
        user_id: i64,
        node: &agent_graph::AgentGraphNode,
        query: &str,
    ) -> Result<(String, usize), String> {
        let base_id = agent_graph::data_i64(&node.data, "baseId", 0);
        if base_id == 0 {
            return Err("knowledge node has no baseId configured".into());
        }
        let top_k = agent_graph::data_i64(&node.data, "topK", 4).max(1) as usize;
        let hits = super::ai_knowledge::search_knowledge_base(
            &self.state,
            tenant_id,
            user_id,
            base_id,
            query,
            top_k,
        )
        .await
        .map_err(|e| e.message.clone())?;
        let joined = hits.join("\n\n");
        Ok((joined, hits.len()))
    }
}

fn rev_proto(r: crate::admin::data::sys_ai_agent_revisions::Model) -> AiAgentRevision {
    AiAgentRevision {
        id: Some(r.id),
        app_id: r.app_id,
        graph: r.graph,
        source: r.source,
        created_by: r.created_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::AiAgentServiceHandlers for AiAgentService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListAiAgentAppsResponse, StatusError> {
        let mut query = crate::admin::data::sys_ai_agent_apps::Entity::find();
        if let Some(tid) = Viewer::from_ctx(&ctx).tenant_scope() {
            query = query.filter(crate::admin::data::sys_ai_agent_apps::Column::TenantId.eq(tid));
        }
        let (rows, total) = crate::admin::paging::fetch_paged(&self.state.db, query, &req).await?;
        Ok(ListAiAgentAppsResponse {
            items: rows.into_iter().map(app_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetAiAgentAppRequest,
    ) -> Result<AiAgentApp, StatusError> {
        let id = req.id;
        Ok(app_proto(self.app_scoped(&ctx, id).await?))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateAiAgentAppRequest,
    ) -> Result<AiAgentApp, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let mut a = crate::admin::data::sys_ai_agent_apps::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            name: Set(data.name.clone().unwrap_or_default()),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked())?;
        crate::ensure_default!(a, enabled, true);
        let inserted = a.insert(&self.state.db).await.map_err(db_err)?;
        Ok(app_proto(inserted))
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateAiAgentAppRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let row = self.app_scoped(&ctx, req.id).await?;
        // Version snapshot (the BI doctrine): a successful update keeps the
        let pre_graph = row.graph.clone();
        let pre_tenant = row.tenant_id;
        let mut a: crate::data::sys_ai_agent_apps::ActiveModel = row.into();
        // Field-level update: fields outside the mask whitelist stay put (no mask = full-commit semantics unchanged).
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
        apply_fields(&mut a, &data, &mask)?;
        crate::stamp_update!(a, payload.user_id);
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;

        // An unselected graph cannot have changed — no SAVE snapshot for a
        if mask.touches("graph")
            && pre_graph.as_deref().unwrap_or_default() != data.graph.as_deref().unwrap_or_default()
        {
            let revisions = crate::data::repos::AiAgentRevisionRepo::new(
                &self.state.db,
                Viewer::from_ctx(&ctx),
            );
            if let Err(serr) = revisions
                .create(pre_tenant, req.id, pre_graph, "SAVE", payload.user_id)
                .await
            {
                tracing::warn!(
                    target: "rushwind.admin.ai_revision",
                    app_id = req.id,
                    error = ?serr,
                    "snapshot before update agent app failed"
                );
            }
        }
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteAiAgentAppRequest,
    ) -> Result<Empty, StatusError> {
        let id = req.id;
        self.app_scoped(&ctx, id).await?;
        // Cascade-clear the runs and version snapshots (the reference edge-cascade semantics).
        crate::admin::data::sys_ai_agent_runs::Entity::delete_many()
            .filter(crate::admin::data::sys_ai_agent_runs::Column::AppId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::repos::AiAgentRevisionRepo::new(&self.state.db, Viewer::from_ctx(&ctx))
            .delete_for_app(id)
            .await?;
        crate::admin::data::sys_ai_agent_apps::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    /// Graph run: insert the RUNNING row → validate and execute → final-state
    async fn run(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: RunAiAgentAppRequest,
    ) -> Result<AiAgentRun, StatusError> {
        let payload = operator_of(&ctx)?;
        let app = self.app_scoped(&ctx, req.id).await?;
        if app.enabled != Some(true) {
            return Err(status_error("BAD_REQUEST", "ai agent app is disabled"));
        }
        let g = agent_graph::parse_agent_graph(app.graph.as_deref().unwrap_or(""))
            .map_err(|e| status_error("BAD_REQUEST", e))?;
        agent_graph::validate_agent_graph(&g).map_err(|e| status_error("BAD_REQUEST", e))?;

        let started = std::time::Instant::now();
        let input_json = serde_json::to_string(&req.input)
            .map_err(|_| status_error("BAD_REQUEST", "invalid input"))?;

        // The RUNNING row lands first (traceable through a crash).
        let run = crate::admin::data::sys_ai_agent_runs::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            app_id: Set(app.id),
            status: Set(Some("RUNNING".into())),
            input: Set(Some(input_json)),
            user_id: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;

        let input: BTreeMap<String, String> = req.input.into_iter().collect();
        let tenant_id = payload.tenant_id;
        let user_id = payload.user_id;
        let deps = agent_graph::Deps {
            // Script node: the sandbox engine lands with the script-domain
            run_script: None,
            search_knowledge: Box::new({
                let state = Arc::clone(&self.state);
                move |node, query| {
                    // The engine is a synchronous core; retrieval is an async
                    let state = Arc::clone(&state);
                    let node = node.clone();
                    let query = query.to_string();
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(async {
                            AiAgentService::search_knowledge_for_agent(
                                &AiAgentService {
                                    state: Arc::clone(&state),
                                },
                                tenant_id,
                                user_id,
                                &node,
                                &query,
                            )
                            .await
                        })
                    })
                }
            }),
            run_llm: Box::new({
                let state = Arc::clone(&self.state);
                move |node, system, user| {
                    let node = node.clone();
                    let (system, user) = (system.to_string(), user.to_string());
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(async {
                            AiAgentService::run_llm_for_agent(
                                &AiAgentService {
                                    state: Arc::clone(&state),
                                },
                                tenant_id,
                                user_id,
                                &node,
                                &system,
                                &user,
                            )
                            .await
                        })
                    })
                }
            }),
        };

        let execution = agent_graph::execute_agent_graph(&g, &input, &deps);
        let duration_ms = started.elapsed().as_millis() as u32;

        let mut a: crate::admin::data::sys_ai_agent_runs::ActiveModel = run.into();
        match execution {
            Ok(exec) => {
                a.status = Set(Some("SUCCEEDED".into()));
                a.output = Set(Some(exec.output));
                a.error = Set(Some(String::new()));
                a.trace = Set(Some(serde_json::to_string(&exec.trace).unwrap_or_default()));
                a.prompt_tokens = Set(Some(exec.usage.prompt));
                a.completion_tokens = Set(Some(exec.usage.completion));
                a.total_tokens = Set(Some(exec.usage.total));
            }
            Err(err) => {
                a.status = Set(Some("FAILED".into()));
                a.error = Set(Some(err));
                a.output = Set(Some(String::new()));
                a.prompt_tokens = Set(Some(0));
                a.completion_tokens = Set(Some(0));
                a.total_tokens = Set(Some(0));
            }
        }
        a.duration_ms = Set(Some(duration_ms));
        a.updated_at = Set(Some(crate::admin::data::now()));
        let settled = a.update(&self.state.db).await.map_err(db_err)?;
        Ok(run_proto(settled))
    }

    async fn list_runs(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListAiAgentRunsResponse, StatusError> {
        let mut query = crate::admin::data::sys_ai_agent_runs::Entity::find();
        if let Some(tid) = Viewer::from_ctx(&ctx).tenant_scope() {
            query = query.filter(crate::admin::data::sys_ai_agent_runs::Column::TenantId.eq(tid));
        }
        let (rows, total) = crate::admin::paging::fetch_paged(&self.state.db, query, &req).await?;
        Ok(ListAiAgentRunsResponse {
            items: rows.into_iter().map(run_proto).collect(),
            total: total as i64,
        })
    }

    async fn get_run(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetAiAgentRunRequest,
    ) -> Result<AiAgentRun, StatusError> {
        let id = req.id;
        Ok(run_proto(self.run_scoped(&ctx, id).await?))
    }

    /// Version history: every successful update keeps the pre-update graph
    /// Version history (newest snapshots first).
    async fn list_revisions(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: ListAiAgentRevisionsRequest,
    ) -> Result<ListAiAgentRevisionsResponse, StatusError> {
        if req.app_id == 0 {
            return Err(status_error("BAD_REQUEST", "appId is required"));
        }
        let repo = crate::admin::data::repos::AiAgentRevisionRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let (rows, total) = repo
            .list_paged(
                req.app_id,
                req.page.as_ref().and_then(|p| p.page),
                req.page.as_ref().and_then(|p| p.page_size),
            )
            .await?;
        Ok(ListAiAgentRevisionsResponse {
            items: rows.into_iter().map(rev_proto).collect(),
            total: total as i64,
        })
    }

    /// Restore: the snapshot graph writes back to the main table. The
    async fn restore_revision(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: RestoreAiAgentRevisionRequest,
    ) -> Result<Empty, StatusError> {
        if req.id == 0 {
            return Err(status_error("BAD_REQUEST", "id is required"));
        }
        let payload = operator_of(&ctx)?;
        let revisions = crate::admin::data::repos::AiAgentRevisionRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let revision = revisions
            .find_scoped(req.id)
            .await?
            .ok_or_else(|| not_found("ai agent revision"))?;
        let graph = revision.graph.clone().unwrap_or_default();
        // A historical snapshot passes today's validation rules first: illegal rejects, nothing written
        let parsed = super::agent_graph::parse_agent_graph(&graph)
            .map_err(|e| status_error("BAD_REQUEST", e))?;
        super::agent_graph::validate_agent_graph(&parsed)
            .map_err(|e| status_error("BAD_REQUEST", e))?;
        let app_id = revision.app_id.unwrap_or(0);
        if app_id == 0 {
            return Err(not_found("ai agent app"));
        }
        let app = self.app_scoped(&ctx, app_id).await?;

        // Keep the current graph before restoring (failure does not block the restore; observable by trace)
        if let Err(serr) = revisions
            .create(
                app.tenant_id,
                app_id,
                app.graph.clone(),
                "RESTORE",
                payload.user_id,
            )
            .await
        {
            tracing::warn!(target: "rushwind.admin.ai_revision", app_id, error = ?serr, "snapshot before restore agent app failed");
        }

        // The write-back is a plain update (no CAS — restore is an explicit human decision, the snapshot wins wholesale)
        let mut a: crate::admin::data::sys_ai_agent_apps::ActiveModel = app.into();
        a.graph = Set(Some(graph));
        crate::stamp_update!(a, payload.user_id);
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sys_ai_agent_apps as apps;
    use crate::proto::gen::services::AiAgentServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::EntityTrait;

    async fn plant(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        graph: Option<String>,
    ) -> apps::Model {
        apps::ActiveModel {
            tenant_id: Set(Some(1)),
            name: Set(name.into()),
            description: Set(Some("旧描述".into())),
            graph: Set(graph),
            enabled: Set(Some(true)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> apps::Model {
        apps::Entity::find_by_id(id).one(db).await.unwrap().unwrap()
    }

    fn update_req(id: i64, data: AiAgentApp, paths: &[&str]) -> UpdateAiAgentAppRequest {
        UpdateAiAgentAppRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = AiAgentService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db, "助手", Some(r#"{"nodes":[]}"#.into())).await;

        svc.update(
            me,
            update_req(
                row.id,
                AiAgentApp {
                    name: Some("新名".into()),
                    description: Some("劫持".into()),
                    enabled: Some(false),
                    graph: Some("not-a-valid-graph".into()),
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
            fresh.description.as_deref(),
            Some("旧描述"),
            "unmasked description is not writable through the gate"
        );
        assert_eq!(
            fresh.enabled,
            Some(true),
            "unmasked enabled is not writable through the gate"
        );
        assert_eq!(
            fresh.graph.as_deref(),
            Some(r#"{"nodes":[]}"#),
            "unmasked graph skips both validation and the write"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = AiAgentService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db, "助手", None).await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx(0, 1),
            UpdateAiAgentAppRequest {
                id: row.id,
                data: Some(AiAgentApp {
                    name: Some("改名".into()),
                    ..Default::default()
                }),
                update_mask: None,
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
            update_req(row.id, AiAgentApp::default(), &["description"]),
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
