//! Pure Rust/WASM Web Audio API enhancer.
//!
//! Graph: `AudioContext -> MediaElementAudioSourceNode -> DynamicsCompressorNode -> GainNode -> destination`

use std::cell::RefCell;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{
    AddEventListenerOptions, AudioContext, AudioContextState, DynamicsCompressorNode, GainNode,
    HtmlVideoElement, MediaElementAudioSourceNode,
};

use crate::storage::{load_json_pref, save_json_pref};

const STORAGE_KEY: &str = "velvet_audio_prefs";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AudioPrefs {
    #[serde(default = "default_gain_pct")]
    gain_pct: f64,
    #[serde(default)]
    loudness: bool,
}

fn default_gain_pct() -> f64 {
    100.0
}

impl Default for AudioPrefs {
    fn default() -> Self {
        Self {
            gain_pct: 100.0,
            loudness: false,
        }
    }
}

impl AudioPrefs {
    fn clamped(mut self) -> Self {
        if !self.gain_pct.is_finite() {
            self.gain_pct = 100.0;
        }
        self.gain_pct = self.gain_pct.clamp(0.0, 300.0);
        self
    }

    fn needs_processing(self) -> bool {
        (self.gain_pct - 100.0).abs() > f64::EPSILON || self.loudness
    }
}

fn load_prefs() -> AudioPrefs {
    load_json_pref::<AudioPrefs>(STORAGE_KEY)
        .map(AudioPrefs::clamped)
        .unwrap_or_default()
}

fn save_prefs(prefs: AudioPrefs) {
    save_json_pref(STORAGE_KEY, &prefs);
}

struct AudioGraph {
    ctx: AudioContext,
    _source: MediaElementAudioSourceNode,
    compressor: DynamicsCompressorNode,
    gain: GainNode,
}

struct AudioState {
    video: HtmlVideoElement,
    prefs: AudioPrefs,
    graph: Option<AudioGraph>,
    play_cb: Option<Closure<dyn FnMut()>>,
    pointer_cb: Option<Closure<dyn FnMut()>>,
    vis_cb: Option<Closure<dyn FnMut()>>,
}

impl AudioState {
    fn new(video: HtmlVideoElement) -> Self {
        Self {
            video,
            prefs: load_prefs(),
            graph: None,
            play_cb: None,
            pointer_cb: None,
            vis_cb: None,
        }
    }

    fn ensure_context(&mut self) {
        if self.graph.is_none() && !self.prefs.needs_processing() {
            return;
        }
        if self.graph.is_none() {
            let Ok(ctx) = AudioContext::new() else {
                return;
            };
            let Ok(source) = ctx.create_media_element_source(&self.video) else {
                return;
            };
            let Ok(compressor) = ctx.create_dynamics_compressor() else {
                return;
            };
            let Ok(gain) = ctx.create_gain() else {
                return;
            };
            if source.connect_with_audio_node(&compressor).is_err()
                || compressor.connect_with_audio_node(&gain).is_err()
                || gain.connect_with_audio_node(&ctx.destination()).is_err()
            {
                let _ = ctx.close();
                return;
            }
            self.graph = Some(AudioGraph {
                ctx,
                _source: source,
                compressor,
                gain,
            });
            self.apply_graph();
        }
        if let Some(graph) = &self.graph
            && graph.ctx.state() == AudioContextState::Suspended
        {
            let _ = graph.ctx.resume();
        }
    }

    fn apply_graph(&self) {
        let Some(graph) = &self.graph else {
            return;
        };
        let now = graph.ctx.current_time();
        let _ = graph
            .gain
            .gain()
            .set_target_at_time((self.prefs.gain_pct / 100.0) as f32, now, 0.02);
        if self.prefs.loudness {
            let _ = graph.compressor.threshold().set_target_at_time(-24.0, now, 0.02);
            let _ = graph.compressor.knee().set_target_at_time(20.0, now, 0.02);
            let _ = graph.compressor.ratio().set_target_at_time(8.0, now, 0.02);
            let _ = graph.compressor.attack().set_target_at_time(0.003, now, 0.02);
            let _ = graph.compressor.release().set_target_at_time(0.2, now, 0.02);
        } else {
            let _ = graph.compressor.threshold().set_target_at_time(0.0, now, 0.02);
            let _ = graph.compressor.ratio().set_target_at_time(1.0, now, 0.02);
        }
    }

    fn teardown(&mut self) {
        if let Some(cb) = self.play_cb.take() {
            let _ = self
                .video
                .remove_event_listener_with_callback("play", cb.as_ref().unchecked_ref());
        }
        if let Some(cb) = self.pointer_cb.take()
            && let Some(w) = web_sys::window()
        {
            let _ = w.remove_event_listener_with_callback("pointerdown", cb.as_ref().unchecked_ref());
        }
        if let Some(cb) = self.vis_cb.take()
            && let Some(doc) = web_sys::window().and_then(|w| w.document())
        {
            let _ = doc.remove_event_listener_with_callback("visibilitychange", cb.as_ref().unchecked_ref());
        }
        if let Some(graph) = self.graph.take() {
            let _ = graph.ctx.close();
        }
    }
}

thread_local! {
    static AUDIO: RefCell<Option<Rc<RefCell<AudioState>>>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut AudioState) -> R) -> Option<R> {
    let rc = AUDIO.with(|cell| cell.borrow().clone())?;
    let mut st = rc.borrow_mut();
    Some(f(&mut st))
}

pub fn init(video: &HtmlVideoElement) {
    destroy();
    let state = Rc::new(RefCell::new(AudioState::new(video.clone())));

    let opts = AddEventListenerOptions::new();
    opts.set_passive(true);

    let play_state = Rc::clone(&state);
    let play_cb = Closure::<dyn FnMut()>::new(move || {
        if let Ok(mut st) = play_state.try_borrow_mut()
            && (st.graph.is_some() || st.prefs.needs_processing())
        {
            st.ensure_context();
        }
    });
    let _ = video.add_event_listener_with_callback_and_add_event_listener_options(
        "play",
        play_cb.as_ref().unchecked_ref(),
        &opts,
    );

    let ptr_opts = AddEventListenerOptions::new();
    ptr_opts.set_once(true);
    ptr_opts.set_passive(true);
    let ptr_state = Rc::clone(&state);
    let pointer_cb = Closure::<dyn FnMut()>::new(move || {
        if let Ok(mut st) = ptr_state.try_borrow_mut()
            && (st.graph.is_some() || st.prefs.needs_processing())
        {
            st.ensure_context();
        }
    });
    if let Some(w) = web_sys::window() {
        let _ = w.add_event_listener_with_callback_and_add_event_listener_options(
            "pointerdown",
            pointer_cb.as_ref().unchecked_ref(),
            &ptr_opts,
        );
    }

    let vis_state = Rc::clone(&state);
    let vis_cb = Closure::<dyn FnMut()>::new(move || {
        let hidden = web_sys::window()
            .and_then(|w| w.document())
            .is_some_and(|d| d.hidden());
        if !hidden
            && let Ok(mut st) = vis_state.try_borrow_mut()
            && (st.graph.is_some() || st.prefs.needs_processing())
        {
            st.ensure_context();
        }
    });
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        let _ = doc.add_event_listener_with_callback("visibilitychange", vis_cb.as_ref().unchecked_ref());
    }

    {
        let mut st = state.borrow_mut();
        st.play_cb = Some(play_cb);
        st.pointer_cb = Some(pointer_cb);
        st.vis_cb = Some(vis_cb);
    }

    AUDIO.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });
}

pub fn destroy() {
    let old = AUDIO.with(|cell| cell.borrow_mut().take());
    if let Some(rc) = old {
        rc.borrow_mut().teardown();
    }
}

pub fn set_gain_pct(pct: f64) {
    with_state(|st| {
        let rounded = if pct.is_finite() { pct.round() } else { 100.0 };
        st.prefs.gain_pct = rounded.clamp(0.0, 300.0);
        save_prefs(st.prefs);
        if st.prefs.needs_processing() {
            st.ensure_context();
        }
        st.apply_graph();
    });
}

pub fn set_loudness(enabled: bool) {
    with_state(|st| {
        st.prefs.loudness = enabled;
        save_prefs(st.prefs);
        if st.prefs.needs_processing() {
            st.ensure_context();
        }
        st.apply_graph();
    });
}

pub fn reset() {
    with_state(|st| {
        st.prefs = AudioPrefs::default();
        save_prefs(st.prefs);
        st.apply_graph();
    });
}

pub fn get_gain() -> f64 {
    with_state(|st| st.prefs.gain_pct).unwrap_or(100.0)
}

pub fn get_loudness() -> bool {
    with_state(|st| st.prefs.loudness).unwrap_or(false)
}
