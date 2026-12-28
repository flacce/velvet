const PREFS_KEY = 'velvet_danmaku_prefs';
const FONT = 'bold 20px "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans SC", system-ui, sans-serif';
const MAX_ACTIVE = 45;
const LANE_HEIGHT = 28;
const MAX_SPRITES = 256;

function loadPrefs() {
  try {
    const p = JSON.parse(localStorage.getItem(PREFS_KEY) || '{}');
    return {
      enabled: p.enabled !== undefined ? Boolean(p.enabled) : true,
      opacity: Number.isFinite(p.opacity) ? Math.min(1, Math.max(0.1, p.opacity)) : 0.9,
    };
  } catch {
    return { enabled: true, opacity: 0.9 };
  }
}

function lowerBoundTime(items, target) {
  let lo = 0;
  let hi = items.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if ((items[mid].time_secs || 0) < target) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function getDpr() {
  return Math.min(window.devicePixelRatio || 1, 3);
}

function createSprite(text, color, dpr) {
  const c = document.createElement('canvas');
  const ctx = c.getContext('2d');
  ctx.font = FONT;
  const pad = 4;
  const logicalW = Math.max(1, Math.ceil(ctx.measureText(text).width) + pad * 2);
  const logicalH = 28;
  c.width = Math.max(1, Math.round(logicalW * dpr));
  c.height = Math.max(1, Math.round(logicalH * dpr));
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.font = FONT;
  ctx.textBaseline = 'top';
  ctx.lineWidth = 3;
  ctx.strokeStyle = 'rgba(0,0,0,0.75)';
  ctx.strokeText(text, pad, 3);
  ctx.fillStyle = color;
  ctx.fillText(text, pad, 3);
  return { canvas: c, width: logicalW, height: logicalH };
}

export class DanmakuRenderer {
  #canvas;
  #ctx;
  #video;
  #items = [];
  #active = [];
  #lanes = [];
  #cursor = 0;
  #raf = 0;
  #running = false;
  #clockMs = 0;
  #lastTickMs = 0;
  #lastVideoTime = -1;
  #width = 0;
  #height = 0;
  #dpr = getDpr();
  #ro = null;
  #boundEvents = false;
  #prefs = loadPrefs();
  #spriteCache = new Map();

  constructor(canvas, video) {
    this.#canvas = canvas;
    this.#ctx = canvas.getContext('2d');
    this.#video = video;
    this.#bindEvents();
  }

  #bindEvents() {
    if (this.#boundEvents) return;
    this.#boundEvents = true;
    const syncSize = () => {
      const rect = this.#canvas.getBoundingClientRect();
      const w = Math.max(0, Math.round(rect.width));
      const h = Math.max(0, Math.round(rect.height));
      const dpr = getDpr();
      const pw = Math.round(w * dpr);
      const ph = Math.round(h * dpr);
      if (dpr !== this.#dpr) {
        this.#dpr = dpr;
        this.#spriteCache.clear();
      }
      if (w && h && (this.#canvas.width !== pw || this.#canvas.height !== ph)) {
        this.#canvas.width = pw;
        this.#canvas.height = ph;
      }
      this.#ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      this.#width = w;
      this.#height = h;
    };
    syncSize();
    if (typeof ResizeObserver === 'function') {
      this.#ro = new ResizeObserver(syncSize);
      this.#ro.observe(this.#canvas);
    }

    const onPlay = () => this.#wake();
    const onPause = () => this.#sleep();
    const onSeeked = () => {
      const cur = this.#video.currentTime || 0;
      this.#cursor = lowerBoundTime(this.#items, cur);
      this.#lastVideoTime = cur;
      this.#active = [];
      this.#lanes = [];
      this.#ctx.clearRect(0, 0, this.#width, this.#height);
      if (!this.#video.paused) this.#wake();
    };
    this.#video.addEventListener('play', onPlay, { passive: true });
    this.#video.addEventListener('playing', onPlay, { passive: true });
    this.#video.addEventListener('pause', onPause, { passive: true });
    this.#video.addEventListener('ended', onPause, { passive: true });
    this.#video.addEventListener('seeked', onSeeked, { passive: true });
  }

  get prefs() {
    return { ...this.#prefs };
  }

  setEnabled(enabled) {
    this.#prefs.enabled = Boolean(enabled);
    localStorage.setItem(PREFS_KEY, JSON.stringify(this.#prefs));
    if (!this.#prefs.enabled) {
      this.#sleep();
      this.clear();
    } else if (this.#running && (!this.#video.paused || this.#active.length > 0)) {
      this.#wake();
    }
  }

  setOpacity(opacity) {
    this.#prefs.opacity = Math.min(1, Math.max(0.1, Number(opacity) || 0.9));
    localStorage.setItem(PREFS_KEY, JSON.stringify(this.#prefs));
  }

  load(items) {
    this.#items = [...(items || [])].sort((a, b) => (a.time_secs || 0) - (b.time_secs || 0));
    this.#active = [];
    this.#lanes = [];
    this.#spriteCache.clear();
    const cur = this.#video.currentTime || 0;
    this.#cursor = lowerBoundTime(this.#items, cur);
    this.#lastVideoTime = cur;
    this.#ctx.clearRect(0, 0, this.#width, this.#height);
    if (this.#running && this.#prefs.enabled && !this.#video.paused) this.#wake();
  }

  pushLive(item) {
    const t = Number(item?.time_secs) || 0;
    const idx = lowerBoundTime(this.#items, t);
    this.#items.splice(idx, 0, item);
    if (idx <= this.#cursor) this.#cursor += 1;
    this.#spawn(item, true);
    if (this.#running && this.#prefs.enabled) this.#wake();
  }

  clear() {
    this.#active = [];
    this.#lanes = [];
    this.#ctx.clearRect(0, 0, this.#width, this.#height);
  }

  start() {
    this.#running = true;
    this.#lastTickMs = 0;
    if (this.#prefs.enabled && (!this.#video.paused || this.#active.length > 0)) {
      this.#wake();
    }
  }

  stop() {
    this.#running = false;
    this.#sleep();
    this.clear();
  }

  #wake() {
    if (!this.#running || !this.#prefs.enabled || this.#raf) return;
    this.#lastTickMs = performance.now();
    const tick = (now) => {
      this.#raf = 0;
      if (!this.#running || !this.#prefs.enabled) return;
      const dt = Math.min(100, Math.max(0, now - this.#lastTickMs));
      this.#lastTickMs = now;
      if (!this.#video.paused && !this.#video.ended) {
        this.#clockMs += dt;
      }
      this.#draw();
      if (!this.#video.paused && !this.#video.ended) {
        this.#raf = requestAnimationFrame(tick);
      } else if (this.#active.length > 0 && this.#video.paused) {
        // Freeze on pause for 0% CPU idle
        this.#raf = 0;
      }
    };
    this.#raf = requestAnimationFrame(tick);
  }

  #sleep() {
    if (this.#raf) {
      cancelAnimationFrame(this.#raf);
      this.#raf = 0;
    }
  }

  #getSprite(text, color) {
    const key = `${color}\0${text}`;
    let s = this.#spriteCache.get(key);
    if (s) return s;
    if (this.#spriteCache.size >= MAX_SPRITES) {
      const firstKey = this.#spriteCache.keys().next().value;
      if (firstKey !== undefined) this.#spriteCache.delete(firstKey);
    }
    s = createSprite(text, color, this.#dpr);
    this.#spriteCache.set(key, s);
    return s;
  }

  #spawn(item, force = false) {
    if (!this.#prefs.enabled) return;
    if (!force && this.#active.length >= MAX_ACTIVE) return;
    const h = this.#height || 360;
    const laneCount = Math.max(4, Math.floor((h * 0.8) / LANE_HEIGHT));
    let lane = 0;
    for (let i = 0; i < laneCount; i++) {
      if ((this.#lanes[i] || 0) <= this.#clockMs) {
        lane = i;
        break;
      }
      if ((this.#lanes[i] || 0) < (this.#lanes[lane] || 0)) lane = i;
    }
    this.#lanes[lane] = this.#clockMs + 1800;
    const text = String(item.text || '');
    const color = item.color || '#ffffff';
    const mode = item.mode || 'scroll';
    this.#active.push({
      sprite: this.#getSprite(text, color),
      mode,
      lane,
      born: this.#clockMs,
      dur: mode === 'scroll' ? 6500 : 4000,
    });
  }

  #draw() {
    const w = this.#width || this.#canvas.width;
    const h = this.#height || this.#canvas.height;
    const ctx = this.#ctx;
    ctx.clearRect(0, 0, w, h);
    if (!this.#prefs.enabled || !w || !h) return;

    const cur = this.#video.currentTime || 0;
    if (this.#lastVideoTime < 0 || cur < this.#lastVideoTime || cur - this.#lastVideoTime > 2) {
      this.#cursor = lowerBoundTime(this.#items, cur);
    } else {
      while (this.#cursor < this.#items.length) {
        const it = this.#items[this.#cursor];
        if ((it.time_secs || 0) > cur) break;
        this.#spawn(it);
        this.#cursor += 1;
      }
    }
    this.#lastVideoTime = cur;

    ctx.save();
    ctx.globalAlpha = this.#prefs.opacity;
    const next = [];
    for (let i = 0; i < this.#active.length; i++) {
      const d = this.#active[i];
      const p = (this.#clockMs - d.born) / d.dur;
      if (p >= 1) continue;
      const sw = d.sprite.width;
      const sh = d.sprite.height;
      const x = d.mode === 'scroll' ? w - p * (w + sw) : (w - sw) / 2;
      const y = 10 + d.lane * LANE_HEIGHT;
      ctx.drawImage(d.sprite.canvas, x, y, sw, sh);
      next.push(d);
    }
    this.#active = next;
    ctx.restore();
  }
}
