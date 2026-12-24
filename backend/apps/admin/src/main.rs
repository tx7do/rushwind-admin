//! The application assembly entry: loads the runtime config files
//! (environment overrides win), connects Postgres + Redis, builds the
//! JWT engines (RS256 verify + mint), runs the migration chains (admin
//! first — the module seeds address its tables — then each business
//! module's own chain, then the runtime-log chain) and the idempotent
//! seeds, and hands the transports — the REST edge (BOTH route packs:
//! the admin surface and the business modules ride one http server, one
//! edge, one audit layer), the SSE notification server, the task-queue
//! worker, the cron producer — to the config-driven lifecycle assembler
//! (the runtime server document, one `App`, one shutdown path).
//!
//! Adding a business module is four lines in this file: the migration
//! chain, the seed, the route pack — and the `mod` declaration beside
//! the others. Everything else about a module lives in
//! `src/modules/<name>/`.

use std::sync::Arc;

use admin::config::Config;
use admin::modules::template;
use admin::server::{apalis, rest, sse};
use admin::state::AppState;
use rushwind_bootstrap::Bootstrap;
use rushwind_transport::StopSignal;

/// The server assembly document, read from the config directory at
/// startup (`configs/server.yaml` — nothing embedded): the http server
/// carries BOTH route packs (the edge's CORS policy and the request
/// budget wrap them identically).

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The framework owns the logging subsystem; this entry only points
    // it at the runtime config file. `logger.yaml` decides the
    // destinations (stdout/stderr/file/database/fluent/http); a missing
    // file keeps the historical stdout-only behavior. `RUST_LOG`
    // remains the master filter.
    let mut logging_guard = init_logging()?;
    let result = run(&mut logging_guard).await;
    logging_guard.shutdown().await;
    result
}

fn init_logging() -> Result<rushwind_bootstrap::logging::Logging, Box<dyn std::error::Error>> {
    let directory =
        admin::config::config_dir().map_err(|error| format!("config directory: {error}"))?;
    let path = directory.join("logger.yaml");
    Ok(rushwind_bootstrap::logging::init_from_file(path)?)
}

async fn run(
    logging_guard: &mut rushwind_bootstrap::logging::Logging,
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::load()?;
    // P3 hardening (the dev-key warning): the dev private key still
    // answering password envelopes means anyone holding this repo can
    // decrypt them — production must override
    // RUSHWIND_PASSWORD_RSA_PRIVATE_KEY.
    if admin::crypto::using_dev_password_private_key() {
        tracing::warn!(
            "RUSHWIND_PASSWORD_RSA_PRIVATE_KEY 未配置，口令传输解密仍在使用内置开发私钥，生产环境必须替换"
        );
    }
    // The verification key: auth.yaml / the env override, else the
    // optional fallback file in the config directory (nothing is
    // embedded — a deployment without either starts with a clear error).
    let public_pem: Vec<u8> = match &cfg.jwt_public_key {
        Some(pem) => pem.clone().into_bytes(),
        None => admin::config::read_optional_config_file("jwt_public_key.pem")
            .ok_or(
                "jwt public key missing: set auth.yaml public_key, \
                 RUSHWIND_AUTH_JWT_PUBLIC_KEY, or place jwt_public_key.pem in the config directory",
            )?
            .into_bytes(),
    };
    let verifier = rushwind_authn_jwt::JwtAuthenticator::new(
        rushwind_authn_jwt::JwtOptions::new()
            .with_algorithm("RS256")
            .map_err(|e| format!("jwt algorithm: {e:?}"))?
            .with_rsa_public_key_from_pem(&public_pem)
            .map_err(|e| format!("jwt public key: {e:?}"))?,
    );
    let authenticator: Arc<dyn rushwind_authn::Authenticator> = Arc::new(verifier);

    let state = Arc::new(AppState::connect(cfg, Arc::clone(&authenticator)).await?);
    // The migration chains run in their own order: admin first (the
    // tables the module seeds address exist), then each module's own
    // chain. A new business module inserts its line here.
    if state.cfg.database_migrate {
        admin::migration::run(&state.db).await?;
        template::migration::run(&state.db).await?;
    }
    // Framework logging plugins that need runtime resources start here
    // (the database sink connects and auto-creates its table when that
    // output is configured); a failing plugin disables only its output.
    logging_guard
        .start(&rushwind_bootstrap::logging::RuntimeContext {
            database_source: Some(state.cfg.database_source.as_str()),
        })
        .await;
    // The seeds run after ALL migrations; the module seeds depend on
    // the admin seeds' roles existing, so admin seeds go first. The
    // code-surface convergence (API + menu manifest + derived permissions +
    // default role bindings) runs after every module seed so it sees the
    // complete menu/API surface.
    admin::seed::run(&state).await?;
    template::seed::run(&state).await?;
    admin::seed::sync_surface(&state).await?;
    // The authz engines' first policy snapshot — the reference resets
    // at server-construction end, best-effort (a failed load logs and
    // continues; the engines then judge the empty snapshot, which
    // denies fail-closed until the next reset).
    admin::authorizer::reset_policies(&state).await;

    // The shared task-queue storage handle: the worker (a factory
    // transport below) claims and executes; the periodic wildcard
    // pushes through. Business modules enqueue jobs on the same
    // queue instead of standing one up.
    let task_queue = Arc::new(apalis::TaskQueue::new(
        &state.cfg.database_source,
        "default",
    )?);
    // Hand the queue to the state cell: the async notification dispatch
    // (is_async rules) enqueues through the same storage.
    let _ = state.task_queue.set(Arc::clone(&task_queue));

    // The workflow engine: store, identity, listener, hooks, notifier, sweep.
    admin::services::workflow_engine::assemble(&state);

    let server_yaml = admin::config::read_config_file("server.yaml")?;
    let mut assembler = Bootstrap::from_yaml_str(&server_yaml)?
        .route_pack("admin-surface", rest::pack(Arc::clone(&state)))
        // The business surface rides the same http server and edge —
        // one more line per module pack.
        .route_pack("business-surface", template::pack(Arc::clone(&state)));
    for (name, job) in apalis::cron_jobs(Arc::clone(&state), Arc::clone(&task_queue)) {
        assembler = assembler.cron_job(name, job);
    }
    let assembler = assembler
        .server_factory("admin-sse", sse::factory(Arc::clone(&state)))
        .server_factory(
            "admin-tasks",
            apalis::worker_factory(Arc::clone(&state), Arc::clone(&task_queue)),
        );

    let booted = assembler.build().await?;
    // Sink observability: when the metrics engine is on, snapshot the
    // live logging sinks' counters into gauges every 15s (queue depth,
    // accepted, dropped — the label/output pair identifies the route).
    if let Some(metrics) = booted.metrics.clone() {
        tokio::spawn(sink_stats_gauges(metrics));
    }
    // The lifecycle owns the OS-signal shutdown path internally; the
    // external signal here stays unfired. run_logged keeps the
    // terminal outcome visible: a non-cooperative end (panicked
    // server, teardown timeout, failed bind) lands one error line
    // under rushwind.bootstrap, while raise-time panics already reach
    // rushwind.panic through the hook the assembly's panic_reporting
    // toggle plugged.
    let external = StopSignal::new();
    booted.run_logged(external).await?;
    Ok(())
}

/// Periodically reports `rushwind_bootstrap::logging::sink_stats()`
/// into the metrics engine: `rushwind_logging_sink_{queued,enqueued,
/// dropped}` per `{sink, output}`. Stream sinks (stdout/file) carry no
/// queue fields, so only their dropped series appears.
async fn sink_stats_gauges(metrics: Arc<dyn rushwind_bootstrap::Metrics>) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(15));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        for stats in rushwind_bootstrap::logging::sink_stats() {
            let labels = [("sink", stats.name), ("output", stats.label.as_str())];
            if let Some(queued) = stats.queued {
                metrics.gauge("rushwind_logging_sink_queued", queued as f64, &labels);
            }
            if let Some(enqueued) = stats.enqueued {
                metrics.gauge("rushwind_logging_sink_enqueued", enqueued as f64, &labels);
            }
            metrics.gauge(
                "rushwind_logging_sink_dropped",
                stats.dropped as f64,
                &labels,
            );
        }
    }
}
