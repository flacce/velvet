//! Pure-Rust media player bridge replacing the legacy `media_bridge.js` / `js/player.js`.
//! Handles subtitle `<track>` injection, lazy loading of vendored `hls.js` / `mpegts.js` /
//! `dash.js` fallback engines, and generational detach cancellation directly in WASM.

use std::cell::RefCell;
use std::collections::HashSet;

use js_sys::{Function, Object, Promise, Reflect};
use serde::Deserialize;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Element, HtmlVideoElement};

#[derive(Default)]
struct BridgeState {
    video_id: Option<String>,
    hls: Option<JsValue>,
    mpegts: Option<JsValue>,
    dash: Option<JsValue>,
    attach_gen: u64,
    loaded_scripts: HashSet<String>,
}

thread_local! {
    static STATE: RefCell<BridgeState> = RefCell::new(BridgeState::default());
}

#[derive(Debug, Deserialize)]
struct SubTrack {
    #[serde(default)]
    label: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    is_default: bool,
}

fn get_video_el() -> Option<HtmlVideoElement> {
    let vid = STATE.with(|s| s.borrow().video_id.clone())?;
    web_sys::window()?
        .document()?
        .get_element_by_id(&vid)?
        .dyn_into::<HtmlVideoElement>()
        .ok()
}

fn call_method0(target: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    let func = Reflect::get(target, &JsValue::from_str(name))?
        .dyn_into::<Function>()?;
    func.call0(target)
}

fn call_method1(target: &JsValue, name: &str, arg0: &JsValue) -> Result<JsValue, JsValue> {
    let func = Reflect::get(target, &JsValue::from_str(name))?
        .dyn_into::<Function>()?;
    func.call1(target, arg0)
}

fn call_method2(
    target: &JsValue,
    name: &str,
    arg0: &JsValue,
    arg1: &JsValue,
) -> Result<JsValue, JsValue> {
    let func = Reflect::get(target, &JsValue::from_str(name))?
        .dyn_into::<Function>()?;
    func.call2(target, arg0, arg1)
}

fn call_method3(
    target: &JsValue,
    name: &str,
    arg0: &JsValue,
    arg1: &JsValue,
    arg2: &JsValue,
) -> Result<JsValue, JsValue> {
    let func = Reflect::get(target, &JsValue::from_str(name))?
        .dyn_into::<Function>()?;
    func.call3(target, arg0, arg1, arg2)
}

fn is_supported(global: &JsValue) -> bool {
    call_method0(global, "isSupported")
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

async fn load_vendor(src: &str) -> Result<(), String> {
    if STATE.with(|s| s.borrow().loaded_scripts.contains(src)) {
        return Ok(());
    }
    let window = web_sys::window().ok_or_else(|| "no window".to_string())?;
    let doc = window.document().ok_or_else(|| "no document".to_string())?;
    let head = doc.head().ok_or_else(|| "no <head>".to_string())?;
    let script: Element = doc
        .create_element("script")
        .map_err(|e| format!("{e:?}"))?;
    script
        .set_attribute("src", src)
        .map_err(|e| format!("{e:?}"))?;
    let _ = script.set_attribute("async", "true");

    let src_owned = src.to_string();
    let promise = Promise::new(&mut |resolve, reject| {
        let on_load = Closure::once_into_js(move || {
            let _ = resolve.call0(&JsValue::UNDEFINED);
        });
        let err_msg = format!("Failed to load {src_owned}");
        let on_err = Closure::once_into_js(move || {
            let _ = reject.call1(&JsValue::UNDEFINED, &JsValue::from_str(&err_msg));
        });
        let _ = Reflect::set(&script, &JsValue::from_str("onload"), &on_load);
        let _ = Reflect::set(&script, &JsValue::from_str("onerror"), &on_err);
        let _ = head.append_child(&script);
    });

    JsFuture::from(promise)
        .await
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("Failed to load {src}")))?;

    STATE.with(|s| {
        s.borrow_mut().loaded_scripts.insert(src.to_string());
    });
    Ok(())
}

fn apply_subtitles(video: &HtmlVideoElement, subtitles_json: &str) {
    while let Ok(Some(node)) = video.query_selector("track") {
        if let Some(parent) = node.parent_node() {
            let _ = parent.remove_child(&node);
        } else {
            break;
        }
    }
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let subs: Vec<SubTrack> = serde_json::from_str(subtitles_json).unwrap_or_default();
    for sub in subs {
        if sub.url.is_empty() {
            continue;
        }
        if let Ok(track) = doc.create_element("track") {
            let _ = track.set_attribute("kind", "subtitles");
            let label = if sub.label.is_empty() {
                "Subtitle"
            } else {
                sub.label.as_str()
            };
            let lang = if sub.language.is_empty() {
                "und"
            } else {
                sub.language.as_str()
            };
            let _ = track.set_attribute("label", label);
            let _ = track.set_attribute("srclang", lang);
            let _ = track.set_attribute("src", &sub.url);
            if sub.is_default {
                let _ = track.set_attribute("default", "");
            }
            let _ = video.append_child(&track);
        }
    }
}

fn detach_inner(internal: bool) {
    let (hls, mpegts, dash) = STATE.with(|s| {
        let mut st = s.borrow_mut();
        if !internal {
            st.attach_gen = st.attach_gen.wrapping_add(1);
        }
        (st.hls.take(), st.mpegts.take(), st.dash.take())
    });
    if let Some(h) = hls {
        let _ = call_method0(&h, "destroy");
    }
    if let Some(m) = mpegts {
        let _ = call_method0(&m, "destroy");
    }
    if let Some(d) = dash {
        let _ = call_method0(&d, "reset");
    }
    if let Some(video) = get_video_el() {
        let _ = video.remove_attribute("src");
        video.load();
    }
}

pub fn bridge_init(video_id: &str) -> bool {
    let exists = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(video_id))
        .is_some();
    if exists {
        STATE.with(|s| {
            s.borrow_mut().video_id = Some(video_id.to_string());
        });
    }
    exists
}

pub fn bridge_destroy() {
    detach_inner(false);
    STATE.with(|s| {
        s.borrow_mut().video_id = None;
    });
}

pub fn bridge_detach() {
    detach_inner(false);
}

pub async fn bridge_attach(url: &str, engine_hint: &str, subtitles_json: &str) {
    let cur_gen = STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.attach_gen = st.attach_gen.wrapping_add(1);
        st.attach_gen
    });
    detach_inner(true);

    let Some(video) = get_video_el() else {
        return;
    };
    apply_subtitles(&video, subtitles_json);

    let window_js: JsValue = match web_sys::window() {
        Some(w) => w.into(),
        None => return,
    };

    if engine_hint == "hls_js" {
        if !video.can_play_type("application/vnd.apple.mpegurl").is_empty() {
            video.set_src(url);
            return;
        }
        if load_vendor("/vendor/hls-1.7.4.min.js").await.is_ok() {
            if STATE.with(|s| s.borrow().attach_gen != cur_gen) {
                return;
            }
            if let Ok(hls_ctor) = Reflect::get(&window_js, &JsValue::from_str("Hls"))
                && is_supported(&hls_ctor)
                && let Some(ctor_fn) = hls_ctor.dyn_ref::<Function>()
            {
                let cfg = Object::new();
                let _ = Reflect::set(&cfg, &JsValue::from_str("enableWorker"), &JsValue::TRUE);
                if let Ok(instance) = Reflect::construct(ctor_fn, &js_sys::Array::of1(&cfg)) {
                    let _ = call_method1(&instance, "loadSource", &JsValue::from_str(url));
                    let _ = call_method1(&instance, "attachMedia", video.as_ref());
                    STATE.with(|s| s.borrow_mut().hls = Some(instance));
                    return;
                }
            }
        }
    }

    if engine_hint == "mpegts_js" && load_vendor("/vendor/mpegts-1.8.2.js").await.is_ok() {
        if STATE.with(|s| s.borrow().attach_gen != cur_gen) {
            return;
        }
        if let Ok(mpegts) = Reflect::get(&window_js, &JsValue::from_str("mpegts"))
            && is_supported(&mpegts)
        {
            let kind = if url.to_ascii_lowercase().contains(".flv") {
                "flv"
            } else {
                "mpegts"
            };
            let cfg = Object::new();
            let _ = Reflect::set(&cfg, &JsValue::from_str("type"), &JsValue::from_str(kind));
            let _ = Reflect::set(&cfg, &JsValue::from_str("url"), &JsValue::from_str(url));
            let _ = Reflect::set(&cfg, &JsValue::from_str("isLive"), &JsValue::FALSE);
            if let Ok(player) = call_method1(&mpegts, "createPlayer", cfg.as_ref()) {
                let _ = call_method1(&player, "attachMediaElement", video.as_ref());
                let _ = call_method0(&player, "load");
                STATE.with(|s| s.borrow_mut().mpegts = Some(player));
                return;
            }
        }
    }

    if engine_hint == "dash_js" && load_vendor("/vendor/dash-5.3.0.min.js").await.is_ok() {
        if STATE.with(|s| s.borrow().attach_gen != cur_gen) {
            return;
        }
        if let Ok(dashjs) = Reflect::get(&window_js, &JsValue::from_str("dashjs"))
            && let Ok(mp) = call_method0(&dashjs, "MediaPlayer")
            && let Ok(player) = call_method0(&mp, "create")
        {
            let auto_switch = Object::new();
            let _ = Reflect::set(&auto_switch, &JsValue::from_str("video"), &JsValue::TRUE);
            let _ = Reflect::set(&auto_switch, &JsValue::from_str("audio"), &JsValue::TRUE);
            let abr = Object::new();
            let _ = Reflect::set(&abr, &JsValue::from_str("autoSwitchBitrate"), auto_switch.as_ref());
            let _ = Reflect::set(
                &abr,
                &JsValue::from_str("usePixelRatioInLimitBitrateByPortal"),
                &JsValue::TRUE,
            );
            let buffer = Object::new();
            let _ = Reflect::set(&buffer, &JsValue::from_str("fastSwitchEnabled"), &JsValue::TRUE);
            let _ = Reflect::set(
                &buffer,
                &JsValue::from_str("bufferTimeAtTopQuality"),
                &JsValue::from_f64(20.0),
            );
            let streaming = Object::new();
            let _ = Reflect::set(&streaming, &JsValue::from_str("abr"), abr.as_ref());
            let _ = Reflect::set(&streaming, &JsValue::from_str("buffer"), buffer.as_ref());
            let settings = Object::new();
            let _ = Reflect::set(&settings, &JsValue::from_str("streaming"), streaming.as_ref());
            let _ = call_method1(&player, "updateSettings", settings.as_ref());

            if let Ok(events) = Reflect::get(&mp, &JsValue::from_str("events"))
                && let Ok(err_ev) = Reflect::get(&events, &JsValue::from_str("ERROR"))
                && err_ev.is_string()
            {
                let video_for_err = video.clone();
                let on_err = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
                    let detail = Reflect::get(&ev, &JsValue::from_str("error"))
                        .ok()
                        .and_then(|e| Reflect::get(&e, &JsValue::from_str("message")).ok())
                        .and_then(|v| v.as_string())
                        .or_else(|| {
                            Reflect::get(&ev, &JsValue::from_str("event"))
                                .ok()
                                .and_then(|e| Reflect::get(&e, &JsValue::from_str("message")).ok())
                                .and_then(|v| v.as_string())
                        })
                        .or_else(|| {
                            Reflect::get(&ev, &JsValue::from_str("type"))
                                .ok()
                                .and_then(|v| v.as_string())
                        })
                        .unwrap_or_else(|| "dash.js playback error".to_string());
                    let init = Object::new();
                    let _ = Reflect::set(&init, &JsValue::from_str("detail"), &JsValue::from_str(&detail));
                    if let Some(win) = web_sys::window()
                        && let Ok(ce_ctor) = Reflect::get(win.as_ref(), &JsValue::from_str("CustomEvent"))
                        && let Some(ctor_fn) = ce_ctor.dyn_ref::<Function>()
                        && let Ok(ce) = Reflect::construct(
                            ctor_fn,
                            &js_sys::Array::of2(&JsValue::from_str("velvet-player-error"), init.as_ref()),
                        )
                    {
                        let _ = call_method1(video_for_err.as_ref(), "dispatchEvent", &ce);
                    }
                });
                let _ = call_method2(&player, "on", &err_ev, on_err.as_ref().unchecked_ref());
                on_err.forget();
            }

            let _ = call_method3(
                &player,
                "initialize",
                video.as_ref(),
                &JsValue::from_str(url),
                &JsValue::FALSE,
            );
            STATE.with(|s| s.borrow_mut().dash = Some(player));
            return;
        }
    }

    if STATE.with(|s| s.borrow().attach_gen == cur_gen) {
        video.set_src(url);
    }
}
