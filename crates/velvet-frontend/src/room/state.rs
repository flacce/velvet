use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::models::{
    MediaCdnOption, MediaItem, MediaQualityOption, PlaybackEngineHint, PlaybackState, PlaylistItem,
    Room, RoomMember,
};
use velvet_common::ws::WsClientMsg;
use web_sys::{EventSource, WebSocket};

use crate::api::{self, BiliSponsorSegment};
use crate::storage::{get_str, set_str, CDN_KEY, QN_KEY};

pub const DM_COLORS: &[&str] = &["#ffffff", "#ff5a64", "#fbbf24", "#34d399", "#60a5fa", "#c084fc"];
pub const PLAYBACK_RATES: &[f64] = &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

#[derive(Debug, Clone)]
pub struct ChatEntry {
    pub id: Uuid,
    pub sender_name: String,
    pub text: String,
    pub time_label: String,
}

#[derive(Clone, Copy)]
pub struct RoomCtx {
    pub room_id: RwSignal<String>,
    pub room: RwSignal<Option<Room>>,
    pub my_session_id: RwSignal<Option<Uuid>>,
    pub members: RwSignal<Vec<RoomMember>>,
    pub playlist: RwSignal<Vec<PlaylistItem>>,
    pub chat: RwSignal<Vec<ChatEntry>>,
    pub current_media: RwSignal<Option<MediaItem>>,
    pub playback_state: RwSignal<PlaybackState>,

    // WS & sync metrics
    pub ws_connected: RwSignal<bool>,
    pub ws_label: RwSignal<String>,
    pub rtt_ms: RwSignal<Option<i64>>,
    pub clock_offset_ms: RwSignal<i64>,
    pub has_clock_offset: RwSignal<bool>,
    pub rtt_samples: StoredValue<Vec<(i64, i64)>, LocalStorage>,
    pub last_revision: RwSignal<u64>,
    pub drift_secs: RwSignal<Option<f64>>,
    pub ws_handle: StoredValue<Option<WebSocket>, LocalStorage>,
    pub sse_handle: StoredValue<Option<EventSource>, LocalStorage>,
    pub use_sse: RwSignal<bool>,
    pub ws_disposed: RwSignal<bool>,
    pub ws_reconnect_attempt: RwSignal<u32>,
    pub ws_ever_connected: RwSignal<bool>,
    pub ws_gen: RwSignal<u64>,
    pub ws_reconnect_timer: StoredValue<Option<TimeoutHandle>, LocalStorage>,
    pub suppressing: RwSignal<bool>,
    pub suppress_count: RwSignal<u32>,
    pub media_ready: RwSignal<bool>,
    pub pending_seek: RwSignal<Option<f64>>,
    pub attach_gen: RwSignal<u64>,
    pub autoplay_blocked: RwSignal<bool>,

    // Player UI state
    pub playing: RwSignal<bool>,
    pub current_time: RwSignal<f64>,
    pub duration: RwSignal<f64>,
    pub buffered_end: RwSignal<f64>,
    pub volume: RwSignal<f64>,
    pub muted: RwSignal<bool>,
    pub rate: RwSignal<f64>,
    pub theater: RwSignal<bool>,
    pub engine_hint: RwSignal<String>,
    pub res_label: RwSignal<String>,
    pub hud_text: RwSignal<Option<String>>,

    // Quality / CDN selectors & BSB SponsorBlock
    pub qualities: RwSignal<Vec<MediaQualityOption>>,
    pub active_qn: RwSignal<Option<u32>>,
    pub cdns: RwSignal<Vec<MediaCdnOption>>,
    pub active_cdn: RwSignal<Option<String>>,
    pub sponsor_segments: RwSignal<Vec<BiliSponsorSegment>>,
    pub skipped_uuids: StoredValue<Vec<String>, LocalStorage>,
    pub skip_sponsor: RwSignal<bool>,
    pub pending_resume: RwSignal<Option<(String, f64)>>,

    // Danmaku & Audio
    pub dm_enabled: RwSignal<bool>,
    pub dm_opacity: RwSignal<f64>,
    pub dm_color: RwSignal<String>,
    pub audio_open: RwSignal<bool>,
    pub audio_gain: RwSignal<f64>,
    pub audio_loudness: RwSignal<bool>,

    // Sidebars & Modals
    pub active_tab: RwSignal<&'static str>,
    pub show_add_media: RwSignal<bool>,
    pub show_shortcuts: RwSignal<bool>,
    pub toast: Callback<(String, bool)>,
}

impl RoomCtx {
    pub fn is_host(&self) -> bool {
        let me = self.my_session_id.get();
        self.members
            .get()
            .iter()
            .any(|m| Some(m.session_id) == me && m.is_host)
    }

    pub fn send_ws(&self, msg: &WsClientMsg) {
        if self.use_sse.get_untracked() {
            let Some(session_id) = self.my_session_id.get_untracked() else {
                return;
            };
            let room_id = self.room_id.get_untracked();
            let payload = msg.clone();
            let ctx = *self;
            spawn_local(async move {
                if let Ok(replies) = api::post_room_event(&room_id, session_id, &payload).await {
                    for reply in replies {
                        super::ws::handle_server_msg(ctx, reply);
                    }
                }
            });
            return;
        }
        self.ws_handle.with_value(|opt| {
            if let Some(ws) = opt
                && ws.ready_state() == WebSocket::OPEN
                && let Ok(text) = serde_json::to_string(msg)
            {
                let _ = ws.send_with_str(&text);
            }
        });
    }

    pub fn show_hud(&self, text: String) {
        self.hud_text.set(Some(text.clone()));
        let hud = self.hud_text;
        set_timeout(
            move || {
                if hud.get_untracked().as_deref() == Some(text.as_str()) {
                    hud.set(None);
                }
            },
            std::time::Duration::from_millis(900),
        );
    }

    pub fn preferred_qn(&self) -> Option<u32> {
        self.active_qn
            .get_untracked()
            .or_else(|| get_str(QN_KEY).and_then(|s| s.parse::<u32>().ok()))
    }

    pub fn preferred_cdn(&self) -> Option<String> {
        self.active_cdn.get_untracked().or_else(|| get_str(CDN_KEY))
    }

    pub fn save_qn(&self, qn: u32) {
        self.active_qn.set(Some(qn));
        set_str(QN_KEY, &qn.to_string());
    }

    pub fn save_cdn(&self, cdn: &str) {
        self.active_cdn.set(Some(cdn.to_string()));
        set_str(CDN_KEY, cdn);
    }
}

pub fn engine_hint_str(hint: PlaybackEngineHint) -> &'static str {
    match hint {
        PlaybackEngineHint::Native => "native",
        PlaybackEngineHint::HlsJs => "hls_js",
        PlaybackEngineHint::MpegtsJs => "mpegts_js",
        PlaybackEngineHint::DashJs => "dash_js",
        PlaybackEngineHint::ProxyRemux => "proxy_remux",
    }
}

pub fn now_hhmm() -> String {
    let d = js_sys::Date::new_0();
    format!("{:02}:{:02}", d.get_hours(), d.get_minutes())
}

pub fn video_el() -> Option<web_sys::HtmlVideoElement> {
    use wasm_bindgen::JsCast;
    web_sys::window()?
        .document()?
        .get_element_by_id("r-video")?
        .dyn_into::<web_sys::HtmlVideoElement>()
        .ok()
}

pub fn with_suppress(ctx: RoomCtx, f: impl FnOnce()) {
    ctx.suppress_count.update(|c| *c = c.saturating_add(1));
    ctx.suppressing.set(true);
    f();
    set_timeout(
        move || {
            let next = ctx.suppress_count.get_untracked().saturating_sub(1);
            ctx.suppress_count.set(next);
            if next == 0 {
                ctx.suppressing.set(false);
            }
        },
        std::time::Duration::from_millis(400),
    );
}
