//! REST handlers for model management, state inspection, and model editing.

use std::collections::HashMap;
use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use asdf_core::model::{GoalDef, ModelDef, StatusDecl, StreamDecl, TaskDef};
use asdf_core::operation::{CmpOp, CodeRef, CondExpr, EffectEntry, OperationDef};
use asdf_core::status::{StatusType, StatusValue};
use asdf_core::stream::{StreamType, StreamValue};

use crate::generator::{self, LayoutMeta, extract_layout};
use crate::state::AppState;

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct ModelSummary {
    pub name: String,
    pub running: bool,
    pub tasks: Vec<String>,
    /// The task name the model was last started with, or `null` if not running.
    pub active_task: Option<String>,
}

#[derive(Serialize)]
pub struct ModelDetail {
    pub name: String,
    pub streams: Vec<StreamInfo>,
    pub statuses: Vec<StatusInfo>,
    pub operations: Vec<OperationInfo>,
    pub goals: Vec<GoalInfo>,
    pub processes: Vec<String>,
    pub tasks: Vec<TaskInfo>,
    /// UI layout metadata parsed from `#@ui layout:` comment in the source file.
    /// Only populated on `GET /api/models/:name`; empty for edit-operation responses.
    pub layout: LayoutMeta,
}

#[derive(Serialize)]
pub struct StreamInfo {
    pub name: String,
    pub ty: Value,
    /// Raw source expression (e.g. `"raw_temperature |> distinct()"`).
    /// `null` for streams without a derived expression.
    pub expr: Option<String>,
}

#[derive(Serialize)]
pub struct StatusInfo {
    pub name: String,
    pub ty: Value,
    pub default: Option<String>,
}

#[derive(Serialize)]
pub struct OperationInfo {
    pub name: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub status_outputs: Vec<String>,
    pub condition: Option<Value>,
    pub effects: Vec<EffectInfo>,
    pub on_failure: Vec<EffectInfo>,
    pub code: Option<String>,
    pub spec: HashMap<String, String>,
}

#[derive(Serialize)]
pub struct EffectInfo {
    pub target: String,
    pub values: Vec<String>,
}

#[derive(Serialize)]
pub struct GoalInfo {
    pub name: String,
    pub constraints: Vec<Value>,
}

#[derive(Serialize)]
pub struct TaskInfo {
    pub name: String,
    pub processes: Vec<String>,
    pub goals: Vec<String>,
}

#[derive(Serialize)]
pub struct StateSnapshot {
    pub model: String,
    pub statuses: HashMap<String, StatusEntry>,
    pub streams: HashMap<String, Value>,
}

#[derive(Serialize)]
pub struct StatusEntry {
    pub value: String,
    pub ty: Value,
}

// ---------------------------------------------------------------------------
// Serialization helpers
// ---------------------------------------------------------------------------

fn stream_type_to_json(ty: &asdf_core::stream::StreamType) -> Value {
    use asdf_core::stream::StreamType;
    match ty {
        StreamType::Int => json!("Int"),
        StreamType::Float => json!("Float"),
        StreamType::String => json!("String"),
        StreamType::Bool => json!("Bool"),
        StreamType::Bytes => json!("Bytes"),
        StreamType::Record(fields) => {
            let fs: Vec<_> = fields
                .iter()
                .map(|(n, t)| json!({"name": n, "ty": stream_type_to_json(t)}))
                .collect();
            json!({"Record": fs})
        }
        StreamType::List(inner) => json!({"List": stream_type_to_json(inner)}),
        StreamType::Enum(vs) => json!({"Enum": vs}),
        StreamType::Named(n) => json!({"Named": n}),
        StreamType::Optional(inner) => json!({"Optional": stream_type_to_json(inner)}),
    }
}

fn status_type_to_json(ty: &StatusType) -> Value {
    match ty {
        StatusType::Bool => json!("Bool"),
        StatusType::Enum(vs) => json!({"Enum": vs}),
    }
}

fn stream_value_to_json(v: &StreamValue) -> Value {
    match v {
        StreamValue::Int(i) => json!(i),
        StreamValue::Float(f) => json!(f),
        StreamValue::Str(s) => json!(s),
        StreamValue::Bool(b) => json!(b),
        StreamValue::Bytes(b) => json!(b.iter().map(|x| *x as u64).collect::<Vec<_>>()),
        StreamValue::Record(m) => {
            let map: serde_json::Map<_, _> = m
                .iter()
                .map(|(k, v)| (k.clone(), stream_value_to_json(v)))
                .collect();
            Value::Object(map)
        }
        StreamValue::List(items) => Value::Array(items.iter().map(stream_value_to_json).collect()),
        StreamValue::Null => Value::Null,
        StreamValue::BackendRef(uri) => json!({"$ref": uri}),
    }
}

fn cond_to_json(c: &CondExpr) -> Value {
    match c {
        CondExpr::Cmp { lhs, op, rhs } => {
            let op_str = match op {
                CmpOp::Eq => "==",
                CmpOp::Ne => "!=",
                CmpOp::Gt => ">",
                CmpOp::Lt => "<",
                CmpOp::Gte => ">=",
                CmpOp::Lte => "<=",
            };
            json!({"cmp": {"lhs": lhs.join("."), "op": op_str, "rhs": rhs.as_str()}})
        }
        CondExpr::In { lhs, values } => {
            let vs: Vec<_> = values.iter().map(|v| v.as_str()).collect();
            json!({"in": {"lhs": lhs.join("."), "values": vs}})
        }
        CondExpr::Not(inner) => json!({"not": cond_to_json(inner)}),
        CondExpr::And(l, r) => json!({"and": [cond_to_json(l), cond_to_json(r)]}),
        CondExpr::Or(l, r) => json!({"or": [cond_to_json(l), cond_to_json(r)]}),
    }
}

pub fn model_to_detail(def: &ModelDef) -> ModelDetail {
    let streams = def
        .streams
        .values()
        .map(|s| StreamInfo {
            name: s.name.clone(),
            ty: stream_type_to_json(&s.ty),
            expr: s.expr.clone(),
        })
        .collect();

    let statuses = def
        .statuses
        .values()
        .map(|s| StatusInfo {
            name: s.name.clone(),
            ty: status_type_to_json(&s.ty),
            default: s.default.as_ref().map(|v| v.as_str().to_owned()),
        })
        .collect();

    let operations = def
        .operations
        .values()
        .map(|op| OperationInfo {
            name: op.name.join("."),
            inputs: op.inputs.iter().map(|p| p.join(".")).collect(),
            outputs: op.outputs.iter().map(|p| p.join(".")).collect(),
            status_outputs: op.status_outputs.iter().map(|p| p.join(".")).collect(),
            condition: op.condition.as_ref().map(cond_to_json),
            effects: {
                let so_names: std::collections::HashSet<String> =
                    op.status_outputs.iter().map(|p| p.join(".")).collect();
                op.effects
                    .iter()
                    .filter(|e| !so_names.contains(&e.target.join(".")))
                    .map(|e| EffectInfo {
                        target: e.target.join("."),
                        values: effect_display_values(&e.possible_values),
                    })
                    .collect()
            },
            on_failure: op
                .on_failure
                .iter()
                .map(|e| EffectInfo {
                    target: e.target.join("."),
                    values: effect_display_values(&e.possible_values),
                })
                .collect(),
            code: op.code.as_ref().map(|c| match c {
                CodeRef::Inline { backend, code } => {
                    let indented = crate::generator::indent_inline_code(code);
                    format!("{backend} @ {{:\n{indented}\n:}}")
                }
                CodeRef::BackendUri { backend, uri } => format!("{backend}: \"{uri}\""),
                CodeRef::Named(n) => n.clone(),
            }),
            spec: op.spec.clone(),
        })
        .collect();

    let goals = def
        .goals
        .values()
        .map(|g| GoalInfo {
            name: g.name.clone(),
            constraints: g.constraints.iter().map(cond_to_json).collect(),
        })
        .collect();

    let processes = def.processes.keys().cloned().collect();

    let tasks = def
        .tasks
        .values()
        .map(|t| TaskInfo {
            name: t.name.clone(),
            processes: t.processes.clone(),
            goals: t.goals.clone(),
        })
        .collect();

    ModelDetail {
        name: def.name.clone(),
        streams,
        statuses,
        operations,
        goals,
        processes,
        tasks,
        layout: LayoutMeta::default(),
    }
}

// ---------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------

/// Replace all whole-word occurrences of `old` with `new_name` in a stream expression string.
fn replace_ident_in_expr(expr: &str, old: &str, new_name: &str) -> String {
    let old = old.as_bytes();
    let src = expr.as_bytes();
    let mut result = Vec::with_capacity(expr.len());
    let mut i = 0;
    while i < src.len() {
        if src[i..].starts_with(old) {
            let ok_before = i == 0 || !is_ident_byte(src[i - 1]);
            let end = i + old.len();
            let ok_after = end >= src.len() || !is_ident_byte(src[end]);
            if ok_before && ok_after {
                result.extend_from_slice(new_name.as_bytes());
                i += old.len();
                continue;
            }
        }
        result.push(src[i]);
        i += 1;
    }
    // SAFETY: src is valid UTF-8 (it's a &str), old and new_name are valid UTF-8,
    // and we only replace ASCII identifier bytes, so the result is still valid UTF-8.
    unsafe { String::from_utf8_unchecked(result) }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn cond_refs_status(cond: &CondExpr, status: &str) -> bool {
    match cond {
        CondExpr::Cmp { lhs, .. } => lhs.join(".") == status,
        CondExpr::In { lhs, .. } => lhs.join(".") == status,
        CondExpr::Not(inner) => cond_refs_status(inner, status),
        CondExpr::And(l, r) | CondExpr::Or(l, r) => {
            cond_refs_status(l, status) || cond_refs_status(r, status)
        }
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /api/models` — list all model definitions and their running status.
pub async fn list_models(State(state): State<AppState>) -> impl IntoResponse {
    let interp = state.interpreter.read().await;
    let running: Vec<&str> = interp.running_models().collect();
    let models: Vec<ModelSummary> = interp
        .definitions()
        .map(|(name, def)| ModelSummary {
            name: name.to_owned(),
            running: running.contains(&name),
            tasks: def.tasks.keys().cloned().collect(),
            active_task: interp.active_task(name).map(str::to_owned),
        })
        .collect();
    Json(models)
}

/// `GET /api/models/:name` — full model definition (static structure).
pub async fn get_model(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let interp = state.interpreter.read().await;
    match interp.definition(&name) {
        Some(def) => {
            let mut detail = model_to_detail(def);
            // Restore saved UI layout from the source file if available.
            if let Some(path) = interp.source_file(&name)
                && let Ok(src) = std::fs::read_to_string(path)
            {
                detail.layout = extract_layout(&src);
            }
            Json(detail).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "model not found"})),
        )
            .into_response(),
    }
}

/// `GET /api/models/:name/state` — current runtime state (status + stream values).
pub async fn get_state(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let interp = state.interpreter.read().await;
    let Some(instance) = interp.instance(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "model not running"})),
        )
            .into_response();
    };

    let types = instance.status.node_types();
    let snap = instance.status.snapshot();
    let statuses = snap
        .into_iter()
        .map(|(k, v)| {
            let ty = types
                .get(&k)
                .map(status_type_to_json)
                .unwrap_or(Value::Null);
            (
                k,
                StatusEntry {
                    value: v.to_string(),
                    ty,
                },
            )
        })
        .collect();

    let streams = instance
        .stream_snapshot()
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                v.as_ref().map(stream_value_to_json).unwrap_or(Value::Null),
            )
        })
        .collect();

    Json(StateSnapshot {
        model: name,
        statuses,
        streams,
    })
    .into_response()
}

// ---------------------------------------------------------------------------
// Mutation endpoints
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SetStatusBody {
    pub value: String,
}

/// `POST /api/models/:name/statuses/:key` — set a status value.
pub async fn set_status(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<SetStatusBody>,
) -> impl IntoResponse {
    let interp = state.interpreter.read().await;
    let Some(def) = interp.definition(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "model not found"})),
        )
            .into_response();
    };

    let val = if let Some(status_decl) = def.statuses.get(&key) {
        match &status_decl.ty {
            StatusType::Bool => {
                let b = matches!(body.value.as_str(), "true" | "1" | "yes");
                StatusValue::Bool(b)
            }
            StatusType::Enum(_) => StatusValue::Variant(body.value.clone()),
        }
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "status not found"})),
        )
            .into_response();
    };

    match interp.set_status(&name, &key, val) {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SetStreamBody {
    pub value: Value,
}

/// `POST /api/models/:name/streams/:key` — set a stream value.
pub async fn set_stream(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<SetStreamBody>,
) -> impl IntoResponse {
    let val = json_to_stream_value(&body.value);
    let interp = state.interpreter.read().await;
    match interp.set_stream(&name, &key, val) {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

fn json_to_stream_value(v: &Value) -> StreamValue {
    match v {
        Value::Null => StreamValue::Null,
        Value::Bool(b) => StreamValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                StreamValue::Int(i)
            } else if let Some(f) = n.as_f64() {
                StreamValue::Float(f)
            } else {
                StreamValue::Null
            }
        }
        Value::String(s) => StreamValue::Str(s.clone()),
        Value::Array(arr) => StreamValue::List(arr.iter().map(json_to_stream_value).collect()),
        Value::Object(map) => StreamValue::Record(
            map.iter()
                .map(|(k, v)| (k.clone(), json_to_stream_value(v)))
                .collect(),
        ),
    }
}

/// Parse a `StreamType` from its JSON representation (same format `stream_type_to_json` produces).
fn json_to_stream_type(v: &Value) -> Option<StreamType> {
    match v {
        Value::String(s) => match s.as_str() {
            "Int" => Some(StreamType::Int),
            "Float" => Some(StreamType::Float),
            "String" => Some(StreamType::String),
            "Bool" => Some(StreamType::Bool),
            "Bytes" => Some(StreamType::Bytes),
            other => Some(StreamType::Named(other.to_owned())),
        },
        Value::Object(map) => {
            if let Some(inner) = map.get("Optional") {
                return Some(StreamType::Optional(Box::new(json_to_stream_type(inner)?)));
            }
            if let Some(inner) = map.get("List") {
                return Some(StreamType::List(Box::new(json_to_stream_type(inner)?)));
            }
            if let Some(Value::Array(vs)) = map.get("Enum") {
                let variants = vs
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                return Some(StreamType::Enum(variants));
            }
            if let Some(Value::Array(fields)) = map.get("Record") {
                let fs = fields
                    .iter()
                    .filter_map(|f| {
                        let n = f.get("name")?.as_str()?.to_owned();
                        let t = json_to_stream_type(f.get("ty")?)?;
                        Some((n, t))
                    })
                    .collect();
                return Some(StreamType::Record(fs));
            }
            if let Some(n) = map.get("Named").and_then(Value::as_str) {
                return Some(StreamType::Named(n.to_owned()));
            }
            None
        }
        _ => None,
    }
}

/// Parse a `StatusType` from its JSON representation.
fn json_to_status_type(v: &Value) -> Option<StatusType> {
    match v {
        Value::String(s) if s == "Bool" => Some(StatusType::Bool),
        Value::Object(map) => {
            if let Some(Value::Array(vs)) = map.get("Enum") {
                let variants = vs
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                return Some(StatusType::Enum(variants));
            }
            None
        }
        _ => None,
    }
}

/// Parse a `StatusValue` from a string (used for default values and effect values).
/// Convert `possible_values` to display strings for the UI.
///
/// If the list contains `Undefined`, the effect is indefinite — show only `["?"]`
/// regardless of what other values are present.
fn effect_display_values(possible_values: &[StatusValue]) -> Vec<String> {
    if possible_values.contains(&StatusValue::Undefined) {
        vec!["?".to_owned()]
    } else {
        possible_values
            .iter()
            .map(|v| v.as_str().to_owned())
            .collect()
    }
}

fn str_to_status_value(s: &str) -> StatusValue {
    match s {
        "true" | "1" => StatusValue::Bool(true),
        "false" | "0" => StatusValue::Bool(false),
        "?" => StatusValue::Undefined,
        other => StatusValue::Variant(other.to_owned()),
    }
}

/// Parse a `CondExpr` from the same JSON format `cond_to_json` produces.
fn json_to_cond(v: &Value) -> Option<CondExpr> {
    if let Some(cmp) = v.get("cmp") {
        let lhs: Vec<String> = cmp
            .get("lhs")?
            .as_str()?
            .split('.')
            .map(str::to_owned)
            .collect();
        let op_str = cmp.get("op")?.as_str()?;
        let rhs_str = cmp.get("rhs")?.as_str()?;
        let op = match op_str {
            "==" => CmpOp::Eq,
            "!=" => CmpOp::Ne,
            ">" => CmpOp::Gt,
            "<" => CmpOp::Lt,
            ">=" => CmpOp::Gte,
            "<=" => CmpOp::Lte,
            _ => return None,
        };
        let rhs = str_to_status_value(rhs_str);
        return Some(CondExpr::Cmp { lhs, op, rhs });
    }
    if let Some(inv) = v.get("in") {
        let lhs: Vec<String> = inv
            .get("lhs")?
            .as_str()?
            .split('.')
            .map(str::to_owned)
            .collect();
        let values = inv
            .get("values")?
            .as_array()?
            .iter()
            .map(|v| str_to_status_value(v.as_str().unwrap_or("")))
            .collect();
        return Some(CondExpr::In { lhs, values });
    }
    if let Some(inner) = v.get("not") {
        return Some(CondExpr::Not(Box::new(json_to_cond(inner)?)));
    }
    if let Some(Value::Array(parts)) = v.get("and")
        && parts.len() == 2
    {
        return Some(CondExpr::And(
            Box::new(json_to_cond(&parts[0])?),
            Box::new(json_to_cond(&parts[1])?),
        ));
    }
    if let Some(Value::Array(parts)) = v.get("or")
        && parts.len() == 2
    {
        return Some(CondExpr::Or(
            Box::new(json_to_cond(&parts[0])?),
            Box::new(json_to_cond(&parts[1])?),
        ));
    }
    None
}

/// Parse `EffectEntry` list from JSON `[{target, values}, ...]`.
fn json_to_effects(v: &Value, def: &ModelDef) -> Vec<EffectEntry> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|e| {
            let target_str = e.get("target")?.as_str()?;
            let target: Vec<String> = target_str.split('.').map(str::to_owned).collect();
            let values_json = e.get("values")?.as_array()?;
            let possible_values: Vec<StatusValue> = values_json
                .iter()
                .filter_map(|v| {
                    let s = v.as_str()?;
                    if s == "?" {
                        // indefinite: expand to all possible values of the status type
                        def.statuses.get(target_str).map(|sd| sd.ty.all_values())
                    } else {
                        Some(vec![str_to_status_value(s)])
                    }
                })
                .flatten()
                .collect();
            Some(EffectEntry {
                target,
                possible_values,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Model definition CRUD helpers
// ---------------------------------------------------------------------------

/// Notify WS clients that the model definition has changed.
///
/// Does NOT restart the model — running processes continue uninterrupted.
/// Call `hot_patch_*` helpers separately for changes that need to be picked
/// up by running tasks immediately (e.g. operation updates).
fn apply_def_change(state: &AppState) {
    state.notify_def_changed();
}

/// Return 404 when the model def is not found.
macro_rules! get_def_mut {
    ($interp:expr, $name:expr) => {
        match $interp.definition_mut($name) {
            Some(d) => d,
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": "model not found"})),
                )
                    .into_response()
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Stream CRUD
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DefStreamBody {
    pub name: Option<String>,
    pub ty: Option<Value>,
    pub expr: Option<Option<String>>,
}

/// `POST /api/models/:name/def/streams` — add a stream declaration.
pub async fn def_add_stream(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<DefStreamBody>,
) -> impl IntoResponse {
    let sname = match body.name.filter(|s| !s.is_empty()) {
        Some(n) => n,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"name required"})),
            )
                .into_response();
        }
    };
    let ty = body
        .ty
        .as_ref()
        .and_then(json_to_stream_type)
        .unwrap_or(asdf_core::stream::StreamType::Float);
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.streams.contains_key(&sname) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":"stream already exists"})),
        )
            .into_response();
    }
    def.streams.insert(
        sname.clone(),
        StreamDecl {
            name: sname,
            ty,
            expr: None,
        },
    );
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `PUT /api/models/:name/def/streams/:key` — update a stream declaration.
pub async fn def_update_stream(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<DefStreamBody>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    let Some(s) = def.streams.get_mut(&key) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"stream not found"})),
        )
            .into_response();
    };
    if let Some(ty_val) = body.ty.as_ref()
        && let Some(ty) = json_to_stream_type(ty_val)
    {
        s.ty = ty;
    }
    if let Some(expr) = body.expr {
        s.expr = expr;
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `DELETE /api/models/:name/def/streams/:key` — remove a stream declaration.
pub async fn def_delete_stream(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.streams.shift_remove(&key).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"stream not found"})),
        )
            .into_response();
    }
    // Cascade: remove owned statuses (e.g. stream_name.ready, stream_name.null)
    let prefix = format!("{key}.");
    def.statuses.retain(|k, _| !k.starts_with(&prefix));
    // Cascade: remove stream from all operation inputs/outputs
    for op in def.operations.values_mut() {
        op.inputs.retain(|p| !(p.len() == 1 && p[0] == key));
        op.outputs.retain(|p| !(p.len() == 1 && p[0] == key));
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `POST /api/models/:name/def/streams/:key/rename` — rename a stream and cascade updates.
pub async fn def_rename_stream(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<RenameBody>,
) -> impl IntoResponse {
    let new_name = match body.new_name.filter(|s| !s.is_empty()) {
        Some(n) => n,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"new_name required"})),
            )
                .into_response();
        }
    };
    if new_name == key {
        let interp = state.interpreter.read().await;
        return match interp.definition(&name) {
            Some(def) => (
                StatusCode::OK,
                Json(json!({"ok":true,"model":model_to_detail(def)})),
            )
                .into_response(),
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({"error":"model not found"})),
            )
                .into_response(),
        };
    }
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if !def.streams.contains_key(&key) {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"stream not found"})),
        )
            .into_response();
    }
    if def.streams.contains_key(&new_name) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":"name already exists"})),
        )
            .into_response();
    }
    // Rename stream entry (preserving order)
    let idx = def.streams.get_index_of(&key).unwrap();
    let mut s = def.streams.shift_remove(&key).unwrap();
    s.name = new_name.clone();
    def.streams.shift_insert(idx, new_name.clone(), s);

    // Rename owned statuses (e.g. key.ready → new_name.ready), preserving order.
    let old_prefix = format!("{key}.");
    let new_prefix = format!("{new_name}.");
    let owned_keys: Vec<String> = def
        .statuses
        .keys()
        .filter(|k| k.starts_with(&old_prefix))
        .cloned()
        .collect();
    if !owned_keys.is_empty() {
        // Record original index of the first owned status; all owned statuses are
        // consecutive so we can re-insert the group at the same position.
        let insert_at = def
            .statuses
            .get_index_of(&owned_keys[0])
            .unwrap_or(def.statuses.len());
        // Remove all owned entries and build renamed versions.
        let renamed: Vec<(String, asdf_core::model::StatusDecl)> = owned_keys
            .iter()
            .map(|old| {
                let mut sd = def.statuses.shift_remove(old).unwrap();
                let suffix = &old[old_prefix.len()..];
                let new_sname = format!("{new_prefix}{suffix}");
                sd.name = new_sname.clone();
                (new_sname, sd)
            })
            .collect();
        // Re-insert at original position (removing them shifted subsequent items down,
        // so insert_at now correctly points to where the group used to be).
        for (i, (new_sname, sd)) in renamed.into_iter().enumerate() {
            def.statuses.shift_insert(insert_at + i, new_sname, sd);
        }
    }

    // Update operation inputs/outputs
    for op in def.operations.values_mut() {
        for p in op.inputs.iter_mut() {
            if p.len() == 1 && p[0] == key {
                p[0] = new_name.clone();
            }
        }
        for p in op.outputs.iter_mut() {
            if p.len() == 1 && p[0] == key {
                p[0] = new_name.clone();
            }
        }
    }

    // Update stream expressions in other streams that reference the old name
    for s in def.streams.values_mut() {
        if let Some(expr) = &s.expr {
            let updated = replace_ident_in_expr(expr, &key, &new_name);
            if updated != *expr {
                s.expr = Some(updated);
            }
        }
    }

    // Update compiled binding tables so the new name is wired correctly after restart.
    let rename_path = |path: &mut Vec<String>| {
        for seg in path.iter_mut() {
            if seg == &key {
                *seg = new_name.clone();
            }
        }
    };
    for (lhs, rhs) in &mut def.bindings {
        rename_path(lhs);
        rename_path(rhs);
    }
    for (lhs, rhs) in &mut def.distinct_bindings {
        rename_path(lhs);
        rename_path(rhs);
    }

    // Collect operations that reference the renamed stream (for hot-patching below).
    let affected_ops: Vec<(String, asdf_core::operation::OperationDef)> = def
        .operations
        .iter()
        .filter(|(_, op)| {
            op.inputs
                .iter()
                .chain(op.outputs.iter())
                .any(|p| p.len() == 1 && p[0] == new_name)
        })
        .map(|(k, op)| (k.clone(), op.clone()))
        .collect();

    let detail = model_to_detail(def);
    // Hot-patch the running scope: new stream name → same StreamRef.
    interp.hot_patch_stream_rename(&name, &key, &new_name);
    // Hot-patch affected operations so they use the new stream name.
    for (op_key, op) in affected_ops {
        interp.hot_patch_operation(&name, &op_key, std::sync::Arc::new(op));
    }
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

// ---------------------------------------------------------------------------
// Status definition CRUD
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DefStatusBody {
    pub name: Option<String>,
    pub ty: Option<Value>,
    pub default: Option<Option<String>>,
}

#[derive(Deserialize)]
pub struct RenameBody {
    pub new_name: Option<String>,
}

/// `POST /api/models/:name/def/statuses` — add a status declaration.
pub async fn def_add_status(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<DefStatusBody>,
) -> impl IntoResponse {
    let sname = match body.name.filter(|s| !s.is_empty()) {
        Some(n) => n,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"name required"})),
            )
                .into_response();
        }
    };
    let ty = body
        .ty
        .as_ref()
        .and_then(json_to_status_type)
        .unwrap_or(StatusType::Bool);
    let default = body.default.flatten().as_deref().map(str_to_status_value);
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.statuses.contains_key(&sname) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":"status already exists"})),
        )
            .into_response();
    }
    def.statuses.insert(
        sname.clone(),
        StatusDecl {
            name: sname,
            ty,
            default,
        },
    );
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `PUT /api/models/:name/def/statuses/:key` — update a status declaration.
pub async fn def_update_status(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<DefStatusBody>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    let Some(s) = def.statuses.get_mut(&key) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"status not found"})),
        )
            .into_response();
    };
    if let Some(ty_val) = body.ty.as_ref()
        && let Some(ty) = json_to_status_type(ty_val)
    {
        s.ty = ty;
    }
    if let Some(dv) = body.default {
        s.default = dv.as_deref().map(str_to_status_value);
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `DELETE /api/models/:name/def/statuses/:key` — remove a status declaration.
pub async fn def_delete_status(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.statuses.shift_remove(&key).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"status not found"})),
        )
            .into_response();
    }
    // Cascade: remove status from operation effects/on_failure/status_outputs and conditions
    for op in def.operations.values_mut() {
        op.effects
            .retain(|e| !(e.target.len() == 1 && e.target[0] == key));
        op.on_failure
            .retain(|e| !(e.target.len() == 1 && e.target[0] == key));
        op.status_outputs.retain(|p| !(p.len() == 1 && p[0] == key));
        if op
            .condition
            .as_ref()
            .map(|c| cond_refs_status(c, &key))
            .unwrap_or(false)
        {
            op.condition = None;
        }
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

// ---------------------------------------------------------------------------
// Operation CRUD
// ---------------------------------------------------------------------------

/// Correctly distinguish absent field from explicit JSON `null`.
fn deser_condition<'de, D>(de: D) -> Result<Option<Option<Value>>, D::Error>
where
    D: Deserializer<'de>,
{
    // Value::deserialize will succeed for any JSON token including null.
    let v = Value::deserialize(de)?;
    if v.is_null() {
        Ok(Some(None)) // explicit null → clear condition
    } else {
        Ok(Some(Some(v)))
    }
}

#[derive(Deserialize)]
pub struct DefOperationBody {
    pub name: Option<String>,
    pub inputs: Option<Vec<String>>,
    pub outputs: Option<Vec<String>>,
    pub status_outputs: Option<Vec<String>>,
    /// `None` = field absent (keep existing); `Some(None)` = explicit null (clear);
    /// `Some(Some(v))` = set new condition.
    #[serde(default, deserialize_with = "deser_condition")]
    pub condition: Option<Option<Value>>,
    pub effects: Option<Value>,
    pub on_failure: Option<Value>,
    pub code: Option<Value>, // {backend, code} | {backend, uri} | null
    /// Free-form key-value spec metadata (e.g. `{"timeout": "30s"}`).
    pub spec: Option<HashMap<String, String>>,
}

fn body_to_operation(
    body: &DefOperationBody,
    def: &ModelDef,
    existing: Option<&OperationDef>,
) -> OperationDef {
    let name_str = body
        .name
        .clone()
        .or_else(|| existing.map(|e| e.name.join(".")))
        .unwrap_or_default();
    let name = name_str.split('.').map(str::to_owned).collect();

    let inputs = body
        .inputs
        .as_ref()
        .map(|v| {
            v.iter()
                .map(|s| s.split('.').map(str::to_owned).collect())
                .collect()
        })
        .or_else(|| existing.map(|e| e.inputs.clone()))
        .unwrap_or_default();

    let outputs = body
        .outputs
        .as_ref()
        .map(|v| {
            v.iter()
                .map(|s| s.split('.').map(str::to_owned).collect())
                .collect()
        })
        .or_else(|| existing.map(|e| e.outputs.clone()))
        .unwrap_or_default();

    let status_outputs = body
        .status_outputs
        .as_ref()
        .map(|v| {
            v.iter()
                .map(|s| s.split('.').map(str::to_owned).collect())
                .collect()
        })
        .or_else(|| existing.map(|e| e.status_outputs.clone()))
        .unwrap_or_default();

    let condition = match &body.condition {
        None => existing.and_then(|e| e.condition.clone()), // field absent → keep existing
        Some(None) => None,                                 // explicit null → clear
        Some(Some(v)) => json_to_cond(v),                   // value → parse
    };

    let effects = body
        .effects
        .as_ref()
        .map(|v| json_to_effects(v, def))
        .or_else(|| existing.map(|e| e.effects.clone()))
        .unwrap_or_default();

    let on_failure = body
        .on_failure
        .as_ref()
        .map(|v| json_to_effects(v, def))
        .or_else(|| existing.map(|e| e.on_failure.clone()))
        .unwrap_or_default();

    let code = match &body.code {
        Some(Value::Null) => None,
        Some(v) => {
            if let (Some(backend), Some(code_str)) = (
                v.get("backend").and_then(Value::as_str),
                v.get("code").and_then(Value::as_str),
            ) {
                Some(CodeRef::Inline {
                    backend: backend.to_owned(),
                    code: code_str.to_owned(),
                })
            } else if let (Some(backend), Some(uri)) = (
                v.get("backend").and_then(Value::as_str),
                v.get("uri").and_then(Value::as_str),
            ) {
                Some(CodeRef::BackendUri {
                    backend: backend.to_owned(),
                    uri: uri.to_owned(),
                })
            } else if let Some(backend) = v.as_str() {
                Some(CodeRef::Named(backend.to_owned()))
            } else {
                existing.and_then(|e| e.code.clone())
            }
        }
        None => existing.and_then(|e| e.code.clone()),
    };

    let spec = body
        .spec
        .clone()
        .or_else(|| existing.map(|e| e.spec.clone()))
        .unwrap_or_default();

    OperationDef {
        name,
        inputs,
        outputs,
        status_outputs,
        condition,
        effects,
        on_failure,
        code,
        spec,
    }
}

/// `POST /api/models/:name/def/operations` — add an operation.
pub async fn def_add_operation(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<DefOperationBody>,
) -> impl IntoResponse {
    let op_name = match body.name.as_deref().filter(|s| !s.is_empty()) {
        Some(n) => n.to_owned(),
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"name required"})),
            )
                .into_response();
        }
    };
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.operations.contains_key(&op_name) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":"operation already exists"})),
        )
            .into_response();
    }
    let op = body_to_operation(&body, def, None);
    def.operations.insert(op_name.clone(), op.clone());
    let detail = model_to_detail(def);
    // Hot-patch running scope so the new operation is immediately available.
    interp.hot_patch_operation(&name, &op_name, std::sync::Arc::new(op));
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `PUT /api/models/:name/def/operations/:key` — update an operation.
pub async fn def_update_operation(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<DefOperationBody>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    let existing = def.operations.get(&key).cloned();
    let Some(existing) = existing else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"operation not found"})),
        )
            .into_response();
    };
    let op = body_to_operation(&body, def, Some(&existing));
    def.operations.insert(key.clone(), op.clone());
    let detail = model_to_detail(def);
    // Hot-patch running scope so processes pick up the new definition immediately.
    interp.hot_patch_operation(&name, &key, std::sync::Arc::new(op));
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `DELETE /api/models/:name/def/operations/:key` — remove an operation.
pub async fn def_delete_operation(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.operations.shift_remove(&key).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"operation not found"})),
        )
            .into_response();
    }
    let detail = model_to_detail(def);
    // Remove any hot-patch override for the deleted operation.
    interp.remove_operation_override(&name, &key);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

// ---------------------------------------------------------------------------
// Goal CRUD
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DefGoalBody {
    pub name: Option<String>,
    pub constraints: Option<Vec<Value>>,
}

/// `POST /api/models/:name/def/goals` — add a goal.
pub async fn def_add_goal(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<DefGoalBody>,
) -> impl IntoResponse {
    let gname = match body.name.filter(|s| !s.is_empty()) {
        Some(n) => n,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"name required"})),
            )
                .into_response();
        }
    };
    let constraints = body
        .constraints
        .as_deref()
        .map(|v| v.iter().filter_map(json_to_cond).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    def.goals.insert(
        gname.clone(),
        GoalDef {
            name: gname,
            constraints,
        },
    );
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `PUT /api/models/:name/def/goals/:key` — update a goal's constraints.
pub async fn def_update_goal(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<DefGoalBody>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    let Some(g) = def.goals.get_mut(&key) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"goal not found"})),
        )
            .into_response();
    };
    if let Some(cs) = body.constraints.as_deref() {
        g.constraints = cs.iter().filter_map(json_to_cond).collect();
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `DELETE /api/models/:name/def/goals/:key` — remove a goal.
pub async fn def_delete_goal(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.goals.shift_remove(&key).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"goal not found"})),
        )
            .into_response();
    }
    // Cascade: remove goal from all task goal lists
    for task in def.tasks.values_mut() {
        task.goals.retain(|g| g != &key);
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

// ---------------------------------------------------------------------------
// Task CRUD
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DefTaskBody {
    pub name: Option<String>,
    pub processes: Option<Vec<String>>,
    pub goals: Option<Vec<String>>,
}

/// `POST /api/models/:name/def/tasks` — add a task.
pub async fn def_add_task(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<DefTaskBody>,
) -> impl IntoResponse {
    let tname = match body.name.filter(|s| !s.is_empty()) {
        Some(n) => n,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"name required"})),
            )
                .into_response();
        }
    };
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    def.tasks.insert(
        tname.clone(),
        TaskDef {
            name: tname,
            processes: body.processes.unwrap_or_default(),
            goals: body.goals.unwrap_or_default(),
        },
    );
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `PUT /api/models/:name/def/tasks/:key` — update a task.
pub async fn def_update_task(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
    Json(body): Json<DefTaskBody>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    let Some(t) = def.tasks.get_mut(&key) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"task not found"})),
        )
            .into_response();
    };
    if let Some(ps) = body.processes {
        t.processes = ps;
    }
    if let Some(gs) = body.goals {
        t.goals = gs;
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

/// `DELETE /api/models/:name/def/tasks/:key` — remove a task.
pub async fn def_delete_task(
    State(state): State<AppState>,
    Path((name, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let mut interp = state.interpreter.write().await;
    let def = get_def_mut!(interp, &name);
    if def.tasks.shift_remove(&key).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"task not found"})),
        )
            .into_response();
    }
    let detail = model_to_detail(def);
    drop(interp);
    apply_def_change(&state);
    (StatusCode::OK, Json(json!({"ok": true, "model": detail}))).into_response()
}

// ---------------------------------------------------------------------------
// Source generation + save
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SourceQuery {
    pub layout: Option<String>,
}

/// `GET /api/models/:name/source` — return generated ASDF source.
pub async fn get_source(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<SourceQuery>,
) -> impl IntoResponse {
    let interp = state.interpreter.read().await;
    let Some(def) = interp.definition(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"model not found"})),
        )
            .into_response();
    };
    let layout: LayoutMeta = q
        .layout
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let src = generator::generate(def, &layout);
    (StatusCode::OK, Json(json!({"source": src}))).into_response()
}

#[derive(Deserialize)]
pub struct SaveBody {
    pub layout: Option<LayoutMeta>,
    /// Optional override path; if absent the original source file is overwritten.
    pub path: Option<String>,
}

/// `POST /api/models/:name/source/save` — write generated ASDF source to disk.
pub async fn save_source(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<SaveBody>,
) -> impl IntoResponse {
    let layout = body.layout.unwrap_or_default();
    let mut interp = state.interpreter.write().await;

    let src = {
        let Some(def) = interp.definition(&name) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error":"model not found"})),
            )
                .into_response();
        };
        generator::generate(def, &layout)
    };

    let path: PathBuf = if let Some(p) = body.path.filter(|s| !s.is_empty()) {
        PathBuf::from(p)
    } else if let Some(p) = interp.source_file(&name) {
        p.to_path_buf()
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"no source file path known — use Save As"})),
        )
            .into_response();
    };

    if let Err(e) = std::fs::write(&path, &src) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response();
    }

    interp.set_source_file(&name, path.clone());
    (
        StatusCode::OK,
        Json(json!({"ok": true, "path": path.to_string_lossy()})),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Lifecycle endpoints
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct StartBody {
    pub task: Option<String>,
}

/// `POST /api/models/:name/start` — activate a task on a model.
pub async fn start_model(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<StartBody>,
) -> impl IntoResponse {
    let task = body.task.unwrap_or_else(|| "default".to_owned());
    let result = {
        let mut interp = state.interpreter.write().await;
        interp.start(&name, &task).await
    };
    match result {
        Ok(_) => {
            state.notify_instance_changed();
            (StatusCode::OK, Json(json!({"ok": true, "task": task}))).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

/// `POST /api/models/:name/stop` — stop a running model instance.
pub async fn stop_model(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let stopped = {
        let mut interp = state.interpreter.write().await;
        interp.stop_model(&name)
    };
    if stopped {
        state.notify_instance_changed();
        (StatusCode::OK, Json(json!({"ok": true}))).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "model not running"})),
        )
            .into_response()
    }
}
