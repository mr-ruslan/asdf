//! WebSocket handler — pushes live state snapshots to connected browser clients.
//!
//! Each connection independently watches the model's `ChangeEvent` chain and
//! sends a full snapshot whenever a status changes. Stream values, process
//! phases, and the output log are included in every snapshot.

use std::collections::HashMap;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use futures_util::SinkExt;
use futures_util::stream::StreamExt;
use serde::Serialize;
use serde_json::Value;
use tokio::time::{Duration, interval};
use tracing::{debug, warn};

use asdf_core::status::StatusType;
use asdf_core::stream::StreamValue;

use crate::handlers::models;
use crate::state::AppState;

// ---------------------------------------------------------------------------
// Outbound message shape
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct WsSnapshot {
    model: String,
    statuses: HashMap<String, StatusEntry>,
    streams: HashMap<String, Value>,
    /// Current phase of each process: name → phase string.
    processes: HashMap<String, String>,
    /// Recent stdout lines from all operations (up to 50), tagged `[op] line`.
    output_log: Vec<String>,
    /// Stdout lines grouped by operation name (parsed from output_log tags).
    per_op_output: HashMap<String, Vec<String>>,
    /// Per-operation output cache settings: op_name → list of cached output names.
    cached_outputs: HashMap<String, Vec<String>>,
}

#[derive(Serialize)]
struct StatusEntry {
    value: String,
    ty: Value,
}

fn parse_per_op_output(lines: &[String]) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        if let Some(rest) = line.strip_prefix('[')
            && let Some(idx) = rest.find(']')
        {
            let op = &rest[..idx];
            let content = rest[idx + 1..].trim_start_matches(' ');
            map.entry(op.to_owned())
                .or_default()
                .push(content.to_owned());
            continue;
        }
        map.entry("_".to_owned()).or_default().push(line.clone());
    }
    map
}

fn status_type_json(ty: &StatusType) -> Value {
    match ty {
        StatusType::Bool => serde_json::json!("Bool"),
        StatusType::Enum(vs) => serde_json::json!({"Enum": vs}),
    }
}

fn stream_value_json(v: &StreamValue) -> Value {
    match v {
        StreamValue::Int(i) => serde_json::json!(i),
        StreamValue::Float(f) => serde_json::json!(f),
        StreamValue::Str(s) => serde_json::json!(s),
        StreamValue::Bool(b) => serde_json::json!(b),
        StreamValue::Bytes(b) => {
            serde_json::json!(b.iter().map(|x| *x as u64).collect::<Vec<_>>())
        }
        StreamValue::Record(m) => {
            let map: serde_json::Map<_, _> = m
                .iter()
                .map(|(k, v)| (k.clone(), stream_value_json(v)))
                .collect();
            Value::Object(map)
        }
        StreamValue::List(items) => Value::Array(items.iter().map(stream_value_json).collect()),
        StreamValue::Null => Value::Null,
        StreamValue::BackendRef(uri) => serde_json::json!({"$ref": uri}),
    }
}

// ---------------------------------------------------------------------------
// Upgrade handler
// ---------------------------------------------------------------------------

/// `GET /ws/:name` — upgrade to WebSocket and stream state snapshots.
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    Path(model_name): Path<String>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, model_name, state))
}

async fn handle_socket(socket: WebSocket, model_name: String, state: AppState) {
    let (instance, mut event_pos, mut stream_seq_rx) = {
        let interp = state.interpreter.read().await;
        let Some(inst) = interp.instance(&model_name) else {
            warn!(model = %model_name, "WS: model not running — closing");
            return;
        };
        let pos = inst.status.event_head().latest();
        let seq_rx = inst.stream_seq_rx();
        (inst, pos, seq_rx)
    };

    let mut def_seq_rx = state.def_seq.subscribe();

    debug!(model = %model_name, "WS client connected");

    let (mut sender, mut receiver) = socket.split();

    macro_rules! send_snapshot {
        () => {{
            let types = instance.status.node_types();
            let snap = instance.status.snapshot();
            let statuses = snap
                .into_iter()
                .map(|(k, v)| {
                    let ty = types.get(&k).map(status_type_json).unwrap_or(Value::Null);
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
                .map(|(k, v)| (k, v.as_ref().map(stream_value_json).unwrap_or(Value::Null)))
                .collect();
            let processes = instance.phase_snapshot();
            let output_log = instance.output_log_snapshot(50);
            let per_op_output = parse_per_op_output(&output_log);
            let cached_outputs = instance.cached_outputs_snapshot().await;
            let snap = WsSnapshot {
                model: model_name.clone(),
                statuses,
                streams,
                processes,
                output_log,
                per_op_output,
                cached_outputs,
            };
            serde_json::to_string(&snap).unwrap_or_default()
        }};
    }

    let msg = send_snapshot!();
    if sender.send(Message::Text(msg.into())).await.is_err() {
        return;
    }

    // Send a ping every 25 s to keep the connection alive through proxies / browsers.
    let mut ping_tick = interval(Duration::from_secs(25));
    ping_tick.tick().await; // consume the immediate first tick

    loop {
        tokio::select! {
            new_pos = event_pos.changed() => {
                event_pos = new_pos.latest();
                let msg = send_snapshot!();
                if sender.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            Ok(()) = stream_seq_rx.changed() => {
                let msg = send_snapshot!();
                if sender.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            Ok(()) = def_seq_rx.changed() => {
                let detail = {
                    let interp = state.interpreter.read().await;
                    interp.definition(&model_name).map(models::model_to_detail)
                };
                if let Some(detail) = detail {
                    let msg = serde_json::to_string(
                        &serde_json::json!({"type": "model_def", "model": detail})
                    ).unwrap_or_default();
                    if sender.send(Message::Text(msg.into())).await.is_err() {
                        break;
                    }
                }
            }
            _ = ping_tick.tick() => {
                if sender.send(Message::Ping(vec![].into())).await.is_err() {
                    break;
                }
            }
            msg = receiver.next() => {
                match msg {
                    None | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Pong(_))) => {} // keep-alive reply, ignore
                    Some(Ok(Message::Text(text))) => {
                        handle_incoming(&instance, &text).await;
                    }
                    Some(Err(e)) => {
                        warn!(error = %e, "WS error");
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    debug!(model = %model_name, "WS client disconnected");
}

// ---------------------------------------------------------------------------
// Incoming message handler
// ---------------------------------------------------------------------------

async fn handle_incoming(instance: &asdf_core::runtime::ModelInstance, text: &str) {
    let Ok(msg) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };
    let Some(msg_type) = msg.get("type").and_then(|v| v.as_str()) else {
        return;
    };
    if msg_type == "set_output_cached" {
        let Some(operation) = msg.get("operation").and_then(|v| v.as_str()) else {
            return;
        };
        let Some(output) = msg.get("output").and_then(|v| v.as_str()) else {
            return;
        };
        let cached = msg.get("cached").and_then(|v| v.as_bool()).unwrap_or(false);
        instance.set_output_cached(operation, output, cached).await;
        instance.stream_seq.send_modify(|v| *v = v.wrapping_add(1));
    }
}
