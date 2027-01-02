mod add_media;
mod bili_feed;
pub use self::bili_feed::BiliFeedPanel;
mod player;
mod sidebar;
mod state;
mod ws;

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::models::{PlaybackState, Room, RoomMember};
use velvet_common::ws::WsClientMsg;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

use crate::api;
use crate::audio;
use crate::bridge::{bridge_destroy, bridge_init};
use crate::danmaku;
use crate::dom;
use crate::i18n::use_lang;
use crate::icons::icon;
use crate::modals::ShortcutsModal;
use crate::mse;
use crate::storage::{format_time, get_str, now_ms, set_str, SKIP_SPONSOR_KEY, THEATER_KEY, VOL_KEY};

use self::add_media::AddMediaModal;
use self::player::{ComposerBar, PlayerDock};
use self::sidebar::{append_playlist_item, Sidebar};
use self::state::{video_el, with_suppress, ChatEntry, RoomCtx};
use crate::app::RoomAddMediaHook;
use self::ws::{
    clear_reconnect_timer, close_transports, connect_ws, load_media, manual_toggle_play,
    reconcile_playback,
};

#[component]
pub fn RoomView(
    room_key: String,
    toast: Callback<(String, bool)>,
    on_leave: Callback<()>,
) -> impl IntoView {
    let lang = use_lang();
    let initial_vol = get_str(VOL_KEY)
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let initial_theater = get_str(THEATER_KEY).as_deref() == Some("1");

    let ctx = RoomCtx {
        room_id: RwSignal::new(room_key.clone()),
        room: RwSignal::new(None::<Room>),
        my_session_id: RwSignal::new(None::<Uuid>),
        members: RwSignal::new(Vec::<RoomMember>::new()),
        playlist: RwSignal::new(Vec::new()),
        chat: RwSignal::new(Vec::<ChatEntry>::new()),
        current_media: RwSignal::new(None),
        playback_state: RwSignal::new(PlaybackState::default()),
        ws_connected: RwSignal::new(false),
        ws_label: RwSignal::new(lang.get_untracked().pick("连接中…", "Connecting…").to_string()),
        rtt_ms: RwSignal::new(None),
        clock_offset_ms: RwSignal::new(0),
        has_clock_offset: RwSignal::new(false),
        rtt_samples: StoredValue::new_local(Vec::new()),
        last_revision: RwSignal::new(0),
        drift_secs: RwSignal::new(None),
        force_sync_next: RwSignal::new(false),
        initial_sync_pending: RwSignal::new(false),
        ws_handle: StoredValue::new_local(None),
        sse_handle: StoredValue::new_local(None),
        use_sse: RwSignal::new(false),
        ws_disposed: RwSignal::new(false),
        ws_reconnect_attempt: RwSignal::new(0),
        ws_ever_connected: RwSignal::new(false),
        ws_gen: RwSignal::new(0),
        ws_reconnect_timer: StoredValue::new_local(None),
        suppressing: RwSignal::new(false),
        suppress_count: RwSignal::new(0),
        media_ready: RwSignal::new(false),
        pending_seek: RwSignal::new(None),
        attach_gen: RwSignal::new(0),
        autoplay_blocked: RwSignal::new(false),
        playing: RwSignal::new(false),
        buffering: RwSignal::new(false),
        rate_menu_open: RwSignal::new(false),
        last_auto_seek_ms: StoredValue::new_local(0),
        current_time: RwSignal::new(0.0),
        duration: RwSignal::new(0.0),
        buffered_end: RwSignal::new(0.0),
        volume: RwSignal::new(initial_vol),
        muted: RwSignal::new(false),
        rate: RwSignal::new(1.0),
        theater: RwSignal::new(initial_theater),
        web_fullscreen: RwSignal::new(false),
        rotated_fullscreen: RwSignal::new(false),
        engine_hint: RwSignal::new("native".to_string()),
        res_label: RwSignal::new(String::new()),
        hud_text: RwSignal::new(None),
        is_scrubbing: RwSignal::new(false),
        controls_idle: RwSignal::new(false),
        controls_locked: RwSignal::new(false),
        lock_hint_visible: RwSignal::new(false),
        auto_play_media_id: RwSignal::new(None),
        idle_timer: StoredValue::new_local(None),
        lock_timer: StoredValue::new_local(None),
        hud_timer: StoredValue::new_local(None),
        qualities: RwSignal::new(Vec::new()),
        active_qn: RwSignal::new(None),
        cdns: RwSignal::new(Vec::new()),
        active_cdn: RwSignal::new(None),
        sponsor_segments: RwSignal::new(Vec::new()),
        skipped_uuids: StoredValue::new_local(Vec::new()),
        skip_sponsor: RwSignal::new(get_str(SKIP_SPONSOR_KEY).as_deref() != Some("0")),
        pending_resume: RwSignal::new(None),
        dm_enabled: RwSignal::new(true),
        dm_opacity: RwSignal::new(0.9),
        dm_color: RwSignal::new("#ffffff".to_string()),
        audio_open: RwSignal::new(false),
        audio_gain: RwSignal::new(100.0),
        audio_loudness: RwSignal::new(false),
        active_tab: RwSignal::new("chat"),
        show_add_media: RwSignal::new(false),
        show_shortcuts: RwSignal::new(false),
        toast,
    };

    // Expose a playlist-add callback so the topbar MediaBrowserModal («片源管理») can add
    // directly into this room while the user is inside it.
    let room_add_hook = use_context::<RoomAddMediaHook>();
    if let Some(hook) = room_add_hook {
        hook.0.set(Some(Callback::new(move |req: velvet_common::dto::AddPlaylistItemRequest| {
            let rid = ctx.room_id.get_untracked();
            spawn_local(async move {
                let is_first = ctx.current_media.get_untracked().is_none();
                if let Err(e) = append_playlist_item(ctx, &rid, &req, is_first).await {
                    ctx.toast.run((e, true));
                }
            });
        })));
    }

    // Bootstrap room details, bridge, and WS
    spawn_local(async move {
        match api::get_room(&room_key).await {
            Ok(detail) => {
                ctx.room_id.set(detail.room.id.to_string());
                ctx.room.set(Some(detail.room));
                ctx.playlist.set(detail.playlist);
                ctx.members.set(detail.members);
                ctx.playback_state.set(detail.state);
                connect_ws(ctx, lang);
            }
            Err(e) => {
                toast.run((e, true));
                on_leave.run(());
            }
        }
    });

    // Init MSE media bridge + Rust/WASM audio & danmaku engines after mount
    Effect::new(move |_| {
        set_timeout(
            move || {
                bridge_init("r-video");
                if let Some(v) = video_el() {
                    v.set_volume(ctx.volume.get_untracked());
                    audio::init(&v);
                    if let Some(canvas) = web_sys::window()
                        .and_then(|w| w.document())
                        .and_then(|d| d.get_element_by_id("r-dm-canvas"))
                        .and_then(|el| el.dyn_into::<web_sys::HtmlCanvasElement>().ok())
                    {
                        danmaku::init(&canvas, &v);
                    }
                }
                ctx.dm_enabled.set(danmaku::get_enabled());
                ctx.dm_opacity.set(danmaku::get_opacity());
                ctx.audio_gain.set(audio::get_gain());
                ctx.audio_loudness.set(audio::get_loudness());
            },
            std::time::Duration::from_millis(50),
        );
    });

    // Periodic heartbeat ping
    let ping_handle = set_interval_with_handle(
        move || {
            if ctx.ws_connected.get_untracked() {
                ctx.send_ws(&WsClientMsg::Ping { client_time_ms: now_ms() });
            }
        },
        std::time::Duration::from_secs(5),
    );

    // Periodic drift reconciliation so clients stay aligned after buffering/jitter
    let sync_handle = set_interval_with_handle(
        move || {
            if ctx.ws_connected.get_untracked()
                && ctx.media_ready.get_untracked()
                && !ctx.suppressing.get_untracked()
                && !ctx.is_scrubbing.get_untracked()
            {
                reconcile_playback(ctx);
            }
        },
        std::time::Duration::from_secs(2),
    );

    // Touch double-tap play/pause & single-tap dock toggle state
    let touch_down_pos = StoredValue::new_local(None::<(i32, i32)>);
    let last_touch_tap_ms = StoredValue::new_local(0_i64);
    let ignore_click_until_ms = StoredValue::new_local(0_i64);
    let single_tap_timer = StoredValue::new_local(None::<TimeoutHandle>);

    // Keyboard shortcuts
    let seek_to = move |pos: f64| {
        let Some(v) = video_el() else { return };
        let dur = v.duration();
        let clamped = if dur.is_finite() && dur > 0.0 {
            pos.clamp(0.0, dur)
        } else {
            pos.max(0.0)
        };
        with_suppress(ctx, || v.set_current_time(clamped));
        ctx.current_time.set(clamped);
        ctx.playback_state.update(|st| {
            st.position_secs = clamped;
            st.updated_at_ms = now_ms() + ctx.clock_offset_ms.get_untracked();
        });
        ctx.send_ws(&WsClientMsg::Seek { position_secs: clamped });
        ctx.show_hud(format_time(clamped));
        ctx.wake_controls();
    };
    let seek_by = move |delta: f64| {
        let Some(v) = video_el() else { return };
        let target = v.current_time() + delta;
        seek_to(target);
        let sign = if delta >= 0.0 { "+" } else { "" };
        ctx.show_hud(format!("{sign}{:.0}s · {}", delta, format_time(ctx.current_time.get_untracked())));
    };
    let adjust_vol = move |delta: f64| {
        let next = (ctx.volume.get_untracked() + delta).clamp(0.0, 1.0);
        ctx.volume.set(next);
        ctx.muted.set(next == 0.0);
        set_str(VOL_KEY, &format!("{next:.2}"));
        if let Some(v) = video_el() {
            v.set_volume(next);
            v.set_muted(next == 0.0);
        }
        ctx.show_hud(format!("{} {:.0}%", lang.get_untracked().pick("音量", "Volume"), next * 100.0));
    };
    let key_cb = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |ev: web_sys::KeyboardEvent| {
        if let Some(target) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
            let tag = target.tag_name().to_ascii_lowercase();
            if tag == "input" || tag == "textarea" || tag == "select" {
                return;
            }
        }
        if ev.ctrl_key() || ev.meta_key() || ev.alt_key() {
            return;
        }
        let key = ev.key();
        match key.as_str() {
            "Escape" => {
                if ctx.show_add_media.get_untracked() {
                    ctx.show_add_media.set(false);
                } else if ctx.show_shortcuts.get_untracked() {
                    ctx.show_shortcuts.set(false);
                } else if ctx.web_fullscreen.get_untracked() {
                    ctx.web_fullscreen.set(false);
                    ctx.rotated_fullscreen.set(false);
                    dom::unlock_screen_orientation();
                }
            }
            " " | "k" | "K" => {
                ev.prevent_default();
                if ctx.controls_locked.get_untracked() {
                    ctx.flash_lock_hint();
                    return;
                }
                manual_toggle_play(ctx, lang.get_untracked(), true);
                ctx.wake_controls();
            }
            "ArrowLeft" => {
                ev.prevent_default();
                if ctx.controls_locked.get_untracked() {
                    ctx.flash_lock_hint();
                    return;
                }
                seek_by(-5.0);
            }
            "ArrowRight" => {
                ev.prevent_default();
                if ctx.controls_locked.get_untracked() {
                    ctx.flash_lock_hint();
                    return;
                }
                seek_by(5.0);
            }
            "j" | "J" => {
                if ctx.controls_locked.get_untracked() {
                    ctx.flash_lock_hint();
                    return;
                }
                seek_by(-10.0);
            }
            "l" | "L" => {
                if ctx.controls_locked.get_untracked() {
                    ctx.flash_lock_hint();
                    return;
                }
                seek_by(10.0);
            }
            "ArrowUp" => {
                ev.prevent_default();
                adjust_vol(0.05);
            }
            "ArrowDown" => {
                ev.prevent_default();
                adjust_vol(-0.05);
            }
            "m" | "M" => {
                let next = !ctx.muted.get_untracked();
                ctx.muted.set(next);
                if let Some(v) = video_el() {
                    v.set_muted(next);
                }
                ctx.show_hud(
                    if next {
                        lang.get_untracked().pick("🔇 静音", "🔇 Muted")
                    } else {
                        lang.get_untracked().pick("🔊 取消静音", "🔊 Unmuted")
                    }
                    .to_string(),
                );
            }
            "f" | "F" => {
                ctx.toggle_fullscreen();
            }
            "t" | "T" => {
                if ctx.controls_locked.get_untracked() {
                    ctx.flash_lock_hint();
                    return;
                }
                ctx.theater.update(|v| *v = !*v);
            }
            "d" | "D" => {
                let next = !ctx.dm_enabled.get_untracked();
                ctx.dm_enabled.set(next);
                danmaku::set_enabled(next);
                ctx.show_hud(
                    if next {
                        lang.get_untracked().pick("弹幕已开启", "Danmaku On")
                    } else {
                        lang.get_untracked().pick("弹幕已关闭", "Danmaku Off")
                    }
                    .to_string(),
                );
            }
            "c" | "C" => {
                ev.prevent_default();
                dom::focus_by_id("dm-input");
            }
            "p" | "P" => {
                if let Some(v) = video_el() {
                    dom::toggle_picture_in_picture(&v);
                }
            }
            "[" | "]" => {
                let delta = if key == "]" { 0.25 } else { -0.25 };
                let next = ((ctx.rate.get_untracked() + delta) * 4.0).round() / 4.0;
                let next = next.clamp(0.25, 4.0);
                ctx.rate.set(next);
                if let Some(v) = video_el() {
                    v.set_playback_rate(next);
                }
                ctx.send_ws(&WsClientMsg::SetRate { playback_rate: next });
                ctx.show_hud(format!("{next:.2}×"));
            }
            s if s.len() == 1 && s.as_bytes()[0].is_ascii_digit() => {
                if ctx.controls_locked.get_untracked() {
                    ctx.flash_lock_hint();
                    return;
                }
                if let Some(v) = video_el() {
                    let dur = v.duration();
                    if dur.is_finite() && dur > 0.0 {
                        let digit = (s.as_bytes()[0] - b'0') as f64;
                        seek_to(dur * (digit / 10.0));
                    }
                }
            }
            "?" => ctx.show_shortcuts.update(|v| *v = !*v),
            _ => {}
        }
    });
    if let Some(w) = web_sys::window() {
        let _ = w.add_event_listener_with_callback("keydown", key_cb.as_ref().unchecked_ref());
    }
    let key_cb_store = StoredValue::new_local(Some(key_cb));

    let fs_cb = Closure::<dyn FnMut()>::new(move || {
        if let Some(doc) = web_sys::window().and_then(|w| w.document())
            && doc.fullscreen_element().is_none()
            && !ctx.web_fullscreen.get_untracked()
        {
            dom::unlock_screen_orientation();
        }
    });
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        let _ = doc.add_event_listener_with_callback("fullscreenchange", fs_cb.as_ref().unchecked_ref());
    }
    let fs_cb_store = StoredValue::new_local(Some(fs_cb));

    on_cleanup(move || {
        if let Ok(h) = ping_handle {
            h.clear();
        }
        if let Ok(h) = sync_handle {
            h.clear();
        }
        single_tap_timer.update_value(|opt| {
            if let Some(h) = opt.take() {
                h.clear();
            }
        });
        ctx.clear_idle_timer();
        ctx.clear_lock_timer();
        ctx.clear_hud_timer();
        key_cb_store.update_value(|opt| {
            if let Some(cb) = opt.take()
                && let Some(w) = web_sys::window()
            {
                let _ = w.remove_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
            }
        });
        fs_cb_store.update_value(|opt| {
            if let Some(cb) = opt.take()
                && let Some(doc) = web_sys::window().and_then(|w| w.document())
            {
                let _ = doc.remove_event_listener_with_callback("fullscreenchange", cb.as_ref().unchecked_ref());
            }
        });
        dom::unlock_screen_orientation();
        ctx.ws_disposed.set(true);
        clear_reconnect_timer(ctx);
        close_transports(ctx);
        danmaku::destroy();
        audio::destroy();
        mse::detach();
        bridge_destroy();
        if let Some(hook) = room_add_hook {
            hook.0.set(None);
        }
    });

    let copy_share = move |_| {
        if let Some(w) = web_sys::window()
            && let Ok(href) = w.location().href()
        {
            let _ = w.navigator().clipboard().write_text(&href);
            toast.run((lang.get().pick("已复制房间链接", "Room link copied").to_string(), false));
        }
    };

    // Native <video> play/pause events reflect browser/engine state (loading, buffering,
    // autoplay blocking, backgrounding), so only update local UI here — never broadcast them.
    let on_play = move |_| {
        ctx.playing.set(true);
        ctx.autoplay_blocked.set(false);
        ctx.wake_controls();
    };
    let on_pause = move |_| {
        ctx.playing.set(false);
        ctx.buffering.set(false);
        if !ctx.controls_locked.get_untracked() {
            ctx.clear_idle_timer();
            ctx.controls_idle.set(false);
        }
    };
    let sync_duration = move || {
        if let Some(v) = video_el() {
            let d = v.duration();
            if d.is_finite() && d > 0.0 {
                ctx.duration.set(d);
            }
        }
    };
    let maybe_auto_play_next = move || {
        if let Some(target_id) = ctx.auto_play_media_id.get_untracked()
            && ctx.current_media.get_untracked().is_some_and(|m| m.id == target_id)
        {
            ctx.auto_play_media_id.set(None);
            if ctx.can_control() {
                ctx.send_ws(&WsClientMsg::Play { position_secs: Some(0.0) });
            }
            if let Some(v) = video_el() {
                let _ = v.play();
            }
        }
    };
    let on_loadedmetadata = move |_| {
        ctx.media_ready.set(true);
        sync_duration();
        reconcile_playback(ctx);
        maybe_auto_play_next();
    };
    let on_durationchange = move |_| {
        sync_duration();
    };
    let on_canplay = move |_| {
        ctx.media_ready.set(true);
        ctx.buffering.set(false);
        sync_duration();
        if ctx.pending_seek.get_untracked().is_some() {
            reconcile_playback(ctx);
        }
        maybe_auto_play_next();
    };
    let on_ended = move |_| {
        ctx.playing.set(false);
        ctx.buffering.set(false);
        let auto_next = ctx
            .room
            .get_untracked()
            .is_none_or(|r| r.settings.auto_next);
        if !auto_next || !ctx.can_control() {
            return;
        }
        ctx.switch_episode(1, lang.get_untracked(), true);
    };
    let on_video_pointerdown = move |ev: leptos::ev::PointerEvent| {
        let ptype = ev.pointer_type();
        if ptype == "touch" || ptype == "pen" {
            touch_down_pos.set_value(Some((ev.client_x(), ev.client_y())));
        } else {
            touch_down_pos.set_value(None);
        }
    };
    let on_video_pointerup = move |ev: leptos::ev::PointerEvent| {
        let ptype = ev.pointer_type();
        if ptype != "touch" && ptype != "pen" {
            return;
        }
        let down = touch_down_pos.get_value();
        touch_down_pos.set_value(None);
        let moved = down.is_some_and(|(x, y)| (ev.client_x() - x).abs() > 12 || (ev.client_y() - y).abs() > 12);
        if moved {
            return;
        }
        let now = now_ms();
        ignore_click_until_ms.set_value(now + 450);

        if ctx.current_media.get_untracked().is_none() {
            return;
        }
        if ctx.rate_menu_open.get_untracked() {
            ctx.rate_menu_open.set(false);
            ctx.wake_controls();
            return;
        }
        if ctx.controls_locked.get_untracked() {
            ctx.flash_lock_hint();
            return;
        }
        if ctx.autoplay_blocked.get_untracked() {
            ctx.autoplay_blocked.set(false);
            reconcile_playback(ctx);
            ctx.wake_controls();
            return;
        }

        let prev = last_touch_tap_ms.get_value();
        if prev > 0 && now - prev <= 300 {
            single_tap_timer.update_value(|opt| {
                if let Some(h) = opt.take() {
                    h.clear();
                }
            });
            last_touch_tap_ms.set_value(0);
            manual_toggle_play(ctx, lang.get_untracked(), true);
            ctx.wake_controls();
        } else {
            last_touch_tap_ms.set_value(now);
            single_tap_timer.update_value(|opt| {
                if let Some(h) = opt.take() {
                    h.clear();
                }
            });
            if let Ok(h) = set_timeout_with_handle(
                move || {
                    single_tap_timer.set_value(None);
                    if ctx.controls_locked.get_untracked() {
                        ctx.flash_lock_hint();
                    } else if ctx.controls_idle.get_untracked() {
                        ctx.wake_controls();
                    } else {
                        ctx.clear_idle_timer();
                        ctx.controls_idle.set(true);
                    }
                },
                std::time::Duration::from_millis(300),
            ) {
                single_tap_timer.set_value(Some(h));
            }
        }
    };
    let on_video_click = move |_| {
        if now_ms() < ignore_click_until_ms.get_value() {
            return;
        }
        if ctx.current_media.get_untracked().is_none() {
            return;
        }
        if ctx.rate_menu_open.get_untracked() {
            ctx.rate_menu_open.set(false);
            ctx.wake_controls();
            return;
        }
        if ctx.controls_locked.get_untracked() {
            ctx.flash_lock_hint();
            return;
        }
        if ctx.autoplay_blocked.get_untracked() {
            ctx.autoplay_blocked.set(false);
            reconcile_playback(ctx);
            ctx.wake_controls();
            return;
        }
        manual_toggle_play(ctx, lang.get_untracked(), true);
        ctx.wake_controls();
    };
    let on_error = move |_| {
        ctx.buffering.set(false);
        if let Some(v) = video_el() {
            let detail = v
                .error()
                .map(|e| {
                    let msg = e.message();
                    if msg.is_empty() {
                        format!("播放器加载失败 (code {})", e.code())
                    } else {
                        format!("播放器加载失败 (code {}): {msg}", e.code())
                    }
                })
                .unwrap_or_else(|| "播放器加载失败，请尝试切换清晰度或 CDN 线路".to_string());
            ctx.toast.run((detail, true));
        }
    };
    let on_timeupdate = move |_| {
        if let Some(v) = video_el() {
            if !ctx.is_scrubbing.get_untracked() {
                ctx.current_time.set(v.current_time());
            }
            let d = v.duration();
            if d.is_finite() && d > 0.0 && (ctx.duration.get_untracked() - d).abs() > 0.1 {
                ctx.duration.set(d);
            }
            let buf = v.buffered();
            if buf.length() > 0
                && let Ok(end) = buf.end(buf.length() - 1)
                && (ctx.buffered_end.get_untracked() - end).abs() > 0.25
            {
                ctx.buffered_end.set(end);
            }
            if v.video_width() > 0 && v.video_height() > 0 {
                let next_res = format!("{}×{}", v.video_width(), v.video_height());
                if ctx.res_label.with_untracked(|cur| cur != &next_res) {
                    ctx.res_label.set(next_res);
                }
            }
            // BSB SponsorBlock auto-skip
            if ctx.skip_sponsor.get_untracked() {
                let now_t = v.current_time();
                let segs = ctx.sponsor_segments.get_untracked();
                if let Some(seg) = segs.into_iter().find(|s| now_t >= s.start_secs && now_t < s.end_secs - 0.5) {
                    let already = ctx.skipped_uuids.with_value(|list| list.contains(&seg.uuid));
                    if !already {
                        ctx.skipped_uuids.update_value(|list| list.push(seg.uuid.clone()));
                        v.set_current_time(seg.end_secs);
                        ctx.current_time.set(seg.end_secs);
                        let label = match seg.category.as_str() {
                            "sponsor" => "赞助广告",
                            "selfpromo" => "恰饭/推广",
                            "interaction" => "三连提醒",
                            "intro" => "片头",
                            "outro" => "片尾",
                            _ => "跳过片段",
                        };
                        ctx.show_hud(format!("⏭ 已跳过{label}"));
                    }
                }
            }
        }
    };

    view! {
        <div class="room-head">
            <div class="row room-title-row">
                <button class="btn ghost sm" type="button" on:click=move |_| on_leave.run(())>
                    {icon("back", true)}
                    <span>{move || lang.get().pick("返回大厅", "Lobby")}</span>
                </button>
                <h3>{move || ctx.room.with(|r| r.as_ref().map(|r| r.name.clone())).unwrap_or_else(|| lang.get().pick("观影房间", "Room").to_string())}</h3>
                <button class="btn ghost sm" type="button" on:click=copy_share>
                    {icon("link", true)}
                    <span>{move || lang.get().pick("邀请", "Share")}</span>
                </button>
                <Show when=move || ctx.current_media.with(Option::is_some)>
                    <button id="r-stop-media-btn" class="btn ghost sm" type="button"
                            title=move || lang.get().pick("取消当前播放并置空房间", "Stop current playback and clear room")
                            on:click=move |_| {
                                ctx.send_ws(&WsClientMsg::SetMedia {
                                    playlist_item_id: None,
                                    media: None,
                                });
                            }>
                        {icon("stop", true)}
                        <span>{move || lang.get().pick("停止", "Stop")}</span>
                    </button>
                </Show>
            </div>
            <div class="statusbar">
                <span class="ws-pill"
                      class:online=move || ctx.ws_connected.get()
                      class:offline=move || !ctx.ws_connected.get()>
                    <span class="dot"
                          class:on=move || ctx.ws_connected.get()
                          class:off=move || !ctx.ws_connected.get()></span>
                    <span>{move || ctx.ws_label.get()}</span>
                </span>
                <button id="r-rtt-sync-btn"
                        class="badge rtt-sync-btn"
                        type="button"
                        title=move || lang.get().pick("点击手动同步进度条", "Click to sync playback position")
                        aria-label=move || lang.get().pick("手动同步进度", "Manual sync")
                        on:click=move |_| ws::manual_sync(ctx, lang.get())>
                    {move || match ctx.rtt_ms.get() {
                        Some(ms) => format!("RTT {ms}ms ↻"),
                        None => "RTT -- ↻".to_string(),
                    }}
                </button>
                <Show when=move || !ctx.qualities.get().is_empty()>
                    <select class="quality-select"
                            aria-label=move || lang.get().pick("清晰度", "Quality")
                            prop:value=move || ctx.active_qn.get().map(|q| q.to_string()).unwrap_or_default()
                            on:change=move |ev| {
                                if let Ok(qn) = event_target_value(&ev).parse::<u32>() {
                                    ctx.save_qn(qn);
                                    let pos = video_el().map(|v| v.current_time());
                                    load_media(ctx, ctx.current_media.get_untracked(), pos);
                                }
                            }>
                        <For each=move || ctx.qualities.get() key=|q| q.id children=|q| view! {
                            <option value=q.id.to_string()>{q.label}</option>
                        } />
                    </select>
                </Show>
                <Show when=move || ctx.cdns.with(|c| c.len() > 1)>
                    <select class="quality-select"
                            aria-label=move || lang.get().pick("线路", "Route")
                            prop:value=move || ctx.active_cdn.get().unwrap_or_default()
                            on:change=move |ev| {
                                let next = event_target_value(&ev);
                                if next == "proxy" || next == "edge" {
                                    ctx.save_alist_route(&next);
                                } else {
                                    ctx.active_cdn.set(Some(next));
                                }
                                let pos = video_el().map(|v| v.current_time());
                                load_media(ctx, ctx.current_media.get_untracked(), pos);
                            }>
                        <For each=move || ctx.cdns.get() key=|c| c.id.clone() children=|c| view! {
                            <option value=c.id.clone()>{c.label}</option>
                        } />
                    </select>
                </Show>
                <span class="badge">{move || match ctx.drift_secs.get() {
                    Some(d) => format!("Drift {d:+.2}s"),
                    None => "Drift --".to_string(),
                }}</span>
                <Show when=move || !ctx.res_label.get().is_empty()>
                    <span class="badge">{move || ctx.res_label.get()}</span>
                </Show>
                <span class="badge eng">{move || ctx.engine_hint.get()}</span>
                <button id="r-shortcuts-btn" class="btn ghost sm icon-pill" type="button" on:click=move |_| ctx.show_shortcuts.set(true)>
                    {icon("keyboard", true)}<span>"?"</span>
                </button>
            </div>
        </div>

        <div class="watch" class:theater=move || ctx.theater.get()>
            <div class="watch-main">
                <div class="stage" id="r-stage" tabindex="0"
                     class:idle=move || ctx.controls_idle.get() || ctx.controls_locked.get()
                     class:locked=move || ctx.controls_locked.get()
                     class:web-fs=move || ctx.web_fullscreen.get()
                     class:rotated=move || ctx.web_fullscreen.get() && ctx.rotated_fullscreen.get()
                     on:pointermove=move |ev| {
                         if ev.pointer_type() == "mouse" {
                             ctx.wake_controls();
                         }
                     }>
                    <video id="r-video" playsinline webkit-playsinline="" preload="auto" crossorigin="anonymous" style="cursor:pointer"
                           on:pointerdown=on_video_pointerdown
                           on:pointerup=on_video_pointerup
                           on:click=on_video_click
                           on:play=on_play on:pause=on_pause on:timeupdate=on_timeupdate
                           on:waiting=move |_| {
                               if ctx.playing.get_untracked() {
                                   ctx.buffering.set(true);
                               }
                           }
                           on:playing=move |_| ctx.buffering.set(false)
                           on:seeked=move |_| ctx.buffering.set(false)
                           on:loadedmetadata=on_loadedmetadata on:durationchange=on_durationchange
                           on:canplay=on_canplay on:ended=on_ended
                           on:error=on_error></video>
                    <canvas id="r-dm-canvas"></canvas>
                    <Show when=move || ctx.web_fullscreen.get()>
                        <div class="web-fs-bar"
                             on:pointerdown=move |ev| ev.stop_propagation()
                             on:pointerup=move |ev| ev.stop_propagation()>
                            <button type="button" id="r-exit-webfs-btn"
                                    class="web-fs-exit-btn"
                                    title=move || lang.get().pick("退出全屏", "Exit Fullscreen")
                                    aria-label=move || lang.get().pick("退出全屏", "Exit Fullscreen")
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        ctx.toggle_fullscreen();
                                    }>
                                {icon("exitfs", true)}
                                <span>{move || lang.get().pick("退出全屏", "Exit")}</span>
                            </button>
                            <button type="button" id="r-rotate-webfs-btn"
                                    class="web-fs-exit-btn"
                                    title=move || if ctx.rotated_fullscreen.get() {
                                        lang.get().pick("恢复竖屏", "Portrait")
                                    } else {
                                        lang.get().pick("横屏旋转", "Rotate Landscape")
                                    }
                                    aria-label=move || if ctx.rotated_fullscreen.get() {
                                        lang.get().pick("恢复竖屏", "Portrait")
                                    } else {
                                        lang.get().pick("横屏旋转", "Rotate Landscape")
                                    }
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        ctx.toggle_rotated_fullscreen();
                                    }>
                                {icon("theater", true)}
                                <span>{move || if ctx.rotated_fullscreen.get() {
                                    lang.get().pick("竖屏", "Portrait")
                                } else {
                                    lang.get().pick("横屏", "Landscape")
                                }}</span>
                            </button>
                            <Show when=move || dom::supports_webkit_video_fullscreen("r-video")>
                                <button type="button" id="r-native-webfs-btn"
                                        class="web-fs-exit-btn"
                                        title=move || lang.get().pick("系统原生全屏（无弹幕）", "Native Video Fullscreen (no danmaku)")
                                        aria-label=move || lang.get().pick("系统原生全屏", "Native Fullscreen")
                                        on:click=move |ev| {
                                            ev.stop_propagation();
                                            let _ = dom::try_webkit_video_fullscreen("r-video");
                                        }>
                                    {icon("fullscreen", true)}
                                    <span>{move || lang.get().pick("原生", "Native")}</span>
                                </button>
                            </Show>
                        </div>
                    </Show>
                    <Show when=move || ctx.controls_locked.get()>
                        <button type="button" id="r-unlock-btn"
                                class="stage-lock-btn"
                                class:visible=move || ctx.lock_hint_visible.get()
                                title=move || lang.get().pick("解锁屏幕", "Unlock controls")
                                on:pointerdown=move |ev| ev.stop_propagation()
                                on:pointerup=move |ev| ev.stop_propagation()
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    ctx.set_controls_locked(false, lang.get_untracked());
                                }>
                            {icon("unlock", true)}
                            <span>{move || lang.get().pick("已锁定", "Locked")}</span>
                        </button>
                    </Show>
                    <Show when=move || ctx.current_media.with(Option::is_some) && (!ctx.media_ready.get() || ctx.buffering.get())>
                        <div class="stage-loading">
                            <span class="stage-spinner"></span>
                            <span>{move || if !ctx.media_ready.get() {
                                lang.get().pick("正在加载影片…", "Loading media…")
                            } else {
                                lang.get().pick("正在缓冲…", "Buffering…")
                            }}</span>
                        </div>
                    </Show>
                    <Show when=move || ctx.hud_text.get().is_some()>
                        <div class="stage-hud">{move || ctx.hud_text.get().unwrap_or_default()}</div>
                    </Show>
                    <div class="stage-pills">
                        <Show when=move || ctx.autoplay_blocked.get() && ctx.current_media.with(Option::is_some)>
                            <div class="resume-pill">
                                <button type="button" class="resume-jump" on:click=move |_| {
                                    ctx.autoplay_blocked.set(false);
                                    reconcile_playback(ctx);
                                }>
                                    {move || lang.get().pick("浏览器拦截了自动播放，点击同步播放", "Autoplay blocked — click to sync")}
                                </button>
                                <button type="button" class="resume-jump" style="opacity:0.85;border-left:1px solid var(--line);padding-left:8px"
                                        on:click=move |_| {
                                            ctx.muted.set(true);
                                            if let Some(v) = video_el() {
                                                v.set_muted(true);
                                            }
                                            ctx.autoplay_blocked.set(false);
                                            reconcile_playback(ctx);
                                        }>
                                    {move || lang.get().pick("静音播放", "Play Muted")}
                                </button>
                            </div>
                        </Show>
                        {
                            let active_resume = move || {
                                let (src, pos) = ctx.pending_resume.get()?;
                                let matches = ctx.current_media.with(|cur| cur.as_ref().is_some_and(|c| c.source == src));
                                (matches && pos > 10.0).then_some(pos)
                            };
                            view! {
                                <Show when=move || active_resume().is_some()>
                                    <div class="resume-pill">
                                        <button type="button" class="resume-jump" on:click=move |_| {
                                            if let Some(pos) = active_resume() {
                                                if let Some(v) = video_el() {
                                                    v.set_current_time(pos);
                                                }
                                                ctx.current_time.set(pos);
                                                ctx.send_ws(&WsClientMsg::Seek { position_secs: pos });
                                                ctx.pending_resume.set(None);
                                                ctx.show_hud(format!(
                                                    "{} {}",
                                                    lang.get_untracked().pick("已跳转至", "Resumed at"),
                                                    format_time(pos)
                                                ));
                                            }
                                        }>
                                            {move || {
                                                let t = active_resume().map(format_time).unwrap_or_default();
                                                format!("{} {t}", lang.get().pick("继续观看", "Resume at"))
                                            }}
                                        </button>
                                        <button type="button" class="resume-dismiss"
                                                title=move || lang.get().pick("关闭", "Dismiss")
                                                on:click=move |_| ctx.pending_resume.set(None)>
                                            {icon("close", true)}
                                        </button>
                                    </div>
                                </Show>
                            }
                        }
                    </div>
                    <Show when=move || ctx.current_media.with(Option::is_none)>
                        <div class="empty">
                            {icon("film", false)}
                            <div>{move || lang.get().pick("当前没有正在播放的影片", "No media playing")}</div>
                            <button class="btn primary sm" type="button" on:click=move |_| ctx.show_add_media.set(true)>
                                {icon("plus", true)}
                                <span>{move || lang.get().pick("添加影片", "Add Media")}</span>
                            </button>
                        </div>
                    </Show>
                    <PlayerDock ctx=ctx />
                </div>
                <ComposerBar ctx=ctx />
            </div>
            <Sidebar ctx=ctx />
        </div>

        <Show when=move || ctx.show_add_media.get()>
            <AddMediaModal ctx=ctx />
        </Show>
        <Show when=move || ctx.show_shortcuts.get()>
            <ShortcutsModal on_close=Callback::new(move |_| ctx.show_shortcuts.set(false)) />
        </Show>
    }
}
