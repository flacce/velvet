import { t } from './i18n.js';

const loadedScripts = new Map();

function loadVendor(src) {
  if (loadedScripts.has(src)) return loadedScripts.get(src);
  const p = new Promise((resolve, reject) => {
    const s = document.createElement('script');
    s.src = src;
    s.async = true;
    s.onload = () => resolve();
    s.onerror = () => reject(new Error(t('load_vendor_err', { src })));
    document.head.appendChild(s);
  });
  loadedScripts.set(src, p);
  return p;
}

export function detectEngine(media, resolved) {
  const hint = resolved?.engine_hint;
  if (hint && hint !== 'native') return hint;
  const fmt = resolved?.sniff?.format || media?.sniff?.format;
  if (fmt === 'hls') return 'hls_js';
  if (fmt === 'flv' || fmt === 'mpeg_ts') return 'mpegts_js';
  if (fmt === 'dash') return 'dash_js';
  const src = (resolved?.url || media?.source || '').toLowerCase();
  if (src.includes('.m3u8')) return 'hls_js';
  if (src.includes('.flv') || src.endsWith('.ts')) return 'mpegts_js';
  if (src.includes('.mpd')) return 'dash_js';
  return 'native';
}

export function engineLabel(engine, media, resolved) {
  if (engine === 'hls_js') return t('eng_hls');
  if (engine === 'mpegts_js') return t('eng_mpegts');
  if (engine === 'dash_js') return t('eng_dash');
  const src = (resolved?.url || media?.source || '').toLowerCase();
  const fmt = (resolved?.sniff?.format || media?.sniff?.format || '').toLowerCase();
  if (src.includes('.mkv') || fmt === 'mkv' || resolved?.remux) return t('eng_remux');
  return t('eng_native');
}

export class MediaPlayer {
  #video;
  #hls = null;
  #mpegts = null;
  #dash = null;
  #engine = 'native';

  constructor(videoEl) {
    this.#video = videoEl;
  }

  get engine() {
    return this.#engine;
  }

  async attach(url, engineHint, subtitles = []) {
    this.detach();
    this.#engine = engineHint || 'native';
    this.#applySubtitles(subtitles);

    if (this.#engine === 'hls_js') {
      if (this.#video.canPlayType('application/vnd.apple.mpegurl')) {
        this.#video.src = url;
        return;
      }
      await loadVendor('/vendor/hls-1.7.4.min.js');
      if (window.Hls?.isSupported()) {
        this.#hls = new window.Hls({ enableWorker: true });
        this.#hls.loadSource(url);
        this.#hls.attachMedia(this.#video);
        return;
      }
    }

    if (this.#engine === 'mpegts_js') {
      await loadVendor('/vendor/mpegts-1.8.2.js');
      if (window.mpegts?.isSupported()) {
        const type = url.toLowerCase().includes('.flv') ? 'flv' : 'mpegts';
        this.#mpegts = window.mpegts.createPlayer({ type, url, isLive: false });
        this.#mpegts.attachMediaElement(this.#video);
        this.#mpegts.load();
        return;
      }
    }

    if (this.#engine === 'dash_js') {
      await loadVendor('/vendor/dash-5.3.0.min.js');
      if (window.dashjs) {
        this.#dash = window.dashjs.MediaPlayer().create();
        this.#dash.updateSettings({
          streaming: {
            abr: { autoSwitchBitrate: { video: true, audio: true } },
            buffer: {
              fastSwitchEnabled: true,
              stableBufferTime: 12,
              bufferTimeAtTopQuality: 20,
            },
          },
        });
        this.#dash.initialize(this.#video, url, false);
        return;
      }
    }

    this.#engine = 'native';
    this.#video.src = url;
  }

  #applySubtitles(subtitles) {
    for (const old of this.#video.querySelectorAll('track')) old.remove();
    for (const sub of subtitles || []) {
      const track = document.createElement('track');
      track.kind = 'subtitles';
      track.label = sub.label || t('subtitle_default');
      track.srclang = sub.language || 'und';
      track.src = sub.url;
      if (sub.is_default) track.default = true;
      this.#video.appendChild(track);
    }
  }

  detach() {
    if (this.#hls) { this.#hls.destroy(); this.#hls = null; }
    if (this.#mpegts) { this.#mpegts.destroy(); this.#mpegts = null; }
    if (this.#dash) { this.#dash.reset(); this.#dash = null; }
    this.#video.removeAttribute('src');
    this.#video.load();
  }
}
