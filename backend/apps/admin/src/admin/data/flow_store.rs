//! The `rushwind-flow` store SPI over the `workflow_*` tables.
//!
//! One adapter for the engine's five stores, mapping its runtime shapes onto
//! the entity columns: definitions ↔ `workflow_definitions.node_config`
//! (parsed on read), instances ↔ `workflow_instances.form_data`, tokens ↔
//! `workflow_tokens`, tasks ↔ `workflow_tasks`, history ↔ `workflow_logs`
//! (only the five displayable actions; every other transition stays out of
//! the ledger).
//!
//! **Ids.** The engine speaks string ids. The adapter does not take over id
//! generation: the engine's provisional id is dropped on insert, the database
//! assigns the row id, and the real id is written back into the flow struct as
//! a decimal string — the engine only dereferences an entity id after `save`,
//! so the write-back is safe.
//!
//! **Status mapping.** The engine has no `SUSPENDED` (a parent stays `RUNNING`
//! with its token parked on the call activity), so legacy `SUSPENDED` rows read
//! as running; `ABORTED` lands as `REJECTED` (fail-closed — the proto enum has
//! no aborted).
//!
//! **Transactions.** The caller wraps an engine entry point in
//! [`FlowStore::with_tx`]; every write inside shares one transaction. The
//! engine holds no locks, so entry points of one instance are serialised by
//! the caller and the transaction supplies the row-level floor.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use rushwind_flow::{
    Definition, DefinitionStore, FlowError, HistoryEvent, HistoryStore, Instance, InstanceStatus,
    InstanceStore, Outcome, Result as FlowResult, Store, Task, TaskStatus, TaskStore, Token,
    TokenStatus, TokenStore, Vars,
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, QueryFilter, QueryOrder, Set, TransactionTrait,
};

use crate::admin::data::{
    workflow_definitions, workflow_instances, workflow_logs, workflow_tasks, workflow_tokens,
};

/// int64 primary key → engine string id (decimal).
pub fn flow_id_of(id: i64) -> String {
    id.to_string()
}

/// Nullable int64 → engine string id; `None` answers an empty string.
pub fn flow_id_ptr_of(id: Option<i64>) -> String {
    id.map_or_else(String::new, flow_id_of)
}

/// Engine string id → int64 key; empty or non-numeric answers `NotFound`.
pub fn from_flow_id(id: &str) -> FlowResult<i64> {
    if id.is_empty() {
        return Err(FlowError::NotFound("empty id".into()));
    }
    id.parse::<i64>()
        .map_err(|_| FlowError::NotFound(format!("invalid numeric id {id:?}")))
}

/// Lenient conversion for nullable foreign keys: anything unparseable is 0.
pub fn from_flow_id_or_zero(id: &str) -> i64 {
    id.parse::<i64>().unwrap_or(0)
}

/// Nullable foreign key: empty/unparseable answers `None`.
fn nillable_id(id: &str) -> Option<i64> {
    if id.is_empty() {
        return None;
    }
    match from_flow_id_or_zero(id) {
        0 => None,
        v => Some(v),
    }
}

fn store_err(context: &str, e: impl std::fmt::Display) -> FlowError {
    FlowError::Store(format!("{context}: {e}"))
}

fn marshal_vars(vars: &Vars) -> String {
    if vars.is_empty() {
        return String::new();
    }
    serde_json::to_string(vars).unwrap_or_default()
}

fn unmarshal_vars(text: &str) -> Vars {
    if text.is_empty() {
        return Vars::new();
    }
    serde_json::from_str(text).unwrap_or_default()
}

fn marshal_strings(list: &[String]) -> String {
    if list.is_empty() {
        return String::new();
    }
    serde_json::to_string(list).unwrap_or_default()
}

/// A nullable text column setter: empty answers `None`.
fn nillable_string(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_owned())
    }
}

fn now() -> DateTime<Utc> {
    Utc::now()
}

/// What drives a `with_tx` body: the caller's runtime, or our own.
enum Driver {
    /// The caller's runtime handle.
    Handle(tokio::runtime::Handle),
    /// A runtime built for this call.
    Own(tokio::runtime::Runtime),
}

impl Driver {
    fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        match self {
            Self::Handle(h) => h.block_on(fut),
            Self::Own(rt) => rt.block_on(fut),
        }
    }
}

/// The store handle. Holds the pool; every write runs on the transaction the
/// caller opened (or on the pool when none rides).
#[derive(Clone)]
pub struct FlowStore {
    db: Arc<DatabaseConnection>,
}

impl FlowStore {
    /// Wrap a connection pool.
    pub fn new(db: Arc<DatabaseConnection>) -> Self {
        Self { db }
    }

    /// Run `f` inside one transaction: every store write it makes shares it.
    ///
    /// The engine's SPI is synchronous while SeaORM is not, so the body is a
    /// sync closure driven on a dedicated worker thread (the transaction lives
    /// on that thread for the closure's whole life).
    ///
    /// # Errors
    ///
    /// The closure's error, or the transaction's.
    pub fn with_tx<T, F>(&self, f: F) -> FlowResult<T>
    where
        T: Send,
        F: FnOnce(&FlowStoreTx<'_>) -> FlowResult<T> + Send,
    {
        let db = Arc::clone(&self.db);
        // Reuse the caller's runtime when there is one (a service handler runs
        // inside tokio); a bare `#[test]` gets its own. Either way the driving
        // happens on a dedicated thread, because `block_on` may not reenter the
        // runtime the caller is itself being polled on.
        let driver = match tokio::runtime::Handle::try_current() {
            Ok(handle) => Driver::Handle(handle),
            Err(_) => Driver::Own(
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| store_err("build runtime", e))?,
            ),
        };
        let (tx, handle) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let outcome = driver.block_on(async {
                    // `IMMEDIATE`, not the deferred default: the engine reads
                    // before it writes and under WAL a deferred transaction
                    // that upgrades while another writer commits fails with
                    // `database is locked` instead of waiting.
                    let tx = db
                        .begin_with_options(sea_orm::TransactionOptions {
                            sqlite_transaction_mode: Some(
                                sea_orm::SqliteTransactionMode::Immediate,
                            ),
                            ..Default::default()
                        })
                        .await
                        .map_err(|e| store_err("begin tx", e))?;
                    let scoped = FlowStoreTx {
                        db: db.clone(),
                        tx: &tx,
                    };
                    let out = {
                        // SAFETY: `tx` outlives the whole body, and the slot is
                        // restored before it drops.
                        let previous = ACTIVE_TX.with(|c| c.replace(Some(std::ptr::from_ref(&tx))));
                        let out = f(&scoped);
                        ACTIVE_TX.with(|c| c.replace(previous));
                        out
                    };
                    match &out {
                        Ok(_) => tx.commit().await.map_err(|e| store_err("commit", e))?,
                        Err(_) => {
                            let _ = tx.rollback().await;
                        }
                    }
                    out
                });
                let _ = tx.send(outcome);
            });
        });
        handle
            .recv()
            .map_err(|_| FlowError::Store("transaction thread lost".into()))?
    }
}

/// The transactional view of the store: the same adapter, pinned to `tx`.
///
/// It is itself a [`Store`], so an engine built over it runs entirely inside
/// the caller's transaction.
pub struct FlowStoreTx<'a> {
    db: Arc<DatabaseConnection>,
    tx: &'a DatabaseTransaction,
}

impl<'a> FlowStoreTx<'a> {
    /// The transaction the operations run on.
    pub fn tx(&self) -> &'a DatabaseTransaction {
        self.tx
    }

    /// The pool (read-only helpers outside the transaction).
    pub fn db(&self) -> &DatabaseConnection {
        &self.db
    }

    /// The store view: the `ACTIVE_TX` thread-local routes it back onto
    /// `self.tx`, so the engine's history sink writes inside the transaction.
    pub fn store(&self) -> FlowStore {
        FlowStore::new(Arc::clone(&self.db))
    }
}

// ===================== connection routing =====================

type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

thread_local! {
    /// The transaction of the innermost `with_tx` on this thread.
    static ACTIVE_TX: std::cell::RefCell<Option<*const DatabaseTransaction>> =
        const { std::cell::RefCell::new(None) };
}

/// Drive `fut` to completion on a fresh thread with its own runtime.
///
/// Store operations are synchronous, and the `with_tx` body already sits on a
/// runtime of its own, so nesting `block_on` is impossible — each operation
/// gets a thread (and therefore a runtime) of its own.
macro_rules! async_block {
    ($f:expr) => {{
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| store_err("build runtime", e))?
                        .block_on($f)
                })
                .join()
                .map_err(|_| FlowError::Store("store thread panicked".into()))?
        })
    }};
}

/// The connection a store operation runs on: the pool, or a transaction.
///
/// Both arms are borrowed for the duration of one store call only; the
/// transaction pointer comes from the `with_tx` frame on this thread.
#[derive(Clone, Copy)]
enum Conn<'a> {
    /// The pool (no transaction riding).
    Pool(&'a DatabaseConnection),
    /// The caller's transaction.
    Tx(&'a DatabaseTransaction),
}

#[async_trait::async_trait]
impl ConnectionTrait for Conn<'_> {
    fn get_database_backend(&self) -> sea_orm::DbBackend {
        match self {
            Self::Pool(c) => c.get_database_backend(),
            Self::Tx(c) => c.get_database_backend(),
        }
    }

    async fn execute_raw(
        &self,
        stmt: sea_orm::Statement,
    ) -> Result<sea_orm::ExecResult, sea_orm::DbErr> {
        match self {
            Self::Pool(c) => c.execute_raw(stmt).await,
            Self::Tx(c) => c.execute_raw(stmt).await,
        }
    }

    async fn execute_unprepared(&self, sql: &str) -> Result<sea_orm::ExecResult, sea_orm::DbErr> {
        match self {
            Self::Pool(c) => c.execute_unprepared(sql).await,
            Self::Tx(c) => c.execute_unprepared(sql).await,
        }
    }

    async fn query_one_raw(
        &self,
        stmt: sea_orm::Statement,
    ) -> Result<Option<sea_orm::QueryResult>, sea_orm::DbErr> {
        match self {
            Self::Pool(c) => c.query_one_raw(stmt).await,
            Self::Tx(c) => c.query_one_raw(stmt).await,
        }
    }

    async fn query_all_raw(
        &self,
        stmt: sea_orm::Statement,
    ) -> Result<Vec<sea_orm::QueryResult>, sea_orm::DbErr> {
        match self {
            Self::Pool(c) => c.query_all_raw(stmt).await,
            Self::Tx(c) => c.query_all_raw(stmt).await,
        }
    }
}

/// Run `f` against the active transaction, or the pool when none rides.
///
/// Every store entry point goes through here, so a handler can wrap a whole
/// engine call in [`FlowStore::with_tx`] and have the nested writes join it.
fn run_tx<T, F>(db: &DatabaseConnection, f: F) -> FlowResult<T>
where
    T: Send,
    F: for<'c> FnOnce(&'c Conn<'c>) -> BoxFuture<'c, FlowResult<T>> + Send,
{
    let active = ACTIVE_TX.with(|c| *c.borrow());
    match active {
        Some(p) => {
            // SAFETY: the pointer is a `&DatabaseTransaction` owned by the
            // `with_tx` frame still live on this thread (the thread-local is
            // restored before it drops), and it is not aliased mutably.
            let tx = unsafe { &*p };
            let conn = Conn::Tx(tx);
            async_block!(f(&conn))
        }
        None => {
            let conn = Conn::Pool(db);
            async_block!(f(&conn))
        }
    }
}

// ===================== definition parsing =====================

/// Parse a stored `node_config` into a definition, sniffing the format first:
/// `version == 1` is the designer contract, everything else is the windjson
/// (v2 graph or the legacy flat array) the engine's importer takes.
///
/// # Errors
///
/// [`FlowError::InvalidDefinition`] when the text is not a definition.
pub fn parse_definition_text(text: &str) -> FlowResult<Definition> {
    let probe: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| FlowError::InvalidDefinition(format!("node_config is not JSON: {e}")))?;
    let designer = probe.get("version").and_then(serde_json::Value::as_i64) == Some(1);

    let mut def = rushwind_flow::windjson::parse(text.as_bytes())?;
    if designer {
        def.format = "designer-json-v1".to_owned();
    } else {
        patch_position_approver_values(&mut def, text);
    }
    def.source = text.as_bytes().to_vec();
    Ok(def)
}

/// The designer writes a POSITION approver's position id into `approvers[].id`
/// while the importer reads the rule's `code`; fill the empty POSITION rule
/// values back from the source. Covers the v2 graph and the legacy array
/// (whose node ids the importer synthesises as `__legacy_node_N`).
fn patch_position_approver_values(def: &mut Definition, node_config: &str) {
    #[derive(serde::Deserialize)]
    struct SrcApprover {
        #[serde(rename = "type", default)]
        kind: String,
        #[serde(default)]
        id: i64,
    }
    #[derive(serde::Deserialize)]
    struct SrcNode {
        #[serde(default)]
        id: String,
        #[serde(default)]
        approvers: Vec<SrcApprover>,
    }

    let pairs: Vec<(String, Vec<SrcApprover>)> =
        match serde_json::from_str::<serde_json::Value>(node_config) {
            Ok(serde_json::Value::Object(map))
                if map.get("version").and_then(serde_json::Value::as_i64) == Some(2) =>
            {
                serde_json::from_value::<Vec<SrcNode>>(
                    map.get("nodes").cloned().unwrap_or_default(),
                )
                .unwrap_or_default()
                .into_iter()
                .map(|n| (n.id, n.approvers))
                .collect()
            }
            Ok(serde_json::Value::Array(_)) => serde_json::from_str::<Vec<SrcNode>>(node_config)
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(|(i, n)| (format!("__legacy_node_{i}"), n.approvers))
                .collect(),
            _ => Vec::new(),
        };

    for (node_id, approvers) in pairs {
        let Some(node) = def.nodes.get_mut(&node_id) else {
            continue;
        };
        let Some(spec) = node.approver.as_mut() else {
            continue;
        };
        let positions: Vec<String> = approvers
            .iter()
            .filter(|a| a.kind.eq_ignore_ascii_case("POSITION"))
            .map(|a| a.id.to_string())
            .collect();
        if positions.is_empty() {
            continue;
        }
        let mut next = positions.into_iter();
        for rule in &mut spec.rules {
            if rule.kind == rushwind_flow::ApproverKind::Position && rule.value.is_empty() {
                if let Some(v) = next.next() {
                    rule.value = v;
                }
            }
        }
    }
}

fn definition_from_row(row: workflow_definitions::Model) -> FlowResult<Definition> {
    let Some(text) = row.node_config.as_deref() else {
        return Err(FlowError::InvalidDefinition(
            "definition node_config missing".into(),
        ));
    };
    let mut def = parse_definition_text(text)?;
    def.key = row.code.unwrap_or_default();
    def.version = row.version.unwrap_or(0);
    def.tenant_id = flow_id_ptr_of(row.tenant_id);
    def.created_at = row.created_at.map_or_else(now, |t| t.with_timezone(&Utc));
    Ok(def)
}

fn instance_status_to_db(s: InstanceStatus) -> &'static str {
    match s {
        InstanceStatus::Approved => "APPROVED",
        InstanceStatus::Rejected | InstanceStatus::Aborted => "REJECTED",
        InstanceStatus::Withdrawn => "WITHDRAWN",
        InstanceStatus::Running => "PENDING",
    }
}

fn instance_status_from_db(s: &str) -> InstanceStatus {
    match s {
        "APPROVED" => InstanceStatus::Approved,
        "REJECTED" => InstanceStatus::Rejected,
        "WITHDRAWN" => InstanceStatus::Withdrawn,
        _ => InstanceStatus::Running,
    }
}

fn instance_from_row(row: workflow_instances::Model) -> Instance {
    Instance {
        id: flow_id_of(row.id),
        tenant_id: flow_id_ptr_of(row.tenant_id),
        definition_key: row.definition_key.unwrap_or_default(),
        definition_version: row.definition_version.unwrap_or(0),
        business_key: flow_id_ptr_of(row.business_id),
        business_type: row.business_type.unwrap_or_default(),
        starter_id: row
            .created_by
            .filter(|v| *v != 0)
            .map_or_else(String::new, flow_id_of),
        status: row
            .instance_status
            .as_deref()
            .map_or(InstanceStatus::Running, instance_status_from_db),
        variables: row
            .form_data
            .as_deref()
            .map_or_else(Vars::new, unmarshal_vars),
        parent_instance_id: flow_id_ptr_of(row.parent_instance_id),
        parent_token_id: flow_id_ptr_of(row.parent_token_id),
        created_at: row.created_at.map_or_else(now, |t| t.with_timezone(&Utc)),
        ended_at: row.ended_at.map(|t| t.with_timezone(&Utc)),
    }
}

fn token_status_to_db(s: TokenStatus) -> &'static str {
    match s {
        TokenStatus::Waiting => "WAITING",
        TokenStatus::Ended => "ENDED",
        TokenStatus::Running => "RUNNING",
    }
}

fn token_status_from_db(s: &str) -> TokenStatus {
    match s {
        "WAITING" => TokenStatus::Waiting,
        "ENDED" => TokenStatus::Ended,
        _ => TokenStatus::Running,
    }
}

fn token_from_row(row: workflow_tokens::Model) -> Token {
    Token {
        id: flow_id_of(row.id),
        instance_id: flow_id_ptr_of(row.instance_id),
        node_id: row.node_id.unwrap_or_default(),
        status: row
            .token_status
            .as_deref()
            .map_or(TokenStatus::Running, token_status_from_db),
        parent_id: flow_id_ptr_of(row.parent_id),
        child_instance_id: flow_id_ptr_of(row.child_instance_id),
        due_at: row.due_at.map(|t| t.with_timezone(&Utc)),
        locals: row.locals.as_deref().map_or_else(Vars::new, unmarshal_vars),
        created_at: row.created_at.map_or_else(now, |t| t.with_timezone(&Utc)),
    }
}

/// The engine's `FORWARDED` is a reserved value (a forward only swaps the
/// assignee), so it lands as pending.
fn task_status_to_db(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Approved => "APPROVED",
        TaskStatus::Rejected => "REJECTED",
        TaskStatus::Cancelled => "CANCELLED",
        TaskStatus::Pending | TaskStatus::Forwarded => "PENDING",
    }
}

fn task_status_from_db(s: &str) -> TaskStatus {
    match s {
        "APPROVED" => TaskStatus::Approved,
        "REJECTED" => TaskStatus::Rejected,
        "CANCELLED" => TaskStatus::Cancelled,
        _ => TaskStatus::Pending,
    }
}

fn task_from_row(row: workflow_tasks::Model) -> Task {
    Task {
        id: flow_id_of(row.id),
        instance_id: flow_id_ptr_of(row.instance_id),
        tenant_id: flow_id_ptr_of(row.tenant_id),
        node_id: row.node_id.unwrap_or_default(),
        token_id: flow_id_ptr_of(row.token_id),
        name: row.task_name.unwrap_or_default(),
        assignee: flow_id_ptr_of(row.assignee_user_id),
        candidate_groups: row
            .candidate_groups
            .as_ref()
            .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
            .unwrap_or_default(),
        status: row
            .task_status
            .as_deref()
            .map_or(TaskStatus::Pending, task_status_from_db),
        outcome: row.outcome.as_deref().and_then(|s| Outcome::parse(s).ok()),
        comment: row.comment.unwrap_or_default(),
        due_at: row.due_at.map(|t| t.with_timezone(&Utc)),
        created_at: row.created_at.map_or_else(now, |t| t.with_timezone(&Utc)),
        ended_at: row.ended_at.map(|t| t.with_timezone(&Utc)),
    }
}

// ===================== the trait impls =====================
//
// Every operation goes through `run`: the pool itself, or — inside
// [`FlowStore::with_tx`] — the transaction pinned to that thread. The entry
// points are the transaction's when one rides, so a handler can wrap a whole
// engine call in `with_tx` and have the nested store writes join it.

impl DefinitionStore for FlowStore {
    fn save(&self, def: &Definition) -> FlowResult<()> {
        let tid = from_flow_id_or_zero(&def.tenant_id);
        let source = String::from_utf8_lossy(&def.source).into_owned();
        let key = def.key.clone();
        let version = def.version;
        let created = def.created_at.fixed_offset();
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                let existing = workflow_definitions::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_definitions::Column::TenantId.eq(tid))
                            .add(workflow_definitions::Column::Code.eq(&key))
                            .add(workflow_definitions::Column::Version.eq(version)),
                    )
                    .one(conn)
                    .await
                    .map_err(|e| store_err("find definition", e))?;
                match existing {
                    Some(row) => {
                        let mut am: workflow_definitions::ActiveModel = row.into();
                        am.node_config = Set(Some(source));
                        am.updated_at = Set(Some(created));
                        am.update(conn)
                            .await
                            .map_err(|e| store_err("update definition", e))?;
                    }
                    None => {
                        workflow_definitions::Entity::insert(workflow_definitions::ActiveModel {
                            tenant_id: Set(Some(tid)),
                            code: Set(Some(key)),
                            version: Set(Some(version)),
                            node_config: Set(Some(source)),
                            created_at: Set(Some(created)),
                            updated_at: Set(Some(created)),
                            ..Default::default()
                        })
                        .exec(conn)
                        .await
                        .map_err(|e| store_err("insert definition", e))?;
                    }
                }
                Ok(())
            })
        })
    }

    fn get(&self, tenant_id: &str, key: &str, version: i32) -> FlowResult<Definition> {
        let tid = from_flow_id_or_zero(tenant_id);
        let key = key.to_owned();
        let key2 = key.clone();
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                let mut query = workflow_definitions::Entity::find().filter(
                    sea_orm::Condition::all()
                        .add(workflow_definitions::Column::TenantId.eq(tid))
                        .add(workflow_definitions::Column::Code.eq(&key)),
                );
                if version > 0 {
                    query = query.filter(workflow_definitions::Column::Version.eq(version));
                }
                query
                    .order_by_desc(workflow_definitions::Column::Version)
                    .one(conn)
                    .await
                    .map_err(|e| store_err("get definition", e))
            })
        })
        .and_then(|row| {
            row.map_or_else(
                || Err(FlowError::NotFound(format!("definition {key2} v{version}"))),
                definition_from_row,
            )
        })
    }

    fn max_version(&self, tenant_id: &str, key: &str) -> FlowResult<i32> {
        let tid = from_flow_id_or_zero(tenant_id);
        let key = key.to_owned();
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_definitions::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_definitions::Column::TenantId.eq(tid))
                            .add(workflow_definitions::Column::Code.eq(&key)),
                    )
                    .order_by_desc(workflow_definitions::Column::Version)
                    .one(conn)
                    .await
                    .map_err(|e| store_err("max definition version", e))
            })
        })
        .map(|row| row.and_then(|r| r.version).unwrap_or(0))
    }

    fn list(&self, tenant_id: &str, key: &str) -> FlowResult<Vec<Definition>> {
        let tid = from_flow_id_or_zero(tenant_id);
        let key = key.to_owned();
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                let mut query = workflow_definitions::Entity::find()
                    .filter(workflow_definitions::Column::TenantId.eq(tid));
                if !key.is_empty() {
                    query = query.filter(workflow_definitions::Column::Code.eq(&key));
                }
                query
                    .order_by_asc(workflow_definitions::Column::Code)
                    .order_by_asc(workflow_definitions::Column::Version)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list definitions", e))
            })
        })
        .and_then(|rows| rows.into_iter().map(definition_from_row).collect())
    }
}

impl InstanceStore for FlowStore {
    fn save(&self, inst: &Instance) -> FlowResult<()> {
        let tid = from_flow_id_or_zero(&inst.tenant_id);
        let key = inst.definition_key.clone();
        let version = inst.definition_version;
        let created = inst.created_at.fixed_offset();
        let status = instance_status_to_db(inst.status).to_owned();
        let form = nillable_string(&marshal_vars(&inst.variables));
        let btype = nillable_string(&inst.business_type);
        let bkey = nillable_id(&inst.business_key);
        let parent_inst = nillable_id(&inst.parent_instance_id);
        let parent_tok = nillable_id(&inst.parent_token_id);
        let ended = inst.ended_at.map(|t| t.fixed_offset());
        let starter = nillable_id(&inst.starter_id);
        let inserted = run_tx(&self.db, |conn| {
            Box::pin(async move {
                let def = workflow_definitions::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_definitions::Column::TenantId.eq(tid))
                            .add(workflow_definitions::Column::Code.eq(&key))
                            .add(workflow_definitions::Column::Version.eq(version)),
                    )
                    .one(conn)
                    .await
                    .map_err(|e| store_err("find definition for instance", e))?
                    .ok_or_else(|| {
                        FlowError::Store(format!("definition {key} v{version} not found"))
                    })?;

                let inserted =
                    workflow_instances::Entity::insert(workflow_instances::ActiveModel {
                        tenant_id: Set(Some(tid)),
                        definition_id: Set(Some(def.id)),
                        definition_key: Set(nillable_string(&key)),
                        definition_version: Set(Some(version)),
                        instance_status: Set(Some(status)),
                        form_data: Set(form),
                        business_type: Set(btype),
                        business_id: Set(bkey),
                        parent_instance_id: Set(parent_inst),
                        parent_token_id: Set(parent_tok),
                        ended_at: Set(ended),
                        created_by: Set(starter),
                        created_at: Set(Some(created)),
                        updated_at: Set(Some(created)),
                        ..Default::default()
                    })
                    .exec_with_returning(conn)
                    .await
                    .map_err(|e| store_err("insert instance", e))?;
                Ok(inserted.id)
            })
        })?;
        write_back_instance_id(inst, inserted);
        Ok(())
    }

    fn get(&self, id: &str) -> FlowResult<Instance> {
        let uid = from_flow_id(id)?;
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_instances::Entity::find_by_id(uid)
                    .one(conn)
                    .await
                    .map_err(|e| store_err("get instance", e))
            })
        })
        .and_then(|row| {
            row.map(instance_from_row)
                .ok_or_else(|| FlowError::NotFound(format!("instance {id}")))
        })
    }

    fn update(&self, inst: &Instance) -> FlowResult<()> {
        let uid = from_flow_id(&inst.id).map_err(|e| store_err("instance update", e))?;
        let ended = inst.ended_at.map(|t| t.fixed_offset());
        let form = marshal_vars(&inst.variables);
        let status = instance_status_to_db(inst.status);
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_instances::Entity::update_many()
                    .col_expr(
                        workflow_instances::Column::InstanceStatus,
                        sea_orm::sea_query::Expr::value(status),
                    )
                    .col_expr(
                        workflow_instances::Column::FormData,
                        sea_orm::sea_query::Expr::value(nillable_string(&form)),
                    )
                    .col_expr(
                        workflow_instances::Column::EndedAt,
                        sea_orm::sea_query::Expr::value(ended),
                    )
                    .col_expr(
                        workflow_instances::Column::UpdatedAt,
                        sea_orm::sea_query::Expr::value(Some(now().fixed_offset())),
                    )
                    .filter(workflow_instances::Column::Id.eq(uid))
                    .exec(conn)
                    .await
                    .map_err(|e| store_err("update instance", e))?;
                Ok(())
            })
        })
    }

    fn list_by_status(&self, status: InstanceStatus) -> FlowResult<Vec<Instance>> {
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                let mut query = workflow_instances::Entity::find();
                if status == InstanceStatus::Running {
                    // Legacy rows still carry SUSPENDED; the engine reads it as running.
                    query = query.filter(
                        workflow_instances::Column::InstanceStatus.is_in(["PENDING", "SUSPENDED"]),
                    );
                } else {
                    query = query.filter(
                        workflow_instances::Column::InstanceStatus
                            .eq(instance_status_to_db(status)),
                    );
                }
                query
                    .order_by_asc(workflow_instances::Column::CreatedAt)
                    .order_by_asc(workflow_instances::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list instances by status", e))
            })
        })
        .map(|rows| rows.into_iter().map(instance_from_row).collect())
    }

    fn list(&self, tenant_id: &str) -> FlowResult<Vec<Instance>> {
        let tid = from_flow_id_or_zero(tenant_id);
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_instances::Entity::find()
                    .filter(workflow_instances::Column::TenantId.eq(tid))
                    .order_by_asc(workflow_instances::Column::CreatedAt)
                    .order_by_asc(workflow_instances::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list instances", e))
            })
        })
        .map(|rows| rows.into_iter().map(instance_from_row).collect())
    }
}

impl TokenStore for FlowStore {
    fn save(&self, token: &Token) -> FlowResult<()> {
        let created = token.created_at.fixed_offset();
        let instance_id = nillable_id(&token.instance_id);
        let node_id = nillable_string(&token.node_id);
        let status = token_status_to_db(token.status).to_owned();
        let parent_id = nillable_id(&token.parent_id);
        let child_id = nillable_id(&token.child_instance_id);
        let due = token.due_at.map(|t| t.fixed_offset());
        let locals = nillable_string(&marshal_vars(&token.locals));
        let inserted = run_tx(&self.db, |conn| {
            Box::pin(async move {
                let inserted = workflow_tokens::Entity::insert(workflow_tokens::ActiveModel {
                    instance_id: Set(instance_id),
                    node_id: Set(node_id),
                    token_status: Set(Some(status)),
                    parent_id: Set(parent_id),
                    child_instance_id: Set(child_id),
                    due_at: Set(due),
                    locals: Set(locals),
                    created_at: Set(Some(created)),
                    updated_at: Set(Some(created)),
                    ..Default::default()
                })
                .exec_with_returning(conn)
                .await
                .map_err(|e| store_err("insert token", e))?;
                Ok(inserted.id)
            })
        })?;
        write_back_token_id(token, inserted);
        Ok(())
    }

    fn update(&self, token: &Token) -> FlowResult<()> {
        let uid = from_flow_id(&token.id).map_err(|e| store_err("token update", e))?;
        let locals = marshal_vars(&token.locals);
        let node = nillable_string(&token.node_id);
        let status = token_status_to_db(token.status);
        let parent = nillable_id(&token.parent_id);
        let child = nillable_id(&token.child_instance_id);
        let due = token.due_at.map(|t| t.fixed_offset());
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tokens::Entity::update_many()
                    .col_expr(
                        workflow_tokens::Column::NodeId,
                        sea_orm::sea_query::Expr::value(node),
                    )
                    .col_expr(
                        workflow_tokens::Column::TokenStatus,
                        sea_orm::sea_query::Expr::value(status),
                    )
                    .col_expr(
                        workflow_tokens::Column::ParentId,
                        sea_orm::sea_query::Expr::value(parent),
                    )
                    .col_expr(
                        workflow_tokens::Column::ChildInstanceId,
                        sea_orm::sea_query::Expr::value(child),
                    )
                    .col_expr(
                        workflow_tokens::Column::DueAt,
                        sea_orm::sea_query::Expr::value(due),
                    )
                    .col_expr(
                        workflow_tokens::Column::Locals,
                        sea_orm::sea_query::Expr::value(nillable_string(&locals)),
                    )
                    .col_expr(
                        workflow_tokens::Column::UpdatedAt,
                        sea_orm::sea_query::Expr::value(Some(now().fixed_offset())),
                    )
                    .filter(workflow_tokens::Column::Id.eq(uid))
                    .exec(conn)
                    .await
                    .map_err(|e| store_err("update token", e))?;
                Ok(())
            })
        })
    }

    fn delete(&self, id: &str) -> FlowResult<()> {
        let uid = from_flow_id(id)?;
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tokens::Entity::delete_by_id(uid)
                    .exec(conn)
                    .await
                    .map_err(|e| store_err("delete token", e))?;
                Ok(())
            })
        })
    }

    fn get(&self, id: &str) -> FlowResult<Token> {
        let uid = from_flow_id(id)?;
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tokens::Entity::find_by_id(uid)
                    .one(conn)
                    .await
                    .map_err(|e| store_err("get token", e))
            })
        })
        .and_then(|row| {
            row.map(token_from_row)
                .ok_or_else(|| FlowError::NotFound(format!("token {id}")))
        })
    }

    fn list_by_instance(&self, instance_id: &str) -> FlowResult<Vec<Token>> {
        let iid = from_flow_id_or_zero(instance_id);
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tokens::Entity::find()
                    .filter(workflow_tokens::Column::InstanceId.eq(iid))
                    .order_by_asc(workflow_tokens::Column::CreatedAt)
                    .order_by_asc(workflow_tokens::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list tokens", e))
            })
        })
        .map(|rows| rows.into_iter().map(token_from_row).collect())
    }

    fn list_due_timers(&self, now_at: DateTime<Utc>) -> FlowResult<Vec<Token>> {
        let cutoff = now_at.fixed_offset();
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tokens::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_tokens::Column::TokenStatus.eq("WAITING"))
                            .add(workflow_tokens::Column::DueAt.is_not_null())
                            .add(workflow_tokens::Column::DueAt.lte(cutoff)),
                    )
                    .order_by_asc(workflow_tokens::Column::CreatedAt)
                    .order_by_asc(workflow_tokens::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list due timers", e))
            })
        })
        .map(|rows| rows.into_iter().map(token_from_row).collect())
    }
}

impl TaskStore for FlowStore {
    fn save(&self, task: &Task) -> FlowResult<()> {
        let created = task.created_at.fixed_offset();
        let groups =
            serde_json::from_str::<serde_json::Value>(&marshal_strings(&task.candidate_groups))
                .ok();
        let instance_id = nillable_id(&task.instance_id);
        let tenant_id = nillable_id(&task.tenant_id);
        let node_id = nillable_string(&task.node_id);
        let token_id = nillable_id(&task.token_id);
        let name = nillable_string(&task.name);
        let assignee = nillable_id(&task.assignee);
        let status = task_status_to_db(task.status).to_owned();
        let due = task.due_at.map(|t| t.fixed_offset());
        let inserted = run_tx(&self.db, |conn| {
            Box::pin(async move {
                let inserted = workflow_tasks::Entity::insert(workflow_tasks::ActiveModel {
                    instance_id: Set(instance_id),
                    tenant_id: Set(tenant_id),
                    node_id: Set(node_id),
                    token_id: Set(token_id),
                    task_name: Set(name),
                    assignee_user_id: Set(assignee),
                    candidate_groups: Set(groups),
                    task_status: Set(Some(status)),
                    due_at: Set(due),
                    created_at: Set(Some(created)),
                    updated_at: Set(Some(created)),
                    ..Default::default()
                })
                .exec_with_returning(conn)
                .await
                .map_err(|e| store_err("insert task", e))?;
                Ok(inserted.id)
            })
        })?;
        write_back_task_id(task, inserted);
        Ok(())
    }

    fn update(&self, task: &Task) -> FlowResult<()> {
        let uid = from_flow_id(&task.id).map_err(|e| store_err("task update", e))?;
        let status = task_status_to_db(task.status);
        let assignee = nillable_id(&task.assignee);
        let outcome = task.outcome.map(|o| o.as_str().to_owned());
        let comment = nillable_string(&task.comment);
        let groups =
            serde_json::from_str::<serde_json::Value>(&marshal_strings(&task.candidate_groups))
                .ok();
        let due = task.due_at.map(|t| t.fixed_offset());
        let ended = task.ended_at.map(|t| t.fixed_offset());
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tasks::Entity::update_many()
                    .col_expr(
                        workflow_tasks::Column::TaskStatus,
                        sea_orm::sea_query::Expr::value(status),
                    )
                    .col_expr(
                        workflow_tasks::Column::AssigneeUserId,
                        sea_orm::sea_query::Expr::value(assignee),
                    )
                    .col_expr(
                        workflow_tasks::Column::Outcome,
                        sea_orm::sea_query::Expr::value(outcome),
                    )
                    .col_expr(
                        workflow_tasks::Column::Comment,
                        sea_orm::sea_query::Expr::value(comment),
                    )
                    .col_expr(
                        workflow_tasks::Column::CandidateGroups,
                        sea_orm::sea_query::Expr::value(groups),
                    )
                    .col_expr(
                        workflow_tasks::Column::DueAt,
                        sea_orm::sea_query::Expr::value(due),
                    )
                    .col_expr(
                        workflow_tasks::Column::EndedAt,
                        sea_orm::sea_query::Expr::value(ended),
                    )
                    .col_expr(
                        workflow_tasks::Column::UpdatedAt,
                        sea_orm::sea_query::Expr::value(Some(now().fixed_offset())),
                    )
                    .filter(workflow_tasks::Column::Id.eq(uid))
                    .exec(conn)
                    .await
                    .map_err(|e| store_err("update task", e))?;
                Ok(())
            })
        })
    }

    fn get(&self, id: &str) -> FlowResult<Task> {
        let uid = from_flow_id(id)?;
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tasks::Entity::find_by_id(uid)
                    .one(conn)
                    .await
                    .map_err(|e| store_err("get task", e))
            })
        })
        .and_then(|row| {
            row.map(task_from_row)
                .ok_or_else(|| FlowError::NotFound(format!("task {id}")))
        })
    }

    fn list_by_instance(&self, instance_id: &str) -> FlowResult<Vec<Task>> {
        let iid = from_flow_id_or_zero(instance_id);
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tasks::Entity::find()
                    .filter(workflow_tasks::Column::InstanceId.eq(iid))
                    .order_by_asc(workflow_tasks::Column::CreatedAt)
                    .order_by_asc(workflow_tasks::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list tasks", e))
            })
        })
        .map(|rows| rows.into_iter().map(task_from_row).collect())
    }

    fn list_by_token(&self, token_id: &str) -> FlowResult<Vec<Task>> {
        let tid = from_flow_id_or_zero(token_id);
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tasks::Entity::find()
                    .filter(workflow_tasks::Column::TokenId.eq(tid))
                    .order_by_asc(workflow_tasks::Column::CreatedAt)
                    .order_by_asc(workflow_tasks::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list tasks by token", e))
            })
        })
        .map(|rows| rows.into_iter().map(task_from_row).collect())
    }

    fn list_pending_by_assignee(&self, tenant_id: &str, assignee: &str) -> FlowResult<Vec<Task>> {
        let tid = from_flow_id_or_zero(tenant_id);
        let aid = from_flow_id_or_zero(assignee);
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tasks::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_tasks::Column::TaskStatus.eq("PENDING"))
                            .add(workflow_tasks::Column::TenantId.eq(tid))
                            .add(workflow_tasks::Column::AssigneeUserId.eq(aid)),
                    )
                    .order_by_asc(workflow_tasks::Column::CreatedAt)
                    .order_by_asc(workflow_tasks::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list pending tasks", e))
            })
        })
        .map(|rows| rows.into_iter().map(task_from_row).collect())
    }

    fn list_unclaimed_by_groups(
        &self,
        tenant_id: &str,
        groups: &[String],
    ) -> FlowResult<Vec<Task>> {
        let tid = from_flow_id_or_zero(tenant_id);
        let rows = run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tasks::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_tasks::Column::TaskStatus.eq("PENDING"))
                            .add(workflow_tasks::Column::TenantId.eq(tid))
                            .add(workflow_tasks::Column::AssigneeUserId.is_null()),
                    )
                    .order_by_asc(workflow_tasks::Column::CreatedAt)
                    .order_by_asc(workflow_tasks::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list unclaimed tasks", e))
            })
        })?;
        Ok(rows
            .into_iter()
            .filter(|r| {
                r.candidate_groups
                    .as_ref()
                    .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
                    .is_some_and(|own| own.iter().any(|g| groups.contains(g)))
            })
            .map(task_from_row)
            .collect())
    }

    fn list_due(&self, now_at: DateTime<Utc>) -> FlowResult<Vec<Task>> {
        let cutoff = now_at.fixed_offset();
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tasks::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_tasks::Column::TaskStatus.eq("PENDING"))
                            .add(workflow_tasks::Column::DueAt.is_not_null())
                            .add(workflow_tasks::Column::DueAt.lt(cutoff)),
                    )
                    .order_by_asc(workflow_tasks::Column::CreatedAt)
                    .order_by_asc(workflow_tasks::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list due tasks", e))
            })
        })
        .map(|rows| rows.into_iter().map(task_from_row).collect())
    }
}

impl HistoryStore for FlowStore {
    /// Only the two displayable outcomes reach the ledger: a start writes
    /// `SUBMIT`, a completed task writes `APPROVE`/`REJECT` with its comment.
    /// `process.ended` deliberately writes nothing — a rejection already logged
    /// its `REJECT` on the task event, an approval has no action of its own, and
    /// a withdrawal is logged explicitly by the service in its transaction.
    fn append(&self, event: &HistoryEvent) -> FlowResult<()> {
        let iid = from_flow_id_or_zero(&event.instance_id);
        let at = event.created_at.fixed_offset();
        let (action, comment) = match event.kind {
            rushwind_flow::EventType::ProcessStarted => ("SUBMIT", String::new()),
            rushwind_flow::EventType::TaskCompleted => {
                let outcome = event
                    .payload
                    .get("outcome")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let comment = event
                    .payload
                    .get("comment")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match outcome {
                    "APPROVE" => ("APPROVE", comment),
                    "REJECT" => ("REJECT", comment),
                    _ => return Ok(()),
                }
            }
            _ => return Ok(()),
        };
        let node_id = nillable_string(&event.node_id);
        let actor = nillable_id(&event.actor_id);
        let comment = nillable_string(&comment);
        let instance_id = event.instance_id.clone();
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                // The ledger needs a tenant; the history event carries none.
                let inst = workflow_instances::Entity::find_by_id(iid)
                    .one(conn)
                    .await
                    .map_err(|e| store_err("append history", e))?
                    .ok_or_else(|| {
                        FlowError::Store(format!("append history for instance {instance_id}"))
                    })?;
                workflow_logs::Entity::insert(workflow_logs::ActiveModel {
                    instance_id: Set(Some(iid)),
                    tenant_id: Set(inst.tenant_id),
                    node_id: Set(node_id),
                    log_action: Set(Some(action.to_owned())),
                    comment: Set(comment),
                    created_by: Set(actor),
                    created_at: Set(Some(at)),
                    updated_at: Set(Some(at)),
                    ..Default::default()
                })
                .exec(conn)
                .await
                .map_err(|e| store_err("insert log", e))?;
                Ok(())
            })
        })
    }

    fn list_by_instance(&self, instance_id: &str) -> FlowResult<Vec<HistoryEvent>> {
        let iid = from_flow_id_or_zero(instance_id);
        let rows = run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_logs::Entity::find()
                    .filter(workflow_logs::Column::InstanceId.eq(iid))
                    .order_by_asc(workflow_logs::Column::Id)
                    .all(conn)
                    .await
                    .map_err(|e| store_err("list logs", e))
            })
        })?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let action = row.log_action.as_deref().unwrap_or("SUBMIT");
                let (kind, mut payload) = match action {
                    "SUBMIT" => (rushwind_flow::EventType::ProcessStarted, Vars::new()),
                    "APPROVE" => {
                        let mut p = Vars::new();
                        p.insert("outcome".into(), serde_json::json!("APPROVE"));
                        (rushwind_flow::EventType::TaskCompleted, p)
                    }
                    "REJECT" => {
                        let mut p = Vars::new();
                        p.insert("outcome".into(), serde_json::json!("REJECT"));
                        (rushwind_flow::EventType::TaskCompleted, p)
                    }
                    "FORWARD" => (rushwind_flow::EventType::TaskForwarded, Vars::new()),
                    "WITHDRAW" => (rushwind_flow::EventType::ProcessEnded, Vars::new()),
                    _ => return None,
                };
                if let Some(c) = row.comment {
                    payload.insert("comment".into(), serde_json::json!(c));
                }
                Some(HistoryEvent {
                    id: flow_id_of(row.id),
                    instance_id: instance_id.to_owned(),
                    kind,
                    node_id: row.node_id.unwrap_or_default(),
                    task_id: String::new(),
                    actor_id: flow_id_ptr_of(row.created_by),
                    payload,
                    created_at: row.created_at.map_or_else(now, |t| t.with_timezone(&Utc)),
                })
            })
            .collect())
    }
}

impl Store for FlowStore {
    fn definitions(&self) -> &dyn DefinitionStore {
        self
    }
    fn instances(&self) -> &dyn InstanceStore {
        self
    }
    fn tokens(&self) -> &dyn TokenStore {
        self
    }
    fn tasks(&self) -> &dyn TaskStore {
        self
    }
    fn history(&self) -> &dyn HistoryStore {
        self
    }
}

// ===================== service-layer helpers =====================

/// A log action the service layer writes on its own (the contexts the engine's
/// transitions cannot reconstruct: a forward, a withdrawal, a manual add).
#[derive(Clone, Copy, Debug)]
pub enum AuditAction {
    /// An instance was submitted.
    Submit,
    /// A task was approved.
    Approve,
    /// A task was rejected.
    Reject,
    /// A task was forwarded to another assignee.
    Forward,
    /// The instance was withdrawn by its starter.
    Withdraw,
}

impl AuditAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Submit => "SUBMIT",
            Self::Approve => "APPROVE",
            Self::Reject => "REJECT",
            Self::Forward => "FORWARD",
            Self::Withdraw => "WITHDRAW",
        }
    }
}

impl FlowStore {
    /// Write one audit-log row the engine did not write itself. `actor` 0 leaves
    /// the row unsigned (a system action).
    ///
    /// # Errors
    ///
    /// The insert's error.
    pub fn append_audit_log(
        &self,
        tenant_id: i64,
        actor: i64,
        instance_id: i64,
        node_id: &str,
        action: AuditAction,
        comment: &str,
    ) -> FlowResult<()> {
        let at = now().fixed_offset();
        let node_id = nillable_string(node_id);
        let comment = nillable_string(comment);
        let actor = if actor == 0 { None } else { Some(actor) };
        run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_logs::Entity::insert(workflow_logs::ActiveModel {
                    instance_id: Set(Some(instance_id)),
                    tenant_id: Set(Some(tenant_id)),
                    node_id: Set(node_id),
                    log_action: Set(Some(action.as_str().to_owned())),
                    comment: Set(comment),
                    created_by: Set(actor),
                    created_at: Set(Some(at)),
                    updated_at: Set(Some(at)),
                    ..Default::default()
                })
                .exec(conn)
                .await
                .map_err(|e| store_err("append audit log", e))?;
                Ok(())
            })
        })
    }

    /// The ids among `instance_ids` that park a child instance (a token carries
    /// a `child_instance_id`). The engine keeps such a parent `RUNNING`, so the
    /// display layer uses this to restore the legacy `SUSPENDED` reading.
    ///
    /// # Errors
    ///
    /// The query's error.
    pub fn suspended_instance_ids(&self, instance_ids: &[i64]) -> FlowResult<Vec<i64>> {
        if instance_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids = instance_ids.to_vec();
        let rows = run_tx(&self.db, |conn| {
            Box::pin(async move {
                workflow_tokens::Entity::find()
                    .filter(
                        sea_orm::Condition::all()
                            .add(workflow_tokens::Column::ChildInstanceId.is_not_null())
                            .add(workflow_tokens::Column::InstanceId.is_in(ids)),
                    )
                    .all(conn)
                    .await
                    .map_err(|e| store_err("suspended instances", e))
            })
        })?;
        let mut out: Vec<i64> = rows.into_iter().filter_map(|r| r.instance_id).collect();
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }
}

// The engine hands `&Instance`/`&Token`/`&Task` to `save` and reads the id off
// the same struct once the call returns, so the assigned row id has to land in
// the caller's value. The engine's borrows are exclusive (it owns the struct),
// which is what makes the interior write below sound.
fn write_back_instance_id(inst: &Instance, row: i64) {
    let ptr = std::ptr::from_ref(inst).cast_mut();
    // SAFETY: the engine owns the instance exclusively for the duration of
    // `save` and only reads `id` afterwards; nothing else aliases it here.
    unsafe { (*ptr).id = flow_id_of(row) };
}

fn write_back_token_id(token: &Token, row: i64) {
    let ptr = std::ptr::from_ref(token).cast_mut();
    // SAFETY: as above.
    unsafe { (*ptr).id = flow_id_of(row) };
}

fn write_back_task_id(task: &Task, row: i64) {
    let ptr = std::ptr::from_ref(task).cast_mut();
    // SAFETY: as above.
    unsafe { (*ptr).id = flow_id_of(row) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::schema;
    use rushwind_flow::{Engine, StartRequest};
    use sea_orm::Set;

    /// A minimal linear graph: start → userTask(assignee 2) → end.
    const LINEAR: &str = r#"{"version":2,"nodes":[
        {"id":"s","type":"START"},
        {"id":"t","type":"TASK","approvers":[{"type":"USER","id":2}]},
        {"id":"e","type":"END"}
    ],"edges":[
        {"from":"s","to":"t"},
        {"from":"t","to":"e"}
    ]}"#;

    async fn store_with_definition() -> FlowStore {
        // Shared-cache memory db: store operations run on threads of their own,
        // so each connection must see the same database.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let name = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Store operations run on threads of their own, so the database must
        // outlive any single connection: a temp file, not `:memory:`.
        let path = std::env::temp_dir().join(format!("flow_store_{name}.db"));
        let _ = std::fs::remove_file(&path);
        let db = Arc::new(
            sea_orm::Database::connect(format!("sqlite://{}?mode=rwc", path.display()))
                .await
                .expect("sqlite temp file connect"),
        );
        schema(&db).await;
        workflow_definitions::Entity::insert(workflow_definitions::ActiveModel {
            tenant_id: Set(Some(1)),
            code: Set(Some("leave".into())),
            version: Set(Some(1)),
            node_config: Set(Some(LINEAR.into())),
            ..Default::default()
        })
        .exec(&*db)
        .await
        .expect("insert definition");
        FlowStore::new(db)
    }

    fn request(starter: &str) -> StartRequest {
        StartRequest {
            tenant_id: "1".into(),
            key: "leave".into(),
            version: 1,
            business_key: "77".into(),
            business_type: "leave".into(),
            starter_id: starter.into(),
            variables: Vars::new(),
            parent_instance_id: String::new(),
            parent_token_id: String::new(),
        }
    }

    fn engine(store: &FlowStore) -> Engine {
        Engine::builder(Arc::new(store.clone())).build()
    }

    #[test]
    fn parse_sniffs_the_designer_format() {
        let def = parse_definition_text(LINEAR).expect("parse");
        assert!(def.nodes.contains_key("t"));
        assert_eq!(
            def.nodes["t"].approver.as_ref().unwrap().rules[0].value,
            "2"
        );
    }

    #[test]
    fn ids_round_trip_and_reject_garbage() {
        assert_eq!(flow_id_of(42), "42");
        assert_eq!(from_flow_id("42").unwrap(), 42);
        assert!(from_flow_id("").is_err());
        assert!(from_flow_id("x").is_err());
        assert_eq!(from_flow_id_or_zero("x"), 0);
        assert_eq!(flow_id_ptr_of(None), "");
    }

    #[test]
    fn instance_status_maps_aborted_to_rejected() {
        assert_eq!(instance_status_to_db(InstanceStatus::Aborted), "REJECTED");
        assert_eq!(instance_status_to_db(InstanceStatus::Running), "PENDING");
        // A legacy SUSPENDED row reads as running.
        assert_eq!(
            instance_status_from_db("SUSPENDED"),
            InstanceStatus::Running
        );
        // FORWARDED is reserved; it lands as pending.
        assert_eq!(task_status_to_db(TaskStatus::Forwarded), "PENDING");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn engine_runs_a_whole_instance_through_the_store() {
        let store = store_with_definition().await;
        let engine = engine(&store);
        let (inst, tasks) = store
            .with_tx(|_| engine.start(request("9")))
            .expect("start");
        assert_eq!(tasks.len(), 1, "one task for assignee 2");
        let instance_id = inst.id.clone();
        assert_eq!(
            store.instances().get(&instance_id).unwrap().business_key,
            "77"
        );

        let task = store.tasks().get(&tasks[0]).unwrap();
        assert_eq!(task.assignee, "2");
        store
            .with_tx(|_| {
                engine.complete_task(rushwind_flow::CompleteTaskRequest {
                    task_id: task.id.clone(),
                    actor_id: "2".into(),
                    outcome: Some(Outcome::Approve),
                    comment: "ok".into(),
                    variables: Vars::new(),
                    local_variables: Vars::new(),
                })
            })
            .expect("complete");

        let inst = store.instances().get(&instance_id).unwrap();
        assert_eq!(inst.status, InstanceStatus::Approved);
        // SUBMIT + APPROVE reach the ledger; process.ended does not.
        let log = store.history().list_by_instance(&instance_id).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].kind, rushwind_flow::EventType::ProcessStarted);
        assert_eq!(log[1].kind, rushwind_flow::EventType::TaskCompleted);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failing_body_rolls_the_whole_call_back() {
        let store = store_with_definition().await;
        let engine = engine(&store);
        let out: FlowResult<()> = store.with_tx(|_| {
            engine.start(request("9"))?;
            Err(FlowError::Store("boom".into()))
        });
        assert!(out.is_err());
        assert!(store.instances().list("1").unwrap().is_empty());
        assert!(store.tasks().list_by_instance("1").unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn audit_logs_and_suspension_are_reachable() {
        let store = store_with_definition().await;
        let engine = engine(&store);
        let (inst, _) = store.with_tx(|_| engine.start(request("9"))).unwrap();
        let iid: i64 = inst.id.parse().unwrap();
        store
            .append_audit_log(1, 9, iid, "t", AuditAction::Withdraw, "撤回")
            .unwrap();
        let log = store.history().list_by_instance(&inst.id).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[1].kind, rushwind_flow::EventType::ProcessEnded);
        assert!(store.suspended_instance_ids(&[iid]).unwrap().is_empty());
    }
}
