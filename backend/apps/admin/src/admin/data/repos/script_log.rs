//! ScriptLogRepo — script-log counting, paged listing, and the purge.

//! ScriptRepo / ScriptLogRepo — script repos:
//! enabled-script loading and the log purge (before-timestamp or all).

use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, Set,
};

use crate::admin::data::sys_script_logs;
use crate::admin::state::{db_err, StatusError};

/// Empty strings read as NULL (the reference's `nonEmptyStr`).
fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// One execution-ledger row (the reference's `ScriptLogRecord`); empty
/// strings read as NULL, `error=None` marks the run as successful.
#[derive(Debug, Clone, Default)]
pub struct ScriptLogRecord<'a> {
    pub script_name: &'a str,
    pub language: &'a str,
    pub trigger_type: &'a str,
    pub hook_point: &'a str,
    pub version: Option<u32>,
    pub duration_ms: i64,
    pub error: Option<&'a str>,
}

pub struct ScriptLogRepo<'a> {
    pub db: &'a DatabaseConnection,
}

impl<'a> ScriptLogRepo<'a> {
    pub fn new(db: &'a DatabaseConnection) -> Self {
        Self { db }
    }

    /// Lands one execution ledger row and answers the new row id (0 when the
    /// insert fails — failures log only, they never reach the caller's path).
    /// Callers usually ignore the id; the render hook hands it back for
    /// troubleshooting jumps.
    pub async fn record(&self, rec: ScriptLogRecord<'_>) -> i64 {
        let active = sys_script_logs::ActiveModel {
            script_name: Set(non_empty(rec.script_name)),
            language: Set(non_empty(rec.language)),
            trigger_type: Set(non_empty(rec.trigger_type)),
            hook_point: Set(non_empty(rec.hook_point)),
            version: Set(rec.version),
            success: Set(Some(rec.error.is_none())),
            duration_ms: Set(Some(rec.duration_ms)),
            error: Set(rec.error.map(str::to_string)),
            created_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        match active.insert(self.db).await {
            Ok(row) => row.id,
            Err(e) => {
                tracing::error!("record script log failed: {e}");
                0
            }
        }
    }

    pub async fn count(&self) -> u64 {
        sys_script_logs::Entity::find()
            .count(self.db)
            .await
            .unwrap_or(0)
    }

    /// Paged listing, newest first: returns (rows, total).
    pub async fn paged_list(
        &self,
        req: &crate::proto::pagination::PagingRequest,
    ) -> Result<(Vec<sys_script_logs::Model>, u64), StatusError> {
        crate::admin::paging::fetch_paged(
            self.db,
            sys_script_logs::Entity::find().order_by_desc(sys_script_logs::Column::CreatedAt),
            req,
        )
        .await
    }

    /// Purge: before-timestamp or everything.
    pub async fn purge(
        &self,
        before: Option<sea_orm::prelude::DateTimeWithTimeZone>,
    ) -> Result<u64, StatusError> {
        let mut query = sys_script_logs::Entity::delete_many();
        if let Some(cutoff) = before {
            query = query.filter(sys_script_logs::Column::CreatedAt.lt(cutoff));
        }
        let result = query.exec(self.db).await.map_err(db_err)?;
        Ok(result.rows_affected)
    }
}
