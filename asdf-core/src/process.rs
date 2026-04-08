//! Process definitions and async interpreter.
//!
//! A `ProcessDef` is the static description of a process (its statement tree).
//! `execute_process` runs it as a tokio task.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::error::RuntimeError;
use crate::model::QPath;
use crate::operation::{CondExpr, OperationDef};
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
}

// ---------------------------------------------------------------------------
// Executor enum (avoids `dyn async fn` complexity)
// ---------------------------------------------------------------------------

/// Concrete executor variants. Add new backends here as the system grows.
#[derive(Clone)]
pub enum Executor {
    Mock,
}

impl Executor {
    /// Execute an operation and return its result.
    ///
    /// `MockExecutor` picks the *first* `possible_value` from each effect
    /// (optimistic — best-case assumption for testing/planning).
    pub async fn execute(
        &self,
        op: &OperationDef,
        _status: &Arc<StatusState>,
        _scope: &Arc<Scope>,
    ) -> OperationResult {
        match self {
            Self::Mock => mock_execute(op),
        }
    }
}

fn mock_execute(op: &OperationDef) -> OperationResult {
    let effects = op
        .effects
        .iter()
        .filter_map(|e| {
            let key = e.target.join(".");
            let val = e.possible_values.first()?.clone();
            Some((key, val))
        })
        .collect();

    debug!(op = %op.key(), "mock execute");

    OperationResult {
        effects,
        outputs: HashMap::new(),
    }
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
    pub executor: Executor,
    /// Shared stop flag. Set to `true` to request termination.
    pub stopped: Arc<AtomicBool>,
    /// Notified when the stop flag is set — wakes tasks blocked on event waits.
    pub stop_notify: Arc<tokio::sync::Notify>,
}

impl ProcessContext {
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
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
///
/// Returns a boxed future to allow mutual recursion with `run_stmt`.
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
                // Start at the current head and fast-forward to the latest change.
                let mut pos = ctx.status.event_head().latest();
                loop {
                    if ctx.is_stopped() {
                        return;
                    }
                    let snap = ctx.status.snapshot();
                    if eval_cond(&cond, &snap) {
                        run_stmts(body.clone(), ctx.clone()).await;
                        if ctx.is_stopped() {
                            return;
                        }
                        // Fast-forward past any changes that happened during body.
                        pos = ctx.status.event_head().latest();
                    } else {
                        // Create the notified future BEFORE re-checking the stop flag
                        // to avoid a TOCTOU race where stop fires between the check and
                        // entering the select.
                        let stop_fut = ctx.stop_notify.notified();
                        tokio::pin!(stop_fut);
                        if ctx.is_stopped() {
                            return;
                        }
                        tokio::select! {
                            new_pos = pos.changed() => {
                                pos = new_pos.latest();
                            }
                            _ = &mut stop_fut => {
                                return;
                            }
                        }
                    }
                }
            }

            ProcessStmt::Delay(ms) => {
                tokio::time::sleep(tokio::time::Duration::from_millis(ms)).await;
            }

            ProcessStmt::Run(path) => {
                let Some(op) = ctx.scope.resolve_operation(&path) else {
                    warn!(path = %path.join("."), "run: operation not found in scope");
                    return;
                };
                let result = ctx.executor.execute(&op, &ctx.status, &ctx.scope).await;
                apply_effects(&result, &ctx.status);
                apply_outputs(&result, &ctx.scope);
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

fn apply_effects(result: &OperationResult, status: &Arc<StatusState>) {
    for (key, val) in &result.effects {
        if let Err(e) = status.set(key, val.clone()) {
            warn!(%e, key, "apply_effects: status set failed");
        }
    }
}

fn apply_outputs(result: &OperationResult, scope: &Arc<Scope>) {
    for (name, val) in &result.outputs {
        let path = crate::model::qpath(name);
        if let Some(stream) = scope.resolve_stream(&path) {
            stream.set(val.clone());
        }
    }
}
