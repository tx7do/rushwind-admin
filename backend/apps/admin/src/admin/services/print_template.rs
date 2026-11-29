//! PrintTemplateService — print-template management + server-side PDF
//! rendering. The schema stores in the payload column (JSON verbatim),
//! pass-through only — same doctrine as BI dashboards. RenderPdf takes the
//! frontend kernel's FINAL document HTML (pagination and millimeter layout
//! all happen in the frontend); this service performs only the HTML → PDF
//! step (see [`super::printrender`]) — the backend never re-flows or
//! understands templates; paper width/height and orientation arrive from
//! the caller per the template metadata, guaranteeing "the preview is what
//! you get".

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
            Viewer::from_ctx(&ctx),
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
            Viewer::from_ctx(&ctx),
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
            Viewer::from_ctx(&ctx),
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
            Viewer::from_ctx(&ctx),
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
            Viewer::from_ctx(&ctx),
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
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: RenderPrintTemplateRequest,
    ) -> Result<RenderPrintTemplateResponse, StatusError> {
        let html = super::print_sanitize::sanitize_print_html(&req.html)
            .map_err(|e| status_error("BAD_REQUEST", e))?;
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
        Ok(RenderPrintTemplateResponse { pdf, filename })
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
}
