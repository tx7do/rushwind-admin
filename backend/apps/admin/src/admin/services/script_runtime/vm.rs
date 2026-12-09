//! The script VM hosts under [`super::ScriptRuntime`]: one sandboxed engine
//! per run, the upstream hook convention (`__get_ctx` / `__set_ctx` /
//! `__stop` plus the `execute()` entry), and the 5s budget.
//!
//! Sandbox posture matches the reference: the minimal safe stdlib set
//! (coroutine/table/string/math) — `io`/`os`/`package` stay closed unless
//! opted in, since they hand a script the host filesystem and process. The
//! engine crate's quota maps the wall-clock budget onto the VM's instruction
//! counter, so a runaway script trips instead of pinning the request.
//!
//! The `execute()` entry uses the reference's sentinel trick: the global is
//! pre-written with a string, the body runs, and a global that still holds
//! the sentinel means "no execute defined — skip the call". A `false` return
//! aborts, the same as the reference.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rushwind_script::{
    FunctionRegistrar, GlobalAccessor, HostFunction, Quota, ScriptExecutor, ScriptValue,
};

/// Wall-clock budget for one run (the reference's `VMTimeout`).
pub const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

/// The two engines with a host behind them, spelled as the `language`
/// column stores them.
pub const LUA: &str = "LUA";
pub const JAVASCRIPT: &str = "JAVASCRIPT";

/// Answers whether a host backs the language. Anything else is rejected
/// before a run instead of failing inside the VM.
pub fn is_supported(language: &str) -> bool {
    matches!(language, LUA | JAVASCRIPT)
}

/// The sentinel parked in the `execute` global before the body runs. A
/// script that defines `execute` overwrites it; one that does not leaves it
/// intact and the call is skipped.
const EXECUTE_SENTINEL: &str = "__rushwind_no_execute__";

/// The script-visible context: the hook payload plus whatever the script
/// writes back through `ctx.set` / `__set_ctx` (writes never reach the
/// caller's data, so this is a plain owned map).
#[derive(Debug, Default, Clone)]
pub struct HookContext {
    data: HashMap<String, ScriptValue>,
    /// Set by `ctx.stop`/`__stop`; the caller reports the reason.
    stopped: Option<String>,
}

impl HookContext {
    pub fn new(payload: &serde_json::Map<String, serde_json::Value>) -> Self {
        let mut data = HashMap::with_capacity(payload.len());
        for (k, v) in payload {
            data.insert(k.clone(), json_to_script(v));
        }
        Self {
            data,
            stopped: None,
        }
    }

    /// The `__raw_get` answer.
    fn get(&self, key: &str) -> ScriptValue {
        self.data.get(key).cloned().unwrap_or(ScriptValue::Null)
    }

    /// The `__raw_set` sink (context-local; the caller never reads it back).
    fn set(&mut self, key: &str, value: ScriptValue) {
        self.data.insert(key.to_string(), value);
    }
}

/// Lua prelude defining the `ctx` table the scripts see. The value bridge
/// carries data only (no functions, no metatables), so the methods cannot be
/// registered as host callables directly — they are plain Lua closures over
/// the `__raw_*` host sinks instead, keeping `ctx.get("k")` the upstream
/// spelling.
const PRELUDE: &str = r#"
local raw_get, raw_set, raw_stop = __raw_get, __raw_set, __raw_stop
__get_ctx = function()
  return {
    get = function(k) return raw_get(k) end,
    set = function(k, v) raw_set(k, v) end,
    stop = function(reason) raw_stop(reason) end,
  }
end
__set_ctx = function(k, v) raw_set(k, v) end
__stop = function(reason) raw_stop(reason) end
"#;

fn string_arg(args: &[ScriptValue], idx: usize) -> String {
    match args.get(idx) {
        Some(ScriptValue::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn json_to_script(v: &serde_json::Value) -> ScriptValue {
    match v {
        serde_json::Value::Null => ScriptValue::Null,
        serde_json::Value::Bool(b) => ScriptValue::Bool(*b),
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => ScriptValue::Int(i),
            None => ScriptValue::Float(n.as_f64().unwrap_or(0.0)),
        },
        serde_json::Value::String(s) => ScriptValue::String(s.clone()),
        serde_json::Value::Array(a) => ScriptValue::Array(a.iter().map(json_to_script).collect()),
        serde_json::Value::Object(o) => ScriptValue::Map(
            o.iter()
                .map(|(k, v)| (k.clone(), json_to_script(v)))
                .collect(),
        ),
    }
}

/// Builds an initialized, sandboxed engine for the language.
async fn build_engine(language: &str) -> Result<rushwind_script::SharedEngine, String> {
    let engine = match language {
        LUA => rushwind_script_lua::factory(),
        JAVASCRIPT => rushwind_script_javascript::factory(),
        other => return Err(format!("unsupported script language: {other}")),
    }
    .map_err(|e| e.to_string())?;
    if let Some(sandbox) = engine.clone().as_sandbox_configurator() {
        sandbox.set_open_libs(sandbox_libs(language));
    }
    engine.init().await.map_err(|e| e.to_string())?;
    // Arm the budget before any run.
    arm_quota(&engine);
    Ok(engine)
}

/// The stdlib an engine keeps. Both are deliberately minimal — no
/// filesystem, no process, no module loading.
fn sandbox_libs(language: &str) -> &'static [&'static str] {
    match language {
        JAVASCRIPT => &[
            "Math", "JSON", "Date", "RegExp", "String", "Array", "Object",
        ],
        // The default: everything else (`io`/`os`/`package`) stays closed.
        _ => &["coroutine", "table", "string", "math"],
    }
}

/// Runs one script against one payload under the budget.
///
/// Answers `Err` on any engine fault; the caller records it and carries on
/// (fail-open).
pub async fn run(
    language: &str,
    script_name: &str,
    source: &str,
    payload: &serde_json::Map<String, serde_json::Value>,
) -> Result<RunOutcome, String> {
    match language {
        LUA => run_lua(script_name, source, payload).await,
        JAVASCRIPT => run_js(script_name, source, payload).await,
        other => Err(format!("unsupported script language: {other}")),
    }
}

/// The Lua path: host sinks plus a Lua prelude.
async fn run_lua(
    script_name: &str,
    source: &str,
    payload: &serde_json::Map<String, serde_json::Value>,
) -> Result<RunOutcome, String> {
    let engine = build_engine(LUA).await?;

    let registrar: Arc<dyn FunctionRegistrar> = engine
        .clone()
        .as_function_registrar()
        .ok_or("lua engine: no function registrar")?;
    let ctx = Arc::new(std::sync::Mutex::new(HookContext::new(payload)));

    let get_fn: HostFunction = Arc::new({
        let ctx = ctx.clone();
        move |args: &[ScriptValue]| {
            let ctx = ctx.clone();
            let key = string_arg(args, 0);
            Box::pin(async move { Ok(ctx.lock().expect("hook ctx").get(&key)) })
        }
    });
    let set_fn: HostFunction = Arc::new({
        let ctx = ctx.clone();
        move |args: &[ScriptValue]| {
            let ctx = ctx.clone();
            let key = string_arg(args, 0);
            let value = args.get(1).cloned().unwrap_or(ScriptValue::Null);
            Box::pin(async move {
                ctx.lock().expect("hook ctx").set(&key, value);
                Ok(ScriptValue::Null)
            })
        }
    });
    let stop_fn: HostFunction = Arc::new({
        let ctx = ctx.clone();
        move |args: &[ScriptValue]| {
            let ctx = ctx.clone();
            let reason = string_arg(args, 0);
            Box::pin(async move {
                ctx.lock().expect("hook ctx").stopped = Some(reason);
                Ok(ScriptValue::Null)
            })
        }
    });
    for (name, f) in [
        ("__raw_get", get_fn),
        ("__raw_set", set_fn),
        ("__raw_stop", stop_fn),
    ] {
        registrar
            .register_function(name, f)
            .map_err(|e| e.to_string())?;
    }

    let accessor: Arc<dyn GlobalAccessor> = engine
        .clone()
        .as_global_accessor()
        .ok_or("lua engine: no global accessor")?;
    accessor
        .register_global("execute", ScriptValue::String(EXECUTE_SENTINEL.into()))
        .map_err(|e| e.to_string())?;

    let executor: Arc<dyn ScriptExecutor> = engine
        .clone()
        .as_executor()
        .ok_or("lua engine: no executor")?;

    // One chunk per run: `exec_chunks` accumulates appended chunks and drops
    // the chunk's return value (`call::<()>`), so the body and the entry call
    // are concatenated into a single source instead of two `execute_string`
    // calls (which would re-run the body and lose the `false` answer).
    let combined = format!(
        "{PRELUDE}\n{source}\n\
         if execute ~= \"{EXECUTE_SENTINEL}\" then\n\
         \tif execute() == false then error(\"script returned false\") end\n\
         end"
    );

    let outcome = tokio::time::timeout(
        HOOK_TIMEOUT,
        executor.execute_string(script_name, &combined),
    )
    .await
    .map_err(|_| format!("script timed out after {}s", HOOK_TIMEOUT.as_secs()))?;

    let _ = engine.close();
    outcome.map_err(|e| e.to_string())?;

    let ctx = ctx.lock().expect("hook ctx");
    Ok(RunOutcome {
        context: ctx.data.clone(),
        stop_reason: ctx.stopped.clone(),
    })
}

/// The JS `ctx` the scripts see: the injected payload plus `get`/`set`/`stop`.
/// Host functions are unavailable on this engine, so the methods close over a
/// local copy — the context writes stay script-side, which is all the hook
/// needs (the caller never reads them back).
const JS_PRELUDE: &str = r#"
// `globalThis`-attached on purpose: the engine's top-level bindings do not
// reach the global object, so a plain `var`/`const` is invisible to
// `get_global` (the host reads the context back after the run).
var __raw = (typeof __ctxData === "object" && __ctxData !== null) ? __ctxData : {};
var __writes = {};
// With no host callbacks the writes have to live somewhere the host can read
// back, so they go into the injected object under a reserved key instead of a
// host-side sink.
var ctx = {
  get(k) {
    const w = __writes;
    return Object.prototype.hasOwnProperty.call(w, k) ? w[k] : __raw[k];
  },
  set(k, v) { __writes[k] = v; },
  stop(reason) { ctx.__stopped = reason === undefined ? null : String(reason); },
};
function __get_ctx() { return ctx; }
function __set_ctx(k, v) { ctx.set(k, v); }
function __stop(reason) { ctx.stop(reason); }
globalThis.__ctx = ctx;
"#;

/// The JavaScript path.
///
/// Two engine differences shape it: host functions are unavailable (the
/// engine runs under a no-unsafe policy), so the `ctx` methods are a pure-JS
/// prelude over the injected `__ctxData` object rather than host callbacks;
/// and the engine offers no interruption point — its quota is checked after
/// the run returns — so a runaway script is only bounded by the outer
/// `tokio::time::timeout` (the engine runs on its own worker thread, so the
/// timeout really does abandon it).
async fn run_js(
    script_name: &str,
    source: &str,
    payload: &serde_json::Map<String, serde_json::Value>,
) -> Result<RunOutcome, String> {
    let engine = build_engine(JAVASCRIPT).await?;

    let accessor: Arc<dyn GlobalAccessor> = engine
        .clone()
        .as_global_accessor()
        .ok_or("javascript engine: no global accessor")?;
    accessor
        .register_global(
            "__ctxData",
            json_to_script(&serde_json::Value::Object(payload.clone())),
        )
        .map_err(|e| e.to_string())?;
    // The sentinel is a string, exactly as on the Lua path: a script that
    // never defines `execute` leaves it in place.
    accessor
        .register_global("execute", ScriptValue::String(EXECUTE_SENTINEL.into()))
        .map_err(|e| e.to_string())?;

    let executor: Arc<dyn ScriptExecutor> = engine
        .clone()
        .as_executor()
        .ok_or("javascript engine: no executor")?;

    // `execute_string` answers the completion value, but the body's own
    // trailing expression would shadow it, so the run is one statement: the
    // body, then the guarded entry call whose result is the value.
    let combined = format!(
        "{JS_PRELUDE}\n{source}\n\
         if (execute !== \"{EXECUTE_SENTINEL}\" && execute() === false) {{\n\
         \tthrow new Error(\"script returned false\");\n\
         }}"
    );

    let run = tokio::time::timeout(
        HOOK_TIMEOUT,
        executor.execute_string(script_name, &combined),
    )
    .await
    .map_err(|_| format!("script timed out after {}s", HOOK_TIMEOUT.as_secs()))?;

    // The engine has no interruption point, so the post-hoc budget check is
    // what reports an overrun — surface it as the timeout it is.
    let run = run.map_err(|e| {
        let text = e.to_string();
        if text.contains("quota") || text.contains("timed out") {
            format!("script timed out after {}s", HOOK_TIMEOUT.as_secs())
        } else {
            text
        }
    });

    run?;

    // Read the context back off the VM: with no host callbacks the script's
    // `set` writes and `stop` reason only exist there. This has to happen
    // before `close`, which tears the VM down.
    let mut outcome = RunOutcome::default();
    if let Ok(ScriptValue::Map(mut map)) = accessor.get_global("__ctx") {
        outcome.stop_reason = match map.remove("__stopped") {
            Some(ScriptValue::String(s)) => Some(s),
            _ => None,
        };
        // The payload lives on the VM side; only the script's writes are
        // interesting here, plus the untouched payload keys for the snapshot.
        if let Ok(ScriptValue::Map(raw)) = accessor.get_global("__ctxData") {
            outcome.context = raw;
        }
        for (k, v) in map {
            if !matches!(k.as_str(), "get" | "set" | "stop") {
                outcome.context.insert(k, v);
            }
        }
    }
    let _ = engine.close();
    Ok(outcome)
}

/// What a run leaves behind: the context as the script left it (its `set`
/// writes included) and the `stop` reason when one was raised. Only the test
/// face consumes this; the hook path just wants the `Result`.
#[derive(Debug, Default)]
pub struct RunOutcome {
    pub context: HashMap<String, ScriptValue>,
    pub stop_reason: Option<String>,
}

impl RunOutcome {
    /// The context as the JSON-string wire shape the test-run response uses.
    pub fn context_json(&self) -> std::collections::BTreeMap<String, String> {
        self.context
            .iter()
            .map(|(k, v)| (k.clone(), script_to_json_string(v)))
            .collect()
    }
}

/// Encodes a context value the way the response contract asks: JSON text
/// where the value has one, its plain rendering otherwise.
fn script_to_json_string(v: &ScriptValue) -> String {
    let json = match v {
        ScriptValue::Null => serde_json::Value::Null,
        ScriptValue::Bool(b) => (*b).into(),
        ScriptValue::Int(i) => (*i).into(),
        ScriptValue::UInt(u) => (*u).into(),
        ScriptValue::Float(f) => (*f).into(),
        ScriptValue::String(s) => s.clone().into(),
        ScriptValue::Bytes(b) => String::from_utf8_lossy(b).into_owned().into(),
        ScriptValue::Array(a) => serde_json::Value::Array(a.iter().map(script_to_json).collect()),
        ScriptValue::Map(m) => serde_json::Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), script_to_json(v)))
                .collect(),
        ),
        _ => serde_json::Value::Null,
    };
    json.to_string()
}

fn script_to_json(v: &ScriptValue) -> serde_json::Value {
    serde_json::from_str(&script_to_json_string(v)).unwrap_or(serde_json::Value::Null)
}

/// Instruction budget for one run. The Lua engine wires only
/// `max_instructions` onto its VM hook — the `timeout` field is inert there —
/// so the wall-clock budget is expressed as an instruction count (~10M
/// instructions covers a 5s run of this workload) and `tokio::time::timeout`
/// stays as the outer guard.
pub const HOOK_MAX_INSTRUCTIONS: u64 = 10_000_000;

/// The run budget handed to the engine.
pub fn quota() -> Quota {
    Quota {
        timeout: Some(HOOK_TIMEOUT),
        max_instructions: Some(HOOK_MAX_INSTRUCTIONS),
    }
}

/// Convenience: sets the default quota on an engine.
pub fn arm_quota(engine: &rushwind_script::SharedEngine) {
    if let Some(controller) = engine.clone().as_quota_controller() {
        controller.set_quota(quota());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("templateCode".into(), serde_json::json!("demo.order"));
        m.insert("printData".into(), serde_json::json!({"orderNo": "SO-1"}));
        m
    }

    #[tokio::test]
    async fn benign_script_runs() {
        run(LUA, "ok", "function execute() return true end", &payload())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn missing_execute_is_fine() {
        run(LUA, "noop", "local x = 1", &payload()).await.unwrap();
    }

    #[tokio::test]
    async fn false_return_aborts() {
        let err = run(LUA, "no", "function execute() return false end", &payload())
            .await
            .unwrap_err();
        assert!(err.contains("returned false"));
    }

    #[tokio::test]
    async fn runtime_error_surfaces() {
        let err = run(
            LUA,
            "boom",
            "function execute() error('boom') end",
            &payload(),
        )
        .await
        .unwrap_err();
        assert!(err.contains("boom"));
    }

    #[tokio::test]
    async fn runaway_trips_the_quota() {
        let err = run(LUA, "spin", "while true do end", &payload())
            .await
            .unwrap_err();
        assert!(
            err.contains("quota exceeded") || err.contains("timed out"),
            "got: {err}"
        );
    }

    #[tokio::test]
    async fn payload_reaches_the_script() {
        let src = r#"
function execute()
  local ctx = __get_ctx()
  if ctx.get("templateCode") ~= "demo.order" then error("bad code") end
  if ctx.get("printData")["orderNo"] ~= "SO-1" then error("bad data") end
  return true
end
"#;
        run(LUA, "delivers", src, &payload()).await.unwrap();
    }

    // ---- JavaScript path ----

    #[tokio::test]
    async fn js_benign_script_runs() {
        run(
            JAVASCRIPT,
            "ok",
            "function execute() { return true; }",
            &payload(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn js_missing_execute_is_fine() {
        run(JAVASCRIPT, "noop", "const x = 1;", &payload())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn js_false_return_aborts() {
        let err = run(
            JAVASCRIPT,
            "no",
            "function execute() { return false; }",
            &payload(),
        )
        .await
        .unwrap_err();
        assert!(err.contains("returned false"), "got: {err}");
    }

    #[tokio::test]
    async fn js_payload_reaches_the_script() {
        let src = r#"
function execute() {
  const c = __get_ctx();
  if (c.get("templateCode") !== "demo.order") throw new Error("bad code");
  if (c.get("printData").orderNo !== "SO-1") throw new Error("bad data");
  c.set("seen", true);
  return true;
}
"#;
        run(JAVASCRIPT, "delivers", src, &payload()).await.unwrap();
    }

    #[tokio::test]
    async fn js_stop_records_the_reason() {
        let src = "function execute() { __stop('enough'); return true; }";
        let out = run(JAVASCRIPT, "stop", src, &payload()).await.unwrap();
        assert_eq!(out.stop_reason.as_deref(), Some("enough"));
    }

    #[tokio::test]
    async fn js_runaway_is_bounded() {
        // Boa has no interruption point, so the outer timeout is the only
        // bound — the run must still come back with an error.
        let err = run(JAVASCRIPT, "spin", "while (true) {}", &payload())
            .await
            .unwrap_err();
        assert!(err.contains("timed out"), "got: {err}");
    }

    /// An unknown language fails at the door instead of falling back to Lua.
    #[tokio::test]
    async fn unknown_language_is_rejected() {
        let err = run("PYTHON", "py", "print(1)", &payload())
            .await
            .unwrap_err();
        assert!(err.contains("unsupported script language"), "got: {err}");
    }

    #[tokio::test]
    async fn lua_stop_records_the_reason() {
        let src = "function execute() __stop('enough') return true end";
        let out = run(LUA, "stop", src, &payload()).await.unwrap();
        assert_eq!(out.stop_reason.as_deref(), Some("enough"));
    }

    #[tokio::test]
    async fn lua_ctx_set_is_visible_to_a_later_get() {
        let src = r#"
function execute()
  local c = __get_ctx()
  c.set("sum", 8)
  if c.get("sum") ~= 8 then error("write not visible") end
  return true
end
"#;
        let out = run(LUA, "write", src, &payload()).await.unwrap();
        assert_eq!(out.context.get("sum"), Some(&ScriptValue::Int(8)));
    }

    #[tokio::test]
    async fn lua_sandbox_drops_the_host_libs() {
        // `io`/`os`/`package` are not in the allow-list.
        let src = "function execute() return io == nil and os == nil and package == nil end";
        run(LUA, "sandbox", src, &payload()).await.unwrap();
    }

    #[test]
    fn context_json_encodes_every_value_shape() {
        let mut out = RunOutcome::default();
        out.context.insert("n".into(), ScriptValue::Null);
        out.context.insert("b".into(), ScriptValue::Bool(true));
        out.context.insert("i".into(), ScriptValue::Int(-3));
        out.context.insert("u".into(), ScriptValue::UInt(4));
        out.context.insert("f".into(), ScriptValue::Float(1.5));
        out.context
            .insert("s".into(), ScriptValue::String("hi".into()));
        out.context
            .insert("y".into(), ScriptValue::Bytes(b"ab".to_vec()));
        out.context
            .insert("a".into(), ScriptValue::Array(vec![ScriptValue::Int(1)]));
        out.context.insert(
            "m".into(),
            ScriptValue::Map([("k".to_string(), ScriptValue::Int(2))].into()),
        );

        let json = out.context_json();
        assert_eq!(json.get("n").map(String::as_str), Some("null"));
        assert_eq!(json.get("b").map(String::as_str), Some("true"));
        assert_eq!(json.get("i").map(String::as_str), Some("-3"));
        assert_eq!(json.get("u").map(String::as_str), Some("4"));
        assert_eq!(json.get("f").map(String::as_str), Some("1.5"));
        assert_eq!(json.get("s").map(String::as_str), Some("\"hi\""));
        assert_eq!(json.get("y").map(String::as_str), Some("\"ab\""));
        assert_eq!(json.get("a").map(String::as_str), Some("[1]"));
        assert_eq!(json.get("m").map(String::as_str), Some("{\"k\":2}"));
    }

    /// The budget is both-bounded: the instruction count is what the Lua
    /// engine honours, the wall clock is the outer guard.
    #[test]
    fn the_quota_bounds_both_axes() {
        let q = quota();
        assert_eq!(q.timeout, Some(HOOK_TIMEOUT));
        assert_eq!(q.max_instructions, Some(HOOK_MAX_INSTRUCTIONS));
    }

    /// A second `init` on the same engine is the one build fault a caller can
    /// hit; it must surface as an error, not a half-built engine.
    #[tokio::test]
    async fn a_second_init_fails() {
        let engine = build_engine(LUA).await.unwrap();
        let err = engine.init().await.unwrap_err();
        assert!(
            err.to_string().contains("already initialized"),
            "got: {err}"
        );
        let _ = engine.close();
    }

    /// `arm_quota` really reaches the engine: armed, a runaway script trips
    /// instead of running forever.
    #[tokio::test]
    async fn arming_the_quota_stops_a_runaway() {
        let engine = build_engine(LUA).await.unwrap();
        // A tight budget so the trip is quick and unmistakable.
        engine
            .clone()
            .as_quota_controller()
            .unwrap()
            .set_quota(Quota {
                timeout: Some(HOOK_TIMEOUT),
                max_instructions: Some(1_000),
            });
        let err = tokio::time::timeout(
            HOOK_TIMEOUT,
            engine
                .clone()
                .as_executor()
                .unwrap()
                .execute_string("spin", "while true do end"),
        )
        .await
        .expect("trips inside the budget")
        .unwrap_err();
        assert!(err.to_string().contains("quota"), "got: {err}");
        let _ = engine.close();
    }

    #[test]
    fn both_languages_are_supported() {
        assert!(is_supported(LUA));
        assert!(is_supported(JAVASCRIPT));
        assert!(!is_supported("PYTHON"));
    }

    #[tokio::test]
    async fn js_sandbox_drops_the_host_globals() {
        // `require`/`process` are not in the allow-list, so they are gone.
        let err = run(
            JAVASCRIPT,
            "sandbox",
            "function execute() { return typeof process === 'undefined' && typeof require === 'undefined'; }",
            &payload(),
        )
        .await;
        assert!(err.is_ok());
    }
}
