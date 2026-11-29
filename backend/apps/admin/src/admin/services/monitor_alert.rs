//! MonitorAlertService — monitoring alert-rule CRUD + manual evaluation
//! rounds.
//!
//! The alert→recovery paired-notification semantics (verbatim with the
//! reference evaluateOnce): crossing the limit alerts, returning inside
//! recovers, sustained breach re-alerts per cooldown_minutes. The
//! notifications themselves land with the outbound-delivery milestone —
//! for now every verdict honestly marks notified=false with a reason, but
//! firing status and last_value/last_alerted_at still write back so the
//! cooldown/recovery semantics take over seamlessly once outbound lands.
//! A failed collection round: skip that source's rules and do NOT clear
//! firing — collection jitter is not a recovery.

use std::sync::Arc;

use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::{ActiveModelTrait, Set};

use crate::admin::mapping;
use crate::admin::state::{db_err, operator_of, require_data, status_error, AppState, StatusError};
use crate::proto::monitor_alert::service::v1::{
    evaluate_monitor_alerts_response::RuleOutcome, CreateMonitorAlertRuleRequest,
    DeleteMonitorAlertRuleRequest, EvaluateMonitorAlertsRequest, EvaluateMonitorAlertsResponse,
    GetMonitorAlertRuleRequest, ListMonitorAlertRuleResponse, MonitorAlertRule,
    UpdateMonitorAlertRuleRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

use crate::proto::monitor_alert::service::v1::MonitorMetric as MetricEnum;

fn rule_proto(r: crate::admin::data::sys_monitor_alert_rules::Model) -> MonitorAlertRule {
    MonitorAlertRule {
        id: Some(r.id),
        name: Some(r.name),
        metric: r.metric.as_deref().and_then(mapping::monitor_metric_of),
        op: r.op.as_deref().and_then(mapping::monitor_alert_op_of),
        threshold: r.threshold,
        cooldown_minutes: r.cooldown_minutes,
        channel: r
            .channel
            .as_deref()
            .and_then(mapping::notification_channel_kind_of),
        target: Some(r.target),
        is_enabled: r.is_enabled,
        remark: r.remark,
        last_firing: r.last_firing,
        last_value: r.last_value,
        last_alerted_at: r
            .last_alerted_at
            .and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Field writes go through the update_mask whitelist gate (field-level
/// update semantics; no mask = the legacy if-let-Some full-commit).
/// name/target are NOT NULL columns on the req form (None never writes);
/// cooldown/target range validation stays in place (a closure cannot
/// short-circuit return Err, so touches + if-let); the other nullable
/// columns ride the opt form — selected + None payload = explicit clear,
/// an unmasked None leaves the column alone.
fn apply_fields(
    a: &mut crate::data::sys_monitor_alert_rules::ActiveModel,
    data: &MonitorAlertRule,
    mask: &crate::fieldmask::FieldMask,
) -> Result<(), StatusError> {
    crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
    // metric/op/cooldown/channel range validation stays in place (a closure
    // cannot short-circuit return Err); the None branch is exactly the
    // set_masked!(opt) shape — selected + None payload = explicit clear, an
    if mask.touches("metric") {
        match data.metric {
            Some(v) => {
                let s = mapping::monitor_metric_str(v)
                    .ok_or_else(|| status_error("BAD_REQUEST", "unknown metric"))?;
                a.metric = Set(Some(s.into()));
            }
            None => {
                if !mask.unrestricted() {
                    a.metric = Set(None);
                }
            }
        }
    }
    if mask.touches("op") {
        match data.op {
            Some(v) => {
                let s = mapping::monitor_alert_op_str(v)
                    .ok_or_else(|| status_error("BAD_REQUEST", "unknown op"))?;
                a.op = Set(Some(s.into()));
            }
            None => {
                if !mask.unrestricted() {
                    a.op = Set(None);
                }
            }
        }
    }
    crate::set_masked!(opt mask, a, threshold, data.threshold, |v: &f64| Some(
        *v
    ));
    if mask.touches("cooldown_minutes") {
        match data.cooldown_minutes {
            Some(v) => {
                if v > 1440 {
                    return Err(status_error(
                        "BAD_REQUEST",
                        "cooldown_minutes must be within 0..1440",
                    ));
                }
                a.cooldown_minutes = Set(Some(v));
            }
            None => {
                if !mask.unrestricted() {
                    a.cooldown_minutes = Set(None);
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
    if mask.touches("target") {
        if let Some(v) = &data.target {
            if v.len() < 3 || v.len() > 500 {
                return Err(status_error(
                    "BAD_REQUEST",
                    "target must be within 3..500 chars",
                ));
            }
            a.target = Set(v.clone());
        }
    }
    crate::set_masked!(opt mask, a, is_enabled, data.is_enabled, |v: &bool| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, remark, data.remark, |v: &String| Some(
        v.clone()
    ));
    Ok(())
}

/// Validation: a non-boolean metric must carry op/threshold; channel/target required.
fn validate_alert_rule(data: &MonitorAlertRule) -> Result<(), StatusError> {
    let metric = data
        .metric
        .and_then(mapping::monitor_metric_str)
        .unwrap_or_default();
    if metric != "DB_PING_FAIL" && (data.op.is_none() || data.threshold.is_none()) {
        return Err(status_error(
            "BAD_REQUEST",
            "op and threshold are required for non-boolean metrics",
        ));
    }
    if data.target.as_deref().map_or(true, |t| t.trim().is_empty()) {
        return Err(status_error("BAD_REQUEST", "target is required"));
    }
    Ok(())
}

pub struct MonitorAlertService {
    pub state: Arc<AppState>,
}

/// One round of metric sampling (the three server-side GO_/DB_ metrics share one read).
struct ServerSample {
    goroutines: Option<f64>,
    mem_alloc_mb: Option<f64>,
    db_open_connections: Option<f64>,
    db_ping_fail: Option<f64>,
}

impl MonitorAlertService {
    /// Server-side sampling: thread count / RSS stand in for the Go runtime's
    /// two metrics (this process is a Rust runtime; threads and RSS observe
    /// the same semantics), connections read pg_stat_activity, ping runs
    async fn collect_server(&self) -> ServerSample {
        use sea_orm::ConnectionTrait;
        // Thread count and RSS: /proc/self/status (Linux); hosts without it stay None.
        let (threads, rss_mb) = read_proc_self_status();
        let db_open = self
            .state
            .db
            .query_one_raw(sea_orm::Statement::from_string(
                self.state.db.get_database_backend(),
                "SELECT COUNT(*) AS cnt FROM pg_stat_activity WHERE datname = current_database()",
            ))
            .await
            .ok()
            .flatten()
            .and_then(|row| row.try_get::<i64>("", "cnt").ok())
            .map(|c| c as f64);
        let ping_ok = self
            .state
            .db
            .query_one_raw(sea_orm::Statement::from_string(
                self.state.db.get_database_backend(),
                "SELECT 1",
            ))
            .await;
        ServerSample {
            goroutines: threads,
            mem_alloc_mb: rss_mb,
            db_open_connections: db_open,
            db_ping_fail: ping_ok.is_err().then_some(1.0),
        }
    }

    /// Redis-side sampling: DBSIZE.
    async fn collect_redis(&self) -> Option<f64> {
        let mut conn = self.state.redis.clone();
        redis::cmd("DBSIZE")
            .query_async::<i64>(&mut conn)
            .await
            .ok()
            .map(|n| n as f64)
    }

    /// One rule's metric value: a missing source sample → None (the failed collection round).
    fn metric_value(metric: i32, server: &ServerSample, redis_size: Option<f64>) -> Option<f64> {
        match MetricEnum::try_from(metric) {
            Ok(MetricEnum::GoGoroutines) => server.goroutines,
            Ok(MetricEnum::GoMemAllocMb) => server.mem_alloc_mb,
            Ok(MetricEnum::DbOpenConnections) => server.db_open_connections,
            Ok(MetricEnum::DbPingFail) => server.db_ping_fail,
            Ok(MetricEnum::RedisDbSize) => redis_size,
            _ => None,
        }
    }

    /// Threshold judgment. DB_PING_FAIL is a boolean metric and bypasses the
    /// comparison: ping failure (value 1) is a breach, success (0) recovers;
    fn is_breached(metric: i32, op: Option<&str>, threshold: Option<f64>, value: f64) -> bool {
        if metric == MetricEnum::DbPingFail as i32 {
            return value >= 1.0;
        }
        match op {
            Some("GE") => value >= threshold.unwrap_or_default(),
            Some("LE") => value <= threshold.unwrap_or_default(),
            _ => false,
        }
    }
}

/// (threads, rss_mb) from /proc/self/status; non-Linux hosts answer (None, None).
fn read_proc_self_status() -> (Option<f64>, Option<f64>) {
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return (None, None);
    };
    let mut threads = None;
    let mut rss_mb = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Threads:") {
            threads = v.trim().parse::<f64>().ok();
        } else if let Some(v) = line.strip_prefix("VmRSS:") {
            // "  123456 kB"
            if let Some(kb) = v.split_whitespace().next() {
                rss_mb = kb.parse::<f64>().ok().map(|k| k / 1024.0);
            }
        }
    }
    (threads, rss_mb)
}

/// Cooldown judgment: sustained-breach re-alerting anchors on last_alerted_at.
fn cooldown_elapsed(last_alerted_at: Option<DateTimeWithTimeZone>, minutes: u32) -> bool {
    match last_alerted_at {
        None => true,
        Some(t) => {
            let elapsed = (crate::admin::data::now() - t).num_seconds().max(0);
            elapsed >= i64::from(minutes) * 60
        }
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::MonitorAlertServiceHandlers for MonitorAlertService {
    async fn list_monitor_alert_rule(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListMonitorAlertRuleResponse, StatusError> {
        let repo = crate::admin::data::repos::MonitorAlertRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListMonitorAlertRuleResponse {
            items: rows.into_iter().map(rule_proto).collect(),
            total: total as i64,
        })
    }

    async fn get_monitor_alert_rule(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetMonitorAlertRuleRequest,
    ) -> Result<MonitorAlertRule, StatusError> {
        let repo = crate::admin::data::repos::MonitorAlertRepo::new(&self.state.db);
        Ok(rule_proto(repo.get_by_id(req.id).await?))
    }

    async fn create_monitor_alert_rule(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateMonitorAlertRuleRequest,
    ) -> Result<MonitorAlertRule, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        validate_alert_rule(&data)?;
        let mut a = crate::admin::data::sys_monitor_alert_rules::ActiveModel {
            name: Set(data.name.clone().unwrap_or_default()),
            target: Set(data.target.clone().unwrap_or_default()),
            cooldown_minutes: Set(Some(data.cooldown_minutes.unwrap_or(30))),
            last_firing: Set(Some(false)),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked())?;
        let inserted = a.insert(&self.state.db).await.map_err(db_err)?;
        Ok(rule_proto(inserted))
    }

    async fn update_monitor_alert_rule(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateMonitorAlertRuleRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        validate_alert_rule(&data)?;
        let repo = crate::admin::data::repos::MonitorAlertRepo::new(&self.state.db);
        let row = repo.get_by_id(req.id).await?;
        let mut a: crate::data::sys_monitor_alert_rules::ActiveModel = row.into();
        // Field writes go through the update_mask whitelist gate (no mask = the
        // legacy full-commit); validate_alert_rule's payload-level checks stay
        // in place (they require target/op/threshold present in the payload —
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
        apply_fields(&mut a, &data, &mask)?;
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete_monitor_alert_rule(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteMonitorAlertRuleRequest,
    ) -> Result<Empty, StatusError> {
        let repo = crate::admin::data::repos::MonitorAlertRepo::new(&self.state.db);
        repo.get_by_id(req.id).await?;
        repo.delete_by_id(req.id).await?;
        Ok(Empty {})
    }

    /// One immediate evaluation round (the same core as the periodic scan):
    /// sample once → evaluate each enabled rule → write the states back;
    async fn evaluate_monitor_alerts(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: EvaluateMonitorAlertsRequest,
    ) -> Result<EvaluateMonitorAlertsResponse, StatusError> {
        let repo = crate::admin::data::repos::MonitorAlertRepo::new(&self.state.db);
        let rules = repo.list_enabled().await?;
        let server = self.collect_server().await;
        let redis_size = self.collect_redis().await;

        let mut outcomes = Vec::with_capacity(rules.len());
        for rule in rules {
            let metric = rule
                .metric
                .as_deref()
                .and_then(mapping::monitor_metric_of)
                .unwrap_or(MetricEnum::GoGoroutines as i32);
            let mut a: crate::admin::data::sys_monitor_alert_rules::ActiveModel =
                rule.clone().into();

            let Some(value) = Self::metric_value(metric, &server, redis_size) else {
                outcomes.push(RuleOutcome {
                    rule_id: rule.id,
                    name: rule.name.clone(),
                    firing: rule.last_firing.unwrap_or(false),
                    current_value: None,
                    notified: false,
                    // Failed collection round: skip without clearing firing (jitter is not a recovery).
                    reason: Some("采集失败".into()),
                });
                continue;
            };

            let breached = Self::is_breached(metric, rule.op.as_deref(), rule.threshold, value);
            let was_firing = rule.last_firing.unwrap_or(false);
            // Notifications land with the outbound-delivery milestone; notified
            // stays false but the semantic classification still comes through
            let notified = false;
            let (reason, alert_now) = if breached && !was_firing {
                // First firing → the alert notification
                (Some("越限告警待发：Rust 侧出站未移植".to_string()), true)
            } else if breached && was_firing {
                if cooldown_elapsed(rule.last_alerted_at, rule.cooldown_minutes.unwrap_or(30)) {
                    (
                        Some("冷却到期重发待发：Rust 侧出站未移植".to_string()),
                        true,
                    )
                } else {
                    (Some("冷却中".to_string()), false)
                }
            } else if !breached && was_firing {
                // Recovery notification (no cooldown gate: a late recovery notice is pointless)
                (Some("恢复通知待发：Rust 侧出站未移植".to_string()), true)
            } else {
                (Some("未越限未恢复".to_string()), false)
            };
            if alert_now {
                a.last_alerted_at = Set(Some(crate::admin::data::now()));
            }

            a.last_firing = Set(Some(breached));
            a.last_value = Set(Some(value));
            a.updated_at = Set(Some(crate::admin::data::now()));
            let _ = a.update(&self.state.db).await.map_err(db_err)?;

            outcomes.push(RuleOutcome {
                rule_id: rule.id,
                name: rule.name.clone(),
                firing: breached,
                current_value: Some(value),
                notified,
                reason,
            });
        }

        Ok(EvaluateMonitorAlertsResponse { outcomes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sys_monitor_alert_rules as alert_rules;
    use crate::proto::gen::services::MonitorAlertServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::{EntityTrait, Set};

    async fn plant(db: &sea_orm::DatabaseConnection, name: &str) -> alert_rules::Model {
        alert_rules::ActiveModel {
            name: Set(name.into()),
            metric: Set(Some("REDIS_DB_SIZE".into())),
            op: Set(Some("GE".into())),
            threshold: Set(Some(100.0)),
            target: Set("ops@example.com".into()),
            is_enabled: Set(Some(true)),
            remark: Set(Some("原始备注".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> alert_rules::Model {
        alert_rules::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(
        id: i64,
        data: MonitorAlertRule,
        paths: &[&str],
    ) -> UpdateMonitorAlertRuleRequest {
        UpdateMonitorAlertRuleRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only remark selected, a payload carrying threshold/is_enabled must not
    /// move. validate_alert_rule's payload-level check requires target — the
    /// validation face and the write face are separate: carry it in the
    /// payload and the columns stay free of unselected payload fields.
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = MonitorAlertService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "redis 容量").await;

        svc.update_monitor_alert_rule(
            ctx(0, 9),
            update_req(
                row.id,
                MonitorAlertRule {
                    remark: Some("新备注".into()),
                    threshold: Some(9999.0),
                    is_enabled: Some(false),
                    // Payload-level validation requires target/op/threshold present
                    target: Some("ops@example.com".into()),
                    op: Some(1),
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
            fresh.threshold,
            Some(100.0),
            "unmasked threshold is not writable through the gate"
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
        let svc = MonitorAlertService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "redis 容量").await;

        // No mask: None leaves the column alone.
        svc.update_monitor_alert_rule(
            ctx(0, 9),
            UpdateMonitorAlertRuleRequest {
                id: row.id,
                data: Some(MonitorAlertRule {
                    remark: Some("改备注".into()),
                    // Payload-level validation requires target/op/threshold present.
                    target: Some("ops@example.com".into()),
                    op: Some(1),
                    threshold: Some(100.0),
                    ..Default::default()
                }),
                update_mask: None,
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.op.as_deref(),
            Some("GE"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update_monitor_alert_rule(
            ctx(0, 9),
            update_req(
                row.id,
                MonitorAlertRule {
                    // Payload-level validation: the boolean DB_PING_FAIL is exempt
                    metric: Some(4),
                    target: Some("ops@example.com".into()),
                    ..Default::default()
                },
                &["op"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.op.is_none(),
            "masked None explicitly clears the column"
        );
    }

    #[test]
    fn boolean_metric_bypasses_threshold_compare() {
        let ping_fail = MetricEnum::DbPingFail as i32;
        let redis_size = MetricEnum::RedisDbSize as i32;
        // DB_PING_FAIL: value 1 is a breach, 0 recovers; op/threshold ignored
        assert!(MonitorAlertService::is_breached(ping_fail, None, None, 1.0));
        assert!(!MonitorAlertService::is_breached(
            ping_fail, None, None, 0.0
        ));
        // Numeric metrics follow GE/LE
        assert!(MonitorAlertService::is_breached(
            redis_size,
            Some("GE"),
            Some(100.0),
            101.0
        ));
        assert!(!MonitorAlertService::is_breached(
            redis_size,
            Some("GE"),
            Some(100.0),
            99.0
        ));
        assert!(MonitorAlertService::is_breached(
            redis_size,
            Some("LE"),
            Some(10.0),
            9.0
        ));
    }

    #[test]
    fn cooldown_anchors_on_last_alerted_at() {
        assert!(cooldown_elapsed(None, 30));
        let now = crate::admin::data::now();
        // 31 minutes ago → due
        let old = now - chrono::Duration::minutes(31);
        assert!(cooldown_elapsed(Some(old), 30));
        // 29 minutes ago → cooling down
        let recent = now - chrono::Duration::minutes(29);
        assert!(!cooldown_elapsed(Some(recent), 30));
    }

    #[test]
    fn proc_status_reader_parses_or_yields_none() {
        let (threads, rss) = read_proc_self_status();
        // A Linux test host should resolve positives; other hosts answer None for both
        match (threads, rss) {
            (Some(t), Some(m)) => {
                assert!(t > 0.0 && m >= 0.0);
            }
            (None, None) => {}
            other => panic!("mixed sample {other:?}"),
        }
    }
}
