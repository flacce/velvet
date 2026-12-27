use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = init)]
    pub fn bridge_init(video_id: &str, canvas_id: &str) -> bool;

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = destroy)]
    pub fn bridge_destroy();

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = attach)]
    pub async fn bridge_attach(url: &str, engine_hint: &str, subtitles_json: &str);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = detach)]
    pub fn bridge_detach();

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = danmakuLoad)]
    pub fn bridge_danmaku_load(items_json: &str);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = danmakuPushLive)]
    pub fn bridge_danmaku_push_live(item_json: &str);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = danmakuSetEnabled)]
    pub fn bridge_danmaku_set_enabled(enabled: bool);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = danmakuSetOpacity)]
    pub fn bridge_danmaku_set_opacity(opacity: f64);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = danmakuGetEnabled)]
    pub fn bridge_danmaku_get_enabled() -> bool;

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = danmakuGetOpacity)]
    pub fn bridge_danmaku_get_opacity() -> f64;

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = audioSetGain)]
    pub fn bridge_audio_set_gain(pct: f64);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = audioSetLoudness)]
    pub fn bridge_audio_set_loudness(enabled: bool);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = audioReset)]
    pub fn bridge_audio_reset();

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = audioGetGain)]
    pub fn bridge_audio_get_gain() -> f64;

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = audioGetLoudness)]
    pub fn bridge_audio_get_loudness() -> bool;
}
