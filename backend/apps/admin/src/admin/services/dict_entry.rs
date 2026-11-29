//! DictEntryService — service layer for module

use std::sync::Arc;

use sea_orm::sea_query::Condition;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::admin::state::{db_err, not_found, operator_of, tenant_of, AppState, StatusError};
use crate::proto::dict::service::v1::{
    CreateDictEntryRequest, DeleteDictEntryRequest, DictEntry, ListDictEntryByTypeCodeRequest,
    ListDictEntryByTypeCodeResponse, ListDictEntryResponse, UpdateDictEntryRequest,
};
use crate::proto::pagination::PagingRequest;
use pbjson_types::Empty;

fn dict_entry_proto(r: crate::admin::data::sys_dict_entries::Model) -> DictEntry {
    DictEntry {
        id: Some(r.id),
        tenant_id: r.tenant_id,
        type_id: r.type_id,
        entry_value: r.entry_value,
        numeric_value: r.numeric_value,
        is_enabled: r.is_enabled,
        sort_order: r.sort_order,
        created_by: r.created_by,
        updated_by: r.updated_by,
        deleted_by: r.deleted_by,
        created_at: r.created_at.and_then(crate::admin::state::datetime_to_ts),
        updated_at: r.updated_at.and_then(crate::admin::state::datetime_to_ts),
        deleted_at: r.deleted_at.and_then(crate::admin::state::datetime_to_ts),
        i18n: std::collections::HashMap::new(),
        current_i18n: None,
        tenant_name: None,
    }
}

pub struct DictEntryService {
    pub state: Arc<AppState>,
}

impl DictEntryService {
    /// Field writes go through the update_mask whitelist gate (field-level
    /// update semantics; no mask = the legacy full-commit). type_id is not
    /// open on the update face (the ownership relation never changes after
    fn apply_fields(
        a: &mut crate::data::sys_dict_entries::ActiveModel,
        data: &DictEntry,
        mask: &crate::fieldmask::FieldMask,
    ) {
        crate::set_masked!(opt mask, a, entry_value, data.entry_value, |v: &String| Some(
            v.clone()
        ));
        crate::set_masked!(opt mask, a, numeric_value, data.numeric_value, |v: &i32| Some(
            *v
        ));
        crate::set_masked!(opt mask, a, is_enabled, data.is_enabled, |v: &bool| Some(*v));
        crate::set_masked!(opt mask, a, sort_order, data.sort_order, |v: &u32| Some(*v));
    }
}

#[async_trait::async_trait]
impl crate::proto::gen::services::DictEntryServiceHandlers for DictEntryService {
    async fn list(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: PagingRequest,
    ) -> Result<ListDictEntryResponse, StatusError> {
        let _tid = tenant_of(&ctx);
        let repo = crate::admin::data::repos::DictEntryRepo::new(
            &self.state.db,
            crate::admin::data::Viewer::from_ctx(&ctx),
        );
        let (rows, total) = repo.paged_list(&req).await?;
        Ok(ListDictEntryResponse {
            items: rows.into_iter().map(dict_entry_proto).collect(),
            total: total as i64,
        })
    }

    async fn create(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: CreateDictEntryRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let data = crate::admin::state::require_data(req.data)?;
        crate::admin::data::sys_dict_entries::ActiveModel {
            tenant_id: Set(Some(payload.tenant_id)),
            type_id: Set(data.type_id),
            entry_value: Set(data.entry_value),
            numeric_value: Set(data.numeric_value),
            is_enabled: Set(data.is_enabled.or(Some(true))),
            sort_order: Set(data.sort_order.or(Some(0))),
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
        req: UpdateDictEntryRequest,
    ) -> Result<Empty, StatusError> {
        let payload = operator_of(&ctx)?;
        let row = crate::admin::data::sys_dict_entries::Entity::find_by_id(req.id)
            .filter(crate::admin::data::sys_dict_entries::Column::TenantId.eq(payload.tenant_id))
            .one(&self.state.db)
            .await
            .map_err(db_err)?
            .ok_or_else(|| not_found("dict entry"))?;
        let mut a: crate::admin::data::sys_dict_entries::ActiveModel = row.into();
        if let Some(data) = &req.data {
            let mask = crate::fieldmask::FieldMask::from(req.update_mask.as_ref());
            Self::apply_fields(&mut a, data, &mask);
        }
        crate::stamp_update!(a, payload.user_id);
        a.update(&self.state.db).await.map_err(db_err)?;
        Ok(Empty {})
    }

    async fn delete(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: DeleteDictEntryRequest,
    ) -> Result<Empty, StatusError> {
        let _ = ctx;
        // BatchDelete semantics: entries + their i18n rows.
        crate::admin::data::sys_dict_entry_i18n::Entity::delete_many()
            .filter(crate::admin::data::sys_dict_entry_i18n::Column::EntryId.is_in(req.ids.clone()))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        crate::admin::data::sys_dict_entries::Entity::delete_many()
            .filter(crate::admin::data::sys_dict_entries::Column::Id.is_in(req.ids))
            .exec(&self.state.db)
            .await
            .map_err(db_err)?;
        Ok(Empty {})
    }

    async fn list_by_type_code(
        &self,
        ctx: rushwind_http_binding::ctx::RequestContext,
        req: ListDictEntryByTypeCodeRequest,
    ) -> Result<ListDictEntryByTypeCodeResponse, StatusError> {
        let tid = tenant_of(&ctx);
        let type_row = crate::admin::data::sys_dict_types::Entity::find()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_dict_types::Column::TenantId.eq(tid))
                    .add(
                        crate::admin::data::sys_dict_types::Column::TypeCode
                            .eq(req.type_code.clone()),
                    ),
            )
            .one(&self.state.db)
            .await
            .map_err(db_err)?;
        let Some(type_row) = type_row else {
            return Ok(ListDictEntryByTypeCodeResponse { items: Vec::new() });
        };
        let mut query = crate::admin::data::sys_dict_entries::Entity::find()
            .filter(
                Condition::all()
                    .add(crate::admin::data::sys_dict_entries::Column::TenantId.eq(tid))
                    .add(crate::admin::data::sys_dict_entries::Column::TypeId.eq(type_row.id))
                    .add(crate::admin::data::sys_dict_entries::Column::IsEnabled.eq(true)),
            )
            .order_by_asc(crate::admin::data::sys_dict_entries::Column::SortOrder);
        let _ = &mut query;
        let rows = query.all(&self.state.db).await.map_err(db_err)?;
        Ok(ListDictEntryByTypeCodeResponse {
            items: rows.into_iter().map(dict_entry_proto).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{ctx, test_state};
    // The handler methods hang off the trait — imported explicitly in the test module.
    use crate::proto::gen::services::DictEntryServiceHandlers as _;

    async fn row_by_value(
        db: &sea_orm::DatabaseConnection,
        value: &str,
    ) -> crate::data::sys_dict_entries::Model {
        crate::data::sys_dict_entries::Entity::find()
            .filter(crate::data::sys_dict_entries::Column::EntryValue.eq(value))
            .one(db)
            .await
            .unwrap()
            .expect("entry row")
    }

    /// The update_mask whitelist gate: with only entry_value selected, a
    /// payload carrying numeric_value/sort_order must not move — a
    #[tokio::test]
    async fn mask_gates_unlisted_scalar_fields() {
        let state = test_state().await;
        let svc = DictEntryService {
            state: state.clone(),
        };
        let me = ctx(7, 1);
        let db = &state.db;
        svc.create(
            me.clone(),
            CreateDictEntryRequest {
                data: Some(DictEntry {
                    entry_value: Some("MALE".into()),
                    numeric_value: Some(1),
                    is_enabled: Some(true),
                    sort_order: Some(3),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();
        let row = row_by_value(db, "MALE").await;

        svc.update(
            me,
            UpdateDictEntryRequest {
                id: row.id,
                data: Some(DictEntry {
                    entry_value: Some("FEMALE".into()),
                    numeric_value: Some(999),
                    sort_order: Some(88),
                    ..Default::default()
                }),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["entry_value".into()],
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let fresh = row_by_value(db, "FEMALE").await;
        assert_eq!(
            fresh.entry_value.as_deref(),
            Some("FEMALE"),
            "masked field lands"
        );
        assert_eq!(
            fresh.numeric_value,
            Some(1),
            "unmasked numeric_value is not writable through the gate"
        );
        assert_eq!(
            fresh.sort_order,
            Some(3),
            "unmasked sort_order is not writable through the gate"
        );
        assert_eq!(
            fresh.is_enabled,
            Some(true),
            "unmasked is_enabled is not writable through the gate"
        );
    }

    /// Selected + None payload = explicit clear (the field-level clear
    /// channel); without a mask None still means "leave it" (full-commit
    #[tokio::test]
    async fn masked_none_clears_nullable_column() {
        let state = test_state().await;
        let svc = DictEntryService {
            state: state.clone(),
        };
        let me = ctx(7, 1);
        let db = &state.db;
        svc.create(
            me.clone(),
            CreateDictEntryRequest {
                data: Some(DictEntry {
                    entry_value: Some("PENDING".into()),
                    numeric_value: Some(7),
                    is_enabled: Some(true),
                    sort_order: Some(2),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();
        let row = row_by_value(db, "PENDING").await;

        // No mask: a None payload leaves the column alone.
        svc.update(
            ctx(7, 1),
            UpdateDictEntryRequest {
                id: row.id,
                data: Some(DictEntry {
                    entry_value: Some("PENDING".into()),
                    ..Default::default()
                }),
                update_mask: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let fresh = row_by_value(db, "PENDING").await;
        assert_eq!(
            fresh.numeric_value,
            Some(7),
            "no mask keeps the whole-submit semantics"
        );

        // Selected: None clears the column.
        svc.update(
            me,
            UpdateDictEntryRequest {
                id: row.id,
                data: Some(DictEntry::default()),
                update_mask: Some(pbjson_types::FieldMask {
                    paths: vec!["numeric_value".into()],
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let fresh = row_by_value(db, "PENDING").await;
        assert!(
            fresh.numeric_value.is_none(),
            "masked None explicitly clears the column"
        );
        assert_eq!(
            fresh.sort_order,
            Some(2),
            "unmasked sort_order stays put while clearing"
        );
    }
}
