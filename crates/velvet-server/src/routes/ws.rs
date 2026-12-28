//! WebSocket and SSE fallback handlers bridging `velvet-realtime` with SQLite persistence.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, header};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tracing::{debug, trace, warn};
use uuid::Uuid;
use velvet_common::{AppError, DanmakuItem, OnlineSessionInfo, WsClientMsg, WsServerMsg};
use velvet_realtime::{RoomChannel, now_unix_ms};

use crate::auth_mw::AuthUser;
use crate::routes::auth::ClientIp;
use crate::state::{ApiError, ApiResult, AppState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PersistedPlayback {
    media_id: Option<Uuid>,
    position_secs: f64,
    playback_rate: f64,
    updated_at_ms: i64,
}

fn playback_meta_key(room_id: Uuid) -> String {
    format!("room_playback:{room_id}")
}

pub(crate) async fn load_persisted_playback(state: &AppState, room_id: Uuid) -> Option<PersistedPlayback> {
    let raw = state.storage.get_meta(&playback_meta_key(room_id)).await.ok()??;
    serde_json::from_str::<PersistedPlayback>(&raw).ok()
}

pub(crate) fn persisted_playback_pos(saved: &PersistedPlayback, media_id: Uuid) -> (f64, f64) {
    if saved.media_id == Some(media_id) {
        let pos = if saved.position_secs.is_finite() && saved.position_secs > 0.0 {
            saved.position_secs
        } else {
            0.0
        };
        let rate = if saved.playback_rate.is_finite() {
            saved.playback_rate.clamp(0.1, 16.0)
        } else {
            1.0
        };
        (pos, rate)
    } else {
        (0.0, 1.0)
    }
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

fn should_persist_client_msg(msg: &WsClientMsg) -> bool {
    matches!(
        msg,
        WsClientMsg::Play { .. }
            | WsClientMsg::Pause { .. }
            | WsClientMsg::Seek { .. }
            | WsClientMsg::SetRate { .. }
            | WsClientMsg::SetMedia { .. }
            | WsClientMsg::SyncUpdate { .. }
    )
}

async fn prepare_room_channel(
    state: &AppState,
    id_or_slug: &str,
) -> Result<(Uuid, String, String, Arc<RoomChannel>), ApiError> {
    let room = state.resolve_room(id_or_slug).await?;
    let room_key = room.id.to_string();
    let room_name = room.name.clone();
    let channel = state
        .hub
        .get_or_create(room_key.clone(), room.id, room.settings.clone());

    if channel.snapshot_state().media.is_none()
        && let Some(current_id) = room.current_media_id
        && let Ok(Some(item)) = state.storage.get_playlist_item(current_id).await
    {
        let (pos, rate) = match load_persisted_playback(state, room.id).await {
            Some(saved) if saved.media_id == Some(item.media.id) => {
                (saved.position_secs, saved.playback_rate)
            }
            _ => (0.0, 1.0),
        };
        channel.restore_playback_system(Some(item.media), pos, rate);
    }

    Ok((room.id, room_key, room_name, channel))
}

#[derive(Debug, Deserialize)]
pub struct SseMessageQuery {
    pub session_id: Uuid,
}

struct SseSessionGuard {
    state: AppState,
    channel: Arc<RoomChannel>,
    room_key: String,
    room_id: Uuid,
    session_id: Uuid,
}

impl Drop for SseSessionGuard {
    fn drop(&mut self) {
        let state = self.state.clone();
        let channel = Arc::clone(&self.channel);
        let room_key = self.room_key.clone();
        let room_id = self.room_id;
        let session_id = self.session_id;
        state.unregister_online_session(session_id);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                persist_playback_snapshot(&state, room_id, &channel).await;
                channel.leave(session_id);
                state.hub.remove_if_empty(&room_key);
            });
        } else {
            channel.leave(session_id);
            state.hub.remove_if_empty(&room_key);
        }
    }
}

pub async fn ws_room_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    ClientIp(client_ip): ClientIp,
    Path(id_or_slug): Path<String>,
) -> Result<Response, ApiError> {
    let (room_id, room_key, room_name, channel) = prepare_room_channel(&state, &id_or_slug).await?;

    Ok(ws.on_upgrade(move |socket| async move {
        drive_room_ws(
            socket,
            state,
            channel,
            WsJoinContext {
                room_key,
                room_id,
                room_name,
                user_id: claims.sub,
                username: claims.username,
                client_ip,
            },
        )
        .await;
    }))
}

/// Server-Sent Events fallback for CDNs and proxies that strip WebSocket upgrade headers.
pub async fn sse_room_events(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    ClientIp(client_ip): ClientIp,
    Path(id_or_slug): Path<String>,
) -> ApiResult<Response> {
    let (room_id, room_key, room_name, channel) = prepare_room_channel(&state, &id_or_slug).await?;

    let outcome = match channel.join(Some(claims.sub), claims.username.clone()) {
        Ok(o) => o,
        Err(err_msg) => {
            state.hub.remove_if_empty(&room_key);
            let mut resp = Response::new(axum::body::Body::from(
                serde_json::to_string(&*err_msg).unwrap_or_default(),
            ));
            *resp.status_mut() = http::StatusCode::CONFLICT;
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            return Ok(resp);
        }
    };

    let session_id = outcome.session_id;
    state.register_online_session(OnlineSessionInfo {
        session_id,
        user_id: claims.sub,
        username: claims.username,
        room_id,
        room_name,
        ip: client_ip,
        transport: "sse".to_string(),
        connected_at: Utc::now(),
    });
    let mut rx = outcome.rx;
    let (tx, event_rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();

    if let Ok(json) = serde_json::to_string(&outcome.welcome) {
        let _ = tx.send(Ok(Event::default().data(json)));
    }
    for msg in &outcome.recent_chat {
        if let Ok(json) = serde_json::to_string(msg) {
            let _ = tx.send(Ok(Event::default().data(json)));
        }
    }

    let guard_state = state.clone();
    let guard_channel = Arc::clone(&channel);
    let guard_room_key = room_key.clone();
    tokio::spawn(async move {
        let _guard = SseSessionGuard {
            state: guard_state,
            channel: Arc::clone(&guard_channel),
            room_key: guard_room_key,
            room_id,
            session_id,
        };
        let mut persist_tick = tokio::time::interval(Duration::from_secs(10));
        persist_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        persist_tick.tick().await;
        loop {
            tokio::select! {
                _ = tx.closed() => break,
                _ = persist_tick.tick() => {
                    if channel.snapshot_state().playing {
                        persist_playback_snapshot(&state, room_id, &channel).await;
                    }
                }
                broadcast = rx.recv() => {
                    match broadcast {
                        Ok(server_msg) => {
                            if let Ok(json) = serde_json::to_string(&server_msg)
                                && tx.send(Ok(Event::default().data(json))).is_err()
                            {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(skipped)) => {
                            warn!(room = %room_key, %session_id, skipped, "sse client lagged; resending state");
                            let snap = WsServerMsg::StateSync {
                                state: channel.snapshot_state(),
                                triggered_by: None,
                                server_time_ms: now_unix_ms(),
                            };
                            if let Ok(json) = serde_json::to_string(&snap)
                                && tx.send(Ok(Event::default().data(json))).is_err()
                            {
                                break;
                            }
                        }
                        Err(RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    let stream = UnboundedReceiverStream::new(event_rx);
    let sse = Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    );

    let mut resp = sse.into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    resp.headers_mut().insert(
        http::header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(resp)
}

/// HTTP POST uplink counterpart to [`sse_room_events`].
pub async fn post_room_event(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id_or_slug): Path<String>,
    Query(q): Query<SseMessageQuery>,
    Json(mut client_msg): Json<WsClientMsg>,
) -> ApiResult<Json<Vec<WsServerMsg>>> {
    let room = state.resolve_room(&id_or_slug).await?;
    let room_key = room.id.to_string();
    let channel = state
        .hub
        .get(&room_key)
        .ok_or_else(|| AppError::NotFound("房间实时会话不存在或已断开".to_string()))?;

    if !channel.has_member_session(q.session_id, claims.sub) {
        return Err(AppError::Forbidden("无效的房间会话，请重新连接".to_string()).into());
    }

    let should_persist = should_persist_client_msg(&client_msg);
    handle_persistence_hooks(
        &state,
        &channel,
        room.id,
        claims.sub,
        &claims.username,
        &mut client_msg,
    )
    .await;
    let replies = channel.handle_message(q.session_id, client_msg);
    if should_persist {
        persist_playback_snapshot(&state, room.id, &channel).await;
    }

    Ok(Json(replies))
}

struct WsJoinContext {
    room_key: String,
    room_id: Uuid,
    room_name: String,
    user_id: Uuid,
    username: String,
    client_ip: String,
}

async fn drive_room_ws(
    mut socket: WebSocket,
    state: AppState,
    channel: Arc<RoomChannel>,
    ctx: WsJoinContext,
) {
    let WsJoinContext {
        room_key,
        room_id,
        room_name,
        user_id,
        username,
        client_ip,
    } = ctx;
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
    state.register_online_session(OnlineSessionInfo {
        session_id,
        user_id,
        username: username.clone(),
        room_id,
        room_name,
        ip: client_ip,
        transport: "ws".to_string(),
        connected_at: Utc::now(),
    });

    if send_ws_json(&mut socket, &outcome.welcome).await.is_err() {
        state.unregister_online_session(session_id);
        channel.leave(session_id);
        state.hub.remove_if_empty(&room_key);
        return;
    }
    for msg in &outcome.recent_chat {
        if send_ws_json(&mut socket, msg).await.is_err() {
            state.unregister_online_session(session_id);
            channel.leave(session_id);
            state.hub.remove_if_empty(&room_key);
            return;
        }
    }

    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut persist_tick = tokio::time::interval(Duration::from_secs(10));
    persist_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    persist_tick.tick().await;

    loop {
        tokio::select! {
            _ = persist_tick.tick() => {
                if channel.snapshot_state().playing {
                    persist_playback_snapshot(&state, room_id, &channel).await;
                }
            }
            inbound = ws_rx.next() => {
                match inbound {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<WsClientMsg>(&text) {
                            Ok(mut client_msg) => {
                                let should_persist = should_persist_client_msg(&client_msg);
                                handle_persistence_hooks(&state, &channel, room_id, user_id, &username, &mut client_msg).await;
                                for reply in channel.handle_message(session_id, client_msg) {
                                    if send_sink_json(&mut ws_tx, &reply).await.is_err() {
                                        persist_playback_snapshot(&state, room_id, &channel).await;
                                        state.unregister_online_session(session_id);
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
    state.unregister_online_session(session_id);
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
