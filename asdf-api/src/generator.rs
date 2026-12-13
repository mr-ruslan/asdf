//! ASDF source generator: serialises a `ModelDef` back to `.asdf` text.
//!
//! The generated file is valid ASDF source.  Every movable graph object gets a
//! trailing `#@ui pos:x,y` comment (and `view:expanded`) so the next load can
//! restore UI positions.  Note: `#@ui` (no space before `@`) ensures the
//! preprocessor does not interpret `@` as an inline-block marker.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use asdf_core::model::{GoalDef, ModelDef, StatusDecl, StreamDecl, TaskDef};
use asdf_core::operation::{CmpOp, CodeRef, CondExpr, EffectEntry, OperationDef};
use asdf_core::process::{ProcessDef, ProcessStmt};
use asdf_core::status::{StatusType, StatusValue};
use asdf_core::stream::StreamType;

// ---------------------------------------------------------------------------
// LayoutMeta — sent by the frontend alongside a Save request
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutMeta {
    /// `"stream:foo"` / `"op:bar"` / `"status:baz"` → [x, y]
    #[serde(default)]
    pub positions: HashMap<String, [f64; 2]>,
    /// `"op:bar"` / `"stream:foo"` → `"expanded"` | `"compressed"`
    #[serde(default)]
    pub views: HashMap<String, String>,
    /// `"status:baz"` → [x, y] for detached (free-floating) status nodes
    #[serde(default)]
    pub detachments: HashMap<String, [f64; 2]>,
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Parse UI layout hints from ASDF source comments and return a [`LayoutMeta`].
///
/// Two comment forms are recognised:
/// - Per-element trailing comment: `  #@ui pos:x,y [view:expanded]`
///   on the same line as `stream`, `status`, or `operation` declarations.
/// - Model-level `#@ui detach:{json}` — detached status positions (stream-owned
///   statuses that are not individually listed in source).
pub fn extract_layout(src: &str) -> LayoutMeta {
    let mut positions = HashMap::new();
    let mut views = HashMap::new();
    let mut detachments = HashMap::new();

    for line in src.lines() {
        let trimmed = line.trim();

        // Model-level: detached status positions
        if let Some(rest) = trimmed.strip_prefix("#@ui detach:")
            && let Ok(map) = serde_json::from_str::<HashMap<String, [f64; 2]>>(rest.trim())
        {
            detachments = map;
            continue;
        }

        // Per-element: `#@ui pos:x,y [view:word]`
        let Some(ui_off) = line.find("#@ui pos:") else {
            continue;
        };
        let ui = &line[ui_off + "#@ui pos:".len()..];
        let (coord_str, rest_after) = ui.split_once(' ').unwrap_or((ui, ""));
        let Some((xs, ys)) = coord_str.split_once(',') else {
            continue;
        };
        let (Ok(x), Ok(y)) = (xs.parse::<f64>(), ys.parse::<f64>()) else {
            continue;
        };

        let view = rest_after
            .split_whitespace()
            .find_map(|t| t.strip_prefix("view:"))
            .unwrap_or("")
            .to_owned();

        // Determine kind:name from the beginning of the line.
        let decl = line.trim_start();
        let key = if let Some(r) = decl.strip_prefix("stream ") {
            let name = r.split(':').next().unwrap_or("").trim();
            if name.is_empty() {
                continue;
            }
            format!("stream:{name}")
        } else if let Some(r) = decl.strip_prefix("status ") {
            let name = r.split(':').next().unwrap_or("").trim();
            if name.is_empty() {
                continue;
            }
            format!("status:{name}")
        } else if let Some(r) = decl
            .strip_prefix("operation ")
            .or_else(|| decl.strip_prefix("op "))
        {
            let name = r
                .split(|c: char| c == '{' || c.is_whitespace())
                .next()
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                continue;
            }
            format!("op:{name}")
        } else {
            continue;
        };

        positions.insert(key.clone(), [x, y]);
        if !view.is_empty() {
            views.insert(key, view);
        }
    }

    LayoutMeta {
        positions,
        views,
        detachments,
    }
}

pub fn generate(def: &ModelDef, layout: &LayoutMeta) -> String {
    let mut out = String::new();
    out.push_str(&format!("model {} {{\n", def.name));

    // Model-level detach comment: positions of detached stream-owned statuses.
    // Stream-owned statuses are auto-generated and have no source declaration, so
    // their detached positions cannot be expressed as per-element comments.
    if !layout.detachments.is_empty() {
        let detach_json = serde_json::to_string(&layout.detachments).unwrap_or_default();
        out.push_str(&format!("    #@ui detach:{detach_json}\n"));
    }

    // Skip stream-owned statuses (e.g. `temperature.ready`, `temperature.null`).
    // These are auto-generated from stream declarations and must not be re-declared.
    let stream_names: std::collections::HashSet<&str> =
        def.streams.keys().map(String::as_str).collect();
    let standalone_statuses: Vec<_> = def
        .statuses
        .values()
        .filter(|s| {
            if let Some(dot) = s.name.rfind('.') {
                !stream_names.contains(&s.name[..dot])
            } else {
                true
            }
        })
        .collect();

    // Blank line after model-level comments (if any).
    if !layout.detachments.is_empty()
        && (!def.streams.is_empty() || !standalone_statuses.is_empty())
    {
        out.push('\n');
    }

    for s in def.streams.values() {
        out.push_str(&fmt_stream(s, layout));
    }

    let more_after_streams = !standalone_statuses.is_empty()
        || !def.operations.is_empty()
        || !def.processes.is_empty()
        || !def.goals.is_empty()
        || !def.tasks.is_empty();
    if !def.streams.is_empty() && more_after_streams {
        out.push('\n');
    }

    for s in &standalone_statuses {
        out.push_str(&fmt_status(s, layout));
    }
    let more_after_statuses = !def.operations.is_empty()
        || !def.processes.is_empty()
        || !def.goals.is_empty()
        || !def.tasks.is_empty();
    if !standalone_statuses.is_empty() && more_after_statuses {
        out.push('\n');
    }

    for op in def.operations.values() {
        out.push_str(&fmt_operation(op, layout, def));
        out.push('\n');
    }

    // Type order: streams → statuses → operations → processes → goals → tasks
    for proc in def.processes.values() {
        out.push_str(&fmt_process(proc));
        out.push('\n');
    }

    for goal in def.goals.values() {
        out.push_str(&fmt_goal(goal));
        out.push('\n');
    }

    for task in def.tasks.values() {
        out.push_str(&fmt_task(task));
        out.push('\n');
    }

    out.push_str("}\n");
    out
}

// ---------------------------------------------------------------------------
// Stream type / status type helpers
// ---------------------------------------------------------------------------

fn fmt_stream_type(ty: &StreamType) -> String {
    match ty {
        StreamType::Int => "Int".to_owned(),
        StreamType::Float => "Float".to_owned(),
        StreamType::String => "String".to_owned(),
        StreamType::Bool => "Bool".to_owned(),
        StreamType::Bytes => "Bytes".to_owned(),
        StreamType::Record(fields) => {
            let fs = fields
                .iter()
                .map(|(n, t)| format!("{n}: {}", fmt_stream_type(t)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{fs}}}")
        }
        StreamType::List(inner) => format!("[{}]", fmt_stream_type(inner)),
        StreamType::Enum(vs) => format!("enum({})", vs.join(", ")),
        StreamType::Named(n) => n.clone(),
        StreamType::Optional(inner) => format!("{}?", fmt_stream_type(inner)),
    }
}

fn fmt_status_type(ty: &StatusType) -> String {
    match ty {
        StatusType::Bool => "Bool".to_owned(),
        StatusType::Enum(vs) => format!("enum({})", vs.join(", ")),
    }
}

fn fmt_status_value(v: &StatusValue) -> &str {
    v.as_str()
}

// ---------------------------------------------------------------------------
// Condition expression
// ---------------------------------------------------------------------------

fn fmt_cond(c: &CondExpr) -> String {
    match c {
        CondExpr::Cmp { lhs, op, rhs } => {
            let op_s = match op {
                CmpOp::Eq => "==",
                CmpOp::Ne => "!=",
                CmpOp::Gt => ">",
                CmpOp::Lt => "<",
                CmpOp::Gte => ">=",
                CmpOp::Lte => "<=",
            };
            format!("{} {op_s} {}", lhs.join("."), rhs.as_str())
        }
        CondExpr::In { lhs, values } => {
            let vs = values
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(",");
            format!("{} in <{vs}>", lhs.join("."))
        }
        CondExpr::Not(inner) => format!("not {}", fmt_cond(inner)),
        CondExpr::And(l, r) => format!("{} and {}", fmt_cond(l), fmt_cond(r)),
        CondExpr::Or(l, r) => format!("{} or {}", fmt_cond(l), fmt_cond(r)),
    }
}

// ---------------------------------------------------------------------------
// Effects
// ---------------------------------------------------------------------------

fn fmt_effects(effects: &[EffectEntry], status_tys: &HashMap<String, StatusType>) -> String {
    if effects.is_empty() {
        return String::new();
    }
    effects
        .iter()
        .map(|e| {
            let target = e.target.join(".");
            // Determine if this is an indefinite effect (`-> ?`).
            // The loader stores [Undefined, ...all_values()] for `-> ?`, so
            // strip a leading Undefined before comparing against all_values().
            let is_indefinite = status_tys
                .get(&target)
                .map(|ty| {
                    let all = ty.all_values();
                    let vals: &[_] = match e.possible_values.as_slice() {
                        [asdf_core::status::StatusValue::Undefined, rest @ ..] => rest,
                        other => other,
                    };
                    all.len() == vals.len() && all.iter().all(|v| vals.contains(v))
                })
                .unwrap_or(false);
            if is_indefinite {
                format!("{target} -> ?")
            } else {
                let vals = e
                    .possible_values
                    .iter()
                    .map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("/");
                format!("{target} -> {vals}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

// ---------------------------------------------------------------------------
// Code reference
// ---------------------------------------------------------------------------

fn fmt_code(code: &CodeRef) -> String {
    match code {
        CodeRef::Inline { backend, code } => {
            let indented = indent_inline_code(code);
            format!("{backend} @ {{:\n{indented}\n:}}")
        }
        CodeRef::BackendUri { backend, uri } => {
            format!("{backend}: \"{uri}\"")
        }
        CodeRef::Named(backend) => backend.clone(),
    }
}

/// Indent each non-empty line of dedented inline code by 4 spaces.
pub fn indent_inline_code(code: &str) -> String {
    code.trim_matches('\n')
        .split('\n')
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                format!("    {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Process statement tree
// ---------------------------------------------------------------------------

fn fmt_stmts(stmts: &[ProcessStmt], indent: usize) -> String {
    let pad = "    ".repeat(indent);
    let mut out = String::new();
    for stmt in stmts {
        match stmt {
            ProcessStmt::Loop(body) => {
                out.push_str(&format!("{pad}loop {{\n"));
                out.push_str(&fmt_stmts(body, indent + 1));
                out.push_str(&format!("{pad}}}\n"));
            }
            ProcessStmt::On { cond, body } => {
                out.push_str(&format!("{pad}on({}) {{\n", fmt_cond(cond)));
                out.push_str(&fmt_stmts(body, indent + 1));
                out.push_str(&format!("{pad}}}\n"));
            }
            ProcessStmt::Delay(ms) => {
                let lit = ms_to_lit(*ms);
                out.push_str(&format!("{pad}delay({lit})\n"));
            }
            ProcessStmt::DelayStream(path) => {
                out.push_str(&format!("{pad}delay({})\n", path.join(".")));
            }
            ProcessStmt::Run(path) => {
                out.push_str(&format!("{pad}run({})\n", path.join(".")));
            }
            ProcessStmt::Set { target, value } => {
                out.push_str(&format!(
                    "{pad}set({}, {})\n",
                    target.join("."),
                    fmt_status_value(value)
                ));
            }
            ProcessStmt::If { cond, then, else_ } => {
                out.push_str(&format!("{pad}if {} {{\n", fmt_cond(cond)));
                out.push_str(&fmt_stmts(then, indent + 1));
                if let Some(else_body) = else_ {
                    out.push_str(&format!("{pad}}} else {{\n"));
                    out.push_str(&fmt_stmts(else_body, indent + 1));
                }
                out.push_str(&format!("{pad}}}\n"));
            }
        }
    }
    out
}

/// Convert milliseconds back to a human-readable duration literal.
fn ms_to_lit(ms: u64) -> String {
    if ms > 0 && ms.is_multiple_of(3_600_000) {
        format!("{}h", ms / 3_600_000)
    } else if ms > 0 && ms.is_multiple_of(60_000) {
        format!("{}m", ms / 60_000)
    } else if ms > 0 && ms.is_multiple_of(1_000) {
        format!("{}s", ms / 1_000)
    } else {
        format!("{ms}ms")
    }
}

// ---------------------------------------------------------------------------
// Top-level declaration formatters
// ---------------------------------------------------------------------------

fn ui_pos_comment(key: &str, layout: &LayoutMeta) -> String {
    let Some(pos) = layout.positions.get(key) else {
        return String::new();
    };
    let view = layout.views.get(key).map(String::as_str).unwrap_or("");
    let view_part = if view.is_empty() {
        String::new()
    } else {
        format!(" view:{view}")
    };
    format!(
        "  #@ui pos:{},{}{view_part}",
        pos[0].round() as i64,
        pos[1].round() as i64
    )
}

fn fmt_stream(s: &StreamDecl, layout: &LayoutMeta) -> String {
    let ty_str = fmt_stream_type(&s.ty);
    let expr_part = s
        .expr
        .as_deref()
        .map(|e| format!(" = {e}"))
        .unwrap_or_default();
    let comment = ui_pos_comment(&format!("stream:{}", s.name), layout);
    format!("    stream {}: {ty_str}{expr_part}{comment}\n", s.name)
}

fn fmt_status(s: &StatusDecl, layout: &LayoutMeta) -> String {
    let ty_str = fmt_status_type(&s.ty);
    let default_part = s
        .default
        .as_ref()
        .map(|v| format!(" = {}", fmt_status_value(v)))
        .unwrap_or_default();
    let comment = ui_pos_comment(&format!("status:{}", s.name), layout);
    format!("    status {}: {ty_str}{default_part}{comment}\n", s.name)
}

fn fmt_operation(op: &OperationDef, layout: &LayoutMeta, def: &ModelDef) -> String {
    let name = op.name.join(".");
    let comment = ui_pos_comment(&format!("op:{name}"), layout);

    // Build status type map from def for indefinite effect detection
    let status_tys: HashMap<String, StatusType> = def
        .statuses
        .values()
        .map(|s| (s.name.clone(), s.ty.clone()))
        .collect();

    let mut body = String::new();

    // in: only regular stream inputs
    let in_strs: Vec<String> = op.inputs.iter().map(|p| p.join(".")).collect();
    if !in_strs.is_empty() {
        body.push_str(&format!("        in: [{}]\n", in_strs.join(", ")));
    }

    // out: stream outputs + &status_outputs
    let mut out_strs: Vec<String> = op.outputs.iter().map(|p| p.join(".")).collect();
    for p in &op.status_outputs {
        out_strs.push(format!("&{}", p.join(".")));
    }
    if !out_strs.is_empty() {
        body.push_str(&format!("        out: [{}]\n", out_strs.join(", ")));
    }

    if let Some(cond) = &op.condition {
        body.push_str(&format!("        when: {}\n", fmt_cond(cond)));
    }

    // Exclude effects that are already declared via &status_outputs (auto-added by loader for planner).
    let so_names: std::collections::HashSet<String> =
        op.status_outputs.iter().map(|p| p.join(".")).collect();
    let explicit_effects: Vec<_> = op
        .effects
        .iter()
        .filter(|e| !so_names.contains(&e.target.join(".")))
        .cloned()
        .collect();
    let effects_str = fmt_effects(&explicit_effects, &status_tys);
    if !effects_str.is_empty() {
        body.push_str(&format!("        effect: {{ {effects_str} }}\n"));
    }

    let on_failure_str = fmt_effects(&op.on_failure, &status_tys);
    if !on_failure_str.is_empty() {
        body.push_str(&format!("        on_failure: {{ {on_failure_str} }}\n"));
    }

    if let Some(code) = &op.code {
        body.push_str(&format!("        code: {}\n", fmt_code(code)));
    }

    if !op.spec.is_empty() {
        let spec_pairs = op
            .spec
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!("        spec: {{ {spec_pairs} }}\n"));
    }

    format!("    operation {name} {{{comment}\n{body}    }}\n")
}

fn fmt_goal(goal: &GoalDef) -> String {
    let constraints = goal
        .constraints
        .iter()
        .map(fmt_cond)
        .collect::<Vec<_>>()
        .join("\n        ");
    if constraints.is_empty() {
        format!("    goal {} {{}}\n", goal.name)
    } else {
        format!("    goal {} {{\n        {constraints}\n    }}\n", goal.name)
    }
}

fn fmt_process(proc: &ProcessDef) -> String {
    let body = fmt_stmts(&proc.body, 2);
    format!("    process {} {{\n{body}    }}\n", proc.name)
}

fn fmt_task(task: &TaskDef) -> String {
    let mut lines = Vec::new();
    if !task.processes.is_empty() {
        lines.push(format!("        run {}", task.processes.join(", ")));
    }
    if !task.goals.is_empty() {
        lines.push(format!("        want {}", task.goals.join(", ")));
    }
    if lines.is_empty() {
        format!("    task {} {{}}\n", task.name)
    } else {
        format!("    task {} {{\n{}\n    }}\n", task.name, lines.join("\n"))
    }
}
