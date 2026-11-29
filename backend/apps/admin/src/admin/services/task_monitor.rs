//! TaskMonitorService — system-level resident-task inspection (a read-only
//! queue projection, no side effects).
//!
//! The reference reads asynq SchedulerEntries + Inspector; this repo's
//! counterpart faces are the `rushwind_apalis_jobs` table (the
//! rushwind-apalis-postgres stored state) and apalis::cron_jobs' scheduling
//! registry. Status projection: running→active, pending(attempts=0)→pending,
//! pending(attempts>0)→retry (back in queue), killed→archived (dead letter).
//! The recent-failure detail = retry + archived rows merged by time
//! descending and truncated (the reference's "retry+archived merge"
//! semantics). A missing scheduling table (the worker never started) reads

use std::sync::Arc;

use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr, Statement};

use crate::admin::state::{internal_error, AppState, StatusError};
use crate::proto::task::service::v1::{
    InspectSystemTasksRequest, InspectSystemTasksResponse, SystemTaskFailure,
    SystemTaskScheduleEntry, SystemTaskStateSummary,
};

/// The recent-failure detail's per-type retention (the "truncate" semantics; the reference truncates at the constant 5).
const RECENT_FAILURES_CAP: usize = 5;

const QUEUE_NAME: &str = "default";

pub struct TaskMonitorService {
    pub state: Arc<AppState>,
}

fn ts(t: DateTimeWithTimeZone) -> Option<pbjson_types::Timestamp> {
    crate::admin::state::datetime_to_ts(t)
}

/// The next fire point: scanning back minute-by-minute from now (scheduling granularity is minutes; at most a day).
fn next_enqueue(
    spec: &rushwind_transport_cron::CronSpec,
    now: chrono::NaiveDateTime,
) -> chrono::NaiveDateTime {
    // The enqueue point is a cron minute boundary: the start floors off the
    // seconds (now=10:30:15 → scanning from 10:31:00), otherwise the answer
    use chrono::Timelike as _;
    let minute = now.with_second(0).unwrap_or(now);
    let mut t = minute + chrono::Duration::minutes(1);
    for _ in 0..(24 * 60) {
        if spec.matches(t) {
            return t;
        }
        t += chrono::Duration::minutes(1);
    }
    now
}

async fn queue_table_exists(db: &DatabaseConnection) -> bool {
    let stmt = Statement::from_string(
        db.get_database_backend(),
        "SELECT 1 FROM information_schema.tables WHERE table_name = 'rushwind_apalis_jobs'",
    );
    matches!(db.query_one_raw(stmt).await, Ok(Some(_)))
}

#[async_trait::async_trait]
impl crate::proto::gen::services::TaskMonitorServiceHandlers for TaskMonitorService {
    /// One-stop inspection: scheduling entries + per-type queue states and failure details.
    async fn inspect_system_tasks(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: InspectSystemTasksRequest,
    ) -> Result<InspectSystemTasksResponse, StatusError> {
        let now = crate::admin::data::now();

        // Scheduling entries: the registry + each type's latest enqueue time (the queue rows' MAX(created_at)).
        let mut schedules = Vec::new();
        for (name, spec_str) in crate::admin::server::apalis::schedule_registry() {
            let spec = rushwind_transport_cron::CronSpec::parse(spec_str)
                .map_err(|e| internal_error(format!("cron spec {spec_str}: {e}")))?;
            schedules.push(SystemTaskScheduleEntry {
                task_type: name.to_string(),
                cron_spec: spec_str.to_string(),
                next_enqueue_at: ts(next_enqueue(&spec, now.naive_utc())
                    .and_utc()
                    .fixed_offset()),
                prev_enqueue_at: None, // below, from the queue table
            });
        }

        // The queue table not yet built (the worker never started) → an all-empty face, not an error.
        if !queue_table_exists(&self.state.db).await {
            return Ok(InspectSystemTasksResponse {
                queue: QUEUE_NAME.into(),
                schedules,
                summaries: Vec::new(),
            });
        }

        // Each type's latest enqueue time (prev).
        let prev_rows = self
            .query(
                "SELECT payload::jsonb->>'type' AS task_type, MAX(created_at) AS last_at \
                 FROM rushwind_apalis_jobs GROUP BY 1",
            )
            .await?;
        // The queue table's time columns are born TIMESTAMPTZ (the framework
        // build DDL) — decoding must use the timestamptz type; a naive type is
        // rejected by sqlx's OID compatibility check (previously the naive
        let mut prev: Vec<(String, Option<DateTimeWithTimeZone>)> = Vec::new();
        for row in &prev_rows {
            let name: String = row.try_get("", "task_type").unwrap_or_default();
            let at: Option<DateTimeWithTimeZone> = row.try_get("", "last_at").ok();
            prev.push((name, at));
        }
        for entry in &mut schedules {
            if let Some((_, at)) = prev.iter().find(|(n, _)| *n == entry.task_type) {
                entry.prev_enqueue_at = at.and_then(ts);
            }
        }

        // The status summary: counts per type × projection bucket.
        let count_rows = self
            .query(
                "SELECT payload::jsonb->>'type' AS task_type, \
                        CASE WHEN status = 'running' THEN 'active' \
                             WHEN status = 'pending' AND attempts = 0 THEN 'pending' \
                             WHEN status = 'pending' THEN 'retry' \
                             WHEN status = 'killed' THEN 'archived' \
                             ELSE status END AS bucket, \
                        COUNT(*) AS cnt \
                 FROM rushwind_apalis_jobs GROUP BY 1, 2",
            )
            .await?;
        #[derive(Default)]
        struct Counts {
            active: u32,
            pending: u32,
            retry: u32,
            archived: u32,
        }
        let mut order: Vec<String> = Vec::new();
        let mut counts: std::collections::BTreeMap<String, Counts> =
            std::collections::BTreeMap::new();
        for row in &count_rows {
            let name: String = row.try_get("", "task_type").unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let bucket: String = row.try_get("", "bucket").unwrap_or_default();
            let cnt: i64 = row.try_get("", "cnt").unwrap_or(0);
            let c = counts.entry(name.clone()).or_default();
            if !order.contains(&name) {
                order.push(name);
            }
            match bucket.as_str() {
                "active" => c.active = cnt as u32,
                "pending" => c.pending = cnt as u32,
                "retry" => c.retry = cnt as u32,
                "archived" => c.archived = cnt as u32,
                _ => {}
            }
        }

        // The recent-failure detail: retry + archived rows by failure time descending, truncated per type.
        let fail_rows = self
            .query(
                "SELECT payload::jsonb->>'type' AS task_type, \
                        CASE WHEN status = 'killed' THEN 'archived' ELSE 'retry' END AS state, \
                        COALESCE(last_error, '') AS last_error, \
                        updated_at, attempts, max_attempts, run_at \
                 FROM rushwind_apalis_jobs \
                 WHERE status = 'killed' OR (status = 'pending' AND attempts > 0) \
                 ORDER BY updated_at DESC LIMIT 200",
            )
            .await?;
        let mut failures: std::collections::BTreeMap<String, Vec<SystemTaskFailure>> =
            std::collections::BTreeMap::new();
        for row in &fail_rows {
            let name: String = row.try_get("", "task_type").unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let state: String = row.try_get("", "state").unwrap_or_default();
            let is_archived = state == "archived";
            let list = failures.entry(name.clone()).or_default();
            if list.len() >= RECENT_FAILURES_CAP {
                continue;
            }
            list.push(SystemTaskFailure {
                task_type: name,
                queue: QUEUE_NAME.into(),
                state,
                last_error: row.try_get("", "last_error").unwrap_or_default(),
                last_failed_at: row
                    .try_get::<Option<DateTimeWithTimeZone>>("", "updated_at")
                    .ok()
                    .flatten()
                    .and_then(ts),
                retried: row.try_get::<i32>("", "attempts").unwrap_or(0).max(0) as u32,
                max_retry: row.try_get::<i32>("", "max_attempts").unwrap_or(0).max(0) as u32,
                // The next retry time (archived has none)
                next_process_at: if is_archived {
                    None
                } else {
                    row.try_get::<Option<DateTimeWithTimeZone>>("", "run_at")
                        .ok()
                        .flatten()
                        .and_then(ts)
                },
            });
        }

        let mut summaries = Vec::new();
        for name in &order {
            let c = &counts[name];
            summaries.push(SystemTaskStateSummary {
                task_type: name.clone(),
                active: c.active,
                pending: c.pending,
                retry: c.retry,
                archived: c.archived,
                recent_failures: failures.remove(name).unwrap_or_default(),
            });
        }

        Ok(InspectSystemTasksResponse {
            queue: QUEUE_NAME.into(),
            schedules,
            summaries,
        })
    }
}

impl TaskMonitorService {
    /// Native read-only queries (the inspection face is all SQL projection; no SeaORM entities are built).
    async fn query(&self, sql: &str) -> Result<Vec<sea_orm::QueryResult>, StatusError> {
        self.state
            .db
            .query_all_raw(Statement::from_string(
                self.state.db.get_database_backend(),
                sql,
            ))
            .await
            .map_err(|e: DbErr| internal_error(format!("task inspect: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_enqueue_scans_forward_to_the_next_matching_minute() {
        use chrono::Timelike as _;
        let hourly = rushwind_transport_cron::CronSpec::parse("0 * * * *").unwrap();
        let now = chrono::NaiveDate::from_ymd_opt(2026, 11, 6)
            .unwrap()
            .and_hms_opt(10, 30, 15)
            .unwrap();
        // Every hour: scan back from 10:30 to 11:00
        let next = next_enqueue(&hourly, now);
        assert_eq!(
            next,
            chrono::NaiveDate::from_ymd_opt(2026, 11, 6)
                .unwrap()
                .and_hms_opt(11, 0, 0)
                .unwrap()
        );
        // The current minute itself matches → counting from the next minute still points at the next match (10:31→11:00)
        let now2 = chrono::NaiveDate::from_ymd_opt(2026, 11, 6)
            .unwrap()
            .and_hms_opt(10, 0, 20)
            .unwrap();
        let next2 = next_enqueue(&hourly, now2);
        assert_eq!(
            next2,
            chrono::NaiveDate::from_ymd_opt(2026, 11, 6)
                .unwrap()
                .and_hms_opt(11, 0, 0)
                .unwrap()
        );
        // The per-minute wildcard: the next minute boundary (now=10:30:15 →
        // 10:31:00, 45s away rather than 60s — after the floor fix the answer
        let every = rushwind_transport_cron::CronSpec::parse("* * * * *").unwrap();
        let next3 = next_enqueue(&every, now);
        assert_eq!(
            next3,
            chrono::NaiveDate::from_ymd_opt(2026, 11, 6)
                .unwrap()
                .and_hms_opt(10, 31, 0)
                .unwrap()
        );
        assert_eq!(next3.second(), 0);
    }
}
