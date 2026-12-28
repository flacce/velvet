use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = init)]
    pub fn bridge_init(video_id: &str) -> bool;

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = destroy)]
    pub fn bridge_destroy();

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = attach)]
    pub async fn bridge_attach(url: &str, engine_hint: &str, subtitles_json: &str);

    #[wasm_bindgen(js_namespace = ["window", "VelvetBridge"], js_name = detach)]
    pub fn bridge_detach();
}
