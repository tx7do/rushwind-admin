//! NotificationDeliveryService — the delivery ledger's platform-level
//! read-only view.
//!
//! Ledger rows are written by the dispatch engine (one row per
//! recipient × channel × event); this service answers "what happened".
//! Platform-admin only, explicitly: the ledger has no tenant column (a
//! row's recipient may not even be a platform user — a forgot-password
//! address), so the gate must be a guard rather than an accident of a
//! missing module mapping.

use std::sync::Arc;

use crate::admin::mapping;
use crate::admin::state::{operator_of, status_error, AppState, StatusError};
use crate::proto::notification::service::v1::{
    GetNotificationDeliveryRequest, ListNotificationDeliveryResponse, NotificationDelivery,
};
use crate::proto::pagination::PagingRequest;

fn delivery_proto(
    r: crate::admin::data::sys_notification_deliveries::Model,
) -> NotificationDelivery {
    NotificationDelivery {
        id: Some(r.id),
        event_type: r
            .event_type
            .as_deref()
            .and_then(mapping::notification_event_type_of),
        channel: r
            .channel
            .as_deref()
            .and_then(mapping::notification_channel_kind_of),
        channel_id: r.channel_id,
        recipient_user_id: r.recipient_user_id,
        related_id: r.related_id,
        target: r.target,
        status: r
            .status
            .as_deref()
            .map(|s| mapping::notification_delivery_status_of(s).unwrap_or(1)),
        last_error: r.last_error,
        sent_at: r.sent_at.and_then(crate::admin::state::datetime_to_ts),
        request_id: r.request_id,
        attempts: r.attempts,
        created_by: r.created_by,
        updated_by: r.updated_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct NotificationDeliveryService {
    pub state: Arc<AppState>,
}

impl NotificationDeliveryService {
    /// The ledger is platform-level configuration reading: only the
    /// platform administrators may browse it.
    fn require_platform_admin(
        &self,
        ctx: &rushwind_http_binding::ctx::RequestContext,
    ) -> Result<(), StatusError> {
        let payload = operator_of(ctx)?;
        if payload.is_platform_admin != Some(true) {
            return Err(status_error(
                "FORBIDDEN",
                "the delivery ledger is platform-level, only platform administrators may access it",
            ));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::NotificationServiceHandlers for NotificationDeliveryService {
    async fn list_notification_delivery(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListNotificationDeliveryResponse, StatusError> {
        self.require_platform_admin(&ctx)?;
        let repo = crate::admin::data::repos::NotificationDeliveryRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListNotificationDeliveryResponse {
            items: rows.into_iter().map(delivery_proto).collect(),
            total: total as i64,
        })
    }

    async fn get_notification_delivery(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetNotificationDeliveryRequest,
    ) -> Result<NotificationDelivery, StatusError> {
        self.require_platform_admin(&ctx)?;
        let repo = crate::admin::data::repos::NotificationDeliveryRepo::new(&self.state.db);
        Ok(delivery_proto(repo.get_by_id(req.id).await?))
    }
}
