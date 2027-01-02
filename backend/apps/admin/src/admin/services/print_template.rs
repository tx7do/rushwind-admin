//! PrintTemplateService — print-template management + server-side PDF
//! rendering. The schema stores in the payload column (JSON verbatim),
//! pass-through only — same doctrine as BI dashboards. RenderPdf takes the
//! frontend kernel's FINAL document HTML (pagination and millimeter layout
//! all happen in the frontend); this service performs only the HTML → PDF
//! step (see [`super::printrender`]) — the backend never re-flows or
//! understands templates; paper width/height and orientation arrive from
//! the caller per the template metadata, guaranteeing "the preview is what
//! you get".
//!
//! Output chain v2 (the `print_template.render` pre-hook): the request may
//! carry `print_data` (row JSON) and `template_code`, so the render data
//! really passes through the backend — the v1 body held only the finished
//! HTML, leaving backend hooks nothing to reach. The hook fires after
//! [`super::print_sanitize`] and before Chromium; its position is
//! side-channel observation, so the script reads a copy and writes nothing
//! back, and every failure is fail-open (the PDF still ships).

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, EntityTrait, Set};

use crate::admin::data::Viewer;
use crate::admin::state::{
    db_err, not_found, operator_of, require_data, status_error, AppState, StatusError,
};
use crate::proto::pagination::PagingRequest;
use crate::proto::print::service::v1::{
    CreatePrintTemplateRequest, DeletePrintTemplateRequest, GeneratePrintTemplateRequest,
    GeneratePrintTemplateResponse, GetPrintTemplateRequest, ListPrintTemplateResponse,
    PrintTemplate, RenderPrintTemplateRequest, RenderPrintTemplateResponse,
    UpdatePrintTemplateRequest,
};
use pbjson_types::Empty;

fn tpl_proto(r: crate::admin::data::print_templates::Model) -> PrintTemplate {
    PrintTemplate {
        id: Some(r.id),
        name: Some(r.name),
        code: Some(r.code),
        resource_key: r.resource_key,
        payload: r.payload,
        is_built_in: r.is_built_in,
        paper_size: r.paper_size,
        orientation: r.orientation,
        is_enabled: r.is_enabled,
        sort_order: r.sort_order,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Field writes go through the update_mask whitelist gate (field-level
/// update semantics; no mask = the legacy full-commit): create/upsert-insert
/// use [`FieldMask::unmasked`], update passes the request mask. name/code
fn apply_fields(
    a: &mut crate::data::print_templates::ActiveModel,
    data: &PrintTemplate,
    mask: &crate::fieldmask::FieldMask,
) {
    crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
    crate::set_masked!(req mask, a, code, data.code, |v: &String| v.clone());
    crate::set_masked!(opt mask, a, resource_key, data.resource_key, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, payload, data.payload, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, is_built_in, data.is_built_in, |v: &bool| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, paper_size, data.paper_size, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, orientation, data.orientation, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, is_enabled, data.is_enabled, |v: &bool| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, sort_order, data.sort_order, |v: &u32| Some(*v));
}

pub struct PrintTemplateService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::PrintTemplateServiceHandlers for PrintTemplateService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListPrintTemplateResponse, StatusError> {
        let repo = crate::admin::data::repos::PrintTemplateRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListPrintTemplateResponse {
            items: rows.into_iter().map(tpl_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetPrintTemplateRequest,
    ) -> Result<PrintTemplate, StatusError> {
        let repo = crate::admin::data::repos::PrintTemplateRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        let row = match req.query_by {
            Some(crate::proto::print::service::v1::get_print_template_request::QueryBy::Id(id)) => {
                repo.find_scoped(id).await?
            }
            None => None,
        }
        .ok_or_else(|| not_found("print template"))?;
        Ok(tpl_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreatePrintTemplateRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let repo = crate::admin::data::repos::PrintTemplateRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        if let Some(code) = data.code.as_deref().filter(|c| !c.is_empty()) {
            if repo.find_by_code(code).await?.is_some() {
                return Err(status_error("CONFLICT", "template code already exists"));
            }
        }
        let mut a = crate::admin::data::print_templates::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            name: Set(data.name.clone().unwrap_or_default()),
            code: Set(data.code.clone().unwrap_or_default()),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked());
        crate::ensure_default!(a, is_built_in, false);
        crate::ensure_default!(a, is_enabled, true);
        a.insert(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdatePrintTemplateRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let repo = crate::admin::data::repos::PrintTemplateRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        let row = repo
            .find_scoped(req.id)
            .await?
            .ok_or_else(|| not_found("print template"))?;
        if let Some(code) = data.code.as_deref().filter(|c| !c.is_empty()) {
            if let Some(other) = repo.find_by_code(code).await? {
                if other.id != req.id {
                    return Err(status_error("CONFLICT", "template code already exists"));
                }
            }
        }
        let mut a: crate::data::print_templates::ActiveModel = row.into();
        // The code-uniqueness check stays outside the gate (special logic in
        // place); field writes pass the update_mask whitelist gate (field-level
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
        apply_fields(&mut a, &data, &mask);
        crate::stamp_update!(a, payload.user_id);
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeletePrintTemplateRequest,
    ) -> Result<Empty, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::print::service::v1::delete_print_template_request::QueryBy
        );
        let repo = crate::admin::data::repos::PrintTemplateRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        let row = repo
            .find_scoped(id)
            .await?
            .ok_or_else(|| not_found("print template"))?;
        // Built-in rows refuse deletion (the reference repo's same rule).
        if row.is_built_in == Some(true) {
            return Err(status_error(
                "BAD_REQUEST",
                "built-in print template cannot be deleted",
            ));
        }
        crate::admin::data::print_templates::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    /// Server-side rendering: the frontend kernel's final HTML prints to PDF
    /// via local Chrome. Paper width/height (mm) and orientation arrive from
    /// the caller per the template metadata, guaranteeing "the preview is
    /// what you get". Before rendering the HTML sanitizes (P1-11): scripts,
    /// embeds and event attributes strip; resource URLs pointing at
    /// private/loopback/metadata addresses answer 400 — an iframe is a
    async fn render_pdf(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: RenderPrintTemplateRequest,
    ) -> Result<RenderPrintTemplateResponse, StatusError> {
        let html = super::print_sanitize::sanitize_print_html(&req.html)
            .map_err(|e| status_error("BAD_REQUEST", e))?;

        // Output chain v2: the render pre-hook. The anchor only exists because
        // printData really passes the backend (v1 carried finished HTML only,
        // the data sat entirely in the frontend). Position is side-channel
        // observation: html is already the authoritative product and the hook's
        // edits do not write back, so the render result is unchanged and the
        // post-sanitize injection surface stays shut.
        let script_log_id = self.invoke_render_hook(&ctx, &req).await;

        let pdf = super::printrender::render_pdf(super::printrender::PrintOptions {
            html,
            paper_width_mm: req.paper_width_mm,
            paper_height_mm: req.paper_height_mm,
            landscape: req.landscape,
            background: req.background,
        })
        .await
        .map_err(|e| status_error("INTERNAL_SERVER_ERROR", e))?;
        let filename = match req.filename.is_empty() {
            true => "print.pdf".to_string(),
            false => format!("{}.pdf", req.filename),
        };
        Ok(RenderPrintTemplateResponse {
            pdf,
            filename,
            script_log_id,
        })
    }

    /// AI one-sentence template generation (M4-1): describe the document's
    /// elements → the LLM produces TemplateData → the guardrails validate and
    /// answer (nothing stored; the frontend previews and confirms, then
    /// Create saves). Reuses the NL-query chain's four pieces: the monthly
    /// AI_TOKENS quota / provider default resolution / a non-streaming call /
    /// usage booking; when the guardrails reject the model product, the raw
    /// output logs (prompt tuning) and the caller gets a 400. The guardrails
    async fn generate_template(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GeneratePrintTemplateRequest,
    ) -> Result<GeneratePrintTemplateResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        let description = req.description.trim();
        if description.is_empty() {
            return Err(status_error("BAD_REQUEST", "description is required"));
        }
        super::llm::check_token_quota(&self.state.db, payload.tenant_id).await?;

        // Provider default resolution (a system-view read over the whole provider table, same doctrine as chat).
        let provider =
            crate::admin::data::repos::AiProviderRepo::new(&self.state.db, Viewer::system())
                .find_default()
                .await?
                .ok_or_else(|| status_error("BAD_REQUEST", "no ai provider configured"))?;
        if provider.is_enabled != Some(true) {
            return Err(status_error("BAD_REQUEST", "ai provider is disabled"));
        }

        // The prompt + one non-streaming call (timeout follows
        // provider.timeout_seconds; the reference fixes the generation face at
        let paper = if req.paper_size.is_empty() {
            "A4"
        } else {
            req.paper_size.as_str()
        };
        let orient = if req.orientation.is_empty() {
            "portrait"
        } else {
            req.orientation.as_str()
        };
        let sys = super::print_generate::build_system_prompt(
            description,
            paper,
            orient,
            &req.resource_key,
        );
        let user = format!("生成一张 {paper} {orient} 模板：{description}");
        let completion = super::llm::chat_completion(
            &provider,
            vec![
                super::llm::ChatMessage {
                    role: "system",
                    content: sys,
                },
                super::llm::ChatMessage {
                    role: "user",
                    content: user,
                },
            ],
        )
        .await
        .map_err(|e| status_error("INTERNAL_SERVER_ERROR", e))?;
        let total_tokens = completion.prompt_tokens + completion.completion_tokens;

        // Structured-output repair (strip fences/chatter) → guardrail validation.
        let extracted = super::print_generate::extract_template_payload(&completion.content);
        let (clean, fields) = match super::print_generate::sanitize_generated_template(&extracted) {
            Ok(ok) => ok,
            Err(err) => {
                tracing::warn!(
                    target: "rushwind.admin.print",
                    error = %err,
                    raw = %super::print_generate::truncate_for_log(&completion.content),
                    "print-generate rejected"
                );
                return Err(status_error("BAD_REQUEST", err));
            }
        };

        // Usage booking (the NL-query doctrine: failure does not block the answer; traceable).
        if total_tokens > 0 {
            if let Err(e) = crate::admin::data::repos::AiUsageLogRepo::new(&self.state.db)
                .insert(crate::admin::data::sys_ai_usage_logs::ActiveModel {
                    tenant_id: Set(Some(payload.tenant_id)),
                    provider_id: Set(Some(provider.id)),
                    user_id: Set(Some(payload.user_id)),
                    model_name: Set(Some(completion.model.clone())),
                    total_tokens: Set(Some(total_tokens)),
                    duration_ms: Set(Some(completion.duration_ms)),
                    created_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                })
                .await
            {
                tracing::warn!(target: "rushwind.admin.print", error = ?e, "print-generate record usage failed");
            }
        }

        Ok(GeneratePrintTemplateResponse {
            payload: clean,
            fields,
            total_tokens,
        })
    }
}

/// Inherent helpers (not part of the generated handler trait).
impl PrintTemplateService {
    /// Fires the render pre-hook and answers the ledger id (empty when the
    /// point is unmounted or the payload degraded). Fail-open throughout: the
    /// caller keeps the PDF no matter what.
    ///
    /// Payload unusable (absent / invalid JSON / oversize) degrades to
    /// "skip", never to a refused print — the same trade as the entity hooks.
    async fn invoke_render_hook(
        &self,
        ctx: &rushwind_http_binding::ctx::RequestContext,
        req: &RenderPrintTemplateRequest,
    ) -> String {
        let runtime = super::ScriptRuntime::new(self.state.clone());
        let point = super::PRINT_RENDER_HOOK_POINT;
        // An unmounted point is the norm — probe before decoding anything.
        if !runtime.is_mounted(point).await {
            return String::new();
        }
        let identity = operator_of(ctx)
            .ok()
            .map(|p| (p.user_id, p.tenant_id, p.username));
        let payload = match super::RenderHookPayload::from_request(
            &req.template_code,
            &req.print_data,
            identity,
        ) {
            Ok(Some(payload)) => payload,
            Ok(None) => return String::new(),
            Err(reason) => {
                tracing::warn!("print render hook skipped: {reason}");
                return String::new();
            }
        };
        let (log_id, err) = runtime.invoke_render_hook(point, &payload).await;
        if let Some(e) = err {
            tracing::warn!("print render hook failed (fail-open): {e}");
        }
        match log_id {
            0 => String::new(),
            id => id.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{ctx, test_state};
    // The handler methods hang off the trait — imported explicitly in the test module.
    use crate::proto::gen::services::PrintTemplateServiceHandlers as _;

    /// Inserts a tenant template row directly (bypassing create's default-fallback face; only the update write gate is tested).
    async fn plant(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        code: &str,
    ) -> crate::data::print_templates::Model {
        crate::data::print_templates::ActiveModel {
            tenant_id: Set(Some(7)),
            name: Set(name.into()),
            code: Set(code.into()),
            payload: Set(Some("{\"v\":1}".into())),
            resource_key: Set(Some("builtin/pick".into())),
            paper_size: Set(Some("A4".into())),
            is_built_in: Set(Some(false)),
            is_enabled: Set(Some(true)),
            sort_order: Set(Some(4)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    /// The update_mask whitelist gate: with only name selected, extra payload
    /// payload/sort_order must not move — a contract-partial payload no
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        let me = ctx(7, 1);
        let db = &state.db;
        let row = plant(db, "出库单", "pick").await;

        svc.update(
            me,
            UpdatePrintTemplateRequest {
                id: row.id,
                data: Some(PrintTemplate {
                    name: Some("出库单改".into()),
                    payload: Some("{\"v\":2}".into()),
                    sort_order: Some(99),
                    ..Default::default()
                }),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["name".into()],
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let fresh = crate::data::print_templates::Entity::find_by_id(row.id)
            .one(db)
            .await
            .unwrap()
            .expect("row survives");
        assert_eq!(fresh.name, "出库单改", "masked field lands");
        assert_eq!(
            fresh.payload.as_deref(),
            Some("{\"v\":1}"),
            "unmasked payload is not writable through the gate"
        );
        assert_eq!(
            fresh.sort_order,
            Some(4),
            "unmasked sort_order is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        let me = ctx(7, 1);
        let db = &state.db;
        let row = plant(db, "对账单", "statement").await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx(7, 1),
            UpdatePrintTemplateRequest {
                id: row.id,
                data: Some(PrintTemplate {
                    name: Some("对账单".into()),
                    ..Default::default()
                }),
                update_mask: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let fresh = crate::data::print_templates::Entity::find_by_id(row.id)
            .one(db)
            .await
            .unwrap()
            .expect("row survives");
        assert_eq!(
            fresh.payload.as_deref(),
            Some("{\"v\":1}"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(
            me,
            UpdatePrintTemplateRequest {
                id: row.id,
                data: Some(PrintTemplate {
                    name: Some("对账单".into()),
                    ..Default::default()
                }),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["payload".into()],
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let fresh = crate::data::print_templates::Entity::find_by_id(row.id)
            .one(db)
            .await
            .unwrap()
            .expect("row survives");
        assert!(
            fresh.payload.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(
            fresh.resource_key.as_deref(),
            Some("builtin/pick"),
            "unmasked resource_key stays put while clearing"
        );
        assert_eq!(
            fresh.name, "对账单",
            "req column (name None) never cleared by the mask"
        );
    }

    // ── output chain v2: the render pre-hook (fail-open, side-channel) ──

    /// Plants a script row mounted on the render point.
    async fn plant_render_script(db: &sea_orm::DatabaseConnection, name: &str) {
        plant_render_script_with(db, name, "function execute() return true end").await;
    }

    async fn plant_render_script_with(db: &sea_orm::DatabaseConnection, name: &str, source: &str) {
        plant_full(
            db,
            name,
            source,
            true,
            0,
            super::super::PRINT_RENDER_HOOK_POINT,
        )
        .await;
    }

    async fn plant_full(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        source: &str,
        enabled: bool,
        priority: i32,
        hook_point: &str,
    ) {
        crate::data::sys_scripts::ActiveModel {
            name: Set(name.into()),
            language: Set(Some("LUA".into())),
            hook_point: Set(Some(hook_point.into())),
            source: Set(Some(source.into())),
            is_enabled: Set(Some(enabled)),
            priority: Set(Some(priority)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
    }

    fn render_req(print_data: &str) -> RenderPrintTemplateRequest {
        RenderPrintTemplateRequest {
            html: "<p>单据</p>".into(),
            paper_width_mm: 210.0,
            paper_height_mm: 297.0,
            template_code: "demo.order".into(),
            print_data: print_data.into(),
            ..Default::default()
        }
    }

    /// Unmounted point is the norm: no ledger row, no id (not a failure).
    #[tokio::test]
    async fn render_hook_unmounted_answers_empty() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        let id = svc
            .invoke_render_hook(&ctx(7, 1), &render_req(r#"{"no":"hook"}"#))
            .await;
        assert!(id.is_empty(), "an unmounted point hands back no id");
        assert_eq!(
            crate::admin::data::repos::ScriptLogRepo::new(&state.db)
                .count()
                .await,
            0
        );
    }

    /// Absent / invalid / oversize printData all skip without a row.
    #[tokio::test]
    async fn render_hook_bad_payload_skips_without_row() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        plant_render_script(&state.db, "should_not_fire").await;
        let me = ctx(7, 1);
        for body in [
            String::new(),
            "{not json".to_string(),
            format!(
                "\"{}\"",
                "x".repeat(super::super::PRINT_RENDER_HOOK_MAX_DATA + 1)
            ),
        ] {
            assert!(svc
                .invoke_render_hook(&me, &render_req(&body))
                .await
                .is_empty());
        }
        assert_eq!(
            crate::admin::data::repos::ScriptLogRepo::new(&state.db)
                .count()
                .await,
            0,
            "degraded payloads leave no ledger row"
        );
    }

    /// A mounted point with a usable payload records the ledger row and hands
    /// its id back for troubleshooting jumps.
    #[tokio::test]
    async fn render_hook_mounted_records_and_returns_id() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        plant_render_script(&state.db, "render_hook_fires").await;

        let id = svc
            .invoke_render_hook(&ctx(7, 1), &render_req(r#"{"orderNo":"SO-1"}"#))
            .await;
        assert!(!id.is_empty(), "a mounted hook hands its ledger id back");

        let row = crate::data::sys_script_logs::Entity::find_by_id(id.parse::<i64>().unwrap())
            .one(&state.db)
            .await
            .unwrap()
            .expect("ledger row exists");
        assert_eq!(row.trigger_type.as_deref(), Some("hook"));
        assert_eq!(
            row.hook_point.as_deref(),
            Some(super::super::PRINT_RENDER_HOOK_POINT)
        );
        assert_eq!(row.success, Some(true));
    }

    /// A failing script is still observation only: the print keeps its id and
    /// the row records the failure (fail-open, never a refused document).
    #[tokio::test]
    async fn render_hook_script_error_is_fail_open() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        plant_render_script_with(&state.db, "boom", "function execute() error('boom') end").await;

        let id = svc
            .invoke_render_hook(&ctx(7, 1), &render_req(r#"{"orderNo":"SO-1"}"#))
            .await;
        assert!(!id.is_empty(), "the ledger row survives a script fault");

        let row = crate::data::sys_script_logs::Entity::find_by_id(id.parse::<i64>().unwrap())
            .one(&state.db)
            .await
            .unwrap()
            .expect("ledger row exists");
        assert_eq!(row.success, Some(false));
        assert!(row.error.unwrap_or_default().contains("boom"));
    }

    /// A `false` return aborts the remaining chain, the reference's
    /// semantics: the second script never runs.
    #[tokio::test]
    async fn render_hook_false_return_stops_the_chain() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        plant_render_script_with(&state.db, "stop", "function execute() return false end").await;
        plant_render_script_with(&state.db, "after", "function execute() error('ran') end").await;

        svc.invoke_render_hook(&ctx(7, 1), &render_req(r#"{"orderNo":"SO-1"}"#))
            .await;

        let rows = crate::data::sys_script_logs::Entity::find()
            .all(&state.db)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "the abort stops the rest of the chain");
        assert_eq!(rows[0].script_name.as_deref(), Some("stop"));
        assert_eq!(rows[0].success, Some(false));
        assert!(rows[0]
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("returned false"));
    }

    /// The hook path is language-agnostic: a JavaScript script gets the same
    /// treatment as a Lua one.
    #[tokio::test]
    async fn render_hook_runs_javascript_scripts() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        crate::data::sys_scripts::ActiveModel {
            name: Set("js_hook".into()),
            language: Set(Some("JAVASCRIPT".into())),
            hook_point: Set(Some(super::super::PRINT_RENDER_HOOK_POINT.into())),
            source: Set(Some(
                "function execute() { return __get_ctx().get('printData').orderNo === 'SO-1'; }"
                    .into(),
            )),
            is_enabled: Set(Some(true)),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();

        let id = svc
            .invoke_render_hook(&ctx(7, 1), &render_req(r#"{"orderNo":"SO-1"}"#))
            .await;
        assert!(!id.is_empty());

        let row = crate::data::sys_script_logs::Entity::find_by_id(id.parse::<i64>().unwrap())
            .one(&state.db)
            .await
            .unwrap()
            .expect("ledger row exists");
        assert_eq!(row.success, Some(true));
    }

    /// A disabled script is mounted but does not run.
    #[tokio::test]
    async fn render_hook_skips_disabled_scripts() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        plant_full(
            &state.db,
            "off",
            "function execute() error('ran') end",
            false,
            0,
            super::super::PRINT_RENDER_HOOK_POINT,
        )
        .await;

        let id = svc
            .invoke_render_hook(&ctx(7, 1), &render_req(r#"{"orderNo":"SO-1"}"#))
            .await;
        assert!(
            id.is_empty(),
            "a point with only disabled scripts is unmounted"
        );
    }

    /// A script mounted on another point does not fire here.
    #[tokio::test]
    async fn render_hook_ignores_other_points() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        plant_full(
            &state.db,
            "elsewhere",
            "function execute() error('ran') end",
            true,
            0,
            "user.before_create",
        )
        .await;

        let id = svc
            .invoke_render_hook(&ctx(7, 1), &render_req(r#"{"orderNo":"SO-1"}"#))
            .await;
        assert!(id.is_empty());
    }

    /// Priority decides the chain order, ascending (the reference's order).
    #[tokio::test]
    async fn render_hook_runs_in_priority_order() {
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };
        plant_full(
            &state.db,
            "later",
            "function execute() error('later') end",
            true,
            10,
            super::super::PRINT_RENDER_HOOK_POINT,
        )
        .await;
        plant_full(
            &state.db,
            "first",
            "function execute() error('first') end",
            true,
            5,
            super::super::PRINT_RENDER_HOOK_POINT,
        )
        .await;

        let id = svc
            .invoke_render_hook(&ctx(7, 1), &render_req(r#"{"orderNo":"SO-1"}"#))
            .await;
        let row = crate::data::sys_script_logs::Entity::find_by_id(id.parse::<i64>().unwrap())
            .one(&state.db)
            .await
            .unwrap()
            .expect("ledger row exists");
        assert_eq!(row.script_name.as_deref(), Some("first"));
    }

    /// End to end through the handler: the hook id rides back on the render
    /// response, and an unmounted point leaves it empty without disturbing
    /// the PDF.
    ///
    /// Skips on a host without a browser (`printrender`'s own lookup order,
    /// mirrored here) so the CI matrix does not need Chrome installed.
    fn has_a_browser() -> bool {
        if let Ok(p) = std::env::var("CHROME_PATH") {
            if !p.trim().is_empty() && std::path::Path::new(p.trim()).exists() {
                return true;
            }
        }
        [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            "/usr/bin/microsoft-edge",
        ]
        .iter()
        .any(|p| std::path::Path::new(p).exists())
    }

    /// Both cases share one test on purpose: `printrender` keeps the browser
    /// in a process-wide `OnceLock` pumped by a spawned task, and each
    /// `#[tokio::test]` builds its own runtime — a second test would inherit
    /// an instance whose pump died with the first runtime.
    #[tokio::test]
    async fn render_pdf_hands_the_hook_id_back() {
        if !has_a_browser() {
            eprintln!("skipped: no browser on this host");
            return;
        }
        let state = test_state().await;
        let svc = PrintTemplateService {
            state: state.clone(),
        };

        // Unmounted first: no id, PDF unaffected.
        let plain = svc
            .render_pdf(ctx(7, 1), render_req(r#"{"orderNo":"SO-1"}"#))
            .await
            .unwrap();
        assert!(plain.pdf.starts_with(b"%PDF"), "a real PDF comes back");
        assert!(plain.script_log_id.is_empty(), "no hook, no id");

        plant_render_script(&state.db, "render_pdf_fires").await;
        let hooked = svc
            .render_pdf(ctx(7, 1), render_req(r#"{"orderNo":"SO-1"}"#))
            .await
            .unwrap();
        assert!(hooked.pdf.starts_with(b"%PDF"));
        assert!(!hooked.script_log_id.is_empty(), "the hook id rides back");
    }
}
