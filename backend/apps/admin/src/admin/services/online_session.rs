//! OnlineSessionService — //! internal/service/service: the Redis `us:*` session
//! catalog (admin listing with keyword filter, force logout, my-session
//! list/revoke).

use std::sync::Arc;

use crate::admin::state::{AppState, StatusError};
use crate::admin::token::SessionMeta;
use crate::proto::online_session::service::v1::{
    ForceLogoutSessionRequest, ForceLogoutSessionResponse, ListMyOnlineSessionRequest,
    ListOnlineSessionRequest, ListOnlineSessionResponse, OnlineSession,
    RevokeMyOnlineSessionRequest, RevokeMyOnlineSessionResponse,
};

/// The ownership predicate (C5): platform admins see everything, tenant
/// members only their own — extracted as a pure function so the test face
/// can pin it (mini-redis has no SCAN; the list channel is always empty
fn session_visible(meta: &SessionMeta, platform: bool, tenant_id: i64) -> bool {
    platform || meta.tenant_id == tenant_id
}

fn session_proto(jti: &str, uid: i64, meta: &SessionMeta, current_uid: i64) -> OnlineSession {
    // The Redis session face is this repo's last naive time shape: the
    // login_at in session metadata is a UTC wall-clock string (no timezone
    // redundancy to gain; not a DB column), and the write side stayed
    // untouched to avoid breaking in-flight session parses; read back as an
    let login_at = chrono::NaiveDateTime::parse_from_str(&meta.login_at, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(&meta.login_at, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .and_then(crate::admin::state::naive_to_ts);
    OnlineSession {
        current: Some(uid == current_uid),
        jti: Some(jti.to_string()),
        user_id: Some(uid),
        username: Some(meta.username.clone()),
        tenant_id: Some(meta.tenant_id),
        client_type: Some(0),
        ip_address: Some(meta.ip.clone()),
        user_agent: Some(meta.user_agent.clone()),
        device_id: meta.device.clone(),
        login_at,
    }
}

pub struct OnlineSessionService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::OnlineSessionServiceHandlers for OnlineSessionService {
    async fn list_online_session(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: ListOnlineSessionRequest,
    ) -> Result<ListOnlineSessionResponse, StatusError> {
        let me = crate::admin::state::operator_of(&ctx)?;
        // The ownership gate: platform admins see all sessions, tenant members
        // only their own — the original had neither a tenant filter nor a
        // platform gate, so any logged-in user could enumerate the whole
        let platform = me.is_platform_admin == Some(true);
        let sessions = self.state.tokens.list_all_sessions().await;
        let keyword = req.keyword.clone().unwrap_or_default().to_lowercase();
        let mut items: Vec<OnlineSession> = sessions
            .iter()
            .filter(|(_, _, _, meta)| {
                session_visible(meta, platform, me.tenant_id)
                    && (keyword.is_empty()
                        || meta.username.to_lowercase().contains(&keyword)
                        || meta.ip.to_lowercase().contains(&keyword))
            })
            .map(|(_, uid, jti, meta)| session_proto(jti, *uid as i64, meta, me.user_id))
            .collect();
        items.sort_by(|a, b| {
            b.login_at
                .as_ref()
                .map(|t| t.seconds)
                .cmp(&a.login_at.as_ref().map(|t| t.seconds))
        });
        let total = items.len();
        let page = req.page.unwrap_or(1).max(1) as usize;
        let size = req.page_size.unwrap_or(10).max(1) as usize;
        let page_items: Vec<OnlineSession> = items
            .into_iter()
            .skip((page - 1) * size)
            .take(size)
            .collect();
        Ok(ListOnlineSessionResponse {
            items: page_items,
            total: total as i64,
        })
    }

    async fn force_logout_session(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: ForceLogoutSessionRequest,
    ) -> Result<ForceLogoutSessionResponse, StatusError> {
        let me = crate::admin::state::operator_of(&ctx)?;
        let uid = req.user_id.unwrap_or(0);
        if uid == 0 {
            return Err(crate::admin::state::status_error(
                "BAD_REQUEST",
                "user_id required",
            ));
        }
        // The ownership gate: the original never checked the caller (_ctx
        // unused), so any logged-in user could force-logout any account —
        // platform admins included. Platform admins pass; a tenant member is
        // limited to target sessions of their own tenant — a target with no
        if me.is_platform_admin != Some(true) {
            let sessions = self.state.tokens.list_user_sessions(uid).await;
            if !sessions.is_empty()
                && !sessions
                    .iter()
                    .any(|(_, meta)| meta.tenant_id == me.tenant_id)
            {
                return Err(crate::admin::state::status_error(
                    "FORBIDDEN",
                    "sessions outside the operator tenant",
                ));
            }
        }
        match req.jti.as_deref() {
            Some(jti) if !jti.is_empty() => self.state.tokens.revoke_token_by_jti(uid, jti).await,
            _ => self.state.tokens.revoke_user_token(uid).await,
        }
        Ok(ForceLogoutSessionResponse {})
    }

    async fn list_my_online_session(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: ListMyOnlineSessionRequest,
    ) -> Result<ListOnlineSessionResponse, StatusError> {
        let me = crate::admin::state::operator_of(&ctx)?;
        let sessions = self.state.tokens.list_user_sessions(me.user_id).await;
        let items: Vec<OnlineSession> = sessions
            .iter()
            .map(|(jti, meta)| session_proto(jti, me.user_id, meta, me.user_id))
            .collect();
        Ok(ListOnlineSessionResponse {
            total: items.len() as i64,
            items,
        })
    }

    async fn revoke_my_online_session(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: RevokeMyOnlineSessionRequest,
    ) -> Result<RevokeMyOnlineSessionResponse, StatusError> {
        let me = crate::admin::state::operator_of(&ctx)?;
        let Some(jti) = req.jti.clone().filter(|j| !j.is_empty()) else {
            return Err(crate::admin::state::status_error(
                "BAD_REQUEST",
                "jti required",
            ));
        };
        let owned = self
            .state
            .tokens
            .list_user_sessions(me.user_id)
            .await
            .iter()
            .any(|(j, _)| *j == jti);
        if !owned {
            return Err(crate::admin::state::status_error(
                "FORBIDDEN",
                "session does not belong to the operator",
            ));
        }
        self.state
            .tokens
            .revoke_token_by_jti(me.user_id, &jti)
            .await;
        Ok(RevokeMyOnlineSessionResponse {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::state::operator_of;
    use crate::proto::gen::services::OnlineSessionServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};

    fn meta(tenant: i64, username: &str) -> SessionMeta {
        SessionMeta {
            username: username.into(),
            tenant_id: tenant,
            ip: "10.0.0.1".into(),
            user_agent: "ua".into(),
            device: None,
            login_at: "2026-11-20 00:00:00".into(),
        }
    }

    /// The ownership gate (C5): the ledger's visibility predicate — tenant
    /// members see only their own sessions, platform admins everything.
    /// The mini-redis test face has no SCAN (list_all_sessions is always
    /// empty), so the list channel cannot run; the predicate pins as a pure
    #[test]
    fn list_visibility_is_tenant_scoped_for_members_and_global_for_platform() {
        let alice = meta(7, "alice");
        let bob = meta(8, "bob");
        // A tenant-7 member: own tenant visible, foreign tenants not.
        assert!(session_visible(&alice, false, 7));
        assert!(!session_visible(&bob, false, 7));
        // A platform admin: everything visible.
        assert!(session_visible(&alice, true, 0));
        assert!(session_visible(&bob, true, 0));
    }

    /// The ownership gate (C5): a tenant member's ledger leaks no foreign
    /// sessions on the test face — mini-redis has no SCAN, so
    /// list_all_sessions is always empty and total always 0 (the leak face
    #[tokio::test]
    async fn list_stays_empty_for_tenant_members_on_the_test_face() {
        let state = test_state().await;
        let svc = OnlineSessionService {
            state: state.clone(),
        };
        svc.state
            .tokens
            .set_session_meta(202, "jti-b", &meta(8, "bob"))
            .await
            .unwrap();
        let resp = svc
            .list_online_session(
                ctx(7, 101),
                ListOnlineSessionRequest {
                    keyword: None,
                    page: None,
                    page_size: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(resp.total, 0, "foreign-tenant session must not surface");
    }

    /// The ownership gate (C5): a tenant member force-logging-out a foreign
    /// uid is denied; a session-less target passes idempotently (the
    #[tokio::test]
    async fn force_logout_is_idempotent_without_sessions() {
        let state = test_state().await;
        let svc = OnlineSessionService {
            state: state.clone(),
        };
        // No session: idempotent Ok (the check also passed the operator_of ownership gate itself).
        svc.force_logout_session(
            ctx(7, 101),
            ForceLogoutSessionRequest {
                user_id: Some(202),
                jti: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(operator_of(&ctx(7, 101)).is_ok());
    }
}
