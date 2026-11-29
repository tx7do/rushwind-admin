//! NotificationPreferenceService — user notification preferences (self
//! service): reads and writes touch only the current operator's own
//! preferences — no admin face, no platform guard.
//!
//! user_id pins to the operator; whatever the client sends does not change
//! the write target. With no configured preference, GetMy answers the

use std::sync::Arc;

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use chrono::Timelike;

use crate::admin::state::{operator_of, status_error, AppState, StatusError};
use crate::proto::notification::service::v1::{
    ListMyNotificationCategoriesResponse, NotificationCategoryItem, NotificationPreference,
    UpdateNotificationPreferenceRequest,
};
use pbjson_types::Empty;

/// The quiet-window default: 22:00 → next day 08:00 (minutes from that day's 00:00).
const DEFAULT_QUIET_START_MINUTE: i32 = 1320;
const DEFAULT_QUIET_END_MINUTE: i32 = 480;

/// 0..1439 — the legal inclusive upper bound for minute-of-day values.
const QUIET_MINUTE_UPPER_BOUND: i32 = 24 * 60 - 1;

/// The unsubscribed-category ceiling (abuse guard; the broadcast comparison itself is O(n)).
const MUTED_CATEGORY_CAP: usize = 100;

pub struct NotificationPreferenceService {
    pub state: Arc<AppState>,
}

fn pref_proto(
    r: crate::admin::data::sys_notification_preferences::Model,
) -> NotificationPreference {
    let muted = r.muted_category_ids.and_then(|v| {
        v.as_array()
            .map(|arr| arr.iter().filter_map(|x| x.as_i64()).collect::<Vec<i64>>())
    });
    NotificationPreference {
        user_id: Some(r.user_id),
        quiet_enabled: r.quiet_enabled,
        quiet_start_minute: r.quiet_start_minute,
        quiet_end_minute: r.quiet_end_minute,
        muted_category_ids: muted.unwrap_or_default(),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Validates the quiet window: minutes within 0..1439, and when enabled
/// start != end (a start == end window is zero-wide, equivalent to no
fn validate_quiet_window(
    enabled: bool,
    start_minute: i32,
    end_minute: i32,
) -> Result<(), StatusError> {
    for m in [start_minute, end_minute] {
        if !(0..=QUIET_MINUTE_UPPER_BOUND).contains(&m) {
            return Err(status_error(
                "BAD_REQUEST",
                "quiet minutes must be within 0..1439",
            ));
        }
    }
    if enabled && start_minute == end_minute {
        return Err(status_error(
            "BAD_REQUEST",
            "quiet start and end must differ",
        ));
    }
    Ok(())
}

/// The SSE push suppression predicate for the outbound-delivery stage; the
#[allow(dead_code)]
pub struct QuietWindow {
    pub enabled: bool,
    pub start_minute: i32,
    pub end_minute: i32,
}

/// Whether now falls inside the preference's quiet window (server local
/// time). A cross-midnight window (start > end) judges "later than start or
/// earlier than end"; start == end is a zero-wide window and does not mute
#[allow(dead_code)]
pub fn in_quiet_window(pref: &QuietWindow, now: chrono::NaiveTime) -> bool {
    if !pref.enabled {
        return false;
    }
    let minutes_of_day = (now.hour() * 60 + now.minute()) as i32;
    let (start, end) = (pref.start_minute, pref.end_minute);
    if start == end {
        return false;
    }
    if start < end {
        minutes_of_day >= start && minutes_of_day < end
    } else {
        minutes_of_day >= start || minutes_of_day < end
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::NotificationPreferenceServiceHandlers
    for NotificationPreferenceService
{
    /// Answers the current user's preference; never configured → the defaults
    /// (quiet off, nothing unsubscribed) so the frontend renders the form;
    async fn get_my_notification_preference(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<NotificationPreference, StatusError> {
        let payload = operator_of(&ctx)?;
        let repo = crate::admin::data::repos::NotificationPreferenceRepo::new(&self.state.db);
        match repo.get_by_user_id(payload.user_id).await? {
            Some(row) => Ok(pref_proto(row)),
            None => Ok(NotificationPreference {
                user_id: Some(payload.user_id),
                quiet_enabled: Some(false),
                quiet_start_minute: Some(DEFAULT_QUIET_START_MINUTE),
                quiet_end_minute: Some(DEFAULT_QUIET_END_MINUTE),
                muted_category_ids: Vec::new(),
                updated_at: None,
            }),
        }
    }

    /// Saves the current user's preference (full-field commit), answering the saved state.
    async fn update_my_notification_preference(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateNotificationPreferenceRequest,
    ) -> Result<NotificationPreference, StatusError> {
        let payload = operator_of(&ctx)?;
        validate_quiet_window(
            req.quiet_enabled.unwrap_or(false),
            req.quiet_start_minute.unwrap_or(DEFAULT_QUIET_START_MINUTE),
            req.quiet_end_minute.unwrap_or(DEFAULT_QUIET_END_MINUTE),
        )?;
        if req.muted_category_ids.len() > MUTED_CATEGORY_CAP {
            return Err(status_error("BAD_REQUEST", "too many muted categories"));
        }

        let muted = serde_json::to_value(&req.muted_category_ids)
            .map_err(|_| status_error("BAD_REQUEST", "invalid muted category ids"))?;

        let repo = crate::admin::data::repos::NotificationPreferenceRepo::new(&self.state.db);
        let row = repo
            .upsert(
                payload.user_id,
                req.quiet_enabled.unwrap_or(false),
                req.quiet_start_minute.unwrap_or(DEFAULT_QUIET_START_MINUTE),
                req.quiet_end_minute.unwrap_or(DEFAULT_QUIET_END_MINUTE),
                Some(muted),
                payload.user_id,
            )
            .await?;
        Ok(pref_proto(row))
    }

    /// The enabled categories the current user may unsubscribe from (within this tenant).
    async fn list_my_notification_categories(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<ListMyNotificationCategoriesResponse, StatusError> {
        let scope = crate::admin::data::Viewer::from_ctx(&ctx).tenant_scope();
        let mut query = crate::admin::data::internal_message_categories::Entity::find()
            .filter(crate::admin::data::internal_message_categories::Column::IsEnabled.eq(true))
            .order_by_asc(crate::admin::data::internal_message_categories::Column::SortOrder);
        if let Some(tid) = scope {
            query = query
                .filter(crate::admin::data::internal_message_categories::Column::TenantId.eq(tid));
        }
        let rows = query
            .all(&self.state.db)
            .await
            .map_err(|_| crate::admin::state::internal_error("list categories failed"))?;
        Ok(ListMyNotificationCategoriesResponse {
            items: rows
                .into_iter()
                .map(|c| NotificationCategoryItem {
                    id: Some(c.id),
                    name: Some(c.name),
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_window_bounds_and_zero_width() {
        assert!(validate_quiet_window(true, 0, 1439).is_ok());
        assert!(validate_quiet_window(true, 1320, 480).is_ok()); // crossing midnight is legal
        assert!(validate_quiet_window(false, 1320, 1320).is_ok()); // zero width allowed while disabled
        assert!(validate_quiet_window(true, 1320, 1320).is_err()); // zero width rejected while enabled
        assert!(validate_quiet_window(true, -1, 480).is_err());
        assert!(validate_quiet_window(true, 0, 1440).is_err());
    }

    #[test]
    fn quiet_window_crossing_and_zero_width_semantics() {
        let w = |s: i32, e: i32| QuietWindow {
            enabled: true,
            start_minute: s,
            end_minute: e,
        };
        let t = |h: u32, m: u32| chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap();
        // The normal window [08:00, 22:00)
        assert!(!in_quiet_window(&w(480, 1320), t(7, 59)));
        assert!(in_quiet_window(&w(480, 1320), t(8, 0)));
        assert!(in_quiet_window(&w(480, 1320), t(21, 59)));
        assert!(!in_quiet_window(&w(480, 1320), t(22, 0)));
        // Cross-midnight 22:00→08:00 covers [22:00, 24h) ∪ [00:00, 08:00)
        assert!(in_quiet_window(&w(1320, 480), t(23, 0)));
        assert!(in_quiet_window(&w(1320, 480), t(0, 0)));
        assert!(in_quiet_window(&w(1320, 480), t(7, 59)));
        assert!(!in_quiet_window(&w(1320, 480), t(8, 0)));
        assert!(!in_quiet_window(&w(1320, 480), t(12, 0)));
        // A zero-wide window does not mute (the server-side fallback)
        assert!(!in_quiet_window(&w(600, 600), t(6, 0)));
        // Disabled does not mute
        let off = QuietWindow {
            enabled: false,
            start_minute: 1320,
            end_minute: 480,
        };
        assert!(!in_quiet_window(&off, t(23, 0)));
    }
}
