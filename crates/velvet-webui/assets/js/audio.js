const STORAGE_KEY = 'velvet_audio_prefs';

function loadPrefs() {
  try {
    const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) || '{}');
    return {
      gainPct: Math.min(300, Math.max(0, Number.isFinite(raw.gainPct) ? raw.gainPct : 100)),
      loudness: Boolean(raw.loudness),
    };
  } catch {
    return { gainPct: 100, loudness: false };
  }
}

function savePrefs(prefs) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // ignore storage quota errors
  }
}

/**
 * Web Audio API enhancer:
 * AudioContext -> MediaElementAudioSourceNode -> DynamicsCompressorNode -> GainNode -> destination
 */
export class AudioEnhancer {
  #video;
  #ctx = null;
  #source = null;
  #compressor = null;
  #gain = null;
  #prefs = loadPrefs();
  #gestureBound = false;

  constructor(videoEl) {
    this.#video = videoEl;
  }

  get prefs() {
    return { ...this.#prefs };
  }

  #needsProcessing() {
    return this.#prefs.gainPct !== 100 || this.#prefs.loudness === true;
  }

  bindGestureResume() {
    if (this.#gestureBound) return;
    this.#gestureBound = true;
    const resume = () => {
      if (this.#ctx || this.#needsProcessing()) this.ensureContext();
    };
    this.#video.addEventListener('play', resume, { passive: true });
    window.addEventListener('pointerdown', resume, { once: true, passive: true });
  }

  ensureContext() {
    if (!this.#ctx && !this.#needsProcessing()) return;
    if (!this.#ctx) {
      const Ctx = window.AudioContext || window.webkitAudioContext;
      if (!Ctx) return;
      try {
        this.#ctx = new Ctx();
        this.#source = this.#ctx.createMediaElementSource(this.#video);
        this.#compressor = this.#ctx.createDynamicsCompressor();
        this.#gain = this.#ctx.createGain();
        this.#source.connect(this.#compressor);
        this.#compressor.connect(this.#gain);
        this.#gain.connect(this.#ctx.destination);
        this.#applyGraph();
      } catch {
        this.#ctx = null;
        return;
      }
    }
    if (this.#ctx.state === 'suspended') {
      this.#ctx.resume().catch(() => {});
    }
  }

  setGainPct(pct) {
    this.#prefs.gainPct = Math.min(300, Math.max(0, Math.round(Number(pct) || 0)));
    savePrefs(this.#prefs);
    if (this.#needsProcessing()) this.ensureContext();
    this.#applyGraph();
  }

  setLoudness(enabled) {
    this.#prefs.loudness = Boolean(enabled);
    savePrefs(this.#prefs);
    if (this.#needsProcessing()) this.ensureContext();
    this.#applyGraph();
  }

  reset() {
    this.#prefs = { gainPct: 100, loudness: false };
    savePrefs(this.#prefs);
    this.#applyGraph();
    return this.prefs;
  }

  #applyGraph() {
    if (!this.#ctx || !this.#compressor || !this.#gain) return;
    const now = this.#ctx.currentTime;
    this.#gain.gain.setTargetAtTime(this.#prefs.gainPct / 100, now, 0.02);
    if (this.#prefs.loudness) {
      this.#compressor.threshold.setTargetAtTime(-24, now, 0.02);
      this.#compressor.knee.setTargetAtTime(20, now, 0.02);
      this.#compressor.ratio.setTargetAtTime(8, now, 0.02);
      this.#compressor.attack.setTargetAtTime(0.003, now, 0.02);
      this.#compressor.release.setTargetAtTime(0.2, now, 0.02);
    } else {
      this.#compressor.threshold.setTargetAtTime(0, now, 0.02);
      this.#compressor.ratio.setTargetAtTime(1, now, 0.02);
    }
  }

  destroy() {
    if (this.#ctx) {
      this.#ctx.close().catch(() => {});
      this.#ctx = null;
    }
  }
}
