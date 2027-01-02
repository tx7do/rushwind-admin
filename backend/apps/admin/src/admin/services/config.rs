//! ConfigService — service layer:
//! key-value platform config CRUD; built-in rows refuse deletion; the
//! value_type INVALID zero-value is skipped on writes.

use std::sync::Arc;

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::admin::mapping;
use crate::admin::state::{
    db_err, not_found, operator_of, require_platform_admin, status_error, AppState, StatusError,
};
use crate::proto::config::service::v1::{
    Config, CreateConfigRequest, DeleteConfigRequest, GetConfigRequest, ListConfigResponse,
    UpdateConfigRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

fn value_type_to_str(v: i32) -> Option<String> {
    // ConfigValueType: INVALID=0 (skipped), STRING=1, BOOL=2, INT=3.
    match v {
        1 => Some("STRING".into()),
        2 => Some("BOOL".into()),
        3 => Some("INT".into()),
        _ => None,
    }
}

/// Unknown rows read as the string variant (1).
fn value_type_to_proto(s: &str) -> i32 {
    mapping::config_value_type_of(s).unwrap_or(1)
}

fn config_proto(r: crate::admin::data::sys_configs::Model) -> Config {
    Config {
        id: Some(r.id),
        name: Some(r.name),
        key: Some(r.key),
        value: r.value,
        value_type: r.value_type.as_deref().map(value_type_to_proto),
        is_built_in: r.is_built_in,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
    }
}

pub struct ConfigService {
    pub state: Arc<AppState>,
}

#[async_trait::async_trait]
impl crate::proto::gen::services::ConfigServiceHandlers for ConfigService {
    async fn list(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListConfigResponse, StatusError> {
        let repo = crate::admin::data::repos::ConfigRepo::new(&self.state.db);
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListConfigResponse {
            items: rows.into_iter().map(config_proto).collect(),
            total: total as i64,
        })
    }

    async fn get(
        &self,
        _ctx: rushwind_http_binding::ctx::RequestContext,
        req: GetConfigRequest,
    ) -> Result<Config, StatusError> {
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::config::service::v1::get_config_request::QueryBy
        );
        let row = crate::admin::data::sys_configs::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("config"))?;
        Ok(config_proto(row))
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateConfigRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "config")?;
        let data = crate::admin::state::require_data(req.data)?;
        let value_type = data.value_type.and_then(value_type_to_str);
        crate::admin::data::sys_configs::ActiveModel {
            name: Set(data.name.unwrap_or_default()),
            key: Set(data.key.unwrap_or_default()),
            value: Set(data.value),
            value_type: Set(value_type.or(Some("STRING".into()))),
            is_built_in: Set(data.is_built_in.or(Some(false))),
            created_by: Set(Some(payload.user_id)),
            created_at: Set(Some(crate::admin::data::now())),
            updated_at: Set(Some(crate::admin::data::now())),
            ..Default::default()
        }
        .insert(&self.state.db)
        .await
        .map_err(db_err)?;
        Ok(Empty {})
    }

    async fn update(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: UpdateConfigRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "config")?;
        let data = crate::admin::state::require_data(req.data)?;
        let key = data.key.clone().unwrap_or_default();
        let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());

        // allow_missing upsert (upsert semantics).
        let existing = if req.allow_missing == Some(true) && !key.is_empty() {
            crate::admin::data::sys_configs::Entity::find()
                .filter(crate::admin::data::sys_configs::Column::Key.eq(key.clone()))
                .one(&self.state.db)
                .await
                .map_err(db_err)?
        } else {
            crate::admin::data::sys_configs::Entity::find_by_id(req.id)
                .one(&self.state.db)
                .await
                .map_err(db_err)?
        };
        let value_type = data.value_type.and_then(value_type_to_str);
        match existing {
            None if req.allow_missing == Some(true) => {
                // The upsert-insert branch ignores update_mask per the contract
                // (the proto comment says the same) and writes every column —
                // the gate only governs the payload write face of existing rows.
                crate::data::sys_configs::ActiveModel {
                    name: Set(data.name.unwrap_or_else(|| key.clone())),
                    key: Set(key),
                    value: Set(data.value),
                    value_type: Set(value_type.or(Some("STRING".into()))),
                    is_built_in: Set(Some(false)),
                    created_by: Set(Some(payload.user_id)),
                    created_at: Set(Some(crate::admin::data::now())),
                    updated_at: Set(Some(crate::admin::data::now())),
                    ..Default::default()
                }
                .insert(&self.state.db)
                .await
                .map_err(db_err)?;
            }
            Some(row) => {
                let mut a: crate::data::sys_configs::ActiveModel = row.into();
                // Field writes pass the update_mask whitelist gate (field-level
                // update semantics; no mask = the legacy full-commit). key is
                // the read anchor and is_built_in the built-in marker — the
                // update face opens neither; value_type's INVALID(0) maps to
                // None and skips the column (the legacy skip semantics); a
                crate::set_masked!(req mask, a, name, data.name, |v: &String| v.clone());
                crate::set_masked!(opt mask, a, value, data.value, |v: &String| Some(
                    v.clone()
                ));
                crate::set_masked!(opt mask, a, value_type, value_type, |v: &String| Some(
                    v.clone()
                ));
                crate::stamp_update!(a, payload.user_id);
                a.update(&self.state.db).await.map_err(db_err)?;
            }
            None => return Err(not_found("config")),
        }
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteConfigRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        require_platform_admin(&payload, "config")?;
        let id = crate::query_by_id!(
            req.query_by,
            crate::proto::config::service::v1::delete_config_request::QueryBy
        );
        let row = crate::admin::data::sys_configs::Entity::find_by_id(id)
            .one(&self.state.db)
            .await
            .map_err(db_err)?;
        // Built-in rows refuse deletion; missing rows delete idempotently.
        let Some(row) = row else {
            return Ok(Empty {});
        };
        if row.is_built_in == Some(true) {
            return Err(status_error(
                "FORBIDDEN",
                "built-in config cannot be deleted",
            ));
        }
        crate::admin::data::sys_configs::Entity::delete_by_id(row.id)
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{ctx_admin, test_state};
    // The handler methods hang off the trait — imported explicitly in the test module.
    use crate::proto::gen::services::ConfigServiceHandlers as _;

    fn data(name: &str, key: &str, value: Option<String>) -> Config {
        Config {
            name: Some(name.into()),
            key: Some(key.into()),
            value,
            value_type: Some(1),
            is_built_in: Some(false),
            ..Default::default()
        }
    }

    async fn first_row(db: &sea_orm::DatabaseConnection) -> crate::data::sys_configs::Model {
        crate::data::sys_configs::Entity::find()
            .one(db)
            .await
            .unwrap()
            .expect("config row")
    }

    /// The update_mask whitelist gate: with only value selected, a payload
    /// carrying name/value_type must not move — a contract-partial payload
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = ConfigService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        svc.create(
            me.clone(),
            CreateConfigRequest {
                data: Some(data("站点名", "site.name", Some("admin".into()))),
            },
        )
        .await
        .unwrap();
        let row = first_row(db).await;

        svc.update(
            me,
            UpdateConfigRequest {
                id: row.id,
                data: Some(Config {
                    name: Some("越权改名".into()),
                    value: Some("新值".into()),
                    value_type: Some(3),
                    ..Default::default()
                }),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["value".into()],
                }),
                allow_missing: None,
            },
        )
        .await
        .unwrap();

        let fresh = first_row(db).await;
        assert_eq!(fresh.value.as_deref(), Some("新值"), "masked field lands");
        assert_eq!(
            fresh.name, "站点名",
            "unmasked name is not writable through the gate"
        );
        assert_eq!(
            fresh.value_type.as_deref(),
            Some("STRING"),
            "unmasked value_type is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = ConfigService {
            state: state.clone(),
        };
        let me = ctx_admin(0, 1, true);
        let db = &state.db;
        svc.create(
            me.clone(),
            CreateConfigRequest {
                data: Some(data("站点名", "site.name", Some("旧值".into()))),
            },
        )
        .await
        .unwrap();
        let row = first_row(db).await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx_admin(0, 1, true),
            UpdateConfigRequest {
                id: row.id,
                data: Some(data("站点名", "site.name", None)),
                update_mask: None,
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = first_row(db).await;
        assert_eq!(
            fresh.value.as_deref(),
            Some("旧值"),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(
            me,
            UpdateConfigRequest {
                id: row.id,
                data: Some(Config {
                    name: Some("站点名".into()),
                    ..Default::default()
                }),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["value".into()],
                }),
                allow_missing: None,
            },
        )
        .await
        .unwrap();
        let fresh = first_row(db).await;
        assert!(
            fresh.value.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(
            fresh.name, "站点名",
            "req column (name None) never cleared by the mask"
        );
    }
}
