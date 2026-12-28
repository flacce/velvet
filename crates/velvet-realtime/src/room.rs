//! In-memory real-time room synchronization engine.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, OnceLock};
use std::sync::nonpoison::Mutex;
use std::time::Instant;

use axum::extract::ws::Utf8Bytes;
use chrono::Utc;
use dashmap::DashMap;
use velvet_common::constants::DEFAULT_ROOM_HISTORY_LIMIT;
use velvet_common::models::{DanmakuItem, MediaItem, PlaybackState, RoomMember, RoomSettings};
use velvet_common::ws::{WsClientMsg, WsServerMsg};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

/// Default per-room broadcast channel capacity.
pub const DEFAULT_BROADCAST_CAPACITY: usize = 256;

/// Minimum and maximum accepted playback speed multiplier.
const MIN_PLAYBACK_RATE: f64 = 0.1;
const MAX_PLAYBACK_RATE: f64 = 16.0;

/// Returns a monotonic Unix epoch timestamp in milliseconds anchored on first call.
///
/// Immune to wall-clock jumps / NTP backward adjustments during process lifetime.
#[inline]
pub fn now_unix_ms() -> i64 {
    static ANCHOR: OnceLock<(Instant, i64)> = OnceLock::new();
    let (base_instant, base_unix_ms) = *ANCHOR.get_or_init(|| (Instant::now(), Utc::now().timestamp_millis()));
    base_unix_ms.saturating_add(base_instant.elapsed().as_millis() as i64)
}

/// Projects the expected playback position accounting for measured client RTT.
///
/// Uses one-way latency (`rtt_ms / 2`) clamped to zero so stale or negative
/// measurements never move playback backwards.
#[inline]
pub fn project_position_with_rtt(state: &PlaybackState, server_now_ms: i64, rtt_ms: i64) -> f64 {
    let one_way_ms = rtt_ms.max(0) / 2;
    state.projected_position(server_now_ms.saturating_add(one_way_ms))
}

/// Outcome returned when a client successfully joins a [`RoomChannel`].
pub struct JoinOutcome {
    pub session_id: Uuid,
    pub member: RoomMember,
    pub welcome: WsServerMsg,
    pub recent_chat: Vec<WsServerMsg>,
    pub rx: broadcast::Receiver<WsServerMsg>,
    pub rx_json: broadcast::Receiver<Utf8Bytes>,
    pub state_rx: watch::Receiver<PlaybackState>,
}

/// Registry of active watch-together rooms indexed by room key (e.g. room ID or slug).
pub struct RoomHub {
    rooms: DashMap<String, Arc<RoomChannel>>,
    history_limit: usize,
    broadcast_capacity: usize,
}

impl Default for RoomHub {
    fn default() -> Self {
        Self::new()
    }
}

impl RoomHub {
    /// Creates a new room hub with workspace default buffer capacities.
    pub fn new() -> Self {
        Self {
            rooms: DashMap::new(),
            history_limit: DEFAULT_ROOM_HISTORY_LIMIT,
            broadcast_capacity: DEFAULT_BROADCAST_CAPACITY,
        }
    }

    /// Creates a new room hub with custom chat/danmaku history limit and broadcast capacity.
    pub fn with_limits(history_limit: usize, broadcast_capacity: usize) -> Self {
        Self {
            rooms: DashMap::new(),
            history_limit: history_limit.max(1),
            broadcast_capacity: broadcast_capacity.max(16),
        }
    }

    /// Retrieves an existing room channel or creates a new one using the provided metadata.
    pub fn get_or_create(
        &self,
        room_key: impl Into<String>,
        room_id: Uuid,
        settings: RoomSettings,
    ) -> Arc<RoomChannel> {
        let key = room_key.into();
        if let Some(existing) = self.rooms.get(&key) {
            return Arc::clone(existing.value());
        }
        let entry = self
            .rooms
            .entry(key.clone())
            .or_insert_with(|| {
                Arc::new(RoomChannel::new(
                    room_id,
                    key,
                    settings,
                    self.history_limit,
                    self.broadcast_capacity,
                ))
            });
        Arc::clone(entry.value())
    }

    /// Looks up an active room channel by key.
    pub fn get(&self, room_key: &str) -> Option<Arc<RoomChannel>> {
        self.rooms.get(room_key).map(|r| Arc::clone(r.value()))
    }

    /// Removes and returns a room channel by key.
    pub fn remove(&self, room_key: &str) -> Option<Arc<RoomChannel>> {
        self.rooms.remove(room_key).map(|(_, ch)| ch)
    }

    /// Removes the room channel only if it currently has zero online members.
    pub fn remove_if_empty(&self, room_key: &str) -> bool {
        self.rooms
            .remove_if(room_key, |_, ch| ch.is_empty())
            .is_some()
    }

    /// Updates settings on an active room if present.
    pub fn update_room_settings(&self, room_key: &str, settings: RoomSettings) {
        if let Some(ch) = self.rooms.get(room_key) {
            ch.update_settings(settings);
        }
    }

    /// Number of active rooms currently tracked.
    pub fn room_count(&self) -> usize {
        self.rooms.len()
    }

    /// Online member count for a specific room (`0` if the room is not active).
    pub fn member_count(&self, room_key: &str) -> usize {
        self.rooms
            .get(room_key)
            .map(|ch| ch.member_count())
            .unwrap_or(0)
    }

    /// Returns keys of all currently active rooms.
    pub fn active_rooms(&self) -> Vec<String> {
        self.rooms.iter().map(|e| e.key().clone()).collect()
    }
}

/// Mutable per-room state guarded by a non-poisoning mutex.
pub struct RoomState {
    settings: RoomSettings,
    playback: PlaybackState,
    members: Vec<RoomMember>,
    host_session_id: Option<Uuid>,
    chat_history: VecDeque<WsServerMsg>,
    /// Timed danmaku indexed by quantized media position in milliseconds.
    danmaku_cache: BTreeMap<i64, Vec<DanmakuItem>>,
    danmaku_count: usize,
    history_limit: usize,
}

impl RoomState {
    fn new(settings: RoomSettings, history_limit: usize) -> Self {
        Self {
            settings,
            playback: PlaybackState::default(),
            members: Vec::new(),
            host_session_id: None,
            chat_history: VecDeque::with_capacity(history_limit.min(256)),
            danmaku_cache: BTreeMap::new(),
            danmaku_count: 0,
            history_limit: history_limit.max(1),
        }
    }

    fn can_control(&self, session_id: Uuid) -> bool {
        if self.host_session_id == Some(session_id) {
            return true;
        }
        self.settings.allow_guest_control
    }

    fn is_host(&self, session_id: Uuid) -> bool {
        self.host_session_id == Some(session_id)
    }

    fn find_member(&self, session_id: Uuid) -> Option<&RoomMember> {
        self.members.iter().find(|m| m.session_id == session_id)
    }

    fn find_member_mut(&mut self, session_id: Uuid) -> Option<&mut RoomMember> {
        self.members.iter_mut().find(|m| m.session_id == session_id)
    }

    fn push_chat(&mut self, msg: WsServerMsg) {
        if self.chat_history.len() >= self.history_limit {
            self.chat_history.pop_front();
        }
        self.chat_history.push_back(msg);
    }

    fn push_danmaku(&mut self, item: DanmakuItem) {
        let key = (item.time_secs.max(0.0) * 1000.0).round() as i64;
        self.danmaku_cache.entry(key).or_default().push(item);
        self.danmaku_count += 1;

        while self.danmaku_count > self.history_limit {
            if let Some(mut first) = self.danmaku_cache.first_entry() {
                if !first.get().is_empty() {
                    first.get_mut().remove(0);
                    self.danmaku_count -= 1;
                }
                if first.get().is_empty() {
                    first.remove();
                }
            } else {
                break;
            }
        }
    }

    fn advance_playback(&mut self, playing: bool, position_secs: f64, playback_rate: f64, now_ms: i64) {
        self.playback.playing = playing;
        self.playback.position_secs = position_secs.max(0.0);
        self.playback.playback_rate = playback_rate;
        self.playback.updated_at_ms = now_ms;
        self.playback.revision = self.playback.revision.saturating_add(1);
    }
}

/// Live broadcast channel and synchronized state container for a single room.
pub struct RoomChannel {
    room_id: Uuid,
    room_key: String,
    state: Mutex<RoomState>,
    tx: broadcast::Sender<WsServerMsg>,
    tx_json: broadcast::Sender<Utf8Bytes>,
    state_tx: watch::Sender<PlaybackState>,
}

impl RoomChannel {
    /// Creates a new room channel.
    pub fn new(
        room_id: Uuid,
        room_key: String,
        settings: RoomSettings,
        history_limit: usize,
        broadcast_capacity: usize,
    ) -> Self {
        let (tx, _) = broadcast::channel(broadcast_capacity);
        let (tx_json, _) = broadcast::channel(broadcast_capacity);
        let (state_tx, _) = watch::channel(PlaybackState::default());
        Self {
            room_id,
            room_key,
            state: Mutex::new(RoomState::new(settings, history_limit)),
            tx,
            tx_json,
            state_tx,
        }
    }

    #[inline]
    pub fn room_id(&self) -> Uuid {
        self.room_id
    }

    #[inline]
    pub fn room_key(&self) -> &str {
        &self.room_key
    }

    /// Subscribes to the room's broadcast stream of [`WsServerMsg`] frames.
    pub fn subscribe(&self) -> broadcast::Receiver<WsServerMsg> {
        self.tx.subscribe()
    }

    /// Broadcasts a message to all currently subscribed listeners.
    ///
    /// Serializes the JSON payload **once** into a ref-counted [`Utf8Bytes`] frame
    /// for true zero-copy fan-out across all WebSocket connections.
    pub fn broadcast(&self, msg: WsServerMsg) {
        if let WsServerMsg::StateSync { ref state, .. } | WsServerMsg::MediaChanged { ref state, .. } = msg {
            self.state_tx.send_replace(state.clone());
        }
        if self.tx_json.receiver_count() > 0
            && let Ok(json) = serde_json::to_string(&msg)
        {
            let _ = self.tx_json.send(Utf8Bytes::from(json));
        }
        if self.tx.receiver_count() > 0 {
            let _ = self.tx.send(msg);
        }
    }

    /// Subscribes to the room's latest playback state via a lossless watch channel.
    pub fn subscribe_state(&self) -> watch::Receiver<PlaybackState> {
        self.state_tx.subscribe()
    }

    /// Joins a client session into the room.
    ///
    /// The first member to join is automatically promoted to host.
    pub fn join(
        &self,
        user_id: Option<Uuid>,
        username: String,
    ) -> Result<JoinOutcome, Box<WsServerMsg>> {
        let now_ms = now_unix_ms();
        let session_id = Uuid::new_v4();
        let rx = self.tx.subscribe();
        let rx_json = self.tx_json.subscribe();
        let state_rx = self.state_tx.subscribe();

        let (member, welcome, recent_chat, joined_broadcast) = {
            let mut st = self.state.lock();
            if st.settings.max_members > 0 && st.members.len() >= st.settings.max_members as usize {
                return Err(Box::new(WsServerMsg::Error {
                    code: "ROOM_FULL".to_string(),
                    message: "room has reached maximum member capacity".to_string(),
                }));
            }

            let is_host = st.host_session_id.is_none();
            if is_host {
                st.host_session_id = Some(session_id);
            }

            let member = RoomMember {
                session_id,
                user_id,
                username,
                is_host,
                is_ready: true,
                latency_ms: None,
                joined_at: Utc::now(),
            };
            st.members.push(member.clone());

            let welcome = WsServerMsg::Welcome {
                room_id: self.room_id,
                session_id,
                member: member.clone(),
                state: st.playback.clone(),
                members: st.members.clone(),
                server_time_ms: now_ms,
            };
            let recent_chat = st.chat_history.iter().cloned().collect();
            let joined_broadcast = WsServerMsg::MemberJoined {
                member: member.clone(),
            };
            (member, welcome, recent_chat, joined_broadcast)
        };

        self.broadcast(joined_broadcast);

        Ok(JoinOutcome {
            session_id,
            member,
            welcome,
            recent_chat,
            rx,
            rx_json,
            state_rx,
        })
    }

    /// Removes a member session from the room and automatically transfers host
    /// privileges to the earliest-joined remaining member if the host left.
    pub fn leave(&self, session_id: Uuid) -> Option<RoomMember> {
        let (removed, new_host) = {
            let mut st = self.state.lock();
            let pos = st.members.iter().position(|m| m.session_id == session_id)?;
            let removed = st.members.remove(pos);

            let new_host = if st.host_session_id == Some(session_id) {
                if let Some(next) = st.members.first_mut() {
                    next.is_host = true;
                    let next_clone = next.clone();
                    st.host_session_id = Some(next_clone.session_id);
                    Some(next_clone)
                } else {
                    st.host_session_id = None;
                    None
                }
            } else {
                None
            };
            (removed, new_host)
        };

        self.broadcast(WsServerMsg::MemberLeft {
            session_id: removed.session_id,
            username: removed.username.clone(),
        });

        if let Some(host) = new_host {
            self.broadcast(WsServerMsg::HostChanged {
                new_host_session_id: host.session_id,
                new_host_username: host.username.clone(),
            });
            self.broadcast(WsServerMsg::MemberUpdated { member: host });
        }

        Some(removed)
    }

    /// Handles an incoming [`WsClientMsg`] using the current wall clock.
    ///
    /// Returns messages to be delivered directly to the sender only (such as
    /// `Pong`, `StateSync` for `RequestState`, or `Error`). Room-wide updates
    /// are broadcast via the room channel.
    pub fn handle_message(&self, session_id: Uuid, msg: WsClientMsg) -> Vec<WsServerMsg> {
        self.handle_message_at(session_id, msg, now_unix_ms())
    }

    /// Deterministic variant of [`Self::handle_message`] accepting an explicit server timestamp (ms).
    pub fn handle_message_at(
        &self,
        session_id: Uuid,
        msg: WsClientMsg,
        now_ms: i64,
    ) -> Vec<WsServerMsg> {
        let mut direct = Vec::new();
        let mut to_broadcast = Vec::new();

        {
            let mut st = self.state.lock();
            match msg {
                WsClientMsg::Ping { client_time_ms } => {
                    direct.push(WsServerMsg::Pong {
                        client_time_ms,
                        server_time_ms: now_ms,
                    });
                }

                WsClientMsg::RequestState => {
                    direct.push(WsServerMsg::StateSync {
                        state: st.playback.clone(),
                        triggered_by: Some(session_id),
                        server_time_ms: now_ms,
                    });
                }

                WsClientMsg::Play { position_secs } => {
                    if !st.can_control(session_id) {
                        direct.push(permission_denied("only the host can control playback"));
                        return direct;
                    }
                    let pos = position_secs
                        .filter(|p| p.is_finite())
                        .unwrap_or_else(|| st.playback.projected_position(now_ms));
                    let rate = st.playback.playback_rate;
                    st.advance_playback(true, pos, rate, now_ms);
                    to_broadcast.push(WsServerMsg::StateSync {
                        state: st.playback.clone(),
                        triggered_by: Some(session_id),
                        server_time_ms: now_ms,
                    });
                }

                WsClientMsg::Pause { position_secs } => {
                    if !st.can_control(session_id) {
                        direct.push(permission_denied("only the host can control playback"));
                        return direct;
                    }
                    let pos = position_secs
                        .filter(|p| p.is_finite())
                        .unwrap_or_else(|| st.playback.projected_position(now_ms));
                    let rate = st.playback.playback_rate;
                    st.advance_playback(false, pos, rate, now_ms);
                    to_broadcast.push(WsServerMsg::StateSync {
                        state: st.playback.clone(),
                        triggered_by: Some(session_id),
                        server_time_ms: now_ms,
                    });
                }

                WsClientMsg::Seek { position_secs } => {
                    if !st.can_control(session_id) {
                        direct.push(permission_denied("only the host can seek playback"));
                        return direct;
                    }
                    if !position_secs.is_finite() {
                        direct.push(WsServerMsg::Error {
                            code: "INVALID_POSITION".to_string(),
                            message: "seek position must be a finite number".to_string(),
                        });
                        return direct;
                    }
                    let playing = st.playback.playing;
                    let rate = st.playback.playback_rate;
                    st.advance_playback(playing, position_secs, rate, now_ms);
                    to_broadcast.push(WsServerMsg::StateSync {
                        state: st.playback.clone(),
                        triggered_by: Some(session_id),
                        server_time_ms: now_ms,
                    });
                }

                WsClientMsg::SetRate { playback_rate } => {
                    if !st.can_control(session_id) {
                        direct.push(permission_denied("only the host can change playback rate"));
                        return direct;
                    }
                    if !playback_rate.is_finite()
                        || !(MIN_PLAYBACK_RATE..=MAX_PLAYBACK_RATE).contains(&playback_rate)
                    {
                        direct.push(WsServerMsg::Error {
                            code: "INVALID_RATE".to_string(),
                            message: format!(
                                "playback rate must be between {MIN_PLAYBACK_RATE} and {MAX_PLAYBACK_RATE}"
                            ),
                        });
                        return direct;
                    }
                    let pos = st.playback.projected_position(now_ms);
                    let playing = st.playback.playing;
                    st.advance_playback(playing, pos, playback_rate, now_ms);
                    to_broadcast.push(WsServerMsg::StateSync {
                        state: st.playback.clone(),
                        triggered_by: Some(session_id),
                        server_time_ms: now_ms,
                    });
                }

                WsClientMsg::SyncUpdate {
                    playing,
                    position_secs,
                    playback_rate,
                } => {
                    if !st.can_control(session_id) {
                        direct.push(permission_denied("only the host can push sync updates"));
                        return direct;
                    }
                    if !position_secs.is_finite()
                        || !playback_rate.is_finite()
                        || !(MIN_PLAYBACK_RATE..=MAX_PLAYBACK_RATE).contains(&playback_rate)
                    {
                        direct.push(WsServerMsg::Error {
                            code: "INVALID_SYNC_STATE".to_string(),
                            message: "invalid playback position or rate".to_string(),
                        });
                        return direct;
                    }
                    st.advance_playback(playing, position_secs, playback_rate, now_ms);
                    to_broadcast.push(WsServerMsg::StateSync {
                        state: st.playback.clone(),
                        triggered_by: Some(session_id),
                        server_time_ms: now_ms,
                    });
                }

                WsClientMsg::SetMedia { media, .. } => {
                    if !st.can_control(session_id) {
                        direct.push(permission_denied("only the host can change media"));
                        return direct;
                    }
                    let media = media.map(|m| *m);
                    let rate = st.playback.playback_rate;
                    st.playback.media = media.clone();
                    st.advance_playback(false, 0.0, rate, now_ms);
                    to_broadcast.push(WsServerMsg::MediaChanged {
                        media,
                        state: st.playback.clone(),
                        changed_by: Some(session_id),
                    });
                }

                WsClientMsg::TransferHost { target_session_id } => {
                    if !st.is_host(session_id) {
                        direct.push(permission_denied("only the current host can transfer host role"));
                        return direct;
                    }
                    if session_id == target_session_id {
                        return direct;
                    }
                    let Some(target_idx) = st
                        .members
                        .iter()
                        .position(|m| m.session_id == target_session_id)
                    else {
                        direct.push(WsServerMsg::Error {
                            code: "MEMBER_NOT_FOUND".to_string(),
                            message: "target member is not in this room".to_string(),
                        });
                        return direct;
                    };

                    let old_member = if let Some(old) = st.find_member_mut(session_id) {
                        old.is_host = false;
                        Some(old.clone())
                    } else {
                        None
                    };
                    let new_host = {
                        let target = &mut st.members[target_idx];
                        target.is_host = true;
                        let cloned = target.clone();
                        st.host_session_id = Some(cloned.session_id);
                        cloned
                    };

                    to_broadcast.push(WsServerMsg::HostChanged {
                        new_host_session_id: new_host.session_id,
                        new_host_username: new_host.username.clone(),
                    });
                    if let Some(old) = old_member {
                        to_broadcast.push(WsServerMsg::MemberUpdated { member: old });
                    }
                    to_broadcast.push(WsServerMsg::MemberUpdated { member: new_host });
                }

                WsClientMsg::Chat { text } => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        return direct;
                    }
                    let Some(sender) = st.find_member(session_id).cloned() else {
                        direct.push(WsServerMsg::Error {
                            code: "NOT_JOINED".to_string(),
                            message: "session is not registered in this room".to_string(),
                        });
                        return direct;
                    };
                    let chat_msg = WsServerMsg::Chat {
                        id: Uuid::new_v4(),
                        sender_id: sender.user_id,
                        sender_name: sender.username,
                        text: trimmed.to_string(),
                        sent_at: Utc::now(),
                    };
                    st.push_chat(chat_msg.clone());
                    to_broadcast.push(chat_msg);
                }

                WsClientMsg::Danmaku {
                    text,
                    time_secs,
                    mode,
                    color,
                } => {
                    if !st.settings.danmaku_enabled {
                        direct.push(permission_denied("danmaku is disabled in this room"));
                        return direct;
                    }
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        return direct;
                    }
                    let Some(sender) = st.find_member(session_id).cloned() else {
                        direct.push(WsServerMsg::Error {
                            code: "NOT_JOINED".to_string(),
                            message: "session is not registered in this room".to_string(),
                        });
                        return direct;
                    };
                    let safe_time = if time_secs.is_finite() {
                        time_secs.max(0.0)
                    } else {
                        st.playback.projected_position(now_ms)
                    };
                    let item = DanmakuItem {
                        id: Uuid::new_v4(),
                        room_id: self.room_id,
                        media_id: st.playback.media.as_ref().map(|m| m.id),
                        sender_id: sender.user_id,
                        sender_name: sender.username,
                        text: trimmed.to_string(),
                        time_secs: safe_time,
                        mode,
                        color,
                        created_at: Utc::now(),
                    };
                    st.push_danmaku(item.clone());
                    to_broadcast.push(WsServerMsg::Danmaku { item });
                }
            }
        }

        for msg in to_broadcast {
            self.broadcast(msg);
        }

        direct
    }

    /// Directly replaces the room's active media item (e.g. from REST APIs).
    pub fn set_media_system(&self, media: Option<MediaItem>) {
        self.restore_playback_system(media, 0.0, 1.0);
    }

    /// Restores room media and persisted playback position/rate (paused) without a member trigger.
    pub fn restore_playback_system(
        &self,
        media: Option<MediaItem>,
        position_secs: f64,
        playback_rate: f64,
    ) {
        let now_ms = now_unix_ms();
        let safe_pos = if position_secs.is_finite() && position_secs > 0.0 {
            position_secs
        } else {
            0.0
        };
        let safe_rate = if playback_rate.is_finite() {
            playback_rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
        } else {
            1.0
        };
        let broadcast_msg = {
            let mut st = self.state.lock();
            st.playback.media = media.clone();
            st.advance_playback(false, safe_pos, safe_rate, now_ms);
            WsServerMsg::MediaChanged {
                media,
                state: st.playback.clone(),
                changed_by: None,
            }
        };
        self.broadcast(broadcast_msg);
    }

    /// Updates a member's measured RTT latency in milliseconds.
    pub fn set_member_latency(&self, session_id: Uuid, latency_ms: u32) {
        let updated = {
            let mut st = self.state.lock();
            st.find_member_mut(session_id).map(|m| {
                m.latency_ms = Some(latency_ms);
                m.clone()
            })
        };
        if let Some(member) = updated {
            self.broadcast(WsServerMsg::MemberUpdated { member });
        }
    }

    /// Updates the room's settings in place.
    pub fn update_settings(&self, settings: RoomSettings) {
        self.state.lock().settings = settings;
    }

    /// Returns a snapshot of the room's authoritative [`PlaybackState`].
    pub fn snapshot_state(&self) -> PlaybackState {
        self.state.lock().playback.clone()
    }

    /// Returns a snapshot of currently connected members.
    pub fn members(&self) -> Vec<RoomMember> {
        self.state.lock().members.clone()
    }

    /// Returns the current host session ID, if any member is connected.
    pub fn host_session_id(&self) -> Option<Uuid> {
        self.state.lock().host_session_id
    }

    /// Returns the number of online members.
    pub fn member_count(&self) -> usize {
        self.state.lock().members.len()
    }

    /// Returns `true` if `session_id` is currently joined and belongs to `user_id`.
    pub fn has_member_session(&self, session_id: Uuid, user_id: Uuid) -> bool {
        self.state
            .lock()
            .members
            .iter()
            .any(|m| m.session_id == session_id && m.user_id == Some(user_id))
    }

    /// Returns `true` if no members are currently connected.
    pub fn is_empty(&self) -> bool {
        self.state.lock().members.is_empty()
    }

    /// Returns a snapshot of the room's recent chat history.
    pub fn recent_chat(&self) -> Vec<WsServerMsg> {
        self.state.lock().chat_history.iter().cloned().collect()
    }

    /// Returns cached danmaku items falling within `[start_secs, end_secs]`.
    pub fn danmaku_in_range(&self, start_secs: f64, end_secs: f64) -> Vec<DanmakuItem> {
        let start_key = (start_secs.max(0.0) * 1000.0).floor() as i64;
        let end_key = (end_secs.max(start_secs) * 1000.0).ceil() as i64;
        let st = self.state.lock();
        let mut out = Vec::new();
        for (_, items) in st.danmaku_cache.range(start_key..=end_key) {
            out.extend(items.iter().cloned());
        }
        out
    }
}

#[inline]
fn permission_denied(message: &str) -> WsServerMsg {
    WsServerMsg::Error {
        code: "FORBIDDEN".to_string(),
        message: message.to_string(),
    }
}
