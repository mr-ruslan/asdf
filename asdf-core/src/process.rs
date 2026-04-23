//! Process definitions, async interpreter, and executor interface.
//!
//! A `ProcessDef` is the static description of a process (its statement tree).
//! `execute_process` runs it as a tokio task.
//!
//! The `ExecutorInterface` trait decouples the process interpreter from any
//! specific language backend. `asdf-executor` implements it; `MockExecutor`
//! provides a test stand-in.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tracing::{debug, warn};

use crate::error::RuntimeError;
use crate::model::QPath;
use crate::operation::{CodeRef, CondExpr, EffectEntry, OperationDef};
use crate::scope::Scope;
use crate::status::{StatusState, StatusValue, eval_cond};
use crate::stream::StreamValue;

// ---------------------------------------------------------------------------
// Duration parsing
// ---------------------------------------------------------------------------

/// Convert a duration literal (e.g. `"5s"`, `"100ms"`, `"2h"`) to milliseconds.
///
/// Recognised suffixes: `ms`, `s`, `m`, `h`. Bare integers are treated as ms.
pub fn parse_duration_ms(lit: &str) -> Result<u64, RuntimeError> {
    let lit = lit.trim();
    if let Some(rest) = lit.strip_suffix("ms") {
        rest.parse::<u64>()
            .map_err(|_| RuntimeError::InvalidDuration(lit.to_owned()))
    } else if let Some(rest) = lit.strip_suffix('s') {
        rest.parse::<u64>()
            .map(|n| n * 1_000)
            .map_err(|_| RuntimeError::InvalidDuration(lit.to_owned()))
    } else if let Some(rest) = lit.strip_suffix('m') {
        rest.parse::<u64>()
            .map(|n| n * 60_000)
            .map_err(|_| RuntimeError::InvalidDuration(lit.to_owned()))
    } else if let Some(rest) = lit.strip_suffix('h') {
        rest.parse::<u64>()
            .map(|n| n * 3_600_000)
            .map_err(|_| RuntimeError::InvalidDuration(lit.to_owned()))
    } else {
        lit.parse::<u64>()
            .map_err(|_| RuntimeError::InvalidDuration(lit.to_owned()))
    }
}

// ---------------------------------------------------------------------------
// ExecutionOutcome
// ---------------------------------------------------------------------------

/// Result returned by `ExecutorInterface::execute_op`.
#[derive(Debug, Default)]
pub struct ExecutionOutcome {
    /// Named stream outputs from the operation.
    pub outputs: HashMap<String, StreamValue>,
    /// Raw effect strings (`status_name → value_string`) from the backend.
    pub effects: HashMap<String, String>,
    /// Captured stdout/stderr text (empty string when nothing was printed).
    pub stdout: String,
    /// True when the operation raised `Abort` — signals a non-fatal failure.
    pub aborted: bool,
    /// Error message when `success == false` and `aborted == false`.
    pub error: Option<String>,
    /// Named-cache URIs for outputs that were stored on the backend.
    /// Key = output name, value = backend URI `{session_id}/{model}/{op}/res{N}`.
    pub cached_uris: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// ExecutorInterface
// ---------------------------------------------------------------------------

/// Trait implemented by language backends (and `MockExecutor` for tests).
///
/// Uses a boxed future so it is object-safe (`dyn ExecutorInterface`).
pub trait ExecutorInterface: Send + Sync {
    fn execute_op<'a>(
        &'a self,
        code: &'a CodeRef,
        inputs: HashMap<String, StreamValue>,
        model_name: &'a str,
        operation_name: &'a str,
        cache_outputs: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = ExecutionOutcome> + Send + 'a>>;

    /// Download a value cached on the backend by URI.
    ///
    /// Returns `None` when the backend does not support named caches or the
    /// value has expired.  The default no-op is overridden in `asdf-executor`.
    fn fetch_value<'a>(
        &'a self,
        _uri: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<StreamValue>> + Send + 'a>> {
        Box::pin(async { None })
    }

    /// Called on interpreter shutdown — tear down sessions and background tasks.
    fn shutdown<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

// ---------------------------------------------------------------------------
// MockExecutor
// ---------------------------------------------------------------------------

/// Test/fallback executor: applies the first `possible_value` from each effect
/// and produces no real outputs or stdout. Never connects to any backend.
pub struct MockExecutor;

impl ExecutorInterface for MockExecutor {
    fn execute_op<'a>(
        &'a self,
        _code: &'a CodeRef,
        _inputs: HashMap<String, StreamValue>,
        _model_name: &'a str,
        _operation_name: &'a str,
        _cache_outputs: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = ExecutionOutcome> + Send + 'a>> {
        Box::pin(async { ExecutionOutcome::default() })
    }
}

// ---------------------------------------------------------------------------
// ProcessPhase
// ---------------------------------------------------------------------------

/// Observable phase of a running process — updated in real time.
#[derive(Debug, Clone, Default)]
pub enum ProcessPhase {
    #[default]
    Idle,
    /// Executing an operation.
    Running(String),
    /// Blocked waiting for a condition.
    Waiting(String),
    /// Sleeping inside `delay()`.
    Sleeping,
}

impl ProcessPhase {
    pub fn as_str(&self) -> String {
        match self {
            Self::Idle => "idle".to_owned(),
            Self::Running(op) => format!("run:{op}"),
            Self::Waiting(cond) => format!("wait:{cond}"),
            Self::Sleeping => "sleep".to_owned(),
        }
    }
}

// ---------------------------------------------------------------------------
// ProcessStmt
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProcessStmt {
    /// `loop { ... }` — repeat body indefinitely.
    Loop(Vec<ProcessStmt>),
    /// `on(cond) { ... }` — wait until condition is true, execute body, repeat.
    On {
        cond: CondExpr,
        body: Vec<ProcessStmt>,
    },
    /// `delay(N)` — sleep for N milliseconds.
    Delay(u64),
    /// `delay(stream_ref)` — sleep for the number of milliseconds held by a stream.
    DelayStream(QPath),
    /// `run(path)` — execute an operation by qualified path.
    Run(QPath),
    /// `set(target, value)` — directly assign a status value.
    Set { target: QPath, value: StatusValue },
    /// `if cond { ... } else { ... }`.
    If {
        cond: CondExpr,
        then: Vec<ProcessStmt>,
        else_: Option<Vec<ProcessStmt>>,
    },
}

// ---------------------------------------------------------------------------
// ProcessDef
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessDef {
    pub name: String,
    pub body: Vec<ProcessStmt>,
}

// ---------------------------------------------------------------------------
// OperationResult
// ---------------------------------------------------------------------------

pub struct OperationResult {
    /// `(flat_status_key, applied_value)` pairs written to status state.
    pub effects: Vec<(String, StatusValue)>,
    /// Named output stream values produced by the operation.
    pub outputs: HashMap<String, StreamValue>,
    /// Captured stdout text (empty when nothing was printed).
    pub stdout: String,
    /// Backend-cache URIs for outputs stored on the backend (opt-in hide mode).
    pub cached_uris: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// ProcessContext
// ---------------------------------------------------------------------------

/// Shared context passed to the process interpreter.
///
/// All fields are `Clone`-able so the context can be shared between
/// recursively-boxed futures without ownership issues.
#[derive(Clone)]
pub struct ProcessContext {
    pub scope: Arc<Scope>,
    pub status: Arc<StatusState>,
    pub executor: Arc<dyn ExecutorInterface>,
    /// Shared stop flag. Set to `true` to request termination.
    pub stopped: Arc<AtomicBool>,
    /// Notified when the stop flag is set — wakes tasks blocked on event waits.
    pub stop_notify: Arc<tokio::sync::Notify>,
    /// Output log shared with the model instance — append stdout lines here.
    pub output_log: Arc<tokio::sync::Mutex<std::collections::VecDeque<String>>>,
    /// Phase sender — updated as statements execute.
    pub phase_tx: Arc<watch::Sender<ProcessPhase>>,
    /// Incremented on every stream write — lets the WS push updates without
    /// conflating stream-change notifications with status-change events.
    pub stream_seq: Arc<watch::Sender<u64>>,
    /// Incremented on every process phase change — lets the WS push process
    /// state events independently of status/stream changes.
    pub process_seq: Arc<watch::Sender<u64>>,
    /// Incremented whenever new stdout is appended to output_log — lets the WS
    /// push output updates without waiting for a status or stream change.
    pub output_seq: Arc<watch::Sender<u64>>,
    /// Per-operation output cache settings: op_name → set of output names to request as backend ref.
    pub cached_outputs: Arc<tokio::sync::RwLock<HashMap<String, HashSet<String>>>>,
    /// Name of the model that owns this process — used to build deterministic
    /// code fragment IDs (`{session_id}/{model_name}/{operation_name}`).
    pub model_name: String,
}

impl ProcessContext {
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn set_phase(&self, phase: ProcessPhase) {
        let _ = self.phase_tx.send(phase);
        self.process_seq.send_modify(|v| *v = v.wrapping_add(1));
    }
}

// ---------------------------------------------------------------------------
// Process interpreter
// ---------------------------------------------------------------------------

/// Run a process definition to completion (or until the stop flag is set).
///
/// Spawned as a tokio task by the interpreter.
pub async fn execute_process(def: Arc<ProcessDef>, ctx: ProcessContext) {
    debug!(process = %def.name, "starting process");
    run_stmts(def.body.clone(), ctx).await;
    debug!(process = %def.name, "process finished");
}

/// Run a list of statements, stopping early if the stop flag is set.
fn run_stmts(
    stmts: Vec<ProcessStmt>,
    ctx: ProcessContext,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        for stmt in stmts {
            if ctx.is_stopped() {
                return;
            }
            run_stmt(stmt, ctx.clone()).await;
        }
    })
}

fn run_stmt(stmt: ProcessStmt, ctx: ProcessContext) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        match stmt {
            ProcessStmt::Loop(body) => loop {
                if ctx.is_stopped() {
                    return;
                }
                run_stmts(body.clone(), ctx.clone()).await;
            },

            ProcessStmt::On { cond, body } => {
                // Rising-edge semantics: fire body exactly once when condition transitions
                // from false → true. After running, wait for condition to become false before
                // re-arming. This prevents re-firing on unrelated status changes.
                let cond_str = format!("{cond:?}");
                let mut pos = ctx.status.event_head().latest();
                loop {
                    if ctx.is_stopped() {
                        return;
                    }
                    // Wait until condition becomes true.
                    loop {
                        let snap = ctx.status.snapshot();
                        if eval_cond(&cond, &snap) {
                            break;
                        }
                        ctx.set_phase(ProcessPhase::Waiting(cond_str.clone()));
                        let stop_fut = ctx.stop_notify.notified();
                        tokio::pin!(stop_fut);
                        if ctx.is_stopped() {
                            return;
                        }
                        tokio::select! {
                            new_pos = pos.changed() => { pos = new_pos.latest(); }
                            _ = &mut stop_fut => { return; }
                        }
                    }

                    // Condition is true — run body once.
                    ctx.set_phase(ProcessPhase::Idle);
                    run_stmts(body.clone(), ctx.clone()).await;
                    if ctx.is_stopped() {
                        return;
                    }

                    // Wait until condition becomes false (re-arm).
                    loop {
                        let snap = ctx.status.snapshot();
                        if !eval_cond(&cond, &snap) {
                            break;
                        }
                        ctx.set_phase(ProcessPhase::Waiting(cond_str.clone()));
                        let stop_fut = ctx.stop_notify.notified();
                        tokio::pin!(stop_fut);
                        if ctx.is_stopped() {
                            return;
                        }
                        tokio::select! {
                            new_pos = pos.changed() => { pos = new_pos.latest(); }
                            _ = &mut stop_fut => { return; }
                        }
                    }
                }
            }

            ProcessStmt::Delay(ms) => {
                ctx.set_phase(ProcessPhase::Sleeping);
                tokio::time::sleep(tokio::time::Duration::from_millis(ms)).await;
                ctx.set_phase(ProcessPhase::Idle);
            }

            ProcessStmt::DelayStream(path) => {
                let ms = ctx
                    .scope
                    .resolve_stream(&path)
                    .and_then(|s| s.get())
                    .and_then(|v| match v {
                        StreamValue::Int(n) => Some(n as u64),
                        StreamValue::Float(f) => Some(f as u64),
                        _ => None,
                    })
                    .unwrap_or(0);
                if ms > 0 {
                    ctx.set_phase(ProcessPhase::Sleeping);
                    tokio::time::sleep(tokio::time::Duration::from_millis(ms)).await;
                    ctx.set_phase(ProcessPhase::Idle);
                }
            }

            ProcessStmt::Run(path) => {
                let Some(op) = ctx.scope.resolve_operation(&path) else {
                    warn!(path = %path.join("."), "run: operation not found in scope");
                    return;
                };
                // Respect the `when:` precondition — skip if condition is not satisfied.
                if let Some(cond) = &op.condition {
                    let snap = ctx.status.snapshot();
                    if !eval_cond(cond, &snap) {
                        return;
                    }
                }
                let op_key = op.key();
                ctx.set_phase(ProcessPhase::Running(op_key.clone()));

                let result = run_operation(&op, &ctx).await;
                apply_effects(&result, &ctx.status);
                apply_outputs(&result, &ctx.scope, &ctx.status);

                // Mark consumed input streams as "not ready" — the value still
                // exists so `null` stays false (null means no value, not consumed).
                for input_path in &op.inputs {
                    if ctx.scope.resolve_stream(input_path).is_some() {
                        let name = input_path.join(".");
                        let _ = ctx
                            .status
                            .set(&format!("{name}.ready"), StatusValue::Bool(false));
                    }
                }

                // Notify WS that stream values changed (separate from status events).
                if !result.outputs.is_empty() {
                    ctx.stream_seq.send_modify(|v| *v = v.wrapping_add(1));
                }

                // Forward stdout to the shared output log, tagged with op name.
                if !result.stdout.is_empty() {
                    let mut log = ctx.output_log.lock().await;
                    for line in result.stdout.lines() {
                        if log.len() >= 200 {
                            log.pop_front();
                        }
                        log.push_back(format!("[{}] {}", op_key, line));
                    }
                    drop(log);
                    ctx.output_seq.send_modify(|v| *v = v.wrapping_add(1));
                }

                ctx.set_phase(ProcessPhase::Idle);
            }

            ProcessStmt::Set { target, value } => {
                let key = target.join(".");
                if let Err(e) = ctx.status.set(&key, value) {
                    warn!(%e, "set: failed");
                }
            }

            ProcessStmt::If { cond, then, else_ } => {
                let snap = ctx.status.snapshot();
                if eval_cond(&cond, &snap) {
                    run_stmts(then, ctx).await;
                } else if let Some(else_block) = else_ {
                    run_stmts(else_block, ctx).await;
                }
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Operation execution
// ---------------------------------------------------------------------------

/// Public wrapper used by the goal monitor in `runtime.rs`.
pub async fn run_operation_pub(op: &Arc<OperationDef>, ctx: &ProcessContext) -> OperationResult {
    run_operation(op, ctx).await
}

async fn run_operation(op: &Arc<OperationDef>, ctx: &ProcessContext) -> OperationResult {
    // Collect input stream values from scope.
    let mut inputs: HashMap<String, StreamValue> = HashMap::new();
    for path in &op.inputs {
        let key = path.last().cloned().unwrap_or_default();
        if let Some(stream) = ctx.scope.resolve_stream(path)
            && let Some(val) = stream.get()
        {
            inputs.insert(key, val);
        }
    }

    let Some(code) = op.code.as_ref() else {
        // No code → mock: apply first possible_value from each effect.
        return mock_result(op);
    };

    // Use the context model name and the operation's dot-joined path.
    let model_name = ctx.model_name.clone();
    let operation_name = op.name.join(".");

    tracing::info!(target: "asdf_core", model = %model_name, operation = %operation_name, "run");

    // Build cache_outputs: outputs of this operation marked for backend caching.
    let op_name_str = operation_name.as_str();
    let cached = ctx.cached_outputs.read().await;
    let declared_cached: Vec<String> = op
        .outputs
        .iter()
        .filter_map(|p| p.last().cloned())
        .filter(|name| {
            cached
                .get(op_name_str)
                .is_some_and(|s| s.contains(name.as_str()))
        })
        .collect();
    drop(cached);
    // Python returns "result" for single plain return — map declared name to backend key.
    let cache_outputs: Vec<String> = if op.outputs.len() == 1 && !declared_cached.is_empty() {
        vec!["result".to_string()]
    } else {
        declared_cached
    };

    let outcome = ctx
        .executor
        .execute_op(code, inputs, &model_name, &operation_name, cache_outputs)
        .await;

    if outcome.aborted || outcome.error.is_some() {
        if outcome.aborted {
            debug!(op = %op.key(), "operation aborted — applying on_failure effects");
        } else {
            warn!(op = %op.key(), error = ?outcome.error, "operation failed — applying on_failure effects");
        }
        let effects = resolve_effects(&op.on_failure);
        return OperationResult {
            effects,
            outputs: HashMap::new(),
            stdout: outcome.stdout,
            cached_uris: HashMap::new(),
        };
    }

    // Parse backend effect strings into StatusValues.
    let mut effects: Vec<(String, StatusValue)> = Vec::new();
    for (key, val_str) in &outcome.effects {
        let sv = parse_status_value_str(val_str, key);
        effects.push((key.clone(), sv));
    }
    // Do NOT fall back to resolve_effects when the backend returned no explicit effects.
    // op.effects contains planner hints (including indefinite effects from status_outputs).
    // Applying the first possible_value as a fallback would set wrong values (e.g. false
    // for a Bool status whose actual outcome is unknown until verified externally).

    // Remap backend output keys to declared output stream + status names.
    // Python `return x` yields `{"result": x}`. Map positionally when the
    // backend returns a single "result" key and a single declared output.
    let all_declared: Vec<_> = op
        .outputs
        .iter()
        .chain(op.status_outputs.iter())
        .cloned()
        .collect();
    let mut all_outputs = remap_outputs(outcome.outputs, &all_declared);

    // Extract stream outputs
    let outputs: HashMap<String, StreamValue> = op
        .outputs
        .iter()
        .filter_map(|p| {
            let key = p.last().cloned()?;
            all_outputs.remove(&key).map(|v| (key, v))
        })
        .collect();

    // Convert status outputs to effects (override declared placeholder effects)
    for path in &op.status_outputs {
        let key = path.last().cloned().unwrap_or_default();
        if let Some(sv) = all_outputs.remove(&key) {
            let status_key = path.join(".");
            let sv = stream_value_to_status_value(sv);
            if let Some(e) = effects.iter_mut().find(|(k, _)| k == &status_key) {
                e.1 = sv;
            } else {
                effects.push((status_key, sv));
            }
        }
    }

    OperationResult {
        effects,
        outputs,
        stdout: outcome.stdout,
        cached_uris: outcome.cached_uris,
    }
}

/// Map backend output keys to declared stream names where possible.
///
/// The Python backend returns `{"result": value}` for a plain `return`.
/// We remap that to the operation's single declared output name so the
/// stream write resolves correctly.
fn remap_outputs(
    mut raw: HashMap<String, StreamValue>,
    declared: &[crate::model::QPath],
) -> HashMap<String, StreamValue> {
    if raw.len() == 1
        && declared.len() == 1
        && let Some(val) = raw.remove("result")
    {
        let key = declared[0].last().cloned().unwrap_or_default();
        raw.insert(key, val);
    }
    raw
}

fn mock_result(op: &Arc<OperationDef>) -> OperationResult {
    let effects = resolve_effects(&op.effects);
    debug!(op = %op.key(), "mock execute (no code ref)");
    OperationResult {
        effects,
        outputs: HashMap::new(),
        stdout: String::new(),
        cached_uris: HashMap::new(),
    }
}

fn stream_value_to_status_value(v: StreamValue) -> StatusValue {
    match v {
        StreamValue::Bool(b) => StatusValue::Bool(b),
        StreamValue::Int(0) => StatusValue::Bool(false),
        StreamValue::Int(_) => StatusValue::Bool(true),
        StreamValue::BackendRef(_) => StatusValue::Bool(true),
        other => StatusValue::Variant(format!("{other:?}")),
    }
}

fn resolve_effects(entries: &[EffectEntry]) -> Vec<(String, StatusValue)> {
    entries
        .iter()
        .filter_map(|e| {
            let key = e.target.join(".");
            let val = e.possible_values.first()?.clone();
            Some((key, val))
        })
        .collect()
}

fn parse_status_value_str(s: &str, _key: &str) -> StatusValue {
    match s {
        "true" | "1" => StatusValue::Bool(true),
        "false" | "0" => StatusValue::Bool(false),
        other => StatusValue::Variant(other.to_owned()),
    }
}

pub fn apply_effects(result: &OperationResult, status: &Arc<StatusState>) {
    for (key, val) in &result.effects {
        if let Err(e) = status.set(key, val.clone()) {
            warn!(%e, key, "apply_effects: status set failed");
        }
    }
}

pub fn apply_outputs(result: &OperationResult, scope: &Arc<Scope>, status: &Arc<StatusState>) {
    for (name, val) in &result.outputs {
        let path = crate::model::qpath(name);
        if let Some(stream) = scope.resolve_stream(&path) {
            // When the backend cached this output, replace the value with a BackendRef.
            let stored = if let Some(uri) = result.cached_uris.get(name) {
                StreamValue::BackendRef(uri.clone())
            } else {
                val.clone()
            };
            stream.set(stored);
            // Mark stream as ready (has a value) and not null.
            let _ = status.set(&format!("{name}.ready"), StatusValue::Bool(true));
            let _ = status.set(&format!("{name}.null"), StatusValue::Bool(false));
        }
    }
}
