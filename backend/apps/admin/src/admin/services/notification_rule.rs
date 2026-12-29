//! NotificationRuleService — event → channel + parameters + audience rule
//! CRUD + test delivery.
//!
//! The table plays both roles by `tenant_id`: 0 = platform routing rule
//! (built-in events resolved by SendDirect), >0 = tenant subscription rule
//! (business events fanned out per rule). The audience columns are the
//! collapsed subscription entity, so this service carries the old
//! subscription validations: the subscribable-event whitelist, the
//! audience↔channel column contract and the tenant-scoped-event gate.
//!
//! A test delivery walks the rule's "rule → channel → ledger" chain: rows
//! that can land do (status honestly marked per the channel's outbound

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, Set};

use crate::admin::data::repos::NotificationChannelRepo;
use crate::admin::data::Viewer;
use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, require_data, require_tenant_or_platform_admin, status_error,
    AppState, StatusError,
};
use crate::proto::notification::service::v1::{
    CreateNotificationRuleRequest, DeleteNotificationRuleRequest, GetNotificationRuleRequest,
    ListNotificationRuleResponse, NotificationRule, TestDispatchNotificationRequest,
    TestDispatchNotificationResponse, UpdateNotificationRuleRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

/// The subscribable events for tenant rules: monitor alerts (fan-out at
/// alert time), platform broadcasts, the tenant-scoped facts riding the
/// daily watermark scan, and the approval-finished event. Transactional
/// events (password reset codes) have their audience fixed by definition —
/// the involved user — and never enter it.
fn subscribable(event_type: &str) -> bool {
    matches!(
        event_type,
        "MONITOR_ALERT"
            | "INTERNAL_MESSAGE"
            | "PLAN_EXPIRING"
            | "QUOTA_EXCEEDED"
            | "APPROVAL_FINISHED"
    )
}

/// The tenant-scoped events: facts that occur for a tenant with a plan and
/// quota — the platform itself (tenant 0) can never trigger them.
fn tenant_scoped(event_type: &str) -> bool {
    matches!(event_type, "PLAN_EXPIRING" | "QUOTA_EXCEEDED")
}

/// The test-dispatch verdict for a rule: a disabled rule (or one with
/// no/unknown channel) skips; a channel whose Rust-side outbound is
/// not ported records FAILED with the honest reason — the same
/// "SMS routes to it = ledger FAILED" acceptance semantics upstream
/// uses for its own unported outbounds.
fn rule_proto(r: crate::admin::data::sys_notification_rules::Model) -> NotificationRule {
    NotificationRule {
        id: Some(r.id),
        event_type: r
            .event_type
            .as_deref()
            .and_then(mapping::notification_event_type_of),
        channel: r
            .channel
            .as_deref()
            .and_then(mapping::notification_channel_kind_of),
        tenant_id: r.tenant_id,
        channel_id: r.channel_id,
        webhook_url: r.webhook_url,
        webhook_secret: None,
        has_webhook_secret: Some(r.webhook_secret.is_some()),
        webhook_sign_style: r.webhook_sign_style,
        webhook_payload_template: r.webhook_payload_template,
        sms_template_code: r.sms_template_code,
        user_ids: r
            .user_ids
            .as_ref()
            .and_then(|j| serde_json::from_value(j.clone()).ok())
            .unwrap_or_default(),
        emails: r
            .emails
            .as_ref()
            .and_then(|j| serde_json::from_value(j.clone()).ok())
            .unwrap_or_default(),
        phones: r
            .phones
            .as_ref()
            .and_then(|j| serde_json::from_value(j.clone()).ok())
            .unwrap_or_default(),
        is_async: r.is_async,
        is_enabled: r.is_enabled,
        remark: r.remark,
        created_by: r.created_by,
        updated_by: r.updated_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Field writes go through the update_mask whitelist gate (field-level/// Field writes go through the update_mask whitelist gate (field-level
/// update semantics; no mask = the legacy if-let-Some full-commit). All
/// nullable columns ride the opt form: selected + None payload = explicit
/// clear; an unmasked None leaves the column alone.
fn apply_fields(
    a: &mut crate::data::sys_notification_rules::ActiveModel,
    data: &NotificationRule,
    mask: &crate::fieldmask::FieldMask,
) -> Result<(), StatusError> {
    // event_type/channel unknown-enum rejection stays in place (a closure
    // cannot short-circuit return Err); the None branch is exactly the
    // set_masked!(opt) shape — selected + None payload = explicit clear.
    if mask.touches("event_type") {
        match data.event_type {
            Some(v) => {
                let s = mapping::notification_event_type_str(v)
                    .ok_or_else(|| status_error("BAD_REQUEST", "unknown event_type"))?;
                a.event_type = Set(Some(s.into()));
            }
            None => {
                if !mask.unrestricted() {
                    a.event_type = Set(None);
                }
            }
        }
    }
    if mask.touches("channel") {
        match data.channel {
            Some(v) => {
                let s = mapping::notification_channel_kind_str(v)
                    .ok_or_else(|| status_error("BAD_REQUEST", "unknown channel"))?;
                a.channel = Set(Some(s.into()));
            }
            None => {
                if !mask.unrestricted() {
                    a.channel = Set(None);
                }
            }
        }
    }
    crate::set_masked!(opt mask, a, is_async, data.is_async, |v: &bool| Some(*v));
    crate::set_masked!(opt mask, a, is_enabled, data.is_enabled, |v: &bool| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, remark, data.remark, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, channel_id, data.channel_id.filter(|id| *id != 0), |v: &i64| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, webhook_url, data.webhook_url, |v: &String| Some(
        v.clone()
    ));
    // The secret is write-only on the wire: an empty payload means "keep
    // the stored one", so it never rides the plain opt clear form. Plaintext
    // in, encrypted at rest (the same envelope the sender decrypts).
    if mask.touches("webhook_secret") {
        if let Some(v) = data
            .webhook_secret
            .as_ref()
            .filter(|s| !s.trim().is_empty())
        {
            a.webhook_secret = Set(Some(crate::admin::crypto::encrypt_if_needed(v)));
        }
    }
    crate::set_masked!(opt mask, a, webhook_sign_style, data.webhook_sign_style, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, webhook_payload_template, data.webhook_payload_template, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, sms_template_code, data.sms_template_code, |v: &String| Some(
        v.clone()
    ));
    // The repeated audiences are JSON columns: an empty list clears, a
    // non-empty one overwrites wholesale (no per-element partials).
    if mask.touches("user_ids") {
        a.user_ids = Set((!data.user_ids.is_empty())
            .then(|| serde_json::to_value(&data.user_ids).expect("serialize user ids")));
    }
    if mask.touches("emails") {
        a.emails = Set((!data.emails.is_empty())
            .then(|| serde_json::to_value(&data.emails).expect("serialize emails")));
    }
    if mask.touches("phones") {
        a.phones = Set((!data.phones.is_empty())
            .then(|| serde_json::to_value(&data.phones).expect("serialize phones")));
    }
    Ok(())
}

/// The audience↔channel column contract: one truth source per row, by
/// channel — INTERNAL → user_ids, EMAIL → emails, SMS → phones, WEBHOOK →
/// webhook_url (or a channel reference). No silent correction: a row that
/// cannot say where it delivers is a save-time rejection, not a
/// dispatch-time surprise. Only tenant rules carry audiences; platform
/// rules are the built-in routing rows and are exempt.
fn validate_rule(data: &NotificationRule, tenant_id: i64) -> Result<(), StatusError> {
    let event = data
        .event_type
        .and_then(mapping::notification_event_type_str)
        .unwrap_or("EVENT_TYPE_UNSPECIFIED");
    let channel = data
        .channel
        .and_then(mapping::notification_channel_kind_str)
        .unwrap_or("CHANNEL_UNSPECIFIED");
    if tenant_id == 0 {
        return Ok(());
    }
    if !subscribable(event) {
        return Err(status_error(
            "BAD_REQUEST",
            format!("event type {event} is not subscribable"),
        ));
    }
    if event == "INTERNAL_MESSAGE" && channel == "INTERNAL" {
        return Err(status_error(
            "BAD_REQUEST",
            "the broadcast already reaches every in-app recipient: subscribe to INTERNAL_MESSAGE via the EMAIL, SMS or WEBHOOK channel instead",
        ));
    }
    if tenant_scoped(event) && tenant_id == 0 {
        return Err(status_error(
            "BAD_REQUEST",
            format!(
                "event type {event} is tenant-scoped: the platform itself (tenant 0) has no plan or quota, so it can never occur for tenant 0"
            ),
        ));
    }
    match channel {
        "INTERNAL" => {
            if data.user_ids.is_empty() {
                return Err(status_error(
                    "BAD_REQUEST",
                    "user_ids is required for the INTERNAL channel",
                ));
            }
        }
        "EMAIL" => {
            if data.emails.is_empty() {
                return Err(status_error(
                    "BAD_REQUEST",
                    "emails is required for the EMAIL channel",
                ));
            }
            for raw in &data.emails {
                let addr = raw.trim();
                let valid = !addr.is_empty()
                    && addr.contains('@')
                    && !addr.contains(' ')
                    && !addr.contains('\t');
                if !valid {
                    return Err(status_error(
                        "BAD_REQUEST",
                        format!("invalid email address [{addr}]"),
                    ));
                }
            }
        }
        "SMS" => {
            if data.phones.is_empty() {
                return Err(status_error(
                    "BAD_REQUEST",
                    "phones is required for the SMS channel",
                ));
            }
        }
        "WEBHOOK" => {
            let has_url = data
                .webhook_url
                .as_deref()
                .map(|u| !u.trim().is_empty())
                .unwrap_or(false);
            if !has_url && data.channel_id.unwrap_or(0) == 0 {
                return Err(status_error(
                    "BAD_REQUEST",
                    "webhook_url (or a channel reference) is required for the WEBHOOK channel",
                ));
            }
        }
        other => {
            return Err(status_error(
                "BAD_REQUEST",
                format!("channel {other} is not supported for rules"),
            ));
        }
    }
    Ok(())
}

/// A WEBHOOK rule may reference a channel row; the reference is validated
/// at save time (the row's enabled state deliberately is not — the fan-out
/// judges that live, per dispatch).
async fn validate_webhook_channel(
    state: &Arc<AppState>,
    payload: &crate::admin::token::UserTokenPayload,
    data: &NotificationRule,
) -> Result<(), StatusError> {
    let channel = data
        .channel
        .and_then(mapping::notification_channel_kind_str)
        .unwrap_or_default();
    let channel_id = data.channel_id.unwrap_or(0);
    if channel != "WEBHOOK" || channel_id == 0 {
        return Ok(());
    }
    let row = NotificationChannelRepo::new(&state.db)
        .get_by_id(channel_id)
        .await?;
    // Strict own-tenancy (channel tenant-ization): a rule references its
    // own tenant's channel rows; the platform view references platform
    // rows. A foreign or cross-scope row answers NotFound.
    if row.tenant_id != Some(payload.tenant_id) {
        return Err(not_found("notification channel"));
    }
    let type_name = row.type_column.as_deref().unwrap_or_default();
    if type_name != "WEBHOOK" {
        return Err(status_error(
            "BAD_REQUEST",
            format!("channel [{channel_id}] is a {type_name} channel, not WEBHOOK"),
        ));
    }
    Ok(())
}

pub struct NotificationRuleService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::NotificationRuleServiceHandlers for NotificationRuleService {
    async fn list_notification_rule(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListNotificationRuleResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "notification rules")?;
        let repo = crate::admin::data::repos::NotificationRuleRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListNotificationRuleResponse {
            items: rows.into_iter().map(rule_proto).collect(),
            total: total as i64,
        })
    }

    async fn get_notification_rule(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetNotificationRuleRequest,
    ) -> Result<NotificationRule, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "notification rules")?;
        if req.id == 0 {
            return Err(status_error("BAD_REQUEST", "id is required"));
        }
        let repo = crate::admin::data::repos::NotificationRuleRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        Ok(rule_proto(repo.get_scoped(req.id).await?))
    }

    async fn create_notification_rule(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateNotificationRuleRequest,
    ) -> Result<NotificationRule, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "notification rules")?;
        let data = require_data(req.data)?;
        validate_rule(&data, payload.tenant_id)?;
        validate_webhook_channel(&self.state, &payload, &data).await?;
        let repo = crate::admin::data::repos::NotificationRuleRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let mut a = crate::admin::data::sys_notification_rules::ActiveModel {
            // Tenant stamping: a tenant admin lands on their own tenant;
            // the platform view (tid 0) creates the platform's own rows.
            tenant_id: Set(Some(payload.tenant_id)),
            created_by: Set(Some(payload.user_id)),
            updated_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked())?;
        let event_type = match &a.event_type {
            Set(v) => v.clone().unwrap_or_default(),
            _ => String::new(),
        };
        if event_type.is_empty() {
            return Err(status_error("BAD_REQUEST", "event_type is required"));
        }
        if payload.tenant_id == 0
            && repo
                .find_platform_by_event_type(&event_type)
                .await?
                .is_some()
        {
            // Platform rules stay one-per-event (the built-in routing map);
            // tenant rules fan out, several per event.
            return Err(status_error("CONFLICT", "event_type already routed"));
        }
        let inserted = a.insert(&self.state.db).await.map_err(db_err)?;
        Ok(rule_proto(inserted))
    }

    async fn update_notification_rule(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateNotificationRuleRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "notification rules")?;
        let data = require_data(req.data)?;
        let repo = crate::admin::data::repos::NotificationRuleRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let row = repo.get_scoped(req.id).await?;
        let tenant_id = row.tenant_id.unwrap_or(0);
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
        // Audience validation judges the would-be record (stored audience +
        // masked changes), so a partial update can neither be falsely
        // rejected by fields it does not carry nor slip through by clearing
        // an audience the mask never selected.
        let mut merged = data.clone();
        if !(mask.unrestricted() || mask.touches("channel")) {
            merged.channel = row
                .channel
                .as_deref()
                .and_then(mapping::notification_channel_kind_of);
        }
        if !(mask.unrestricted() || mask.touches("user_ids")) {
            merged.user_ids = row
                .user_ids
                .as_ref()
                .and_then(|j| serde_json::from_value(j.clone()).ok())
                .unwrap_or_default();
        }
        if !(mask.unrestricted() || mask.touches("emails")) {
            merged.emails = row
                .emails
                .as_ref()
                .and_then(|j| serde_json::from_value(j.clone()).ok())
                .unwrap_or_default();
        }
        if !(mask.unrestricted() || mask.touches("phones")) {
            merged.phones = row
                .phones
                .as_ref()
                .and_then(|j| serde_json::from_value(j.clone()).ok())
                .unwrap_or_default();
        }
        if !(mask.unrestricted() || mask.touches("sms_template_code")) {
            merged.sms_template_code = row.sms_template_code.clone();
        }
        if !(mask.unrestricted() || mask.touches("webhook_url")) {
            merged.webhook_url = row.webhook_url.clone();
        }
        validate_rule(&merged, tenant_id)?;
        validate_webhook_channel(&self.state, &payload, &merged).await?;
        let mut a: crate::admin::data::sys_notification_rules::ActiveModel = row.into();
        // Field writes go through the update_mask whitelist gate (no mask =
        // the legacy full-commit); the platform event_type uniqueness check
        // stays in place — the gate only governs the payload → column write.
        apply_fields(&mut a, &data, &mask)?;
        if tenant_id == 0 {
            if let sea_orm::ActiveValue::Set(v) = &a.event_type {
                let ev = v.clone().unwrap_or_default();
                if !ev.is_empty() {
                    if let Some(other) = repo.find_platform_by_event_type(&ev).await? {
                        if other.id != req.id {
                            return Err(status_error("CONFLICT", "event_type already routed"));
                        }
                    }
                }
            }
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete_notification_rule(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteNotificationRuleRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "notification rules")?;
        let repo = crate::admin::data::repos::NotificationRuleRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        repo.get_scoped(req.id).await?;
        repo.delete_scoped(req.id).await?;
        Ok(Empty {})
    }

    async fn test_dispatch_notification(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: TestDispatchNotificationRequest,
    ) -> Result<TestDispatchNotificationResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "notification rules")?;
        let repo = crate::admin::data::repos::NotificationRuleRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let rule = repo.get_scoped(req.id).await?;
        if !rule.is_enabled.unwrap_or(false) {
            return Err(status_error("BAD_REQUEST", "rule is disabled"));
        }
        // A real delivery (the reference RuleTestNotification semantics): the
        // rule's event type echoes to the route under test, one body exit
        // covers EMAIL/WEBHOOK/SMS; deliberately not naming a channel.
        // WEBHOOK may leave the target empty — the rule's own URL answers.
        let channel = rule.channel.clone().unwrap_or_default();
        let target = req
            .target
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                (channel == "WEBHOOK")
                    .then(|| rule.webhook_url.clone())
                    .flatten()
            })
            .ok_or_else(|| status_error("BAD_REQUEST", "target is required"))?;
        let event_type = rule.event_type.clone().unwrap_or_default();
        let sreq = super::notification_sender::SendRequest {
            target,
            title: "RushWind 路由测试通知".into(),
            content: format!(
                "这是路由规则 [{}] 的测试投递。\n\n被测事件：{}\n触发人：用户 {}",
                rule.id, event_type, payload.user_id
            ),
            channel_id: rule.channel_id.unwrap_or(0),
            event_type,
            params: Default::default(),
        };
        let (_, outcome) = super::notification_sender::deliver_once(
            &self.state.db,
            &channel,
            &sreq,
            payload.user_id,
        )
        .await?;
        Ok(TestDispatchNotificationResponse {
            delivery_id: 0,
            status: mapping::notification_delivery_status_of(outcome.status()).unwrap_or(1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sys_notification_rules as rules;
    use crate::proto::gen::services::NotificationRuleServiceHandlers as _;
    use crate::testsupport::{ctx_admin, test_state};
    use sea_orm::EntityTrait;

    async fn plant(db: &sea_orm::DatabaseConnection, event_type: &str) -> rules::Model {
        rules::ActiveModel {
            event_type: Set(Some(event_type.into())),
            channel: Set(Some("EMAIL".into())),
            is_enabled: Set(Some(true)),
            remark: Set(Some("原始备注".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> rules::Model {
        rules::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(
        id: i64,
        data: NotificationRule,
        paths: &[&str],
    ) -> UpdateNotificationRuleRequest {
        UpdateNotificationRuleRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only remark selected, a payload carrying is_enabled must not move — a
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = NotificationRuleService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "CONTACT_BIND_CODE").await;

        svc.update_notification_rule(
            ctx_admin(0, 9, true),
            update_req(
                row.id,
                NotificationRule {
                    remark: Some("新备注".into()),
                    is_enabled: Some(false),
                    ..Default::default()
                },
                &["remark"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.remark.as_deref(),
            Some("新备注"),
            "masked remark lands"
        );
        assert_eq!(
            fresh.is_enabled,
            Some(true),
            "unmasked is_enabled is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = NotificationRuleService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "CHANNEL_TEST_EMAIL").await;

        // No mask: None leaves the column alone.
        svc.update_notification_rule(
            ctx_admin(0, 9, true),
            UpdateNotificationRuleRequest {
                id: row.id,
                data: Some(NotificationRule {
                    is_enabled: Some(false),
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
        svc.update_notification_rule(
            ctx_admin(0, 9, true),
            update_req(row.id, NotificationRule::default(), &["remark"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.remark.is_none(),
            "masked None explicitly clears the column"
        );
    }
}
