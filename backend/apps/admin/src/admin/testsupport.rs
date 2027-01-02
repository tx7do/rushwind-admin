//! Test-surface assembly: the minimal [`AppState`] over an in-memory
//! sqlite database + an in-process mini-redis. Test builds only (the
//! `#[cfg(test)]` gate in lib.rs) — the prod assembly goes through
//! `AppState::connect` (real Postgres/Redis/RS256); this module exists so
//! `#[tokio::test]`s can call service handlers directly on a minimal
//! state:
//!
//! * `db`: `sqlite::memory:`, schema built by [`SqliteTestMigrator`] (the
//!   same entity list as prod, backend=Sqlite) through sea-orm-migration;
//! * `redis`: an in-process mini-redis bound to 127.0.0.1:0 — pure-DB
//!   services never touch it, but `AppState.redis`'s `ConnectionManager`
//!   needs one live connection to construct;
//! * `jwt`/`authenticator`: the pure-DB face never validates tokens, so
//!   `JwtOptions::default()` (HS256, no key) and [`FakeAuthenticator`]
//!   placeholders suffice.
//!
//! CI needs no services: `cargo test --workspace` runs without
//! postgres/redis present.
//!

use std::sync::Arc;

use rushwind_authn::{AuthClaims, Authenticator, AuthnError, SCHEME_BEARER};
use rushwind_http_binding::ctx::RequestContext;
use rushwind_storage_seaorm_migration::MigratorTrait as _;
use sea_orm::{Database, DatabaseConnection};

use crate::migration::SqliteTestMigrator;
use crate::state::AppState;

/// A fresh in-memory database (each connection its own database — natural test isolation).
pub(crate) async fn mem_db() -> DatabaseConnection {
    Database::connect("sqlite::memory:")
        .await
        .expect("sqlite::memory: connect")
}

/// A temp-file SQLite pool: unlike `sqlite::memory:` every connection sees
/// the same database, so an SPI that drives its own thread works.
pub(crate) async fn file_db(tag: &str) -> DatabaseConnection {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("admin_test_{tag}_{seq}.db"));
    let _ = std::fs::remove_file(&path);
    // WAL + a busy timeout: the service tests run in parallel and the engine
    // drives its own threads, so a plain rollback journal would collide.
    let mut opts = sea_orm::ConnectOptions::new(format!("sqlite://{}?mode=rwc", path.display()));
    // `map_sqlx_sqlite_opts` runs per connection, so the timeout survives
    // pool churn; without it parallel writers trip `database is locked`.
    opts.max_connections(8)
        .min_connections(1)
        .map_sqlx_sqlite_opts(|o| o.busy_timeout(std::time::Duration::from_secs(10)));
    let db = Database::connect(opts)
        .await
        .expect("sqlite temp file connect");
    // WAL: the service tests run in parallel and the engine drives its own
    // threads, so a rollback journal would collide.
    use sea_orm::ConnectionTrait as _;
    let _ = db.execute_unprepared("PRAGMA journal_mode=WAL").await;
    db
}

/// Builds every entity table (the same migration list as prod, backend=Sqlite).
pub(crate) async fn schema(db: &DatabaseConnection) {
    SqliteTestMigrator::up(db, None)
        .await
        .expect("sqlite schema up");
}

/// A connection manager over the in-process mini-redis (pure-DB services
/// never use it; it only holds up the `AppState.redis` construction).
async fn redis_conn() -> redis::aio::ConnectionManager {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("mini-redis bind");
    let addr = listener.local_addr().expect("mini-redis addr");
    // The shutdown pending never completes — the background task dies with the test process.
    tokio::spawn(async move {
        let _ = mini_redis::server::run(listener, std::future::pending::<()>()).await;
    });
    let client = redis::Client::open(format!("redis://{addr}/")).expect("redis client");
    client
        .get_connection_manager()
        .await
        .expect("redis connection manager")
}

/// The minimal working `AppState` (in-memory db + in-process redis + placeholder auth faces).
pub(crate) async fn test_state() -> Arc<AppState> {
    let db = mem_db().await;
    schema(&db).await;
    test_state_with_db(db).await
}

/// `test_state` over a caller-supplied pool (a temp-file database when the
/// service drives its own threads).
pub(crate) async fn test_state_with_db(db: DatabaseConnection) -> Arc<AppState> {
    let redis = redis_conn().await;
    let cfg = crate::config::Config {
        database_source: String::new(),
        database_migrate: false,
        redis_addr: String::new(),
        redis_password: String::new(),
        jwt_private_key: None,
        jwt_public_key: None,
        access_token_expires_secs: 3600,
        refresh_token_expires_secs: 86_400,
        captcha_required_failures: 3,
        // The noop kind by default: the existing service tests never depend on policy loading; permit-always semantics unchanged.
        authz_kind: Some(crate::config::AuthzKind::Noop),
        oss: None,
    };
    let state = Arc::new(AppState {
        cfg,
        authz: Arc::new(crate::admin::authorizer::PolicyAuthorizer::new(Some(
            crate::admin::config::AuthzKind::Noop,
        ))),
        db,
        redis: redis.clone(),
        authenticator: Arc::new(FakeAuthenticator),
        // HS256 test key: the default keyless face cannot mint — login-chain
        // tests (progressive captcha et al) need a working mint face.
        jwt: rushwind_authn_jwt::JwtAuthenticator::new(
            rushwind_authn_jwt::JwtOptions::default()
                .with_key(b"admin-api-test-secret")
                .unwrap(),
        ),
        tokens: crate::admin::token::TokenStore::new(redis, 3600, 86_400),
        hub: crate::server::sse::Hub::default(),
        oss: None,
        quota_notify_local: std::sync::Mutex::new(std::collections::HashMap::new()),
        task_queue: std::sync::OnceLock::new(),
        flow_store: std::sync::OnceLock::new(),
        workflow_engine: std::sync::OnceLock::new(),
        workflow_notifier: std::sync::OnceLock::new(),
        workflow_sweep: std::sync::OnceLock::new(),
    });
    // The engine is wired like production: a service test that approves
    // something needs a working state machine.
    crate::admin::services::workflow_engine::assemble(&state);
    state
}

/// The placeholder authenticator: the test face never validates or mints tokens; refusing in both directions is enough.
pub(crate) struct FakeAuthenticator;

impl Authenticator for FakeAuthenticator {
    fn scheme(&self) -> &'static str {
        SCHEME_BEARER
    }

    fn authenticate_token(&self, _token: &str) -> Result<AuthClaims, AuthnError> {
        Err(AuthnError::InvalidToken)
    }

    fn create_identity(&self, _claims: &AuthClaims) -> Result<String, AuthnError> {
        Err(AuthnError::InvalidToken)
    }
}

/// A request context with `sub`/`uid`/`tid` claims (the key names align
/// with `UserTokenPayload::from_claims`; `tid = 0` is the platform view).
pub(crate) fn ctx(tenant_id: i64, user_id: i64) -> RequestContext {
    ctx_admin(tenant_id, user_id, false)
}

/// A genuinely flag-less caller (no `ita` / `ipa`): the object-level
/// authorization gates judge real non-admin users by this context.
pub(crate) fn ctx_user(tenant_id: i64, user_id: i64) -> RequestContext {
    ctx_plain(tenant_id, user_id)
}

/// The same context with the administrator flag set: `platform` marks the
/// caller a platform admin, otherwise a tenant admin (`tid = 0` + platform
/// is the platform view; `tid > 0` + tenant is a tenant admin).
pub(crate) fn ctx_admin(tenant_id: i64, user_id: i64, platform: bool) -> RequestContext {
    let mut c = ctx_plain(tenant_id, user_id);
    let claims = c.claims.get_or_insert_with(Default::default);
    claims.insert(
        if platform { "ipa" } else { "ita" }.into(),
        serde_json::Value::Bool(true),
    );
    c
}

fn ctx_plain(tenant_id: i64, user_id: i64) -> RequestContext {
    let mut claims = serde_json::Map::new();
    claims.insert(
        "sub".into(),
        serde_json::Value::String(format!("user{user_id}")),
    );
    claims.insert("uid".into(), serde_json::json!(user_id));
    claims.insert("tid".into(), serde_json::json!(tenant_id));
    RequestContext {
        claims: Some(claims),
        ..Default::default()
    }
}
