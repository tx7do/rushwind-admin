//! Service-layer boilerplate macros shared across the per-service
//! files — and exported for the business modules: a downstream module
//! crate implements its services against the same helpers (see
//! `business/module-template` for the consumer face).

/// The Id-only `query_by` extraction: returns the id, or fails with the
/// shared `query_by required` rejection for every other shape. The path
/// is the request's nested `QueryBy` enum.
#[macro_export]
macro_rules! query_by_id {
    ($query_by:expr, $($seg:ident)::+) => {
        match $query_by {
            Some($($seg)::+::Id(id)) => id,
            _ => return Err($crate::state::status_error("BAD_REQUEST", "query_by required")),
        }
    };
}

/// Stamp the editor columns on an update path: `updated_by` moves to
/// the operator and `updated_at` to now — always together.
#[macro_export]
macro_rules! stamp_update {
    ($model:expr, $user:expr) => {
        $model.updated_by = sea_orm::Set(Some($user));
        $model.updated_at = sea_orm::Set(Some($crate::data::now()));
    };
}

/// The create-path default fallback: fills a default when the field is
/// absent from the payload. Replaces the `a.field.clone().unwrap().is_none()`
/// idiom — that unwrap panics on NotSet (where `set_masked!(opt …)` lands
/// with no mask + an omitted payload), exploding exactly on the intended
/// "absent means default" path; this macro treats NotSet/Set(None)/
#[macro_export]
macro_rules! ensure_default {
    ($model:expr, $field:ident, $value:expr) => {
        if matches!(
            $model.$field,
            sea_orm::ActiveValue::NotSet
                | sea_orm::ActiveValue::Set(None)
                | sea_orm::ActiveValue::Unchanged(None)
        ) {
            $model.$field = sea_orm::Set(Some($value));
        }
    };
}

/// Field writes under the update_mask whitelist gate (the
/// `fieldmask::FieldMask` partner — the unified implementation of
///
/// - `opt` form for nullable columns: selected + Some payload →
///   `Set(map(v))`; selected + None payload → explicit `Set(None)` clear
///   (the clear channel); an unselected None leaves the column alone (the
/// - `req` form for NOT NULL columns: selected + Some payload →
///   `Set(map(v))`; None never writes (no clear semantics).
///
/// `$map` converts the proto value into the column value (identity
/// `v.clone()`, enum mapping, type conversion — all fine); the field name
/// defaults to `stringify!($field)`, and `opt_named`/`req_named` give the
/// name explicitly when the column differs from the wire name (e.g.
#[macro_export]
macro_rules! set_masked {
    (opt $mask:expr, $model:expr, $field:ident, $value:expr, $map:expr) => {
        $crate::set_masked!(opt_named $mask, $model, $field, stringify!($field), $value, $map)
    };
    (opt_named $mask:expr, $model:expr, $field:ident, $name:expr, $value:expr, $map:expr) => {
        if $mask.touches($name) {
            match &$value {
                Some(v) => $model.$field = sea_orm::Set($map(v)),
                None => {
                    if !$mask.unrestricted() {
                        $model.$field = sea_orm::Set(None);
                    }
                }
            }
        }
    };
    (req $mask:expr, $model:expr, $field:ident, $value:expr, $map:expr) => {
        $crate::set_masked!(req_named $mask, $model, $field, stringify!($field), $value, $map)
    };
    (req_named $mask:expr, $model:expr, $field:ident, $name:expr, $value:expr, $map:expr) => {
        if $mask.touches($name) {
            if let Some(v) = &$value {
                $model.$field = sea_orm::Set($map(v));
            }
        }
    };
}
