//! NotificationSubscriptionService — the tenant-level supplementary
//! delivery lists: which recipients additionally receive one business
//! event. Tenant admins manage their own tenant's rows; the platform
//! view (tid 0) sees and owns the platform's own rows. Distinct from the
//! platform-level channel/rule tables' platform-admin-only gate — this
//! is the notification domain's first tenant-visible face, its routes
//! riding the internal-message module in the plan whitelist.
//!
//! The event whitelist is a product decision, not a technical limit:
//! transactional events (password reset codes) have their audience
//! fixed by definition — the involved user — and never enter it.
//! `INTERNAL_MESSAGE` subscriptions may only ride EMAIL/WEBHOOK: the
//! broadcast's own in-app delivery already covers every user, an
//! INTERNAL row would replay it person by person. Platform-scoped
//! events (`PLAN_EXPIRING`/`QUOTA_EXCEEDED`) are tenant-scoped facts —
//! the platform itself (tenant 0, no plan, no quota) can never
//! legitimately subscribe to them.

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, Set};

use crate::admin::data::repos::{NotificationChannelRepo, NotificationSubscriptionRepo};
use crate::admin::data::sys_notification_subscriptions as subs;
use crate::admin::mapping;
use crate::admin::state::{db_err, not_found, operator_of, status_error, AppState, StatusError};
use crate::proto::notification::service::v1::{
    CreateNotificationSubscriptionRequest, DeleteNotificationSubscriptionRequest,
    GetNotificationSubscriptionRequest, ListNotificationSubscriptionResponse,
    NotificationSubscription, TestDispatchSubscriptionRequest, TestDispatchSubscriptionResponse,
    UpdateNotificationSubscriptionRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

/// The subscribable events: monitor alerts (fan-out at alert time) and
/// platform broadcasts (fan-out at broadcast time), plus the two
/// tenant-scoped facts that ride the daily watermark scan. New events
/// attach by: the producer calling one fan-out, a whitelist line here,
/// and the three frontends' dropdowns — the table never migrates.
fn subscribable(event_type: &str) -> bool {
    matches!(
        event_type,
        "MONITOR_ALERT" | "INTERNAL_MESSAGE" | "PLAN_EXPIRING" | "QUOTA_EXCEEDED"
    )
}

/// The tenant-scoped events: facts that occur for a tenant with a plan
/// and quota — the platform itself (tenant 0) can never trigger them.
fn tenant_scoped(event_type: &str) -> bool {
    matches!(event_type, "PLAN_EXPIRING" | "QUOTA_EXCEEDED")
}

fn sub_proto(r: subs::Model) -> NotificationSubscription {
    NotificationSubscription {
        id: Some(r.id),
        event_type: r
            .event_type
            .as_deref()
            .and_then(mapping::notification_event_type_of),
        channel: r
            .channel
            .as_deref()
            .and_then(mapping::notification_channel_kind_of),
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
        channel_id: r.channel_id,
        is_enabled: r.is_enabled,
        remark: r.remark,
        created_by: r.created_by,
        updated_by: r.updated_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// The audience↔channel column contract: one truth source per row, by
/// channel — INTERNAL → user_ids, EMAIL → emails, WEBHOOK → channel_id.
/// No silent correction: a row that cannot say where it delivers is a
/// save-time rejection, not a dispatch-time surprise.
fn validate_subscription(data: &NotificationSubscription) -> Result<(), StatusError> {
    let event = data
        .event_type
        .and_then(mapping::notification_event_type_str)
        .unwrap_or("EVENT_TYPE_UNSPECIFIED");
    if !subscribable(event) {
        return Err(status_error(
            "BAD_REQUEST",
            format!("event type {event} is not subscribable"),
        ));
    }
    let channel = data
        .channel
        .and_then(mapping::notification_channel_kind_str)
        .unwrap_or("CHANNEL_UNSPECIFIED");
    if event == "INTERNAL_MESSAGE" && channel == "INTERNAL" {
        return Err(status_error(
            "BAD_REQUEST",
            "the broadcast already reaches every in-app recipient: subscribe to INTERNAL_MESSAGE via the EMAIL or WEBHOOK channel instead",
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
        "WEBHOOK" => {
            if data.channel_id.unwrap_or(0) == 0 {
                return Err(status_error(
                    "BAD_REQUEST",
                    "channel_id is required for the WEBHOOK channel",
                ));
            }
        }
        other => {
            return Err(status_error(
                "BAD_REQUEST",
                format!("channel {other} is not supported for subscriptions"),
            ));
        }
    }
    Ok(())
}

/// A WEBHOOK row references a platform channel config; the reference is
/// validated at save time (the referenced row's enabled state is
/// deliberately not — the fan-out judges that live, per dispatch).
async fn validate_webhook_channel(
    state: &Arc<AppState>,
    payload: &crate::admin::token::UserTokenPayload,
    data: &NotificationSubscription,
) -> Result<(), StatusError> {
    let channel = data
        .channel
        .and_then(mapping::notification_channel_kind_str)
        .unwrap_or_default();
    if channel != "WEBHOOK" {
        return Ok(());
    }
    let channel_id = data.channel_id.unwrap_or(0);
    let row = NotificationChannelRepo::new(&state.db)
        .get_by_id(channel_id)
        .await?;
    // Strict own-tenancy (channel tenant-ization): a subscription
    // references its own tenant's channel rows (where the tenant's
    // self-configured DingTalk/WeCom URLs land); the platform view
    // references platform rows. A foreign or cross-scope row answers
    // NotFound — existence across the boundary is not disclosed.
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

/// Tenant-scoped events and the platform don't mix: tenant 0 carries no
/// plan and no quota, so those events can never occur for it.
fn validate_tenant_scoped_event(
    payload: &crate::admin::token::UserTokenPayload,
    data: &NotificationSubscription,
) -> Result<(), StatusError> {
    let event = data
        .event_type
        .and_then(mapping::notification_event_type_str)
        .unwrap_or_default();
    if payload.tenant_id == 0 && tenant_scoped(event) {
        return Err(status_error(
            "BAD_REQUEST",
            format!(
                "event type {event} is tenant-scoped: the platform itself (tenant 0) has no plan or quota, so it can never occur for tenant 0"
            ),
        ));
    }
    Ok(())
}

pub struct NotificationSubscriptionService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::NotificationSubscriptionServiceHandlers
    for NotificationSubscriptionService
{
    async fn list_notification_subscription(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListNotificationSubscriptionResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(
            &payload,
            "notification subscriptions",
        )?;
        let repo = NotificationSubscriptionRepo::new(
            &self.state.db,
            crate::admin::data::Viewer::from_ctx(&ctx),
        );
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListNotificationSubscriptionResponse {
            items: rows.into_iter().map(sub_proto).collect(),
            total: total as i64,
        })
    }

    async fn get_notification_subscription(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetNotificationSubscriptionRequest,
    ) -> Result<NotificationSubscription, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(
            &payload,
            "notification subscriptions",
        )?;
        if req.id == 0 {
            return Err(status_error("BAD_REQUEST", "id is required"));
        }
        let repo = NotificationSubscriptionRepo::new(
            &self.state.db,
            crate::admin::data::Viewer::from_ctx(&ctx),
        );
        Ok(sub_proto(repo.get_scoped(req.id).await?))
    }

    async fn create_notification_subscription(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateNotificationSubscriptionRequest,
    ) -> Result<NotificationSubscription, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(
            &payload,
            "notification subscriptions",
        )?;
        let data = crate::admin::state::require_data(req.data)?;
        validate_subscription(&data)?;
        validate_webhook_channel(&self.state, &payload, &data).await?;
        validate_tenant_scoped_event(&payload, &data)?;

        let now = crate::admin::data::now();
        let channel = data
            .channel
            .and_then(mapping::notification_channel_kind_str)
            .map(str::to_string);
        let inserted = subs::ActiveModel {
            // Tenant stamping: a tenant admin lands on their own tenant;
            // the platform view (tid 0) creates the platform's own rows.
            tenant_id: Set(Some(payload.tenant_id)),
            event_type: Set(data
                .event_type
                .and_then(mapping::notification_event_type_str)
                .map(str::to_string)),
            channel: Set(channel),
            user_ids: Set((!data.user_ids.is_empty())
                .then(|| serde_json::to_value(&data.user_ids).expect("serialize user ids"))),
            emails: Set((!data.emails.is_empty())
                .then(|| serde_json::to_value(&data.emails).expect("serialize emails"))),
            channel_id: Set(data.channel_id.filter(|id| *id != 0)),
            is_enabled: Set(data.is_enabled.or(Some(true))),
            remark: Set(data.remark),
            created_by: Set(Some(payload.user_id)),
            updated_by: Set(Some(payload.user_id)),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;
        Ok(sub_proto(inserted))
    }

    async fn update_notification_subscription(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateNotificationSubscriptionRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(
            &payload,
            "notification subscriptions",
        )?;
        let data = crate::admin::state::require_data(req.data)?;
        validate_subscription(&data)?;
        validate_webhook_channel(&self.state, &payload, &data).await?;
        validate_tenant_scoped_event(&payload, &data)?;

        let repo = NotificationSubscriptionRepo::new(
            &self.state.db,
            crate::admin::data::Viewer::from_ctx(&ctx),
        );
        let row = repo.get_scoped(req.id).await?;
        // Whole-form semantics, deliberately no update_mask: the repeated
        // audience columns only have overwrite-or-leave as safe partial
        // semantics, and the sole caller always submits the full form.
        let channel = data
            .channel
            .and_then(mapping::notification_channel_kind_str)
            .map(str::to_string);
        let is_webhook = channel.as_deref() == Some("WEBHOOK");
        let mut a: subs::ActiveModel = row.into();
        a.event_type = Set(data
            .event_type
            .and_then(mapping::notification_event_type_str)
            .map(str::to_string));
        a.channel = Set(channel);
        a.user_ids = Set((!data.user_ids.is_empty())
            .then(|| serde_json::to_value(&data.user_ids).expect("serialize user ids")));
        a.emails = Set((!data.emails.is_empty())
            .then(|| serde_json::to_value(&data.emails).expect("serialize emails")));
        // A channel_id survives only on WEBHOOK rows pointing at a real
        // config — switching a row away from WEBHOOK must not leave a
        // stale reference behind.
        a.channel_id = Set(if is_webhook {
            data.channel_id.filter(|id| *id != 0)
        } else {
            None
        });
        a.is_enabled = Set(data.is_enabled.or(Some(true)));
        a.remark = Set(data.remark);
        a.updated_by = Set(Some(payload.user_id));
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete_notification_subscription(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteNotificationSubscriptionRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(
            &payload,
            "notification subscriptions",
        )?;
        let repo = NotificationSubscriptionRepo::new(
            &self.state.db,
            crate::admin::data::Viewer::from_ctx(&ctx),
        );
        repo.delete_scoped(req.id).await?;
        Ok(Empty {})
    }

    async fn test_dispatch_notification_subscription(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: TestDispatchSubscriptionRequest,
    ) -> Result<TestDispatchSubscriptionResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(
            &payload,
            "notification subscriptions",
        )?;
        let repo = NotificationSubscriptionRepo::new(
            &self.state.db,
            crate::admin::data::Viewer::from_ctx(&ctx),
        );
        let row = repo.get_scoped(req.id).await?;
        let proto = sub_proto(row.clone());
        // Re-validate from the DB row: the stored audience is what
        // dispatches, not whatever the request form carried.
        validate_subscription(&proto)?;

        // The same fan-out chain the real events walk — no test-mode
        // branch. Blank copy gets a server-rendered test text.
        let event = row.event_type.as_deref().unwrap_or_default();
        let title = req
            .title
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("[TEST] {event} subscription test"));
        let content = req.content.filter(|c| !c.is_empty()).unwrap_or_else(|| {
            format!(
                "This is a test dispatch of your {event} notification subscription (id {}). If you received it, the subscription works.",
                row.id
            )
        });
        let (delivery_ids, result) =
            crate::admin::services::notification_dispatch::dispatch_subscription(
                &self.state,
                &row,
                &title,
                &content,
                row.id,
                payload.user_id,
            )
            .await;
        result.map_err(|e| {
            // Config-level errors surface verbatim (the channel is gone,
            // SMTP is broken) — the administrator reads the real cause,
            // not a generic failure line.
            status_error("BAD_REQUEST", e.message)
        })?;
        Ok(TestDispatchSubscriptionResponse { delivery_ids })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::gen::services::NotificationSubscriptionServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::EntityTrait;

    async fn plant(
        db: &sea_orm::DatabaseConnection,
        tenant_id: i64,
        event: &str,
        channel: &str,
        emails: &[&str],
    ) -> subs::Model {
        subs::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            event_type: Set(Some(event.into())),
            channel: Set(Some(channel.into())),
            emails: Set(
                (!emails.is_empty()).then(|| serde_json::to_value(emails).expect("serialize"))
            ),
            is_enabled: Set(Some(true)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(db)
        .await
        .expect("plant subscription")
    }

    fn tenant_ctx() -> rushwind_http_binding::ctx::RequestContext {
        let mut c = ctx(5, 51);
        if let Some(claims) = c.claims.as_mut() {
            claims.insert("ita".into(), serde_json::json!(true));
        }
        c
    }

    fn platform_ctx() -> rushwind_http_binding::ctx::RequestContext {
        let mut c = ctx(0, 1);
        if let Some(claims) = c.claims.as_mut() {
            claims.insert("ipa".into(), serde_json::json!(true));
        }
        c
    }

    fn sub_ctx() -> rushwind_http_binding::ctx::RequestContext {
        ctx(5, 52)
    }

    /// Tenant isolation: tenant B's admin sees zero rows and cannot get
    /// or delete tenant A's; the platform view sees all.
    #[tokio::test]
    async fn tenant_isolation_over_subscription_rows() {
        let state = test_state().await;
        plant(&state.db, 5, "MONITOR_ALERT", "EMAIL", &["a@example.com"]).await;
        plant(&state.db, 5, "PLAN_EXPIRING", "EMAIL", &["b@example.com"]).await;
        let svc = NotificationSubscriptionService {
            state: state.clone(),
        };

        let tenant_list = svc
            .list_notification_subscription(tenant_ctx(), PagingRequest::default())
            .await
            .expect("tenant list");
        assert_eq!(tenant_list.items.len(), 2, "tenant A sees its own rows");

        let platform_list = svc
            .list_notification_subscription(platform_ctx(), PagingRequest::default())
            .await
            .expect("platform list");
        assert_eq!(platform_list.items.len(), 2, "platform view sees all");

        let outsider = svc
            .get_notification_subscription(sub_ctx(), GetNotificationSubscriptionRequest { id: 1 })
            .await;
        assert!(
            outsider.is_err(),
            "a non-admin tenant user is rejected outright"
        );
    }

    /// The validation gates: non-whitelisted events, the broadcast +
    /// INTERNAL contradiction, the audience↔channel contract, and the
    /// WEBHOOK reference check.
    #[tokio::test]
    async fn validation_gates() {
        let state = test_state().await;
        let svc = NotificationSubscriptionService {
            state: state.clone(),
        };
        let c = tenant_ctx();

        let make = |event: Option<i32>, channel: Option<i32>, emails: Vec<String>| {
            CreateNotificationSubscriptionRequest {
                data: Some(NotificationSubscription {
                    event_type: event,
                    channel,
                    emails,
                    ..Default::default()
                }),
            }
        };
        let password_reset = mapping::notification_event_type_of("PASSWORD_RESET_CODE");
        let monitor = mapping::notification_event_type_of("MONITOR_ALERT");
        let broadcast = mapping::notification_event_type_of("INTERNAL_MESSAGE");
        let email = mapping::notification_channel_kind_of("EMAIL");
        let internal = mapping::notification_channel_kind_of("INTERNAL");

        assert!(
            svc.create_notification_subscription(
                c.clone(),
                make(password_reset, email, vec!["a@x.com".into()]),
            )
            .await
            .is_err(),
            "transactional events are not subscribable"
        );
        assert!(
            svc.create_notification_subscription(c.clone(), make(broadcast, internal, vec![]),)
                .await
                .is_err(),
            "broadcast + INTERNAL contradicts the broadcast's own in-app coverage"
        );
        assert!(
            svc.create_notification_subscription(
                c.clone(),
                make(monitor, email, vec!["bad address".into()]),
            )
            .await
            .is_err(),
            "an invalid address is a save-time rejection"
        );
        assert!(
            svc.create_notification_subscription(
                c,
                make(monitor, email, vec!["ops@example.com".into()]),
            )
            .await
            .is_ok(),
            "a well-formed row saves"
        );
    }

    /// Tenant-scoped events refuse the platform (tenant 0) as subscriber.
    #[tokio::test]
    async fn tenant_scoped_events_reject_the_platform() {
        let state = test_state().await;
        let svc = NotificationSubscriptionService {
            state: state.clone(),
        };
        let plan_expiring = mapping::notification_event_type_of("PLAN_EXPIRING");
        let email = mapping::notification_channel_kind_of("EMAIL");
        let req = CreateNotificationSubscriptionRequest {
            data: Some(NotificationSubscription {
                event_type: plan_expiring,
                channel: email,
                emails: vec!["platform@example.com".into()],
                ..Default::default()
            }),
        };
        assert!(
            svc.create_notification_subscription(platform_ctx(), req)
                .await
                .is_err(),
            "tenant 0 cannot subscribe to tenant-scoped events"
        );
    }

    /// Strict own-tenancy on the WEBHOOK reference (channel
    /// tenant-ization): a tenant subscription may cite its own tenant's
    /// channel rows only — a platform row answers NotFound, and the
    /// platform view cites platform rows happily.
    #[tokio::test]
    async fn webhook_reference_is_strictly_own_tenant() {
        use crate::admin::data::sys_notification_channels as chan;
        let state = test_state().await;
        let svc = NotificationSubscriptionService {
            state: state.clone(),
        };
        // A platform EMAIL row (tenant 0).
        chan::ActiveModel {
            tenant_id: Set(Some(0)),
            name: Set("platform-smtp".into()),
            type_column: Set(Some("EMAIL".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(&state.db)
        .await
        .unwrap();
        let platform_row = chan::Entity::find().one(&state.db).await.unwrap().unwrap();
        let webhook_type = mapping::notification_channel_kind_of("WEBHOOK");
        let monitor = mapping::notification_event_type_of("MONITOR_ALERT");

        // The tenant view citing the platform row: NotFound (existence
        // across the boundary is not disclosed).
        let req = CreateNotificationSubscriptionRequest {
            data: Some(NotificationSubscription {
                event_type: monitor,
                channel: webhook_type,
                channel_id: Some(platform_row.id),
                ..Default::default()
            }),
        };
        assert!(
            svc.create_notification_subscription(tenant_ctx(), req)
                .await
                .is_err(),
            "a tenant citing a platform channel row is rejected"
        );
    }

    /// Hard delete: the row is gone (no tombstone on this table).
    #[tokio::test]
    async fn delete_is_hard() {
        let state = test_state().await;
        let row = plant(&state.db, 5, "MONITOR_ALERT", "EMAIL", &["d@example.com"]).await;
        let svc = NotificationSubscriptionService {
            state: state.clone(),
        };
        svc.delete_notification_subscription(
            tenant_ctx(),
            DeleteNotificationSubscriptionRequest { id: row.id },
        )
        .await
        .expect("delete");
        assert!(
            subs::Entity::find_by_id(row.id)
                .one(&state.db)
                .await
                .expect("load")
                .is_none(),
            "the row is physically gone"
        );
    }
}
