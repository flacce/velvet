//! WebSocket upgrade handler bridging `velvet-realtime` with SQLite playlist & danmaku persistence.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::Response;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use velvet_common::{DanmakuItem, WsClientMsg, WsServerMsg};
use velvet_realtime::{RoomChannel, now_unix_ms};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, trace, warn};
use uuid::Uuid;

use crate::auth_mw::AuthUser;
use crate::state::{ApiError, AppState};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedPlayback {
    media_id: Option<Uuid>,
    position_secs: f64,
    playback_rate: f64,
    updated_at_ms: i64,
}

fn playback_meta_key(room_id: Uuid) -> String {
    format!("room_playback:{room_id}")
}

async fn load_persisted_playback(state: &AppState, room_id: Uuid) -> Option<PersistedPlayback> {
    let raw = state.storage.get_meta(&playback_meta_key(room_id)).await.ok()??;
    serde_json::from_str::<PersistedPlayback>(&raw).ok()
}

async fn persist_playback_snapshot(state: &AppState, room_id: Uuid, channel: &RoomChannel) {
    let snap = channel.snapshot_state();
    let now_ms = now_unix_ms();
    let projected = snap.projected_position(now_ms);
    let record = PersistedPlayback {
        media_id: snap.media.map(|m| m.id),
        position_secs: if projected.is_finite() && projected > 0.0 {
            projected
        } else {
            0.0
        },
        playback_rate: snap.playback_rate,
        updated_at_ms: now_ms,
    };
    if let Ok(json) = serde_json::to_string(&record) {
        let _ = state.storage.set_meta(&playback_meta_key(room_id), &json).await;
    }
}

pub async fn ws_room_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id_or_slug): Path<String>,
) -> Result<Response, ApiError> {
    let room = state.resolve_room(&id_or_slug).await?;
    let room_key = room.id.to_string();
    let channel = state
        .hub
        .get_or_create(room_key.clone(), room.id, room.settings.clone());

    if channel.snapshot_state().media.is_none()
        && let Some(current_id) = room.current_media_id
        && let Ok(Some(item)) = state.storage.get_playlist_item(current_id).await
    {
        let (pos, rate) = match load_persisted_playback(&state, room.id).await {
            Some(saved) if saved.media_id == Some(item.media.id) => {
                (saved.position_secs, saved.playback_rate)
            }
            _ => (0.0, 1.0),
        };
        channel.restore_playback_system(Some(item.media), pos, rate);
    }

    Ok(ws.on_upgrade(move |socket| async move {
        drive_room_ws(socket, state, channel, room_key, room.id, claims.sub, claims.username).await;
    }))
}

async fn drive_room_ws(
    mut socket: WebSocket,
    state: AppState,
    channel: Arc<RoomChannel>,
    room_key: String,
    room_id: Uuid,
    user_id: Uuid,
    username: String,
) {
    let outcome = match channel.join(Some(user_id), username.clone()) {
        Ok(o) => o,
        Err(err_msg) => {
            let _ = send_ws_json(&mut socket, &err_msg).await;
            let _ = socket.close().await;
            state.hub.remove_if_empty(&room_key);
            return;
        }
    };

    let session_id = outcome.session_id;
    let mut rx = outcome.rx;

    if send_ws_json(&mut socket, &outcome.welcome).await.is_err() {
        channel.leave(session_id);
        state.hub.remove_if_empty(&room_key);
        return;
    }
    for msg in &outcome.recent_chat {
        if send_ws_json(&mut socket, msg).await.is_err() {
            channel.leave(session_id);
            state.hub.remove_if_empty(&room_key);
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
                            Ok(mut client_msg) => {
                                let should_persist = matches!(
                                    client_msg,
                                    WsClientMsg::Play { .. }
                                        | WsClientMsg::Pause { .. }
                                        | WsClientMsg::Seek { .. }
                                        | WsClientMsg::SetRate { .. }
                                        | WsClientMsg::SetMedia { .. }
                                        | WsClientMsg::SyncUpdate { .. }
                                );
                                handle_persistence_hooks(&state, &channel, room_id, user_id, &username, &mut client_msg).await;
                                for reply in channel.handle_message(session_id, client_msg) {
                                    if send_sink_json(&mut ws_tx, &reply).await.is_err() {
                                        persist_playback_snapshot(&state, room_id, &channel).await;
                                        channel.leave(session_id);
                                        state.hub.remove_if_empty(&room_key);
                                        return;
                                    }
                                }
                                if should_persist {
                                    persist_playback_snapshot(&state, room_id, &channel).await;
                                }
                            }
                            Err(err) => {
                                let err_msg = WsServerMsg::Error {
                                    code: "INVALID_MESSAGE".to_string(),
                                    message: format!("消息格式错误：{err}"),
                                };
                                if send_sink_json(&mut ws_tx, &err_msg).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {
                        trace!(room = %room_key, %session_id, "ignoring ws pong/binary");
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(err)) => {
                        debug!(room = %room_key, %session_id, error = %err, "ws peer closed");
                        break;
                    }
                }
            }
            broadcast = rx.recv() => {
                match broadcast {
                    Ok(server_msg) => {
                        if send_sink_json(&mut ws_tx, &server_msg).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        warn!(room = %room_key, %session_id, skipped, "ws client lagged; resending state");
                        let snap = WsServerMsg::StateSync {
                            state: channel.snapshot_state(),
                            triggered_by: None,
                            server_time_ms: now_unix_ms(),
                        };
                        if send_sink_json(&mut ws_tx, &snap).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        }
    }

    persist_playback_snapshot(&state, room_id, &channel).await;
    channel.leave(session_id);
    state.hub.remove_if_empty(&room_key);
}

async fn handle_persistence_hooks(
    state: &AppState,
    channel: &RoomChannel,
    room_id: Uuid,
    user_id: Uuid,
    username: &str,
    msg: &mut WsClientMsg,
) {
    match msg {
        WsClientMsg::SetMedia { playlist_item_id, media } => {
            if media.is_none()
                && let Some(item_id) = *playlist_item_id
                && let Ok(Some(item)) = state.storage.get_playlist_item(item_id).await
            {
                *media = Some(Box::new(item.media));
            }
            let _ = state
                .storage
                .update_room_current_media(room_id, *playlist_item_id)
                .await;
        }
        WsClientMsg::Danmaku { text, time_secs, mode, color } => {
            let media_id = channel.snapshot_state().media.map(|m| m.id);
            let item = DanmakuItem {
                id: Uuid::now_v7(),
                room_id,
                media_id,
                sender_id: Some(user_id),
                sender_name: username.to_string(),
                text: text.clone(),
                time_secs: *time_secs,
                mode: *mode,
                color: color.clone(),
                created_at: Utc::now(),
            };
            let _ = state.storage.insert_danmaku(&item).await;
        }
        _ => {}
    }
}

async fn send_ws_json(socket: &mut WebSocket, msg: &WsServerMsg) -> Result<(), String> {
    let payload = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    socket.send(Message::Text(payload.into())).await.map_err(|e| e.to_string())
}

async fn send_sink_json<S>(sink: &mut S, msg: &WsServerMsg) -> Result<(), String>
where
    S: SinkExt<Message> + Unpin,
    S::Error: std::fmt::Display,
{
    let payload = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    sink.send(Message::Text(payload.into())).await.map_err(|e| e.to_string())
}
