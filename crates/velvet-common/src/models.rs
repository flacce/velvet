//! Core domain models shared across `velvet` crates.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Role of a registered user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    Admin,
    #[default]
    User,
}

impl UserRole {
    #[inline]
    pub const fn is_admin(self) -> bool {
        matches!(self, Self::Admin)
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::User => "user",
        }
    }
}

/// Full user entity persisted in storage (includes password hash).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub role: UserRole,
    pub nickname: Option<String>,
    pub avatar: Option<String>,
    pub banned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Public-safe user projection exposed over REST and WebSocket APIs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublicUser {
    pub id: Uuid,
    pub username: String,
    pub role: UserRole,
    pub nickname: Option<String>,
    pub avatar: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl From<User> for PublicUser {
    fn from(u: User) -> Self {
        Self {
            id: u.id,
            username: u.username,
            role: u.role,
            nickname: u.nickname,
            avatar: u.avatar,
            created_at: u.created_at,
        }
    }
}

impl From<&User> for PublicUser {
    fn from(u: &User) -> Self {
        Self {
            id: u.id,
            username: u.username.clone(),
            role: u.role,
            nickname: u.nickname.clone(),
            avatar: u.avatar.clone(),
            created_at: u.created_at,
        }
    }
}

/// Per-room behavior and access settings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoomSettings {
    /// Whether non-host members are allowed to control playback (play/pause/seek/rate).
    #[serde(default)]
    pub allow_guest_control: bool,
    /// Whether unauthenticated viewers may join the room.
    #[serde(default = "default_true")]
    pub allow_anonymous: bool,
    /// Whether danmaku overlay is enabled in this room.
    #[serde(default = "default_true")]
    pub danmaku_enabled: bool,
    /// Maximum number of concurrent members (`0` means unlimited).
    #[serde(default)]
    pub max_members: u32,
    /// Drift threshold (seconds) before clients seek to match room clock.
    #[serde(default = "default_drift_threshold")]
    pub sync_drift_threshold_secs: f64,
    /// Automatically advance to the next playlist item on media end.
    #[serde(default = "default_true")]
    pub auto_next: bool,
}

const fn default_true() -> bool {
    true
}

const fn default_drift_threshold() -> f64 {
    crate::constants::DEFAULT_SYNC_DRIFT_THRESHOLD_SECS
}

impl Default for RoomSettings {
    fn default() -> Self {
        Self {
            allow_guest_control: false,
            allow_anonymous: true,
            danmaku_enabled: true,
            max_members: 0,
            sync_drift_threshold_secs: default_drift_threshold(),
            auto_next: true,
        }
    }
}

/// Watch-together room entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Room {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub owner_id: Uuid,
    pub has_password: bool,
    #[serde(skip_serializing)]
    pub password_hash: Option<String>,
    pub settings: RoomSettings,
    pub current_media_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// High-level media type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    #[default]
    Video,
    Audio,
    Stream,
}

/// Detected container / streaming manifest format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ContainerFormat {
    Mp4,
    Mkv,
    WebM,
    Flv,
    Hls,
    MpegTs,
    Dash,
    #[default]
    Unknown,
}

impl ContainerFormat {
    /// Returns the default MIME type for this container format.
    #[inline]
    pub const fn default_mime_type(self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::Mkv => "video/x-matroska",
            Self::WebM => "video/webm",
            Self::Flv => "video/x-flv",
            Self::Hls => "application/vnd.apple.mpegurl",
            Self::MpegTs => "video/mp2t",
            Self::Dash => "application/dash+xml",
            Self::Unknown => "application/octet-stream",
        }
    }
}

/// Result of inspecting a media stream/file header to determine browser compatibility.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SniffResult {
    pub format: ContainerFormat,
    pub needs_remux: bool,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub mime_type: String,
    pub reason: Option<String>,
}

impl Default for SniffResult {
    fn default() -> Self {
        Self {
            format: ContainerFormat::Unknown,
            needs_remux: false,
            video_codec: None,
            audio_codec: None,
            mime_type: ContainerFormat::Unknown.default_mime_type().to_string(),
            reason: None,
        }
    }
}

/// Media provider backend kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Alist,
    Direct,
    Local,
    Bilibili,
}

impl ProviderKind {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Alist => "alist",
            Self::Direct => "direct",
            Self::Local => "local",
            Self::Bilibili => "bilibili",
        }
    }
}

/// Stored configuration for a media provider instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: Uuid,
    pub name: String,
    pub kind: ProviderKind,
    /// Base URL (for AList / HTTP) or root directory path (for Local).
    pub endpoint: String,
    /// Provider-specific credentials or extra options (e.g., token, username, cookie, root_path).
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Directory listing entry returned by a [`crate::MediaProvider`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified_at: Option<DateTime<Utc>>,
    pub thumbnail: Option<String>,
    pub media_kind: Option<MediaKind>,
}

/// External or sidecar subtitle track associated with a media item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleTrack {
    pub label: String,
    pub language: Option<String>,
    pub url: String,
    /// Subtitle format hint (e.g. `"vtt"`, `"srt"`, `"ass"`).
    pub format: String,
    #[serde(default)]
    pub is_default: bool,
}

/// Playback engine hint for the web frontend player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackEngineHint {
    #[default]
    Native,
    HlsJs,
    MpegtsJs,
    DashJs,
    ProxyRemux,
}

/// Concrete media descriptor stored in a room or resolved on demand.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MediaItem {
    pub id: Uuid,
    pub title: String,
    pub kind: MediaKind,
    pub provider_id: Option<Uuid>,
    pub provider_kind: ProviderKind,
    /// Original URL or provider-relative path.
    pub source: String,
    pub duration_secs: Option<f64>,
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub subtitles: Vec<SubtitleTrack>,
    pub sniff: Option<SniffResult>,
}

/// Selectable video quality tier returned by a provider (e.g. Bilibili DASH).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaQualityOption {
    pub id: u32,
    pub label: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub frame_rate: Option<String>,
}

/// Selectable CDN node option returned by a provider (e.g. Bilibili PiliPlus CDN list).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaCdnOption {
    pub id: String,
    pub label: String,
}

/// Single fragmented-MP4 (DASH) track descriptor for the pure-Rust WASM MSE player.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DashTrackInfo {
    /// Proxied or signed edge URL serving the `.m4s` resource.
    pub url: String,
    /// Container MIME type (e.g. `"video/mp4"`, `"audio/mp4"`).
    pub mime_type: String,
    /// Codec string (e.g. `"avc1.640028"`, `"mp4a.40.2"`).
    pub codecs: String,
    /// Inclusive byte range of the initialization segment (e.g. `"0-999"`).
    pub init_range: String,
    /// Inclusive byte range of the `sidx` index box (e.g. `"1000-1999"`).
    pub index_range: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

/// Direct video/audio track metadata allowing `velvet-frontend` to play DASH
/// streams via pure-Rust MSE without loading `dash.js`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DashTracksMeta {
    pub video: DashTrackInfo,
    #[serde(default)]
    pub audio: Option<DashTrackInfo>,
    pub duration_secs: f64,
}

/// Resolved playback target returned by a [`crate::MediaProvider`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResolvedMedia {
    /// Direct HTTP(S) URL when remote, or `None` if served from `local_path`.
    pub url: Option<String>,
    /// Absolute local filesystem path when served directly by the server.
    pub local_path: Option<String>,
    /// Upstream HTTP headers required when proxying or fetching the stream.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Container/codec sniff result.
    pub sniff: SniffResult,
    /// Discovered sidecar or remote subtitles.
    #[serde(default)]
    pub subtitles: Vec<SubtitleTrack>,
    /// Suggested frontend playback engine.
    pub engine_hint: PlaybackEngineHint,
    /// Whether the frontend should route playback through the server's stream proxy.
    #[serde(default)]
    pub use_proxy: bool,
    /// Optional title discovered during resolution.
    pub title: Option<String>,
    /// Optional duration (seconds) discovered during resolution.
    pub duration_secs: Option<f64>,
    /// Available quality tiers for adaptive/selectable streams.
    #[serde(default)]
    pub qualities: Vec<MediaQualityOption>,
    /// Currently selected quality ID when applicable.
    #[serde(default)]
    pub active_quality: Option<u32>,
    /// Available CDN nodes for selectable streams.
    #[serde(default)]
    pub cdns: Vec<MediaCdnOption>,
    /// Currently selected CDN node ID when applicable.
    #[serde(default)]
    pub active_cdn: Option<String>,
    /// Direct DASH track metadata for the pure-Rust WASM MSE player (`rust_mse`).
    #[serde(default)]
    pub dash_tracks: Option<DashTracksMeta>,
}

/// Playlist entry inside a room.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlaylistItem {
    pub id: Uuid,
    pub room_id: Uuid,
    pub position: i64,
    pub media: MediaItem,
    pub added_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// Danmaku display mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DanmakuMode {
    #[default]
    Scroll,
    Top,
    Bottom,
}

/// Single danmaku comment anchored to a media timestamp.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DanmakuItem {
    pub id: Uuid,
    pub room_id: Uuid,
    pub media_id: Option<Uuid>,
    pub sender_id: Option<Uuid>,
    pub sender_name: String,
    pub text: String,
    /// Playback timestamp in seconds where this danmaku appears.
    pub time_secs: f64,
    pub mode: DanmakuMode,
    /// Hex RGB color string (e.g. `"#ffffff"`).
    pub color: String,
    pub created_at: DateTime<Utc>,
}

/// Authoritative synchronized playback state for a room.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlaybackState {
    pub media: Option<MediaItem>,
    pub playing: bool,
    /// Playback position in seconds at `updated_at_ms`.
    pub position_secs: f64,
    /// Playback speed multiplier (e.g. `1.0`).
    pub playback_rate: f64,
    /// Server monotonic/wall timestamp (Unix epoch milliseconds) when `position_secs` was recorded.
    pub updated_at_ms: i64,
    /// Monotonically increasing revision counter for conflict resolution.
    pub revision: u64,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            media: None,
            playing: false,
            position_secs: 0.0,
            playback_rate: 1.0,
            updated_at_ms: Utc::now().timestamp_millis(),
            revision: 0,
        }
    }
}

impl PlaybackState {
    /// Projects the expected playback position at `now_ms` (Unix epoch milliseconds).
    pub fn projected_position(&self, now_ms: i64) -> f64 {
        if !self.playing {
            return self.position_secs.max(0.0);
        }
        let elapsed_secs = ((now_ms - self.updated_at_ms).max(0) as f64) / 1000.0;
        (self.position_secs + elapsed_secs * self.playback_rate).max(0.0)
    }
}

/// Connected member inside a live room.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoomMember {
    pub session_id: Uuid,
    pub user_id: Option<Uuid>,
    pub username: String,
    pub is_host: bool,
    pub is_ready: bool,
    pub latency_ms: Option<u32>,
    pub joined_at: DateTime<Utc>,
}
