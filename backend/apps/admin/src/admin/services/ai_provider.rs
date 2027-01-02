//! AiProviderService — LLM provider CRUD. The api_key plaintext stores
//! through the global encryptor (AES-256-GCM, the enc: prefix) and refreshes
//! the redacted hint; on update an empty key = this request does not change
//! the key (hint and has echo as usual), matching the reference service
//! semantics. is_default uniqueness: setting a default clears the other
//! default rows of the same tenant. Field writes go through the update_mask
//! whitelist gate (field-level update semantics; no mask = the legacy

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::state::{db_err, not_found, operator_of, require_data, AppState, StatusError};
use crate::proto::ai::service::v1::{
    AiProvider, CreateAiProviderRequest, DeleteAiProviderRequest, GetAiProviderRequest,
    ListAiProviderResponse, UpdateAiProviderRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

/// ModelType proto enum ↔ ent column values (verbatim with the reference enum names).
fn model_type_str(v: i32) -> Option<&'static str> {
    Some(match v {
        1 => "OPENAI",
        2 => "AZURE_OPENAI",
        3 => "OLLAMA",
        4 => "OPENAI_COMPATIBLE",
        5 => "MOONSHOT",
        6 => "ZHIPU_AI",
        7 => "QWEN",
        8 => "DEEPSEEK",
        _ => return None,
    })
}

fn model_type_proto(s: &str) -> i32 {
    match s {
        "OPENAI" => 1,
        "AZURE_OPENAI" => 2,
        "OLLAMA" => 3,
        "OPENAI_COMPATIBLE" => 4,
        "MOONSHOT" => 5,
        "ZHIPU_AI" => 6,
        "QWEN" => 7,
        "DEEPSEEK" => 8,
        _ => 0,
    }
}

fn hint_of(key: &str) -> String {
    let t = key.trim();
    if t.is_empty() {
        return String::new();
    }
    match t.len() {
        n if n <= 8 => format!("sk-***{t}"),
        _ => format!("sk-***{}", &t[t.len() - 4..]),
    }
}

fn provider_proto(r: crate::admin::data::sys_ai_providers::Model) -> AiProvider {
    AiProvider {
        id: Some(r.id),
        name: r.name,
        model_type: r.model_type.as_deref().map(model_type_proto),
        model_name: r.model_name,
        base_url: r.base_url,
        organization: r.organization,
        // The api_key plaintext never leaves the store (the proto field only carries the write payload); the hint echoes.
        api_key: String::new().into(),
        api_key_hint: r.api_key_hint,
        local_host: r.local_host,
        local_port: r.local_port,
        timeout_seconds: r.timeout_seconds,
        system_prompt: r.system_prompt,
        is_default: r.is_default,
        remark: r.remark,
        is_enabled: r.is_enabled,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

/// Field writes go through the update_mask whitelist gate (field-level
fn apply_fields(
    a: &mut crate::data::sys_ai_providers::ActiveModel,
    data: &AiProvider,
    mask: &crate::fieldmask::FieldMask,
) {
    crate::set_masked!(opt mask, a, name, data.name, |v: &String| Some(v.clone()));
    if mask.touches("model_type") {
        if let Some(v) = data.model_type.and_then(model_type_str) {
            a.model_type = Set(Some(v.into()));
        }
    }
    crate::set_masked!(opt mask, a, model_name, data.model_name, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, base_url, data.base_url, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, organization, data.organization, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, local_host, data.local_host, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, local_port, data.local_port, |v: &i32| Some(*v));
    crate::set_masked!(opt mask, a, timeout_seconds, data.timeout_seconds, |v: &i32| Some(
        *v
    ));
    crate::set_masked!(opt mask, a, system_prompt, data.system_prompt, |v: &String| Some(
        v.clone()
    ));
    crate::set_masked!(opt mask, a, is_default, data.is_default, |v: &bool| Some(*v));
    crate::set_masked!(opt mask, a, remark, data.remark, |v: &String| Some(v.clone()));
    crate::set_masked!(opt mask, a, is_enabled, data.is_enabled, |v: &bool| Some(*v));
    // A non-empty api_key plaintext → encrypt-store + hint refresh; empty =
    if mask.touches("api_key") {
        if let Some(k) = data
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            a.api_key = Set(Some(crate::crypto::encrypt_if_needed(k)));
            a.api_key_hint = Set(Some(hint_of(k)));
        }
    }
}

pub struct AiProviderService {
    pub state: Arc<AppState>,
}

impl AiProviderService {
    async fn clear_other_defaults(&self, tenant_id: i64, keep_id: i64) -> Result<(), StatusError> {
        let rows = crate::admin::data::sys_ai_providers::Entity::find()
            .filter(
                sea_orm::Condition::all()
                    .add(crate::admin::data::sys_ai_providers::Column::TenantId.eq(tenant_id))
                    .add(crate::admin::data::sys_ai_providers::Column::IsDefault.eq(true)),
            )
            .all(&self.state.db)
            .await
            .map_err(db_err)?;
        for row in rows {
            if row.id == keep_id {
                continue;
            }
            let mut a: crate::admin::data::sys_ai_providers::ActiveModel = row.into();
            a.is_default = Set(Some(false));
            a.update(&self.state.db).await.map_err(db_err)?;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::AiProviderServiceHandlers for AiProviderService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListAiProviderResponse, StatusError> {
        let repo = crate::admin::data::repos::AiProviderRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListAiProviderResponse {
            items: rows.into_iter().map(provider_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetAiProviderRequest,
    ) -> Result<AiProvider, StatusError> {
        let repo = crate::admin::data::repos::AiProviderRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::ai::service::v1::get_ai_provider_request::QueryBy
        );
        let row = repo
            .find_scoped(id)
            .await?
            .ok_or_else(|| not_found("ai provider"))?;
        Ok(provider_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateAiProviderRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let _repo =
            crate::data::repos::AiProviderRepo::new(&self.state.db, crate::data::from_ctx(&ctx));
        let mut a = crate::data::sys_ai_providers::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        };
        // No mask passes all: api_key's encrypt-store/hint refresh happens uniformly in apply_fields.
        apply_fields(&mut a, &data, &crate::fieldmask::FieldMask::unmasked());
        crate::ensure_default!(a, is_enabled, true);
        let inserted = a.insert(&self.state.db).await.map_err(db_err)?;
        if inserted.is_default == Some(true) {
            self.clear_other_defaults(payload.tenant_id, inserted.id as i64)
                .await?;
        }
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateAiProviderRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = require_data(req.data)?;
        let repo = crate::admin::data::repos::AiProviderRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        let row = repo
            .find_scoped(req.id)
            .await?
            .ok_or_else(|| not_found("ai provider"))?;
        let mut a: crate::data::sys_ai_providers::ActiveModel = row.into();
        // Field-level update: fields outside the mask whitelist stay put (no
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
        apply_fields(&mut a, &data, &mask);
        crate::stamp_update!(a, payload.user_id);
        a.updated_at = Set(Some(crate::admin::data::now()));
        let is_default = a.is_default.clone().unwrap() == Some(true);
        a.update(&self.state.db).await.map_err(db_err)?;
        if is_default {
            self.clear_other_defaults(payload.tenant_id, req.id).await?;
        }
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteAiProviderRequest,
    ) -> Result<Empty, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::ai::service::v1::delete_ai_provider_request::QueryBy
        );
        let repo = crate::admin::data::repos::AiProviderRepo::new(
            &self.state.db,
            crate::data::from_ctx(&ctx),
        );
        repo.find_scoped(id)
            .await?
            .ok_or_else(|| not_found("ai provider"))?;
        crate::admin::data::sys_ai_providers::Entity::delete_by_id(id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_hint_masks_tail_and_keeps_short_keys() {
        // A long key: the trailing 4
        assert_eq!(hint_of("sk-abcdefghijklmnop"), "sk-***mnop");
        // A short key (≤8): shown whole (nothing to mask)
        assert_eq!(hint_of("abc12345"), "sk-***abc12345");
        // Whitespace normalized
        assert_eq!(hint_of("  xyz  "), "sk-***xyz");
        assert_eq!(hint_of(""), "");
        assert_eq!(hint_of("   "), "");
    }

    #[test]
    fn model_type_maps_round_trip_across_the_enum() {
        // All 8 enum values round-trip both ways; unknown → None lands 0
        for (i, name) in [
            (1, "OPENAI"),
            (2, "AZURE_OPENAI"),
            (3, "OLLAMA"),
            (4, "OPENAI_COMPATIBLE"),
            (5, "MOONSHOT"),
            (6, "ZHIPU_AI"),
            (7, "QWEN"),
            (8, "DEEPSEEK"),
        ] {
            assert_eq!(model_type_str(i), Some(name), "proto {i}");
            assert_eq!(model_type_proto(name), i, "ent {name}");
        }
        assert_eq!(model_type_str(0), None);
        assert_eq!(model_type_str(99), None);
        assert_eq!(model_type_proto("UNKNOWN"), 0);
    }

    // ---- the update_mask gate (sqlite in-memory db through the real handlers) ----

    use crate::data::sys_ai_providers as providers;
    use crate::proto::gen::services::AiProviderServiceHandlers as _;
    use crate::testsupport::{ctx, test_state};
    use sea_orm::EntityTrait;

    async fn plant(db: &sea_orm::DatabaseConnection) -> providers::Model {
        providers::ActiveModel {
            tenant_id: Set(Some(1)),
            name: Set(Some("deepseek".into())),
            model_type: Set(Some("OPENAI".into())),
            base_url: Set(Some("https://api.deepseek.com/v1".into())),
            remark: Set(Some("旧备注".into())),
            is_enabled: Set(Some(true)),
            api_key: Set(Some("enc:old-key".into())),
            api_key_hint: Set(Some("sk-***old".into())),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap()
    }

    async fn row_by_id(db: &sea_orm::DatabaseConnection, id: i64) -> providers::Model {
        providers::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    fn update_req(id: i64, data: AiProvider, paths: &[&str]) -> UpdateAiProviderRequest {
        UpdateAiProviderRequest {
            id,
            data: Some(data),
            update_mask: Some(pbjson_types::FieldMask {
                paths: paths.iter().map(|s| s.to_string()).collect(),
            }),
            allow_missing: None,
        }
    }

    /// The update_mask whitelist gate (field-level update semantics): with
    /// only name selected, a payload carrying remark/is_enabled/model_type
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = AiProviderService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db).await;

        svc.update(
            me,
            update_req(
                row.id,
                AiProvider {
                    name: Some("新名".into()),
                    remark: Some("劫持".into()),
                    is_enabled: Some(false),
                    model_type: Some(3), // OLLAMA — unselected, must not make the list
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();

        let fresh = row_by_id(db, row.id).await;
        assert_eq!(fresh.name.as_deref(), Some("新名"), "masked field lands");
        assert_eq!(
            fresh.remark.as_deref(),
            Some("旧备注"),
            "unmasked remark is not writable through the gate"
        );
        assert_eq!(
            fresh.is_enabled,
            Some(true),
            "unmasked is_enabled is not writable through the gate"
        );
        assert_eq!(
            fresh.model_type.as_deref(),
            Some("OPENAI"),
            "unmasked model_type is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = AiProviderService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db).await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx(0, 1),
            UpdateAiProviderRequest {
                id: row.id,
                data: Some(AiProvider {
                    name: Some("改名".into()),
                    ..Default::default()
                }),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.remark.as_deref(),
            Some("旧备注"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(me, update_req(row.id, AiProvider::default(), &["remark"]))
            .await
            .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert!(
            fresh.remark.is_none(),
            "masked None explicitly clears the column"
        );
    }

    /// The api_key write face passes the gate too: with the mask unselected,
    #[tokio::test]
    async fn api_key_write_respects_the_mask() {
        let state = test_state().await;
        let svc = AiProviderService {
            state: state.clone(),
        };
        let me = ctx(0, 1);
        let db = &state.db;
        let row = plant(db).await;

        // Unselected: the new key does not store.
        svc.update(
            ctx(0, 1),
            update_req(
                row.id,
                AiProvider {
                    api_key: Some("sk-new-secret".into()),
                    ..Default::default()
                },
                &["name"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.api_key.as_deref(),
            Some("enc:old-key"),
            "unmasked api_key never lands"
        );
        assert_eq!(fresh.api_key_hint.as_deref(), Some("sk-***old"));

        // Selected and non-empty: encrypt-store + hint refresh.
        svc.update(
            me,
            update_req(
                row.id,
                AiProvider {
                    api_key: Some("sk-new-secret".into()),
                    ..Default::default()
                },
                &["api_key"],
            ),
        )
        .await
        .unwrap();
        let fresh = row_by_id(db, row.id).await;
        assert_eq!(
            fresh.api_key.as_deref(),
            Some("sk-new-secret"),
            "masked non-empty key lands (plaintext without the encryptor)"
        );
        assert_eq!(
            fresh.api_key_hint.as_deref(),
            Some("sk-***cret"),
            "hint refreshes to the new tail"
        );
    }
}
