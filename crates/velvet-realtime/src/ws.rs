//! Axum WebSocket connection handler for `velvet-realtime` rooms.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use velvet_common::models::RoomSettings;
use velvet_common::ws::{WsClientMsg, WsServerMsg};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, trace, warn};
use uuid::Uuid;

use crate::room::{RoomChannel, RoomHub, now_unix_ms};

/// Upgrades and drives a WebSocket connection against a [`RoomHub`].
///
/// Automatically creates the room channel if missing, cleans up empty rooms
/// when the last viewer disconnects, and suppresses noisy error logs on normal
/// browser closes or TCP resets.
pub async fn handle_ws_connection(
    socket: WebSocket,
    hub: Arc<RoomHub>,
    room_key: String,
    room_id: Uuid,
    settings: RoomSettings,
    user_id: Option<Uuid>,
    username: String,
) {
    let channel = hub.get_or_create(room_key.clone(), room_id, settings);
    handle_ws_with_channel(socket, channel, user_id, username).await;
    hub.remove_if_empty(&room_key);
}

/// Drives a WebSocket connection attached directly to an existing [`RoomChannel`].
pub async fn handle_ws_with_channel(
    mut socket: WebSocket,
    channel: Arc<RoomChannel>,
    user_id: Option<Uuid>,
    username: String,
) {
    let outcome = match channel.join(user_id, username.clone()) {
        Ok(o) => o,
        Err(err_msg) => {
            let _ = send_ws_json(&mut socket, &err_msg).await;
            let _ = socket.close().await;
            return;
        }
    };

    let session_id = outcome.session_id;
    let mut rx_json = outcome.rx_json;
    let state_rx = outcome.state_rx;

    if let Err(err) = send_ws_json(&mut socket, &outcome.welcome).await {
        debug!(room = %channel.room_key(), %session_id, error = %err, "failed to send ws welcome; client closed early");
        channel.leave(session_id);
        return;
    }

    for msg in &outcome.recent_chat {
        if let Err(err) = send_ws_json(&mut socket, msg).await {
            debug!(room = %channel.room_key(), %session_id, error = %err, "failed to replay chat history; client closed early");
            channel.leave(session_id);
            return;
        }
    }

    let (mut ws_tx, mut ws_rx) = socket.split();

    loop {
        tokio::select! {
            inbound = ws_rx.next() => {
                match inbound {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<WsClientMsg>(&text) {
                            Ok(client_msg) => {
                                let replies = channel.handle_message(session_id, client_msg);
                                for reply in replies {
                                    if send_sink_json(&mut ws_tx, &reply).await.is_err() {
                                        debug!(room = %channel.room_key(), %session_id, "ws send failed during direct reply; closing");
                                        channel.leave(session_id);
                                        return;
                                    }
                                }
                            }
                            Err(err) => {
                                debug!(room = %channel.room_key(), %session_id, error = %err, "invalid ws client message json");
                                let err_msg = WsServerMsg::Error {
                                    code: "INVALID_MESSAGE".to_string(),
                                    message: format!("invalid JSON payload: {err}"),
                                };
                                if send_sink_json(&mut ws_tx, &err_msg).await.is_err() {
                                    channel.leave(session_id);
                                    return;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            debug!(room = %channel.room_key(), %session_id, "ws pong send failed; closing");
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {
                        trace!(room = %channel.room_key(), %session_id, "ignoring ws pong/binary frame");
                    }
                    Some(Ok(Message::Close(_))) => {
                        debug!(room = %channel.room_key(), %session_id, "ws client sent close frame");
                        break;
                    }
                    Some(Err(err)) => {
                        debug!(room = %channel.room_key(), %session_id, error = %err, "ws receive closed/reset by peer");
                        break;
                    }
                    None => {
                        debug!(room = %channel.room_key(), %session_id, "ws stream ended");
                        break;
                    }
                }
            }
            broadcast = rx_json.recv() => {
                match broadcast {
                    Ok(frame) => {
                        if ws_tx.send(Message::Text(frame)).await.is_err() {
                            debug!(room = %channel.room_key(), %session_id, "ws broadcast send failed; client disconnected");
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        warn!(room = %channel.room_key(), %session_id, skipped, "ws client lagged; resending state snapshot");
                        let snapshot = WsServerMsg::StateSync {
                            state: state_rx.borrow().clone(),
                            triggered_by: None,
                            server_time_ms: now_unix_ms(),
                        };
                        if send_sink_json(&mut ws_tx, &snapshot).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Closed) => {
                        debug!(room = %channel.room_key(), %session_id, "room broadcast channel closed");
                        break;
                    }
                }
            }
        }
    }

    channel.leave(session_id);
}

async fn send_ws_json(socket: &mut WebSocket, msg: &WsServerMsg) -> Result<(), String> {
    let payload = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    socket
        .send(Message::Text(payload.into()))
        .await
        .map_err(|e| e.to_string())
}

async fn send_sink_json<S>(sink: &mut S, msg: &WsServerMsg) -> Result<(), String>
where
    S: SinkExt<Message> + Unpin,
    S::Error: std::fmt::Display,
{
    let payload = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    sink.send(Message::Text(payload.into()))
        .await
        .map_err(|e| e.to_string())
}
