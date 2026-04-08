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

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::error::RuntimeError;
use crate::import::{eager_import_order, resolve_inheritance};
use crate::model::{ModelDef, QPath};
use crate::operation::OperationDef;
use crate::process::{Executor, ProcessContext, execute_process};
use crate::scope::{Scope, ScopeItem};
use crate::status::{StatusNode, StatusRef, StatusState, StatusValue};
use crate::stream::{StreamNode, StreamRef, StreamValue};

// ---------------------------------------------------------------------------
// PlannerInterface
// ---------------------------------------------------------------------------

/// Trait implemented by the planner crate. Kept sync to avoid `dyn async fn`.
pub trait PlannerInterface: Send + Sync {
    fn plan(
        &self,
        snapshot: HashMap<String, StatusValue>,
        goal: &crate::model::GoalDef,
        ops: &[Arc<OperationDef>],
    ) -> Option<Vec<QPath>>;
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
        Ok(())
    }

    /// Snapshot of all stream values (None means no value has been produced yet).
    pub fn stream_snapshot(&self) -> HashMap<String, Option<StreamValue>> {
        self.def
            .streams
            .keys()
            .map(|k| (k.clone(), self.get_stream(k)))
            .collect()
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
    /// Root scope. Parent of all model-level scopes.
    global_scope: Arc<Scope>,
    planner: Arc<dyn PlannerInterface>,
    executor: Executor,
}

impl Interpreter {
    /// Create a new interpreter from a map of model definitions.
    ///
    /// Inheritance is resolved before the interpreter starts.
    pub fn new(
        definitions: HashMap<String, ModelDef>,
        planner: Arc<dyn PlannerInterface>,
    ) -> Result<Self, RuntimeError> {
        let definitions = resolve_inheritance(definitions)?;
        Ok(Self {
            definitions,
            instances: HashMap::new(),
            global_scope: Arc::new(Scope::new(None)),
            planner,
            executor: Executor::Mock,
        })
    }

    // -----------------------------------------------------------------------
    // Model activation
    // -----------------------------------------------------------------------

    /// Instantiate a model (and its eager imports), then activate the named task.
    ///
    /// Imported model scopes are inserted into the importing model's scope under
    /// their model name, mirroring Python's `import foo` putting `foo` into the
    /// current namespace.
    pub async fn start(
        &mut self,
        model_name: &str,
        task_name: &str,
    ) -> Result<Arc<ModelInstance>, RuntimeError> {
        // Determine instantiation order (imports before consumers).
        let mut order = Vec::new();
        eager_import_order(
            model_name,
            &self.definitions,
            &mut order,
            &mut HashMap::new(),
        );

        // Instantiate all dependencies first (if not already running).
        for name in order {
            if !self.instances.contains_key(&name) {
                let instance = self.instantiate_model(&name).await?;
                self.instances.insert(name, instance);
            }
        }

        self.activate_task(model_name, task_name).await?;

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

    /// Iterate all model definitions (static, resolved).
    pub fn definitions(&self) -> impl Iterator<Item = (&str, &ModelDef)> {
        self.definitions.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Get a single model definition by name.
    pub fn definition(&self, name: &str) -> Option<&ModelDef> {
        self.definitions.get(name)
    }

    /// Names of all currently running model instances.
    pub fn running_models(&self) -> impl Iterator<Item = &str> {
        self.instances.keys().map(String::as_str)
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
        spawn_binding_tasks(&def, &scope);

        let stopped = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());

        let instance = Arc::new(ModelInstance {
            def: Arc::new(def),
            scope,
            status,
            stopped,
            stop_notify,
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
        for proc_name in &task.processes {
            let Some(proc_def) = instance.def.processes.get(proc_name) else {
                warn!(process = proc_name, "process not found in model — skipping");
                continue;
            };
            let proc_def = Arc::new(proc_def.clone());
            let ctx = ProcessContext {
                scope: Arc::clone(&instance.scope),
                status: Arc::clone(&instance.status),
                executor: self.executor.clone(),
                stopped: Arc::clone(&stopped),
                stop_notify: Arc::clone(&stop_notify),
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

            // Only operations with declared effects are visible to the planner.
            let ops_with_effects: Vec<Arc<OperationDef>> = instance
                .scope
                .local_operations()
                .filter(|(_, op)| op.has_effects())
                .map(|(_, op)| Arc::clone(op))
                .collect();

            let handle = tokio::spawn(run_goal_monitor(
                goal_def,
                ops_with_effects,
                Arc::clone(&instance.status),
                Arc::clone(&instance.scope),
                Arc::clone(&self.planner),
                self.executor.clone(),
                Arc::clone(&stopped),
                Arc::clone(&stop_notify),
            ));
            goal_handles.push(handle);
            debug!(model = model_name, goal = goal_name, "goal monitor spawned");
        }

        // Replace the instance entry with one that holds the task handles.
        let new_instance = Arc::new(ModelInstance {
            def: Arc::clone(&instance.def),
            scope: Arc::clone(&instance.scope),
            status: Arc::clone(&instance.status),
            stopped: Arc::clone(&stopped),
            stop_notify: Arc::clone(&stop_notify),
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
    // Model scope inherits from the global scope so any future built-ins are
    // accessible from every model without explicit qualification.
    let mut scope = Scope::new(Some(global_scope));

    // Insert stream nodes.
    for (name, stream_ref) in stream_nodes {
        scope.insert(name.clone(), ScopeItem::Stream(Arc::clone(stream_ref)));
    }

    // Insert status nodes.
    for (name, status_ref) in status_nodes {
        scope.insert(name.clone(), ScopeItem::Status(Arc::clone(status_ref)));
    }

    // Insert operations.
    for (name, op_def) in &def.operations {
        scope.insert(name.clone(), ScopeItem::Operation(Arc::new(op_def.clone())));
    }

    // Wire eagerly imported model scopes as sub-scopes.
    // This mirrors Python's `import foo` — `foo` becomes a name in the current
    // scope, and `foo.bar` resolves into the imported model's scope.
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

/// Spawn a background task for each `lhs ~ rhs` stream binding.
fn spawn_binding_tasks(def: &ModelDef, scope: &Arc<Scope>) {
    for (lhs_path, rhs_path) in &def.bindings {
        let Some(lhs_stream) = scope.resolve_stream(lhs_path) else {
            warn!(path = %lhs_path.join("."), "binding: lhs stream not found");
            continue;
        };
        let Some(rhs_stream) = scope.resolve_stream(rhs_path) else {
            warn!(path = %rhs_path.join("."), "binding: rhs stream not found");
            continue;
        };
        tokio::spawn(propagate_stream(rhs_stream, lhs_stream));
    }
}

/// Continuously copy `src` value into `dst` (polling every 50 ms).
async fn propagate_stream(src: StreamRef, dst: StreamRef) {
    loop {
        if let Some(val) = src.get() {
            dst.set(val);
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
    ops_with_effects: Vec<Arc<OperationDef>>,
    status: Arc<StatusState>,
    scope: Arc<Scope>,
    planner: Arc<dyn PlannerInterface>,
    executor: Executor,
    stopped: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
) {
    info!(goal = %goal.name, "goal monitor active");

    // Start at the current head of the change-event chain.
    let mut pos = status.event_head().latest();

    loop {
        if stopped.load(Ordering::Acquire) {
            break;
        }

        let snap = status.snapshot();
        if !goal.is_satisfied(&snap) {
            debug!(goal = %goal.name, "goal violated — planning");

            match planner.plan(snap, &goal, &ops_with_effects) {
                None => {
                    warn!(goal = %goal.name, "no plan found");
                }
                Some(plan) => {
                    debug!(goal = %goal.name, steps = plan.len(), "executing plan");
                    for op_path in &plan {
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        let Some(op) = scope.resolve_operation(op_path) else {
                            warn!(path = %op_path.join("."), "plan op not found in scope");
                            continue;
                        };
                        let result = executor.execute(&op, &status, &scope).await;
                        for (key, val) in &result.effects {
                            if let Err(e) = status.set(key, val.clone()) {
                                warn!(%e, "goal monitor: failed to apply effect");
                            }
                        }
                    }
                }
            }
        }

        if stopped.load(Ordering::Acquire) {
            break;
        }

        // Wait for the next status change. Create the stop future BEFORE
        // re-checking the stop flag to close the TOCTOU window.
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
