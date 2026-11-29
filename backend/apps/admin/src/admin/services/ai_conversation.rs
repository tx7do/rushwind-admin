//! AiConversationService — conversation CRUD (reads pinned to the operator; platform users see all).

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, Set};

use crate::admin::data::Viewer;
use crate::admin::state::{db_err, not_found, operator_of, AppState, StatusError};
use crate::proto::ai::service::v1::{
    AiConversation, DeleteAiConversationRequest, GetAiConversationRequest,
    ListAiConversationResponse, UpdateAiConversationRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

fn conv_proto(r: crate::admin::data::sys_ai_conversations::Model) -> AiConversation {
    AiConversation {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        title: r.title,
        provider_id: r.provider_id,
        user_id: Some(r.user_id),
        last_message_at: r
            .last_message_at
            .and_then(crate::admin::state::datetime_to_ts),
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct AiConversationService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::AiConversationServiceHandlers for AiConversationService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListAiConversationResponse, StatusError> {
        let repo = crate::admin::data::repos::AiConversationRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListAiConversationResponse {
            items: rows.into_iter().map(conv_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetAiConversationRequest,
    ) -> Result<AiConversation, StatusError> {
        let repo = crate::admin::data::repos::AiConversationRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::ai::service::v1::get_ai_conversation_request::QueryBy
        );
        let row = repo
            .find_scoped(id)
            .await?
            .ok_or_else(|| not_found("ai conversation"))?;
        Ok(conv_proto(row))
    }

    /// Conversation rename (the title). Field-level update: writes pass the
    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateAiConversationRequest,
    ) -> Result<Empty, StatusError> {
        let _payload = operator_of(&ctx)?;
        let repo = crate::admin::data::repos::AiConversationRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        let row = repo
            .find_scoped(req.id)
            .await?
            .ok_or_else(|| not_found("ai conversation"))?;
        let mut a: crate::admin::data::sys_ai_conversations::ActiveModel = row.into();
        if let Some(data) = &req.data {
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            crate::set_masked!(opt mask, a, title, data.title, |v: &String| Some(v.clone()));
        }
        // The conversation table has no updated_by column; updated_at stamped manually.
        a.updated_at = Set(Some(crate::admin::data::now()));
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteAiConversationRequest,
    ) -> Result<Empty, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::ai::service::v1::delete_ai_conversation_request::QueryBy
        );
        let repo = crate::admin::data::repos::AiConversationRepo::new(
            &self.state.db,
            Viewer::from_ctx(&ctx),
        );
        repo.find_scoped(id)
            .await?
            .ok_or_else(|| not_found("ai conversation"))?;
        // Deleting a conversation cascades its messages (the reference delete-cascade semantics).
        use sea_orm::QueryFilter as _;
        crate::admin::data::sys_ai_messages::Entity::delete_many()
            .filter(crate::admin::data::sys_ai_messages::Column::ConversationId.eq(id))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_ai_conversations::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sys_ai_conversations as convs;
    use crate::proto::gen::services::AiConversationServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::EntityTrait;

    async fn plant(db: &sea_orm::DatabaseConnection, title: &str) -> convs::Model {
        convs::ActiveModel {
            tenant_id: Set(Some(1)),
            title: Set(Some(title.into())),
            provider_id: Set(Some(3)),
            user_id: Set(1),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> convs::Model {
        convs::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: AiConversation, paths: &[&str]) -> UpdateAiConversationRequest {
        UpdateAiConversationRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): a mask
    /// without title leaves any payload title untouched; the column moves
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = AiConversationService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db, "旧标题").await;

        // Mask without title: the rename is stopped at the gate.
        svc.update(
            me,
            update_req(
                row.id,
                AiConversation {
                    title: Some("劫持标题".into()),
                    ..Default::default()
                },
                &["provider_id"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.title.as_deref(),
            Some("旧标题"),
            "unmasked title is not writable through the gate"
        );

        // Mask selecting title: the rename lands.
        svc.update(
            ctx(0, 1),
            update_req(
                row.id,
                AiConversation {
                    title: Some("新标题".into()),
                    ..Default::default()
                },
                &["title"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.title.as_deref(), Some("新标题"), "masked title lands");
    }

    /// Selected + None payload = explicit clear (the field-level clear
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = AiConversationService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db, "旧标题").await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx(0, 1),
            UpdateAiConversationRequest {
                id: row.id,
                data: Some(AiConversation::default()),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.title.as_deref(),
            Some("旧标题"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(
            me,
            update_req(row.id, AiConversation::default(), &["title"]),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.title.is_none(),
            "masked None explicitly clears the column"
        );
    }
}
