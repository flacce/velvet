//! Pure Rust/WASM HiDPI offscreen-sprite Canvas2D danmaku renderer.
//!
//! Eliminates Rust↔JS JSON serialization for loaded and live danmaku streams.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use velvet_common::models::{DanmakuItem, DanmakuMode};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{
    AddEventListenerOptions, CanvasRenderingContext2d, HtmlCanvasElement, HtmlVideoElement,
    ResizeObserver,
};

use crate::storage::{load_json_pref, save_json_pref};

const PREFS_KEY: &str = "velvet_danmaku_prefs";
const FONT_FAMILY: &str = r#""PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans SC", system-ui, sans-serif"#;
const BASE_FONT_SIZE: f64 = 20.0;
const MIN_FONT_SIZE: f64 = 13.0;
const MAX_SPRITES: usize = 256;

fn font_string(size_px: f64) -> String {
    format!("bold {}px {FONT_FAMILY}", size_px.round() as u32)
}

fn compute_layout(width: f64, height: f64) -> (f64, f64, usize) {
    let w = if width > 0.0 { width } else { 640.0 };
    let h = if height > 0.0 { height } else { 360.0 };
    // Scale proportionally to stage height on small screens while capping at desktop size.
    let by_height = (h / 18.0).floor();
    let by_width = (w / 28.0).floor();
    let font_size = by_height.min(by_width).clamp(MIN_FONT_SIZE, BASE_FONT_SIZE);
    let lane_height = (font_size * 1.4).round().max(18.0);
    let max_active = if w < 500.0 {
        22
    } else if w < 820.0 {
        32
    } else {
        45
    };
    (font_size, lane_height, max_active)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct DanmakuPrefs {
    #[serde(default = "default_enabled")]
    enabled: bool,
    #[serde(default = "default_opacity")]
    opacity: f64,
}

fn default_enabled() -> bool {
    true
}

fn default_opacity() -> f64 {
    0.9
}

impl Default for DanmakuPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            opacity: 0.9,
        }
    }
}

impl DanmakuPrefs {
    fn clamped(mut self) -> Self {
        if !self.opacity.is_finite() {
            self.opacity = 0.9;
        }
        self.opacity = self.opacity.clamp(0.1, 1.0);
        self
    }
}

fn load_prefs() -> DanmakuPrefs {
    load_json_pref::<DanmakuPrefs>(PREFS_KEY)
        .map(DanmakuPrefs::clamped)
        .unwrap_or_default()
}

fn save_prefs(prefs: DanmakuPrefs) {
    save_json_pref(PREFS_KEY, &prefs);
}

fn get_dpr() -> f64 {
    web_sys::window()
        .map(|w| w.device_pixel_ratio().clamp(1.0, 3.0))
        .unwrap_or(1.0)
}

fn perf_now() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map(|p| p.now())
        .unwrap_or(0.0)
}

fn lower_bound_time(items: &[DanmakuItem], target: f64) -> usize {
    let mut lo = 0;
    let mut hi = items.len();
    while lo < hi {
        let mid = (lo + hi) >> 1;
        if items[mid].time_secs < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

#[derive(Clone)]
struct Sprite {
    canvas: HtmlCanvasElement,
    width: f64,
    height: f64,
}

fn create_sprite(text: &str, color: &str, dpr: f64, font_size: f64) -> Option<Sprite> {
    let doc = web_sys::window()?.document()?;
    let canvas = doc
        .create_element("canvas")
        .ok()?
        .dyn_into::<HtmlCanvasElement>()
        .ok()?;
    let ctx = canvas
        .get_context("2d")
        .ok()??
        .dyn_into::<CanvasRenderingContext2d>()
        .ok()?;
    let font = font_string(font_size);
    ctx.set_font(&font);
    let pad = (font_size * 0.2).round().max(3.0);
    let measured = ctx
        .measure_text(text)
        .map(|m| m.width())
        .unwrap_or(0.0);
    let logical_w = (measured.ceil() + pad * 2.0).max(1.0);
    let logical_h = (font_size * 1.4).round().max(18.0);
    canvas.set_width((logical_w * dpr).round().max(1.0) as u32);
    canvas.set_height((logical_h * dpr).round().max(1.0) as u32);
    let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
    ctx.set_font(&font);
    ctx.set_text_baseline("top");
    ctx.set_line_width((font_size * 0.15).clamp(2.0, 3.0));
    ctx.set_stroke_style_str("rgba(0,0,0,0.75)");
    let y_off = ((logical_h - font_size) * 0.5).round().max(1.0);
    let _ = ctx.stroke_text(text, pad, y_off);
    ctx.set_fill_style_str(color);
    let _ = ctx.fill_text(text, pad, y_off);
    Some(Sprite {
        canvas,
        width: logical_w,
        height: logical_h,
    })
}

struct ActiveDanmaku {
    sprite: Sprite,
    mode: DanmakuMode,
    lane: usize,
    born: f64,
    dur: f64,
}

struct DanmakuState {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    video: HtmlVideoElement,
    items: Vec<DanmakuItem>,
    active: Vec<ActiveDanmaku>,
    lanes: Vec<f64>,
    cursor: usize,
    raf_id: Option<i32>,
    running: bool,
    clock_ms: f64,
    last_tick_ms: f64,
    last_video_time: f64,
    width: f64,
    height: f64,
    dpr: f64,
    font_size: f64,
    lane_height: f64,
    max_active: usize,
    prefs: DanmakuPrefs,
    sprite_cache: HashMap<String, Sprite>,
    sprite_order: VecDeque<String>,
    ro: Option<ResizeObserver>,
    _ro_cb: Option<Closure<dyn FnMut(js_sys::Array)>>,
    raf_cb: Option<Closure<dyn FnMut(f64)>>,
    play_cb: Option<Closure<dyn FnMut()>>,
    pause_cb: Option<Closure<dyn FnMut()>>,
    seeked_cb: Option<Closure<dyn FnMut()>>,
}

impl DanmakuState {
    fn sync_size(&mut self) {
        let rect = self.canvas.get_bounding_client_rect();
        let w = rect.width().round().max(0.0);
        let h = rect.height().round().max(0.0);
        let dpr = get_dpr();
        let pw = (w * dpr).round() as u32;
        let ph = (h * dpr).round() as u32;
        let (font_size, lane_height, max_active) = compute_layout(w, h);
        if (dpr - self.dpr).abs() > f64::EPSILON || (font_size - self.font_size).abs() > f64::EPSILON {
            self.dpr = dpr;
            self.font_size = font_size;
            self.sprite_cache.clear();
            self.sprite_order.clear();
        }
        self.lane_height = lane_height;
        self.max_active = max_active;
        if pw > 0 && ph > 0 && (self.canvas.width() != pw || self.canvas.height() != ph) {
            self.canvas.set_width(pw);
            self.canvas.set_height(ph);
        }
        let _ = self.ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
        self.width = w;
        self.height = h;
    }

    fn clear_canvas(&mut self) {
        self.active.clear();
        self.lanes.clear();
        self.ctx.clear_rect(0.0, 0.0, self.width, self.height);
    }

    fn sleep(&mut self) {
        if let Some(id) = self.raf_id.take()
            && let Some(w) = web_sys::window()
        {
            let _ = w.cancel_animation_frame(id);
        }
    }

    fn get_sprite(&mut self, text: &str, color: &str) -> Option<Sprite> {
        let key = format!("{color}\0{text}");
        if let Some(sprite) = self.sprite_cache.get(&key) {
            return Some(sprite.clone());
        }
        if self.sprite_cache.len() >= MAX_SPRITES
            && let Some(oldest) = self.sprite_order.pop_front()
        {
            self.sprite_cache.remove(&oldest);
        }
        let sprite = create_sprite(text, color, self.dpr, self.font_size)?;
        self.sprite_cache.insert(key.clone(), sprite.clone());
        self.sprite_order.push_back(key);
        Some(sprite)
    }

    fn spawn(&mut self, text: &str, color: &str, mode: DanmakuMode, force: bool) {
        if !self.prefs.enabled {
            return;
        }
        if !force && self.active.len() >= self.max_active {
            return;
        }
        let h = if self.height > 0.0 { self.height } else { 360.0 };
        let lane_height = self.lane_height.max(18.0);
        let lane_count = ((h * 0.8) / lane_height).floor().max(4.0) as usize;
        if self.lanes.len() < lane_count {
            self.lanes.resize(lane_count, 0.0);
        }
        let mut lane = 0;
        for i in 0..lane_count {
            if self.lanes[i] <= self.clock_ms {
                lane = i;
                break;
            }
            if self.lanes[i] < self.lanes[lane] {
                lane = i;
            }
        }
        self.lanes[lane] = self.clock_ms + 1800.0;
        let color = if color.is_empty() { "#ffffff" } else { color };
        let Some(sprite) = self.get_sprite(text, color) else {
            return;
        };
        let dur = match mode {
            DanmakuMode::Scroll => 6500.0,
            DanmakuMode::Top | DanmakuMode::Bottom => 4000.0,
        };
        self.active.push(ActiveDanmaku {
            sprite,
            mode,
            lane,
            born: self.clock_ms,
            dur,
        });
    }

    fn draw(&mut self) {
        let w = if self.width > 0.0 {
            self.width
        } else {
            self.canvas.width() as f64
        };
        let h = if self.height > 0.0 {
            self.height
        } else {
            self.canvas.height() as f64
        };
        self.ctx.clear_rect(0.0, 0.0, w, h);
        if !self.prefs.enabled || w <= 0.0 || h <= 0.0 {
            return;
        }

        let cur = self.video.current_time();
        let cur = if cur.is_finite() { cur.max(0.0) } else { 0.0 };
        if self.last_video_time < 0.0
            || cur < self.last_video_time
            || cur - self.last_video_time > 2.0
        {
            self.cursor = lower_bound_time(&self.items, cur);
        } else {
            let start = self.cursor;
            let mut end = start;
            while end < self.items.len() && self.items[end].time_secs <= cur {
                end += 1;
            }
            self.cursor = end;
            for idx in start..end {
                let text = self.items[idx].text.clone();
                let color = self.items[idx].color.clone();
                let mode = self.items[idx].mode;
                self.spawn(&text, &color, mode, false);
            }
        }
        self.last_video_time = cur;

        self.ctx.save();
        self.ctx.set_global_alpha(self.prefs.opacity);
        let clock_ms = self.clock_ms;
        let lane_height = self.lane_height.max(18.0);
        let ctx = &self.ctx;
        self.active.retain(|d| {
            let p = (clock_ms - d.born) / d.dur;
            if p >= 1.0 {
                return false;
            }
            let sw = d.sprite.width;
            let sh = d.sprite.height;
            let x = match d.mode {
                DanmakuMode::Scroll => w - p * (w + sw),
                DanmakuMode::Top | DanmakuMode::Bottom => (w - sw) / 2.0,
            };
            let y = 6.0 + (d.lane as f64) * lane_height;
            let _ = ctx.draw_image_with_html_canvas_element_and_dw_and_dh(
                &d.sprite.canvas,
                x,
                y,
                sw,
                sh,
            );
            true
        });
        self.ctx.restore();
    }

    fn schedule_raf(&mut self) {
        if !self.running || !self.prefs.enabled || self.raf_id.is_some() {
            return;
        }
        let Some(w) = web_sys::window() else {
            return;
        };
        let Some(cb) = self.raf_cb.as_ref() else {
            return;
        };
        if let Ok(id) = w.request_animation_frame(cb.as_ref().unchecked_ref()) {
            self.raf_id = Some(id);
        }
    }

    fn wake(&mut self) {
        if !self.running || !self.prefs.enabled || self.raf_id.is_some() {
            return;
        }
        self.last_tick_ms = perf_now();
        self.schedule_raf();
    }

    fn teardown(&mut self) {
        self.running = false;
        self.sleep();
        self.clear_canvas();
        if let Some(ro) = self.ro.take() {
            ro.disconnect();
        }
        if let Some(cb) = self.play_cb.take() {
            let _ = self
                .video
                .remove_event_listener_with_callback("play", cb.as_ref().unchecked_ref());
            let _ = self
                .video
                .remove_event_listener_with_callback("playing", cb.as_ref().unchecked_ref());
        }
        if let Some(cb) = self.pause_cb.take() {
            let _ = self
                .video
                .remove_event_listener_with_callback("pause", cb.as_ref().unchecked_ref());
            let _ = self
                .video
                .remove_event_listener_with_callback("ended", cb.as_ref().unchecked_ref());
        }
        if let Some(cb) = self.seeked_cb.take() {
            let _ = self
                .video
                .remove_event_listener_with_callback("seeked", cb.as_ref().unchecked_ref());
        }
        self.raf_cb = None;
        self._ro_cb = None;
    }
}

thread_local! {
    static DANMAKU: RefCell<Option<Rc<RefCell<DanmakuState>>>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut DanmakuState) -> R) -> Option<R> {
    let rc = DANMAKU.with(|cell| cell.borrow().clone())?;
    let mut st = rc.borrow_mut();
    Some(f(&mut st))
}

pub fn init(canvas: &HtmlCanvasElement, video: &HtmlVideoElement) {
    destroy();
    let Ok(Some(ctx_obj)) = canvas.get_context("2d") else {
        return;
    };
    let Ok(ctx) = ctx_obj.dyn_into::<CanvasRenderingContext2d>() else {
        return;
    };

    let state = Rc::new(RefCell::new(DanmakuState {
        canvas: canvas.clone(),
        ctx,
        video: video.clone(),
        items: Vec::new(),
        active: Vec::new(),
        lanes: Vec::new(),
        cursor: 0,
        raf_id: None,
        running: true,
        clock_ms: 0.0,
        last_tick_ms: 0.0,
        last_video_time: -1.0,
        width: 0.0,
        height: 0.0,
        dpr: get_dpr(),
        font_size: BASE_FONT_SIZE,
        lane_height: 28.0,
        max_active: 45,
        prefs: load_prefs(),
        sprite_cache: HashMap::new(),
        sprite_order: VecDeque::new(),
        ro: None,
        _ro_cb: None,
        raf_cb: None,
        play_cb: None,
        pause_cb: None,
        seeked_cb: None,
    }));

    state.borrow_mut().sync_size();

    let ro_state = Rc::clone(&state);
    let ro_cb = Closure::<dyn FnMut(js_sys::Array)>::new(move |_entries| {
        if let Ok(mut st) = ro_state.try_borrow_mut() {
            st.sync_size();
        }
    });
    let ro = ResizeObserver::new(ro_cb.as_ref().unchecked_ref()).ok();
    if let Some(observer) = &ro {
        observer.observe(canvas);
    }

    let raf_state = Rc::clone(&state);
    let raf_cb = Closure::<dyn FnMut(f64)>::new(move |now: f64| {
        let mut st = match raf_state.try_borrow_mut() {
            Ok(s) => s,
            Err(_) => return,
        };
        st.raf_id = None;
        if !st.running || !st.prefs.enabled {
            return;
        }
        let dt = (now - st.last_tick_ms).clamp(0.0, 100.0);
        st.last_tick_ms = now;
        let paused = st.video.paused();
        let ended = st.video.ended();
        if !paused && !ended {
            st.clock_ms += dt;
        }
        st.draw();
        if !paused && !ended {
            st.schedule_raf();
        }
    });

    let opts = AddEventListenerOptions::new();
    opts.set_passive(true);

    let play_state = Rc::clone(&state);
    let play_cb = Closure::<dyn FnMut()>::new(move || {
        if let Ok(mut st) = play_state.try_borrow_mut() {
            st.wake();
        }
    });
    let _ = video.add_event_listener_with_callback_and_add_event_listener_options(
        "play",
        play_cb.as_ref().unchecked_ref(),
        &opts,
    );
    let _ = video.add_event_listener_with_callback_and_add_event_listener_options(
        "playing",
        play_cb.as_ref().unchecked_ref(),
        &opts,
    );

    let pause_state = Rc::clone(&state);
    let pause_cb = Closure::<dyn FnMut()>::new(move || {
        if let Ok(mut st) = pause_state.try_borrow_mut() {
            st.sleep();
        }
    });
    let _ = video.add_event_listener_with_callback_and_add_event_listener_options(
        "pause",
        pause_cb.as_ref().unchecked_ref(),
        &opts,
    );
    let _ = video.add_event_listener_with_callback_and_add_event_listener_options(
        "ended",
        pause_cb.as_ref().unchecked_ref(),
        &opts,
    );

    let seek_state = Rc::clone(&state);
    let seeked_cb = Closure::<dyn FnMut()>::new(move || {
        if let Ok(mut st) = seek_state.try_borrow_mut() {
            let cur = st.video.current_time();
            let cur = if cur.is_finite() { cur.max(0.0) } else { 0.0 };
            st.cursor = lower_bound_time(&st.items, cur);
            st.last_video_time = cur;
            st.clear_canvas();
            if !st.video.paused() {
                st.wake();
            }
        }
    });
    let _ = video.add_event_listener_with_callback_and_add_event_listener_options(
        "seeked",
        seeked_cb.as_ref().unchecked_ref(),
        &opts,
    );

    {
        let mut st = state.borrow_mut();
        st.ro = ro;
        st._ro_cb = Some(ro_cb);
        st.raf_cb = Some(raf_cb);
        st.play_cb = Some(play_cb);
        st.pause_cb = Some(pause_cb);
        st.seeked_cb = Some(seeked_cb);
        if st.prefs.enabled && (!st.video.paused() || !st.active.is_empty()) {
            st.wake();
        }
    }

    DANMAKU.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });
}

pub fn destroy() {
    let old = DANMAKU.with(|cell| cell.borrow_mut().take());
    if let Some(rc) = old {
        rc.borrow_mut().teardown();
    }
}

pub fn load(mut items: Vec<DanmakuItem>) {
    items.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    with_state(|st| {
        st.items = items;
        st.sprite_cache.clear();
        st.sprite_order.clear();
        st.clear_canvas();
        let cur = st.video.current_time();
        let cur = if cur.is_finite() { cur.max(0.0) } else { 0.0 };
        st.cursor = lower_bound_time(&st.items, cur);
        st.last_video_time = cur;
        if st.running && st.prefs.enabled && !st.video.paused() {
            st.wake();
        }
    });
}

pub fn push_live(item: DanmakuItem) {
    with_state(|st| {
        let idx = lower_bound_time(&st.items, item.time_secs);
        let text = item.text.clone();
        let color = item.color.clone();
        let mode = item.mode;
        st.items.insert(idx, item);
        if idx <= st.cursor {
            st.cursor += 1;
        }
        st.spawn(&text, &color, mode, true);
        if st.running && st.prefs.enabled {
            st.wake();
        }
    });
}

pub fn set_enabled(enabled: bool) {
    with_state(|st| {
        st.prefs.enabled = enabled;
        save_prefs(st.prefs);
        if !enabled {
            st.sleep();
            st.clear_canvas();
        } else if st.running && (!st.video.paused() || !st.active.is_empty()) {
            st.wake();
        }
    });
}

pub fn set_opacity(opacity: f64) {
    with_state(|st| {
        st.prefs.opacity = if opacity.is_finite() {
            opacity.clamp(0.1, 1.0)
        } else {
            0.9
        };
        save_prefs(st.prefs);
    });
}

pub fn get_enabled() -> bool {
    with_state(|st| st.prefs.enabled).unwrap_or(true)
}

pub fn get_opacity() -> f64 {
    with_state(|st| st.prefs.opacity).unwrap_or(0.9)
}
