//! Pure-Rust WASM MediaSource Extensions (`rust_mse`) engine for fragmented MP4 DASH streams.
//!
//! Uses `js_sys::Reflect` for `ManagedMediaSource` / `MediaSource`, `SourceBuffer`,
//! `AbortController`, `URL`, and `fetch` so no extra `web-sys` feature flags are required.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use velvet_common::models::{DashTrackInfo, DashTracksMeta, SubtitleTrack};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{AddEventListenerOptions, EventTarget, HtmlVideoElement, TimeRanges};

use crate::mse_sidx::{SegmentEntry, find_segment_index, parse_byte_range, parse_sidx};

const DESKTOP_AHEAD_BUFFER_SECS: f64 = 28.0;
const MOBILE_AHEAD_BUFFER_SECS: f64 = 20.0;
const BACK_BUFFER_SECS: f64 = 30.0;
const EVICT_HYSTERESIS_SECS: f64 = 5.0;
const VIDEO_BATCH_MAX_BYTES: u64 = 2 * 1024 * 1024;
const AUDIO_BATCH_MAX_BYTES: u64 = 512 * 1024;
const POLL_INTERVAL_MS: i32 = 350;
const RETRY_DELAY_MS: i32 = 300;
const MAX_FETCH_ATTEMPTS: u8 = 2;
const MAX_CONSECUTIVE_ERRORS: u8 = 4;

type FallbackFn = Rc<dyn Fn(String)>;
type ErrorFn = Rc<dyn Fn(String)>;
type CbSlot = Rc<RefCell<Option<Closure<dyn FnMut()>>>>;

struct PreparedTrack {
    url: String,
    mime: String,
    init_range: (u64, u64),
    index_range: (u64, u64),
}

impl PreparedTrack {
    fn from_info(info: &DashTrackInfo) -> Result<Self, String> {
        if info.url.trim().is_empty() {
            return Err("empty track URL".to_string());
        }
        let init_range = parse_byte_range(&info.init_range)?;
        let index_range = parse_byte_range(&info.index_range)?;
        let mime = if info.codecs.trim().is_empty() {
            info.mime_type.trim().to_string()
        } else {
            format!("{}; codecs=\"{}\"", info.mime_type.trim(), info.codecs.trim())
        };
        Ok(Self {
            url: info.url.clone(),
            mime,
            init_range,
            index_range,
        })
    }
}

struct TrackRuntime {
    url: String,
    sb: JsValue,
    segments: Vec<SegmentEntry>,
    next_seg_idx: Cell<usize>,
    in_flight_abort: RefCell<Option<JsValue>>,
    ended: Cell<bool>,
    is_audio: bool,
}

struct MseSession {
    session_gen: u64,
    alive: Cell<bool>,
    video: HtmlVideoElement,
    ms: JsValue,
    object_url: String,
    streaming_allowed: Cell<bool>,
    seek_epoch: Cell<u64>,
    pending_start_pos: Cell<f64>,
    has_audio: bool,
    video_track: RefCell<Option<Rc<TrackRuntime>>>,
    audio_track: RefCell<Option<Rc<TrackRuntime>>>,
    on_fallback: RefCell<Option<FallbackFn>>,
    on_error: ErrorFn,
    seeking_cb: RefCell<Option<Closure<dyn FnMut()>>>,
    start_stream_cb: RefCell<Option<Closure<dyn FnMut()>>>,
    end_stream_cb: RefCell<Option<Closure<dyn FnMut()>>>,
    source_close_cb: RefCell<Option<Closure<dyn FnMut()>>>,
    next_waiter_id: Cell<u64>,
    cancel_waiters: RefCell<Vec<(u64, js_sys::Function)>>,
    pump_waiters: RefCell<Vec<(u64, js_sys::Function)>>,
    video_ended: Cell<bool>,
    audio_ended: Cell<bool>,
    initialized: Cell<bool>,
}

impl MseSession {
    fn is_alive(&self) -> bool {
        self.alive.get() && ACTIVE_GEN.with(|g| g.get()) == self.session_gen
    }

    fn trigger_fallback(&self, reason: String) {
        if !self.is_alive() {
            return;
        }
        let cb = self.on_fallback.borrow_mut().take();
        if let Some(f) = cb {
            f(reason);
        } else {
            (self.on_error)(reason);
        }
    }

    fn abort_in_flight(&self) {
        if let Some(track) = self.video_track.borrow().as_ref()
            && let Some(ctrl) = track.in_flight_abort.borrow_mut().take()
        {
            abort_controller_abort(&ctrl);
        }
        if let Some(track) = self.audio_track.borrow().as_ref()
            && let Some(ctrl) = track.in_flight_abort.borrow_mut().take()
        {
            abort_controller_abort(&ctrl);
        }
    }

    fn register_cancel_waiter(&self, reject: js_sys::Function) -> u64 {
        let id = self.next_waiter_id.get().wrapping_add(1);
        self.next_waiter_id.set(id);
        self.cancel_waiters.borrow_mut().push((id, reject));
        id
    }

    fn remove_cancel_waiter(&self, id: u64) {
        self.cancel_waiters.borrow_mut().retain(|(wid, _)| *wid != id);
    }

    fn wake_cancel_waiters(&self) {
        let waiters = std::mem::take(&mut *self.cancel_waiters.borrow_mut());
        for (_, reject) in waiters {
            let _ = reject.call1(&JsValue::UNDEFINED, &JsValue::from_str("session detached"));
        }
    }

    fn register_pump_waiter(&self, resolve: js_sys::Function) -> u64 {
        let id = self.next_waiter_id.get().wrapping_add(1);
        self.next_waiter_id.set(id);
        self.pump_waiters.borrow_mut().push((id, resolve));
        id
    }

    fn remove_pump_waiter(&self, id: u64) {
        self.pump_waiters.borrow_mut().retain(|(wid, _)| *wid != id);
    }

    fn wake_pump_waiters(&self) {
        let waiters = std::mem::take(&mut *self.pump_waiters.borrow_mut());
        for (_, resolve) in waiters {
            let _ = resolve.call0(&JsValue::UNDEFINED);
        }
    }

    fn teardown(&self) {
        if !self.alive.replace(false) {
            return;
        }
        self.abort_in_flight();
        self.wake_cancel_waiters();
        self.wake_pump_waiters();

        if let Some(cb) = self.seeking_cb.borrow_mut().take() {
            let _ = self
                .video
                .remove_event_listener_with_callback("seeking", cb.as_ref().unchecked_ref());
        }
        if let Ok(ms_target) = self.ms.clone().dyn_into::<EventTarget>() {
            if let Some(cb) = self.start_stream_cb.borrow_mut().take() {
                let _ = ms_target.remove_event_listener_with_callback(
                    "startstreaming",
                    cb.as_ref().unchecked_ref(),
                );
            }
            if let Some(cb) = self.end_stream_cb.borrow_mut().take() {
                let _ = ms_target.remove_event_listener_with_callback(
                    "endstreaming",
                    cb.as_ref().unchecked_ref(),
                );
            }
            if let Some(cb) = self.source_close_cb.borrow_mut().take() {
                let _ = ms_target.remove_event_listener_with_callback(
                    "sourceclose",
                    cb.as_ref().unchecked_ref(),
                );
            }
        }
        self.on_fallback.borrow_mut().take();
        self.video_track.borrow_mut().take();
        self.audio_track.borrow_mut().take();

        let _ = self.video.remove_attribute("src");
        self.video.load();
        revoke_object_url(&self.object_url);
    }

    fn maybe_end_of_stream(&self) {
        if !self.is_alive() || !self.initialized.get() {
            return;
        }
        let all_done = self.video_ended.get() && (!self.has_audio || self.audio_ended.get());
        if !all_done {
            return;
        }
        if ms_ready_state(&self.ms).as_deref() != Some("open") {
            return;
        }
        if let Some(vt) = self.video_track.borrow().as_ref()
            && sb_is_updating(&vt.sb)
        {
            return;
        }
        if let Some(at) = self.audio_track.borrow().as_ref()
            && sb_is_updating(&at.sb)
        {
            return;
        }
        call_method0(&self.ms, "endOfStream");
    }

    fn set_track_ended(&self, is_audio: bool, ended: bool) {
        if is_audio {
            self.audio_ended.set(ended);
        } else {
            self.video_ended.set(ended);
        }
    }

    fn reset_track_for_seek(&self, track: &TrackRuntime, target_time: f64) {
        if buffered_end_covering(&track.sb, target_time).is_none() {
            let idx = find_segment_index(&track.segments, target_time);
            track.next_seg_idx.set(idx);
            track.ended.set(false);
            self.set_track_ended(track.is_audio, false);
        }
    }
}

thread_local! {
    static ACTIVE_GEN: Cell<u64> = const { Cell::new(0) };
    static ACTIVE_SESSION: RefCell<Option<Rc<MseSession>>> = const { RefCell::new(None) };
}

/// Detaches any active `rust_mse` session, aborting fetches and revoking its ObjectURL.
pub fn detach() {
    ACTIVE_GEN.with(|g| g.set(g.get().wrapping_add(1)));
    let prev = ACTIVE_SESSION.with(|cell| cell.borrow_mut().take());
    if let Some(session) = prev {
        session.teardown();
    }
}

/// Attempts to attach a DASH stream using pure-Rust MSE (`ManagedMediaSource` or `MediaSource`).
///
/// Returns `Err(reason)` immediately for unsupported browsers/codecs or invalid metadata so the
/// caller can transparently fall back to `dash.js`. Runtime initialization failures invoke
/// `on_fallback` once while the session remains active.
pub fn attach(
    video: &HtmlVideoElement,
    tracks: &DashTracksMeta,
    subtitles: &[SubtitleTrack],
    initial_pos: Option<f64>,
    on_fallback: FallbackFn,
    on_error: ErrorFn,
) -> Result<(), String> {
    if !tracks.duration_secs.is_finite() || tracks.duration_secs <= 0.0 {
        return Err("invalid DASH duration".to_string());
    }
    let video_prep = PreparedTrack::from_info(&tracks.video)?;
    let audio_prep = match tracks.audio.as_ref() {
        Some(a) => Some(PreparedTrack::from_info(a)?),
        None => None,
    };

    let (ctor, is_managed) = select_media_source_ctor()?;
    if !is_type_supported(&ctor, &video_prep.mime) {
        return Err(format!("unsupported video MIME: {}", video_prep.mime));
    }
    if let Some(ref a) = audio_prep
        && !is_type_supported(&ctor, &a.mime)
    {
        return Err(format!("unsupported audio MIME: {}", a.mime));
    }

    detach();
    let session_gen = ACTIVE_GEN.with(|g| g.get());
    let ms = js_sys::Reflect::construct(&ctor, &js_sys::Array::new())
        .map_err(|e| format!("failed to construct MediaSource: {}", js_err_msg(&e)))?;
    let object_url = create_object_url(&ms)?;

    apply_subtitles(video, subtitles);
    if is_managed {
        let _ = js_sys::Reflect::set(
            video,
            &JsValue::from_str("disableRemotePlayback"),
            &JsValue::TRUE,
        );
    }

    let session = Rc::new(MseSession {
        session_gen,
        alive: Cell::new(true),
        video: video.clone(),
        ms: ms.clone(),
        object_url: object_url.clone(),
        streaming_allowed: Cell::new(true),
        seek_epoch: Cell::new(0),
        pending_start_pos: Cell::new(initial_pos.filter(|p| p.is_finite() && *p > 0.0).unwrap_or(0.0)),
        has_audio: audio_prep.is_some(),
        video_track: RefCell::new(None),
        audio_track: RefCell::new(None),
        on_fallback: RefCell::new(Some(on_fallback)),
        on_error,
        seeking_cb: RefCell::new(None),
        start_stream_cb: RefCell::new(None),
        end_stream_cb: RefCell::new(None),
        source_close_cb: RefCell::new(None),
        next_waiter_id: Cell::new(0),
        cancel_waiters: RefCell::new(Vec::new()),
        pump_waiters: RefCell::new(Vec::new()),
        video_ended: Cell::new(false),
        audio_ended: Cell::new(false),
        initialized: Cell::new(false),
    });

    // Listen for instant seeks so in-flight segment fetches are aborted immediately.
    let seek_session = Rc::clone(&session);
    let seeking_cb = Closure::<dyn FnMut()>::new(move || {
        if !seek_session.is_alive() {
            return;
        }
        seek_session.streaming_allowed.set(true);
        seek_session.pending_start_pos.set(0.0);
        seek_session
            .seek_epoch
            .set(seek_session.seek_epoch.get().wrapping_add(1));
        seek_session.abort_in_flight();
        let target = seek_session.video.current_time();
        let target = if target.is_finite() && target > 0.0 {
            target
        } else {
            0.0
        };
        if let Some(vt) = seek_session.video_track.borrow().as_ref() {
            seek_session.reset_track_for_seek(vt, target);
        }
        if let Some(at) = seek_session.audio_track.borrow().as_ref() {
            seek_session.reset_track_for_seek(at, target);
        }
        seek_session.wake_pump_waiters();
    });
    let _ = video.add_event_listener_with_callback("seeking", seeking_cb.as_ref().unchecked_ref());
    *session.seeking_cb.borrow_mut() = Some(seeking_cb);

    if is_managed
        && let Ok(ms_target) = ms.clone().dyn_into::<EventTarget>()
    {
        let start_session = Rc::clone(&session);
        let start_cb = Closure::<dyn FnMut()>::new(move || {
            if start_session.is_alive() {
                start_session.streaming_allowed.set(true);
                start_session.wake_pump_waiters();
            }
        });
        let _ = ms_target.add_event_listener_with_callback(
            "startstreaming",
            start_cb.as_ref().unchecked_ref(),
        );
        *session.start_stream_cb.borrow_mut() = Some(start_cb);

        let end_session = Rc::clone(&session);
        let end_cb = Closure::<dyn FnMut()>::new(move || {
            if end_session.is_alive() {
                end_session.streaming_allowed.set(false);
            }
        });
        let _ = ms_target.add_event_listener_with_callback(
            "endstreaming",
            end_cb.as_ref().unchecked_ref(),
        );
        *session.end_stream_cb.borrow_mut() = Some(end_cb);
    }

    if let Ok(ms_target) = ms.clone().dyn_into::<EventTarget>() {
        let close_session = Rc::clone(&session);
        let close_cb = Closure::<dyn FnMut()>::new(move || {
            close_session.wake_cancel_waiters();
        });
        let _ = ms_target.add_event_listener_with_callback(
            "sourceclose",
            close_cb.as_ref().unchecked_ref(),
        );
        *session.source_close_cb.borrow_mut() = Some(close_cb);
    }

    ACTIVE_SESSION.with(|cell| {
        *cell.borrow_mut() = Some(Rc::clone(&session));
    });

    let duration_secs = tracks.duration_secs;
    let open_wait = wait_for_source_open(&session);
    video.set_src(&object_url);

    let init_session = Rc::clone(&session);
    spawn_local(async move {
        if let Err(err) = init_pipeline(
            Rc::clone(&init_session),
            open_wait,
            video_prep,
            audio_prep,
            duration_secs,
            initial_pos,
        )
        .await
            && init_session.is_alive()
        {
            init_session.trigger_fallback(err);
        }
    });

    Ok(())
}

async fn init_pipeline(
    session: Rc<MseSession>,
    open_wait: Result<(JsFuture, OpenListenerGuard), String>,
    video_prep: PreparedTrack,
    audio_prep: Option<PreparedTrack>,
    duration_secs: f64,
    initial_pos: Option<f64>,
) -> Result<(), String> {
    let (fut, guard) = open_wait?;
    if ms_ready_state(&session.ms).as_deref() != Some("open") {
        let res = fut.await.map_err(|e| js_err_msg(&e));
        session.remove_cancel_waiter(guard.waiter_id);
        guard.cleanup();
        res?;
    } else {
        session.remove_cancel_waiter(guard.waiter_id);
        guard.cleanup();
    }
    if !session.is_alive() {
        return Ok(());
    }

    let _ = js_sys::Reflect::set(
        &session.ms,
        &JsValue::from_str("duration"),
        &JsValue::from_f64(duration_secs),
    );

    let v_sb = add_source_buffer(&session.ms, &video_prep.mime)?;
    let a_sb = match audio_prep.as_ref() {
        Some(a) => Some(add_source_buffer(&session.ms, &a.mime)?),
        None => None,
    };

    // Kick off init + sidx fetches in parallel before awaiting any of them.
    let v_init_p = start_range_fetch(&video_prep.url, video_prep.init_range.0, video_prep.init_range.1, None);
    let v_idx_p = start_range_fetch(&video_prep.url, video_prep.index_range.0, video_prep.index_range.1, None);
    let a_fetches = audio_prep.as_ref().map(|a| {
        (
            start_range_fetch(&a.url, a.init_range.0, a.init_range.1, None),
            start_range_fetch(&a.url, a.index_range.0, a.index_range.1, None),
        )
    });

    let v_init = resolve_or_retry_ab(
        &session,
        v_init_p,
        &video_prep.url,
        video_prep.init_range.0,
        video_prep.init_range.1,
    )
    .await?;
    let v_idx_bytes = resolve_or_retry_bytes(
        &session,
        v_idx_p,
        &video_prep.url,
        video_prep.index_range.0,
        video_prep.index_range.1,
    )
    .await?;
    if !session.is_alive() {
        return Ok(());
    }
    let v_segments = parse_sidx(&v_idx_bytes, video_prep.index_range.0)?;

    let a_loaded = match (audio_prep, a_sb, a_fetches) {
        (Some(a_prep), Some(sb), Some((a_init_p, a_idx_p))) => {
            let a_init = resolve_or_retry_ab(
                &session,
                a_init_p,
                &a_prep.url,
                a_prep.init_range.0,
                a_prep.init_range.1,
            )
            .await?;
            let a_idx_bytes = resolve_or_retry_bytes(
                &session,
                a_idx_p,
                &a_prep.url,
                a_prep.index_range.0,
                a_prep.index_range.1,
            )
            .await?;
            if !session.is_alive() {
                return Ok(());
            }
            let a_segments = parse_sidx(&a_idx_bytes, a_prep.index_range.0)?;
            Some((a_prep, sb, a_init, a_segments))
        }
        _ => None,
    };

    append_with_quota_recovery(&session, &v_sb, &v_init).await?;
    if !session.is_alive() {
        return Ok(());
    }

    let start_pos = {
        let cur = session.video.current_time();
        let cur_ok = if cur.is_finite() && cur > 0.0 {
            cur
        } else {
            0.0
        };
        let init_ok = initial_pos
            .filter(|p| p.is_finite() && *p > 0.0)
            .unwrap_or(0.0);
        cur_ok.max(init_ok)
    };

    let v_start_idx = find_segment_index(&v_segments, start_pos);
    session.pending_start_pos.set(start_pos);
    let v_runtime = Rc::new(TrackRuntime {
        url: video_prep.url,
        sb: v_sb,
        segments: v_segments,
        next_seg_idx: Cell::new(v_start_idx),
        in_flight_abort: RefCell::new(None),
        ended: Cell::new(false),
        is_audio: false,
    });
    *session.video_track.borrow_mut() = Some(Rc::clone(&v_runtime));

    let a_runtime = if let Some((a_prep, sb, a_init, a_segments)) = a_loaded {
        append_with_quota_recovery(&session, &sb, &a_init).await?;
        if !session.is_alive() {
            return Ok(());
        }
        let a_start_idx = find_segment_index(&a_segments, start_pos);
        let rt = Rc::new(TrackRuntime {
            url: a_prep.url,
            sb,
            segments: a_segments,
            next_seg_idx: Cell::new(a_start_idx),
            in_flight_abort: RefCell::new(None),
            ended: Cell::new(false),
            is_audio: true,
        });
        *session.audio_track.borrow_mut() = Some(Rc::clone(&rt));
        Some(rt)
    } else {
        None
    };

    session.initialized.set(true);
    let ahead_target = target_ahead_buffer_secs();

    let v_session = Rc::clone(&session);
    spawn_local(async move {
        run_track_pump(v_session, v_runtime, ahead_target).await;
    });
    if let Some(at) = a_runtime {
        let a_session = Rc::clone(&session);
        spawn_local(async move {
            run_track_pump(a_session, at, ahead_target).await;
        });
    }

    Ok(())
}

async fn run_track_pump(session: Rc<MseSession>, track: Rc<TrackRuntime>, ahead_target: f64) {
    let mut consecutive_errors: u8 = 0;
    let mut last_epoch = session.seek_epoch.get();
    while session.is_alive() {
        let epoch_now = session.seek_epoch.get();
        if epoch_now != last_epoch {
            last_epoch = epoch_now;
            consecutive_errors = 0;
        }

        let cur = {
            let t = session.video.current_time();
            if t.is_finite() && t > 0.0 { t } else { 0.0 }
        };
        if cur >= 0.5 && session.pending_start_pos.get() > 0.0 {
            session.pending_start_pos.set(0.0);
        }
        let pending = session.pending_start_pos.get();
        let buffer_anchor = if pending > 0.0 && cur < 0.5 {
            pending
        } else {
            cur
        };

        if let Err(err) = evict_back_buffer(&session, &track.sb, cur).await {
            if !session.is_alive() {
                break;
            }
            consecutive_errors = consecutive_errors.saturating_add(1);
            if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                session.trigger_fallback(format!("MSE buffer eviction failed: {err}"));
                break;
            }
            let _ = sleep_ms(POLL_INTERVAL_MS).await;
            continue;
        }
        if !session.is_alive() {
            break;
        }

        let idx = track.next_seg_idx.get();
        if idx >= track.segments.len() {
            if !track.ended.replace(true) {
                session.set_track_ended(track.is_audio, true);
                session.maybe_end_of_stream();
            }
            sleep_or_wake(&session, POLL_INTERVAL_MS).await;
            continue;
        }

        if !session.streaming_allowed.get() {
            sleep_or_wake(&session, POLL_INTERVAL_MS).await;
            continue;
        }

        maybe_jump_small_gap(&session.video, &track.sb, cur);

        let anchor_buf_end = buffered_end_covering(&track.sb, buffer_anchor);
        if let Some(buf_end) = anchor_buf_end
            && buf_end - buffer_anchor >= ahead_target
        {
            sleep_or_wake(&session, POLL_INTERVAL_MS).await;
            continue;
        }

        // Skip segments already covered by the current buffer window.
        let seg = &track.segments[idx];
        let seg_mid = seg.start_secs + seg.duration_secs * 0.5;
        if buffered_end_covering(&track.sb, seg_mid).is_some()
            && anchor_buf_end.is_some()
            && seg.start_secs >= buffer_anchor
        {
            track.next_seg_idx.set(idx + 1);
            continue;
        }

        let (batch_end_idx, batch_start_byte, batch_end_byte) = plan_segment_batch(
            &track.segments,
            idx,
            anchor_buf_end.is_some(),
            track.is_audio,
        );
        let fetch_epoch = session.seek_epoch.get();
        let ab = match fetch_segment_with_retry(
            &session,
            &track,
            batch_start_byte,
            batch_end_byte,
            fetch_epoch,
        )
        .await
        {
            Ok(Some(data)) => data,
            Ok(None) => continue, // Aborted due to seek or detach.
            Err(err) => {
                if !session.is_alive() || session.seek_epoch.get() != fetch_epoch {
                    continue;
                }
                consecutive_errors = consecutive_errors.saturating_add(1);
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    session.trigger_fallback(format!("MSE 分片连续加载失败: {err}"));
                    break;
                }
                let backoff = (RETRY_DELAY_MS << consecutive_errors.min(3)).min(4_000);
                sleep_or_wake(&session, backoff).await;
                continue;
            }
        };

        if !session.is_alive() {
            break;
        }
        if session.seek_epoch.get() != fetch_epoch {
            continue;
        }

        match append_with_quota_recovery(&session, &track.sb, &ab).await {
            Ok(()) => {
                consecutive_errors = 0;
                if session.seek_epoch.get() == fetch_epoch {
                    track.next_seg_idx.set(batch_end_idx);
                }
            }
            Err(err) => {
                if !session.is_alive() {
                    break;
                }
                if session.seek_epoch.get() != fetch_epoch {
                    continue;
                }
                consecutive_errors = consecutive_errors.saturating_add(1);
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    session.trigger_fallback(format!("MSE 缓冲写入失败: {err}"));
                    break;
                }
                let backoff = (RETRY_DELAY_MS << consecutive_errors.min(3)).min(4_000);
                sleep_or_wake(&session, backoff).await;
            }
        }
    }
}

fn plan_segment_batch(
    segments: &[SegmentEntry],
    start_idx: usize,
    has_initial_buf: bool,
    is_audio: bool,
) -> (usize, u64, u64) {
    let seg = &segments[start_idx];
    let mut end_idx = start_idx + 1;
    let start_byte = seg.start_byte;
    let mut end_byte = seg.end_byte;
    if has_initial_buf && end_idx < segments.len() {
        let max_bytes = if is_audio {
            AUDIO_BATCH_MAX_BYTES
        } else {
            VIDEO_BATCH_MAX_BYTES
        };
        let next = &segments[end_idx];
        if next.start_byte == end_byte + 1
            && next.end_byte.saturating_sub(start_byte).saturating_add(1) <= max_bytes
        {
            end_byte = next.end_byte;
            end_idx += 1;
        }
    }
    (end_idx, start_byte, end_byte)
}

fn maybe_jump_small_gap(video: &HtmlVideoElement, sb: &JsValue, cur: f64) {
    if video.paused() || video.ready_state() > 2 {
        return;
    }
    let Some(ranges) = sb_buffered_ranges(sb) else {
        return;
    };
    let len = ranges.length();
    for i in 0..len {
        let (Ok(start), Ok(end)) = (ranges.start(i), ranges.end(i)) else {
            continue;
        };
        if start > cur + 0.02 && start <= cur + 0.5 && end > start + 0.05 {
            video.set_current_time(start + 0.01);
            return;
        }
    }
}

async fn fetch_segment_with_retry(
    session: &MseSession,
    track: &TrackRuntime,
    start_byte: u64,
    end_byte: u64,
    fetch_epoch: u64,
) -> Result<Option<JsValue>, String> {
    let mut last_err = String::new();
    for attempt in 0..MAX_FETCH_ATTEMPTS {
        if !session.is_alive() || session.seek_epoch.get() != fetch_epoch {
            return Ok(None);
        }
        let ctrl = new_abort_controller();
        let signal = ctrl.as_ref().and_then(abort_controller_signal);
        *track.in_flight_abort.borrow_mut() = ctrl;

        let res = fetch_range_ab(
            start_range_fetch(&track.url, start_byte, end_byte, signal.as_ref()),
            start_byte,
        )
        .await;

        track.in_flight_abort.borrow_mut().take();
        if !session.is_alive() || session.seek_epoch.get() != fetch_epoch {
            return Ok(None);
        }

        match res {
            Ok(ab) => return Ok(Some(ab)),
            Err(err) => {
                last_err = err;
                if attempt + 1 < MAX_FETCH_ATTEMPTS {
                    sleep_or_wake(session, RETRY_DELAY_MS).await;
                }
            }
        }
    }
    Err(last_err)
}

async fn resolve_or_retry_ab(
    session: &MseSession,
    first_promise: Result<js_sys::Promise, String>,
    url: &str,
    start: u64,
    end: u64,
) -> Result<JsValue, String> {
    match fetch_range_ab(first_promise, start).await {
        Ok(ab) => Ok(ab),
        Err(first_err) => {
            if !session.is_alive() {
                return Err(first_err);
            }
            let _ = sleep_ms(RETRY_DELAY_MS).await;
            if !session.is_alive() {
                return Err(first_err);
            }
            fetch_range_ab(start_range_fetch(url, start, end, None), start).await
        }
    }
}

async fn resolve_or_retry_bytes(
    session: &MseSession,
    first_promise: Result<js_sys::Promise, String>,
    url: &str,
    start: u64,
    end: u64,
) -> Result<Vec<u8>, String> {
    let ab = resolve_or_retry_ab(session, first_promise, url, start, end).await?;
    Ok(js_sys::Uint8Array::new(&ab).to_vec())
}

async fn fetch_range_ab(
    promise_res: Result<js_sys::Promise, String>,
    range_start: u64,
) -> Result<JsValue, String> {
    let promise = promise_res?;
    let resp = JsFuture::from(promise)
        .await
        .map_err(|e| js_err_msg(&e))?;
    let status = js_sys::Reflect::get(&resp, &JsValue::from_str("status"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u16;
    if status != 200 && status != 206 {
        return Err(format!("HTTP {status}"));
    }
    if status == 200 && range_start > 0 {
        return Err("upstream ignored Range header (HTTP 200)".to_string());
    }
    let ab_promise = call_method0_promise(&resp, "arrayBuffer")?;
    JsFuture::from(ab_promise)
        .await
        .map_err(|e| js_err_msg(&e))
}

async fn evict_back_buffer(session: &MseSession, sb: &JsValue, cur_time: f64) -> Result<(), String> {
    let cutoff = cur_time - BACK_BUFFER_SECS;
    if cutoff <= 0.0 {
        return Ok(());
    }
    let Some(ranges) = sb_buffered_ranges(sb) else {
        return Ok(());
    };
    if ranges.length() == 0 {
        return Ok(());
    }
    let first_start = ranges.start(0).unwrap_or(cutoff);
    if first_start >= cutoff - EVICT_HYSTERESIS_SECS {
        return Ok(());
    }
    wait_sb_idle(session, sb).await?;
    if !session.is_alive() {
        return Ok(());
    }
    call_sb_remove(session, sb, 0.0, cutoff).await
}

async fn append_with_quota_recovery(
    session: &MseSession,
    sb: &JsValue,
    data: &JsValue,
) -> Result<(), String> {
    wait_sb_idle(session, sb).await?;
    if !session.is_alive() {
        return Ok(());
    }
    match append_buffer_once(session, sb, data).await {
        Ok(()) => Ok(()),
        Err(err) if err.contains("QuotaExceeded") => {
            let cur = session.video.current_time();
            let cur = if cur.is_finite() && cur > 0.0 { cur } else { 0.0 };
            if let Some(ranges) = sb_buffered_ranges(sb)
                && ranges.length() > 0
            {
                let first_start = ranges.start(0).unwrap_or(cur);
                let evict_end = (cur - 5.0).max(0.0);
                if evict_end > first_start {
                    wait_sb_idle(session, sb).await?;
                    if session.is_alive() {
                        let _ = call_sb_remove(session, sb, 0.0, evict_end).await;
                    }
                }
                if let Some(ranges_after) = sb_buffered_ranges(sb)
                    && ranges_after.length() > 0
                {
                    let last_end = ranges_after.end(ranges_after.length() - 1).unwrap_or(0.0);
                    if last_end > cur + 45.0 {
                        wait_sb_idle(session, sb).await?;
                        if session.is_alive() {
                            let _ = call_sb_remove(session, sb, cur + 30.0, last_end).await;
                        }
                    }
                }
            }
            if !session.is_alive() {
                return Ok(());
            }
            wait_sb_idle(session, sb).await?;
            append_buffer_once(session, sb, data).await
        }
        Err(err) => Err(err),
    }
}

async fn append_buffer_once(
    session: &MseSession,
    sb: &JsValue,
    data: &JsValue,
) -> Result<(), String> {
    let append_fn = js_sys::Reflect::get(sb, &JsValue::from_str("appendBuffer"))
        .map_err(|_| "SourceBuffer.appendBuffer unavailable".to_string())?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| "SourceBuffer.appendBuffer is not a function".to_string())?;
    let (future, guard) = sb_update_wait(session, sb)?;
    if let Err(e) = append_fn.call1(sb, data) {
        session.remove_cancel_waiter(guard.waiter_id);
        guard.cleanup();
        return Err(js_err_msg(&e));
    }
    let res = future.await.map_err(|e| js_err_msg(&e));
    session.remove_cancel_waiter(guard.waiter_id);
    guard.cleanup();
    res?;
    Ok(())
}

async fn call_sb_remove(
    session: &MseSession,
    sb: &JsValue,
    start: f64,
    end: f64,
) -> Result<(), String> {
    if end <= start {
        return Ok(());
    }
    let remove_fn = js_sys::Reflect::get(sb, &JsValue::from_str("remove"))
        .map_err(|_| "SourceBuffer.remove unavailable".to_string())?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| "SourceBuffer.remove is not a function".to_string())?;
    let (future, guard) = sb_update_wait(session, sb)?;
    if let Err(e) = remove_fn.call2(sb, &JsValue::from_f64(start), &JsValue::from_f64(end)) {
        session.remove_cancel_waiter(guard.waiter_id);
        guard.cleanup();
        return Err(js_err_msg(&e));
    }
    let res = future.await.map_err(|e| js_err_msg(&e));
    session.remove_cancel_waiter(guard.waiter_id);
    guard.cleanup();
    res?;
    Ok(())
}

async fn wait_sb_idle(session: &MseSession, sb: &JsValue) -> Result<(), String> {
    if !sb_is_updating(sb) {
        return Ok(());
    }
    let (future, guard) = sb_update_wait(session, sb)?;
    let res = future.await.map_err(|e| js_err_msg(&e));
    session.remove_cancel_waiter(guard.waiter_id);
    guard.cleanup();
    res?;
    Ok(())
}

struct SbListenerGuard {
    waiter_id: u64,
    target: EventTarget,
    end_cb: RefCell<Option<Closure<dyn FnMut()>>>,
    err_cb: RefCell<Option<Closure<dyn FnMut()>>>,
    abort_cb: RefCell<Option<Closure<dyn FnMut()>>>,
}

impl SbListenerGuard {
    fn cleanup(&self) {
        if let Some(cb) = self.end_cb.borrow_mut().take() {
            let _ = self
                .target
                .remove_event_listener_with_callback("updateend", cb.as_ref().unchecked_ref());
        }
        if let Some(cb) = self.err_cb.borrow_mut().take() {
            let _ = self
                .target
                .remove_event_listener_with_callback("error", cb.as_ref().unchecked_ref());
        }
        if let Some(cb) = self.abort_cb.borrow_mut().take() {
            let _ = self
                .target
                .remove_event_listener_with_callback("abort", cb.as_ref().unchecked_ref());
        }
    }
}

impl Drop for SbListenerGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn sb_update_wait(session: &MseSession, sb: &JsValue) -> Result<(JsFuture, SbListenerGuard), String> {
    let target = sb
        .clone()
        .dyn_into::<EventTarget>()
        .map_err(|_| "SourceBuffer is not an EventTarget".to_string())?;

    let end_slot: CbSlot = Rc::new(RefCell::new(None));
    let err_slot: CbSlot = Rc::new(RefCell::new(None));
    let abort_slot: CbSlot = Rc::new(RefCell::new(None));

    let target_ref = target.clone();
    let end_slot_ref = Rc::clone(&end_slot);
    let err_slot_ref = Rc::clone(&err_slot);
    let abort_slot_ref = Rc::clone(&abort_slot);

    let waiter_id_slot = Cell::new(0u64);
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        waiter_id_slot.set(session.register_cancel_waiter(reject.clone()));
        let had_err = Rc::new(Cell::new(false));
        let had_abort = Rc::new(Cell::new(false));
        let settled = Cell::new(false);

        let err_flag = Rc::clone(&had_err);
        let err_cb = Closure::<dyn FnMut()>::new(move || {
            err_flag.set(true);
        });
        let abort_flag = Rc::clone(&had_abort);
        let abort_cb = Closure::<dyn FnMut()>::new(move || {
            abort_flag.set(true);
        });

        // Listener removal and Closure drop happen in `SbListenerGuard::cleanup()` after
        // `future.await` returns so no Closure is ever dropped while on its own call stack.
        let end_cb = Closure::<dyn FnMut()>::new(move || {
            if settled.replace(true) {
                return;
            }
            if had_err.get() {
                let _ =
                    reject.call1(&JsValue::UNDEFINED, &JsValue::from_str("SourceBuffer error"));
            } else if had_abort.get() {
                let _ =
                    reject.call1(&JsValue::UNDEFINED, &JsValue::from_str("SourceBuffer abort"));
            } else {
                let _ = resolve.call0(&JsValue::UNDEFINED);
            }
        });

        let _ =
            target_ref.add_event_listener_with_callback("error", err_cb.as_ref().unchecked_ref());
        let _ =
            target_ref.add_event_listener_with_callback("abort", abort_cb.as_ref().unchecked_ref());
        let _ = target_ref
            .add_event_listener_with_callback("updateend", end_cb.as_ref().unchecked_ref());

        *err_slot_ref.borrow_mut() = Some(err_cb);
        *abort_slot_ref.borrow_mut() = Some(abort_cb);
        *end_slot_ref.borrow_mut() = Some(end_cb);
    });

    let end_cb = end_slot.borrow_mut().take();
    let err_cb = err_slot.borrow_mut().take();
    let abort_cb = abort_slot.borrow_mut().take();

    Ok((
        JsFuture::from(promise),
        SbListenerGuard {
            waiter_id: waiter_id_slot.get(),
            target,
            end_cb: RefCell::new(end_cb),
            err_cb: RefCell::new(err_cb),
            abort_cb: RefCell::new(abort_cb),
        },
    ))
}

struct OpenListenerGuard {
    waiter_id: u64,
    target: EventTarget,
    open_cb: RefCell<Option<Closure<dyn FnMut()>>>,
}

impl OpenListenerGuard {
    fn cleanup(&self) {
        if let Some(cb) = self.open_cb.borrow_mut().take() {
            let _ = self
                .target
                .remove_event_listener_with_callback("sourceopen", cb.as_ref().unchecked_ref());
        }
    }
}

impl Drop for OpenListenerGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn wait_for_source_open(session: &MseSession) -> Result<(JsFuture, OpenListenerGuard), String> {
    let target = session
        .ms
        .clone()
        .dyn_into::<EventTarget>()
        .map_err(|_| "MediaSource is not an EventTarget".to_string())?;
    let open_slot: CbSlot = Rc::new(RefCell::new(None));
    let open_slot_ref = Rc::clone(&open_slot);
    let target_ref = target.clone();
    let waiter_id_slot = Cell::new(0u64);
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        waiter_id_slot.set(session.register_cancel_waiter(reject));
        let settled = Cell::new(false);
        let cb = Closure::<dyn FnMut()>::new(move || {
            if settled.replace(true) {
                return;
            }
            let _ = resolve.call0(&JsValue::UNDEFINED);
        });
        let opts = AddEventListenerOptions::new();
        opts.set_once(true);
        let _ = target_ref.add_event_listener_with_callback_and_add_event_listener_options(
            "sourceopen",
            cb.as_ref().unchecked_ref(),
            &opts,
        );
        *open_slot_ref.borrow_mut() = Some(cb);
    });
    let open_cb = open_slot.borrow_mut().take();
    Ok((
        JsFuture::from(promise),
        OpenListenerGuard {
            waiter_id: waiter_id_slot.get(),
            target,
            open_cb: RefCell::new(open_cb),
        },
    ))
}

fn select_media_source_ctor() -> Result<(js_sys::Function, bool), String> {
    let win = web_sys::window().ok_or_else(|| "window unavailable".to_string())?;
    if let Ok(val) = js_sys::Reflect::get(&win, &JsValue::from_str("ManagedMediaSource"))
        && let Ok(func) = val.dyn_into::<js_sys::Function>()
    {
        return Ok((func, true));
    }
    if let Ok(val) = js_sys::Reflect::get(&win, &JsValue::from_str("MediaSource"))
        && let Ok(func) = val.dyn_into::<js_sys::Function>()
    {
        return Ok((func, false));
    }
    Err("MediaSource API unavailable".to_string())
}

fn is_type_supported(ctor: &js_sys::Function, mime: &str) -> bool {
    let Ok(val) = js_sys::Reflect::get(ctor, &JsValue::from_str("isTypeSupported")) else {
        return false;
    };
    let Some(func) = val.dyn_ref::<js_sys::Function>() else {
        return false;
    };
    func.call1(ctor, &JsValue::from_str(mime))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn add_source_buffer(ms: &JsValue, mime: &str) -> Result<JsValue, String> {
    let add_fn = js_sys::Reflect::get(ms, &JsValue::from_str("addSourceBuffer"))
        .map_err(|_| "MediaSource.addSourceBuffer unavailable".to_string())?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| "MediaSource.addSourceBuffer is not a function".to_string())?;
    add_fn
        .call1(ms, &JsValue::from_str(mime))
        .map_err(|e| format!("addSourceBuffer({mime}) failed: {}", js_err_msg(&e)))
}

fn ms_ready_state(ms: &JsValue) -> Option<String> {
    js_sys::Reflect::get(ms, &JsValue::from_str("readyState"))
        .ok()
        .and_then(|v| v.as_string())
}

fn sb_is_updating(sb: &JsValue) -> bool {
    js_sys::Reflect::get(sb, &JsValue::from_str("updating"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn sb_buffered_ranges(sb: &JsValue) -> Option<TimeRanges> {
    js_sys::Reflect::get(sb, &JsValue::from_str("buffered"))
        .ok()?
        .dyn_into::<TimeRanges>()
        .ok()
}

fn buffered_end_covering(sb: &JsValue, time_secs: f64) -> Option<f64> {
    let ranges = sb_buffered_ranges(sb)?;
    let len = ranges.length();
    for i in 0..len {
        let start = ranges.start(i).ok()?;
        let end = ranges.end(i).ok()?;
        if start <= time_secs + 0.5 && end >= time_secs - 0.1 {
            return Some(end);
        }
    }
    None
}

fn start_range_fetch(
    url: &str,
    range_start: u64,
    range_end: u64,
    signal: Option<&JsValue>,
) -> Result<js_sys::Promise, String> {
    let win = web_sys::window().ok_or_else(|| "window unavailable".to_string())?;
    let fetch_fn = js_sys::Reflect::get(&win, &JsValue::from_str("fetch"))
        .map_err(|_| "window.fetch unavailable".to_string())?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| "window.fetch is not a function".to_string())?;

    let headers = js_sys::Object::new();
    let range_val = format!("bytes={range_start}-{range_end}");
    js_sys::Reflect::set(
        &headers,
        &JsValue::from_str("Range"),
        &JsValue::from_str(&range_val),
    )
    .map_err(|_| "failed to set Range header".to_string())?;

    let init = js_sys::Object::new();
    js_sys::Reflect::set(&init, &JsValue::from_str("method"), &JsValue::from_str("GET"))
        .map_err(|_| "failed to set fetch method".to_string())?;
    js_sys::Reflect::set(&init, &JsValue::from_str("headers"), &headers)
        .map_err(|_| "failed to set fetch headers".to_string())?;
    js_sys::Reflect::set(&init, &JsValue::from_str("mode"), &JsValue::from_str("cors"))
        .map_err(|_| "failed to set fetch mode".to_string())?;
    if let Some(sig) = signal {
        let _ = js_sys::Reflect::set(&init, &JsValue::from_str("signal"), sig);
    }

    fetch_fn
        .call2(&win, &JsValue::from_str(url), &init)
        .map_err(|e| js_err_msg(&e))?
        .dyn_into::<js_sys::Promise>()
        .map_err(|_| "fetch did not return a Promise".to_string())
}

fn new_abort_controller() -> Option<JsValue> {
    let win = web_sys::window()?;
    let ctor = js_sys::Reflect::get(&win, &JsValue::from_str("AbortController"))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    js_sys::Reflect::construct(&ctor, &js_sys::Array::new()).ok()
}

fn abort_controller_signal(ctrl: &JsValue) -> Option<JsValue> {
    js_sys::Reflect::get(ctrl, &JsValue::from_str("signal")).ok()
}

fn abort_controller_abort(ctrl: &JsValue) {
    if let Ok(val) = js_sys::Reflect::get(ctrl, &JsValue::from_str("abort"))
        && let Some(func) = val.dyn_ref::<js_sys::Function>()
    {
        let _ = func.call0(ctrl);
    }
}

fn create_object_url(ms: &JsValue) -> Result<String, String> {
    let win = web_sys::window().ok_or_else(|| "window unavailable".to_string())?;
    let url_ctor = js_sys::Reflect::get(&win, &JsValue::from_str("URL"))
        .map_err(|_| "window.URL unavailable".to_string())?;
    let create_fn = js_sys::Reflect::get(&url_ctor, &JsValue::from_str("createObjectURL"))
        .map_err(|_| "URL.createObjectURL unavailable".to_string())?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| "URL.createObjectURL is not a function".to_string())?;
    create_fn
        .call1(&url_ctor, ms)
        .map_err(|e| js_err_msg(&e))?
        .as_string()
        .ok_or_else(|| "URL.createObjectURL returned non-string".to_string())
}

fn revoke_object_url(url: &str) {
    if let Some(win) = web_sys::window()
        && let Ok(url_ctor) = js_sys::Reflect::get(&win, &JsValue::from_str("URL"))
        && let Ok(val) = js_sys::Reflect::get(&url_ctor, &JsValue::from_str("revokeObjectURL"))
        && let Some(func) = val.dyn_ref::<js_sys::Function>()
    {
        let _ = func.call1(&url_ctor, &JsValue::from_str(url));
    }
}

fn call_method0(target: &JsValue, name: &str) {
    if let Ok(val) = js_sys::Reflect::get(target, &JsValue::from_str(name))
        && let Some(func) = val.dyn_ref::<js_sys::Function>()
    {
        let _ = func.call0(target);
    }
}

fn call_method0_promise(target: &JsValue, name: &str) -> Result<js_sys::Promise, String> {
    let func = js_sys::Reflect::get(target, &JsValue::from_str(name))
        .map_err(|_| format!("{name} unavailable"))?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| format!("{name} is not a function"))?;
    func.call0(target)
        .map_err(|e| js_err_msg(&e))?
        .dyn_into::<js_sys::Promise>()
        .map_err(|_| format!("{name} did not return a Promise"))
}

async fn sleep_or_wake(session: &MseSession, ms: i32) {
    let waiter_id_slot = Cell::new(0u64);
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        waiter_id_slot.set(session.register_pump_waiter(resolve.clone()));
        if let Some(win) = web_sys::window()
            && let Ok(val) = js_sys::Reflect::get(&win, &JsValue::from_str("setTimeout"))
            && let Some(func) = val.dyn_ref::<js_sys::Function>()
        {
            let _ = func.call2(&win, &resolve, &JsValue::from_f64(f64::from(ms)));
        } else {
            let _ = resolve.call0(&JsValue::UNDEFINED);
        }
    });
    let _ = JsFuture::from(promise).await;
    session.remove_pump_waiter(waiter_id_slot.get());
}

fn sleep_ms(ms: i32) -> JsFuture {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        if let Some(win) = web_sys::window()
            && let Ok(val) = js_sys::Reflect::get(&win, &JsValue::from_str("setTimeout"))
            && let Some(func) = val.dyn_ref::<js_sys::Function>()
        {
            let _ = func.call2(&win, &resolve, &JsValue::from_f64(f64::from(ms)));
        } else {
            let _ = resolve.call0(&JsValue::UNDEFINED);
        }
    });
    JsFuture::from(promise)
}

fn target_ahead_buffer_secs() -> f64 {
    let width = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &JsValue::from_str("innerWidth")).ok())
        .and_then(|v| v.as_f64())
        .unwrap_or(1280.0);
    if width <= 820.0 {
        MOBILE_AHEAD_BUFFER_SECS
    } else {
        DESKTOP_AHEAD_BUFFER_SECS
    }
}

fn apply_subtitles(video: &HtmlVideoElement, subtitles: &[SubtitleTrack]) {
    while let Ok(Some(old)) = video.query_selector("track") {
        old.remove();
    }
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    for sub in subtitles {
        let Ok(track) = doc.create_element("track") else {
            continue;
        };
        let _ = track.set_attribute("kind", "subtitles");
        let _ = track.set_attribute("label", &sub.label);
        let _ = track.set_attribute("srclang", sub.language.as_deref().unwrap_or("und"));
        let _ = track.set_attribute("src", &sub.url);
        if sub.is_default {
            let _ = track.set_attribute("default", "");
        }
        let _ = video.append_child(&track);
    }
}

fn js_err_msg(err: &JsValue) -> String {
    if let Some(s) = err.as_string() {
        return s;
    }
    let name = js_sys::Reflect::get(err, &JsValue::from_str("name"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let msg = js_sys::Reflect::get(err, &JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    match (name.is_empty(), msg.is_empty()) {
        (false, false) => format!("{name}: {msg}"),
        (false, true) => name,
        (true, false) => msg,
        (true, true) => "unknown JS error".to_string(),
    }
}
