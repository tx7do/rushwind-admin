//! DashboardService — overview counts with day-over-day helpers, login trend
//! (total/success/failed/operation), action/status distributions and top-N
//! rankings, all aggregated from the audit tables.

use std::sync::Arc;

use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect};

use crate::admin::data::{
    sys_login_audit_logs, sys_operation_audit_logs, sys_roles, sys_tasks, sys_tenants, sys_users,
};
use crate::admin::state::{db_err, operator_of, AppState, StatusError};
use crate::proto::admin::service::v1::{
    ActionDistributionResponse, DashboardOverviewResponse, DistributionItem, DistributionRequest,
    GetLoginTrendRequest, GetTopRankingsRequest, LoginTrendResponse, RankingItem,
    StatusDistributionResponse, TopRankingsResponse, TrendPoint,
};
use pbjson_types::Empty;

pub struct DashboardService {
    pub state: Arc<AppState>,
}

/// The instant of today's UTC midnight (minus offset days): the audit
/// face's day-boundary filters use instant math uniformly — binding a naive
fn utc_midnight(offset_days: i64) -> sea_orm::prelude::DateTimeWithTimeZone {
    use chrono::Timelike as _;
    let now = crate::admin::data::now();
    now - chrono::Duration::days(offset_days)
        - chrono::Duration::seconds(i64::from(now.time().num_seconds_from_midnight()))
}

/// Tenant scoping helper: tenant viewers get an extra equality predicate
/// (the reference's storage-level policy injects the same), platform
/// viewers aggregate across the whole table.
fn scope<S: sea_orm::QueryFilter>(query: S, tid: i64, col: sea_orm::sea_query::SimpleExpr) -> S {
    if tid > 0 {
        query.filter(col)
    } else {
        query
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::DashboardServiceHandlers for DashboardService {
    async fn get_overview(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<DashboardOverviewResponse, StatusError> {
        let tid = operator_of(&ctx).map(|p| p.tenant_id).unwrap_or_default();

        let today_start = utc_midnight(0);
        let yesterday_start = utc_midnight(1);
        let seven_days_ago = utc_midnight(6);

        let user_count = scope(
            sys_users::Entity::find(),
            tid,
            sys_users::Column::TenantId.eq(tid),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let role_count = scope(
            sys_roles::Entity::find(),
            tid,
            sys_roles::Column::TenantId.eq(tid),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let today_login_count = scope(
            sys_login_audit_logs::Entity::find(),
            tid,
            sys_login_audit_logs::Column::TenantId.eq(tid),
        )
        .filter(
            sea_orm::sea_query::Condition::all()
                .add(sys_login_audit_logs::Column::ActionType.eq("LOGIN"))
                .add(sys_login_audit_logs::Column::CreatedAt.gte(today_start)),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let today_operation_count = scope(
            sys_operation_audit_logs::Entity::find(),
            tid,
            sys_operation_audit_logs::Column::TenantId.eq(tid),
        )
        .filter(sys_operation_audit_logs::Column::CreatedAt.gte(today_start))
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let yesterday_login_count = scope(
            sys_login_audit_logs::Entity::find(),
            tid,
            sys_login_audit_logs::Column::TenantId.eq(tid),
        )
        .filter(
            sea_orm::sea_query::Condition::all()
                .add(sys_login_audit_logs::Column::ActionType.eq("LOGIN"))
                .add(sys_login_audit_logs::Column::CreatedAt.gte(yesterday_start))
                .add(sys_login_audit_logs::Column::CreatedAt.lt(today_start)),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let today_login_failed_count = scope(
            sys_login_audit_logs::Entity::find(),
            tid,
            sys_login_audit_logs::Column::TenantId.eq(tid),
        )
        .filter(
            sea_orm::sea_query::Condition::all()
                .add(sys_login_audit_logs::Column::ActionType.eq("LOGIN"))
                .add(sys_login_audit_logs::Column::Status.eq("FAILED"))
                .add(sys_login_audit_logs::Column::CreatedAt.gte(today_start)),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let yesterday_operation_count = scope(
            sys_operation_audit_logs::Entity::find(),
            tid,
            sys_operation_audit_logs::Column::TenantId.eq(tid),
        )
        .filter(
            sea_orm::sea_query::Condition::all()
                .add(sys_operation_audit_logs::Column::CreatedAt.gte(yesterday_start))
                .add(sys_operation_audit_logs::Column::CreatedAt.lt(today_start)),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let today_operation_failed_count = scope(
            sys_operation_audit_logs::Entity::find(),
            tid,
            sys_operation_audit_logs::Column::TenantId.eq(tid),
        )
        .filter(
            sea_orm::sea_query::Condition::all()
                .add(sys_operation_audit_logs::Column::Success.eq(false))
                .add(sys_operation_audit_logs::Column::CreatedAt.gte(today_start)),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let recent_new_user_count = scope(
            sys_users::Entity::find(),
            tid,
            sys_users::Column::TenantId.eq(tid),
        )
        .filter(sys_users::Column::CreatedAt.gte(seven_days_ago))
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let total_task_count = scope(
            sys_tasks::Entity::find(),
            tid,
            sys_tasks::Column::TenantId.eq(tid),
        )
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        let enabled_task_count = scope(
            sys_tasks::Entity::find(),
            tid,
            sys_tasks::Column::TenantId.eq(tid),
        )
        .filter(sys_tasks::Column::Enable.eq(true))
        .count(&self.state.db)
        .await
        .map_err(db_err)? as u32;
        // The tenant total is a platform-view exclusive: tenant viewers and
        // context-less callers (tests / system context) report 0.
        let tenant_count = if tid == 0 {
            sys_tenants::Entity::find()
                .count(&self.state.db)
                .await
                .map_err(db_err)? as u32
        } else {
            0
        };

        Ok(DashboardOverviewResponse {
            user_count,
            role_count,
            today_login_count,
            today_operation_count,
            yesterday_login_count,
            today_login_failed_count,
            yesterday_operation_count,
            today_operation_failed_count,
            tenant_count,
            recent_new_user_count,
            enabled_task_count,
            total_task_count,
        })
    }

    async fn get_login_trend(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetLoginTrendRequest,
    ) -> Result<LoginTrendResponse, StatusError> {
        let tid = operator_of(&ctx).map(|p| p.tenant_id).unwrap_or_default();
        let days = req.days.unwrap_or(7).clamp(1, 90) as i64;
        let start = utc_midnight(days - 1);

        let mut login_q = sys_login_audit_logs::Entity::find()
            .filter(
                sea_orm::sea_query::Condition::all()
                    .add(sys_login_audit_logs::Column::ActionType.eq("LOGIN"))
                    .add(sys_login_audit_logs::Column::CreatedAt.gte(start)),
            )
            .select_only()
            .columns([
                sys_login_audit_logs::Column::CreatedAt,
                sys_login_audit_logs::Column::Status,
            ]);
        let mut op_q = sys_operation_audit_logs::Entity::find()
            .filter(sys_operation_audit_logs::Column::CreatedAt.gte(start))
            .select_only()
            .columns([sys_operation_audit_logs::Column::CreatedAt]);
        if tid > 0 {
            login_q = login_q.filter(sys_login_audit_logs::Column::TenantId.eq(tid));
            op_q = op_q.filter(sys_operation_audit_logs::Column::TenantId.eq(tid));
        }
        #[derive(sea_orm::FromQueryResult)]
        struct LoginRow {
            created_at: Option<sea_orm::prelude::DateTimeWithTimeZone>,
            status: Option<String>,
        }
        #[derive(sea_orm::FromQueryResult)]
        struct OpRow {
            created_at: Option<sea_orm::prelude::DateTimeWithTimeZone>,
        }
        let login_rows = login_q
            .into_model::<LoginRow>()
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        let op_rows = op_q
            .into_model::<OpRow>()
            .all(&self.state.db)
            .await
            .map_err(db_err)?;

        // Seed one bucket per day so dateless days still appear, ascending.
        #[derive(Default)]
        struct Bucket {
            count: u32,
            success: u32,
            failed: u32,
            operation: u32,
        }
        let mut buckets: std::collections::BTreeMap<String, Bucket> =
            std::collections::BTreeMap::new();
        let today = crate::admin::data::now().date_naive();
        for offset in (0..days).rev() {
            buckets
                .entry((today - chrono::Duration::days(offset)).to_string())
                .or_default();
        }
        for row in login_rows {
            let Some(created) = row.created_at else {
                continue;
            };
            if let Some(b) = buckets.get_mut(&created.date_naive().to_string()) {
                b.count += 1;
                match row.status.as_deref() {
                    Some("SUCCESS") => b.success += 1,
                    Some("FAILED") => b.failed += 1,
                    _ => {}
                }
            }
        }
        for row in op_rows {
            let Some(created) = row.created_at else {
                continue;
            };
            if let Some(b) = buckets.get_mut(&created.date_naive().to_string()) {
                b.operation += 1;
            }
        }

        Ok(LoginTrendResponse {
            points: buckets
                .into_iter()
                .map(|(date, b)| TrendPoint {
                    date,
                    count: b.count,
                    success_count: b.success,
                    failed_count: b.failed,
                    operation_count: b.operation,
                })
                .collect(),
        })
    }

    async fn get_operation_action_distribution(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DistributionRequest,
    ) -> Result<ActionDistributionResponse, StatusError> {
        let tid = operator_of(&ctx).map(|p| p.tenant_id).unwrap_or_default();
        let mut q = sys_operation_audit_logs::Entity::find()
            .select_only()
            .columns([sys_operation_audit_logs::Column::Action]);
        if let Some(days) = req.days.filter(|d| *d > 0) {
            q = q.filter(
                sys_operation_audit_logs::Column::CreatedAt.gte(utc_midnight(i64::from(days) - 1)),
            );
        }
        if tid > 0 {
            q = q.filter(sys_operation_audit_logs::Column::TenantId.eq(tid));
        }
        #[derive(sea_orm::FromQueryResult)]
        struct Row {
            action: Option<String>,
        }
        let rows = q
            .into_model::<Row>()
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        let mut counts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
        for row in rows {
            *counts.entry(row.action.unwrap_or_default()).or_insert(0) += 1;
        }
        Ok(ActionDistributionResponse {
            items: counts
                .into_iter()
                .map(|(label, count)| DistributionItem { label, count })
                .collect(),
        })
    }

    async fn get_login_status_distribution(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DistributionRequest,
    ) -> Result<StatusDistributionResponse, StatusError> {
        let tid = operator_of(&ctx).map(|p| p.tenant_id).unwrap_or_default();
        let mut q = sys_login_audit_logs::Entity::find()
            .select_only()
            .columns([sys_login_audit_logs::Column::Status]);
        if let Some(days) = req.days.filter(|d| *d > 0) {
            q = q.filter(
                sys_login_audit_logs::Column::CreatedAt.gte(utc_midnight(i64::from(days) - 1)),
            );
        }
        if tid > 0 {
            q = q.filter(sys_login_audit_logs::Column::TenantId.eq(tid));
        }
        #[derive(sea_orm::FromQueryResult)]
        struct Row {
            status: Option<String>,
        }
        let rows = q
            .into_model::<Row>()
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        let mut counts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
        for row in rows {
            *counts.entry(row.status.unwrap_or_default()).or_insert(0) += 1;
        }
        Ok(StatusDistributionResponse {
            items: counts
                .into_iter()
                .map(|(label, count)| DistributionItem { label, count })
                .collect(),
        })
    }

    async fn get_top_rankings(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetTopRankingsRequest,
    ) -> Result<TopRankingsResponse, StatusError> {
        let tid = operator_of(&ctx).map(|p| p.tenant_id).unwrap_or_default();
        let days = req.days.unwrap_or(7).clamp(1, 90) as i64;
        let limit = req.limit.unwrap_or(5).clamp(1, 20) as usize;
        let start = utc_midnight(days - 1);

        #[derive(sea_orm::FromQueryResult)]
        struct OpRow {
            username: Option<String>,
            success: Option<bool>,
        }
        let mut op_q = sys_operation_audit_logs::Entity::find()
            .filter(sys_operation_audit_logs::Column::CreatedAt.gte(start))
            .select_only()
            .columns([
                sys_operation_audit_logs::Column::Username,
                sys_operation_audit_logs::Column::Success,
            ]);
        #[derive(sea_orm::FromQueryResult)]
        struct IpRow {
            ip_address: Option<String>,
        }
        let mut ip_q = sys_login_audit_logs::Entity::find()
            .filter(
                sea_orm::sea_query::Condition::all()
                    .add(sys_login_audit_logs::Column::ActionType.eq("LOGIN"))
                    .add(sys_login_audit_logs::Column::Status.eq("FAILED"))
                    .add(sys_login_audit_logs::Column::CreatedAt.gte(start)),
            )
            .select_only()
            .columns([sys_login_audit_logs::Column::IpAddress]);
        if tid > 0 {
            op_q = op_q.filter(sys_operation_audit_logs::Column::TenantId.eq(tid));
            ip_q = ip_q.filter(sys_login_audit_logs::Column::TenantId.eq(tid));
        }
        let op_rows = op_q
            .into_model::<OpRow>()
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        let ip_rows = ip_q
            .into_model::<IpRow>()
            .all(&self.state.db)
            .await
            .map_err(db_err)?;

        // Aggregate in memory (both dialects, mirrors the reference), then
        // sort by count desc / label asc and truncate to the limit.
        #[derive(Default)]
        struct UserAgg {
            count: u32,
            failed: u32,
        }
        let mut users: std::collections::BTreeMap<String, UserAgg> =
            std::collections::BTreeMap::new();
        for row in op_rows {
            let Some(name) = row.username.filter(|n| !n.is_empty()) else {
                continue;
            };
            let agg = users.entry(name).or_default();
            agg.count += 1;
            if row.success == Some(false) {
                agg.failed += 1;
            }
        }
        let mut active_users: Vec<RankingItem> = users
            .into_iter()
            .map(|(label, agg)| RankingItem {
                label,
                count: agg.count,
                failed_count: agg.failed,
            })
            .collect();
        active_users.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label)));
        active_users.truncate(limit);

        let mut ips: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
        for row in ip_rows {
            if let Some(ip) = row.ip_address.filter(|ip| !ip.is_empty()) {
                *ips.entry(ip).or_insert(0) += 1;
            }
        }
        let mut failed_login_ips: Vec<RankingItem> = ips
            .into_iter()
            .map(|(label, count)| RankingItem {
                label,
                count,
                failed_count: 0,
            })
            .collect();
        failed_login_ips.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label)));
        failed_login_ips.truncate(limit);

        Ok(TopRankingsResponse {
            active_users,
            failed_login_ips,
        })
    }

    async fn get_ai_insights(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        _req: crate::proto::admin::service::v1::AiInsightsRequest,
    ) -> Result<crate::proto::admin::service::v1::AiInsightsResponse, StatusError> {
        // The LLM-backed dashboard insights ride the AI domain increment;
        // the panel reads empty until then.
        Ok(crate::proto::admin::service::v1::AiInsightsResponse {
            alerts: Vec::new(),
            summary: String::new(),
        })
    }
}
