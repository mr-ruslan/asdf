//! REST handlers for model management and state inspection.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use asdf_core::model::ModelDef;
use asdf_core::operation::{CmpOp, CondExpr};
use asdf_core::status::{StatusType, StatusValue};
use asdf_core::stream::StreamValue;

use crate::state::AppState;

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct ModelSummary {
    pub name: String,
    pub running: bool,
    pub tasks: Vec<String>,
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
    pub condition: Option<Value>,
    pub effects: Vec<EffectInfo>,
    pub on_failure: Vec<EffectInfo>,
    pub code: Option<String>,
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

fn model_to_detail(def: &ModelDef) -> ModelDetail {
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
            condition: op.condition.as_ref().map(cond_to_json),
            effects: op
                .effects
                .iter()
                .map(|e| EffectInfo {
                    target: e.target.join("."),
                    values: e
                        .possible_values
                        .iter()
                        .map(|v| v.as_str().to_owned())
                        .collect(),
                })
                .collect(),
            on_failure: op
                .on_failure
                .iter()
                .map(|e| EffectInfo {
                    target: e.target.join("."),
                    values: e
                        .possible_values
                        .iter()
                        .map(|v| v.as_str().to_owned())
                        .collect(),
                })
                .collect(),
            code: op.code.as_ref().map(|c| format!("{c:?}")),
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
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /api/models` — list all model definitions and their running status.
pub async fn list_models(State(state): State<AppState>) -> impl IntoResponse {
    let interp = state.read().await;
    let running: Vec<&str> = interp.running_models().collect();
    let models: Vec<ModelSummary> = interp
        .definitions()
        .map(|(name, def)| ModelSummary {
            name: name.to_owned(),
            running: running.contains(&name),
            tasks: def.tasks.keys().cloned().collect(),
        })
        .collect();
    Json(models)
}

/// `GET /api/models/:name` — full model definition (static structure).
pub async fn get_model(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let interp = state.read().await;
    match interp.definition(&name) {
        Some(def) => Json(model_to_detail(def)).into_response(),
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
    let interp = state.read().await;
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
    let interp = state.read().await;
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
    let interp = state.read().await;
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
    let mut interp = state.write().await;
    match interp.start(&name, &task).await {
        Ok(_) => (StatusCode::OK, Json(json!({"ok": true, "task": task}))).into_response(),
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
    let interp = state.read().await;
    match interp.instance(&name) {
        Some(instance) => {
            instance.stop();
            (StatusCode::OK, Json(json!({"ok": true}))).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "model not running"})),
        )
            .into_response(),
    }
}
