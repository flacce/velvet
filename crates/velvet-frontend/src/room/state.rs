use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::models::{
    MediaCdnOption, MediaItem, MediaQualityOption, PlaybackEngineHint, PlaybackState, PlaylistItem,
    Room, RoomMember,
};
use velvet_common::ws::WsClientMsg;
use wasm_bindgen::JsCast;
use web_sys::{EventSource, WebSocket};

use crate::api::{self, BiliSponsorSegment};
use crate::i18n::Lang;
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
    pub web_fullscreen: RwSignal<bool>,
    pub engine_hint: RwSignal<String>,
    pub res_label: RwSignal<String>,
    pub hud_text: RwSignal<Option<String>>,
    pub is_scrubbing: RwSignal<bool>,
    pub controls_idle: RwSignal<bool>,
    pub controls_locked: RwSignal<bool>,
    pub lock_hint_visible: RwSignal<bool>,
    pub auto_play_media_id: RwSignal<Option<Uuid>>,
    pub idle_timer: StoredValue<Option<TimeoutHandle>, LocalStorage>,
    pub lock_timer: StoredValue<Option<TimeoutHandle>, LocalStorage>,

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

    pub fn can_control(&self) -> bool {
        let allow_guest = self
            .room
            .get_untracked()
            .is_some_and(|r| r.settings.allow_guest_control);
        if allow_guest {
            return true;
        }
        let me = self.my_session_id.get_untracked();
        self.members
            .get_untracked()
            .iter()
            .any(|m| Some(m.session_id) == me && m.is_host)
    }

    pub fn adjacent_episode_reactive(&self, offset: isize) -> Option<PlaylistItem> {
        let cur = self.current_media.get()?;
        let list = self.playlist.get();
        let idx = list
            .iter()
            .position(|it| it.media.id == cur.id)
            .or_else(|| list.iter().position(|it| it.media.source == cur.source))?;
        let target = idx as isize + offset;
        if target < 0 || (target as usize) >= list.len() {
            return None;
        }
        Some(list[target as usize].clone())
    }

    pub fn adjacent_episode(&self, offset: isize) -> Option<PlaylistItem> {
        let cur = self.current_media.get_untracked()?;
        let list = self.playlist.get_untracked();
        let idx = list
            .iter()
            .position(|it| it.media.id == cur.id)
            .or_else(|| list.iter().position(|it| it.media.source == cur.source))?;
        let target = idx as isize + offset;
        if target < 0 || (target as usize) >= list.len() {
            return None;
        }
        Some(list[target as usize].clone())
    }

    pub fn switch_episode(&self, offset: isize, lang: Lang, auto_play: bool) -> bool {
        let Some(target) = self.adjacent_episode(offset) else {
            self.show_hud(
                if offset < 0 {
                    lang.pick("已经是第一集了", "Already at first episode")
                } else {
                    lang.pick("已经是最后一集了", "Already at last episode")
                }
                .to_string(),
            );
            return false;
        };
        if auto_play {
            self.auto_play_media_id.set(Some(target.media.id));
        }
        self.send_ws(&WsClientMsg::SetMedia {
            playlist_item_id: Some(target.id),
            media: None,
        });
        let prefix = if offset < 0 { "⏮" } else { "⏭" };
        self.show_hud(format!("{prefix} {}", target.media.title));
        true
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

    pub fn clear_idle_timer(&self) {
        self.idle_timer.update_value(|opt| {
            if let Some(h) = opt.take() {
                h.clear();
            }
        });
    }

    pub fn clear_lock_timer(&self) {
        self.lock_timer.update_value(|opt| {
            if let Some(h) = opt.take() {
                h.clear();
            }
        });
    }

    pub fn wake_controls(&self) {
        if self.controls_locked.get_untracked() {
            self.flash_lock_hint();
            return;
        }
        self.controls_idle.set(false);
        self.clear_idle_timer();
        let ctx = *self;
        if let Ok(h) = set_timeout_with_handle(
            move || {
                ctx.idle_timer.set_value(None);
                if ctx.playing.get_untracked()
                    && !ctx.is_scrubbing.get_untracked()
                    && ctx.current_media.get_untracked().is_some()
                {
                    ctx.controls_idle.set(true);
                }
            },
            std::time::Duration::from_secs(3),
        ) {
            self.idle_timer.set_value(Some(h));
        }
    }

    pub fn flash_lock_hint(&self) {
        self.lock_hint_visible.set(true);
        self.clear_lock_timer();
        let ctx = *self;
        if let Ok(h) = set_timeout_with_handle(
            move || {
                ctx.lock_timer.set_value(None);
                if ctx.controls_locked.get_untracked() {
                    ctx.lock_hint_visible.set(false);
                }
            },
            std::time::Duration::from_secs(3),
        ) {
            self.lock_timer.set_value(Some(h));
        }
    }

    pub fn set_controls_locked(&self, locked: bool, lang: Lang) {
        self.controls_locked.set(locked);
        if locked {
            self.clear_idle_timer();
            self.controls_idle.set(true);
            self.flash_lock_hint();
            self.show_hud(
                lang.pick("已锁定，点击解锁", "Screen locked")
                    .to_string(),
            );
        } else {
            self.clear_lock_timer();
            self.lock_hint_visible.set(false);
            self.wake_controls();
            self.show_hud(lang.pick("已解锁", "Unlocked").to_string());
        }
    }

    pub fn toggle_fullscreen(&self) {
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        if doc.fullscreen_element().is_some() {
            doc.exit_fullscreen();
            self.web_fullscreen.set(false);
            unlock_screen_orientation();
            return;
        }
        if self.web_fullscreen.get_untracked() {
            self.web_fullscreen.set(false);
            unlock_screen_orientation();
            return;
        }
        let Some(stage) = doc.get_element_by_id("r-stage") else {
            return;
        };
        // Check if element fullscreen is supported; iOS Safari lacks it on non-video elements,
        // so fall back to CSS web-fullscreen to keep danmaku, custom controls, and lock button.
        let fs_enabled = js_sys::Reflect::get(&doc, &"fullscreenEnabled".into())
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let has_req = js_sys::Reflect::get(&stage, &"requestFullscreen".into())
            .ok()
            .is_some_and(|v| v.is_function());
        if fs_enabled && has_req && stage.request_fullscreen().is_ok() {
            lock_landscape_orientation();
        } else {
            self.web_fullscreen.set(true);
            lock_landscape_orientation();
        }
        self.wake_controls();
    }
}

pub fn lock_landscape_orientation() {
    let Some(win) = web_sys::window() else { return };
    let Ok(screen) = js_sys::Reflect::get(&win, &"screen".into()) else { return };
    let Ok(orientation) = js_sys::Reflect::get(&screen, &"orientation".into()) else { return };
    if let Ok(lock_fn) = js_sys::Reflect::get(&orientation, &"lock".into())
        && let Some(f) = lock_fn.dyn_ref::<js_sys::Function>()
    {
        let _ = f.call1(&orientation, &"landscape".into());
    }
}

pub fn unlock_screen_orientation() {
    let Some(win) = web_sys::window() else { return };
    let Ok(screen) = js_sys::Reflect::get(&win, &"screen".into()) else { return };
    let Ok(orientation) = js_sys::Reflect::get(&screen, &"orientation".into()) else { return };
    if let Ok(unlock_fn) = js_sys::Reflect::get(&orientation, &"unlock".into())
        && let Some(f) = unlock_fn.dyn_ref::<js_sys::Function>()
    {
        let _ = f.call0(&orientation);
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
