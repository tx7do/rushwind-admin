//! The Lua VM host under [`super::ScriptRuntime`]: one sandboxed engine per
//! run, the upstream hook convention (`__get_ctx` / `__set_ctx` / `__stop`
//! plus the `execute()` entry), and the 5s quota.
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

/// Builds an initialized, sandboxed engine with the hook convention mounted.
async fn build_engine() -> Result<rushwind_script::SharedEngine, String> {
    let engine = rushwind_script_lua::factory().map_err(|e| e.to_string())?;
    if let Some(sandbox) = engine.clone().as_sandbox_configurator() {
        sandbox.set_open_libs(&["coroutine", "table", "string", "math"]);
    }
    engine.init().await.map_err(|e| e.to_string())?;
    // Arm the wall-clock budget before any run: the engine maps it onto the
    // VM's instruction counter, so a runaway script trips instead of hanging.
    arm_quota(&engine);
    Ok(engine)
}

/// Runs one script against one payload under the timeout quota.
///
/// Answers `Err` on any engine fault; the caller records it and carries on
/// (fail-open).
pub async fn run(
    script_name: &str,
    source: &str,
    payload: &serde_json::Map<String, serde_json::Value>,
) -> Result<RunOutcome, String> {
    let engine = build_engine().await?;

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
        run("ok", "function execute() return true end", &payload())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn missing_execute_is_fine() {
        run("noop", "local x = 1", &payload()).await.unwrap();
    }

    #[tokio::test]
    async fn false_return_aborts() {
        let err = run("no", "function execute() return false end", &payload())
            .await
            .unwrap_err();
        assert!(err.contains("returned false"));
    }

    #[tokio::test]
    async fn runtime_error_surfaces() {
        let err = run("boom", "function execute() error('boom') end", &payload())
            .await
            .unwrap_err();
        assert!(err.contains("boom"));
    }

    #[tokio::test]
    async fn runaway_trips_the_quota() {
        let err = run("spin", "while true do end", &payload())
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
        run("delivers", src, &payload()).await.unwrap();
    }
}
