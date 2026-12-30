use gloo_net::http::{Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use velvet_common::dto::{
    AddPlaylistItemRequest, AdminCreateUserRequest, AdminSettingsRequest, AdminSettingsResponse,
    AdminUpdateUserRequest, AuthResponse, BatchDeletePlaylistRequest, BatchDeletePlaylistResponse,
    BrowseMediaResponse, ChangePasswordRequest, CreateProviderRequest, CreateRoomRequest,
    DanmakuListResponse, JoinRoomRequest, LoginRequest, MeResponse, OnlineUsersResponse,
    RegisterRequest, ResolveMediaRequest, ResolveMediaResponse, RoomDetailResponse, RoomSummary,
    ServerInfoResponse, UserListResponse,
};
use velvet_common::models::{PlaylistItem, ProviderConfig, ProviderKind, PublicUser};
use velvet_common::ws::{WsClientMsg, WsServerMsg};

use crate::storage::get_token;

#[derive(Debug, Clone, Deserialize)]
pub struct ApiErrorBody {
    pub message: Option<String>,
}

async fn req<T: DeserializeOwned>(
    method: Method,
    path: &str,
    body: Option<&impl Serialize>,
) -> Result<T, String> {
    let mut builder = RequestBuilder::new(path).method(method).header("Accept", "application/json");
    let token = get_token();
    if !token.is_empty() {
        builder = builder.header("Authorization", &format!("Bearer {token}"));
    }
    let built = if let Some(b) = body {
        builder
            .header("Content-Type", "application/json")
            .body(serde_json::to_string(b).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?
    } else {
        builder.build().map_err(|e| e.to_string())?
    };

    let resp = built.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !(200..300).contains(&status) {
        if let Ok(err) = serde_json::from_str::<ApiErrorBody>(&text)
            && let Some(msg) = err.message
        {
            return Err(msg);
        }
        return Err(if text.is_empty() {
            format!("HTTP {status}")
        } else {
            text
        });
    }
    serde_json::from_str::<T>(&text).map_err(|e| format!("{e}: {text}"))
}

async fn req_no_content(method: Method, path: &str) -> Result<(), String> {
    let mut builder = RequestBuilder::new(path).method(method).header("Accept", "application/json");
    let token = get_token();
    if !token.is_empty() {
        builder = builder.header("Authorization", &format!("Bearer {token}"));
    }
    let built = builder.build().map_err(|e| e.to_string())?;
    let resp = built.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        let text = resp.text().await.unwrap_or_default();
        return Err(serde_json::from_str::<ApiErrorBody>(&text)
            .ok()
            .and_then(|e| e.message)
            .unwrap_or_else(|| format!("HTTP {status}")));
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    pub allow_registration: Option<bool>,
}

pub async fn get_info() -> Result<ServerInfo, String> {
    req(Method::GET, "/api/info", None::<&()>).await
}

pub async fn login(username: String, password: String) -> Result<AuthResponse, String> {
    req(Method::POST, "/api/auth/login", Some(&LoginRequest { username, password })).await
}

pub async fn register(
    username: String,
    password: String,
    nickname: Option<String>,
) -> Result<AuthResponse, String> {
    req(
        Method::POST,
        "/api/auth/register",
        Some(&RegisterRequest {
            username,
            password,
            nickname,
        }),
    )
    .await
}

pub async fn me() -> Result<PublicUser, String> {
    req::<MeResponse>(Method::GET, "/api/auth/me", None::<&()>)
        .await
        .map(|r| r.user)
}

pub async fn change_password(old_password: String, new_password: String) -> Result<(), String> {
    let _: serde_json::Value = req(
        Method::POST,
        "/api/auth/password",
        Some(&ChangePasswordRequest {
            old_password,
            new_password,
        }),
    )
    .await?;
    Ok(())
}

pub async fn list_rooms() -> Result<Vec<RoomSummary>, String> {
    req(Method::GET, "/api/rooms", None::<&()>).await
}

pub async fn create_room(payload: &CreateRoomRequest) -> Result<RoomSummary, String> {
    req(Method::POST, "/api/rooms", Some(payload)).await
}

pub async fn get_room(id: &str) -> Result<RoomDetailResponse, String> {
    let enc = js_sys::encode_uri_component(id);
    req(Method::GET, &format!("/api/rooms/{enc}"), None::<&()>).await
}

pub async fn join_room(id: &str, password: Option<String>) -> Result<serde_json::Value, String> {
    let enc = js_sys::encode_uri_component(id);
    req(
        Method::POST,
        &format!("/api/rooms/{enc}/join"),
        Some(&JoinRoomRequest {
            password,
            guest_name: None,
        }),
    )
    .await
}

pub async fn delete_room(id: &str) -> Result<(), String> {
    let enc = js_sys::encode_uri_component(id);
    req_no_content(Method::DELETE, &format!("/api/rooms/{enc}")).await
}

pub async fn add_playlist_item(
    room_id: &str,
    payload: &AddPlaylistItemRequest,
) -> Result<PlaylistItem, String> {
    let enc = js_sys::encode_uri_component(room_id);
    req(
        Method::POST,
        &format!("/api/rooms/{enc}/playlist"),
        Some(payload),
    )
    .await
}

pub async fn remove_playlist_item(room_id: &str, item_id: &str) -> Result<(), String> {
    let r = js_sys::encode_uri_component(room_id);
    let i = js_sys::encode_uri_component(item_id);
    req_no_content(Method::DELETE, &format!("/api/rooms/{r}/playlist/{i}")).await
}

pub async fn batch_remove_playlist_items(room_id: &str, item_ids: &[Uuid]) -> Result<usize, String> {
    let r = js_sys::encode_uri_component(room_id);
    let body = BatchDeletePlaylistRequest {
        item_ids: item_ids.to_vec(),
    };
    req::<BatchDeletePlaylistResponse>(
        Method::POST,
        &format!("/api/rooms/{r}/playlist/batch-delete"),
        Some(&body),
    )
    .await
    .map(|resp| resp.deleted_count)
}

pub async fn resolve_media(payload: &ResolveMediaRequest) -> Result<ResolveMediaResponse, String> {
    req(Method::POST, "/api/media/resolve", Some(payload)).await
}

pub async fn list_danmaku(room_id: &str, media_id: Option<Uuid>) -> Result<DanmakuListResponse, String> {
    let r = js_sys::encode_uri_component(room_id);
    let path = match media_id {
        Some(mid) => format!("/api/rooms/{r}/danmaku?media_id={mid}"),
        None => format!("/api/rooms/{r}/danmaku"),
    };
    req(Method::GET, &path, None::<&()>).await
}

pub async fn fetch_media_danmaku(
    provider_id: Option<Uuid>,
    provider_kind: ProviderKind,
    target: &str,
) -> Result<DanmakuListResponse, String> {
    let t = js_sys::encode_uri_component(target);
    let mut path = format!("/api/media/danmaku?target={t}&provider_kind={}", provider_kind.as_str());
    if let Some(pid) = provider_id {
        path.push_str(&format!("&provider_id={pid}"));
    }
    req(Method::GET, &path, None::<&()>).await
}

pub async fn list_providers() -> Result<Vec<ProviderConfig>, String> {
    #[derive(Deserialize)]
    struct Wrap {
        providers: Vec<ProviderConfig>,
    }
    req::<Wrap>(Method::GET, "/api/providers", None::<&()>)
        .await
        .map(|w| w.providers)
}

pub async fn create_provider(payload: &CreateProviderRequest) -> Result<ProviderConfig, String> {
    req(Method::POST, "/api/providers", Some(payload)).await
}

pub async fn delete_provider(id: &str) -> Result<(), String> {
    let enc = js_sys::encode_uri_component(id);
    req_no_content(Method::DELETE, &format!("/api/providers/{enc}")).await
}

#[derive(Debug, Clone, Serialize)]
pub struct AlistLoginRequest {
    pub provider_id: Option<Uuid>,
    pub endpoint: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub otp_code: Option<String>,
    pub token: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AlistLoginResponse {
    pub token: String,
    pub username: String,
    #[allow(dead_code)]
    pub base_path: String,
    #[allow(dead_code)]
    pub role: i64,
}

pub async fn alist_login(payload: &AlistLoginRequest) -> Result<AlistLoginResponse, String> {
    req(Method::POST, "/api/providers/alist/login", Some(payload)).await
}

pub async fn browse_media(provider_id: Uuid, path: &str) -> Result<BrowseMediaResponse, String> {
    let p = js_sys::encode_uri_component(path);
    req(
        Method::GET,
        &format!("/api/media/browse?provider_id={provider_id}&path={p}"),
        None::<&()>,
    )
    .await
}

pub async fn list_users() -> Result<Vec<PublicUser>, String> {
    req::<UserListResponse>(Method::GET, "/api/admin/users", None::<&()>)
        .await
        .map(|r| r.users)
}

pub async fn admin_list_online() -> Result<OnlineUsersResponse, String> {
    req(Method::GET, "/api/admin/online", None::<&()>).await
}

pub async fn admin_create_user(payload: &AdminCreateUserRequest) -> Result<PublicUser, String> {
    req(Method::POST, "/api/admin/users", Some(payload)).await
}

pub async fn admin_update_user(id: Uuid, payload: &AdminUpdateUserRequest) -> Result<PublicUser, String> {
    req(Method::PUT, &format!("/api/admin/users/{id}"), Some(payload)).await
}

pub async fn admin_delete_user(id: Uuid) -> Result<(), String> {
    req_no_content(Method::DELETE, &format!("/api/admin/users/{id}")).await
}

pub async fn server_info() -> Result<ServerInfoResponse, String> {
    req(Method::GET, "/api/info", None::<&()>).await
}

pub async fn admin_get_settings() -> Result<AdminSettingsResponse, String> {
    req(Method::GET, "/api/admin/settings", None::<&()>).await
}

pub async fn admin_update_settings(
    allow_registration: bool,
    default_bili_provider_id: Option<uuid::Uuid>,
    clear_default_bili_provider: bool,
) -> Result<AdminSettingsResponse, String> {
    req(
        Method::PUT,
        "/api/admin/settings",
        Some(&AdminSettingsRequest {
            allow_registration,
            default_bili_provider_id,
            clear_default_bili_provider,
        }),
    )
    .await
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BiliFeedItem {
    pub bvid: String,
    pub title: String,
    pub cover: Option<String>,
    pub duration_secs: Option<f64>,
    pub owner_name: Option<String>,
    pub view_count: Option<u64>,
    pub progress_secs: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BiliHistoryPage {
    pub items: Vec<BiliFeedItem>,
    pub cursor_max: i64,
    pub cursor_view_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BiliSponsorSegment {
    pub uuid: String,
    pub start_secs: f64,
    pub end_secs: f64,
    pub category: String,
    #[allow(dead_code)]
    pub action_type: String,
}

pub async fn fetch_bili_rcmd(provider_id: Uuid, fresh_idx: u32, ps: u32) -> Result<Vec<BiliFeedItem>, String> {
    #[derive(Deserialize)]
    struct Wrap {
        items: Vec<BiliFeedItem>,
    }
    req::<Wrap>(
        Method::GET,
        &format!("/api/providers/{provider_id}/bilibili/rcmd?fresh_idx={fresh_idx}&ps={ps}"),
        None::<&()>,
    )
    .await
    .map(|w| w.items)
}

pub async fn fetch_bili_history(
    provider_id: Uuid,
    max: i64,
    view_at: i64,
    ps: u32,
) -> Result<BiliHistoryPage, String> {
    req(
        Method::GET,
        &format!("/api/providers/{provider_id}/bilibili/history?max={max}&view_at={view_at}&ps={ps}"),
        None::<&()>,
    )
    .await
}

pub async fn fetch_bili_sponsor(target: &str) -> Result<Vec<BiliSponsorSegment>, String> {
    #[derive(Deserialize)]
    struct Wrap {
        segments: Vec<BiliSponsorSegment>,
    }
    let t = js_sys::encode_uri_component(target);
    req::<Wrap>(Method::GET, &format!("/api/media/sponsor?target={t}"), None::<&()>)
        .await
        .map(|w| w.segments)
}

pub async fn post_room_event(
    room_id: &str,
    session_id: Uuid,
    msg: &WsClientMsg,
) -> Result<Vec<WsServerMsg>, String> {
    let enc = js_sys::encode_uri_component(room_id);
    req(
        Method::POST,
        &format!("/api/rooms/{enc}/events?session_id={session_id}"),
        Some(msg),
    )
    .await
}
