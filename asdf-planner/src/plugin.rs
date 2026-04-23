//! Planner plugin system: cost and resource plugins.
//!
//! Plugins extend the planner's cost model and resource-constraint system.
//! Each plugin reads values from an operation's `spec` map (raw string values
//! declared in the `.asdf` file with `spec: { key: "value" }`) and contributes
//! either a cost scalar or a set of resource requirements.
//!
//! # Built-in plugins
//!
//! | Plugin | Spec key | Contribution |
//! |---|---|---|
//! | `BaseCostPlugin` | `cost` | Direct cost scalar (`"1.5"`) |
//! | `ComplexityPlugin` | `complexity` | Cost scaled by input count: `c * (1 + log2(1 + n))` |
//! | `MemoryPlugin` | `memory` | Memory resource (`"512MB"`, `"2GB"`, …) |
//! | `RunUnitPlugin` | `run_unit` | CPU/GPU resource (`"cpu"`, `"gpu"`, `"cpu:2"`, …) |
//!
//! # Extending
//!
//! Call `PluginManager::register_cost_plugin` or `register_resource_plugin`
//! before passing the manager to `SmartPlanner::with_plugins`.

use std::collections::HashMap;

use asdf_core::operation::OperationDef;

// ---------------------------------------------------------------------------
// CostPlugin
// ---------------------------------------------------------------------------

/// Contributes a cost scalar for a single operation.
///
/// The planner sums all cost contributions; if the total is zero (no plugin
/// fires), a default cost of `1.0` is used so that A* still makes progress.
pub trait CostPlugin: Send + Sync {
    /// Return the cost contribution for `op`, or `None` to abstain.
    fn cost(&self, op: &OperationDef) -> Option<f64>;
}

// ---------------------------------------------------------------------------
// ResourcePlugin
// ---------------------------------------------------------------------------

/// Describes resource requirements of an operation and system capacity.
///
/// Two operations may run in the same `PlanStage` only if their *combined*
/// requirements do not exceed capacity for any resource.
pub trait ResourcePlugin: Send + Sync {
    /// How much of each resource `op` consumes. Keys are resource names.
    fn requirements(&self, op: &OperationDef) -> HashMap<String, f64>;
    /// Total system capacity for each resource managed by this plugin.
    fn capacity(&self) -> HashMap<String, f64>;
}

// ---------------------------------------------------------------------------
// BaseCostPlugin
// ---------------------------------------------------------------------------

/// Reads the `cost` spec key as a direct f64 scalar.
///
/// ```asdf
/// op foo:
///   spec: { cost: "2.5" }
/// ```
pub struct BaseCostPlugin;

impl CostPlugin for BaseCostPlugin {
    fn cost(&self, op: &OperationDef) -> Option<f64> {
        op.spec.get("cost")?.parse::<f64>().ok()
    }
}

// ---------------------------------------------------------------------------
// ComplexityPlugin
// ---------------------------------------------------------------------------

/// Reads the `complexity` spec key and scales it by the number of inputs.
///
/// Formula: `complexity * (1 + log2(1 + input_count))`
///
/// This captures the intuition that an operation that processes more input
/// streams is more expensive at the same base complexity level.
///
/// ```asdf
/// op aggregate:
///   in: [a, b, c]
///   spec: { complexity: "3.0" }
/// ```
pub struct ComplexityPlugin;

impl CostPlugin for ComplexityPlugin {
    fn cost(&self, op: &OperationDef) -> Option<f64> {
        let base: f64 = op.spec.get("complexity")?.parse().ok()?;
        let n = op.inputs.len() as f64;
        Some(base * (1.0 + (1.0 + n).log2()))
    }
}

// ---------------------------------------------------------------------------
// MemoryPlugin
// ---------------------------------------------------------------------------

/// Reads the `memory` spec key and contributes a `"memory"` resource.
///
/// Accepted suffixes: `KB`, `MB`, `GB`. Bare numbers are treated as bytes.
///
/// Default system capacity: 4 GB.
///
/// ```asdf
/// op train_model:
///   spec: { memory: "2GB" }
/// ```
pub struct MemoryPlugin;

impl MemoryPlugin {
    fn parse_bytes(s: &str) -> Option<f64> {
        let s = s.trim();
        if let Some(n) = s.strip_suffix("GB") {
            n.trim().parse::<f64>().ok().map(|v| v * 1_073_741_824.0)
        } else if let Some(n) = s.strip_suffix("MB") {
            n.trim().parse::<f64>().ok().map(|v| v * 1_048_576.0)
        } else if let Some(n) = s.strip_suffix("KB") {
            n.trim().parse::<f64>().ok().map(|v| v * 1_024.0)
        } else {
            s.parse::<f64>().ok()
        }
    }
}

impl ResourcePlugin for MemoryPlugin {
    fn requirements(&self, op: &OperationDef) -> HashMap<String, f64> {
        let mut map = HashMap::new();
        if let Some(bytes) = op.spec.get("memory").and_then(|s| Self::parse_bytes(s)) {
            map.insert("memory".to_owned(), bytes);
        }
        map
    }

    fn capacity(&self) -> HashMap<String, f64> {
        let mut map = HashMap::new();
        map.insert("memory".to_owned(), 4.0 * 1_073_741_824.0);
        map
    }
}

// ---------------------------------------------------------------------------
// RunUnitPlugin
// ---------------------------------------------------------------------------

/// Reads the `run_unit` spec key and contributes CPU or GPU resources.
///
/// Formats:
/// - `"cpu"` — 1 CPU unit
/// - `"gpu"` — 1 GPU unit
/// - `"cpu:4"` — 4 CPU units
/// - `"gpu:2"` — 2 GPU units
///
/// Default capacity: 4 CPUs, 1 GPU.
///
/// ```asdf
/// op inference:
///   spec: { run_unit: "gpu" }
/// ```
pub struct RunUnitPlugin;

impl RunUnitPlugin {
    fn parse_run_unit(s: &str) -> HashMap<String, f64> {
        let mut map = HashMap::new();
        let s = s.trim();
        if let Some((kind, count)) = s.split_once(':') {
            if let Ok(n) = count.trim().parse::<f64>() {
                map.insert(kind.trim().to_owned(), n);
            }
        } else if !s.is_empty() {
            map.insert(s.to_owned(), 1.0);
        }
        map
    }
}

impl ResourcePlugin for RunUnitPlugin {
    fn requirements(&self, op: &OperationDef) -> HashMap<String, f64> {
        op.spec
            .get("run_unit")
            .map(|s| Self::parse_run_unit(s))
            .unwrap_or_default()
    }

    fn capacity(&self) -> HashMap<String, f64> {
        let mut map = HashMap::new();
        map.insert("cpu".to_owned(), 4.0);
        map.insert("gpu".to_owned(), 1.0);
        map
    }
}

// ---------------------------------------------------------------------------
// PluginManager
// ---------------------------------------------------------------------------

/// Aggregates cost and resource plugins for use by the planner.
pub struct PluginManager {
    cost_plugins: Vec<Box<dyn CostPlugin>>,
    resource_plugins: Vec<Box<dyn ResourcePlugin>>,
}

impl PluginManager {
    /// Create a manager pre-loaded with all four built-in plugins.
    pub fn new() -> Self {
        Self {
            cost_plugins: vec![
                Box::new(BaseCostPlugin),
                Box::new(ComplexityPlugin),
            ],
            resource_plugins: vec![
                Box::new(MemoryPlugin),
                Box::new(RunUnitPlugin),
            ],
        }
    }

    /// Register an additional cost plugin (appended after built-ins).
    pub fn register_cost_plugin(&mut self, plugin: Box<dyn CostPlugin>) {
        self.cost_plugins.push(plugin);
    }

    /// Register an additional resource plugin (appended after built-ins).
    pub fn register_resource_plugin(&mut self, plugin: Box<dyn ResourcePlugin>) {
        self.resource_plugins.push(plugin);
    }

    /// Total cost of an operation: sum of all cost-plugin contributions.
    ///
    /// Returns `1.0` when no plugin fires, ensuring A* always makes progress.
    pub fn total_cost(&self, op: &OperationDef) -> f64 {
        let sum: f64 = self.cost_plugins.iter().filter_map(|p| p.cost(op)).sum();
        if sum == 0.0 { 1.0 } else { sum }
    }

    /// Combined resource requirements from all resource plugins for `op`.
    pub fn resource_requirements(&self, op: &OperationDef) -> HashMap<String, f64> {
        let mut combined: HashMap<String, f64> = HashMap::new();
        for plugin in &self.resource_plugins {
            for (k, v) in plugin.requirements(op) {
                *combined.entry(k).or_insert(0.0) += v;
            }
        }
        combined
    }

    /// Combined system capacity across all resource plugins.
    ///
    /// Each resource key is owned by at most one plugin; the first plugin
    /// that declares a key wins.
    pub fn capacity(&self) -> HashMap<String, f64> {
        let mut combined: HashMap<String, f64> = HashMap::new();
        for plugin in &self.resource_plugins {
            for (k, v) in plugin.capacity() {
                combined.entry(k).or_insert(v);
            }
        }
        combined
    }

    /// True if `a` and `b` can execute in the same stage without exceeding
    /// any resource capacity.
    pub fn can_run_parallel(&self, a: &OperationDef, b: &OperationDef) -> bool {
        let a_req = self.resource_requirements(a);
        let b_req = self.resource_requirements(b);
        let cap = self.capacity();

        for (res, a_val) in &a_req {
            let b_val = b_req.get(res).copied().unwrap_or(0.0);
            let limit = cap.get(res).copied().unwrap_or(f64::INFINITY);
            if a_val + b_val > limit {
                return false;
            }
        }
        for (res, b_val) in &b_req {
            if a_req.contains_key(res) {
                continue; // already checked above
            }
            let limit = cap.get(res).copied().unwrap_or(f64::INFINITY);
            if *b_val > limit {
                return false;
            }
        }
        true
    }
}

impl Default for PluginManager {
    fn default() -> Self {
        Self::new()
    }
}
