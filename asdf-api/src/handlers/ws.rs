//! WebSocket handler — pushes live state snapshots and change events to clients.
//!
//! The connection is accepted regardless of whether the model is currently
//! running. When the model is not running the handler waits for an instance
//! change notification and retries. Once a live instance is available it:
//!   - Sends `{"type":"model_started","task":"..."}`.
//!   - Sends a full state snapshot.
//!   - Re-sends on every status, stream, or process-phase change.
//!
//! When the model stops, `{"type":"model_stopped"}` is sent and the handler
//! falls back to the waiting state.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, State};
use axum::response::IntoResponse;
use futures_util::SinkExt;
use futures_util::stream::StreamExt;
use serde::Serialize;
use serde_json::Value;
use tokio::time::{Duration, interval};
use tracing::{debug, info, warn};

use asdf_core::runtime::ModelInstance;
use asdf_core::status::{StatusType, StatusValue};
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
    processes: HashMap<String, String>,
    output_log: Vec<String>,
    per_op_output: HashMap<String, Vec<String>>,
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
        StreamValue::Bytes(b) => serde_json::json!(b.iter().map(|x| *x as u64).collect::<Vec<_>>()),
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

/// Build the full WsSnapshot JSON from pre-fetched status/stream data.
async fn build_snapshot(
    instance: &ModelInstance,
    model_name: &str,
    statuses: &HashMap<String, StatusValue>,
    streams: &HashMap<String, Option<StreamValue>>,
) -> String {
    let types = instance.status.node_types();
    let statuses_json = statuses
        .iter()
        .map(|(k, v)| {
            let ty = types.get(k).map(status_type_json).unwrap_or(Value::Null);
            (
                k.clone(),
                StatusEntry {
                    value: v.to_string(),
                    ty,
                },
            )
        })
        .collect();
    let streams_json = streams
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                v.as_ref().map(stream_value_json).unwrap_or(Value::Null),
            )
        })
        .collect();
    let processes = instance.phase_snapshot();
    let output_log = instance.output_log_snapshot(50);
    let per_op_output = parse_per_op_output(&output_log);
    let cached_outputs = instance.cached_outputs_snapshot().await;
    serde_json::to_string(&WsSnapshot {
        model: model_name.to_owned(),
        statuses: statuses_json,
        streams: streams_json,
        processes,
        output_log,
        per_op_output,
        cached_outputs,
    })
    .unwrap_or_default()
}

/// Log which status keys changed (key name only, no value).
fn log_status_changes(
    model_name: &str,
    old: &HashMap<String, StatusValue>,
    new: &HashMap<String, StatusValue>,
) {
    for (k, v) in new {
        if old.get(k) != Some(v) {
            debug!(target: "asdf_api", model = %model_name, status = %k, "ws update");
        }
    }
}

/// Log which stream keys changed (key name only, no value).
fn log_stream_changes(
    model_name: &str,
    old: &HashMap<String, Option<StreamValue>>,
    new: &HashMap<String, Option<StreamValue>>,
) {
    for (k, v) in new {
        if old.get(k) != Some(v) {
            debug!(target: "asdf_api", model = %model_name, stream = %k, "ws update");
        }
    }
}

// ---------------------------------------------------------------------------
// Upgrade handler
// ---------------------------------------------------------------------------

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    Path(model_name): Path<String>,
    State(state): State<AppState>,
    ConnectInfo(client_addr): ConnectInfo<std::net::SocketAddr>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, model_name, state, client_addr))
}

async fn handle_socket(
    socket: WebSocket,
    model_name: String,
    state: AppState,
    client_addr: std::net::SocketAddr,
) {
    info!(target: "asdf_api", model = %model_name, client = %client_addr, "ws connected");

    let (mut sender, mut receiver) = socket.split();
    let mut def_seq_rx = state.def_seq.subscribe();
    let mut instance_seq_rx = state.instance_seq.subscribe();

    let mut ping_tick = interval(Duration::from_secs(25));
    ping_tick.tick().await;

    let mut was_running = false;

    'outer: loop {
        // Acquire running instance and active task name in a single lock.
        let (instance_data, active_task) = {
            let interp = state.interpreter.read().await;
            let data = interp.instance(&model_name).map(|inst| {
                let pos = inst.status.event_head().latest();
                let seq_rx = inst.stream_seq_rx();
                let proc_rx = inst.process_seq_rx();
                let out_rx = inst.output_seq_rx();
                (Arc::clone(&inst), pos, seq_rx, proc_rx, out_rx)
            });
            let task = interp.active_task(&model_name).map(str::to_owned);
            (data, task)
        };

        if let Some((
            instance,
            mut event_pos,
            mut stream_seq_rx,
            mut process_seq_rx,
            mut output_seq_rx,
        )) = instance_data
        {
            // Notify client when model transitions to running.
            if !was_running {
                let task_name = active_task.as_deref().unwrap_or("unknown");
                let msg = serde_json::to_string(&serde_json::json!({
                    "type": "model_started",
                    "task": task_name,
                }))
                .unwrap_or_default();
                if sender.send(Message::Text(msg.into())).await.is_err() {
                    break 'outer;
                }
            }
            was_running = true;

            // Send initial full snapshot.
            let mut prev_statuses = instance.status.snapshot();
            let mut prev_streams = instance.stream_snapshot();
            let mut prev_phases = instance.phase_snapshot();
            debug!(target: "asdf_api", model = %model_name, "ws snapshot");
            let msg = build_snapshot(&instance, &model_name, &prev_statuses, &prev_streams).await;
            if sender.send(Message::Text(msg.into())).await.is_err() {
                break 'outer;
            }

            loop {
                tokio::select! {
                    new_pos = event_pos.changed() => {
                        event_pos = new_pos.latest();
                        let new_statuses = instance.status.snapshot();
                        let new_streams = instance.stream_snapshot();
                        log_status_changes(&model_name, &prev_statuses, &new_statuses);
                        log_stream_changes(&model_name, &prev_streams, &new_streams);
                        let msg = build_snapshot(&instance, &model_name, &new_statuses, &new_streams).await;
                        prev_statuses = new_statuses;
                        prev_streams = new_streams;
                        if sender.send(Message::Text(msg.into())).await.is_err() {
                            break 'outer;
                        }
                    }
                    Ok(()) = stream_seq_rx.changed() => {
                        let new_statuses = instance.status.snapshot();
                        let new_streams = instance.stream_snapshot();
                        log_stream_changes(&model_name, &prev_streams, &new_streams);
                        log_status_changes(&model_name, &prev_statuses, &new_statuses);
                        let msg = build_snapshot(&instance, &model_name, &new_statuses, &new_streams).await;
                        prev_statuses = new_statuses;
                        prev_streams = new_streams;
                        if sender.send(Message::Text(msg.into())).await.is_err() {
                            break 'outer;
                        }
                    }
                    Ok(()) = process_seq_rx.changed() => {
                        let new_phases = instance.phase_snapshot();
                        for (proc, phase) in &new_phases {
                            if prev_phases.get(proc).map(String::as_str) != Some(phase.as_str()) {
                                debug!(target: "asdf_api", model = %model_name, process = %proc, "ws update");
                                let msg = serde_json::to_string(&serde_json::json!({
                                    "type": "process_phase",
                                    "process": proc,
                                    "phase": phase,
                                }))
                                .unwrap_or_default();
                                if sender.send(Message::Text(msg.into())).await.is_err() {
                                    break 'outer;
                                }
                            }
                        }
                        prev_phases = new_phases;
                    }
                    Ok(()) = def_seq_rx.changed() => {
                        let detail = {
                            let interp = state.interpreter.read().await;
                            interp.definition(&model_name).map(models::model_to_detail)
                        };
                        if let Some(detail) = detail {
                            let msg = serde_json::to_string(
                                &serde_json::json!({"type": "model_def", "model": detail})
                            )
                            .unwrap_or_default();
                            if sender.send(Message::Text(msg.into())).await.is_err() {
                                break 'outer;
                            }
                        }
                    }
                    Ok(()) = output_seq_rx.changed() => {
                        let new_statuses = instance.status.snapshot();
                        let new_streams = instance.stream_snapshot();
                        debug!(target: "asdf_api", model = %model_name, "ws output update");
                        let msg = build_snapshot(&instance, &model_name, &new_statuses, &new_streams).await;
                        prev_statuses = new_statuses;
                        prev_streams = new_streams;
                        if sender.send(Message::Text(msg.into())).await.is_err() {
                            break 'outer;
                        }
                    }
                    Ok(()) = instance_seq_rx.changed() => {
                        // Model may have stopped — re-check outer loop.
                        break;
                    }
                    _ = ping_tick.tick() => {
                        if sender.send(Message::Ping(vec![].into())).await.is_err() {
                            break 'outer;
                        }
                    }
                    msg = receiver.next() => {
                        match msg {
                            None | Some(Ok(Message::Close(_))) => break 'outer,
                            Some(Ok(Message::Pong(_))) => {}
                            Some(Ok(Message::Text(text))) => {
                                handle_incoming(&instance, &text).await;
                            }
                            Some(Err(e)) => {
                                warn!(target: "asdf_api", error = %e, "ws error");
                                break 'outer;
                            }
                            _ => {}
                        }
                    }
                }
            }
        } else {
            // Notify client when model transitions to stopped.
            if was_running {
                let msg = serde_json::to_string(&serde_json::json!({"type": "model_stopped"}))
                    .unwrap_or_default();
                if sender.send(Message::Text(msg.into())).await.is_err() {
                    break 'outer;
                }
            }
            was_running = false;

            debug!(target: "asdf_api", model = %model_name, "ws waiting for model");
            tokio::select! {
                Ok(()) = instance_seq_rx.changed() => {}
                Ok(()) = def_seq_rx.changed() => {
                    let detail = {
                        let interp = state.interpreter.read().await;
                        interp.definition(&model_name).map(models::model_to_detail)
                    };
                    if let Some(detail) = detail {
                        let msg = serde_json::to_string(
                            &serde_json::json!({"type": "model_def", "model": detail})
                        )
                        .unwrap_or_default();
                        if sender.send(Message::Text(msg.into())).await.is_err() {
                            break 'outer;
                        }
                    }
                }
                _ = ping_tick.tick() => {
                    if sender.send(Message::Ping(vec![].into())).await.is_err() {
                        break 'outer;
                    }
                }
                msg = receiver.next() => {
                    match msg {
                        None | Some(Ok(Message::Close(_))) => break 'outer,
                        Some(Ok(Message::Pong(_))) => {}
                        Some(Err(e)) => {
                            warn!(target: "asdf_api", error = %e, "ws error");
                            break 'outer;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    debug!(target: "asdf_api", model = %model_name, client = %client_addr, "ws disconnected");
}

// ---------------------------------------------------------------------------
// Incoming message handler
// ---------------------------------------------------------------------------

async fn handle_incoming(instance: &Arc<ModelInstance>, text: &str) {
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
