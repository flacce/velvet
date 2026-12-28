use web_sys::{Storage, Window};

pub const TOKEN_KEY: &str = "velvet_token";
pub const LANG_KEY: &str = "velvet_lang";
pub const QN_KEY: &str = "velvet_bili_qn";
pub const CDN_KEY: &str = "velvet_bili_cdn";
pub const VOL_KEY: &str = "velvet_volume";
pub const THEATER_KEY: &str = "velvet_theater";
pub const BILI_BROWSE_PID_KEY: &str = "velvet_bili_browse_pid";
pub const BILI_PLAY_PID_KEY: &str = "velvet_bili_play_pid";
pub const SKIP_SPONSOR_KEY: &str = "velvet_skip_sponsor";

pub fn window() -> Option<Window> {
    web_sys::window()
}

pub fn local_storage() -> Option<Storage> {
    window()?.local_storage().ok().flatten()
}

pub fn get_str(key: &str) -> Option<String> {
    local_storage()?.get_item(key).ok().flatten().filter(|s| !s.is_empty())
}

pub fn set_str(key: &str, val: &str) {
    if let Some(st) = local_storage() {
        let _ = st.set_item(key, val);
    }
}

pub fn remove_key(key: &str) {
    if let Some(st) = local_storage() {
        let _ = st.remove_item(key);
    }
}

pub fn load_json_pref<T: serde::de::DeserializeOwned>(key: &str) -> Option<T> {
    let raw = get_str(key)?;
    serde_json::from_str::<T>(&raw).ok()
}

pub fn save_json_pref<T: serde::Serialize>(key: &str, value: &T) {
    if let Ok(json) = serde_json::to_string(value) {
        set_str(key, &json);
    }
}

pub fn get_token() -> String {
    get_str(TOKEN_KEY).unwrap_or_default()
}

pub fn set_token(token: Option<&str>) {
    match token {
        Some(t) if !t.is_empty() => set_str(TOKEN_KEY, t),
        _ => remove_key(TOKEN_KEY),
    }
}

pub fn format_time(secs: f64) -> String {
    let total = if secs.is_finite() && secs > 0.0 {
        secs.floor() as u64
    } else {
        0
    };
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

pub fn current_pathname() -> String {
    window()
        .and_then(|w| w.location().pathname().ok())
        .unwrap_or_else(|| "/".to_string())
}

pub fn push_path(path: &str) {
    if let Some(history) = window().and_then(|w| w.history().ok()) {
        let _ = history.push_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(path));
    }
}

pub fn ws_url_for_room(room_id: &str) -> String {
    let Some(loc) = window().map(|w| w.location()) else {
        return String::new();
    };
    let proto = loc
        .protocol()
        .map(|p| if p == "https:" { "wss:" } else { "ws:" })
        .unwrap_or("ws:");
    let host = loc.host().unwrap_or_default();
    let token = js_sys::encode_uri_component(&get_token());
    let room = js_sys::encode_uri_component(room_id);
    format!("{proto}//{host}/api/rooms/{room}/ws?token={token}")
}

pub fn sse_url_for_room(room_id: &str) -> String {
    let token = js_sys::encode_uri_component(&get_token());
    let room = js_sys::encode_uri_component(room_id);
    format!("/api/rooms/{room}/events?token={token}")
}
