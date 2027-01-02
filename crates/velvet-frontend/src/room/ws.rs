use leptos::prelude::*;
use leptos::task::spawn_local;
use velvet_common::models::{PlaybackState, RoomMember};
use velvet_common::ws::{WsClientMsg, WsServerMsg};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::{EventSource, MessageEvent, WebSocket};

use crate::api;
use crate::bridge::{bridge_attach, bridge_detach};
use crate::danmaku;
use crate::i18n::Lang;
use crate::mse;
use crate::storage::{get_token, now_ms, sse_url_for_room, ws_url_for_room};

use super::state::{engine_hint_str, now_hhmm, video_el, with_suppress, ChatEntry, RoomCtx};

fn attempt_play(ctx: RoomCtx, v: &web_sys::HtmlVideoElement) {
    match v.play() {
        Ok(promise) => {
            spawn_local(async move {
                match wasm_bindgen_futures::JsFuture::from(promise).await {
                    Ok(_) => {
                        ctx.autoplay_blocked.set(false);
                        ctx.playing.set(true);
                    }
                    Err(err) => {
                        let name = err
                            .as_string()
                            .or_else(|| {
                                js_sys::Reflect::get(&err, &"name".into())
                                    .ok()
                                    .and_then(|v| v.as_string())
                            })
                            .unwrap_or_default();
                        // Only treat NotAllowedError as autoplay block; ignore AbortError from pause/seek races.
                        if name == "NotAllowedError" || name.contains("NotAllowedError") {
                            ctx.autoplay_blocked.set(true);
                        }
                        ctx.playing.set(false);
                    }
                }
            });
        }
        Err(_) => {
            ctx.autoplay_blocked.set(true);
            ctx.playing.set(false);
        }
    }
}

/// Sends a user-initiated play/pause command without ever broadcasting an unready `0.0` position.
pub(super) fn manual_toggle_play(ctx: RoomCtx, lang: Lang, show_hud: bool) {
    let Some(v) = video_el() else {
        return;
    };
    let pos = (ctx.media_ready.get_untracked()
        && v.ready_state() >= 1
        && ctx.pending_seek.get_untracked().is_none())
    .then(|| v.current_time());
    if v.paused() {
        ctx.send_ws(&WsClientMsg::Play { position_secs: pos });
        attempt_play(ctx, &v);
        if show_hud {
            ctx.show_hud(lang.pick("▶ 播放", "▶ Play").to_string());
        }
    } else {
        ctx.send_ws(&WsClientMsg::Pause { position_secs: pos });
        let _ = v.pause();
        ctx.playing.set(false);
        if show_hud {
            ctx.show_hud(lang.pick("⏸ 暂停", "⏸ Pause").to_string());
        }
    }
}

/// Requests a fresh RTT ping and server state snapshot, forcing an immediate seek alignment
/// regardless of the normal drift threshold.
pub(super) fn manual_sync(ctx: RoomCtx, lang: Lang) {
    ctx.force_sync_next.set(true);
    ctx.send_ws(&WsClientMsg::Ping { client_time_ms: now_ms() });
    ctx.send_ws(&WsClientMsg::RequestState);
    ctx.show_hud(lang.pick("⟳ 正在同步进度…", "⟳ Syncing…").to_string());
}

pub fn reconcile_playback(ctx: RoomCtx) {
    let Some(v) = video_el() else {
        return;
    };
    let st = ctx.playback_state.get_untracked();
    if st.media.is_none() || v.ready_state() < 1 {
        return;
    }

    let server_now = now_ms() + ctx.clock_offset_ms.get_untracked();
    let expected = ctx
        .pending_seek
        .get_untracked()
        .unwrap_or_else(|| st.projected_position(server_now));
    let drift = v.current_time() - expected;
    ctx.drift_secs.set(Some(drift));

    let threshold = ctx
        .room
        .get_untracked()
        .map(|r| r.settings.sync_drift_threshold_secs)
        .unwrap_or(1.5);
    let hard_threshold = threshold.max(3.0);
    let is_buffering = v.ready_state() < 3 || ctx.buffering.get_untracked();
    let now = now_ms();
    let since_last_seek = now - ctx.last_auto_seek_ms.get_value();

    let had_pending_seek = ctx.pending_seek.get_untracked().is_some();
    let force_sync = ctx.force_sync_next.get_untracked();
    let initial_sync = ctx.initial_sync_pending.get_untracked();
    let is_solo = ctx.members.with_untracked(|m| m.len() <= 1);
    let currently_nudging = (v.playback_rate() - st.playback_rate).abs() > 0.01;
    let nudge_threshold = if currently_nudging { 0.25 } else { 0.65 };

    with_suppress(ctx, || {
        if !force_sync
            && !initial_sync
            && !is_solo
            && st.playing
            && drift.abs() > nudge_threshold
            && drift.abs() <= hard_threshold
            && !had_pending_seek
            && !is_buffering
        {
            // Smooth rate nudging (±3% small drift, ±6% medium drift) to avoid hard seek stutter
            let step = if drift.abs() <= 1.5 { 0.03 } else { 0.06 };
            let nudge = if drift > 0.0 { 1.0 - step } else { 1.0 + step };
            let target_rate = (st.playback_rate * nudge).clamp(0.25, 4.0);
            if (v.playback_rate() - target_rate).abs() > 0.005 {
                v.set_playback_rate(target_rate);
            }
        } else if currently_nudging {
            v.set_playback_rate(st.playback_rate);
            ctx.rate.set(st.playback_rate);
        }
        let should_hard_seek = force_sync
            || had_pending_seek
            || (initial_sync && drift.abs() > 0.35)
            || (!is_solo
                && drift.abs() > hard_threshold
                && since_last_seek >= 4000
                && (!is_buffering || drift.abs() > 8.0));
        if should_hard_seek && expected.is_finite() && expected >= 0.0 {
            v.set_current_time(expected);
            ctx.current_time.set(expected);
            ctx.pending_seek.set(None);
            ctx.last_auto_seek_ms.set_value(now);
            if force_sync {
                ctx.force_sync_next.set(false);
                ctx.drift_secs.set(Some(0.0));
                ctx.show_hud(format!("⟳ {:.2}s → 0.00s", drift));
            }
        } else if force_sync {
            ctx.force_sync_next.set(false);
        }
        if initial_sync && ctx.has_clock_offset.get_untracked() {
            ctx.initial_sync_pending.set(false);
        }
        if st.playing && v.paused() {
            if !ctx.autoplay_blocked.get_untracked() {
                attempt_play(ctx, &v);
            }
        } else if !st.playing && !v.paused() {
            let _ = v.pause();
            ctx.playing.set(false);
            ctx.autoplay_blocked.set(false);
        } else if !st.playing {
            ctx.autoplay_blocked.set(false);
        }
    });
}

pub fn apply_state_to_video(ctx: RoomCtx, st: &PlaybackState) {
    let last_rev = ctx.last_revision.get_untracked();
    if st.revision < last_rev {
        return;
    }
    ctx.last_revision.set(st.revision);
    ctx.playback_state.set(st.clone());

    let Some(v) = video_el() else {
        return;
    };
    let server_now = now_ms() + ctx.clock_offset_ms.get_untracked();
    let expected = st.projected_position(server_now);
    if v.ready_state() < 1 {
        if expected.is_finite() && expected > 0.0 {
            ctx.pending_seek.set(Some(expected));
        }
        return;
    }
    reconcile_playback(ctx);
}

pub fn load_media(ctx: RoomCtx, media: Option<velvet_common::models::MediaItem>, keep_pos: Option<f64>) {
    let my_gen = ctx.attach_gen.get_untracked().wrapping_add(1);
    ctx.attach_gen.set(my_gen);
    ctx.media_ready.set(false);
    ctx.buffering.set(false);
    ctx.last_auto_seek_ms.set_value(0);
    ctx.autoplay_blocked.set(false);
    ctx.pending_seek.set(keep_pos.filter(|p| p.is_finite() && *p > 0.0));

    let Some(m) = media else {
        ctx.current_media.set(None);
        ctx.qualities.set(Vec::new());
        ctx.active_qn.set(None);
        ctx.cdns.set(Vec::new());
        ctx.active_cdn.set(None);
        ctx.sponsor_segments.set(Vec::new());
        ctx.skipped_uuids.update_value(|v| v.clear());
        ctx.res_label.set(String::new());
        ctx.current_time.set(0.0);
        ctx.duration.set(0.0);
        ctx.buffered_end.set(0.0);
        ctx.drift_secs.set(None);
        ctx.engine_hint.set("native".to_string());
        ctx.pending_seek.set(None);
        danmaku::load(Vec::new());
        mse::detach();
        bridge_detach();
        return;
    };
    ctx.current_media.set(Some(m.clone()));
    ctx.sponsor_segments.set(Vec::new());
    ctx.skipped_uuids.update_value(|v| v.clear());

    let effective_pid = m.provider_id;

    let qn = ctx.preferred_qn();
    let room_id = ctx.room_id.get_untracked();

    spawn_local(async move {
        let cdn = if m.provider_kind == velvet_common::models::ProviderKind::Alist {
            ctx.active_cdn
                .get_untracked()
                .filter(|c| c == "proxy" || c == "edge")
                .or_else(|| ctx.preferred_alist_route())
        } else {
            ctx.active_cdn
                .get_untracked()
                .filter(|c| c != "proxy" && c != "edge")
        };
        let req = velvet_common::dto::ResolveMediaRequest {
            provider_id: effective_pid,
            provider_kind: Some(m.provider_kind),
            target: m.source.clone(),
            quality: qn,
            cdn,
        };
        match api::resolve_media(&req).await {
            Ok(resp) => {
                if ctx.attach_gen.get_untracked() != my_gen {
                    return;
                }
                let r = resp.resolved;
                let stream_url = match r.url.as_deref() {
                    // Server-proxied MPD/segment URLs (e.g. Bilibili DASH `/api/media/mpd/{token}`)
                    // must be passed directly to dash.js rather than rewritten to `/api/media/stream`.
                    Some(u) if u.starts_with("/api/") => u.to_string(),
                    _ if r.use_proxy => {
                        let token = js_sys::encode_uri_component(&get_token());
                        let t = js_sys::encode_uri_component(&m.source);
                        let mut u = format!(
                            "/api/media/stream?target={t}&provider_kind={}&token={token}",
                            m.provider_kind.as_str()
                        );
                        if let Some(pid) = effective_pid {
                            u.push_str(&format!("&provider_id={pid}"));
                        }
                        if let Some(q) = r.active_quality {
                            u.push_str(&format!("&quality={q}"));
                        }
                        if let Some(c) = r.active_cdn.as_deref() {
                            u.push_str(&format!("&cdn={}", js_sys::encode_uri_component(c)));
                        }
                        u
                    }
                    Some(u) => u.to_string(),
                    None => m.source.clone(),
                };
                let hint = engine_hint_str(r.engine_hint);
                ctx.qualities.set(r.qualities);
                ctx.active_qn.set(r.active_quality);
                ctx.cdns.set(r.cdns);
                ctx.active_cdn.set(r.active_cdn.clone());

                let subs_json = serde_json::to_string(&r.subtitles).unwrap_or_else(|_| "[]".to_string());
                let mut used_rust_mse = false;
                if let Some(dash_tracks) = r.dash_tracks.as_ref()
                    && let Some(v) = video_el()
                {
                    // Tear down any active JS MSE player (hls.js / mpegts.js) first.
                    bridge_detach();
                    let on_fallback = std::rc::Rc::new(move |reason: String| {
                        web_sys::console::warn_1(
                            &format!("[rust_mse] playback failed: {reason}").into(),
                        );
                        if ctx.attach_gen.get_untracked() == my_gen {
                            mse::detach();
                            ctx.toast.run((format!("MSE 播放失败: {reason}"), true));
                        }
                    });
                    let on_error = std::rc::Rc::new(move |msg: String| {
                        if ctx.attach_gen.get_untracked() == my_gen {
                            ctx.toast.run((msg, true));
                        }
                    });
                    let mse_init_pos = keep_pos.or_else(|| {
                        let st = ctx.playback_state.get_untracked();
                        let pos = st.projected_position(now_ms() + ctx.clock_offset_ms.get_untracked());
                        (pos.is_finite() && pos > 0.0).then_some(pos)
                    });
                    match mse::attach(&v, dash_tracks, &r.subtitles, mse_init_pos, on_fallback, on_error) {
                        Ok(()) => {
                            ctx.engine_hint.set("rust_mse".to_string());
                            used_rust_mse = true;
                        }
                        Err(reason) => {
                            web_sys::console::warn_1(
                                &format!("[rust_mse] unsupported or failed: {reason}").into(),
                            );
                            ctx.toast.run((format!("当前浏览器不支持此 DASH 流: {reason}"), true));
                            used_rust_mse = true;
                        }
                    }
                }
                if !used_rust_mse {
                    mse::detach();
                    ctx.engine_hint.set(hint.to_string());
                    bridge_attach(&stream_url, hint, &subs_json).await;
                }
                if ctx.attach_gen.get_untracked() != my_gen {
                    return;
                }

                if let Some(v) = video_el()
                    && v.ready_state() >= 1
                {
                    ctx.media_ready.set(true);
                    reconcile_playback(ctx);
                }
            }
            Err(e) => {
                if ctx.attach_gen.get_untracked() == my_gen {
                    ctx.toast.run((e, true));
                }
            }
        }

        if ctx.attach_gen.get_untracked() != my_gen {
            return;
        }

        // Load room + provider danmaku
        let mut all_dm = Vec::new();
        if let Ok(list) = api::list_danmaku(&room_id, Some(m.id)).await {
            all_dm.extend(list.items);
        }
        if let Ok(ext) = api::fetch_media_danmaku(effective_pid, m.provider_kind, &m.source).await {
            all_dm.extend(ext.items);
        }
        if ctx.attach_gen.get_untracked() == my_gen {
            danmaku::load(all_dm);
        }

        // Load BSB SponsorBlock skip segments (https://bsb-mesh01.mumudada.xyz) for Bilibili videos
        if m.provider_kind == velvet_common::models::ProviderKind::Bilibili
            && let Ok(segs) = api::fetch_bili_sponsor(&m.source).await
            && ctx.attach_gen.get_untracked() == my_gen
        {
            ctx.sponsor_segments.set(segs);
        }
    });
}

pub fn close_transports(ctx: RoomCtx) {
    ctx.ws_handle.update_value(|opt| {
        if let Some(old) = opt.take() {
            let _ = old.close();
        }
    });
    ctx.sse_handle.update_value(|opt| {
        if let Some(old) = opt.take() {
            old.close();
        }
    });
}

fn schedule_burst_pings(ctx: RoomCtx, conn_gen: u64) {
    ctx.send_ws(&WsClientMsg::Ping { client_time_ms: now_ms() });
    for delay_ms in [250_u64, 650_u64] {
        set_timeout(
            move || {
                if !ctx.ws_disposed.get_untracked()
                    && ctx.ws_gen.get_untracked() == conn_gen
                    && ctx.ws_connected.get_untracked()
                {
                    ctx.send_ws(&WsClientMsg::Ping { client_time_ms: now_ms() });
                }
            },
            std::time::Duration::from_millis(delay_ms),
        );
    }
}

pub fn connect_ws(ctx: RoomCtx, lang: RwSignal<Lang>) {
    if ctx.ws_disposed.get_untracked() {
        return;
    }
    if ctx.use_sse.get_untracked() {
        connect_sse(ctx, lang);
        return;
    }
    let conn_gen = ctx.ws_gen.get_untracked().wrapping_add(1);
    ctx.ws_gen.set(conn_gen);
    clear_reconnect_timer(ctx);
    close_transports(ctx);

    let room_id = ctx.room_id.get_untracked();
    let url = ws_url_for_room(&room_id);
    if url.is_empty() {
        return;
    }
    ctx.ws_label.set(lang.get_untracked().pick("连接中…", "Connecting…").to_string());

    let Ok(ws) = WebSocket::new(&url) else {
        connect_sse(ctx, lang);
        return;
    };

    let opened = std::rc::Rc::new(std::cell::Cell::new(false));
    let opened_for_open = std::rc::Rc::clone(&opened);
    let opened_for_close = std::rc::Rc::clone(&opened);

    let on_open = Closure::<dyn FnMut()>::new(move || {
        if ctx.ws_disposed.get_untracked() || ctx.ws_gen.get_untracked() != conn_gen {
            return;
        }
        opened_for_open.set(true);
        let is_reconnect = ctx.ws_ever_connected.get_untracked();
        ctx.ws_ever_connected.set(true);
        ctx.ws_reconnect_attempt.set(0);
        clear_reconnect_timer(ctx);
        ctx.ws_connected.set(true);
        ctx.ws_label.set(lang.get_untracked().pick("在线 (WS)", "Online (WS)").to_string());
        schedule_burst_pings(ctx, conn_gen);
        if is_reconnect {
            ctx.send_ws(&WsClientMsg::RequestState);
        }
    });
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    on_open.forget();

    let on_close = Closure::<dyn FnMut()>::new(move || {
        if ctx.ws_disposed.get_untracked() || ctx.ws_gen.get_untracked() != conn_gen {
            return;
        }
        ctx.ws_connected.set(false);
        // Fall back to SSE + HTTP POST when WebSocket upgrade is rejected or stripped by a CDN.
        if !opened_for_close.get() {
            connect_sse(ctx, lang);
            return;
        }
        schedule_reconnect(ctx, lang);
    });
    ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    on_close.forget();

    let on_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
        if ctx.ws_disposed.get_untracked() || ctx.ws_gen.get_untracked() != conn_gen {
            return;
        }
        let Some(txt) = ev.data().as_string() else {
            return;
        };
        let Ok(msg) = serde_json::from_str::<WsServerMsg>(&txt) else {
            return;
        };
        handle_server_msg(ctx, msg);
    });
    ws.set_onmessage(Some(on_msg.as_ref().unchecked_ref()));
    on_msg.forget();

    ctx.ws_handle.set_value(Some(ws));
}

pub fn connect_sse(ctx: RoomCtx, lang: RwSignal<Lang>) {
    if ctx.ws_disposed.get_untracked() {
        return;
    }
    let conn_gen = ctx.ws_gen.get_untracked().wrapping_add(1);
    ctx.ws_gen.set(conn_gen);
    clear_reconnect_timer(ctx);
    close_transports(ctx);
    ctx.use_sse.set(true);

    let room_id = ctx.room_id.get_untracked();
    let url = sse_url_for_room(&room_id);
    ctx.ws_label
        .set(lang.get_untracked().pick("连接中 (SSE)…", "Connecting (SSE)…").to_string());

    let Ok(es) = EventSource::new(&url) else {
        ctx.ws_connected.set(false);
        schedule_reconnect(ctx, lang);
        return;
    };

    let on_open = Closure::<dyn FnMut()>::new(move || {
        if ctx.ws_disposed.get_untracked() || ctx.ws_gen.get_untracked() != conn_gen {
            return;
        }
        ctx.ws_ever_connected.set(true);
        ctx.ws_reconnect_attempt.set(0);
        clear_reconnect_timer(ctx);
        ctx.ws_connected.set(true);
        ctx.ws_label
            .set(lang.get_untracked().pick("在线 (SSE)", "Online (SSE)").to_string());
    });
    es.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    on_open.forget();

    let es_for_err = es.clone();
    let on_error = Closure::<dyn FnMut()>::new(move || {
        if ctx.ws_disposed.get_untracked() || ctx.ws_gen.get_untracked() != conn_gen {
            return;
        }
        ctx.ws_connected.set(false);
        if es_for_err.ready_state() == EventSource::CLOSED {
            schedule_reconnect(ctx, lang);
        } else {
            ctx.ws_label
                .set(lang.get_untracked().pick("离线 · 重连中 (SSE)…", "Offline · Reconnecting…").to_string());
        }
    });
    es.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();

    let on_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
        if ctx.ws_disposed.get_untracked() || ctx.ws_gen.get_untracked() != conn_gen {
            return;
        }
        let Some(txt) = ev.data().as_string() else {
            return;
        };
        let Ok(msg) = serde_json::from_str::<WsServerMsg>(&txt) else {
            return;
        };
        let is_welcome = matches!(msg, WsServerMsg::Welcome { .. });
        handle_server_msg(ctx, msg);
        if is_welcome {
            schedule_burst_pings(ctx, conn_gen);
        }
    });
    es.set_onmessage(Some(on_msg.as_ref().unchecked_ref()));
    on_msg.forget();

    ctx.sse_handle.set_value(Some(es));
}

pub fn clear_reconnect_timer(ctx: RoomCtx) {
    ctx.ws_reconnect_timer.update_value(|opt| {
        if let Some(h) = opt.take() {
            h.clear();
        }
    });
}

fn schedule_reconnect(ctx: RoomCtx, lang: RwSignal<Lang>) {
    if ctx.ws_disposed.get_untracked() {
        return;
    }
    clear_reconnect_timer(ctx);
    let attempt = ctx.ws_reconnect_attempt.get_untracked();
    let delay_secs = (1u64 << attempt.min(4)).min(15);
    ctx.ws_reconnect_attempt.set(attempt.saturating_add(1));
    ctx.ws_label.set(format!(
        "{} ({delay_secs}s)",
        lang.get_untracked().pick("离线 · 重连中", "Offline · Reconnecting")
    ));
    if let Ok(handle) = set_timeout_with_handle(
        move || {
            ctx.ws_reconnect_timer.set_value(None);
            if !ctx.ws_disposed.get_untracked() {
                connect_ws(ctx, lang);
            }
        },
        std::time::Duration::from_secs(delay_secs),
    ) {
        ctx.ws_reconnect_timer.set_value(Some(handle));
    }
}

pub(super) fn handle_server_msg(ctx: RoomCtx, msg: WsServerMsg) {
    match msg {
        WsServerMsg::Pong {
            client_time_ms,
            server_time_ms,
        } => {
            let rtt = (now_ms() - client_time_ms).max(0);
            let sample_offset = server_time_ms + rtt / 2 - now_ms();
            ctx.rtt_ms.set(Some(rtt));
            ctx.rtt_samples.update_value(|samples| {
                if samples.len() >= 12 {
                    samples.remove(0);
                }
                samples.push((rtt, sample_offset));
                if let Some(&(_, best_offset)) = samples.iter().min_by_key(|(r, _)| *r)
                    && (!ctx.has_clock_offset.get_untracked()
                        || samples.len() <= 3
                        || (best_offset - ctx.clock_offset_ms.get_untracked()).abs() >= 40)
                {
                    ctx.clock_offset_ms.set(best_offset);
                    ctx.has_clock_offset.set(true);
                }
            });
            if ctx.initial_sync_pending.get_untracked()
                && ctx.media_ready.get_untracked()
                && !ctx.is_scrubbing.get_untracked()
            {
                reconcile_playback(ctx);
            }
        }
        WsServerMsg::Welcome {
            session_id,
            members,
            state,
            server_time_ms,
            ..
        } => {
            ctx.my_session_id.set(Some(session_id));
            ctx.members.set(members);
            if !ctx.has_clock_offset.get_untracked() {
                ctx.clock_offset_ms.set(server_time_ms - now_ms());
            }
            ctx.last_revision.set(state.revision);
            ctx.playback_state.set(state.clone());
            ctx.initial_sync_pending.set(true);
            let server_now = now_ms() + ctx.clock_offset_ms.get_untracked();
            let keep_pos = (!state.playing).then(|| state.projected_position(server_now));
            if let Some(m) = state.media.clone() {
                load_media(ctx, Some(m), keep_pos);
            }
        }
        WsServerMsg::StateSync {
            state,
            server_time_ms,
            ..
        } => {
            if !ctx.has_clock_offset.get_untracked() {
                ctx.clock_offset_ms.set(server_time_ms - now_ms());
            }
            let cur_id = ctx.current_media.get_untracked().map(|m| m.id);
            let next_id = state.media.as_ref().map(|m| m.id);
            if cur_id != next_id {
                let server_now = now_ms() + ctx.clock_offset_ms.get_untracked();
                let keep_pos = (!state.playing).then(|| state.projected_position(server_now));
                ctx.playback_state.set(state.clone());
                ctx.last_revision.set(state.revision);
                ctx.initial_sync_pending.set(true);
                load_media(ctx, state.media.clone(), keep_pos);
                return;
            }
            apply_state_to_video(ctx, &state);
        }
        WsServerMsg::MemberJoined { member } => {
            upsert_member(ctx, member);
        }
        WsServerMsg::MemberUpdated { member } => {
            upsert_member(ctx, member);
        }
        WsServerMsg::MemberLeft { session_id, .. } => {
            ctx.members.update(|list| list.retain(|m| m.session_id != session_id));
        }
        WsServerMsg::Chat {
            id,
            sender_name,
            text,
            ..
        } => {
            ctx.chat.update(|list| {
                list.push(ChatEntry {
                    id,
                    sender_name,
                    text,
                    time_label: now_hhmm(),
                });
            });
        }
        WsServerMsg::Danmaku { item } => {
            danmaku::push_live(item);
        }
        WsServerMsg::MediaChanged { media, state, .. } => {
            load_media(ctx, media, None);
            apply_state_to_video(ctx, &state);
        }
        WsServerMsg::HostChanged {
            new_host_session_id,
            ..
        } => {
            ctx.members.update(|list| {
                for m in list.iter_mut() {
                    m.is_host = m.session_id == new_host_session_id;
                }
            });
        }
        WsServerMsg::Error { message, .. } => {
            ctx.toast.run((message, true));
        }
    }
}

fn upsert_member(ctx: RoomCtx, member: RoomMember) {
    ctx.members.update(|list| {
        if let Some(pos) = list.iter().position(|m| m.session_id == member.session_id) {
            list[pos] = member;
        } else {
            list.push(member);
        }
    });
}
