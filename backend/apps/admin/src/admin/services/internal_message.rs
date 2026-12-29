//! InternalMessageService — tenant messages: send (with the SSE
//! recipient fan-out), list/get/update/delete, and revoke with the
//! recipient cascade.

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, require_tenant_or_platform_admin, status_error, tenant_of,
    AppState, StatusError,
};
use crate::proto::internal_message::service::v1::{
    GetInternalMessageRequest, InternalMessage, ListInternalMessageResponse, RevokeMessageRequest,
    SendMessageRequest, SendMessageResponse, UpdateInternalMessageRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

/// Unknown rows read as DRAFT.
fn message_status_to_proto(s: &str) -> i32 {
    mapping::internal_message_status_of(s).unwrap_or(0)
}

fn message_proto(r: crate::admin::data::internal_messages::Model) -> InternalMessage {
    InternalMessage {
        id: Some(r.id),
        title: r.title,
        content: r.content,
        status: r.status.as_deref().map(message_status_to_proto),
        r#type: r
            .type_column
            .as_deref()
            .map(|s| mapping::internal_message_type_of(s).unwrap_or(0)),
        sender_id: r.sender_id,
        sender_name: None,
        category_id: r.category_id,
        category_name: None,
        tenant_id: r.tenant_id,
        tenant_name: None,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Category-name backfill (the reference enrichRelations CategoryName face; best-effort).
async fn bind_category_names(state: &AppState, items: &mut [InternalMessage]) {
    let ids: std::collections::BTreeSet<i64> = items.iter().filter_map(|m| m.category_id).collect();
    if ids.is_empty() {
        return;
    }
    let categories: std::collections::HashMap<i64, String> =
        crate::admin::data::internal_message_categories::Entity::find()
            .filter(crate::admin::data::internal_message_categories::Column::Id.is_in(ids))
            .all(&state.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect();
    for m in items {
        if let Some(cid) = m.category_id {
            m.category_name = categories.get(&cid).cloned();
        }
    }
}

pub struct InternalMessageService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::InternalMessageServiceHandlers for InternalMessageService {
    async fn list_message(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListInternalMessageResponse, StatusError> {
        // Message management is an admin face; recipients read their inbox
        // through the recipient service instead.
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "internal message management")?;
        let repo = crate::admin::data::repos::InternalMessageRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(tenant_of(&ctx), &req).await?;
        let mut items: Vec<InternalMessage> = rows.into_iter().map(message_proto).collect();
        bind_category_names(&self.state, &mut items).await;
        Ok(ListInternalMessageResponse {
            items,
            total: total as i64,
        })
    }

    async fn get_message(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetInternalMessageRequest,
    ) -> Result<InternalMessage, StatusError> {
        let payload = operator_of(&ctx)?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::internal_message::service::v1::get_internal_message_request::QueryBy
        );
        let mut query = crate::admin::data::internal_messages::Entity::find_by_id(id);
        if payload.tenant_id > 0 {
            query = query.filter(
                crate::admin::data::internal_messages::Column::TenantId.eq(payload.tenant_id),
            );
        }
        let row = query
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("internal message"))?;
        // Object-level access: admins and the sender pass; the recipient
        // passes too (the inbox detail page reads the message body here).
        let admin =
            payload.is_platform_admin == Some(true) || payload.is_tenant_admin == Some(true);
        let sender = row.created_by == Some(payload.user_id);
        if !admin && !sender {
            let recipient = crate::admin::data::internal_message_recipients::Entity::find()
                .filter(
                    sea_orm::sea_query::Condition::all()
                        .add(crate::admin::data::internal_message_recipients::Column::MessageId.eq(row.id))
                        .add(crate::admin::data::internal_message_recipients::Column::RecipientUserId.eq(payload.user_id)),
                )
                .one(&self.state.db)
                .await
                .map_err(db_err)?;
            if recipient.is_none() {
                return Err(status_error(
                    "FORBIDDEN",
                    format!("message [{id}] is not accessible to this user"),
                ));
            }
        }
        let mut message = message_proto(row);
        bind_category_names(&self.state, std::slice::from_mut(&mut message)).await;
        Ok(message)
    }

    async fn update_message(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateInternalMessageRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "internal message management")?;
        let row = crate::admin::data::internal_messages::Entity::find_by_id(req.id)
            .filter(crate::admin::data::internal_messages::Column::TenantId.eq(payload.tenant_id))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("internal message"))?;
        let mut a: crate::admin::data::internal_messages::ActiveModel = row.into();
        if let Some(data) = &req.data {
            // Field writes go through the update_mask whitelist gate (field-level
            // update semantics; no mask = the legacy if-let-Some full-commit).
            // Selected + None payload = explicit clear of the nullable columns;
            // an unmasked None leaves the column alone.
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            crate::set_masked!(opt mask, a, title, data.title, |v: &String| Some(
                v.clone()
            ));
            crate::set_masked!(opt mask, a, content, data.content, |v: &String| Some(
                v.clone()
            ));
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete_message(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: crate::proto::internal_message::service::v1::DeleteInternalMessageRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "internal message management")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::internal_message::service::v1::delete_internal_message_request::QueryBy
        );
        let row = crate::admin::data::internal_messages::Entity::find_by_id(id)
            .filter(crate::admin::data::internal_messages::Column::TenantId.eq(payload.tenant_id))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("internal message"))?;
        // Transactional cascade of recipients (DeleteMessageWithRecipients).
        crate::admin::data::internal_message_recipients::Entity::delete_many()
            .filter(crate::admin::data::internal_message_recipients::Column::MessageId.eq(row.id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::internal_messages::Entity::delete_by_id(row.id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    async fn send_message(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: SendMessageRequest,
    ) -> Result<SendMessageResponse, StatusError> {
        let payload = operator_of(&ctx)?;
        require_tenant_or_platform_admin(&payload, "internal message management")?;
        let type_str = match req.r#type {
            1 => "PRIVATE",
            2 => "GROUP",
            _ => "NOTIFICATION",
        };
        let message = crate::admin::data::internal_messages::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            title: Set(req.title.clone()),
            content: Set(Some(req.content.clone())),
            sender_id: Set(Some(payload.user_id)),
            category_id: Set(req.category_id),
            status: Set(Some("PUBLISHED".into())),
            type_column: Set(Some(type_str.into())),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;

        // The audience with its per-recipient facts: the recipient's OWN
        // tenant stamps the row (a platform announcement must be readable
        // in tenant inboxes — operator stamping would bury the rows in
        // tenant 0), and the preference decides mute/quiet per user.
        // A platform (tenant 0) broadcast fans platform-wide: every user,
        // not only the platform's own rows.
        let audience: Vec<crate::admin::data::sys_users::Model> = if !req.target_user_ids.is_empty()
        {
            crate::admin::data::sys_users::Entity::find()
                .filter(
                    crate::admin::data::sys_users::Column::Id.is_in(req.target_user_ids.to_vec()),
                )
                .all(&self.state.db)
                .await
                .map_err(db_err)?
        } else if let Some(uid) = req.recipient_user_id {
            crate::admin::data::sys_users::Entity::find_by_id(uid)
                .one(&self.state.db)
                .await
                .map_err(db_err)?
                .into_iter()
                .collect()
        } else if req.target_all == Some(true) {
            let mut q = crate::admin::data::sys_users::Entity::find();
            if payload.tenant_id != 0 {
                q = q.filter(crate::admin::data::sys_users::Column::TenantId.eq(payload.tenant_id));
            }
            q.all(&self.state.db).await.map_err(db_err)?
        } else {
            Vec::new()
        };

        // Preferences for the audience (fail-open: a read failure or a
        // missing row means "no preference" — muted rows deliver, quiet
        // rows push).
        let pref_rows: std::collections::HashMap<
            i64,
            crate::admin::data::sys_notification_preferences::Model,
        > = if audience.is_empty() {
            Default::default()
        } else {
            crate::admin::data::sys_notification_preferences::Entity::find()
                .filter(
                    crate::admin::data::sys_notification_preferences::Column::UserId
                        .is_in(audience.iter().map(|u| u.id).collect::<Vec<_>>()),
                )
                .all(&self.state.db)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.user_id, p))
                .collect()
        };
        let now = crate::admin::data::now();
        let local_time = now.naive_local().time();
        let received_at = crate::admin::state::datetime_to_ts(now);
        let category_id = req.category_id.unwrap_or(0);
        let mut total = 0usize;
        for user in &audience {
            let pref = pref_rows.get(&user.id);
            if let Some(pref) = pref {
                // A muted category row skips entirely: no row, no push
                // (category mute is a subscription withdrawal, not a
                // timing preference).
                if category_id != 0 {
                    let muted = pref
                        .muted_category_ids
                        .as_ref()
                        .and_then(|j| j.as_array().cloned())
                        .map(|arr| {
                            arr.iter()
                                .any(|v| v.as_i64().map(|id| id == category_id).unwrap_or(false))
                        })
                        .unwrap_or(false);
                    if muted {
                        continue;
                    }
                }
            }
            // Row stamping: the recipient's own tenant; a user row that
            // somehow carries no tenant under a tenant broadcaster falls
            // back to the broadcaster (a row at 0 would be unreadable).
            let mut row_tenant = user.tenant_id.unwrap_or(0);
            if row_tenant == 0 && payload.tenant_id != 0 {
                tracing::warn!(
                    target: "rushwind.admin.notify",
                    message_id = message.id,
                    recipient_user_id = user.id,
                    broadcaster_tenant = payload.tenant_id,
                    "broadcast recipient carries no tenant, labeled with broadcaster tenant"
                );
                row_tenant = payload.tenant_id;
            }
            crate::admin::data::internal_message_recipients::ActiveModel {
                tenant_id: Set(Some(row_tenant)),
                message_id: Set(Some(message.id)),
                recipient_user_id: Set(Some(user.id)),
                status: Set(Some("RECEIVED".into())),
                received_at: Set(Some(now)),
                created_by: Set(Some(payload.user_id)),
                created_at: Set(Some(now)),
                updated_at: Set(Some(now)),
                ..Default::default()
            }
            .insert(&self.state.db)
            .await
            .map_err(db_err)?;
            total += 1;
            // Quiet hours suppress the realtime push only.
            let quiet = pref.map(|p| {
                crate::admin::services::notification_preference::in_quiet_window(
                    &crate::admin::services::notification_preference::QuietWindow {
                        enabled: p.quiet_enabled.unwrap_or(false),
                        start_minute: p.quiet_start_minute.unwrap_or(1320),
                        end_minute: p.quiet_end_minute.unwrap_or(480),
                    },
                    local_time,
                )
            });
            if quiet.unwrap_or(false) {
                continue;
            }
            crate::admin::server::sse::publish_recipient(
                &self.state.hub,
                &crate::admin::server::sse::NotificationPayload {
                    id: message.id,
                    message_id: message.id,
                    recipient_user_id: user.id,
                    title: req.title.clone().unwrap_or_default(),
                    content: req.content.clone(),
                    received_at,
                },
            );
        }

        tracing::info!(
            target: "rushwind.admin.notify",
            message_id = message.id,
            recipients = total,
            "message sent"
        );

        // A platform-level broadcast forwards to the subscription
        // audiences (EMAIL/WEBHOOK supplementary lists across tenants);
        // a tenant-level broadcast deliberately does not — an intra-
        // tenant announcement has no business ringing other tenants'
        // lists.
        if payload.tenant_id == 0 {
            crate::admin::services::notification_dispatch::dispatch_to_subscribers(
                &self.state,
                "INTERNAL_MESSAGE",
                req.title.as_deref().unwrap_or(""),
                &req.content,
                message.id,
            )
            .await;
        }
        Ok(SendMessageResponse {
            message_id: message.id,
        })
    }

    async fn revoke_message(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: RevokeMessageRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        // The tenant predicate rides only for tenant viewers (the same
        // shape as go-crud's TenantPrivacy: a platform viewer passes
        // all tenants — that is exactly the exemption door the
        // creator gate below grants); a foreign tenant answers
        // NotFound, never FORBIDDEN.
        let mut query = crate::admin::data::internal_messages::Entity::find_by_id(req.message_id);
        if payload.tenant_id > 0 {
            use crate::admin::data::internal_messages::Column;
            query = query.filter(Column::TenantId.eq(payload.tenant_id));
        }
        let row = query
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("internal message"))?;
        // Revocation is the sender's semantics, gated at the object
        // level: admins (platform or tenant) and the message's creator
        // may revoke it (global and per-user revocation alike); any
        // other tenant user is rejected. Before this gate the whole
        // path hung on route permissions and the tenant gate, so any
        // tenant user holding the revoke permission could revoke
        // someone else's message. The tenant predicate on the load
        // doubles as the cross-tenant existence probe: a foreign
        // message answers NotFound, never FORBIDDEN.
        let admin =
            payload.is_platform_admin == Some(true) || payload.is_tenant_admin == Some(true);
        if !admin && row.created_by != Some(payload.user_id) {
            return Err(status_error(
                "FORBIDDEN",
                "only the sender can revoke this message",
            ));
        }
        crate::admin::data::internal_message_recipients::Entity::delete_many()
            .filter(crate::admin::data::internal_message_recipients::Column::MessageId.eq(row.id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        let mut a: crate::admin::data::internal_messages::ActiveModel = row.into();
        a.status = Set(Some("REVOKED".into()));
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::internal_messages as messages;
    use crate::proto::gen::services::InternalMessageServiceHandlers as _;
    use crate::testsupport::{ctx_admin, test_state};
    use sea_orm::EntityTrait;

    async fn plant(
        db: &sea_orm::DatabaseConnection,
        tenant: i64,
        title: &str,
        content: &str,
    ) -> messages::Model {
        messages::ActiveModel {
            tenant_id: Set(Some(tenant)),
            title: Set(Some(title.into())),
            content: Set(Some(content.into())),
            status: Set(Some("PUBLISHED".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> messages::Model {
        messages::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: InternalMessage, paths: &[&str]) -> UpdateInternalMessageRequest {
        UpdateInternalMessageRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            ..Default::default()
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only title selected, a payload carrying content must not move — a
    /// partial submission no longer miswrites unselected columns.
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = InternalMessageService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, 1, "旧标题", "旧内容").await;

        svc.update_message(
            ctx_admin(1, 9, false),
            update_req(
                row.id,
                InternalMessage {
                    title: Some("新标题".into()),
                    content: Some("越权内容".into()),
                    ..Default::default()
                },
                &["title"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.title.as_deref(), Some("新标题"), "masked title lands");
        assert_eq!(
            fresh.content.as_deref(),
            Some("旧内容"),
            "unmasked content is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    /// semantics never regress).
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = InternalMessageService {
            state: state.clone(),
        };
        let db = &state.db;
        let row = plant(db, 1, "标题", "正文").await;

        // No mask: None leaves the column alone.
        svc.update_message(
            ctx_admin(1, 9, false),
            UpdateInternalMessageRequest {
                id: row.id,
                data: Some(InternalMessage {
                    title: Some("换个标题".into()),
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
            fresh.content.as_deref(),
            Some("正文"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update_message(
            ctx_admin(1, 9, false),
            update_req(row.id, InternalMessage::default(), &["content"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.content.is_none(),
            "masked None explicitly clears the column"
        );
    }

    /// Category-name backfill (the reference enrichRelations CategoryName face) — previously hard-coded None.
    #[tokio::test]
    async fn get_message_backfills_category_name() {
        let state = test_state().await;
        let svc = InternalMessageService {
            state: state.clone(),
        };
        let db = &state.db;
        let category = crate::admin::data::internal_message_categories::ActiveModel {
            name: Set("通知类".into()),
            code: Set("notice".into()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
        let row = messages::ActiveModel {
            tenant_id: Set(Some(1)),
            title: Set(Some("带分类".into())),
            content: Set(Some("正文".into())),
            status: Set(Some("PUBLISHED".into())),
            category_id: Set(Some(category.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();

        let m = svc
            .get_message(
                ctx_admin(1, 9, false),
                crate::proto::internal_message::service::v1::GetInternalMessageRequest {
                    view_mask: None,
                    query_by: Some(
                        crate::proto::internal_message::service::v1::get_internal_message_request::QueryBy::Id(
                            row.id,
                        ),
                    ),
                },
            )
            .await
            .unwrap();
        assert_eq!(m.category_name.as_deref(), Some("通知类"));
    }

    /// Revocation is the sender's semantics (the object-level gate): in
    /// a tenant only the message creator may revoke; the platform view
    /// (tid 0) is exempt.
    #[tokio::test]
    async fn revoke_is_creator_only_inside_a_tenant() {
        let state = test_state().await;
        let svc = InternalMessageService {
            state: state.clone(),
        };
        // The creator (tenant 5, uid 51) sends; a tenant colleague
        // (uid 52) fails to revoke; the creator succeeds; a platform
        // admin revokes another creator's message freely.
        let mut creator = crate::testsupport::ctx(5, 51);
        if let Some(claims) = creator.claims.as_mut() {
            claims.insert("ita".into(), serde_json::json!(true));
        }
        let req = SendMessageRequest {
            title: Some("announcement".into()),
            content: "body".into(),
            recipient_user_id: Some(52),
            ..Default::default()
        };
        let sent = svc.send_message(creator.clone(), req).await.unwrap();

        let colleague = crate::testsupport::ctx_user(5, 52);
        assert!(
            svc.revoke_message(
                colleague,
                RevokeMessageRequest {
                    message_id: sent.message_id,
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "a non-creator tenant user cannot revoke"
        );

        svc.revoke_message(
            creator,
            RevokeMessageRequest {
                message_id: sent.message_id,
                ..Default::default()
            },
        )
        .await
        .expect("the creator revokes their own message");

        // The platform view revokes someone else's message without the
        // creator gate.
        let mut platform = crate::testsupport::ctx(0, 1);
        if let Some(claims) = platform.claims.as_mut() {
            claims.insert("ipa".into(), serde_json::json!(true));
        }
        let sent2 = svc
            .send_message(
                crate::testsupport::ctx_admin(5, 51, false),
                SendMessageRequest {
                    title: Some("second".into()),
                    content: "body".into(),
                    recipient_user_id: Some(52),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        svc.revoke_message(
            platform,
            RevokeMessageRequest {
                message_id: sent2.message_id,
                ..Default::default()
            },
        )
        .await
        .expect("the platform view is exempt from the creator gate");
    }
}
