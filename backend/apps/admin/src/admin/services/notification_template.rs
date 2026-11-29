//! NotificationTemplateService — notification template management (platform
//! global): CRUD + trial rendering. The render core [`render_template`] is
//! also the reuse point of the send chain's template_code path; both share
//! one placeholder semantics.
//!
//! Placeholder semantics (verbatim with the reference):
//!   - an unrecognized placeholder → 400 naming it: silently rendering an
//!     empty string would let a misspelled variable name surface at the peer
//!     and invert the troubleshooting direction;
//!   - an unclosed `{{` → kept verbatim (a JSON fragment inside a template
//!     body is a legitimate need);
//!   - values are never escaped: template output is plain text (email
//!     bodies / in-app message bodies), not JSON.

use std::collections::BTreeMap;
use std::sync::Arc;

use sea_orm::ActiveModelTrait;
use sea_orm::Set;

use crate::admin::state::{
    db_err, not_found, operator_of, require_data, status_error, AppState, StatusError,
};
use crate::proto::notification::service::v1::{
    CreateNotificationTemplateRequest, DeleteNotificationTemplateRequest,
    GetNotificationTemplateRequest, ListNotificationTemplateResponse, NotificationTemplate,
    RenderNotificationTemplateRequest, RenderNotificationTemplateResponse,
    UpdateNotificationTemplateRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

fn template_proto(
    r: crate::admin::data::sys_notification_templates::Model,
) -> NotificationTemplate {
    NotificationTemplate {
        id: Some(r.id),
        name: r.name,
        code: r.code,
        title_template: r.title_template,
        content_template: r.content_template,
        is_enabled: r.is_enabled,
        remark: r.remark,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Field writes go through the update_mask whitelist gate (field-level
/// update semantics; no mask = the legacy if-let-Some full-commit). All
/// nullable columns ride the opt form: selected + None payload = explicit
fn apply_fields(
    a: &mut crate::data::sys_notification_templates::ActiveModel,
    data: &NotificationTemplate,
    mask: &crate::fieldmask::FieldMask,
) {
    crate::set_masked!(opt mask, a, name, data.name, |v: &String| Some(v.clone()));
    crate::set_masked!(opt mask, a, code, data.code, |v: &String| Some(v.clone()));
    crate::set_masked!(opt mask, a, title_template, data.title_template, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(
        opt mask,
        a,
        content_template,
        data.content_template,
        |v: &String| Some(v.clone())
    );
    crate::set_masked!(opt mask, a, is_enabled, data.is_enabled, |v: &bool| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, remark, data.remark, |v: &String| Some(
        v.clone()
    ));
}

pub struct NotificationTemplateService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::NotificationTemplateServiceHandlers
    for NotificationTemplateService
{
    /// The template list (paged, contains search).
    async fn list_notification_template(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListNotificationTemplateResponse, StatusError> {
        let repo = crate::admin::data::repos::NotificationTemplateRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListNotificationTemplateResponse {
            items: rows.into_iter().map(template_proto).collect(),
            total: total as i64,
        })
    }

    /// Template detail: id first, then code (the sender's reference anchor).
    async fn get_notification_template(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetNotificationTemplateRequest,
    ) -> Result<NotificationTemplate, StatusError> {
        let repo = crate::admin::data::repos::NotificationTemplateRepo::new(&self.state.db);
        let id = match &req.query_by {
            Some(crate::proto::notification::service::v1::get_notification_template_request::QueryBy::Id(id)) => *id,
            Some(crate::proto::notification::service::v1::get_notification_template_request::QueryBy::Code(code)) => {
                let row = repo
                    .get_by_code(code)
                    .await?
                    .ok_or_else(|| not_found("notification template"))?;
                return Ok(template_proto(row));
            }
            None => 0,
        };
        if id != 0 {
            return Ok(template_proto(repo.get_by_id(id as i64).await?));
        }
        Err(status_error("BAD_REQUEST", "id or code is required"))
    }

    /// Creates a template. code is globally unique (the sender's reference
    /// anchor); a conflict answers 409. No "empty-variable-set trial render":
    async fn create_notification_template(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateNotificationTemplateRequest,
    ) -> Result<NotificationTemplate, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let repo = crate::admin::data::repos::NotificationTemplateRepo::new(&self.state.db);
        if let Some(code) = data.code.as_deref().filter(|c| !c.is_empty()) {
            if repo.get_by_code(code).await?.is_some() {
                return Err(status_error("CONFLICT", "template code already exists"));
            }
        }
        let mut a = crate::admin::data::sys_notification_templates::ActiveModel {
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked());
        if let sea_orm::ActiveValue::Set(v) = &a.is_enabled {
            if v.is_none() {
                a.is_enabled = Set(Some(true));
            }
        } else {
            a.is_enabled = Set(Some(true));
        }
        let inserted = a.insert(&self.state.db).await.map_err(db_err)?;
        Ok(template_proto(inserted))
    }

    /// Updates a template (the body {data:{...}, updateMask?}): field writes
    /// pass the update_mask whitelist gate — with a mask only selected
    /// fields move (Some writes, None clears); no mask = the legacy
    /// full-commit. The code-uniqueness conflict check stays in place (the
    async fn update_notification_template(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateNotificationTemplateRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let repo = crate::admin::data::repos::NotificationTemplateRepo::new(&self.state.db);
        let row = repo.get_by_id(req.id).await?;
        if let Some(code) = data.code.as_deref().filter(|c| !c.is_empty()) {
            if let Some(other) = repo.get_by_code(code).await? {
                if other.id != req.id {
                    return Err(status_error("CONFLICT", "template code already exists"));
                }
            }
        }
        let mut a: crate::data::sys_notification_templates::ActiveModel = row.into();
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
        apply_fields(&mut a, &data, &mask);
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    /// Deletes a template.
    async fn delete_notification_template(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteNotificationTemplateRequest,
    ) -> Result<Empty, StatusError> {
        let repo = crate::admin::data::repos::NotificationTemplateRepo::new(&self.state.db);
        repo.get_by_id(req.id).await?;
        repo.delete_by_id(req.id).await?;
        Ok(Empty {})
    }

    /// Trial render: whatever variables were given is what renders; the
    /// template referencing a placeholder outside the set → 400 naming it
    async fn render_notification_template(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: RenderNotificationTemplateRequest,
    ) -> Result<RenderNotificationTemplateResponse, StatusError> {
        let repo = crate::admin::data::repos::NotificationTemplateRepo::new(&self.state.db);
        let tpl = repo.get_by_id(req.id).await?;
        let vars: BTreeMap<String, String> = req.variables.into_iter().collect();

        let title = render_template(&tpl.title_template.unwrap_or_default(), &vars)
            .map_err(|e| status_error("BAD_REQUEST", format!("render title failed: {e}")))?;
        let content = render_template(&tpl.content_template.unwrap_or_default(), &vars)
            .map_err(|e| status_error("BAD_REQUEST", format!("render content failed: {e}")))?;

        Ok(RenderNotificationTemplateResponse { title, content })
    }
}

/// Renders a `{{var}}` placeholder template: a single scan, each placeholder
/// name looked up in the variable set. An empty set still checks "does it
pub fn render_template(template: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    if template.is_empty() {
        return Ok(String::new());
    }
    if vars.is_empty() {
        if let Some(start) = template.find("{{") {
            let rest = &template[start..];
            if let Some(end_rel) = rest.find("}}") {
                let name = rest[2..end_rel].trim();
                if !name.is_empty() {
                    return Err(format!("placeholder {{{{{name}}}}} has no value"));
                }
            }
        }
        return Ok(template.to_string());
    }

    let mut out = String::with_capacity(template.len() + 64);
    let mut rest = template;
    loop {
        let Some(start) = rest.find("{{") else {
            out.push_str(rest);
            break;
        };
        let after = &rest[start..];
        let Some(end_rel) = after.find("}}") else {
            // An unclosed {{ stays verbatim
            out.push_str(rest);
            break;
        };
        let name = after[2..end_rel].trim();
        out.push_str(&rest[..start]);
        if name.is_empty() {
            // An empty {{ }} placeholder stays verbatim
            out.push_str(&after[..end_rel + 2]);
        } else {
            let value = vars
                .get(name)
                .ok_or_else(|| format!("placeholder {{{{{name}}}}} has no value"))?;
            out.push_str(value);
        }
        rest = &after[end_rel + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sys_notification_templates as templates;
    use crate::proto::gen::services::NotificationTemplateServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::{EntityTrait, Set};

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    async fn plant(db: &sea_orm::DatabaseConnection, name: &str, code: &str) -> templates::Model {
        templates::ActiveModel {
            name: Set(Some(name.into())),
            code: Set(Some(code.into())),
            title_template: Set(Some("[RushWind] {{title}}".into())),
            content_template: Set(Some("正文 {{code}}".into())),
            is_enabled: Set(Some(true)),
            remark: Set(Some("原始备注".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> templates::Model {
        templates::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(
        id: i64,
        data: NotificationTemplate,
        paths: &[&str],
    ) -> UpdateNotificationTemplateRequest {
        UpdateNotificationTemplateRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only name selected, a payload carrying remark/is_enabled must not
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = NotificationTemplateService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "旧模板", "tpl_old").await;

        svc.update_notification_template(
            ctx(0, 9),
            update_req(
                row.id,
                NotificationTemplate {
                    name: Some("新模板".into()),
                    remark: Some("越权备注".into()),
                    is_enabled: Some(false),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name.as_deref(), Some("新模板"), "masked name lands");
        assert_eq!(
            fresh.remark.as_deref(),
            Some("原始备注"),
            "unmasked remark is not writable through the gate"
        );
        assert_eq!(
            fresh.is_enabled,
            Some(true),
            "unmasked is_enabled untouched"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = NotificationTemplateService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "模板", "tpl_demo").await;

        // No mask: None leaves the column alone.
        svc.update_notification_template(
            ctx(0, 9),
            UpdateNotificationTemplateRequest {
                id: row.id,
                data: Some(NotificationTemplate {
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
            fresh.remark.as_deref(),
            Some("原始备注"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update_notification_template(
            ctx(0, 9),
            update_req(row.id, NotificationTemplate::default(), &["remark"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.remark.is_none(),
            "masked None explicitly clears the column"
        );
    }

    #[test]
    fn render_replaces_known_placeholders() {
        let v = vars(&[("user", "杨"), ("code", "4821")]);
        assert_eq!(
            render_template("你好 {{user}}，验证码 {{code}}", &v).unwrap(),
            "你好 杨，验证码 4821"
        );
        // The same placeholder appearing multiple times
        assert_eq!(render_template("{{user}}/{{user}}", &v).unwrap(), "杨/杨");
    }

    #[test]
    fn render_unknown_placeholder_errors_with_name() {
        let v = vars(&[("a", "1")]);
        let err = render_template("x {{b}} y", &v).unwrap_err();
        assert!(
            err.contains("{{b}}"),
            "error must name the placeholder: {err}"
        );
        // An empty variable set errors too (the syntax-trial-render path)
        assert!(render_template("x {{b}} y", &vars(&[])).is_err());
    }

    #[test]
    fn render_keeps_unclosed_and_empty_placeholders() {
        let v = vars(&[("a", "1")]);
        // Unclosed {{ stays verbatim (a JSON fragment in the body is a legal
        // need; without a matching }} the whole segment outputs verbatim)
        assert_eq!(
            render_template("json {\"k\": \"{{a\"", &v).unwrap(),
            "json {\"k\": \"{{a\""
        );
        assert_eq!(render_template("x {{a y", &v).unwrap(), "x {{a y");
        // An empty {{ }} placeholder stays verbatim
        assert_eq!(render_template("{{ }} rest", &v).unwrap(), "{{ }} rest");
        // An empty template → an empty string
        assert_eq!(render_template("", &v).unwrap(), "");
    }
}
