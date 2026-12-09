//! ScriptRuntime — the non-entity hook seam (the output chain). Entity hooks
//! ride the ent-side before/after mounts; render hooks are called explicitly
//! by a business service at a known position and are **side-channel
//! observation**, not a veto: the product is already formed, the script gets a
//! copy of the render data and its edits do not write back. Execution failures
//! therefore never block the caller's main path.
//!
//! Lua runs through the framework's `rushwind-script-lua` sandbox (see the
//! [`vm`] submodule for the host functions, the sentinel entry call and the
//! instruction budget). JavaScript is not wired yet and reports as much.

pub mod vm;

use std::sync::Arc;

use sea_orm::DatabaseConnection;

use crate::admin::data::repos::{ScriptLogRecord, ScriptLogRepo, ScriptRepo};
use crate::admin::state::AppState;

/// The print-render pre-hook point (a single fixed point: per-resource points
/// buy little — the template identity rides `templateCode` and the script
/// branches on it).
pub const PRINT_RENDER_HOOK_POINT: &str = "print_template.render";

/// Payload ceiling for the render hook, in bytes: script execution is
/// interpreted, so cloning a 100-row JSON wholesale into the context
/// noticeably lengthens the request path. Over the limit **skips the hook**
/// rather than refusing the print (issuing a document beats running a hook);
/// it also does not truncate — a truncated payload would silently hand the
/// script half the data.
pub const PRINT_RENDER_HOOK_MAX_DATA: usize = 1 << 20; // 1 MiB

pub struct ScriptRuntime {
    pub state: Arc<AppState>,
}

impl ScriptRuntime {
    pub fn new(state: Arc<AppState>) -> Self {
        Self { state }
    }

    fn db(&self) -> &DatabaseConnection {
        &self.state.db
    }

    /// Answers whether any enabled script is mounted on the point. An
    /// unmounted point is the norm, so callers use this to skip the whole
    /// payload decode up front.
    pub async fn is_mounted(&self, hook_point: &str) -> bool {
        match ScriptRepo::new(self.db())
            .find_for_hook_point(hook_point)
            .await
        {
            Ok(rows) => !rows.is_empty(),
            Err(e) => {
                tracing::warn!("script hook mount probe failed for {hook_point}: {e}");
                false
            }
        }
    }

    /// Lands one execution ledger row (`trigger=hook`) and answers its id; 0
    /// when nothing was recorded.
    pub async fn log_execution(
        &self,
        hook_point: &str,
        script_name: &str,
        language: &str,
        version: Option<u32>,
        started: std::time::Instant,
        error: Option<&str>,
    ) -> i64 {
        let duration_ms = started.elapsed().as_millis() as i64;
        ScriptLogRepo::new(self.db())
            .record(ScriptLogRecord {
                trigger_type: "hook",
                hook_point,
                script_name,
                language,
                version,
                duration_ms,
                error,
            })
            .await
    }

    /// The render-hook entry: runs the mounted scripts in priority order,
    /// synchronously, and answers the first ledger id (0 when unmounted).
    /// Fail-open by contract — the caller keeps the PDF regardless, so a
    /// failing script only stamps `success=false` on its row.
    ///
    /// A `false` return aborts the remaining scripts, the same as the
    /// reference's chain semantics; it still only stamps the ledger (a render
    /// hook is observation, not a veto).
    pub async fn invoke_render_hook(
        &self,
        hook_point: &str,
        payload: &RenderHookPayload,
    ) -> (i64, Option<String>) {
        let scripts = match ScriptRepo::new(self.db())
            .find_for_hook_point(hook_point)
            .await
        {
            Ok(rows) => rows,
            Err(e) => return (0, Some(format!("hook mount load failed: {e}"))),
        };
        if scripts.is_empty() {
            return (0, None);
        }

        let data = payload.as_map();
        let mut first_id = 0;
        let mut first_err = None;
        for script in scripts {
            let started = std::time::Instant::now();
            let language = script.language.as_deref().unwrap_or("LUA");
            let source = script.source.as_deref().unwrap_or_default();

            let outcome = match language {
                "JAVASCRIPT" => Err("javascript engine not wired yet".to_string()),
                _ => vm::run(&script.name, source, &data).await,
            };

            let id = self
                .log_execution(
                    hook_point,
                    &script.name,
                    language,
                    script.version,
                    started,
                    outcome.as_ref().err().map(String::as_str),
                )
                .await;
            if first_id == 0 {
                first_id = id;
            }
            if let Err(e) = outcome {
                first_err.get_or_insert(e);
                break;
            }
        }
        (first_id, first_err)
    }
}

/// The render-hook payload: template identity, the decoded print data, and
/// the caller's identity (when the request carried one).
#[derive(Debug, Clone)]
pub struct RenderHookPayload {
    pub template_code: String,
    pub print_data: serde_json::Value,
    pub user_id: Option<i64>,
    pub tenant_id: Option<i64>,
    pub username: Option<String>,
}

impl RenderHookPayload {
    /// The script-visible payload map (identity included only when present).
    fn as_map(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("templateCode".into(), self.template_code.clone().into());
        m.insert("printData".into(), self.print_data.clone());
        if let Some(v) = self.user_id {
            m.insert("userId".into(), v.into());
        }
        if let Some(v) = self.tenant_id {
            m.insert("tenantId".into(), v.into());
        }
        if let Some(v) = &self.username {
            m.insert("username".into(), v.clone().into());
        }
        m
    }

    /// Builds the payload from the raw wire fields. Answers the guard
    /// decision: `Ok(None)` means "skip the hook, do not fail the print",
    /// with the reason logged; `Ok(Some)` means run.
    pub fn from_request(
        template_code: &str,
        print_data: &str,
        identity: Option<(i64, i64, String)>,
    ) -> Result<Option<Self>, String> {
        if print_data.is_empty() {
            return Ok(None);
        }
        if print_data.len() > PRINT_RENDER_HOOK_MAX_DATA {
            return Err(format!(
                "printData too large ({} bytes > {})",
                print_data.len(),
                PRINT_RENDER_HOOK_MAX_DATA
            ));
        }
        let decoded: serde_json::Value =
            serde_json::from_str(print_data).map_err(|e| format!("invalid printData json: {e}"))?;
        let (user_id, tenant_id, username) = match identity {
            Some((u, t, n)) => (Some(u), Some(t), Some(n)),
            None => (None, None, None),
        };
        Ok(Some(Self {
            template_code: template_code.to_string(),
            print_data: decoded,
            user_id,
            tenant_id,
            username,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_print_data_skips() {
        assert!(RenderHookPayload::from_request("t", "", None)
            .unwrap()
            .is_none());
    }

    #[test]
    fn invalid_json_is_a_skip_reason() {
        let err = RenderHookPayload::from_request("t", "{not json", None).unwrap_err();
        assert!(err.contains("invalid printData"));
    }

    #[test]
    fn oversize_is_a_skip_reason_and_not_truncated() {
        let big = format!("\"{}\"", "x".repeat(PRINT_RENDER_HOOK_MAX_DATA + 1));
        let err = RenderHookPayload::from_request("t", &big, None).unwrap_err();
        assert!(err.contains("too large"));
    }

    #[test]
    fn payload_carries_identity_and_decoded_data() {
        let p = RenderHookPayload::from_request(
            "demo.order",
            r#"{"orderNo":"SO-1"}"#,
            Some((7, 3, "admin".into())),
        )
        .unwrap()
        .unwrap();
        assert_eq!(p.template_code, "demo.order");
        assert_eq!(p.print_data["orderNo"], "SO-1");
        assert_eq!(p.user_id, Some(7));
        assert_eq!(p.tenant_id, Some(3));
        assert_eq!(p.username.as_deref(), Some("admin"));
    }
}
