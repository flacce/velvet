//! Watch-together room, playlist, and danmaku REST handlers.

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::Utc;
use http::StatusCode;
use velvet_common::{
    AddPlaylistItemRequest, AppError, BatchDeletePlaylistRequest, BatchDeletePlaylistResponse,
    CreateRoomRequest, DanmakuItem, DanmakuListResponse, DanmakuQuery, JoinRoomRequest,
    PlaybackState, PlaylistItem, PlaylistResponse, ReorderPlaylistRequest, Room,
    RoomDetailResponse, RoomSummary, SendDanmakuRequest, UpdateRoomRequest, UserRole,
};
use velvet_storage::verify_password;
use uuid::Uuid;

use crate::auth_mw::AuthUser;
use crate::state::{ApiResult, AppState};

pub async fn list_rooms(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> ApiResult<Json<Vec<RoomSummary>>> {
    let mut summaries = state.storage.list_room_summaries().await?;
    for summary in &mut summaries {
        if let Some(ch) = state.hub.get(&summary.room.id.to_string()) {
            summary.member_count = ch.member_count();
            if let Some(media) = ch.snapshot_state().media {
                summary.current_media_title = Some(media.title);
            }
        }
    }
    Ok(Json(summaries))
}

pub async fn create_room(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Json(req): Json<CreateRoomRequest>,
) -> ApiResult<(StatusCode, Json<Room>)> {
    let room = state.storage.create_room(claims.sub, &req).await?;
    Ok((StatusCode::CREATED, Json(room)))
}

pub async fn get_room(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id_or_slug): Path<String>,
) -> ApiResult<Json<RoomDetailResponse>> {
    let room = state.resolve_room(&id_or_slug).await?;
    let playlist = state.storage.list_playlist(room.id).await?;
    let (playback_state, members) = if let Some(ch) = state.hub.get(&room.id.to_string()) {
        (ch.snapshot_state(), ch.members())
    } else {
        let current_media = room
            .current_media_id
            .and_then(|mid| playlist.iter().find(|it| it.id == mid).map(|it| it.media.clone()));
        let (position_secs, playback_rate) = match current_media.as_ref() {
            Some(m) => match super::ws::load_persisted_playback(&state, room.id).await {
                Some(saved) => super::ws::persisted_playback_pos(&saved, m.id),
                None => (0.0, 1.0),
            },
            None => (0.0, 1.0),
        };
        (
            PlaybackState {
                media: current_media,
                position_secs,
                playback_rate,
                ..PlaybackState::default()
            },
            Vec::new(),
        )
    };
    Ok(Json(RoomDetailResponse {
        room,
        state: playback_state,
        members,
        playlist,
    }))
}

pub async fn update_room(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id_or_slug): Path<String>,
    Json(req): Json<UpdateRoomRequest>,
) -> ApiResult<Json<Room>> {
    let room = state.resolve_room(&id_or_slug).await?;
    if room.owner_id != claims.sub && claims.role != UserRole::Admin {
        return Err(AppError::Forbidden("仅房主或管理员可修改此放映厅".into()).into());
    }
    let updated = state.storage.update_room(room.id, &req).await?;
    if let Some(settings) = req.settings {
        state.hub.update_room_settings(&room.id.to_string(), settings);
    }
    Ok(Json(updated))
}

pub async fn delete_room(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id_or_slug): Path<String>,
) -> ApiResult<StatusCode> {
    let room = state.resolve_room(&id_or_slug).await?;
    if room.owner_id != claims.sub && claims.role != UserRole::Admin {
        return Err(AppError::Forbidden("仅房主或管理员可删除此放映厅".into()).into());
    }
    state.storage.delete_room(room.id).await?;
    state.hub.remove(&room.id.to_string());
    Ok(StatusCode::NO_CONTENT)
}

pub async fn join_room(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id_or_slug): Path<String>,
    Json(req): Json<JoinRoomRequest>,
) -> ApiResult<Json<RoomDetailResponse>> {
    let room = state.resolve_room(&id_or_slug).await?;
    if let Some(ref hash) = room.password_hash {
        let supplied = req.password.as_deref().unwrap_or("");
        if supplied.is_empty() || !verify_password(supplied, hash)? {
            return Err(AppError::Forbidden("放映厅密码错误".into()).into());
        }
    }
    let playlist = state.storage.list_playlist(room.id).await?;
    let (playback_state, members) = if let Some(ch) = state.hub.get(&room.id.to_string()) {
        (ch.snapshot_state(), ch.members())
    } else {
        let current_media = room
            .current_media_id
            .and_then(|mid| playlist.iter().find(|it| it.id == mid).map(|it| it.media.clone()));
        let (position_secs, playback_rate) = match current_media.as_ref() {
            Some(m) => match super::ws::load_persisted_playback(&state, room.id).await {
                Some(saved) => super::ws::persisted_playback_pos(&saved, m.id),
                None => (0.0, 1.0),
            },
            None => (0.0, 1.0),
        };
        (
            PlaybackState {
                media: current_media,
                position_secs,
                playback_rate,
                ..PlaybackState::default()
            },
            Vec::new(),
        )
    };
    Ok(Json(RoomDetailResponse {
        room,
        state: playback_state,
        members,
        playlist,
    }))
}

pub async fn get_playlist(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id_or_slug): Path<String>,
) -> ApiResult<Json<PlaylistResponse>> {
    let room = state.resolve_room(&id_or_slug).await?;
    let items = state.storage.list_playlist(room.id).await?;
    Ok(Json(PlaylistResponse { items }))
}

pub async fn add_playlist_item(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id_or_slug): Path<String>,
    Json(req): Json<AddPlaylistItemRequest>,
) -> ApiResult<(StatusCode, Json<PlaylistItem>)> {
    let room = state.resolve_room(&id_or_slug).await?;
    let item = state
        .storage
        .add_playlist_item(room.id, &req, Some(claims.sub))
        .await?;
    Ok((StatusCode::CREATED, Json(item)))
}

pub async fn remove_playlist_item(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path((id_or_slug, item_id)): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
    let room = state.resolve_room(&id_or_slug).await?;
    if !state.storage.remove_playlist_item(room.id, item_id).await? {
        return Err(AppError::NotFound(format!("播放列表条目 `{item_id}` 不存在")).into());
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn batch_remove_playlist_items(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id_or_slug): Path<String>,
    Json(req): Json<BatchDeletePlaylistRequest>,
) -> ApiResult<Json<BatchDeletePlaylistResponse>> {
    let room = state.resolve_room(&id_or_slug).await?;
    let deleted_count = state
        .storage
        .remove_playlist_items(room.id, &req.item_ids)
        .await?;
    Ok(Json(BatchDeletePlaylistResponse { deleted_count }))
}

pub async fn reorder_playlist(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id_or_slug): Path<String>,
    Json(req): Json<ReorderPlaylistRequest>,
) -> ApiResult<Json<PlaylistResponse>> {
    let room = state.resolve_room(&id_or_slug).await?;
    let items = state.storage.reorder_playlist(room.id, &req.item_ids).await?;
    Ok(Json(PlaylistResponse { items }))
}

pub async fn list_danmaku(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id_or_slug): Path<String>,
    Query(q): Query<DanmakuQuery>,
) -> ApiResult<Json<DanmakuListResponse>> {
    let room = state.resolve_room(&id_or_slug).await?;
    let items = state
        .storage
        .query_danmaku(room.id, q.media_id, q.from_secs, q.to_secs, q.limit)
        .await?;
    Ok(Json(DanmakuListResponse { items }))
}

pub async fn send_danmaku(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id_or_slug): Path<String>,
    Json(req): Json<SendDanmakuRequest>,
) -> ApiResult<(StatusCode, Json<DanmakuItem>)> {
    let room = state.resolve_room(&id_or_slug).await?;
    if !room.settings.danmaku_enabled {
        return Err(AppError::Forbidden("该放映厅已关闭弹幕功能".into()).into());
    }
    let item = DanmakuItem {
        id: Uuid::now_v7(),
        room_id: room.id,
        media_id: req.media_id,
        sender_id: Some(claims.sub),
        sender_name: claims.username,
        text: req.text,
        time_secs: req.time_secs,
        mode: req.mode,
        color: req.color,
        created_at: Utc::now(),
    };
    let saved = state.storage.insert_danmaku(&item).await?;
    Ok((StatusCode::CREATED, Json(saved)))
}
