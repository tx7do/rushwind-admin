//! The viewer context — the framework's [`Viewer`] carries the tenancy
//! axis now, and the [`rushwind_storage_seaorm_privacy`] guards resolve
//! it against the registry on every statement. This module keeps the two
//! request-side pieces:
//!
//! * [`from_ctx`] — the claims-to-viewer adapter every handler calls
//!   (`Viewer::from_ctx` semantics preserved as a free function);
//! * [`ViewerScopeExt`] — the transition shim over the pre-guard query
//!   face (`tenant_scope`/`stamp_tenant`), so the repositories that have
//!   not migrated to the guard builders yet keep their exact predicate
//!   behavior. Removed as the last call site moves onto the guards.
//!
//! Tenancy mapping: tenant claims ride `Tenancy::Tenant`, platform
//! (`tid == 0`) claims ride `Tenancy::Platform` (no predicate anywhere),
//! and a request with no claims yields the default viewer — unidentified,
//! which every tenant-scoped guard rejects and every global table passes.

use rushwind_http_binding::ctx::RequestContext;
use rushwind_storage::{DataRange, Tenancy};

pub use rushwind_storage::Viewer;

/// The request's claim bag → the viewer: a tenant member sees its whole
/// tenant (the actor id rides along for owner-scoped faces), a platform
/// identity crosses tenants, and the absence of claims is unidentified —
/// the fail-closed shape.
pub fn from_ctx(ctx: &RequestContext) -> Viewer {
    match ctx
        .claims
        .as_ref()
        .and_then(crate::admin::token::UserTokenPayload::from_claims)
    {
        Some(payload) => {
            let tenancy = if payload.tenant_id > 0 {
                Tenancy::Tenant(payload.tenant_id)
            } else {
                Tenancy::Platform
            };
            Viewer {
                tenancy,
                range: DataRange::All,
                actor_id: Some(payload.user_id),
                ..Viewer::default()
            }
        }
        None => Viewer::default(),
    }
}

// The transition shim (ViewerScopeExt) is gone: every tenant-table face
// now resolves through the privacy registry — `crate::privacy`'s guard
// wrappers and the framework builders behind them.
