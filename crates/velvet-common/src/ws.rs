//! WebSocket wire protocol messages exchanged between clients and `velvet-realtime`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::models::{DanmakuItem, DanmakuMode, MediaItem, PlaybackState, RoomMember};

/// Messages sent from a connected browser client to the server over WebSocket.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsClientMsg {
    /// Heartbeat ping with client timestamp (Unix epoch ms) for RTT estimation.
    Ping { client_time_ms: i64 },

    /// Full playback state update (typically sent by host or authorized controller).
    SyncUpdate {
        playing: bool,
        position_secs: f64,
        playback_rate: f64,
    },

    /// Start or resume playback at optional position.
    Play { position_secs: Option<f64> },

    /// Pause playback at optional position.
    Pause { position_secs: Option<f64> },

    /// Seek to an explicit timestamp (seconds).
    Seek { position_secs: f64 },

    /// Change playback speed multiplier (e.g. `1.0`, `1.25`, `2.0`).
    SetRate { playback_rate: f64 },

    /// Switch the room's active media item (either by playlist item ID or inline media).
    SetMedia {
        playlist_item_id: Option<Uuid>,
        media: Option<Box<MediaItem>>,
    },

    /// Send a room chat message.
    Chat { text: String },

    /// Send a timed danmaku comment.
    Danmaku {
        text: String,
        time_secs: f64,
        #[serde(default)]
        mode: DanmakuMode,
        #[serde(default = "default_danmaku_color")]
        color: String,
    },

    /// Ask the server to re-send the authoritative room state.
    RequestState,

    /// Transfer room host privileges to another connected member session.
    TransferHost { target_session_id: Uuid },
}

fn default_danmaku_color() -> String {
    "#ffffff".to_string()
}

/// Messages sent from the server to connected clients over WebSocket.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsServerMsg {
    /// Heartbeat response echoing `client_time_ms` along with authoritative `server_time_ms`.
    Pong {
        client_time_ms: i64,
        server_time_ms: i64,
    },

    /// Initial handshake payload sent immediately upon joining a room.
    Welcome {
        room_id: Uuid,
        session_id: Uuid,
        member: RoomMember,
        state: PlaybackState,
        members: Vec<RoomMember>,
        server_time_ms: i64,
    },

    /// Broadcast authoritative playback state snapshot.
    StateSync {
        state: PlaybackState,
        triggered_by: Option<Uuid>,
        server_time_ms: i64,
    },

    /// Broadcast when a new member joins the room.
    MemberJoined { member: RoomMember },

    /// Broadcast when a member disconnects from the room.
    MemberLeft {
        session_id: Uuid,
        username: String,
    },

    /// Broadcast when a member's metadata (host flag, readiness, latency) changes.
    MemberUpdated { member: RoomMember },

    /// Broadcast chat message.
    Chat {
        id: Uuid,
        sender_id: Option<Uuid>,
        sender_name: String,
        text: String,
        sent_at: DateTime<Utc>,
    },

    /// Broadcast danmaku item.
    Danmaku { item: DanmakuItem },

    /// Broadcast when the active media item changes.
    MediaChanged {
        media: Option<MediaItem>,
        state: PlaybackState,
        changed_by: Option<Uuid>,
    },

    /// Broadcast when room host role is transferred.
    HostChanged {
        new_host_session_id: Uuid,
        new_host_username: String,
    },

    /// Error message directed to a specific client.
    Error { code: String, message: String },
}
