//! NotificationChannelService — SMTP/webhook/SMS/EXT channel CRUD + test
//! sends + the extended-channel schema registry face.
//!
//! Outbound delivery (SMTP/WEBHOOK/SMS/EXT senders + the ledger) still
//! lands with the outbound milestone; SendTest currently checks
//! "configuration present" per the reference Precheck semantics (no dial).

use std::collections::BTreeMap;
use std::sync::Arc;

use sea_orm::{ActiveModelTrait, Set};

use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, require_data, status_error, AppState, StatusError,
};
use crate::proto::notification_channel::service::v1::ChannelSchema;
use crate::proto::notification_channel::service::v1::{
    CreateNotificationChannelRequest, DeleteNotificationChannelRequest,
    GetNotificationChannelRequest, ListChannelSchemasResponse, ListNotificationChannelResponse,
    NotificationChannel, SendTestEmailRequest, SendTestRequest, UpdateNotificationChannelRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

use super::channel_schemas;

/// Whether the type is an extended channel (the settings-package face; beyond the original EMAIL/WEBHOOK/SMS trio).
pub(crate) fn is_ext_type(type_name: &str) -> bool {
    !matches!(type_name, "EMAIL" | "WEBHOOK" | "SMS")
}

/// The schema for a type name (a linear scan over the 39-entry registry — too small to index).
fn schema_by_type(type_name: &str) -> Option<ChannelSchema> {
    channel_schemas::schemas()
        .into_iter()
        .find(|s| s.r#type == type_name)
}

fn channel_proto(r: crate::admin::data::sys_notification_channels::Model) -> NotificationChannel {
    let type_name = r.type_column.clone().unwrap_or_default();
    NotificationChannel {
        id: Some(r.id),
        name: Some(r.name),
        r#type: mapping::notification_channel_type_of(&type_name),
        tenant_id: r.tenant_id,
        smtp_host: r.smtp_host,
        smtp_port: r.smtp_port,
        smtp_username: r.smtp_username,
        has_password: r
            .smtp_password
            .as_deref()
            .is_some_and(|p| !p.is_empty())
            .then_some(true),
        smtp_from: r.smtp_from,
        // Unknown rows read as START_TLS.
        smtp_tls: r
            .smtp_tls
            .as_deref()
            .map(|s| mapping::notification_smtp_tls_of(s).unwrap_or(1)),
        enabled: r.status.as_deref().map(|s| s != "OFF"),
        remark: r.remark,
        created_by: r.created_by,
        updated_by: r.updated_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        webhook_url: r.webhook_url,
        has_webhook_secret: r
            .webhook_secret
            .as_deref()
            .is_some_and(|s| !s.is_empty())
            .then_some(true),
        // Unknown rows read as CUSTOM.
        webhook_sign_style: r
            .webhook_sign_style
            .as_deref()
            .map(|s| mapping::notification_sign_style_of(s).unwrap_or(0)),
        webhook_payload_template: r.webhook_payload_template,
        // Echo redaction: sensitive settings fields are always empty strings (the frontend's "empty = keep").
        settings: Some(sanitize_settings_for_dto(&type_name, r.settings.as_deref())),
        sms_provider: r
            .sms_provider
            .as_deref()
            .and_then(mapping::notification_sms_provider_of),
        sms_access_key_id: r.sms_access_key_id,
        has_sms_access_secret: r
            .sms_access_secret
            .as_deref()
            .is_some_and(|s| !s.is_empty())
            .then_some(true),
        sms_sign_name: r.sms_sign_name,
        sms_template_code: r.sms_template_code,
        sms_app_id: r.sms_app_id,
        sms_region: r.sms_region,
        smtp_from_name: r.smtp_from_name,
    }
}

pub struct NotificationChannelService {
    pub state: Arc<AppState>,
}

/// Channel ownership (the tenant-ization's read/write gate): a tenant
/// admin may only touch their own rows, the platform view (tid 0) is
/// unrestricted. Absent and foreign answer the same NotFound — owning
/// up to a row's existence across tenants is a leak.
fn ensure_channel_owned(
    payload: &crate::admin::token::UserTokenPayload,
    row: &crate::admin::data::sys_notification_channels::Model,
) -> Result<(), StatusError> {
    if payload.tenant_id > 0 && row.tenant_id != Some(payload.tenant_id) {
        return Err(not_found("notification channel"));
    }
    Ok(())
}

/// The tenant self-service type boundary: WEBHOOK (group-robot
/// URL/secret) and the EXT_* registry types are tenant-creatable;
/// EMAIL/SMS are the platform's shared infrastructure and metered
/// spend, platform-exclusive.
fn is_tenant_creatable_channel_type(type_name: &str) -> bool {
    type_name == "WEBHOOK" || is_ext_type(type_name)
}

/// settings write normalization: the plaintext JSON validates required
/// fields per schema (values in string form; numbers/booleans normalize per
/// the reference settingsMap.str lenient reading). Sensitive-field
fn normalize_settings_for_store(type_name: &str, plaintext: &str) -> Result<String, StatusError> {
    let Some(schema) = schema_by_type(type_name) else {
        return Err(status_error(
            "BAD_REQUEST",
            "settings only applies to EXT_* channel types",
        ));
    };
    if plaintext.trim().is_empty() {
        return Err(status_error("BAD_REQUEST", "settings is empty"));
    }
    let raw: BTreeMap<String, serde_json::Value> = serde_json::from_str(plaintext)
        .map_err(|_| status_error("BAD_REQUEST", "settings is not valid JSON"))?;
    let as_str = |v: Option<&serde_json::Value>| -> String {
        match v {
            Some(serde_json::Value::String(s)) => s.trim().to_string(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::Bool(b)) => b.to_string(),
            _ => String::new(),
        }
    };
    for f in &schema.fields {
        if f.required && as_str(raw.get(&f.name)).is_empty() {
            return Err(status_error(
                "BAD_REQUEST",
                format!("{} is required", f.label),
            ));
        }
    }
    serde_json::to_string(&raw)
        .map_err(|_| status_error("BAD_REQUEST", "settings is not valid JSON"))
}

/// Read-echo redaction: sensitive settings values are always empty strings;
/// a non-JSON stored state returns verbatim (legacy-data defense).
fn sanitize_settings_for_dto(type_name: &str, store: Option<&str>) -> String {
    let Some(store) = store.filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let Some(schema) = schema_by_type(type_name) else {
        return String::new();
    };
    let Ok(mut raw) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(store) else {
        return String::new();
    };
    for f in &schema.fields {
        if f.sensitive {
            raw.insert(f.name.clone(), serde_json::Value::String(String::new()));
        }
    }
    serde_json::to_string(&raw).unwrap_or_default()
}

/// settings update merge: an empty sensitive field = keep the stored value;
fn merge_settings_for_update(
    type_name: &str,
    stored: Option<&str>,
    incoming: &str,
) -> Result<String, StatusError> {
    let schema = schema_by_type(type_name).ok_or_else(|| {
        status_error(
            "BAD_REQUEST",
            "settings only applies to EXT_* channel types",
        )
    })?;
    let mut merged: BTreeMap<String, serde_json::Value> = stored
        .filter(|s| !s.is_empty())
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let incoming: BTreeMap<String, serde_json::Value> = serde_json::from_str(incoming)
        .map_err(|_| status_error("BAD_REQUEST", "settings is not valid JSON"))?;
    for f in &schema.fields {
        let Some(v) = incoming.get(&f.name) else {
            continue;
        };
        let empty_plain = matches!(v, serde_json::Value::String(s) if s.trim().is_empty());
        if f.sensitive && empty_plain {
            continue; // left empty = keep the stored ciphertext/plaintext
        }
        merged.insert(f.name.clone(), v.clone());
    }
    let merged_str =
        serde_json::to_string(&merged).map_err(|_| status_error("BAD_REQUEST", "settings"))?;
    normalize_settings_for_store(type_name, &merged_str)
}

/// The update payload's field writes go through the update_mask whitelist
/// gate (field-level update semantics; no mask = the legacy if-let-Some
/// full-commit). name is a NOT NULL column on the req form (None never
/// writes, no clear semantics); `enabled`'s column is status (wire name ≠
/// column name) and rides opt_named; selected + None payload = explicit
/// clear of the nullable columns. The settings domain (the sensitive-empty
fn apply_fields(
    a: &mut crate::data::sys_notification_channels::ActiveModel,
    data: &NotificationChannel,
    mask: &crate::fieldmask::FieldMask,
) {
    crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
    crate::set_masked!(opt mask, a, smtp_host, data.smtp_host, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, smtp_port, data.smtp_port, |v: &u32| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, smtp_username, data.smtp_username, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, smtp_from, data.smtp_from, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, webhook_url, data.webhook_url, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(
        opt mask,
        a,
        webhook_payload_template,
        data.webhook_payload_template,
        |v: &String| Some(v.clone())
    );
    crate::set_masked!(opt mask, a, webhook_sign_style, data.webhook_sign_style, |v: &i32| Some(
        mapping::notification_sign_style_str(*v)
            .unwrap_or("CUSTOM")
            .to_string()
    ));
    crate::set_masked!(opt mask, a, smtp_tls, data.smtp_tls, |v: &i32| Some(
        mapping::notification_smtp_tls_str(*v)
            .unwrap_or("START_TLS")
            .to_string()
    ));
    crate::set_masked!(opt_named mask, a, status, "enabled", data.enabled, |v: &bool| Some(
        if *v { "ON".into() } else { "OFF".into() }
    ));
    // The type column IS rewritable through the update (the reference's
    // copier takes the whole DTO; the type-boundary guard upstream of
    // apply_fields judges tenant flips). Wire name "type" ≠ column
    // `type_column`.
    crate::set_masked!(opt_named mask, a, type_column, "type", data.r#type, |v: &i32| {
        mapping::notification_channel_type_str(*v).map(|s| s.to_string())
    });
    crate::set_masked!(opt mask, a, sms_provider, data.sms_provider, |v: &i32| {
        mapping::notification_sms_provider_str(*v).map(|s| s.to_string())
    });
    crate::set_masked!(opt mask, a, sms_access_key_id, data.sms_access_key_id, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, sms_sign_name, data.sms_sign_name, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, sms_template_code, data.sms_template_code, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, sms_app_id, data.sms_app_id, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, sms_region, data.sms_region, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, smtp_from_name, data.smtp_from_name, |v: &String| Some(
        v.clone()
    ));
}

#[async_trait::async_trait]
impl crate::proto::gen::services::NotificationChannelServiceHandlers
    for NotificationChannelService
{
    async fn list_notification_channel(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListNotificationChannelResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(&payload, "notification channels")?;
        let repo = crate::admin::data::repos::NotificationChannelRepo::new(&self.state.db);
        // A tenant admin lists their own rows; the platform view (tid 0)
        // lists everything.
        let (rows, total) = repo.paged_list_for_tenant(payload.tenant_id, &req).await?;
        Ok(ListNotificationChannelResponse {
            items: rows.into_iter().map(channel_proto).collect(),
            total: total as i64,
        })
    }

    async fn get_notification_channel(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetNotificationChannelRequest,
    ) -> Result<NotificationChannel, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(&payload, "notification channels")?;
        let repo = crate::admin::data::repos::NotificationChannelRepo::new(&self.state.db);
        let row = repo.get_by_id(req.id).await?;
        ensure_channel_owned(&payload, &row)?;
        Ok(channel_proto(row))
    }

    async fn create_notification_channel(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateNotificationChannelRequest,
    ) -> Result<NotificationChannel, StatusError> {
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(&payload, "notification channels")?;
        let data = require_data(req.data)?;
        let type_name = data
            .r#type
            .and_then(mapping::notification_channel_type_str)
            .unwrap_or("EMAIL");
        // Tenant self-service boundary (channel tenant-ization): a
        // tenant admin creates only WEBHOOK/EXT rows and the ownership
        // lands on the operator's tenant (a client-carried tenantId
        // never writes); the platform creates platform-global rows
        // (tenant 0).
        let tenant_id = if payload.tenant_id > 0 {
            if !is_tenant_creatable_channel_type(type_name) {
                return Err(status_error(
                    "FORBIDDEN",
                    format!(
                        "channel type {type_name} is platform-managed: tenants may only create WEBHOOK or EXT (IM/group chat) channels"
                    ),
                ));
            }
            payload.tenant_id
        } else {
            0
        };
        let settings = match data.settings.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => Some(normalize_settings_for_store(type_name, s)?),
            None => {
                if is_ext_type(type_name) {
                    // An extended-channel row must carry the full settings package, or Precheck/outbound have nothing to run on.
                    return Err(status_error("BAD_REQUEST", "settings is empty"));
                }
                None
            }
        };
        let inserted = crate::admin::data::sys_notification_channels::ActiveModel {
            name: Set(data.name.unwrap_or_default()),
            tenant_id: Set(Some(tenant_id)),
            type_column: Set(Some(type_name.into())),
            smtp_host: Set(data.smtp_host),
            smtp_port: Set(data.smtp_port),
            smtp_username: Set(data.smtp_username),
            smtp_password: Set(None), // secrets write via update with a password payload
            smtp_from: Set(data.smtp_from),
            smtp_tls: Set(Some(
                data.smtp_tls
                    .map_or("START_TLS", |v| {
                        mapping::notification_smtp_tls_str(v).unwrap_or("START_TLS")
                    })
                    .to_string(),
            )),
            webhook_url: Set(data.webhook_url),
            webhook_secret: Set(None), // secrets write via update with a secret payload
            webhook_sign_style: Set(data.webhook_sign_style.map(|v| {
                mapping::notification_sign_style_str(v)
                    .unwrap_or("CUSTOM")
                    .to_string()
            })),
            webhook_payload_template: Set(data.webhook_payload_template),
            settings: Set(settings),
            sms_provider: Set(data
                .sms_provider
                .and_then(mapping::notification_sms_provider_str)
                .map(|s| s.to_string())),
            sms_access_key_id: Set(data.sms_access_key_id),
            sms_access_secret: Set(None), // the has boolean echoes; the plaintext write lands with the outbound milestone
            sms_sign_name: Set(data.sms_sign_name),
            sms_template_code: Set(data.sms_template_code),
            sms_app_id: Set(data.sms_app_id),
            sms_region: Set(data.sms_region),
            smtp_from_name: Set(data.smtp_from_name),
            status: Set(Some("ON".into())),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;
        Ok(channel_proto(inserted))
    }

    async fn update_notification_channel(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateNotificationChannelRequest,
    ) -> Result<Empty, StatusError> {
        if req.id == 0 {
            return Err(status_error("BAD_REQUEST", "id is required"));
        }
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(&payload, "notification channels")?;
        let repo = crate::admin::data::repos::NotificationChannelRepo::new(&self.state.db);
        let row = repo.get_by_id(req.id).await?;
        // Ownership before the settings merge: a tenant admin must not
        // even read a foreign row's ciphertext through the merge path.
        ensure_channel_owned(&payload, &row)?;
        let type_name = row.type_column.clone().unwrap_or_default();
        let mut a: crate::admin::data::sys_notification_channels::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // Field writes go through the update_mask whitelist gate (no mask = the legacy full-commit).
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            // A tenant admin cannot flip their row's type onto a
            // platform-managed one; judged only when the payload
            // explicitly carries the type (an unmasked update without
            // it leaves the type alone).
            if payload.tenant_id > 0 {
                if let Some(t) = data.r#type {
                    let target = mapping::notification_channel_type_str(t).unwrap_or_default();
                    if !is_tenant_creatable_channel_type(target) {
                        return Err(status_error(
                            "FORBIDDEN",
                            format!(
                                "channel type {target} is platform-managed: tenants may only create WEBHOOK or EXT (IM/group chat) channels"
                            ),
                        ));
                    }
                }
            }
            apply_fields(&mut a, data, &mask);
            // The settings domain passes its own gate: selected + a non-empty
            // JSON payload → the sensitive-empty-keep merge write (the merge
            // itself still validates per schema; non-EXT channels reject as
            // usual); the whole domain selected + missing/empty payload →
            if mask.touches("settings") {
                match data.settings.as_deref().filter(|s| !s.is_empty()) {
                    Some(v) => {
                        let stored = {
                            let sea_orm::ActiveValue::Unchanged(current) = &a.settings else {
                                unreachable!("freshly loaded row carries Unchanged values")
                            };
                            current.clone()
                        };
                        let merged = merge_settings_for_update(&type_name, stored.as_deref(), v)?;
                        a.settings = Set(Some(merged));
                    }
                    None => {
                        if !mask.unrestricted() && mask.selects_whole("settings") {
                            a.settings = Set(None);
                        }
                    }
                }
            }
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete_notification_channel(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteNotificationChannelRequest,
    ) -> Result<Empty, StatusError> {
        if req.id == 0 {
            return Err(status_error("BAD_REQUEST", "id is required"));
        }
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(&payload, "notification channels")?;
        let repo = crate::admin::data::repos::NotificationChannelRepo::new(&self.state.db);
        let row = repo.get_by_id(req.id).await?;
        ensure_channel_owned(&payload, &row)?;
        repo.delete_by_id(req.id).await?;
        Ok(Empty {})
    }

    async fn send_test_email(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: SendTestEmailRequest,
    ) -> Result<Empty, StatusError> {
        // One of the two test entries: forced onto the EMAIL doctrine, the same delivery+ledger semantics.
        self.send_test_impl(ctx, req.id, req.recipient, Some("EMAIL"))
            .await
    }

    async fn send_test(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: SendTestRequest,
    ) -> Result<Empty, StatusError> {
        self.send_test_impl(ctx, req.id, req.recipient, None).await
    }

    async fn list_channel_schemas(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        _req: Empty,
    ) -> Result<ListChannelSchemasResponse, StatusError> {
        // The extended-channel schema registry (39 entries; the frontend
        // dynamic form's data source) — a tenant admin building their
        // own EXT channels needs it, so the gate matches the channel
        // CRUD's.
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(
            &payload,
            "notification channel schemas",
        )?;
        Ok(ListChannelSchemasResponse {
            items: channel_schemas::schemas(),
        })
    }
}

impl NotificationChannelService {
    /// The two test entries' shared implementation (the reference sendTest
    /// semantics): id/recipient required → the platform-admin gate →
    /// assemble the test delivery per type (EMAIL test copy / SMS a real
    /// verification code / WEBHOOK from the rules page / EXT target judged by
    async fn send_test_impl(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        id: i64,
        recipient: String,
        forced_type: Option<&str>,
    ) -> Result<Empty, StatusError> {
        if id == 0 {
            return Err(status_error("BAD_REQUEST", "id is required"));
        }
        if recipient.trim().is_empty() {
            return Err(status_error("BAD_REQUEST", "recipient is required"));
        }
        let payload = operator_of(&ctx)?;
        crate::admin::state::require_tenant_or_platform_admin(&payload, "notification channels")?;
        let repo = crate::admin::data::repos::NotificationChannelRepo::new(&self.state.db);
        let row = repo.get_by_id(id).await?;
        ensure_channel_owned(&payload, &row)?;
        let type_name = match forced_type {
            Some(t) => {
                if row.type_column.as_deref() != Some(t) {
                    return Err(status_error(
                        "BAD_REQUEST",
                        format!("channel [{id}] is not a {t} channel"),
                    ));
                }
                t.to_string()
            }
            None => row.type_column.clone().unwrap_or_default(),
        };
        // Assemble the test delivery per type (isomorphic to the reference sendTest dispatch).
        let mut params: BTreeMap<String, String> = BTreeMap::new();
        let (event_type, title, content, extra_param) = match type_name.as_str() {
            "EMAIL" => (
                "CHANNEL_TEST_EMAIL",
                "RushWind 渠道测试邮件".to_string(),
                format!(
                    "这是渠道 [{id}] 的测试邮件。\n\n触发人：用户 {}\n时间：{}",
                    payload.user_id,
                    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S")
                ),
                None,
            ),
            "SMS" => {
                // SMS has no "send an empty letter" form: the test sends a real
                let code: String = (0..6)
                    .map(|_| char::from(b'0' + rand::random::<u8>() % 10))
                    .collect();
                (
                    "CHANNEL_TEST_SMS",
                    "RushWind 渠道测试".to_string(),
                    format!("渠道 [{id}] 测试验证码：{code}"),
                    Some(("code".to_string(), code)),
                )
            }
            "WEBHOOK" => {
                return Err(status_error(
                    "BAD_REQUEST",
                    "webhook channels are tested from the notification-rules page",
                ));
            }
            other if is_ext_type(other) => {
                // EXT channels: the schema decides whether target is required; the
                if let Some(schema) = schema_by_type(other) {
                    if schema.needs_target && recipient.trim().is_empty() {
                        return Err(status_error(
                            "BAD_REQUEST",
                            format!("recipient is required ({})", schema.target_label),
                        ));
                    }
                }
                (
                    "CHANNEL_TEST_EXT",
                    "RushWind 渠道测试".to_string(),
                    format!(
                        "这是扩展渠道 [{id}] 的测试通知。\n\n触发人：用户 {}",
                        payload.user_id
                    ),
                    None,
                )
            }
            other => {
                return Err(status_error(
                    "BAD_REQUEST",
                    format!("unsupported channel type {other}"),
                ));
            }
        };
        if let Some((k, v)) = extra_param {
            params.insert(k, v);
        }

        let sreq = super::notification_sender::SendRequest {
            target: recipient,
            title,
            content,
            channel_id: id,
            event_type: event_type.to_string(),
            params,
        };
        let (_, outcome) = super::notification_sender::deliver_once(
            &self.state.db,
            &type_name,
            &sreq,
            payload.user_id,
        )
        .await?;
        match outcome {
            super::notification_sender::Outcome::Sent { .. } => Ok(Empty {}),
            super::notification_sender::Outcome::Failed { error, .. }
            | super::notification_sender::Outcome::Skipped { error } => Err(status_error(
                "BAD_REQUEST",
                format!("send test message failed: {error}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sys_notification_channels as channels;
    use crate::proto::gen::services::NotificationChannelServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::{EntityTrait, Set};

    /// The platform-admin ctx (tid 0 + the ipa claim): the channel CRUD's
    /// unrestricted view.
    fn platform_ctx() -> rushwind_http_binding::ctx::RequestContext {
        let mut c = ctx(0, 1);
        if let Some(claims) = c.claims.as_mut() {
            claims.insert("ipa".into(), serde_json::json!(true));
        }
        c
    }

    /// The tenant-admin ctx (tid 5 + the ita claim): the self-service view.
    fn tenant_ctx() -> rushwind_http_binding::ctx::RequestContext {
        let mut c = ctx(5, 51);
        if let Some(claims) = c.claims.as_mut() {
            claims.insert("ita".into(), serde_json::json!(true));
        }
        c
    }

    async fn plant(db: &sea_orm::DatabaseConnection, name: &str) -> channels::Model {
        channels::ActiveModel {
            tenant_id: Set(Some(0)),
            name: Set(name.into()),
            type_column: Set(Some("EMAIL".into())),
            smtp_host: Set(Some("smtp.example.com".into())),
            smtp_port: Set(Some(465)),
            smtp_tls: Set(Some("SSL".into())),
            status: Set(Some("ON".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> channels::Model {
        channels::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(
        id: i64,
        data: NotificationChannel,
        paths: &[&str],
    ) -> UpdateNotificationChannelRequest {
        UpdateNotificationChannelRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            ..Default::default()
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only name selected, a payload carrying smtp_host/smtp_port must not
    /// move; enabled's column is status, gated as usual.
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = NotificationChannelService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "旧渠道").await;

        svc.update_notification_channel(
            platform_ctx(),
            update_req(
                row.id,
                NotificationChannel {
                    name: Some("新渠道".into()),
                    smtp_host: Some("evil.example.com".into()),
                    smtp_port: Some(25),
                    enabled: Some(false),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name, "新渠道", "masked name lands");
        assert_eq!(
            fresh.smtp_host.as_deref(),
            Some("smtp.example.com"),
            "unmasked smtp_host is not writable through the gate"
        );
        assert_eq!(fresh.smtp_port, Some(465), "unmasked smtp_port untouched");
        assert_eq!(
            fresh.status.as_deref(),
            Some("ON"),
            "unmasked enabled (status column) untouched"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = NotificationChannelService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, "渠道").await;

        // No mask: None leaves the column alone.
        svc.update_notification_channel(
            platform_ctx(),
            UpdateNotificationChannelRequest {
                id: row.id,
                data: Some(NotificationChannel {
                    name: Some("改名".into()),
                    ..Default::default()
                }),
                update_mask: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.smtp_host.as_deref(),
            Some("smtp.example.com"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update_notification_channel(
            platform_ctx(),
            update_req(row.id, NotificationChannel::default(), &["smtp_host"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.smtp_host.is_none(),
            "masked None explicitly clears the column"
        );
    }

    #[test]
    fn settings_write_requires_schema_required_fields() {
        // WECOM_APP: corpId/corpSecret/agentId required
        let ok = r#"{"corpId":"wwe8","corpSecret":"s3cret","agentId":1000002}"#;
        assert!(normalize_settings_for_store("WECOM_APP", ok).is_ok());
        let missing = r#"{"corpId":"wwe8"}"#;
        let err = normalize_settings_for_store("WECOM_APP", missing).unwrap_err();
        assert!(err.message.contains("required"), "{err:?}");
        // Non-EXT channels do not allow settings
        assert!(normalize_settings_for_store("EMAIL", ok).is_err());
        // Broken JSON
        assert!(normalize_settings_for_store("WECOM_APP", "{not json").is_err());
    }

    #[test]
    fn settings_read_masks_sensitive_fields() {
        let store = r#"{"corpId":"wwe8","corpSecret":"s3cret","agentId":1000002}"#;
        let dto = sanitize_settings_for_dto("WECOM_APP", Some(store));
        assert!(dto.contains("wwe8"));
        assert!(!dto.contains("s3cret"), "sensitive must mask: {dto}");
        assert!(dto.contains("\"corpSecret\":\"\""));
        // Non-EXT / empty storage → empty string
        assert_eq!(sanitize_settings_for_dto("EMAIL", Some(store)), "");
        assert_eq!(sanitize_settings_for_dto("WECOM_APP", Some("")), "");
    }

    #[test]
    fn settings_update_merge_keeps_stored_secret_on_empty() {
        let stored = r#"{"corpId":"wwe8","corpSecret":"s3cret","agentId":1000002}"#;
        // Echo form round-trips (corpSecret empty) → keep the stored value
        let incoming = r#"{"corpId":"wwe9","corpSecret":"","agentId":1000003}"#;
        let merged = merge_settings_for_update("WECOM_APP", Some(stored), incoming).unwrap();
        assert!(merged.contains("\"corpId\":\"wwe9\""));
        assert!(
            merged.contains("s3cret"),
            "stored secret must survive: {merged}"
        );
        assert!(merged.contains("1000003"));
        // A non-empty new value → overwrite
        let incoming2 = r#"{"corpSecret":"new-secret"}"#;
        let merged2 = merge_settings_for_update("WECOM_APP", Some(stored), incoming2).unwrap();
        assert!(merged2.contains("new-secret"));
        assert!(!merged2.contains("s3cret"));
    }

    #[test]
    fn registry_has_all_39_schemas_with_proto_codes() {
        let all = channel_schemas::schemas();
        assert_eq!(all.len(), 39);
        // Every schema's type name maps back to a proto Type enum code, and lands in the EXT face
        for s in &all {
            let code = mapping::notification_channel_type_of(&s.r#type)
                .unwrap_or_else(|| panic!("schema type {} missing proto code", s.r#type));
            assert!(code >= 100, "{s:?} should be an EXT code");
            assert!(!s.label.is_empty());
        }
        // Spot-check one declaration for fidelity (the first IM entry)
        let wecom = all.iter().find(|s| s.r#type == "WECOM_APP").unwrap();
        assert_eq!(wecom.group, "IM");
        assert_eq!(wecom.label, "企业微信应用消息");
        assert!(wecom.needs_target);
        assert_eq!(wecom.fields.len(), 4);
        assert!(wecom.fields[1].sensitive);
    }

    // ---- channel tenant-ization ----

    /// A platform EMAIL row is invisible to a tenant admin in every face
    /// (list/get/update/delete/test-send answer without disclosing it),
    /// and the platform view still sees everything.
    #[tokio::test]
    async fn tenant_isolation_over_platform_rows() {
        let state = test_state().await;
        let svc = NotificationChannelService {
            state: state.clone(),
        };
        let row = plant(&state.db, "platform-smtp").await;

        let list = svc
            .list_notification_channel(tenant_ctx(), PagingRequest::default())
            .await
            .unwrap();
        assert_eq!(
            list.total, 0,
            "the tenant list carries none of the platform rows"
        );

        assert!(
            svc.get_notification_channel(
                tenant_ctx(),
                GetNotificationChannelRequest { id: row.id }
            )
            .await
            .is_err(),
            "a foreign row reads as NotFound"
        );
        assert!(
            svc.delete_notification_channel(
                tenant_ctx(),
                DeleteNotificationChannelRequest { id: row.id }
            )
            .await
            .is_err(),
            "a foreign row deletes as NotFound"
        );

        let list = svc
            .list_notification_channel(platform_ctx(), PagingRequest::default())
            .await
            .unwrap();
        assert_eq!(list.total, 1, "the platform view lists everything");
    }

    /// The tenant type boundary: WEBHOOK saves (ownership stamped with
    /// the operator's tenant), EMAIL/SMS refuse as platform-managed; the
    /// platform keeps creating platform-global EMAIL rows.
    #[tokio::test]
    async fn tenant_create_type_boundary_and_stamping() {
        let state = test_state().await;
        let svc = NotificationChannelService {
            state: state.clone(),
        };
        let webhook_type = mapping::notification_channel_type_of("WEBHOOK");
        let email_type = mapping::notification_channel_type_of("EMAIL");
        let sms_type = mapping::notification_channel_type_of("SMS");

        let webhook = svc
            .create_notification_channel(
                tenant_ctx(),
                CreateNotificationChannelRequest {
                    data: Some(NotificationChannel {
                        name: Some("tenant-dingtalk".into()),
                        r#type: webhook_type,
                        webhook_url: Some(
                            "https://oapi.dingtalk.com/robot/send?access_token=x".into(),
                        ),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
            .expect("tenant WEBHOOK saves");
        assert_eq!(
            webhook.tenant_id,
            Some(5),
            "ownership stamps the operator's tenant"
        );

        assert!(
            svc.create_notification_channel(
                tenant_ctx(),
                CreateNotificationChannelRequest {
                    data: Some(NotificationChannel {
                        name: Some("tenant-smtp".into()),
                        r#type: email_type,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "EMAIL is platform-managed"
        );
        assert!(
            svc.create_notification_channel(
                tenant_ctx(),
                CreateNotificationChannelRequest {
                    data: Some(NotificationChannel {
                        name: Some("tenant-sms".into()),
                        r#type: sms_type,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "SMS is platform-managed"
        );

        let platform_row = svc
            .create_notification_channel(
                platform_ctx(),
                CreateNotificationChannelRequest {
                    data: Some(NotificationChannel {
                        name: Some("platform-smtp".into()),
                        r#type: email_type,
                        smtp_host: Some("smtp.example.com".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
            .expect("platform EMAIL saves");
        assert_eq!(
            platform_row.tenant_id,
            Some(0),
            "platform rows land at tenant 0"
        );
    }

    /// A tenant admin cannot flip their own row onto a platform-managed
    /// type; the same flip under the platform ctx passes. An unmasked
    /// update without the type field leaves the type alone.
    #[tokio::test]
    async fn tenant_cannot_flip_type_to_platform_managed() {
        let state = test_state().await;
        let svc = NotificationChannelService {
            state: state.clone(),
        };
        let webhook_type = mapping::notification_channel_type_of("WEBHOOK");
        let email_type = mapping::notification_channel_type_of("EMAIL");

        let row = svc
            .create_notification_channel(
                tenant_ctx(),
                CreateNotificationChannelRequest {
                    data: Some(NotificationChannel {
                        name: Some("tenant-hook".into()),
                        r#type: webhook_type,
                        webhook_url: Some("https://example.com/hook".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert!(
            svc.update_notification_channel(
                tenant_ctx(),
                update_req(
                    row.id.unwrap_or_default(),
                    NotificationChannel {
                        name: Some("renamed".into()),
                        r#type: email_type,
                        ..Default::default()
                    },
                    &["name", "type"],
                ),
            )
            .await
            .is_err(),
            "the tenant's type flip onto EMAIL refuses"
        );

        // No type in the payload: the rename goes through untouched.
        svc.update_notification_channel(
            tenant_ctx(),
            update_req(
                row.id.unwrap_or_default(),
                NotificationChannel {
                    name: Some("renamed".into()),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(&state.db, row.id.unwrap_or_default()).await;
        assert_eq!(fresh.name, "renamed");
        assert_eq!(fresh.type_column.as_deref(), Some("WEBHOOK"));

        // The platform can do the same flip.
        svc.update_notification_channel(
            platform_ctx(),
            update_req(
                row.id.unwrap_or_default(),
                NotificationChannel {
                    r#type: email_type,
                    smtp_host: Some("smtp.example.com".into()),
                    ..Default::default()
                },
                &["type"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(&state.db, row.id.unwrap_or_default()).await;
        assert_eq!(fresh.type_column.as_deref(), Some("EMAIL"));
    }
}
