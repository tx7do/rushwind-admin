//! The synced admin surface — everything an upstream sync wave lands
//! in: the 41 service implementations, the SeaORM data layer, the
//! route-pack edge and its docs/audit/SSE/task transports, the
//! migration and seed chains, and the runtime state. A fork reads this
//! subtree; a fork never edits it (fork code lives in
//! [`crate::admin::modules`] beside the assembly lines in `main.rs`).

pub mod assets;
pub mod audit;
pub mod authorizer;
pub mod captcha;
pub mod config;
pub mod crypto;
pub mod data;
pub(crate) mod fieldmask;
pub(crate) mod macros;
pub mod mailtext;
pub(crate) mod mapping;
pub mod menu_manifest;
pub mod migration;
pub mod paging;
pub mod policy;
pub mod privacy;
pub mod ratelimit;
pub mod seed;
pub mod server;
pub mod services;
pub mod state;
#[cfg(test)]
pub(crate) mod testsupport;
pub mod token;
