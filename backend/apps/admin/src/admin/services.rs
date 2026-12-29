//! The service layer — one module per proto service, each implementing

//! its generated Handlers trait against the shared [`crate::admin::state::AppState`]

// The upload ceiling the edge's request-body guard derives from —
// re-exported so the server layer reads one constant, not module internals.
pub(crate) use file::media::MAX_UPLOAD_SIZE;
mod access_key;
mod admin_portal;
mod agent_graph;
mod ai_agent;
mod ai_chat;
mod ai_content;
mod ai_conversation;
mod ai_knowledge;
mod ai_message;
mod ai_provider;
mod ai_query;
mod ai_usage_log;
pub(crate) mod api;
mod api_audit_log;
mod authentication;
mod bi_dashboard;
mod channel_schemas;
mod config;
mod dashboard;
mod data_access_audit_log;
mod dict_entry;
mod dict_type;
mod file;
mod internal_message;
mod internal_message_category;
mod internal_message_recipient;
mod language;
pub(crate) mod module_code;
pub use leave_request::LeaveRequestService;
pub mod leave_request;
mod llm;
mod login_audit_log;
mod login_policy;
pub(crate) mod menu;
mod mfa;
mod monitor;
mod monitor_alert;
mod my_tenant_usage;
mod net_guard;
mod notification_channel;
mod notification_delivery;
mod notification_dispatch;
mod notification_preference;
mod notification_rule;
mod notification_sender;
mod notification_template;
mod online_session;
mod operation_audit_log;
mod org_unit;
pub(crate) mod permission;
mod permission_audit_log;
mod permission_group;
mod plan;
mod plan_quota_watermark;
mod policy_evaluation_log;
mod position;
mod print_generate;
mod print_sanitize;
mod print_template;
mod printrender;
mod role;
mod script;
mod script_runtime;
mod task;
mod task_monitor;
mod tenant;
mod user;
mod user_profile;
pub mod workflow_engine;
pub mod workflow_identity;
pub mod workflow_service;

pub use access_key::AccessKeyService;
pub use admin_portal::AdminPortalService;
pub use ai_agent::AiAgentService;
pub use ai_chat::AiChatService;
pub use ai_content::AiContentService;
pub use ai_conversation::AiConversationService;
pub use ai_knowledge::AiKnowledgeBaseService;
pub use ai_message::AiMessageService;
pub use ai_provider::AiProviderService;
pub use ai_query::AiQueryService;
pub use ai_usage_log::AiUsageLogService;
pub use api::ApiService;
pub use api_audit_log::ApiAuditLogService;
pub use authentication::AuthenticationService;
pub use bi_dashboard::BiDashboardService;
pub use config::ConfigService;
pub use dashboard::DashboardService;
pub use data_access_audit_log::DataAccessAuditLogService;
pub use dict_entry::DictEntryService;
pub use dict_type::DictTypeService;
pub use file::{image_proxy, FileService, FileTransferService};
pub use internal_message::InternalMessageService;
pub use internal_message_category::InternalMessageCategoryService;
pub use internal_message_recipient::InternalMessageRecipientService;
pub use language::LanguageService;
pub use login_audit_log::LoginAuditLogService;
pub use login_policy::LoginPolicyService;
pub use menu::MenuService;
pub use mfa::MfaService;
pub use monitor::{RedisCacheMonitorService, ServerMonitorService};
pub use monitor_alert::MonitorAlertService;
pub use my_tenant_usage::MyTenantUsageService;
pub use notification_channel::NotificationChannelService;
pub use notification_delivery::NotificationDeliveryService;
pub use notification_preference::NotificationPreferenceService;
pub use notification_rule::NotificationRuleService;
// The dispatch engine's consumer face: the producers (broadcast, monitor
// alert, the quota gates) and the task worker path through these; the
// module stays private, the seam's names are its public surface.
pub use notification_dispatch::{
    dispatch_rule, dispatch_to_subscribers, dispatch_to_subscribers_for_tenant,
    dispatch_to_subscribers_localized, notify_quota_rejected_async, run_async_dispatch,
    send_direct,
};
pub use notification_template::NotificationTemplateService;
pub use online_session::OnlineSessionService;
pub use operation_audit_log::OperationAuditLogService;
pub use org_unit::OrgUnitService;
pub use permission::PermissionService;
pub use permission_audit_log::PermissionAuditLogService;
pub use permission_group::PermissionGroupService;
pub use plan::{PlanModuleService, PlanQuotaService, PlanService};
pub use plan_quota_watermark::run_daily_scan;
pub use policy_evaluation_log::PolicyEvaluationLogService;
pub use position::PositionService;
pub use print_template::PrintTemplateService;
pub use role::RoleService;
pub use script::{ScriptLogService, ScriptService};
pub use script_runtime::{
    RenderHookPayload, ScriptRuntime, PRINT_RENDER_HOOK_MAX_DATA, PRINT_RENDER_HOOK_POINT,
};
pub use task::TaskService;
pub use task_monitor::TaskMonitorService;
pub use tenant::TenantService;
pub use user::UserService;
pub use user_profile::UserProfileService;
pub use workflow_service::WorkflowService;
