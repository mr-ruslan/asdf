//! Interpreter: orchestrates model instantiation, process execution, and goal monitoring.
//!
//! # Execution model
//!
//! The interpreter maintains a **global scope** that acts as the root of the
//! scope hierarchy. Every model instance gets its own scope with the global scope
//! as parent, so any future built-in definitions automatically propagate to all
//! models.
//!
//! Loading a program works like executing a script:
//! 1. Each model definition is registered in the interpreter.
//! 2. `start()` instantiates a model (and its eager imports), creating child
//!    scopes under the global scope. Imported model scopes are wired as
//!    sub-scopes inside the importing model's scope (Python-style: `import foo`
//!    puts `foo` into the current namespace).
//! 3. After all processes and goal monitors are spawned, the interpreter is in
//!    REPL / server mode — external code can read/write status and streams.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::{Mutex, Notify, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::error::RuntimeError;
use crate::import::{eager_import_order, resolve_inheritance};
use crate::model::{ModelDef, QPath};
use crate::operation::OperationDef;
use crate::process::{
    ExecutorInterface, MockExecutor, ProcessContext, ProcessPhase, execute_process,
};
use crate::scope::{Scope, ScopeItem};
use crate::status::{StatusNode, StatusRef, StatusState, StatusValue};
use crate::stream::{StreamNode, StreamRef, StreamValue};

// ---------------------------------------------------------------------------
// PlannerInterface
// ---------------------------------------------------------------------------

/// Trait implemented by the planner crate. Kept sync to avoid `dyn async fn`.
pub trait PlannerInterface: Send + Sync {
    /// Produce a plan that, when executed, should bring the system from
    /// `snapshot` into a state that satisfies `goal`.
    ///
    /// `ops` is the complete set of operations available in the model —
    /// the planner filters internally for effect-bearing candidates and
    /// searches for probe operations (those with `status_outputs`) among all.
    ///
    /// Returns `None` when no plan can be found, `Some(Plan::empty())` when
    /// the goal is already satisfied.
    fn plan(
        &self,
        snapshot: HashMap<String, StatusValue>,
        goal: &crate::model::GoalDef,
        ops: &[Arc<OperationDef>],
    ) -> Option<crate::plan::Plan>;
}

// ---------------------------------------------------------------------------
// ModelInstance
// ---------------------------------------------------------------------------

/// A live, running instance of a model.
pub struct ModelInstance {
    pub def: Arc<ModelDef>,
    pub scope: Arc<Scope>,
    pub status: Arc<StatusState>,
    /// Shared stop flag. Set to `true` to request termination.
    stopped: Arc<AtomicBool>,
    /// Notified when `stopped` is set — wakes tasks blocked on event awaits.
    stop_notify: Arc<Notify>,
    /// Accumulated stdout lines from all operations (capped at 200).
    pub output_log: Arc<Mutex<VecDeque<String>>>,
    /// Incremented whenever any stream value changes — WS subscribes to this
    /// instead of the status event chain so stream-only updates push immediately.
    pub stream_seq: Arc<watch::Sender<u64>>,
    /// Incremented whenever any process changes phase — WS subscribes to push
    /// process-phase events without waiting for a status or stream change.
    pub process_seq: Arc<watch::Sender<u64>>,
    /// Incremented whenever new stdout lines are appended to output_log — WS
    /// subscribes to push output_log updates not accompanied by other changes.
    pub output_seq: Arc<watch::Sender<u64>>,
    /// Live process phase receivers keyed by process name.
    pub process_phases: HashMap<String, watch::Receiver<ProcessPhase>>,
    /// Per-operation output cache settings: op_name → set of output names to request as backend ref.
    pub cached_outputs: Arc<tokio::sync::RwLock<HashMap<String, HashSet<String>>>>,
    /// Local value cache: URI → fetched StreamValue. Used by distinct bindings to avoid
    /// duplicate gRPC fetches when multiple streams share the same BackendRef.
    pub local_value_cache: Arc<tokio::sync::Mutex<HashMap<String, StreamValue>>>,
    /// Maps original (def-time) stream name → current name after hot-patch renames.
    /// Allows `stream_snapshot` to emit values under the current user-visible name.
    pub stream_name_remap: Arc<std::sync::RwLock<HashMap<String, String>>>,
    _process_handles: Vec<JoinHandle<()>>,
    _goal_handles: Vec<JoinHandle<()>>,
}

impl ModelInstance {
    /// Signal all spawned tasks to stop.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.stop_notify.notify_waiters();
    }

    pub fn get_status(&self, key: &str) -> Option<StatusValue> {
        self.status.get(key)
    }

    pub fn set_status(&self, key: &str, val: StatusValue) -> Result<(), RuntimeError> {
        self.status.set(key, val)
    }

    pub fn get_stream(&self, key: &str) -> Option<StreamValue> {
        let path: QPath = crate::model::qpath(key);
        self.scope.resolve_stream(&path)?.get()
    }

    /// Set a stream value by flat key (e.g. `"temperature"`).
    pub fn set_stream(&self, key: &str, val: StreamValue) -> Result<(), RuntimeError> {
        let path: QPath = crate::model::qpath(key);
        self.scope
            .resolve_stream(&path)
            .ok_or_else(|| RuntimeError::StreamNotFound(key.to_owned()))?
            .set(val);
        // Update ready/null statuses (best-effort — status may not exist if stream has no auto-decl)
        let _ = self.status.set(
            &format!("{key}.ready"),
            crate::status::StatusValue::Bool(true),
        );
        let _ = self.status.set(
            &format!("{key}.null"),
            crate::status::StatusValue::Bool(false),
        );
        Ok(())
    }

    /// Snapshot of all stream values (None means no value has been produced yet).
    pub fn stream_snapshot(&self) -> HashMap<String, Option<StreamValue>> {
        let remap = self
            .stream_name_remap
            .read()
            .unwrap_or_else(|e| e.into_inner());
        self.def
            .streams
            .keys()
            .map(|k| {
                let current = remap.get(k).unwrap_or(k);
                (current.clone(), self.get_stream(current))
            })
            .collect()
    }

    /// Snapshot of current process phases (name → phase string).
    pub fn phase_snapshot(&self) -> HashMap<String, String> {
        self.process_phases
            .iter()
            .map(|(name, rx)| (name.clone(), rx.borrow().as_str()))
            .collect()
    }

    /// Subscribe to stream-change notifications.
    pub fn stream_seq_rx(&self) -> watch::Receiver<u64> {
        self.stream_seq.subscribe()
    }

    /// Subscribe to process-phase-change notifications.
    pub fn process_seq_rx(&self) -> watch::Receiver<u64> {
        self.process_seq.subscribe()
    }

    /// Subscribe to output-log-change notifications.
    pub fn output_seq_rx(&self) -> watch::Receiver<u64> {
        self.output_seq.subscribe()
    }

    /// Mark or unmark a specific operation output for backend-side caching.
    pub async fn set_output_cached(&self, operation: &str, output: &str, cached: bool) {
        let mut map = self.cached_outputs.write().await;
        if cached {
            map.entry(operation.to_owned())
                .or_default()
                .insert(output.to_owned());
        } else {
            if let Some(outputs) = map.get_mut(operation) {
                outputs.remove(output);
                if outputs.is_empty() {
                    map.remove(operation);
                }
            }
        }
    }

    /// Snapshot of cached output settings for WS serialisation.
    pub async fn cached_outputs_snapshot(&self) -> HashMap<String, Vec<String>> {
        self.cached_outputs
            .read()
            .await
            .iter()
            .map(|(op, outs)| (op.clone(), outs.iter().cloned().collect()))
            .collect()
    }

    /// Copy the output log into a Vec (most recent lines, up to `limit`).
    pub fn output_log_snapshot(&self, limit: usize) -> Vec<String> {
        // Try non-blocking; fall back to empty on contention.
        if let Ok(log) = self.output_log.try_lock() {
            log.iter().rev().take(limit).rev().cloned().collect()
        } else {
            Vec::new()
        }
    }
}

impl std::fmt::Debug for ModelInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelInstance")
            .field("name", &self.def.name)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Interpreter
// ---------------------------------------------------------------------------

/// Top-level interpreter: holds model definitions, a global scope, and live instances.
///
/// The **global scope** is the root of the scope hierarchy — all model scopes
/// have it as their parent. It starts empty and is available for future
/// built-in definitions.
pub struct Interpreter {
    /// All resolved model definitions (inheritance applied).
    definitions: HashMap<String, ModelDef>,
    /// Running model instances keyed by model name.
    instances: HashMap<String, Arc<ModelInstance>>,
    /// The task name that each model was last started with (model → task).
    active_tasks: HashMap<String, String>,
    /// Root scope. Parent of all model-level scopes.
    global_scope: Arc<Scope>,
    planner: Arc<dyn PlannerInterface>,
    executor: Arc<dyn ExecutorInterface>,
    /// Source file paths for each model (tracked for Save/Save-As).
    source_files: HashMap<String, PathBuf>,
}

impl Interpreter {
    /// Create a new interpreter from a map of model definitions.
    ///
    /// Inheritance is resolved before the interpreter starts.
    pub fn new(
        definitions: HashMap<String, ModelDef>,
        planner: Arc<dyn PlannerInterface>,
    ) -> Result<Self, RuntimeError> {
        Self::with_executor(definitions, planner, Arc::new(MockExecutor))
    }

    /// Create an interpreter with a custom executor (e.g. a real gRPC backend).
    pub fn with_executor(
        definitions: HashMap<String, ModelDef>,
        planner: Arc<dyn PlannerInterface>,
        executor: Arc<dyn ExecutorInterface>,
    ) -> Result<Self, RuntimeError> {
        let definitions = resolve_inheritance(definitions)?;
        Ok(Self {
            definitions,
            instances: HashMap::new(),
            active_tasks: HashMap::new(),
            global_scope: Arc::new(Scope::new(None)),
            planner,
            executor,
            source_files: HashMap::new(),
        })
    }

    // -----------------------------------------------------------------------
    // Model activation
    // -----------------------------------------------------------------------

    /// Instantiate a model (and its eager imports), then activate the named task.
    pub async fn start(
        &mut self,
        model_name: &str,
        task_name: &str,
    ) -> Result<Arc<ModelInstance>, RuntimeError> {
        let mut order = Vec::new();
        eager_import_order(
            model_name,
            &self.definitions,
            &mut order,
            &mut HashMap::new(),
        );

        for name in order {
            if !self.instances.contains_key(&name) {
                let instance = self.instantiate_model(&name).await?;
                self.instances.insert(name, instance);
            }
        }

        self.activate_task(model_name, task_name).await?;
        self.active_tasks
            .insert(model_name.to_owned(), task_name.to_owned());

        let instance = self
            .instances
            .get(model_name)
            .cloned()
            .ok_or_else(|| RuntimeError::ModelNotFound(model_name.to_owned()))?;

        info!(model = model_name, task = task_name, "started");
        Ok(instance)
    }

    // -----------------------------------------------------------------------
    // Introspection
    // -----------------------------------------------------------------------

    pub fn definitions(&self) -> impl Iterator<Item = (&str, &ModelDef)> {
        self.definitions.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn definition(&self, name: &str) -> Option<&ModelDef> {
        self.definitions.get(name)
    }

    /// Mutable access to a model definition (for the editing API).
    pub fn definition_mut(&mut self, name: &str) -> Option<&mut ModelDef> {
        self.definitions.get_mut(name)
    }

    /// Record (or update) the source file path for a model.
    pub fn set_source_file(&mut self, model: &str, path: PathBuf) {
        self.source_files.insert(model.to_owned(), path);
    }

    /// Retrieve the source file path for a model.
    pub fn source_file(&self, model: &str) -> Option<&Path> {
        self.source_files.get(model).map(PathBuf::as_path)
    }

    pub fn running_models(&self) -> impl Iterator<Item = &str> {
        self.instances.keys().map(String::as_str)
    }

    /// Stop a running model instance and clean up its state.
    /// Returns `true` if the model was running.
    pub fn stop_model(&mut self, model_name: &str) -> bool {
        self.active_tasks.remove(model_name);
        if let Some(instance) = self.instances.remove(model_name) {
            instance.stop();
            true
        } else {
            false
        }
    }

    /// If `model_name` is currently running, stop it, re-instantiate it from the
    /// current (possibly mutated) definition, and restart it with the same task.
    /// Returns `true` if a restart was performed.
    pub async fn restart_if_running(&mut self, model_name: &str) -> Result<bool, RuntimeError> {
        let Some(task_name) = self.active_tasks.get(model_name).cloned() else {
            return Ok(false);
        };
        // Stop and drop the old instance.
        if let Some(old) = self.instances.remove(model_name) {
            old.stop();
        }
        self.start(model_name, &task_name).await?;
        Ok(true)
    }

    pub fn get_status(&self, model: &str, key: &str) -> Option<StatusValue> {
        self.instances.get(model)?.get_status(key)
    }

    pub fn set_status(&self, model: &str, key: &str, val: StatusValue) -> Result<(), RuntimeError> {
        self.instances
            .get(model)
            .ok_or_else(|| RuntimeError::ModelNotFound(model.to_owned()))?
            .set_status(key, val)
    }

    pub fn get_stream(&self, model: &str, key: &str) -> Option<StreamValue> {
        self.instances.get(model)?.get_stream(key)
    }

    pub fn set_stream(&self, model: &str, key: &str, val: StreamValue) -> Result<(), RuntimeError> {
        self.instances
            .get(model)
            .ok_or_else(|| RuntimeError::ModelNotFound(model.to_owned()))?
            .set_stream(key, val)
    }

    pub fn instance(&self, model: &str) -> Option<Arc<ModelInstance>> {
        self.instances.get(model).cloned()
    }

    /// The task name that the named model was last started with, if it is running.
    pub fn active_task(&self, model_name: &str) -> Option<&str> {
        self.active_tasks.get(model_name).map(String::as_str)
    }

    /// Hot-patch a single operation's definition in the running model's scope.
    ///
    /// This updates `op_overrides` in the live `Arc<Scope>`, so any process or
    /// goal-monitor task that holds a reference to that scope will immediately
    /// see the new definition. The stored `ModelDef` must already have been
    /// updated before calling this.
    pub fn hot_patch_operation(&self, model_name: &str, op_name: &str, new_def: Arc<OperationDef>) {
        if let Some(instance) = self.instances.get(model_name) {
            instance.scope.patch_operation(op_name, new_def);
        }
    }

    /// Remove a hot-patch override for an operation (e.g. after the operation is deleted).
    pub fn remove_operation_override(&self, model_name: &str, op_name: &str) {
        if let Some(instance) = self.instances.get(model_name) {
            instance.scope.remove_operation_override(op_name);
        }
    }

    /// Register a stream alias in the running scope so the new name resolves to
    /// the same `StreamRef` as the old name. Must be called after `definition_mut`
    /// has already renamed the stream in the `ModelDef`.
    pub fn hot_patch_stream_rename(&self, model_name: &str, old_name: &str, new_name: &str) {
        let Some(instance) = self.instances.get(model_name) else {
            return;
        };
        // Alias scope so new_name resolves to the same StreamRef as old_name.
        let path = vec![old_name.to_owned()];
        if let Some(stream_ref) = instance.scope.resolve_stream(&path) {
            instance.scope.alias_stream(new_name, stream_ref);
        }
        // Update the name remap so stream_snapshot reports under the new name.
        // Find the def-time key whose current name is old_name (supports chained renames).
        if let Ok(mut remap) = instance.stream_name_remap.write() {
            let def_key = remap
                .iter()
                .find(|(_, v)| v.as_str() == old_name)
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| old_name.to_owned());
            remap.insert(def_key, new_name.to_owned());
        }
    }

    /// Download a backend-cached value by URI.
    ///
    /// Delegates to the executor's `fetch_value` method (no-op on `MockExecutor`).
    pub async fn fetch_backend_value(&self, uri: &str) -> Option<StreamValue> {
        self.executor.fetch_value(uri).await
    }

    /// Shut down the executor (destroys backend sessions, stops background tasks).
    pub async fn shutdown(&self) {
        self.executor.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // Internal: model instantiation
    // -----------------------------------------------------------------------

    async fn instantiate_model(&mut self, name: &str) -> Result<Arc<ModelInstance>, RuntimeError> {
        let def = self
            .definitions
            .get(name)
            .ok_or_else(|| RuntimeError::ModelNotFound(name.to_owned()))?
            .clone();

        // --- Build status nodes ---
        let mut status_nodes: HashMap<String, StatusRef> = HashMap::new();
        for (sname, sdecl) in &def.statuses {
            let node = Arc::new(StatusNode::new(
                vec![sname.clone()],
                sdecl.ty.clone(),
                sdecl.initial_value(),
            ));
            status_nodes.insert(sname.clone(), node);
        }
        let status = Arc::new(StatusState::new(status_nodes.clone()));

        // --- Build stream nodes ---
        let mut stream_nodes: HashMap<String, StreamRef> = HashMap::new();
        for (sname, sdecl) in &def.streams {
            let node = Arc::new(StreamNode::new(vec![sname.clone()], sdecl.ty.clone()));
            stream_nodes.insert(sname.clone(), node);
        }

        // --- Build scope (child of global scope) ---
        let scope = build_scope(
            &def,
            &status_nodes,
            &stream_nodes,
            &self.instances,
            Arc::clone(&self.global_scope),
        );

        // --- Wire stream bindings ---
        let stream_seq = Arc::new(watch::channel(0u64).0);
        let process_seq = Arc::new(watch::channel(0u64).0);
        let output_seq = Arc::new(watch::channel(0u64).0);
        let local_value_cache = Arc::new(tokio::sync::Mutex::new(
            HashMap::<String, StreamValue>::new(),
        ));
        spawn_binding_tasks(
            &def,
            &scope,
            &status,
            Arc::clone(&stream_seq),
            Arc::clone(&self.executor),
            Arc::clone(&local_value_cache),
        );

        let stopped = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());
        let output_log = Arc::new(Mutex::new(VecDeque::new()));

        let instance = Arc::new(ModelInstance {
            def: Arc::new(def),
            scope,
            status,
            stopped,
            stop_notify,
            output_log,
            stream_seq,
            process_seq,
            output_seq,
            cached_outputs: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            local_value_cache,
            stream_name_remap: Arc::new(std::sync::RwLock::new(HashMap::new())),
            process_phases: HashMap::new(),
            _process_handles: Vec::new(),
            _goal_handles: Vec::new(),
        });

        Ok(instance)
    }

    // -----------------------------------------------------------------------
    // Internal: task activation
    // -----------------------------------------------------------------------

    async fn activate_task(
        &mut self,
        model_name: &str,
        task_name: &str,
    ) -> Result<(), RuntimeError> {
        let instance = self
            .instances
            .get(model_name)
            .cloned()
            .ok_or_else(|| RuntimeError::ModelNotFound(model_name.to_owned()))?;

        let task = instance
            .def
            .resolve_task(task_name)
            .ok_or_else(|| RuntimeError::TaskNotFound(task_name.to_owned()))?;

        let stopped = Arc::clone(&instance.stopped);
        let stop_notify = Arc::clone(&instance.stop_notify);

        // --- Spawn process tasks ---
        let mut process_handles: Vec<JoinHandle<()>> = Vec::new();
        let mut process_phases: HashMap<String, watch::Receiver<ProcessPhase>> = HashMap::new();

        for proc_name in &task.processes {
            let Some(proc_def) = instance.def.processes.get(proc_name) else {
                warn!(process = proc_name, "process not found in model — skipping");
                continue;
            };
            let proc_def = Arc::new(proc_def.clone());
            let (phase_tx, phase_rx) = watch::channel(ProcessPhase::Idle);
            process_phases.insert(proc_name.clone(), phase_rx);

            let ctx = ProcessContext {
                scope: Arc::clone(&instance.scope),
                status: Arc::clone(&instance.status),
                executor: Arc::clone(&self.executor),
                stopped: Arc::clone(&stopped),
                stop_notify: Arc::clone(&stop_notify),
                output_log: Arc::clone(&instance.output_log),
                phase_tx: Arc::new(phase_tx),
                stream_seq: Arc::clone(&instance.stream_seq),
                process_seq: Arc::clone(&instance.process_seq),
                output_seq: Arc::clone(&instance.output_seq),
                cached_outputs: Arc::clone(&instance.cached_outputs),
                model_name: model_name.to_owned(),
            };
            let handle = tokio::spawn(execute_process(proc_def, ctx));
            process_handles.push(handle);
            debug!(model = model_name, process = proc_name, "process spawned");
        }

        // --- Spawn goal monitor tasks ---
        let mut goal_handles: Vec<JoinHandle<()>> = Vec::new();
        for goal_name in &task.goals {
            let Some(goal_def) = instance.def.goals.get(goal_name) else {
                warn!(goal = goal_name, "goal not found in model — skipping");
                continue;
            };
            let goal_def = goal_def.clone();

            // Pass ALL local ops — the planner filters for effect-bearing
            // candidates internally and searches for probe ops among the rest.
            let all_ops: Vec<Arc<OperationDef>> = instance
                .scope
                .local_operations()
                .map(|(_, op)| Arc::clone(op))
                .collect();

            let handle = tokio::spawn(run_goal_monitor(
                goal_def,
                all_ops,
                Arc::clone(&instance.status),
                Arc::clone(&instance.scope),
                Arc::clone(&self.planner),
                Arc::clone(&self.executor),
                Arc::clone(&instance.output_log),
                Arc::clone(&stopped),
                Arc::clone(&stop_notify),
                Arc::clone(&instance.stream_seq),
                Arc::clone(&instance.process_seq),
                Arc::clone(&instance.output_seq),
                Arc::clone(&instance.cached_outputs),
                model_name.to_owned(),
            ));
            goal_handles.push(handle);
            debug!(model = model_name, goal = goal_name, "goal monitor spawned");
        }

        // Replace instance with one that has the task handles and phase receivers.
        let new_instance = Arc::new(ModelInstance {
            def: Arc::clone(&instance.def),
            scope: Arc::clone(&instance.scope),
            status: Arc::clone(&instance.status),
            stopped: Arc::clone(&stopped),
            stop_notify: Arc::clone(&stop_notify),
            output_log: Arc::clone(&instance.output_log),
            stream_seq: Arc::clone(&instance.stream_seq),
            process_seq: Arc::clone(&instance.process_seq),
            output_seq: Arc::clone(&instance.output_seq),
            cached_outputs: Arc::clone(&instance.cached_outputs),
            local_value_cache: Arc::clone(&instance.local_value_cache),
            stream_name_remap: Arc::clone(&instance.stream_name_remap),
            process_phases,
            _process_handles: process_handles,
            _goal_handles: goal_handles,
        });
        self.instances.insert(model_name.to_owned(), new_instance);

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Scope construction
// ---------------------------------------------------------------------------

fn build_scope(
    def: &ModelDef,
    status_nodes: &HashMap<String, StatusRef>,
    stream_nodes: &HashMap<String, StreamRef>,
    instances: &HashMap<String, Arc<ModelInstance>>,
    global_scope: Arc<Scope>,
) -> Arc<Scope> {
    let mut scope = Scope::new(Some(global_scope));

    for (name, stream_ref) in stream_nodes {
        scope.insert(name.clone(), ScopeItem::Stream(Arc::clone(stream_ref)));
    }

    for (name, status_ref) in status_nodes {
        scope.insert(name.clone(), ScopeItem::Status(Arc::clone(status_ref)));
    }

    for (name, op_def) in &def.operations {
        scope.insert(name.clone(), ScopeItem::Operation(Arc::new(op_def.clone())));
    }

    for import_entry in &def.imports {
        if !import_entry.template
            && let Some(imported) = instances.get(&import_entry.name)
        {
            scope.insert(
                import_entry.name.clone(),
                ScopeItem::Scope(Arc::clone(&imported.scope)),
            );
        }
    }

    Arc::new(scope)
}

// ---------------------------------------------------------------------------
// Stream binding propagation
// ---------------------------------------------------------------------------

fn spawn_binding_tasks(
    def: &ModelDef,
    scope: &Arc<Scope>,
    status: &Arc<StatusState>,
    stream_seq: Arc<watch::Sender<u64>>,
    executor: Arc<dyn ExecutorInterface>,
    local_value_cache: Arc<tokio::sync::Mutex<HashMap<String, StreamValue>>>,
) {
    for (lhs_path, rhs_path) in &def.bindings {
        let Some(lhs_stream) = scope.resolve_stream(lhs_path) else {
            warn!(path = %lhs_path.join("."), "binding: lhs stream not found");
            continue;
        };
        let Some(rhs_stream) = scope.resolve_stream(rhs_path) else {
            warn!(path = %rhs_path.join("."), "binding: rhs stream not found");
            continue;
        };
        tokio::spawn(propagate_stream(
            rhs_stream,
            lhs_stream,
            Arc::clone(&stream_seq),
        ));
    }

    for (lhs_path, rhs_path) in &def.distinct_bindings {
        let dst_name = lhs_path.last().cloned().unwrap_or_default();
        let Some(lhs_stream) = scope.resolve_stream(lhs_path) else {
            warn!(path = %lhs_path.join("."), "distinct binding: dst stream not found");
            continue;
        };
        let Some(rhs_stream) = scope.resolve_stream(rhs_path) else {
            warn!(path = %rhs_path.join("."), "distinct binding: src stream not found");
            continue;
        };
        tokio::spawn(propagate_stream_distinct(
            rhs_stream,
            lhs_stream,
            Arc::clone(status),
            dst_name,
            Arc::clone(&stream_seq),
            Arc::clone(&executor),
            Arc::clone(&local_value_cache),
        ));
    }
}

async fn propagate_stream(src: StreamRef, dst: StreamRef, stream_seq: Arc<watch::Sender<u64>>) {
    loop {
        if let Some(val) = src.get() {
            dst.set(val);
            stream_seq.send_modify(|v| *v = v.wrapping_add(1));
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
    }
}

/// Propagate `src → dst` only when the value changes (distinct semantics).
/// Sets `<dst_name>.ready = true` in status to fire the ChangeEvent so
/// `on(...)` conditions in processes wake on each genuinely new value.
///
/// When `src` holds a `BackendRef`, the real value is fetched from the executor
/// before comparison — otherwise distinct would treat every cache handle as a
/// new value and fire spuriously.  If the fetch fails the cycle is skipped.
async fn propagate_stream_distinct(
    src: StreamRef,
    dst: StreamRef,
    status: Arc<StatusState>,
    dst_name: String,
    stream_seq: Arc<watch::Sender<u64>>,
    executor: Arc<dyn ExecutorInterface>,
    local_cache: Arc<tokio::sync::Mutex<HashMap<String, StreamValue>>>,
) {
    let ready_key = format!("{dst_name}.ready");
    let null_key = format!("{dst_name}.null");
    let mut prev: Option<StreamValue> = None;
    loop {
        if let Some(raw) = src.get() {
            // Resolve BackendRef to a real value for meaningful comparison.
            let val = if let StreamValue::BackendRef(ref uri) = raw {
                // Check local cache first to avoid duplicate gRPC fetches.
                let cached = local_cache.lock().await.get(uri).cloned();
                if let Some(v) = cached {
                    v
                } else {
                    match executor.fetch_value(uri).await {
                        Some(real) => {
                            local_cache.lock().await.insert(uri.clone(), real.clone());
                            real
                        }
                        None => {
                            tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                            continue;
                        }
                    }
                }
            } else {
                raw
            };

            if Some(&val) != prev.as_ref() {
                dst.set(val.clone());
                prev = Some(val);
                stream_seq.send_modify(|v| *v = v.wrapping_add(1));
                // Fire status ChangeEvent so `on(...)` conditions re-check.
                let _ = status.set(&ready_key, crate::status::StatusValue::Bool(true));
                let _ = status.set(&null_key, crate::status::StatusValue::Bool(false));
            }
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------
// Goal monitor
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn run_goal_monitor(
    goal: crate::model::GoalDef,
    all_ops: Vec<Arc<OperationDef>>,
    status: Arc<StatusState>,
    scope: Arc<Scope>,
    planner: Arc<dyn PlannerInterface>,
    executor: Arc<dyn ExecutorInterface>,
    output_log: Arc<Mutex<VecDeque<String>>>,
    stopped: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    stream_seq: Arc<watch::Sender<u64>>,
    process_seq: Arc<watch::Sender<u64>>,
    output_seq: Arc<watch::Sender<u64>>,
    cached_outputs: Arc<tokio::sync::RwLock<HashMap<String, HashSet<String>>>>,
    model_name: String,
) {
    info!(goal = %goal.name, "goal monitor active");

    let mut pos = status.event_head().latest();

    // Operations that have been tried during the current recovery session
    // without achieving the goal. Excluded from planning until the goal is
    // satisfied (external fix) or an external status change resets the session.
    let mut exhausted: HashSet<String> = HashSet::new();

    loop {
        if stopped.load(Ordering::Acquire) {
            break;
        }

        let snap = status.snapshot();
        if goal.is_satisfied(&snap) {
            // Goal restored — reset escalation state for the next violation.
            if !exhausted.is_empty() {
                info!(target: "asdf_core", goal = %goal.name, "goal satisfied");
                exhausted.clear();
            }
        } else {
            info!(target: "asdf_core", goal = %goal.name, excluded = exhausted.len(), "goal violated — planning");

            // Offer the planner only ops that haven't already been tried and
            // confirmed ineffective in this recovery session.
            let available: Vec<Arc<OperationDef>> = all_ops
                .iter()
                .filter(|op| !exhausted.contains(&op.key()))
                .cloned()
                .collect();

            match planner.plan(snap, &goal, &available) {
                None => {
                    if exhausted.is_empty() {
                        warn!(goal = %goal.name, "no plan found");
                    } else {
                        warn!(
                            goal = %goal.name,
                            tried = ?exhausted.iter().collect::<Vec<_>>(),
                            "goal unreachable — all options exhausted, waiting for external change"
                        );
                    }
                    // Don't spin: fall through to the event-wait below so we
                    // block until something in the system changes externally.
                }
                Some(plan) => {
                    info!(
                        target: "asdf_core",
                        goal = %goal.name,
                        stages = plan.stages.len(),
                        ops = plan.total_ops(),
                        "executing plan"
                    );
                    'stages: for stage in &plan.stages {
                        for op in &stage.ops {
                            if stopped.load(Ordering::Acquire) {
                                break 'stages;
                            }

                            // Build a minimal context for goal-monitor execution.
                            let (phase_tx, _phase_rx) = watch::channel(ProcessPhase::Idle);
                            let ctx = ProcessContext {
                                scope: Arc::clone(&scope),
                                status: Arc::clone(&status),
                                executor: Arc::clone(&executor),
                                stopped: Arc::clone(&stopped),
                                stop_notify: Arc::clone(&stop_notify),
                                output_log: Arc::clone(&output_log),
                                phase_tx: Arc::new(phase_tx),
                                stream_seq: Arc::clone(&stream_seq),
                                process_seq: Arc::clone(&process_seq),
                                output_seq: Arc::clone(&output_seq),
                                cached_outputs: Arc::clone(&cached_outputs),
                                model_name: model_name.clone(),
                            };

                            let result = crate::process::run_operation_pub(op, &ctx).await;
                            crate::process::apply_effects(&result, &status);
                            crate::process::apply_outputs(&result, &scope, &status);
                            if !result.outputs.is_empty() {
                                stream_seq.send_modify(|v| *v = v.wrapping_add(1));
                            }
                            if !result.stdout.is_empty() {
                                let mut log = output_log.lock().await;
                                for line in result.stdout.lines() {
                                    if log.len() >= 200 {
                                        log.pop_front();
                                    }
                                    log.push_back(line.to_owned());
                                }
                                drop(log);
                                output_seq.send_modify(|v| *v = v.wrapping_add(1));
                            }
                        }

                        // After a probe stage, re-check the goal: the probe may have
                        // confirmed it is already satisfied, making remaining stages unnecessary.
                        if stage.is_probe && goal.is_satisfied(&status.snapshot()) {
                            info!(target: "asdf_core", goal = %goal.name, "goal satisfied after probe stage — stopping plan");
                            break 'stages;
                        }
                    }

                    // If the goal is still violated after executing the full plan,
                    // the action ops we ran didn't help. Exclude them from the next
                    // planning attempt so the planner escalates to alternatives.
                    if !goal.is_satisfied(&status.snapshot()) {
                        for stage in &plan.stages {
                            if !stage.is_probe {
                                for op in &stage.ops {
                                    debug!(
                                        goal = %goal.name,
                                        op = %op.key(),
                                        "op did not achieve goal — excluding from next plan"
                                    );
                                    exhausted.insert(op.key());
                                }
                            }
                        }
                    }
                }
            }
        }

        if stopped.load(Ordering::Acquire) {
            break;
        }

        let stop_fut = stop_notify.notified();
        tokio::pin!(stop_fut);
        if stopped.load(Ordering::Acquire) {
            break;
        }

        tokio::select! {
            new_pos = pos.changed() => {
                pos = new_pos.latest();
            }
            _ = &mut stop_fut => {
                break;
            }
        }
    }

    info!(goal = %goal.name, "goal monitor stopped");
}
