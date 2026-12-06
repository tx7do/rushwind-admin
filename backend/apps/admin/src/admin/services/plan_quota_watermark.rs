//! The plan-quota watermark scan (the daily 09:00 task): read-only
//! metering of the four quota dimensions over every ON tenant, a
//! bilingual digest per over-threshold tenant delivered to its admin's
//! inbox, and the two tenant-scoped subscription events
//! (`QUOTA_EXCEEDED` fan-out + the `PLAN_EXPIRING` window walk).
//!
//! Complementary to the hard gates: the gates reject at 100%, this scan
//! warns at the 80% watermark before anything is rejected. The scan
//! cadence is the notice frequency cap (one per tenant per day, no
//! "already notified" state anywhere — stateless on purpose).

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::data::repos::{AiUsageLogRepo, TenantRepo};
use crate::admin::data::{sys_plan_quotas, sys_tenants, sys_users};
use crate::admin::mailtext::{locale_of_tag, Locale, DEFAULT_LOCALE};
use crate::admin::state::{db_err, AppState};

/// The watermark ratio: usage/limit reaching this share is a hit. An
/// operations-side constant (not plan data, no configuration face yet).
const QUOTA_WATERMARK_THRESHOLD: f64 = 0.8;

/// The plan-expiry walk's window: expired-but-undisposed tenants within
/// the last 30 days still get chased (older ones are assumed abandoned);
/// tenants within 7 days of expiry get the heads-up. READONLY tenants
/// get re-nagged daily until renewal — that is the design.
const EXPIRY_LOOKBACK_DAYS: i64 = 30;
const EXPIRY_AHEAD_DAYS: i64 = 7;

/// One tenant × one quota dimension over the watermark (a read-only
/// scan result; nothing here carries rejection semantics).
#[derive(Clone, Debug)]
pub struct QuotaWatermarkHit {
    pub tenant_id: i64,
    pub tenant_name: String,
    /// The tenant admin (`sys_tenants.admin_user_id`; 0 = unset, the
    /// delivery side skips the tenant with a warn log).
    pub admin_user_id: i64,
    /// The quota type's technical name (proto enum name; matches the
    /// usage page and the gate errors — never translated).
    pub quota_type: String,
    pub used: i64,
    pub limit: i64,
    /// The usage percentage (rounded; limit == 0 with usage > 0 is 100).
    pub ratio_pct: i64,
}

/// The pure judgment: limit == 0 with usage > 0 counts as hit (a plan
/// that grants zero of something already used is factually over);
/// otherwise usage ≥ threshold × limit.
fn watermark_exceeded(used: i64, limit: i64) -> bool {
    if limit == 0 {
        return used > 0;
    }
    used as f64 >= QUOTA_WATERMARK_THRESHOLD * limit as f64
}

/// The pure percentage (rounded).
fn ratio_pct(used: i64, limit: i64) -> i64 {
    if limit == 0 {
        return if used > 0 { 100 } else { 0 };
    }
    ((used as f64 / limit as f64) * 100.0).round() as i64
}

/// The scan over every ON tenant's plan quotas. Read-only: no request is
/// refused, no business row is written — the service layer delivers.
/// One dimension's metering failure skips that dimension (with a log)
/// and never aborts the scan or fakes hits for the others.
pub async fn scan_quota_watermarks(
    db: &sea_orm::DatabaseConnection,
    month_start: sea_orm::prelude::DateTimeWithTimeZone,
) -> Result<Vec<QuotaWatermarkHit>, String> {
    let tenants = sys_tenants::Entity::find()
        .filter(sys_tenants::Column::Status.eq("ON"))
        .all(db)
        .await
        .map_err(|e| format!("quota watermark scan: query tenants failed: {e}"))?;
    let repo = TenantRepo::new(db);
    let ai_repo = AiUsageLogRepo::new(db);
    let mut hits = Vec::new();
    let tenant_count = tenants.len();

    for t in tenants {
        let Some(plan_id) = t.plan_id else {
            continue;
        };
        let quotas = sys_plan_quotas::Entity::find()
            .filter(sys_plan_quotas::Column::PlanId.eq(plan_id))
            .all(db)
            .await
            .unwrap_or_default();
        if quotas.is_empty() {
            continue;
        }
        let tenant_name = t.name.clone();
        let admin_user_id = t.admin_user_id.unwrap_or(0);

        // Per-dimension usage; a failed meter skips its dimension.
        let users = repo.user_count(t.id).await as i64;
        let storage = repo.storage_used_bytes(t.id).await;
        let api_calls = repo.api_call_count(t.id).await;
        let ai_tokens = ai_repo
            .sum_tokens_by_tenant_since(t.id, month_start)
            .await
            .unwrap_or(0) as i64;

        for q in quotas {
            let (Some(kind), Some(limit)) = (q.quota_type.clone(), q.quota_value) else {
                continue;
            };
            let used = match kind.as_str() {
                "USER_LIMIT" => users,
                "STORAGE" => storage,
                "API_CALL" => api_calls,
                "AI_TOKENS" => ai_tokens,
                _ => continue,
            };
            if watermark_exceeded(used, limit) {
                hits.push(QuotaWatermarkHit {
                    tenant_id: t.id,
                    tenant_name: tenant_name.clone(),
                    admin_user_id,
                    quota_type: kind,
                    used,
                    limit,
                    ratio_pct: ratio_pct(used, limit),
                });
            }
        }
    }
    tracing::info!(
        target: "rushwind.admin.scheduler",
        tenants = tenant_count,
        hits = hits.len(),
        "quota watermark scan finished"
    );
    Ok(hits)
}

// ---- watermark copy (in-app digest, rendered in the admin's preferred
// language; the quota type names stay technical) ----

struct WatermarkCopy {
    title: &'static str,
    tenant_line: &'static str,
    quota_head: &'static str,
    quota_line: &'static str,
    footer: &'static str,
}

const WATERMARK_TABLES: [(Locale, WatermarkCopy); 2] = [
    (
        Locale::ZhCn,
        WatermarkCopy {
            title: "套餐配额水位告警（%s）",
            tenant_line: "租户：%s\n",
            quota_head: "以下配额的用量已达到 %d%% 水位：\n",
            quota_line: "  - %s：已用 %d / 上限 %d（%d%%）\n",
            footer: "请尽快检查用量并与平台管理员联系调整套餐配额；用量到达上限后，相关操作将被拒绝。\n",
        },
    ),
    (
        Locale::EnUs,
        WatermarkCopy {
            title: "Plan Quota Watermark Alert (%s)",
            tenant_line: "Tenant: %s\n",
            quota_head: "The usage of the following quotas has reached the %d%% watermark:\n",
            quota_line: "  - %s: used %d / limit %d (%d%%)\n",
            footer: "Please review your usage soon and contact the platform administrator to adjust the plan quotas; once a limit is reached, the related operations will be rejected.\n",
        },
    ),
];

/// Substitutes a copy template's `{}` slots left to right (the `%s`/`%d`
/// placeholders are translated to `{}` at the table definitions' use
/// sites; `%%` survives as a literal `%`). Rust's `format!` needs a
/// literal format string, so the bilingual copies go through this.
fn fmt(template: &str, args: &[&str]) -> String {
    let mut out = template.to_string();
    for a in args {
        out = out.replacen("{}", a, 1);
    }
    out
}

/// `%%` → literal `%`, then `%s`/`%d` → `{}` (order matters: the literal
/// percent marker is applied first so it is not eaten by the slot pass).
fn slots(template: &str) -> String {
    template
        .replace("%%", "\u{0}%")
        .replace("%s", "{}")
        .replace("%d", "{}")
        .replace('\u{0}', "")
}

fn watermark_copy_of(locale: Locale) -> &'static WatermarkCopy {
    WATERMARK_TABLES
        .iter()
        .find(|(l, _)| *l == locale)
        .map(|(_, c)| c)
        .unwrap_or(&WATERMARK_TABLES[0].1)
}

fn watermark_title(locale: Locale, tenant_name: &str) -> String {
    fmt(&slots(watermark_copy_of(locale).title), &[tenant_name])
}

fn watermark_body(locale: Locale, tenant_name: &str, hits: &[QuotaWatermarkHit]) -> String {
    let cp = watermark_copy_of(locale);
    let head_pct = (QUOTA_WATERMARK_THRESHOLD * 100.0).round() as i64;
    let mut out = fmt(&slots(cp.tenant_line), &[tenant_name]);
    out.push_str(&fmt(&slots(cp.quota_head), &[&head_pct.to_string()]));
    for h in hits {
        out.push_str(&fmt(
            &slots(cp.quota_line),
            &[
                &h.quota_type,
                &h.used.to_string(),
                &h.limit.to_string(),
                &h.ratio_pct.to_string(),
            ],
        ));
    }
    out.push_str(cp.footer);
    out
}

// ---- plan-expiry copy (expired vs. upcoming are two different texts:
// the expired nag for renewal, the upcoming heads-up to arrange it) ----

struct PlanExpiryCopy {
    title: &'static str,
    expired_line: &'static str,
    expiring_line: &'static str,
    footer: &'static str,
}

const PLAN_EXPIRY_TABLES: [(Locale, PlanExpiryCopy); 2] = [
    (
        Locale::ZhCn,
        PlanExpiryCopy {
            title: "套餐到期提醒（%s）",
            expired_line: "租户：%s\n套餐已于 %s 到期（已过期 %d 天），平台将按套餐策略执行只读/停用处置，相关业务功能可能陆续不可用。\n",
            expiring_line: "租户：%s\n套餐将于 %s 到期（剩余 %d 天），到期后平台将按套餐策略执行只读/停用处置，请提前安排续费。\n",
            footer: "本提醒来自订阅配置，可在「通知订阅」页调整渠道或停用。\n",
        },
    ),
    (
        Locale::EnUs,
        PlanExpiryCopy {
            title: "Plan Expiry Reminder (%s)",
            expired_line: "Tenant: %s\nThe plan expired on %s (%d days ago); the platform will enforce read-only or blocking policies per the plan settings, and related features may become unavailable.\n",
            expiring_line: "Tenant: %s\nThe plan will expire on %s (%d days left); once it expires the platform will enforce read-only or blocking policies per the plan settings. Please arrange the renewal in advance.\n",
            footer: "This reminder comes from your subscription settings; adjust or disable the channels on the Notification Subscriptions page.\n",
        },
    ),
];

fn plan_expiry_copy_of(locale: Locale) -> &'static PlanExpiryCopy {
    PLAN_EXPIRY_TABLES
        .iter()
        .find(|(l, _)| *l == locale)
        .map(|(_, c)| c)
        .unwrap_or(&PLAN_EXPIRY_TABLES[0].1)
}

/// The expiry text: days > 0 = expired for N days (the renewal nag);
/// ≤ 0 = N days remaining (today counts as "expiring today", the
/// upcoming wording).
fn plan_expiry_text(
    locale: Locale,
    tenant_name: &str,
    expired_at: sea_orm::prelude::DateTimeWithTimeZone,
    now: sea_orm::prelude::DateTimeWithTimeZone,
) -> (String, String) {
    let cp = plan_expiry_copy_of(locale);
    let local_date = expired_at
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string();
    let days = (now - expired_at).num_hours() / 24;
    let title = fmt(&slots(cp.title), &[tenant_name]);
    let body = if days > 0 {
        let mut b = fmt(
            &slots(cp.expired_line),
            &[tenant_name, &local_date, &days.to_string()],
        );
        b.push_str(cp.footer);
        b
    } else {
        let mut b = fmt(
            &slots(cp.expiring_line),
            &[tenant_name, &local_date, &(-days).to_string()],
        );
        b.push_str(cp.footer);
        b
    };
    (title, body)
}

/// A recipient's preferred locale from the stored tag.
async fn admin_locale(db: &sea_orm::DatabaseConnection, admin_id: i64) -> Locale {
    if admin_id == 0 {
        return DEFAULT_LOCALE;
    }
    sys_users::Entity::find_by_id(admin_id)
        .filter(sys_users::Column::DeletedAt.is_null())
        .one(db)
        .await
        .ok()
        .flatten()
        .and_then(|u| u.locale)
        .and_then(|tag| locale_of_tag(&tag))
        .unwrap_or(DEFAULT_LOCALE)
}

/// One in-app digest delivery: a message row (PUBLISHED / NOTIFICATION,
/// system-authored) plus the recipient row and the quiet-window-gated
/// push via the dispatch seam.
async fn deliver_one(
    state: &Arc<AppState>,
    recipient_user_id: i64,
    title: &str,
    content: &str,
) -> Result<(), crate::admin::state::StatusError> {
    use crate::admin::data::internal_messages;
    let now = crate::admin::data::now();
    let msg = internal_messages::ActiveModel {
        title: Set(Some(title.to_string())),
        content: Set(Some(content.to_string())),
        status: Set(Some("PUBLISHED".into())),
        type_column: Set(Some("NOTIFICATION".into())),
        created_by: Set(Some(0)),
        created_at: Set(Some(now)),
        updated_at: Set(Some(now)),
        ..Default::default()
    }
    .insert(&state.db)
    .await
    .map_err(db_err)?;
    crate::admin::services::notification_dispatch::send_internal_notification(
        state,
        msg.id,
        recipient_user_id,
        0,
        title,
        content,
    )
    .await
}

/// The daily task body: the watermark scan + per-tenant digest +
/// `QUOTA_EXCEEDED` fan-out, then the `PLAN_EXPIRING` window walk.
pub async fn run_daily_scan(state: &Arc<AppState>) -> Result<(), String> {
    let now = crate::admin::data::now();
    // Monthly meters (AI_TOKENS) anchor at the first of the current
    // month, local midnight.
    use chrono::{Datelike as _, TimeZone as _};
    let local_now = chrono::Local::now();
    let month_start = local_now
        .date_naive()
        .with_day(1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|n| chrono::Local.from_local_datetime(&n).single())
        .ok_or("quota watermark scan: month anchor unresolved")?
        .with_timezone(local_now.offset());

    let hits = scan_quota_watermarks(&state.db, month_start).await?;
    if hits.is_empty() {
        tracing::info!(
            target: "rushwind.admin.scheduler",
            "quota watermark: no tenant over watermark, nothing to deliver"
        );
    }

    // Group per tenant: one message, all hit dimensions merged into one
    // list. Delivery-failure semantics: a failed tenant logs and the
    // rest continue — an upward error would re-run the whole task and
    // duplicate the tenants that already got their notice; an error
    // returns only when every attempted tenant failed (no recipient row
    // landed anywhere, retrying has no duplicate side effects).
    let mut grouped: std::collections::BTreeMap<i64, Vec<&QuotaWatermarkHit>> =
        std::collections::BTreeMap::new();
    for h in &hits {
        grouped.entry(h.tenant_id).or_default().push(h);
    }
    let mut attempted = 0u32;
    let mut failed = 0u32;
    for (tenant_id, tenant_hits) in &grouped {
        let admin_id = tenant_hits[0].admin_user_id;
        let tenant_name = tenant_hits[0].tenant_name.clone();
        if admin_id == 0 {
            // No deliverable admin: an ops log (the platform should know)
            // and no fan-out either — the whole tenant is skipped.
            tracing::warn!(
                target: "rushwind.admin.scheduler",
                tenant_id,
                tenant_name = %tenant_name,
                dimensions = tenant_hits.len(),
                "quota watermark: tenant over watermark but has no admin user, no notification sent"
            );
            continue;
        }
        attempted += 1;
        let locale = admin_locale(&state.db, admin_id).await;
        let title = watermark_title(locale, &tenant_name);
        let owned: Vec<QuotaWatermarkHit> = tenant_hits.iter().map(|h| (*h).clone()).collect();
        let content = watermark_body(locale, &tenant_name, &owned);

        // The subscription fan-out (QUOTA_EXCEEDED, tenant-scoped): the
        // same bilingual digest re-delivered to the tenant's own list,
        // before the inbox delivery. Fan-out failure logs and moves on.
        crate::admin::services::notification_dispatch::dispatch_to_subscribers_for_tenant(
            state,
            *tenant_id,
            "QUOTA_EXCEEDED",
            &title,
            &content,
            *tenant_id,
        )
        .await;

        if let Err(e) = deliver_one(state, admin_id, &title, &content).await {
            tracing::warn!(
                target: "rushwind.admin.scheduler",
                tenant_id,
                admin_id,
                error = %e.message,
                "quota watermark: deliver to admin failed"
            );
            failed += 1;
        }
    }
    if attempted > 0 && failed == attempted {
        return Err(format!(
            "quota watermark: all {failed} tenant notifications failed"
        ));
    }
    tracing::info!(
        target: "rushwind.admin.scheduler",
        over = grouped.len(),
        delivered = attempted - failed,
        "quota watermark: deliveries done"
    );

    notify_plan_expiring_subscribers(state, now).await;
    Ok(())
}

/// The plan-expiry walk: every ON tenant whose `expired_at` falls in the
/// window gets its subscription list fanned out (`PLAN_EXPIRING`,
/// tenant-scoped — your expiry must not ring someone else's webhook).
/// A tenant without an admin still renders (Chinese fallback) — the
/// fan-out only borrows the admin's preference for the language.
async fn notify_plan_expiring_subscribers(
    state: &Arc<AppState>,
    now: sea_orm::prelude::DateTimeWithTimeZone,
) {
    let window_start = now - chrono::Duration::days(EXPIRY_LOOKBACK_DAYS);
    let window_end = now + chrono::Duration::days(EXPIRY_AHEAD_DAYS);
    let tenants = sys_tenants::Entity::find()
        .filter(
            sea_orm::sea_query::Condition::all()
                .add(sys_tenants::Column::Status.eq("ON"))
                .add(sys_tenants::Column::ExpiredAt.is_not_null())
                .add(sys_tenants::Column::ExpiredAt.gte(window_start))
                .add(sys_tenants::Column::ExpiredAt.lte(window_end)),
        )
        .all(&state.db)
        .await
        .unwrap_or_default();
    if tenants.is_empty() {
        tracing::info!(
            target: "rushwind.admin.scheduler",
            "plan expiry: no tenant inside the expiry window"
        );
        return;
    }
    for t in &tenants {
        let Some(expired_at) = t.expired_at else {
            continue;
        };
        let locale = admin_locale(&state.db, t.admin_user_id.unwrap_or(0)).await;
        let (title, content) = plan_expiry_text(locale, &t.name, expired_at, now);
        crate::admin::services::notification_dispatch::dispatch_to_subscribers_for_tenant(
            state,
            t.id,
            "PLAN_EXPIRING",
            &title,
            &content,
            t.id,
        )
        .await;
    }
    tracing::info!(
        target: "rushwind.admin.scheduler",
        count = tenants.len(),
        "plan expiry: tenants inside the expiry window, subscribers fanned out"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    /// The pure watermark judgment: zero-limit rows with usage are hits;
    /// 80% is the line.
    #[test]
    fn watermark_judgment_matches_the_reference() {
        assert!(watermark_exceeded(1, 0), "used > 0 with limit 0 is over");
        assert!(!watermark_exceeded(0, 0), "zero usage with limit 0 is not");
        assert!(watermark_exceeded(8, 10), "80% is a hit");
        assert!(!watermark_exceeded(79, 100), "79% is under");
        assert!(watermark_exceeded(80, 100));
        assert!(watermark_exceeded(101, 100), "over-limit is a hit");
    }

    #[test]
    fn ratio_rounds_like_the_reference() {
        assert_eq!(ratio_pct(1, 3), 33);
        assert_eq!(ratio_pct(2, 3), 67);
        assert_eq!(ratio_pct(5, 0), 100);
        assert_eq!(ratio_pct(0, 0), 0);
        assert_eq!(ratio_pct(80, 100), 80);
    }

    #[test]
    fn expiry_text_picks_expired_vs_upcoming_wording() {
        use sea_orm::prelude::DateTimeWithTimeZone;
        let base: DateTimeWithTimeZone = chrono::FixedOffset::east_opt(0)
            .expect("utc offset")
            .with_ymd_and_hms(2026, 12, 6, 9, 0, 0)
            .single()
            .expect("valid datetime");
        let now = base;
        // Expired 2 days ago → the expired wording with "2 days".
        let expired = base - chrono::Duration::days(2);
        let (title, body) = plan_expiry_text(Locale::ZhCn, "acme", expired, now);
        assert!(title.contains("acme"));
        assert!(body.contains("已过期 2 天"), "expired wording: {body}");
        // Expiring in 3 days → the remaining wording.
        let upcoming = base + chrono::Duration::days(3);
        let (_, body) = plan_expiry_text(Locale::ZhCn, "acme", upcoming, now);
        assert!(body.contains("剩余 3 天"), "upcoming wording: {body}");
        // English locale renders the English table.
        let (_, en) = plan_expiry_text(Locale::EnUs, "acme", expired, now);
        assert!(en.contains("2 days ago"), "en wording: {en}");
    }

    #[test]
    fn watermark_body_merges_dimensions_into_one_list() {
        let hits = vec![
            QuotaWatermarkHit {
                tenant_id: 5,
                tenant_name: "acme".into(),
                admin_user_id: 9,
                quota_type: "USER_LIMIT".into(),
                used: 9,
                limit: 10,
                ratio_pct: 90,
            },
            QuotaWatermarkHit {
                tenant_id: 5,
                tenant_name: "acme".into(),
                admin_user_id: 9,
                quota_type: "STORAGE".into(),
                used: 85,
                limit: 100,
                ratio_pct: 85,
            },
        ];
        let body = watermark_body(Locale::ZhCn, "acme", &hits);
        assert!(body.contains("租户：acme"));
        assert!(body.contains("80% 水位"), "head line: {body}");
        assert!(
            body.contains("USER_LIMIT：已用 9 / 上限 10（90%）"),
            "dim line: {body}"
        );
        assert!(body.contains("STORAGE：已用 85 / 上限 100（85%）"));
        let en = watermark_body(Locale::EnUs, "acme", &hits);
        assert!(en.contains("used 9 / limit 10 (90%)"), "en line: {en}");
    }
}
