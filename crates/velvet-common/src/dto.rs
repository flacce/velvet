//! REST API request and response DTOs for `velvet-server`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::models::{
    DanmakuItem, DanmakuMode, MediaItem, MediaKind, PlaybackState, PlaylistItem, ProviderConfig,
    ProviderEntry, ProviderKind, PublicUser, ResolvedMedia, Room, RoomMember, RoomSettings,
    SubtitleTrack, UserRole,
};

// ---------------------------------------------------------------------------
// Auth DTOs (/api/auth/*)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    pub nickname: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthResponse {
    pub token: String,
    pub expires_at: i64,
    pub user: PublicUser,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeResponse {
    pub user: PublicUser,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserListResponse {
    pub users: Vec<PublicUser>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminCreateUserRequest {
    pub username: String,
    pub password: String,
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: UserRole,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AdminUpdateUserRequest {
    pub nickname: Option<String>,
    pub role: Option<UserRole>,
    pub banned: Option<bool>,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    pub old_password: String,
    pub new_password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSettingsRequest {
    pub allow_registration: bool,
    #[serde(default)]
    pub default_bili_provider_id: Option<Uuid>,
    #[serde(default)]
    pub clear_default_bili_provider: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSettingsResponse {
    pub allow_registration: bool,
    #[serde(default)]
    pub default_bili_provider_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineSessionInfo {
    pub session_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub room_id: Uuid,
    pub room_name: String,
    pub ip: String,
    pub transport: String,
    pub connected_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineUsersResponse {
    pub sessions: Vec<OnlineSessionInfo>,
}

// ---------------------------------------------------------------------------
// Room DTOs (/api/rooms/*)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRoomRequest {
    pub name: String,
    pub slug: Option<String>,
    pub description: Option<String>,
    pub password: Option<String>,
    #[serde(default)]
    pub settings: RoomSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UpdateRoomRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub password: Option<String>,
    pub clear_password: Option<bool>,
    pub settings: Option<RoomSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRoomRequest {
    pub password: Option<String>,
    pub guest_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomSummary {
    pub room: Room,
    pub member_count: usize,
    pub current_media_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomDetailResponse {
    pub room: Room,
    pub state: PlaybackState,
    pub members: Vec<RoomMember>,
    pub playlist: Vec<PlaylistItem>,
}

// ---------------------------------------------------------------------------
// Playlist DTOs (/api/rooms/:id/playlist/*)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddPlaylistItemRequest {
    pub title: String,
    #[serde(default)]
    pub kind: MediaKind,
    pub provider_id: Option<Uuid>,
    pub provider_kind: ProviderKind,
    pub source: String,
    pub duration_secs: Option<f64>,
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub subtitles: Vec<SubtitleTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderPlaylistRequest {
    /// Ordered list of playlist item IDs defining the new sequence.
    pub item_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchDeletePlaylistRequest {
    /// Playlist item IDs to remove in a single atomic transaction.
    pub item_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchDeletePlaylistResponse {
    pub deleted_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistResponse {
    pub items: Vec<PlaylistItem>,
}

// ---------------------------------------------------------------------------
// Provider & Media Browse/Resolve DTOs (/api/providers/*, /api/media/*)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProviderRequest {
    pub name: String,
    pub kind: ProviderKind,
    pub endpoint: String,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

const fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UpdateProviderRequest {
    pub name: Option<String>,
    pub endpoint: Option<String>,
    pub options: Option<BTreeMap<String, String>>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderListResponse {
    pub providers: Vec<ProviderConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowseMediaQuery {
    pub provider_id: Uuid,
    #[serde(default = "default_root_path")]
    pub path: String,
}

fn default_root_path() -> String {
    "/".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowseMediaResponse {
    pub provider_id: Uuid,
    pub path: String,
    pub entries: Vec<ProviderEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveMediaRequest {
    pub provider_id: Option<Uuid>,
    pub provider_kind: Option<ProviderKind>,
    pub target: String,
    #[serde(default)]
    pub quality: Option<u32>,
    #[serde(default)]
    pub cdn: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveMediaResponse {
    pub resolved: ResolvedMedia,
    pub media: Option<MediaItem>,
}

// ---------------------------------------------------------------------------
// Danmaku DTOs (/api/rooms/:id/danmaku)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DanmakuQuery {
    pub media_id: Option<Uuid>,
    pub from_secs: Option<f64>,
    pub to_secs: Option<f64>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendDanmakuRequest {
    pub media_id: Option<Uuid>,
    pub text: String,
    pub time_secs: f64,
    #[serde(default)]
    pub mode: DanmakuMode,
    #[serde(default = "default_color")]
    pub color: String,
}

fn default_color() -> String {
    "#ffffff".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DanmakuListResponse {
    pub items: Vec<DanmakuItem>,
}

// ---------------------------------------------------------------------------
// Server Health & Info DTOs (/api/health, /api/info)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfoResponse {
    pub name: String,
    pub version: String,
    pub allow_registration: bool,
    pub room_count: usize,
    pub online_users: usize,
    pub providers_enabled: Vec<ProviderKind>,
    #[serde(default)]
    pub default_bili_provider_id: Option<Uuid>,
}
