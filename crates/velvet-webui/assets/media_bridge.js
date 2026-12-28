// Minimal JS media-engine bridge for browser-native MSE players (hls.js, mpegts.js, dash.js).
// Audio enhancement and Canvas2D danmaku rendering now live in Rust/WASM (audio.rs, danmaku.rs).
import { MediaPlayer } from '/js/player.js';

let player = null;

window.VelvetBridge = {
  init(videoId) {
    const video = document.getElementById(videoId);
    if (!video) return false;
    player = new MediaPlayer(video);
    return true;
  },
  destroy() {
    player?.detach();
    player = null;
  },
  async attach(url, engineHint, subtitlesJson) {
    if (!player) return;
    let subs = [];
    try { subs = JSON.parse(subtitlesJson || '[]'); } catch { subs = []; }
    await player.attach(url, engineHint || 'native', subs);
  },
  detach() {
    player?.detach();
  },
};
