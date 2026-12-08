//! Engine assembly: the store, the identity SPI, the listener, and the
//! side effects the listener carries.
//!
//! The engine core lives in the `rushwind-flow` crate; this module is the host
//! boundary — everything the engine cannot know (who to notify, which business
//! document to settle) lands here.
//!
//! Three side effects hang off the listener:
//!   - self-approval: a task whose assignee is the starter is approved on
//!     their behalf, cascading with a depth cap so a self-looping definition
//!     cannot spin forever;
//!   - a message on every new pending task (re-checked after the
//!     self-approval, so an auto-approved task does not disturb anyone);
//!   - on termination: a message to the starter, the registered business
//!     hook, and the tenant-level `APPROVAL_FINISHED` fan-out.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};

use rushwind_flow::runtime::{Event, EventType, InstanceStatus, Listener, Outcome, TaskStatus};
use rushwind_flow::spi::fire;
use rushwind_flow::spi::{ListenerSlot, Logger, Store};
use rushwind_flow::Result as FlowResult;
use sea_orm::{ActiveModelTrait, DatabaseConnection, Set};
use serde_json::json;

use crate::admin::data::flow_store::{flow_id_of, from_flow_id_or_zero, FlowStore};
use crate::admin::data::repos::{WorkflowLogRepo, WorkflowResolverRepo, WorkflowTaskRepo};
use crate::proto::workflow::service::v1 as proto;

/// How deep a self-approval may cascade.
///
/// A definition that routes back to the starter forever would otherwise spin
/// the engine; at the cap the task is left for the human.
const AUTO_APPROVE_MAX_DEPTH: u32 = 64;

/// A business hook: settle the document behind a terminated instance.
///
/// The implementation must re-check the document↔instance link itself — the
/// `business` fields on an instance are client-supplied.
pub type BusinessHook =
    Arc<dyn Fn(i64, i64, i64, proto::workflow_instance::InstanceStatus) + Send + Sync>;

/// Registered business hooks, by `business_type`.
#[derive(Default)]
pub struct WorkflowEventRegistry {
    hooks: RwLock<std::collections::HashMap<String, BusinessHook>>,
}

impl WorkflowEventRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register (or replace) the hook for `business_type`.
    pub fn register(&self, business_type: &str, hook: BusinessHook) {
        if let Ok(mut hooks) = self.hooks.write() {
            hooks.insert(business_type.to_owned(), hook);
        }
    }

    /// Fire the hook for `business_type`.
    ///
    /// An empty type, a zero id, or an unregistered type is a silent skip.
    pub fn fire(
        &self,
        tenant_id: i64,
        instance_id: i64,
        business_id: i64,
        business_type: &str,
        status: proto::workflow_instance::InstanceStatus,
    ) {
        if business_type.is_empty() || business_id == 0 {
            return;
        }
        let hook = self
            .hooks
            .read()
            .ok()
            .and_then(|hooks| hooks.get(business_type).cloned());
        if let Some(hook) = hook {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                hook(tenant_id, instance_id, business_id, status);
            }));
        }
    }
}

/// The message sink the listener and the timeout sweep share.
pub struct WorkflowNotifier {
    state: Arc<crate::admin::state::AppState>,
    registry: Arc<WorkflowEventRegistry>,
}

impl WorkflowNotifier {
    /// Build over the app state and the hook registry.
    #[must_use]
    pub fn new(
        state: Arc<crate::admin::state::AppState>,
        registry: Arc<WorkflowEventRegistry>,
    ) -> Self {
        Self { state, registry }
    }

    /// The hook registry (the terminal callback needs it).
    #[must_use]
    pub fn registry(&self) -> &Arc<WorkflowEventRegistry> {
        &self.registry
    }

    /// Send one notification to `recipients`.
    ///
    /// Fire-and-forget on a detached thread: a message failure must never
    /// disturb the state machine. A zero tenant or an empty list is a skip.
    pub fn notify(&self, tenant_id: i64, recipients: &[i64], title: &str, content: &str) {
        let recipients: Vec<i64> = recipients.iter().copied().filter(|id| *id != 0).collect();
        if tenant_id <= 0 || recipients.is_empty() {
            return;
        }
        let db = Arc::new(self.state.db.clone());
        let title = title.to_owned();
        let content = content.to_owned();
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                if let Err(e) = send(&db, tenant_id, &recipients, &title, &content).await {
                    tracing::warn!(error = ?e, "workflow notify failed");
                }
            });
        });
    }

    /// The tenant-level `APPROVAL_FINISHED` fan-out (subscription recipients
    /// are somebody else's business; this only enqueues the event).
    pub fn notify_approval_finished(
        &self,
        tenant_id: i64,
        instance_id: i64,
        status: proto::workflow_instance::InstanceStatus,
    ) {
        if tenant_id <= 0 {
            return;
        }
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                crate::admin::services::notification_dispatch::dispatch_approval_finished(
                    &state,
                    tenant_id,
                    instance_id,
                    status,
                )
                .await;
            });
        });
    }
}

/// Write one notification plus its recipient rows.
async fn send(
    db: &DatabaseConnection,
    tenant_id: i64,
    recipients: &[i64],
    title: &str,
    content: &str,
) -> Result<(), crate::admin::state::StatusError> {
    let now = crate::admin::data::now();
    let message = crate::admin::data::internal_messages::ActiveModel {
        tenant_id: Set(Some(tenant_id)),
        title: Set(Some(title.to_owned())),
        content: Set(Some(content.to_owned())),
        status: Set(Some("PUBLISHED".to_owned())),
        type_column: Set(Some("NOTIFICATION".to_owned())),
        created_at: Set(Some(now)),
        updated_at: Set(Some(now)),
        ..Default::default()
    }
    .insert(db)
    .await
    .map_err(crate::admin::state::db_err)?;

    for recipient in recipients {
        crate::admin::data::internal_message_recipients::ActiveModel {
            tenant_id: Set(Some(tenant_id)),
            message_id: Set(Some(message.id)),
            recipient_user_id: Set(Some(*recipient)),
            status: Set(Some("SENT".to_owned())),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
            ..Default::default()
        }
        .insert(db)
        .await
        .map_err(crate::admin::state::db_err)?;
    }
    Ok(())
}

/// The engine listener.
pub struct WorkflowListener {
    state: Arc<crate::admin::state::AppState>,
    engine: RwLock<Option<Arc<rushwind_flow::Engine>>>,
    notifier: Arc<WorkflowNotifier>,
    depth: AtomicU32,
}

impl WorkflowListener {
    /// Build the listener; the engine is attached afterwards (it is needed for
    /// the self-approval and cannot exist before the listener).
    #[must_use]
    pub fn new(state: Arc<crate::admin::state::AppState>, notifier: Arc<WorkflowNotifier>) -> Self {
        Self {
            state,
            engine: RwLock::new(None),
            notifier,
            depth: AtomicU32::new(0),
        }
    }

    /// Attach the assembled engine.
    pub fn attach(&self, engine: Arc<rushwind_flow::Engine>) {
        if let Ok(mut slot) = self.engine.write() {
            *slot = Some(engine);
        }
    }

    fn engine(&self) -> Option<Arc<rushwind_flow::Engine>> {
        self.engine.read().ok().and_then(|slot| slot.clone())
    }

    /// Approve a task the starter owns themselves.
    fn auto_approve_if_self(&self, event: &Event) {
        if event.actor_id.is_empty() || event.task_id.is_empty() {
            return;
        }
        let depth = self.depth.fetch_add(1, Ordering::SeqCst);
        if depth >= AUTO_APPROVE_MAX_DEPTH {
            self.depth.fetch_sub(1, Ordering::SeqCst);
            tracing::error!(
                instance = %event.instance_id,
                node = %event.node_id,
                "auto-approve depth limit exceeded"
            );
            return;
        }
        // Restore the depth once the cascade unwinds.
        let _guard = DepthGuard(&self.depth);

        let store = FlowStore::new(Arc::new(self.state.db.clone()));
        let Ok(instance) = store.instances().get(&event.instance_id) else {
            tracing::error!(instance = %event.instance_id, "auto-approve instance lookup failed");
            return;
        };
        if event.actor_id != instance.starter_id {
            return;
        }
        let Some(engine) = self.engine() else {
            return;
        };
        if let Err(e) = engine.complete_task(rushwind_flow::CompleteTaskRequest {
            task_id: event.task_id.clone(),
            actor_id: event.actor_id.clone(),
            outcome: Some(Outcome::Approve),
            comment: "审批人为申请人本人，自动通过".to_owned(),
            variables: Default::default(),
            local_variables: Default::default(),
        }) {
            tracing::error!(task = %event.task_id, error = ?e, "auto-approve failed");
        }
    }

    /// Message the assignee of a task that is still pending.
    fn notify_task_created(&self, event: &Event) {
        let store = FlowStore::new(Arc::new(self.state.db.clone()));
        let Ok(task) = store.tasks().get(&event.task_id) else {
            return;
        };
        if task.status != TaskStatus::Pending || task.assignee.is_empty() {
            return;
        }
        let tenant_id = from_flow_id_or_zero(&event.tenant_id);
        self.notifier.notify(
            tenant_id,
            &[from_flow_id_or_zero(&task.assignee)],
            "您有新的待办任务",
            "请登录系统查看待审批事项",
        );
    }

    /// Termination: the fan-out, the starter's message, and the business hook.
    fn on_instance_ended(&self, event: &Event) {
        let store = FlowStore::new(Arc::new(self.state.db.clone()));
        let Ok(instance) = store.instances().get(&event.instance_id) else {
            tracing::error!(instance = %event.instance_id, "terminal instance lookup failed");
            return;
        };
        let tenant_id = from_flow_id_or_zero(&instance.tenant_id);
        let instance_id = from_flow_id_or_zero(&instance.id);
        let business_id = from_flow_id_or_zero(&instance.business_key);
        let starter = from_flow_id_or_zero(&instance.starter_id);
        let status = event.status.unwrap_or(InstanceStatus::Running);

        self.notifier
            .notify_approval_finished(tenant_id, instance_id, to_proto_status(status));

        let fire = |status: proto::workflow_instance::InstanceStatus| {
            self.notifier.registry().fire(
                tenant_id,
                instance_id,
                business_id,
                &instance.business_type,
                status,
            );
        };

        match status {
            InstanceStatus::Approved => {
                self.notifier.notify(
                    tenant_id,
                    &[starter],
                    "您的申请已通过",
                    "全部审批节点已通过",
                );
                fire(proto::workflow_instance::InstanceStatus::Approved);
            }
            InstanceStatus::Rejected => {
                self.notifier.notify(
                    tenant_id,
                    &[starter],
                    "您的申请已被驳回",
                    "请登录系统查看详情",
                );
                fire(proto::workflow_instance::InstanceStatus::Rejected);
            }
            InstanceStatus::Aborted => {
                self.notifier.notify(
                    tenant_id,
                    &[starter],
                    "您的申请已被系统终止",
                    "流程定义异常，请联系管理员",
                );
                // Fail closed: the business side hears REJECTED.
                fire(proto::workflow_instance::InstanceStatus::Rejected);
            }
            InstanceStatus::Withdrawn => {
                fire(proto::workflow_instance::InstanceStatus::Withdrawn);
            }
            InstanceStatus::Running => {}
        }
    }
}

/// Unwinds the auto-approve depth on drop.
struct DepthGuard<'a>(&'a AtomicU32);

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The engine's status → the wire enum.
fn to_proto_status(status: InstanceStatus) -> proto::workflow_instance::InstanceStatus {
    use proto::workflow_instance::InstanceStatus as S;
    match status {
        InstanceStatus::Approved => S::Approved,
        InstanceStatus::Rejected | InstanceStatus::Aborted => S::Rejected,
        InstanceStatus::Withdrawn => S::Withdrawn,
        InstanceStatus::Running => S::Pending,
    }
}

impl Listener for WorkflowListener {
    fn on_event(&self, event: &Event) {
        match event.kind {
            EventType::TaskCreated => {
                self.auto_approve_if_self(event);
                self.notify_task_created(event);
            }
            EventType::ProcessEnded => self.on_instance_ended(event),
            _ => {}
        }
    }
}

/// The engine log facade.
struct EngineLogger;

impl Logger for EngineLogger {
    fn log(&self, message: &str) {
        tracing::debug!(target: "workflow_engine", "{message}");
    }
}

/// Everything the host has to supply, so the engine can be assembled in one
/// place.
pub struct EngineParts {
    /// The store adapter.
    pub store: Arc<FlowStore>,
    /// Approver resolution.
    pub identity: Arc<dyn rushwind_flow::spi::IdentityProvider>,
    /// The listener slots.
    pub listeners: Vec<ListenerSlot>,
}

/// Assemble the engine.
#[must_use]
pub fn build(parts: EngineParts) -> Arc<rushwind_flow::Engine> {
    let mut builder = rushwind_flow::Engine::builder(parts.store)
        .identity(parts.identity)
        .logger(Arc::new(EngineLogger));
    for listener in parts.listeners {
        builder = builder.listener(listener);
    }
    Arc::new(builder.build())
}

/// Fire an event at every listener, swallowing a panicking one.
pub fn dispatch(listeners: &[ListenerSlot], event: &Event) {
    fire(listeners, event);
}

/// The timeout sweep: remind at 24h, escalate to the org leader at 72h.
pub struct WorkflowTimeoutSweep {
    state: Arc<crate::admin::state::AppState>,
    notifier: Arc<WorkflowNotifier>,
    engine: RwLock<Option<Arc<rushwind_flow::Engine>>>,
}

/// Hours after which a pending task is reminded.
const REMIND_AFTER_HOURS: i64 = 24;
/// Hours after which it is escalated.
const ESCALATE_AFTER_HOURS: i64 = 72;

impl WorkflowTimeoutSweep {
    /// Build the sweep.
    #[must_use]
    pub fn new(state: Arc<crate::admin::state::AppState>, notifier: Arc<WorkflowNotifier>) -> Self {
        Self {
            state,
            notifier,
            engine: RwLock::new(None),
        }
    }

    /// Attach the engine so the timer chains can be driven.
    pub fn attach(&self, engine: Arc<rushwind_flow::Engine>) {
        if let Ok(mut slot) = self.engine.write() {
            *slot = Some(engine);
        }
    }

    /// Run one sweep.
    pub fn scan(&self) {
        let db = Arc::new(self.state.db.clone());
        let notifier = Arc::clone(&self.notifier);
        let engine = self.engine.read().ok().and_then(|slot| slot.clone());
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async move {
            let tasks = match WorkflowTaskRepo::new(&db).list_all_pending().await {
                Ok(tasks) => tasks,
                Err(e) => {
                    tracing::error!(error = ?e, "timeout sweep list failed");
                    return;
                }
            };
            let now = crate::admin::data::now();
            for task in tasks {
                let age_hours = (now - task.created_at).num_hours();
                if age_hours >= ESCALATE_AFTER_HOURS {
                    // Escalation subsumes the reminder: both parties are told.
                    if task.escalated_at.is_none() {
                        escalate(&db, &notifier, &task).await;
                    }
                } else if age_hours >= REMIND_AFTER_HOURS && task.reminded_at.is_none() {
                    remind(&db, &notifier, &task).await;
                }
            }
        });
        drive_engine_timers(engine);
    }
}

/// Drive the engine's timer chains; a failure only logs.
fn drive_engine_timers(engine: Option<Arc<rushwind_flow::Engine>>) {
    let Some(engine) = engine else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    runtime.block_on(async move {
        let now = chrono::Utc::now();
        if let Err(e) = engine.resume_due_timers(now) {
            tracing::error!(error = ?e, "resume due timers failed");
        }
        if let Err(e) = engine.check_due_tasks(now) {
            tracing::error!(error = ?e, "check due tasks failed");
        }
    });
}

async fn remind(
    db: &DatabaseConnection,
    notifier: &WorkflowNotifier,
    task: &crate::admin::data::repos::PendingTask,
) {
    notifier.notify(
        task.tenant_id,
        &[task.assignee],
        "您有待审批任务超时未处理",
        "请尽快登录系统处理待审批事项，超时未处理将自动升级至您的上级。",
    );
    if let Err(e) = WorkflowTaskRepo::new(db)
        .mark_reminded(task.task_id, task.tenant_id)
        .await
    {
        tracing::error!(task = task.task_id, error = ?e, "mark reminded failed");
    }
}

async fn escalate(
    db: &DatabaseConnection,
    notifier: &WorkflowNotifier,
    task: &crate::admin::data::repos::PendingTask,
) {
    let leader = WorkflowResolverRepo::new(db)
        .resolve_org_leader(task.tenant_id, task.assignee)
        .await;
    let leader = match leader {
        Ok(leader) if leader != task.assignee => leader,
        Ok(_) => {
            // The assignee heads their own unit: nobody to escalate to.
            notifier.notify(
                task.tenant_id,
                &[task.assignee],
                "您有待审批任务严重超时",
                "该任务已超时较久，请立即处理。",
            );
            mark_reminded(db, task).await;
            return;
        }
        Err(e) => {
            tracing::error!(assignee = task.assignee, error = ?e, "escalation leader lookup failed");
            notifier.notify(
                task.tenant_id,
                &[task.assignee],
                "您有待审批任务严重超时",
                "该任务已超时较久但仍未处理，且系统无法找到您的上级进行升级，请立即处理。",
            );
            mark_reminded(db, task).await;
            return;
        }
    };

    let repo = WorkflowTaskRepo::new(db);
    if let Err(e) = repo
        .update_assignee(task.task_id, task.tenant_id, leader)
        .await
    {
        tracing::error!(task = task.task_id, error = ?e, "escalation reassign failed");
        return;
    }
    if let Err(e) = repo.mark_escalated(task.task_id, task.tenant_id).await {
        tracing::error!(task = task.task_id, error = ?e, "mark escalated failed");
    }
    if let Err(e) = WorkflowLogRepo::new(db)
        .create(
            task.tenant_id,
            0,
            task.instance_id,
            &task.node_id,
            proto::workflow_log::LogAction::Forward,
            "超时自动升级转办",
        )
        .await
    {
        tracing::error!(task = task.task_id, error = ?e, "escalation log failed");
    }
    notifier.notify(
        task.tenant_id,
        &[leader],
        "您有被转办的任务（超时升级）",
        "因原审批人超时未处理，该任务已自动转办给您，请登录系统处理。",
    );
    notifier.notify(
        task.tenant_id,
        &[task.assignee],
        "您的待审批任务已自动升级",
        "因您超时未处理，该任务已自动转办给您的上级。",
    );
}

async fn mark_reminded(db: &DatabaseConnection, task: &crate::admin::data::repos::PendingTask) {
    if let Err(e) = WorkflowTaskRepo::new(db)
        .mark_reminded(task.task_id, task.tenant_id)
        .await
    {
        tracing::error!(task = task.task_id, error = ?e, "mark reminded failed");
    }
}

/// A `Vars` environment from a form JSON body.
///
/// # Errors
///
/// When the body is not a JSON object.
pub fn decode_form_vars(form_data: &str) -> FlowResult<serde_json::Map<String, serde_json::Value>> {
    if form_data.trim().is_empty() {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_str::<serde_json::Value>(form_data) {
        Ok(serde_json::Value::Object(map)) => Ok(map),
        Ok(_) => Ok(serde_json::Map::new()),
        Err(e) => Err(rushwind_flow::FlowError::Expression(e.to_string())),
    }
}

/// The engine id for a user.
#[must_use]
pub fn user_id_of(user_id: i64) -> String {
    flow_id_of(user_id)
}

/// Unused re-export anchor: `json!` keeps the macro import live for hosts.
const _: fn() -> serde_json::Value = || json!({});

/// Assemble the whole engine for `state`: store, identity, listener, hooks,
/// notifier and sweep, all wired into the state cells.
///
/// One place for both the binary and the test harness, so a wiring change
/// cannot drift between them.
///
/// # Panics
///
/// When called twice on the same state.
pub fn assemble(state: &Arc<crate::admin::state::AppState>) {
    let registry = Arc::new(WorkflowEventRegistry::new());
    register_leave_hook(&registry, Arc::new(state.db.clone()));
    let notifier = Arc::new(WorkflowNotifier::new(Arc::clone(state), registry));
    let store = Arc::new(FlowStore::new(Arc::new(state.db.clone())));
    let listener = Arc::new(WorkflowListener::new(
        Arc::clone(state),
        Arc::clone(&notifier),
    ));
    let sweep = Arc::new(WorkflowTimeoutSweep::new(
        Arc::clone(state),
        Arc::clone(&notifier),
    ));
    let engine = build(EngineParts {
        store: Arc::clone(&store),
        identity: Arc::new(super::workflow_identity::WorkflowIdentity::new(Arc::new(
            state.db.clone(),
        ))),
        listeners: vec![listener.clone() as ListenerSlot],
    });
    listener.attach(Arc::clone(&engine));
    sweep.attach(Arc::clone(&engine));
    let _ = state.flow_store.set(store);
    let _ = state.workflow_engine.set(engine);
    let _ = state.workflow_notifier.set(notifier);
    let _ = state.workflow_sweep.set(sweep);
}

/// The demo business hook: settle the leave ticket behind a terminated
/// instance.
///
/// The ticket↔instance link is re-checked here, because the instance's
/// business fields are client-supplied.
fn register_leave_hook(registry: &Arc<WorkflowEventRegistry>, db: Arc<DatabaseConnection>) {
    registry.register(
        super::leave_request::BUSINESS_TYPE,
        Arc::new(move |tenant_id, instance_id, business_id, status| {
            let db = Arc::clone(&db);
            std::thread::spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(settle_leave(
                    &db,
                    tenant_id,
                    instance_id,
                    business_id,
                    status,
                ));
            });
        }),
    );
}

/// The hook body: verify the link, then settle.
async fn settle_leave(
    db: &DatabaseConnection,
    tenant_id: i64,
    instance_id: i64,
    business_id: i64,
    status: proto::workflow_instance::InstanceStatus,
) {
    let repo = crate::admin::data::repos::LeaveRequestRepo::new(db);
    let Ok(Some(row)) = repo.get_by_instance(tenant_id, instance_id).await else {
        tracing::warn!(instance_id, "leave hook: no ticket for instance");
        return;
    };
    if row.id != business_id {
        tracing::warn!(
            instance_id,
            business_id,
            ticket = row.id,
            "leave hook: ticket/instance mismatch"
        );
        return;
    }
    let settled = match status {
        proto::workflow_instance::InstanceStatus::Approved => {
            crate::proto::demo::service::v1::LeaveStatus::Approved
        }
        proto::workflow_instance::InstanceStatus::Withdrawn => {
            crate::proto::demo::service::v1::LeaveStatus::Withdrawn
        }
        // Anything else that ends an instance is a rejection from the
        // ticket's point of view (the engine's ABORTED included).
        _ => crate::proto::demo::service::v1::LeaveStatus::Rejected,
    };
    if let Err(e) = repo
        .update_status_by_instance(tenant_id, instance_id, settled)
        .await
    {
        tracing::error!(error = ?e, "leave hook: status write failed");
    }
}
