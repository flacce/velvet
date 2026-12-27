// Minimal JS media-engine bridge for browser-native players (hls.js, mpegts.js, dash.js),
// offscreen-sprite Canvas2D danmaku renderer, and lazy Web Audio enhancer.
import { AudioEnhancer } from '/js/audio.js';
import { DanmakuRenderer } from '/js/danmaku.js';
import { MediaPlayer } from '/js/player.js';

let player = null;
let audio = null;
let danmaku = null;

window.VelvetBridge = {
  init(videoId, canvasId) {
    const video = document.getElementById(videoId);
    const canvas = document.getElementById(canvasId);
    if (!video) return false;
    player = new MediaPlayer(video);
    audio = new AudioEnhancer(video);
    audio.bindGestureResume();
    if (canvas) {
      danmaku = new DanmakuRenderer(canvas, video);
      danmaku.start();
    }
    return true;
  },
  destroy() {
    danmaku?.stop();
    danmaku = null;
    player?.detach();
    player = null;
    audio?.destroy();
    audio = null;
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
  danmakuLoad(itemsJson) {
    if (!danmaku) return;
    try { danmaku.load(JSON.parse(itemsJson || '[]')); } catch { danmaku.load([]); }
  },
  danmakuPushLive(itemJson) {
    if (!danmaku) return;
    try { danmaku.pushLive(JSON.parse(itemJson)); } catch { /* ignore */ }
  },
  danmakuSetEnabled(enabled) {
    danmaku?.setEnabled(Boolean(enabled));
  },
  danmakuSetOpacity(opacity) {
    danmaku?.setOpacity(Number(opacity));
  },
  danmakuGetEnabled() {
    return danmaku ? Boolean(danmaku.prefs.enabled) : true;
  },
  danmakuGetOpacity() {
    return danmaku ? Number(danmaku.prefs.opacity) : 0.9;
  },
  audioSetGain(pct) {
    audio?.setGainPct(Number(pct));
  },
  audioSetLoudness(enabled) {
    audio?.setLoudness(Boolean(enabled));
  },
  audioReset() {
    return audio ? audio.reset() : { gainPct: 100, loudness: false };
  },
  audioGetGain() {
    return audio ? Number(audio.prefs.gainPct) : 100;
  },
  audioGetLoudness() {
    return audio ? Boolean(audio.prefs.loudness) : false;
  },
};
