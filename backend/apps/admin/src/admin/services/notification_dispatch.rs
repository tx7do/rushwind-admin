//! The notification dispatch engine — the domain's single outbound seam.
//!
//! `send_direct` is the one door every producer walks through: template
//! render (when a `template_code` is cited) → route resolution
//! (`sys_notification_rules`, an explicit channel always wins) → a
//! SENDING ledger row with the masked target → the channel dial → the
//! status write-back. The INTERNAL channel is dispatched natively here
//! (an internal-message recipient row + a best-effort SSE push), so the
//! engine, not the channel registry, owns that branch.
//!
//! On top of the seam sit the rule fan-outs: supplementary
//! delivery lists that re-send one copy per recipient after the
//! producer's own delivery. They are strictly additive and fail-open —
//! no rule rows means behavior identical to the feature being
//! off, and one tenant's broken SMTP never blocks another tenant's
//! webhook (per-row isolation; within a row the first error stops the
//! loop: the recipients usually share one root cause, dialing it N times
//! only duplicates the error).

use std::collections::BTreeMap;
use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::data::repos::{NotificationRuleRepo, NotificationTemplateRepo};
use crate::admin::data::{
    sys_notification_deliveries as ledger, sys_notification_preferences as prefs,
    sys_notification_rules as rules, sys_users,
};
use crate::admin::mailtext::{locale_of_tag, Locale, DEFAULT_LOCALE};
use crate::admin::services::notification_sender::{self, SendRequest};
use crate::admin::state::{db_err, status_error, AppState, StatusError};

/// Async-dispatch retry budget (the reference constant triple: max retry
/// 3, max attempts retry+1). The async worker increments `attempts`
/// before each dial; the budget-exhausted row is marked FAILED and the
/// job stops retrying.
const DISPATCH_MAX_RETRY: u32 = 3;
const DISPATCH_MAX_ATTEMPTS: u32 = DISPATCH_MAX_RETRY + 1;

/// The quota-rejection notice cooldown: one notice per tenant × quota
/// type per 24h (both cooldown layers share this TTL).
const QUOTA_NOTIFY_COOLDOWN_SECS: i64 = 24 * 60 * 60;

/// One delivery intent through the seam. The body is fully rendered by
/// the caller (or the cited template) before the ledger row exists — the
/// async payload carries the rendered result, so retries never re-parse
/// a template.
pub struct DirectSend<'a> {
    /// The EventType enum name (e.g. `MONITOR_ALERT`) — the ledger's
    /// classification and the route-rule lookup key.
    pub event_type: &'a str,
    /// Explicit channel enum name; `None` = the event's route rule picks.
    /// An explicit channel is a complete decision only for *which* channel
    /// — async-ness still follows the rule row when one is enabled.
    pub channel: Option<&'a str>,
    /// An explicit channel-config id; 0 = channel policy picks.
    pub channel_id: i64,
    /// EMAIL address / WEBHOOK URL / INTERNAL recipient's decimal user id.
    pub target: String,
    pub title: String,
    pub content: String,
    /// Ledger classification only (INTERNAL rows also dispatch to them).
    pub recipient_user_id: Option<i64>,
    /// The acting user; system-initiated sends leave 0.
    pub operator_user_id: i64,
    /// The business object this delivery belongs to (per-event meaning;
    /// INTERNAL requires it — the recipient row must attach to something).
    pub related_id: i64,
    /// Idempotence anchor; blank = the server mints a UUIDv4.
    pub request_id: Option<String>,
    pub template_code: Option<String>,
    pub template_vars: BTreeMap<String, String>,
    /// Channel-native params (SMS consumes `code` for the provider template).
    pub params: BTreeMap<String, String>,
}

/// The seam's verdict: the ledger row id plus the delivery status name.
pub struct SendOutcome {
    pub delivery_id: i64,
    pub status: &'static str,
}

/// The resolved route: which channel, sync or queued.
struct DispatchRoute {
    channel: String,
    is_async: bool,
}

/// Target masking for the ledger: INTERNAL stores the user id verbatim
/// (it is an id, not an address); an email keeps its first local char
/// plus the domain; anything else keeps the last four characters. The
/// ledger must stay queryable without becoming a second plaintext
/// address collection point.
pub fn mask_target(channel: &str, target: &str) -> String {
    if channel == "INTERNAL" {
        return target.to_string();
    }
    if let Some(at) = target.rfind('@') {
        if at > 0 && at < target.len() - 1 {
            let local = &target[..at];
            let first = local.chars().next().map(String::from).unwrap_or_default();
            return format!("{first}***{}", &target[at..]);
        }
    }
    if target.len() <= 4 {
        return "****".to_string();
    }
    format!("****{}", &target[target.len() - 4..])
}

/// The idempotence anchor: caller-supplied non-blank wins, otherwise a
/// fresh UUIDv4.
fn resolve_request_id(request_id: Option<&str>) -> String {
    match request_id.map(str::trim) {
        Some(v) if !v.is_empty() => v.to_string(),
        _ => uuid::Uuid::new_v4().to_string(),
    }
}

/// Route resolution: the event's rule row answers "which channel, sync or
/// async" on every call (no cache — a rule edit must land on the next
/// send). An unspecified incoming channel defers to the rule; an explicit
/// one overrides the rule's channel but not its async-ness. A missing or
/// disabled rule plus an explicit channel is still a complete decision;
/// with no channel at all it is a configuration error, not a silent drop.
async fn resolve_route(
    db: &sea_orm::DatabaseConnection,
    event_type: &str,
    channel: Option<&str>,
) -> Result<DispatchRoute, StatusError> {
    let rule = NotificationRuleRepo::new(db, crate::admin::data::Viewer::system())
        .find_platform_by_event_type(event_type)
        .await?;
    match rule {
        Some(row) if row.is_enabled.unwrap_or(false) => {
            let ch = match channel {
                Some(c) => c.to_string(),
                None => row.channel.clone().unwrap_or_default(),
            };
            Ok(DispatchRoute {
                channel: ch,
                is_async: row.is_async.unwrap_or(false),
            })
        }
        _ => match channel {
            Some(c) => Ok(DispatchRoute {
                channel: c.to_string(),
                is_async: false,
            }),
            None => Err(status_error(
                "BAD_REQUEST",
                format!(
                    "no enabled channel routing rule for event type {event_type}: configure it on the notification-rules page"
                ),
            )),
        },
    }
}

/// Template application: the cited row must exist and be enabled, and
/// every referenced placeholder must carry a value — a partial render
/// would send a body the sender never approved.
async fn apply_template(
    db: &sea_orm::DatabaseConnection,
    req: &mut DirectSend<'_>,
) -> Result<(), StatusError> {
    let code = req
        .template_code
        .as_deref()
        .filter(|c| !c.is_empty())
        .ok_or_else(|| status_error("BAD_REQUEST", "template_code is required"))?;
    let tpl = NotificationTemplateRepo::new(db).get_by_code(code).await?;
    let tpl = tpl.ok_or_else(|| {
        status_error(
            "BAD_REQUEST",
            format!("notification template {code:?} not found"),
        )
    })?;
    if !tpl.is_enabled.unwrap_or(false) {
        return Err(status_error(
            "BAD_REQUEST",
            format!("notification template {code:?} is disabled"),
        ));
    }
    let title = crate::admin::services::notification_template::render_template(
        tpl.title_template.as_deref().unwrap_or_default(),
        &req.template_vars,
    )
    .map_err(|e| {
        status_error(
            "BAD_REQUEST",
            format!("render template {code:?} title: {e}"),
        )
    })?;
    let content = crate::admin::services::notification_template::render_template(
        tpl.content_template.as_deref().unwrap_or_default(),
        &req.template_vars,
    )
    .map_err(|e| {
        status_error(
            "BAD_REQUEST",
            format!("render template {code:?} content: {e}"),
        )
    })?;
    req.title = title;
    req.content = content;
    Ok(())
}

/// The seam. Returns the ledger id and the final (sync) or pending
/// (async) status; errors carry the raw reason — the test-dispatch face
/// surfaces them to the administrator verbatim.
pub async fn send_direct(
    state: &Arc<AppState>,
    mut req: DirectSend<'_>,
) -> Result<SendOutcome, StatusError> {
    if req.target.trim().is_empty() {
        return Err(status_error(
            "BAD_REQUEST",
            "notification target is required",
        ));
    }
    // Template render happens before the ledger row: the async payload
    // carries the rendered result, and the ledger's title/content match
    // the bytes actually sent.
    if req.template_code.as_deref().is_some_and(|c| !c.is_empty()) {
        apply_template(&state.db, &mut req).await?;
    }
    if req.title.trim().is_empty() || req.content.trim().is_empty() {
        return Err(status_error(
            "BAD_REQUEST",
            "notification title and content are required",
        ));
    }

    let route = resolve_route(&state.db, req.event_type, req.channel).await?;
    let channel = route.channel.clone();

    let now = crate::admin::data::now();
    let row = ledger::ActiveModel {
        event_type: Set(Some(req.event_type.to_string())),
        channel: Set(Some(channel.clone())),
        channel_id: Set((req.channel_id != 0).then_some(req.channel_id)),
        recipient_user_id: Set(req.recipient_user_id),
        related_id: Set((req.related_id != 0).then_some(req.related_id)),
        request_id: Set(Some(resolve_request_id(req.request_id.as_deref()))),
        target: Set(Some(mask_target(&channel, &req.target))),
        status: Set(Some("SENDING".into())),
        created_by: Set((req.operator_user_id != 0).then_some(req.operator_user_id)),
        created_at: Set(Some(now)),
        updated_at: Set(Some(now)),
        ..Default::default()
    }
    .insert(&state.db)
    .await
    .map_err(db_err)?;
    let delivery_id = row.id;

    if channel == "INTERNAL" {
        return deliver_internal(state, delivery_id, &req).await;
    }

    if route.is_async {
        if let Some(outcome) = dispatch_async(state, delivery_id, &channel, &req).await {
            return Ok(outcome);
        }
        // Enqueue failure falls through to the inline dial (the reference
        // fallback: losing the queue must not lose the notification).
    }

    deliver_sync(state, delivery_id, &channel, &req).await
}

/// The INTERNAL branch: attach the recipient to the referenced message
/// (`related_id`), stamping the row with the recipient's own tenant, and
/// push the SSE notice unless the user's quiet window suppresses it.
/// The ledger concludes SENT once the row is in (the push is best-effort).
async fn deliver_internal(
    state: &Arc<AppState>,
    delivery_id: i64,
    req: &DirectSend<'_>,
) -> Result<SendOutcome, StatusError> {
    let result = if req.related_id == 0 {
        Err("internal message delivery requires related_id: the sys_internal_messages row to attach this recipient to".to_string())
    } else {
        match req
            .recipient_user_id
            .filter(|id| *id != 0)
            .ok_or_else(|| "internal message delivery requires recipient_user_id".to_string())
        {
            Ok(recipient) => send_internal_notification(
                state,
                req.related_id,
                recipient,
                req.operator_user_id,
                &req.title,
                &req.content,
            )
            .await
            .map(|_| ())
            .map_err(|e| e.message),
            Err(reason) => Err(reason),
        }
    };

    let now = crate::admin::data::now();
    match result {
        Ok(()) => {
            let mut a: ledger::ActiveModel = ledger::Entity::find_by_id(delivery_id)
                .one(&state.db)
                .await
                .map_err(db_err)?
                .ok_or_else(|| crate::admin::state::not_found("notification delivery"))?
                .into();
            a.status = Set(Some("SENT".into()));
            a.attempts = Set(Some(1));
            a.sent_at = Set(Some(now));
            a.updated_at = Set(Some(now));
            a.update(&state.db).await.map_err(db_err)?;
            Ok(SendOutcome {
                delivery_id,
                status: "SENT",
            })
        }
        Err(reason) => {
            let mut a: ledger::ActiveModel = ledger::Entity::find_by_id(delivery_id)
                .one(&state.db)
                .await
                .map_err(db_err)?
                .ok_or_else(|| crate::admin::state::not_found("notification delivery"))?
                .into();
            a.status = Set(Some("FAILED".into()));
            a.attempts = Set(Some(1));
            a.last_error = Set(Some(reason));
            a.updated_at = Set(Some(now));
            a.update(&state.db).await.map_err(db_err)?;
            Ok(SendOutcome {
                delivery_id,
                status: "FAILED",
            })
        }
    }
}

/// The synchronous dial for EMAIL/WEBHOOK/SMS: one genuine attempt,
/// `attempts = 1`, the verdict written straight back.
async fn deliver_sync(
    state: &Arc<AppState>,
    delivery_id: i64,
    channel: &str,
    req: &DirectSend<'_>,
) -> Result<SendOutcome, StatusError> {
    let outcome = notification_sender::send(
        &state.db,
        channel,
        &SendRequest {
            target: req.target.clone(),
            title: req.title.clone(),
            content: req.content.clone(),
            channel_id: req.channel_id,
            event_type: req.event_type.to_string(),
            params: req.params.clone(),
        },
    )
    .await;
    write_back_outcome(state, delivery_id, &outcome).await?;
    Ok(SendOutcome {
        delivery_id,
        status: outcome.status(),
    })
}

/// The ledger write-back for a dialed attempt: SENT (with `sent_at`),
/// FAILED (with the reason), or SKIPPED (a configuration-class reason —
/// nothing went out).
async fn write_back_outcome(
    state: &Arc<AppState>,
    delivery_id: i64,
    outcome: &notification_sender::Outcome,
) -> Result<(), StatusError> {
    let now = crate::admin::data::now();
    let mut a: ledger::ActiveModel = ledger::Entity::find_by_id(delivery_id)
        .one(&state.db)
        .await
        .map_err(db_err)?
        .ok_or_else(|| crate::admin::state::not_found("notification delivery"))?
        .into();
    a.status = Set(Some(outcome.status().into()));
    a.attempts = Set(Some(1));
    if let Some(error) = outcome.error() {
        a.last_error = Set(Some(error.to_string()));
    }
    if let notification_sender::Outcome::Sent { channel_id } = outcome {
        if *channel_id != 0 {
            a.channel_id = Set(Some(*channel_id));
        }
        a.sent_at = Set(Some(now));
    }
    a.updated_at = Set(Some(now));
    a.update(&state.db).await.map_err(db_err)?;
    Ok(())
}

/// The async enqueue: precheck the channel config synchronously (a
/// misconfigured row fails fast with the reason, not after a queue
/// round-trip; a configuration-class reason is a SKIPPED — nothing was
/// ever dialed), then push the job. `None` = the queue was unreachable —
/// the caller falls back to the inline dial.
async fn dispatch_async(
    state: &Arc<AppState>,
    delivery_id: i64,
    channel: &str,
    req: &DirectSend<'_>,
) -> Option<SendOutcome> {
    // Precheck: the channel row must exist, be enabled and match the type
    // (the same predicate the dial would enforce, just earlier).
    if let Err(reason) =
        notification_sender::resolve_channel(&state.db, channel, req.channel_id).await
    {
        let _ = mark_skipped(state, delivery_id, &reason).await;
        return Some(SendOutcome {
            delivery_id,
            status: "SKIPPED",
        });
    }
    let payload = serde_json::json!({
        "delivery_id": delivery_id,
        "target": req.target,
        "title": req.title,
        "content": req.content,
        "params": req.params,
    });
    let queue = state.task_queue.get()?;
    match queue.enqueue("notification_dispatch", payload).await {
        Ok(()) => Some(SendOutcome {
            delivery_id,
            status: "SENDING",
        }),
        Err(e) => {
            tracing::warn!(
                target: "rushwind.admin.notify",
                delivery_id,
                error = %e,
                "notification dispatch enqueue failed; falling back to the inline dial"
            );
            None
        }
    }
}

/// Terminal SKIPPED write-back for the async precheck path.
async fn mark_skipped(
    state: &Arc<AppState>,
    delivery_id: i64,
    reason: &str,
) -> Result<(), StatusError> {
    let now = crate::admin::data::now();
    let mut a: ledger::ActiveModel = ledger::Entity::find_by_id(delivery_id)
        .one(&state.db)
        .await
        .map_err(db_err)?
        .ok_or_else(|| crate::admin::state::not_found("notification delivery"))?
        .into();
    a.status = Set(Some("SKIPPED".into()));
    a.last_error = Set(Some(reason.to_string()));
    a.updated_at = Set(Some(now));
    a.update(&state.db).await.map_err(db_err)?;
    Ok(())
}

/// Terminal-FAILURE write-back for the async budget path.
async fn mark_failed(
    state: &Arc<AppState>,
    delivery_id: i64,
    reason: &str,
) -> Result<(), StatusError> {
    let now = crate::admin::data::now();
    let mut a: ledger::ActiveModel = ledger::Entity::find_by_id(delivery_id)
        .one(&state.db)
        .await
        .map_err(db_err)?
        .ok_or_else(|| crate::admin::state::not_found("notification delivery"))?
        .into();
    a.status = Set(Some("FAILED".into()));
    a.last_error = Set(Some(reason.to_string()));
    a.updated_at = Set(Some(now));
    a.update(&state.db).await.map_err(db_err)?;
    Ok(())
}

/// The async worker's dial: one attempt per job run, the ledger row is
/// the whole state machine (SENDING = pending; `attempts` counts dials).
/// SKIPPED concludes the row immediately (nothing went out and retrying
/// a configuration error only repeats it); a retryable failure leaves
/// SENDING with the reason attached and the job comes back with backoff.
pub async fn run_async_dispatch(
    state: &Arc<AppState>,
    payload: &serde_json::Value,
) -> Result<(), String> {
    let delivery_id = payload
        .get("delivery_id")
        .and_then(|v| v.as_i64())
        .ok_or("notification_dispatch payload carries no delivery_id")?;
    let target = payload
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let title = payload
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let content = payload
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut params = BTreeMap::new();
    if let Some(map) = payload.get("params").and_then(|v| v.as_object()) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                params.insert(k.clone(), s.to_string());
            }
        }
    }

    let row = ledger::Entity::find_by_id(delivery_id)
        .one(&state.db)
        .await
        .map_err(|e| format!("notification_dispatch load: {e}"))?
        .ok_or("notification_dispatch: ledger row vanished")?;
    // Idempotence gate: only a still-SENDING row is ours to conclude.
    if row.status.as_deref() != Some("SENDING") {
        return Ok(());
    }
    let attempts = row.attempts.unwrap_or(0);
    if attempts >= DISPATCH_MAX_ATTEMPTS {
        let reason = "retry budget exhausted";
        mark_failed(state, delivery_id, reason)
            .await
            .map_err(|e| e.message)?;
        return Ok(());
    }

    let channel = row.channel.clone().unwrap_or_default();
    let outcome = notification_sender::send(
        &state.db,
        &channel,
        &SendRequest {
            target,
            title,
            content,
            channel_id: row.channel_id.unwrap_or(0),
            event_type: row.event_type.clone().unwrap_or_default(),
            params,
        },
    )
    .await;

    let now = crate::admin::data::now();
    let mut a: ledger::ActiveModel = row.into();
    a.attempts = Set(Some(attempts + 1));
    match &outcome {
        notification_sender::Outcome::Sent { channel_id } => {
            a.status = Set(Some("SENT".into()));
            if *channel_id != 0 {
                a.channel_id = Set(Some(*channel_id));
            }
            a.sent_at = Set(Some(now));
            a.updated_at = Set(Some(now));
            a.update(&state.db)
                .await
                .map_err(|e| format!("dispatch write-back: {e}"))?;
            Ok(())
        }
        notification_sender::Outcome::Skipped { error } => {
            a.status = Set(Some("SKIPPED".into()));
            a.last_error = Set(Some(error.clone()));
            a.updated_at = Set(Some(now));
            a.update(&state.db)
                .await
                .map_err(|e| format!("dispatch write-back: {e}"))?;
            Ok(())
        }
        notification_sender::Outcome::Failed { channel_id, error } => {
            if let Some(cid) = channel_id {
                if *cid != 0 {
                    a.channel_id = Set(Some(*cid));
                }
            }
            a.last_error = Set(Some(error.clone()));
            a.updated_at = Set(Some(now));
            a.update(&state.db)
                .await
                .map_err(|e| format!("dispatch write-back: {e}"))?;
            Err(format!("notification dispatch attempt failed: {error}"))
        }
    }
}

/// One INTERNAL notification: the recipient row (stamped with the
/// recipient's own tenant — the platform context must not drag tenant
/// users' rows into tenant 0) plus the quiet-window-gated SSE push.
/// Push failure is logged, never an error: the inbox row is the delivery.
pub(crate) async fn send_internal_notification(
    state: &Arc<AppState>,
    message_id: i64,
    recipient_user_id: i64,
    sender_user_id: i64,
    title: &str,
    content: &str,
) -> Result<(), StatusError> {
    let now = crate::admin::data::now();
    // The recipient's own tenant decides the row's stamp (best-effort: a
    // vanished user lands the row at 0, matching the reference fallback).
    let tenant_id = sys_users::Entity::find_by_id(recipient_user_id)
        .one(&state.db)
        .await
        .map_err(db_err)?
        .and_then(|u| u.tenant_id)
        .unwrap_or(0);
    crate::admin::data::internal_message_recipients::ActiveModel {
        tenant_id: Set(Some(tenant_id)),
        message_id: Set(Some(message_id)),
        recipient_user_id: Set(Some(recipient_user_id)),
        status: Set(Some("RECEIVED".into())),
        received_at: Set(Some(now)),
        created_by: Set(Some(sender_user_id)),
        created_at: Set(Some(now)),
        updated_at: Set(Some(now)),
        ..Default::default()
    }
    .insert(&state.db)
    .await
    .map_err(db_err)?;

    // Quiet hours suppress the realtime push only — the row already
    // landed and the inbox read-back reaches it.
    let pref = prefs::Entity::find()
        .filter(prefs::Column::UserId.eq(recipient_user_id))
        .one(&state.db)
        .await
        .map_err(db_err)?;
    let quiet = pref.as_ref().map(|p| {
        crate::admin::services::notification_preference::in_quiet_window(
            &crate::admin::services::notification_preference::QuietWindow {
                enabled: p.quiet_enabled.unwrap_or(false),
                start_minute: p.quiet_start_minute.unwrap_or(1320),
                end_minute: p.quiet_end_minute.unwrap_or(480),
            },
            now.naive_local().time(),
        )
    });
    if quiet.unwrap_or(false) {
        tracing::debug!(
            target: "rushwind.admin.notify",
            recipient_user_id,
            message_id,
            "directed notification suppressed by quiet hours"
        );
        return Ok(());
    }
    crate::admin::server::sse::publish_recipient(
        &state.hub,
        &crate::admin::server::sse::NotificationPayload {
            id: message_id,
            message_id,
            recipient_user_id,
            title: title.to_string(),
            content: content.to_string(),
            received_at: crate::admin::state::datetime_to_ts(now),
        },
    );
    Ok(())
}

/// A recipient's preferred locale (unset/unrecognized → the Chinese
/// default).
pub(crate) async fn user_locale(db: &sea_orm::DatabaseConnection, user_id: i64) -> Locale {
    sys_users::Entity::find_by_id(user_id)
        .one(db)
        .await
        .ok()
        .flatten()
        .and_then(|u| u.locale)
        .and_then(|tag| locale_of_tag(&tag))
        .unwrap_or(DEFAULT_LOCALE)
}

/// One rule row → one SendDirect per recipient group. INTERNAL
/// renders per recipient (each user reads in their own language), EMAIL
/// and WEBHOOK have no recipient identity and render once in the default
/// locale. Stop-on-error within the row; the accumulated ledger ids come
/// back even on failure (the test-dispatch face reports them).
///
/// One SendDirect with the rule row's explicit channel (a
/// complete decision — the routing table is not consulted, the same
/// semantics as the resolveRoute release for a request-named channel),
/// always synchronous: every producer runs inside a background task and
/// the per-recipient fan-out would only duplicate the async idempotence
/// machinery.
async fn dispatch_rule_with(
    state: &Arc<AppState>,
    sub: &rules::Model,
    related_id: i64,
    operator_user_id: i64,
    render: impl Fn(Locale) -> (String, String),
) -> (Vec<i64>, Result<(), StatusError>) {
    let event_type = sub.event_type.as_deref().unwrap_or_default();
    let channel = sub.channel.as_deref().unwrap_or_default();
    let channel_id = sub.channel_id.unwrap_or(0);
    let mut delivery_ids = Vec::new();
    // One explicit parameter per rule-audience field reads
    // clearer at the three call sites than a struct would (the house
    // allow follows the ai_agent precedent).
    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        state: &Arc<AppState>,
        event_type: &str,
        channel: &str,
        channel_id: i64,
        operator_user_id: i64,
        related_id: i64,
        target: String,
        recipient: Option<i64>,
        title: String,
        content: String,
    ) -> Result<SendOutcome, StatusError> {
        send_direct(
            state,
            DirectSend {
                event_type,
                channel: Some(channel),
                channel_id,
                target,
                title,
                content,
                recipient_user_id: recipient,
                operator_user_id,
                related_id,
                request_id: None,
                template_code: None,
                template_vars: BTreeMap::new(),
                params: BTreeMap::new(),
            },
        )
        .await
    }

    match channel {
        "INTERNAL" => {
            let user_ids: Vec<i64> = sub
                .user_ids
                .as_ref()
                .and_then(|j| serde_json::from_value(j.clone()).ok())
                .unwrap_or_default();
            for uid in user_ids {
                let (title, content) = render(user_locale(&state.db, uid).await);
                match dispatch(
                    state,
                    event_type,
                    channel,
                    channel_id,
                    operator_user_id,
                    related_id,
                    uid.to_string(),
                    Some(uid),
                    title,
                    content,
                )
                .await
                {
                    Ok(outcome) => delivery_ids.push(outcome.delivery_id),
                    Err(e) => {
                        log_dispatch_failure(sub.id, channel, &uid.to_string(), &e);
                        return (delivery_ids, Err(e));
                    }
                }
            }
        }
        "EMAIL" => {
            let emails: Vec<String> = sub
                .emails
                .as_ref()
                .and_then(|j| serde_json::from_value(j.clone()).ok())
                .unwrap_or_default();
            let (title, content) = render(DEFAULT_LOCALE);
            for email in emails {
                match dispatch(
                    state,
                    event_type,
                    channel,
                    channel_id,
                    operator_user_id,
                    related_id,
                    email.clone(),
                    None,
                    title.clone(),
                    content.clone(),
                )
                .await
                {
                    Ok(outcome) => delivery_ids.push(outcome.delivery_id),
                    Err(e) => {
                        log_dispatch_failure(sub.id, channel, &email, &e);
                        return (delivery_ids, Err(e));
                    }
                }
            }
        }
        "WEBHOOK" => {
            let (title, content) = render(DEFAULT_LOCALE);
            // The webhook URL rides the rule now; only when the rule
            // carries none does the referenced channel row supply it,
            // read live (never a snapshot).
            let account =
                NotificationRuleRepo::new(&state.db, crate::admin::data::Viewer::system())
                    .webhook_target(sub)
                    .await;
            match account {
                Ok(url) => {
                    match dispatch(
                        state,
                        event_type,
                        channel,
                        channel_id,
                        operator_user_id,
                        related_id,
                        url,
                        None,
                        title,
                        content,
                    )
                    .await
                    {
                        Ok(outcome) => delivery_ids.push(outcome.delivery_id),
                        Err(e) => {
                            log_dispatch_failure(sub.id, channel, "webhook", &e);
                            return (delivery_ids, Err(e));
                        }
                    }
                }
                Err(e) => {
                    log_dispatch_failure(sub.id, channel, "webhook", &e);
                    return (delivery_ids, Err(e));
                }
            }
        }
        other => {
            let e = status_error(
                "BAD_REQUEST",
                format!("channel {other} is not supported for rules"),
            );
            return (delivery_ids, Err(e));
        }
    }
    (delivery_ids, Ok(()))
}

fn log_dispatch_failure(rule_id: i64, channel: &str, target: &str, e: &StatusError) {
    tracing::warn!(
        target: "rushwind.admin.notify",
        rule_id,
        channel,
        target = %mask_target(channel, target),
        error = %e.message,
        "rule dispatch failed"
    );
}

/// The platform-level fan-out: every tenant's enabled rows for the event
/// fire, each independently (one tenant's broken SMTP must not swallow
/// another tenant's webhook). Failures log; nothing propagates — the
/// producer's own delivery already happened and must not be blocked.
pub async fn dispatch_to_subscribers(
    state: &Arc<AppState>,
    event_type: &str,
    title: &str,
    content: &str,
    related_id: i64,
) {
    let rows = match NotificationRuleRepo::new(&state.db, crate::admin::data::Viewer::system())
        .list_enabled_by_event_type(event_type)
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(
                target: "rushwind.admin.notify",
                event_type,
                error = %e.message,
                "rule fan-out read failed"
            );
            return;
        }
    };
    for sub in &rows {
        if !sub.is_enabled.unwrap_or(false) {
            continue;
        }
        let (ids, result) = dispatch_rule_with(state, sub, related_id, 0, |_| {
            (title.to_string(), content.to_string())
        })
        .await;
        if let Err(e) = result {
            tracing::warn!(
                target: "rushwind.admin.notify",
                rule_id = sub.id,
                event_type,
                delivered = ids.len(),
                error = %e.message,
                "rule fan-out row failed"
            );
        }
    }
}

/// The tenant-scoped fan-out (tenant-level events: tenant 5's plan expiry
/// must not ring tenant 6's DingTalk). `tenant_id <= 0` is a no-op — the
/// platform itself has no plan or quota to alert about.
pub async fn dispatch_to_subscribers_for_tenant(
    state: &Arc<AppState>,
    tenant_id: i64,
    event_type: &str,
    title: &str,
    content: &str,
    related_id: i64,
) {
    if tenant_id <= 0 {
        return;
    }
    let rows = match NotificationRuleRepo::new(&state.db, crate::admin::data::Viewer::system())
        .list_enabled_by_event_type_for_tenant(tenant_id, event_type)
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(
                target: "rushwind.admin.notify",
                tenant_id,
                event_type,
                error = %e.message,
                "tenant rule fan-out read failed"
            );
            return;
        }
    };
    for sub in &rows {
        if !sub.is_enabled.unwrap_or(false) {
            continue;
        }
        let (ids, result) = dispatch_rule_with(state, sub, related_id, 0, |_| {
            (title.to_string(), content.to_string())
        })
        .await;
        if let Err(e) = result {
            tracing::warn!(
                target: "rushwind.admin.notify",
                rule_id = sub.id,
                tenant_id,
                event_type,
                delivered = ids.len(),
                error = %e.message,
                "tenant rule fan-out row failed"
            );
        }
    }
}

/// The localized platform-level fan-out: same loop, but the INTERNAL
/// recipients each render in their own preferred language (EMAIL/WEBHOOK
/// render once in the default locale — they carry no recipient identity).
pub async fn dispatch_to_subscribers_localized(
    state: &Arc<AppState>,
    event_type: &str,
    related_id: i64,
    render: impl Fn(Locale) -> (String, String) + Send + Sync + 'static,
) {
    let rows = match NotificationRuleRepo::new(&state.db, crate::admin::data::Viewer::system())
        .list_enabled_by_event_type(event_type)
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(
                target: "rushwind.admin.notify",
                event_type,
                error = %e.message,
                "localized rule fan-out read failed"
            );
            return;
        }
    };
    for sub in &rows {
        if !sub.is_enabled.unwrap_or(false) {
            continue;
        }
        let (ids, result) = dispatch_rule_with(state, sub, related_id, 0, &render).await;
        if let Err(e) = result {
            tracing::warn!(
                target: "rushwind.admin.notify",
                rule_id = sub.id,
                event_type,
                delivered = ids.len(),
                error = %e.message,
                "localized rule fan-out row failed"
            );
        }
    }
}

/// One rule row fanned out on demand (the test-dispatch face and
/// the real events share this exact path — no test-mode branch). The
/// accumulated ledger ids return with the error so the administrator can
/// chase failures on the delivery-record page.
pub async fn dispatch_rule(
    state: &Arc<AppState>,
    sub: &rules::Model,
    title: &str,
    content: &str,
    related_id: i64,
    operator_user_id: i64,
) -> (Vec<i64>, Result<(), StatusError>) {
    dispatch_rule_with(state, sub, related_id, operator_user_id, |_| {
        (title.to_string(), content.to_string())
    })
    .await
}

/// The hard-quota rejection notice: instant, async, deduped. Two
/// cooldown layers — the in-process map first (it shields Redis from the
/// rejection storm), then a Redis SETNX as the only cross-instance
/// truth; the local mirror is backfilled either way so the second
/// silence is always local. The fan-out runs on a detached task: the
/// caller (a request path or a gate) waits zero.
pub async fn notify_quota_rejected_async(
    state: &Arc<AppState>,
    tenant_id: i64,
    quota_type: &str,
    limit: i64,
    current: i64,
) {
    if tenant_id <= 0 {
        return;
    }
    let key = format!("{tenant_id}:{quota_type}");
    let now_nano = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();

    // Layer 1: the in-process mirror.
    {
        let local = state.quota_notify_local.lock().expect("quota notify lock");
        if let Some(stamp) = local.get(&key) {
            let age_nano = now_nano - *stamp;
            if (0..QUOTA_NOTIFY_COOLDOWN_SECS * 1_000_000_000).contains(&age_nano) {
                return;
            }
        }
    }

    // Layer 2: the Redis decision (the admin-namespaced cooldown key).
    let redis_key = format!("admin:quota-notify:{key}");
    let mut conn = state.redis.clone();
    let acquired = redis::cmd("SET")
        .arg(&redis_key)
        .arg("1")
        .arg("NX")
        .arg("EX")
        .arg(QUOTA_NOTIFY_COOLDOWN_SECS)
        .query_async::<Option<String>>(&mut conn)
        .await;
    let acquired = match acquired {
        Ok(v) => v.is_some(),
        Err(e) => {
            // Redis unreachable: fail-open (no notice), but the local
            // mirror still backfills so the storm never reaches the
            // broken Redis repeatedly.
            tracing::warn!(
                target: "rushwind.admin.notify",
                tenant_id,
                quota_type,
                error = %e,
                "quota-notify cooldown check failed; notice skipped"
            );
            let mut local = state.quota_notify_local.lock().expect("quota notify lock");
            local.insert(key, now_nano);
            return;
        }
    };
    {
        let mut local = state.quota_notify_local.lock().expect("quota notify lock");
        local.insert(key, now_nano);
    }
    if !acquired {
        return;
    }

    let state = Arc::clone(state);
    let quota_type = quota_type.to_string();
    tokio::spawn(async move {
        let (tenant_name, admin_locale) = tenant_name_and_admin_locale(&state, tenant_id).await;
        let (title, content) =
            quota_rejected_text(admin_locale, &tenant_name, &quota_type, limit, current);
        dispatch_to_subscribers_for_tenant(
            &state,
            tenant_id,
            "QUOTA_EXCEEDED",
            &title,
            &content,
            tenant_id,
        )
        .await;
    });
}

/// The tenant's display name plus its admin's preferred locale (no admin
/// or no preference → the Chinese default — the fan-out never depends on
/// an admin existing, the locale just needs a value).
async fn tenant_name_and_admin_locale(state: &Arc<AppState>, tenant_id: i64) -> (String, Locale) {
    use crate::admin::data::sys_tenants;
    let row = sys_tenants::Entity::find_by_id(tenant_id)
        .one(&state.db)
        .await
        .ok()
        .flatten();
    let name = row.as_ref().map(|t| t.name.clone()).unwrap_or_default();
    let locale = match row.and_then(|t| t.admin_user_id) {
        Some(admin_id) if admin_id != 0 => user_locale(&state.db, admin_id).await,
        _ => DEFAULT_LOCALE,
    };
    (name, locale)
}

/// The bilingual quota-rejection copy (unrecognized locale → Chinese).
pub(crate) fn quota_rejected_text(
    locale: Locale,
    tenant_name: &str,
    quota_type: &str,
    limit: i64,
    current: i64,
) -> (String, String) {
    match locale {
        Locale::ZhCn => (
            format!("配额已超限（{tenant_name}）"),
            format!(
                "租户：{tenant_name}\n配额 {quota_type} 已达上限（已用 {current} / 上限 {limit}），相关操作已被直接拒绝。\n本条是超限发生时的即时通知（每 24 小时最多一条）；每日水位提前告警另发，两者互为补充。\n"
            ),
        ),
        Locale::EnUs => (
            format!("Quota Limit Reached ({tenant_name})"),
            format!(
                "Tenant: {tenant_name}\nQuota {quota_type} has reached its limit (used {current} / limit {limit}); related operations are being rejected.\nThis is an instant notice raised when a request gets rejected (at most one per 24 hours); the daily watermark alert complements it.\n"
            ),
        ),
    }
}

/// The approval-finished tenant fan-out (`APPROVAL_FINISHED`).
///
/// Tenant-scoped: one tenant's approvals must not ring another's. The copy
/// is bilingual via the tenant admin's locale, matching the quota notice.
pub async fn dispatch_approval_finished(
    state: &Arc<AppState>,
    tenant_id: i64,
    instance_id: i64,
    status: crate::proto::workflow::service::v1::workflow_instance::InstanceStatus,
) {
    if tenant_id <= 0 {
        return;
    }
    use crate::proto::workflow::service::v1::workflow_instance::InstanceStatus as S;
    let (tenant_name, locale) = tenant_name_and_admin_locale(state, tenant_id).await;
    let (title, content) = approval_finished_text(locale, &tenant_name, status);
    let _ = S::Pending;
    dispatch_to_subscribers_for_tenant(
        state,
        tenant_id,
        "APPROVAL_FINISHED",
        &title,
        &content,
        instance_id,
    )
    .await;
}

/// The bilingual approval-finished copy (unrecognized locale → Chinese).
pub(crate) fn approval_finished_text(
    locale: Locale,
    tenant_name: &str,
    status: crate::proto::workflow::service::v1::workflow_instance::InstanceStatus,
) -> (String, String) {
    use crate::proto::workflow::service::v1::workflow_instance::InstanceStatus as S;
    let outcome = match status {
        S::Approved => "已通过",
        S::Rejected => "已驳回",
        S::Withdrawn => "已撤回",
        S::Suspended => "已挂起",
        S::Pending => "进行中",
    };
    let outcome_en = match status {
        S::Approved => "approved",
        S::Rejected => "rejected",
        S::Withdrawn => "withdrawn",
        S::Suspended => "suspended",
        S::Pending => "pending",
    };
    if locale == DEFAULT_LOCALE {
        (
            format!("审批单{outcome}"),
            format!("{tenant_name} 的一条审批申请{outcome}，请登录系统查看详情。"),
        )
    } else {
        (
            format!("Approval {outcome_en}"),
            format!("An approval in {tenant_name} was {outcome_en}. Log in for details."),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::data::sys_notification_rules as rules;
    use crate::admin::data::{internal_message_recipients, sys_users};
    use crate::testsupport::test_state;
    use sea_orm::{ActiveModelTrait, EntityTrait, Set};

    async fn plant_user(db: &sea_orm::DatabaseConnection, tenant_id: i64, name: &str) -> i64 {
        sys_users::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            username: Set(name.into()),
            status: Set(Some("NORMAL".into())),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("plant user")
        .id
    }

    async fn plant_rule(
        db: &sea_orm::DatabaseConnection,
        tenant_id: i64,
        event: &str,
        channel: &str,
        user_ids: &[i64],
        emails: &[&str],
        channel_id: i64,
    ) -> rules::Model {
        rules::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            event_type: Set(Some(event.into())),
            channel: Set(Some(channel.into())),
            user_ids: Set(
                (!user_ids.is_empty()).then(|| serde_json::to_value(user_ids).expect("serialize"))
            ),
            emails: Set(
                (!emails.is_empty()).then(|| serde_json::to_value(emails).expect("serialize"))
            ),
            channel_id: Set((channel_id != 0).then_some(channel_id)),
            is_enabled: Set(Some(true)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("plant rule")
    }

    async fn ledger_rows(db: &sea_orm::DatabaseConnection) -> Vec<ledger::Model> {
        ledger::Entity::find().all(db).await.expect("ledger rows")
    }

    async fn ledger_count(db: &sea_orm::DatabaseConnection) -> usize {
        ledger_rows(db).await.len()
    }

    /// The INTERNAL fan-out: one ledger row per user (target = the decimal
    /// id, recipient stamped), the recipient row stamped with the
    /// recipient's OWN tenant (tenant users must read platform-scoped
    /// fan-outs in their inbox), and the row concludes SENT without any
    /// channel configuration.
    #[tokio::test]
    async fn internal_fanout_is_per_user_and_stamps_recipient_tenant() {
        let st = test_state().await;
        let tenant_user = plant_user(&st.db, 5, "tenant-user").await;
        let platform_user = plant_user(&st.db, 0, "platform-user").await;
        // Tenant 5's own list (two recipients: one tenant user, one
        // platform user) plus a PLATFORM's row — the tenant-scoped
        // fan-out must deliver the former and skip the latter ("your
        // expiry must not ring someone else's webhook").
        plant_rule(
            &st.db,
            5,
            "PLAN_EXPIRING",
            "INTERNAL",
            &[tenant_user, platform_user],
            &[],
            0,
        )
        .await;
        plant_rule(
            &st.db,
            0,
            "PLAN_EXPIRING",
            "INTERNAL",
            &[platform_user],
            &[],
            0,
        )
        .await;

        dispatch_to_subscribers_for_tenant(&st, 5, "PLAN_EXPIRING", "expiring soon", "body", 5)
            .await;

        let rows = ledger_rows(&st.db).await;
        assert_eq!(
            rows.len(),
            2,
            "tenant 5's list fans to both of ITS recipients; the platform's own row stays silent"
        );
        assert!(
            rows.iter().all(|r| r.recipient_user_id == Some(tenant_user)
                || r.recipient_user_id == Some(platform_user)),
            "both ledger rows belong to tenant 5's audience"
        );
        assert!(rows.iter().all(|r| r.status.as_deref() == Some("SENT")));
        assert!(
            rows.iter().all(|r| r.related_id == Some(5)),
            "related_id = the tenant"
        );

        let recipients = internal_message_recipients::Entity::find()
            .all(&st.db)
            .await
            .expect("recipients");
        assert_eq!(recipients.len(), 2);
        let tenant_row = recipients
            .iter()
            .find(|r| r.recipient_user_id == Some(tenant_user))
            .expect("tenant user recipient");
        assert_eq!(
            tenant_row.tenant_id,
            Some(5),
            "the recipient row carries the recipient's own tenant"
        );
        let platform_row = recipients
            .iter()
            .find(|r| r.recipient_user_id == Some(platform_user))
            .expect("platform user recipient");
        assert_eq!(
            platform_row.tenant_id,
            Some(0),
            "the platform user's row stamps tenant 0, not the broadcaster"
        );
    }

    /// The EMAIL fan-out with no configured channel: every address gets
    /// its own SKIPPED ledger row (nothing dialed), and the masked target
    /// keeps the row queryable without collecting plaintext addresses.
    #[tokio::test]
    async fn email_fanout_without_channel_skips_per_address() {
        let st = test_state().await;
        plant_rule(
            &st.db,
            5,
            "MONITOR_ALERT",
            "EMAIL",
            &[],
            &["fan@example.com", "ops@example.com"],
            0,
        )
        .await;
        let sub = rules::Entity::find()
            .one(&st.db)
            .await
            .expect("load")
            .expect("row");

        let (ids, result) = dispatch_rule(&st, &sub, "[Alert] x", "y", 7, 0).await;
        assert!(result.is_ok(), "SKIPPED is not an error");
        assert_eq!(ids.len(), 2, "one ledger row per address");

        let rows = ledger_rows(&st.db).await;
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().all(|r| r.status.as_deref() == Some("SKIPPED")),
            "no channel = nothing dialed"
        );
        assert!(
            rows.iter()
                .any(|r| r.target.as_deref() == Some("f***@example.com")),
            "email masking keeps the first local char + domain"
        );
    }

    /// The WEBHOOK fan-out reads the referenced channel row live: a row
    /// pointing at a deleted channel errors out (the failure surfaces to
    /// the caller and the log, never a silent unsigned drop).
    #[tokio::test]
    async fn webhook_fanout_requires_a_live_channel_row() {
        let st = test_state().await;
        plant_rule(&st.db, 5, "MONITOR_ALERT", "WEBHOOK", &[], &[], 999).await;
        let sub = rules::Entity::find()
            .one(&st.db)
            .await
            .expect("load")
            .expect("row");

        let (_, result) = dispatch_rule(&st, &sub, "t", "c", 1, 0).await;
        assert!(result.is_err(), "a dangling channel reference is an error");
        assert_eq!(
            ledger_count(&st.db).await,
            0,
            "no ledger rows without a live account"
        );
    }

    /// The quota-rejection notice's two cooldown layers. The test redis
    /// (mini-redis) does not implement SET NX EX — the same face the Lua
    /// rate limiter already tolerates — so the probe decides which
    /// doctrine to pin: with a real redis the full
    /// first-fires/second-silence/local-mirror sequence asserts; under
    /// mini-redis the notice fails open (silence) and the test pins
    /// exactly that (a broken cooldown must never fabricate a notice).
    #[tokio::test]
    async fn quota_rejected_notice_cooldowns_twice() {
        use redis::AsyncCommands as _;
        let st = test_state().await;
        plant_rule(
            &st.db,
            5,
            "QUOTA_EXCEEDED",
            "EMAIL",
            &[],
            &["q@example.com"],
            0,
        )
        .await;

        // The probe: can the test redis carry the SETNX cooldown?
        let mut conn = st.redis.clone();
        let probe: Result<Option<String>, _> = redis::cmd("SET")
            .arg("probe:quota-notify")
            .arg("1")
            .arg("NX")
            .arg("EX")
            .arg(60u64)
            .query_async(&mut conn)
            .await;
        let redis_ok = matches!(&probe, Ok(Some(_)));
        let _: Result<i64, _> = conn.del("probe:quota-notify").await;

        notify_quota_rejected_async(&st, 5, "USER_LIMIT", 10, 10).await;
        // The fan-out is detached: give it a moment to land.
        for _ in 0..40 {
            if ledger_count(&st.db).await >= usize::from(redis_ok) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let why_first = if redis_ok {
            "the first rejection fans out"
        } else {
            "mini-redis breaks SETNX; the notice fails open (silence)"
        };
        assert_eq!(
            ledger_count(&st.db).await,
            usize::from(redis_ok),
            "{}",
            why_first
        );

        // The second call is silent either way: with redis the SETNX
        // holds; without it the local mirror backfilled on the failed
        // SETNX path and takes over the cooldown.
        notify_quota_rejected_async(&st, 5, "USER_LIMIT", 10, 10).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            ledger_count(&st.db).await,
            usize::from(redis_ok),
            "the cooldown (Redis or the local mirror) keeps the repeat silent"
        );

        if !redis_ok {
            return; // The dimension/tenant keys ride the same gate — the
                    // mini-redis face has nothing further to pin.
        }

        // A different quota dimension is an independent cooldown key.
        notify_quota_rejected_async(&st, 5, "STORAGE", 100, 90).await;
        let mut rows = 1;
        for _ in 0..40 {
            rows = ledger_count(&st.db).await;
            if rows >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(rows, 2, "the STORAGE dimension fans out independently");

        // The platform itself (tenant 0) is never notified.
        notify_quota_rejected_async(&st, 0, "USER_LIMIT", 10, 10).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(ledger_count(&st.db).await, 2, "tenant 0 stays silent");
    }

    /// The watermark scan: only the over-threshold (or zero-limit-with-
    /// usage) dimensions hit; a tenant's hit list merges its dimensions.
    #[tokio::test]
    async fn watermark_scan_hits_over_threshold_dimensions() {
        use crate::admin::data::{files, sys_plan_quotas, sys_plans, sys_tenants};
        let st = test_state().await;
        let now = crate::admin::data::now();
        let plan = sys_plans::ActiveModel {
            name: Set("basic".into()),
            version: Set(Some("v1".into())),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
            ..Default::default()
        }
        .insert(&st.db)
        .await
        .expect("plan");
        for (kind, value) in [("STORAGE", 100i64), ("API_CALL", 1000)] {
            sys_plan_quotas::ActiveModel {
                plan_id: Set(plan.id),
                quota_type: Set(Some(kind.into())),
                quota_value: Set(Some(value)),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(&st.db)
            .await
            .expect("quota");
        }
        let t = sys_tenants::ActiveModel {
            name: Set("acme".into()),
            code: Set("acme".into()),
            status: Set(Some("ON".into())),
            plan_id: Set(Some(plan.id)),
            admin_user_id: Set(Some(0)),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
            ..Default::default()
        }
        .insert(&st.db)
        .await
        .expect("tenant");
        for size in [60i64, 30] {
            files::ActiveModel {
                tenant_id: Set(Some(t.id)),
                size: Set(Some(size)),
                file_name: Set(Some("f.bin".into())),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(&st.db)
            .await
            .expect("file");
        }

        let month_start = crate::admin::data::now() - chrono::Duration::days(3);
        let hits = crate::admin::services::plan_quota_watermark::scan_quota_watermarks(
            &st.db,
            month_start,
        )
        .await
        .expect("scan");
        assert_eq!(
            hits.len(),
            1,
            "storage (90/100) hits, api-call (0/1000) does not"
        );
        assert_eq!(hits[0].quota_type, "STORAGE");
        assert_eq!(hits[0].used, 90);
        assert_eq!(hits[0].limit, 100);
        assert_eq!(hits[0].ratio_pct, 90);
    }
}
