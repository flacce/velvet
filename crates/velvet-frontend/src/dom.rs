//! Browser DOM & capability helpers centralized via `js_sys::Reflect` to avoid
//! fragile `web-sys` feature gaps across browsers and targets.

use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, HtmlVideoElement};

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

/// Attempts native element fullscreen on `element_id`.
/// Returns `true` if native fullscreen was entered/exited, or `false` if unsupported
/// so the caller can fall back to CSS web-fullscreen (e.g., iOS Safari).
pub fn try_request_element_fullscreen(element_id: &str) -> bool {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    let Some(el) = doc.get_element_by_id(element_id) else {
        return false;
    };
    let fs_enabled = js_sys::Reflect::get(&doc, &"fullscreenEnabled".into())
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let has_req = js_sys::Reflect::get(&el, &"requestFullscreen".into())
        .ok()
        .is_some_and(|v| v.is_function());
    fs_enabled && has_req && el.request_fullscreen().is_ok()
}

/// Returns `true` when the video element exposes iOS Safari's `webkitEnterFullscreen` API.
/// Always returns `false` on Android Chrome and standard desktop browsers.
pub fn supports_webkit_video_fullscreen(video_id: &str) -> bool {
    let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(video_id))
    else {
        return false;
    };
    js_sys::Reflect::get(&el, &"webkitEnterFullscreen".into())
        .ok()
        .is_some_and(|v| v.is_function())
}

/// Invokes iOS Safari's native `<video>` fullscreen synchronously inside a user gesture.
pub fn try_webkit_video_fullscreen(video_id: &str) -> bool {
    let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(video_id))
    else {
        return false;
    };
    let Ok(func_val) = js_sys::Reflect::get(&el, &"webkitEnterFullscreen".into()) else {
        return false;
    };
    let Some(func) = func_val.dyn_ref::<js_sys::Function>() else {
        return false;
    };
    func.call0(&el).is_ok()
}

pub fn toggle_picture_in_picture(video: &HtmlVideoElement) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let pip_el = js_sys::Reflect::get(&doc, &"pictureInPictureElement".into())
        .ok()
        .filter(|v| !v.is_null() && !v.is_undefined());
    if pip_el.is_some() {
        if let Ok(exit_fn) = js_sys::Reflect::get(&doc, &"exitPictureInPicture".into())
            && let Some(f) = exit_fn.dyn_ref::<js_sys::Function>()
        {
            let _ = f.call0(&doc);
        }
    } else if let Ok(req_fn) = js_sys::Reflect::get(video, &"requestPictureInPicture".into())
        && let Some(f) = req_fn.dyn_ref::<js_sys::Function>()
    {
        let _ = f.call0(video);
    }
}

pub fn focus_by_id(id: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|el| el.dyn_into::<HtmlElement>().ok())
    {
        let _ = el.focus();
    }
}
