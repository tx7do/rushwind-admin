//! ScriptService and ScriptLogService — //! module / service: script CRUD over
//! `sys_scripts` (TestRun reports UNIMPLEMENTED until the Lua/JS engine
//! phase), and the `sys_script_logs` list/count/purge surface.

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, Set};

use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, require_platform_admin, status_error, AppState, StatusError,
};
use crate::proto::pagination::PagingRequest;
use crate::proto::script::service::v1::{
    test_run_script_request, CountScriptLogsResponse, CountScriptsResponse, CreateScriptRequest,
    DeleteScriptRequest, GetScriptRequest, ListScriptLogsResponse, ListScriptsResponse,
    PurgeScriptLogsRequest, PurgeScriptLogsResponse, Script, ScriptLog, TestRunScriptRequest,
    TestRunScriptResponse, UpdateScriptRequest,
};
use pbjson_types::Empty;

/// Unknown rows read as LUA.
fn language_to_proto(s: &str) -> i32 {
    mapping::script_language_of(s).unwrap_or(0)
}

fn language_to_str(v: i32) -> String {
    mapping::script_language_str(v).unwrap_or("LUA").into()
}

fn script_proto(r: crate::admin::data::sys_scripts::Model) -> Script {
    Script {
        id: Some(r.id),
        name: Some(r.name),
        language: r.language.as_deref().map(language_to_proto),
        hook_point: r.hook_point,
        source: r.source,
        priority: r.priority,
        description: r.description,
        critical: r.critical,
        version: r.version,
        is_enabled: r.is_enabled,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

fn script_log_proto(r: crate::admin::data::sys_script_logs::Model) -> ScriptLog {
    ScriptLog {
        id: Some(r.id),
        script_id: r.script_id,
        script_name: r.script_name,
        language: r.language,
        trigger_type: r.trigger_type,
        hook_point: r.hook_point,
        version: r.version,
        success: r.success,
        duration_ms: r.duration_ms,
        error: r.error,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct ScriptService {
    pub state: Arc<AppState>,
}

impl ScriptService {
    /// Field writes go through the update_mask whitelist gate (field-level
    /// update semantics; no mask = the legacy full-commit). language never
    fn apply_fields(
        a: &mut crate::data::sys_scripts::ActiveModel,
        data: &Script,
        mask: &crate::fieldmask::FieldMask,
    ) {
        crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
        crate::set_masked!(opt mask, a, source, data.source, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, description, data.description, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, priority, data.priority, |v: &i32| Some(*v));
        crate::set_masked!(opt mask, a, is_enabled, data.is_enabled, |v: &bool| Some(
            *v
        ));
        crate::set_masked!(opt mask, a, hook_point, data.hook_point, |v: &String| Some(
            v.clone()
        ));
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::ScriptServiceHandlers for ScriptService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListScriptsResponse, StatusError> {
        let repo = crate::admin::data::repos::ScriptRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListScriptsResponse {
            items: rows.into_iter().map(script_proto).collect(),
            total: total as i64,
        })
    }

    async fn count(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: PagingRequest,
    ) -> Result<CountScriptsResponse, StatusError> {
        Ok(CountScriptsResponse {
            count: crate::admin::data::sys_scripts::Entity::find()
                .count(&self.state.db)
                .await
                .unwrap_or(0) as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetScriptRequest,
    ) -> Result<Script, StatusError> {
        require_platform_admin(&operator_of(&ctx)?, "script management")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::script::service::v1::get_script_request::QueryBy
        );
        let row = crate::admin::data::sys_scripts::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("script"))?;
        Ok(script_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateScriptRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "script management")?;
        let data = crate::admin::state::require_data(req.data)?;
        crate::admin::data::sys_scripts::ActiveModel {
            name: Set(data.name.unwrap_or_default()),
            language: Set(Some(language_to_str(data.language.unwrap_or(0)))),
            hook_point: Set(data.hook_point),
            source: Set(data.source),
            priority: Set(data.priority.or(Some(0))),
            description: Set(data.description),
            critical: Set(data.critical.or(Some(false))),
            version: Set(Some(1)),
            is_enabled: Set(data.is_enabled.or(Some(true))),
            created_by: Set(Some(payload.user_id)),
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
        req: UpdateScriptRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "script management")?;
        let row = crate::admin::data::sys_scripts::Entity::find_by_id(req.id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("script"))?;
        let mut a: crate::admin::data::sys_scripts::ActiveModel = row.into();
        let mut version_bump = false;
        if let Some(data) = &req.data {
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            Self::apply_fields(&mut a, data, &mask);
            // The version increments with source changes: only when the mask
            // selects source and the payload carries a value (outside-the-mask
            version_bump = mask.touches("source") && data.source.is_some();
        }
        crate::stamp_update!(a, payload.user_id);
        if version_bump {
            a.version = Set(Some(a.version.clone().unwrap().unwrap_or(1) + 1));
        }
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteScriptRequest,
    ) -> Result<Empty, StatusError> {
        require_platform_admin(&operator_of(&ctx)?, "script management")?;
        crate::admin::data::sys_scripts::Entity::delete_many()
            .filter(crate::admin::data::sys_scripts::Column::Id.is_in(req.ids))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    /// Runs a saved script (`id`) or an unsaved draft. The engine never
    /// fails the call itself — a script fault comes back as
    /// `success=false` with the message, the same as the reference.
    async fn test_run(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: TestRunScriptRequest,
    ) -> Result<TestRunScriptResponse, StatusError> {
        let (language, name, source) = match req.target {
            Some(test_run_script_request::Target::Id(id)) => {
                let row = crate::admin::data::sys_scripts::Entity::find_by_id(id)
                    .one(&self.state.db)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(|| not_found("script"))?;
                (
                    row.language.unwrap_or_else(|| "LUA".into()),
                    row.name,
                    row.source.unwrap_or_default(),
                )
            }
            Some(test_run_script_request::Target::Draft(draft)) => {
                let name = draft.name.unwrap_or_default();
                if name.trim().is_empty() {
                    return Err(status_error("BAD_REQUEST", "script name is required"));
                }
                let source = draft.source.unwrap_or_default();
                if source.trim().is_empty() {
                    return Err(status_error("BAD_REQUEST", "script source is required"));
                }
                // Validate on the proto value: an unknown enum number would
                // otherwise fall back to LUA through `language_to_str` and a
                // typo'd draft would silently run as Lua.
                let language = match draft.language {
                    Some(v) => match mapping::script_language_str(v) {
                        Some(s) => s.to_string(),
                        None => {
                            return Err(status_error(
                                "BAD_REQUEST",
                                format!("unsupported script language: {v}"),
                            ))
                        }
                    },
                    None => super::script_runtime::vm::LUA.to_string(),
                };
                (language, name, source)
            }
            None => {
                return Err(status_error(
                    "BAD_REQUEST",
                    "target is required (id or draft)",
                ))
            }
        };
        if !super::script_runtime::vm::is_supported(&language) {
            return Err(status_error(
                "BAD_REQUEST",
                format!("unsupported script language: {language}"),
            ));
        }

        // The input map arrives as JSON text per value; anything that is not
        // JSON rides through as a plain string (the reference's fallback).
        let mut input = serde_json::Map::with_capacity(req.input.len());
        for (k, raw) in req.input {
            let value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::String(raw));
            input.insert(k, value);
        }

        let started = std::time::Instant::now();
        let outcome = super::script_runtime::vm::run(&language, &name, &source, &input).await;

        let mut resp = TestRunScriptResponse {
            success: outcome.is_ok(),
            duration_ms: started.elapsed().as_millis() as i64,
            ..Default::default()
        };
        match outcome {
            Ok(run) => {
                resp.context = run.context_json().into_iter().collect();
                if let Some(reason) = run.stop_reason {
                    resp.success = false;
                    resp.error = format!("execution stopped: {reason}");
                }
            }
            Err(e) => resp.error = e,
        }
        Ok(resp)
    }

    async fn list_hook_points(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<crate::proto::script::service::v1::ListHookPointsResponse, StatusError> {
        // The entity-hook registry (module).
        let hook_points = vec![
            "user.before_create",
            "user.after_create",
            "user.before_update",
            "user.after_update",
            "tenant.before_create",
            "tenant.after_create",
            "role.before_update",
            "role.after_update",
            "internal_message.after_create",
            "notification_channel.after_update",
            // Output-chain point: fired explicitly by RenderPdf (side-channel
            // observation, fail-open) — not an entity hook.
            super::script_runtime::PRINT_RENDER_HOOK_POINT,
        ];
        Ok(crate::proto::script::service::v1::ListHookPointsResponse {
            items: hook_points
                .into_iter()
                .map(|name| crate::proto::script::service::v1::HookPoint {
                    name: name.to_string(),
                    description: String::new(),
                    script_count: 0,
                })
                .collect(),
            languages: vec![
                super::script_runtime::vm::LUA.to_string(),
                super::script_runtime::vm::JAVASCRIPT.to_string(),
            ],
        })
    }
}

pub struct ScriptLogService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::ScriptLogServiceHandlers for ScriptLogService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListScriptLogsResponse, StatusError> {
        // ScriptLogRepo owns the newest-first ordering; paged_list applies
        // the PagingRequest slice.
        let repo = crate::admin::data::repos::ScriptLogRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListScriptLogsResponse {
            items: rows.into_iter().map(script_log_proto).collect(),
            total: total as i64,
        })
    }

    async fn count(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: PagingRequest,
    ) -> Result<CountScriptLogsResponse, StatusError> {
        Ok(CountScriptLogsResponse {
            count: crate::admin::data::sys_script_logs::Entity::find()
                .count(&self.state.db)
                .await
                .unwrap_or(0) as i64,
        })
    }

    async fn purge(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PurgeScriptLogsRequest,
    ) -> Result<PurgeScriptLogsResponse, StatusError> {
        let mut query = crate::admin::data::sys_script_logs::Entity::delete_many();
        if let Some(before) = &req.before {
            if let Some(cutoff) = crate::admin::state::ts_to_datetime(before) {
                query =
                    query.filter(crate::admin::data::sys_script_logs::Column::CreatedAt.lt(cutoff));
            }
        }
        let result = query.exec(&self.state.db).await.map_err(db_err)?;
        Ok(PurgeScriptLogsResponse {
            deleted: result.rows_affected,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{ctx_admin, test_state};
    // The handler methods hang off the trait — imported explicitly in the test module.
    use crate::proto::gen::services::ScriptServiceHandlers as _;

    async fn first_row(db: &sea_orm::DatabaseConnection) -> crate::data::sys_scripts::Model {
        crate::data::sys_scripts::Entity::find()
            .one(db)
            .await
            .unwrap()
            .expect("script row")
    }

    /// The update_mask whitelist gate: with only name selected, extra payload
    /// source/priority must not move, and the version does not increment for
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        svc.create(
            me.clone(),
            CreateScriptRequest {
                data: Some(Script {
                    name: Some("审计钩子".into()),
                    source: Some("return 1".into()),
                    priority: Some(0),
                    is_enabled: Some(true),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();
        let row = first_row(db).await;
        assert_eq!(row.version, Some(1), "create starts at version 1");

        svc.update(
            me,
            UpdateScriptRequest {
                id: row.id,
                data: Some(Script {
                    name: Some("审计钩子改".into()),
                    source: Some("return 2".into()),
                    priority: Some(99),
                    is_enabled: Some(false),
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

        let fresh = first_row(db).await;
        assert_eq!(fresh.name, "审计钩子改", "masked field lands");
        assert_eq!(
            fresh.source.as_deref(),
            Some("return 1"),
            "unmasked source is not writable through the gate"
        );
        assert_eq!(
            fresh.priority,
            Some(0),
            "unmasked priority is not writable through the gate"
        );
        assert_eq!(
            fresh.is_enabled,
            Some(true),
            "unmasked is_enabled is not writable through the gate"
        );
        assert_eq!(
            fresh.version,
            Some(1),
            "version does not bump when source is masked out"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        svc.create(
            me.clone(),
            CreateScriptRequest {
                data: Some(Script {
                    name: Some("清理钩子".into()),
                    source: Some("return 0".into()),
                    description: Some("说明".into()),
                    hook_point: Some("user.before_create".into()),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();
        let row = first_row(db).await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx_admin(0, 1, true),
            UpdateScriptRequest {
                id: row.id,
                data: Some(Script {
                    name: Some("清理钩子".into()),
                    ..Default::default()
                }),
                update_mask: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let fresh = first_row(db).await;
        assert_eq!(
            fresh.description.as_deref(),
            Some("说明"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column (a cleared source does not bump the version).
        svc.update(
            me,
            UpdateScriptRequest {
                id: row.id,
                data: Some(Script::default()),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["description".into(), "source".into()],
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let fresh = first_row(db).await;
        assert!(
            fresh.description.is_none(),
            "masked None explicitly clears description"
        );
        assert!(
            fresh.source.is_none(),
            "masked None explicitly clears source"
        );
        assert_eq!(
            fresh.hook_point.as_deref(),
            Some("user.before_create"),
            "unmasked hook_point stays put while clearing"
        );
        assert_eq!(
            fresh.version,
            Some(1),
            "clearing source does not bump the version"
        );
    }

    // ---- test_run ----

    fn draft(language: i32, name: &str, source: &str) -> TestRunScriptRequest {
        TestRunScriptRequest {
            target: Some(test_run_script_request::Target::Draft(Script {
                name: Some(name.into()),
                language: Some(language),
                source: Some(source.into()),
                ..Default::default()
            })),
            ..Default::default()
        }
    }

    async fn plant_script(
        db: &sea_orm::DatabaseConnection,
        name: &str,
        language: &str,
        source: &str,
    ) -> i64 {
        crate::data::sys_scripts::ActiveModel {
            name: Set(name.into()),
            language: Set(Some(language.into())),
            source: Set(Some(source.into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
        .id
    }

    /// A saved script runs by id.
    #[tokio::test]
    async fn test_run_by_id_runs_the_saved_script() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let id = plant_script(
            &state.db,
            "by_id",
            "LUA",
            "function execute() return true end",
        )
        .await;

        let resp = svc
            .test_run(
                ctx_admin(0, 1, true),
                TestRunScriptRequest {
                    target: Some(test_run_script_request::Target::Id(id)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(resp.success);
        assert!(resp.error.is_empty());
    }

    /// An unknown id is a 404, not an engine failure.
    #[tokio::test]
    async fn test_run_by_unknown_id_is_not_found() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let err = svc
            .test_run(
                ctx_admin(0, 1, true),
                TestRunScriptRequest {
                    target: Some(test_run_script_request::Target::Id(4242)),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("not found"));
    }

    /// A draft runs without being saved.
    #[tokio::test]
    async fn test_run_draft_runs_without_saving() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let resp = svc
            .test_run(
                ctx_admin(0, 1, true),
                draft(0, "draft", "function execute() return true end"),
            )
            .await
            .unwrap();
        assert!(resp.success);
        assert_eq!(
            crate::data::sys_scripts::Entity::find()
                .count(&state.db)
                .await
                .unwrap(),
            0,
            "a test run does not persist the draft"
        );
    }

    /// The engine never fails the call: a script fault is `success=false`
    /// with the message, the same as the reference.
    #[tokio::test]
    async fn test_run_reports_a_script_fault_in_band() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let resp = svc
            .test_run(
                ctx_admin(0, 1, true),
                draft(0, "boom", "function execute() error('boom') end"),
            )
            .await
            .unwrap();
        assert!(!resp.success);
        assert!(resp.error.contains("boom"));
    }

    /// A `false` return is a stop, reported with its reason.
    #[tokio::test]
    async fn test_run_false_return_is_a_stop() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let resp = svc
            .test_run(
                ctx_admin(0, 1, true),
                draft(0, "no", "function execute() return false end"),
            )
            .await
            .unwrap();
        assert!(!resp.success);
        assert!(resp.error.contains("returned false"));
    }

    /// `stop` reports its reason and marks the run unsuccessful.
    #[tokio::test]
    async fn test_run_stop_reports_the_reason() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let resp = svc
            .test_run(
                ctx_admin(0, 1, true),
                draft(
                    0,
                    "stop",
                    "function execute() __stop('enough') return true end",
                ),
            )
            .await
            .unwrap();
        assert!(!resp.success);
        assert!(resp.error.contains("enough"));
    }

    /// Input values arrive as JSON text; a non-JSON value falls back to a
    /// plain string, and the script sees both.
    #[tokio::test]
    async fn test_run_decodes_input_and_returns_the_snapshot() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let mut req = draft(
            0,
            "echo",
            r#"
function execute()
  local ctx = __get_ctx()
  local n = ctx.get("n")
  local raw = ctx.get("raw")
  if type(n) ~= "number" or n ~= 7 then error("n not decoded") end
  if raw ~= "plain" then error("raw not a string") end
  ctx.set("sum", n + 1)
  return true
end
"#,
        );
        req.input = [
            ("n".to_string(), "7".to_string()),
            ("raw".to_string(), "plain".to_string()),
        ]
        .into_iter()
        .collect();

        let resp = svc.test_run(ctx_admin(0, 1, true), req).await.unwrap();
        assert!(resp.success, "{}", resp.error);
        assert_eq!(resp.context.get("sum").map(String::as_str), Some("8"));
        assert_eq!(
            resp.context.get("raw").map(String::as_str),
            Some("\"plain\"")
        );
    }

    /// JavaScript drafts run through the same face.
    #[tokio::test]
    async fn test_run_supports_javascript() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let mut req = draft(
            1,
            "js",
            "function execute() { return __get_ctx().get('n') === 3; }",
        );
        req.input = [("n".to_string(), "3".to_string())].into_iter().collect();

        let resp = svc.test_run(ctx_admin(0, 1, true), req).await.unwrap();
        assert!(resp.success, "{}", resp.error);
    }

    /// Missing target / name / source are request errors.
    #[tokio::test]
    async fn test_run_rejects_incomplete_requests() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };

        let err = svc
            .test_run(ctx_admin(0, 1, true), TestRunScriptRequest::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("target is required"));

        let err = svc
            .test_run(ctx_admin(0, 1, true), draft(0, "  ", "return true"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("name is required"));

        let err = svc
            .test_run(ctx_admin(0, 1, true), draft(0, "n", "  "))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("source is required"));
    }

    /// An unsupported language is rejected before any engine starts.
    #[tokio::test]
    async fn test_run_rejects_an_unsupported_language() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        // 9 is outside the generated enum's known values.
        let err = svc
            .test_run(ctx_admin(0, 1, true), draft(9, "py", "print(1)"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unsupported script language"));
    }

    /// A runaway draft is bounded instead of hanging the request.
    #[tokio::test]
    async fn test_run_bounds_a_runaway_script() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let resp = svc
            .test_run(ctx_admin(0, 1, true), draft(0, "spin", "while true do end"))
            .await
            .unwrap();
        assert!(!resp.success);
        assert!(
            resp.error.contains("timed out") || resp.error.contains("quota"),
            "got: {}",
            resp.error
        );
    }

    /// The duration is always stamped, success or not.
    #[tokio::test]
    async fn test_run_stamps_a_duration() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let resp = svc
            .test_run(
                ctx_admin(0, 1, true),
                draft(0, "d", "function execute() return true end"),
            )
            .await
            .unwrap();
        assert!(resp.duration_ms >= 0);
    }

    /// The hook-point list advertises both engines and the render point.
    #[tokio::test]
    async fn list_hook_points_advertises_both_languages() {
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let resp = svc
            .list_hook_points(ctx_admin(0, 1, true), Empty {})
            .await
            .unwrap();
        assert_eq!(
            resp.languages,
            vec!["LUA".to_string(), "JAVASCRIPT".to_string()]
        );
        assert!(resp
            .items
            .iter()
            .any(|p| p.name == super::super::script_runtime::PRINT_RENDER_HOOK_POINT));
        assert!(resp.items.iter().any(|p| p.name == "user.before_create"));
    }

    /// The management face rides the platform-admin gate (the noop-shipped
    /// authz engine leaves the route permission as the only gate otherwise):
    /// a tenant admin is rejected even on the tenant-free read.
    #[tokio::test]
    async fn script_management_requires_platform_admin() {
        use crate::testsupport::ctx_admin;
        let state = test_state().await;
        let svc = ScriptService {
            state: state.clone(),
        };
        let tenant_admin = ctx_admin(1, 9, false);
        assert!(
            svc.get(
                tenant_admin,
                GetScriptRequest {
                    query_by: Some(
                        crate::proto::script::service::v1::get_script_request::QueryBy::Id(1)
                    ),
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "a tenant admin cannot read scripts"
        );
    }
}
