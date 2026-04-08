//! WebSocket handler — pushes live state snapshots to connected browser clients.
//!
//! Each connection independently watches the model's `ChangeEvent` chain and
//! sends a full snapshot whenever a status changes. Stream values are included
//! in every snapshot (piggybacked on status changes at no extra cost).

use std::collections::HashMap;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use futures_util::SinkExt;
use futures_util::stream::StreamExt;
use serde::Serialize;
use serde_json::Value;
use tracing::{debug, warn};

use asdf_core::status::StatusType;
use asdf_core::stream::StreamValue;

use crate::state::AppState;

// ---------------------------------------------------------------------------
// Outbound message shape
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct WsSnapshot {
    model: String,
    statuses: HashMap<String, StatusEntry>,
    streams: HashMap<String, Value>,
}

#[derive(Serialize)]
struct StatusEntry {
    value: String,
    ty: Value,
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
    // Grab the model instance and its ChangeEvent head before releasing the lock.
    let (instance, mut event_pos) = {
        let interp = state.read().await;
        let Some(inst) = interp.instance(&model_name) else {
            warn!(model = %model_name, "WS: model not running — closing");
            return;
        };
        let pos = inst.status.event_head().latest();
        (inst, pos)
    };

    debug!(model = %model_name, "WS client connected");

    let (mut sender, mut receiver) = socket.split();

    // Build and send a snapshot.
    let build_snapshot = || {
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

        WsSnapshot {
            model: model_name.clone(),
            statuses,
            streams,
        }
    };

    // Send initial snapshot immediately on connect.
    let msg = serde_json::to_string(&build_snapshot()).unwrap_or_default();
    if sender.send(Message::Text(msg.into())).await.is_err() {
        return;
    }

    // Loop: wait for status change OR client close.
    loop {
        tokio::select! {
            new_pos = event_pos.changed() => {
                event_pos = new_pos.latest();
                let msg = serde_json::to_string(&build_snapshot()).unwrap_or_default();
                if sender.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            msg = receiver.next() => {
                match msg {
                    None | Some(Ok(Message::Close(_))) => break,
                    Some(Err(e)) => {
                        warn!(error = %e, "WS error");
                        break;
                    }
                    _ => {} // ignore other client messages
                }
            }
        }
    }

    debug!(model = %model_name, "WS client disconnected");
}
