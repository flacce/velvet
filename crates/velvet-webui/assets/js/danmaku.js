const PREFS_KEY = 'velvet_danmaku_prefs';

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

export class DanmakuRenderer {
  #canvas;
  #ctx;
  #video;
  #items = [];
  #active = [];
  #lanes = [];
  #raf = 0;
  #lastTime = -1;
  #prefs = loadPrefs();

  constructor(canvas, video) {
    this.#canvas = canvas;
    this.#ctx = canvas.getContext('2d');
    this.#video = video;
  }

  get prefs() {
    return { ...this.#prefs };
  }

  setEnabled(enabled) {
    this.#prefs.enabled = Boolean(enabled);
    localStorage.setItem(PREFS_KEY, JSON.stringify(this.#prefs));
    if (!this.#prefs.enabled) this.clear();
  }

  setOpacity(opacity) {
    this.#prefs.opacity = Math.min(1, Math.max(0.1, Number(opacity) || 0.9));
    localStorage.setItem(PREFS_KEY, JSON.stringify(this.#prefs));
  }

  load(items) {
    this.#items = [...(items || [])].sort((a, b) => a.time_secs - b.time_secs);
    this.#active = [];
    this.#lastTime = -1;
  }

  pushLive(item) {
    this.#items.push(item);
    this.#spawn(item, performance.now(), true);
  }

  clear() {
    this.#active = [];
    this.#ctx.clearRect(0, 0, this.#canvas.width, this.#canvas.height);
  }

  start() {
    if (this.#raf) return;
    const tick = (now) => {
      this.#raf = requestAnimationFrame(tick);
      this.#draw(now);
    };
    this.#raf = requestAnimationFrame(tick);
  }

  stop() {
    if (this.#raf) cancelAnimationFrame(this.#raf);
    this.#raf = 0;
    this.clear();
  }

  #spawn(item, now, force = false) {
    if (!this.#prefs.enabled) return;
    if (!force && this.#active.length >= 60) return;
    const h = this.#canvas.height || 360;
    const laneCount = Math.max(4, Math.floor((h * 0.8) / 28));
    let lane = 0;
    for (let i = 0; i < laneCount; i++) {
      if ((this.#lanes[i] || 0) <= now) {
        lane = i;
        break;
      }
      if ((this.#lanes[i] || 0) < (this.#lanes[lane] || 0)) lane = i;
    }
    this.#lanes[lane] = now + 1800;
    this.#active.push({
      text: item.text,
      color: item.color || '#ffffff',
      mode: item.mode || 'scroll',
      lane,
      born: now,
      dur: item.mode === 'scroll' ? 6500 : 4000,
    });
  }

  #draw(now) {
    const rect = this.#canvas.getBoundingClientRect();
    if (rect.width && (this.#canvas.width !== Math.round(rect.width) || this.#canvas.height !== Math.round(rect.height))) {
      this.#canvas.width = Math.round(rect.width);
      this.#canvas.height = Math.round(rect.height);
    }
    const ctx = this.#ctx;
    ctx.clearRect(0, 0, this.#canvas.width, this.#canvas.height);
    if (!this.#prefs.enabled) return;

    const cur = this.#video.currentTime || 0;
    if (this.#lastTime < 0) {
      if (cur > 0) {
        this.#lastTime = Math.max(0, cur - 0.5);
      } else {
        for (const it of this.#items) {
          if (it.time_secs === 0) this.#spawn(it, now);
        }
        this.#lastTime = 0;
      }
    } else if (cur >= this.#lastTime && cur - this.#lastTime < 2) {
      for (const it of this.#items) {
        if (it.time_secs > this.#lastTime && it.time_secs <= cur) this.#spawn(it, now);
      }
      this.#lastTime = cur;
    } else {
      this.#lastTime = cur;
    }

    ctx.save();
    ctx.globalAlpha = this.#prefs.opacity;
    ctx.font = 'bold 20px "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans SC", system-ui, sans-serif';
    ctx.textBaseline = 'top';
    ctx.lineWidth = 3;
    ctx.strokeStyle = 'rgba(0,0,0,0.75)';

    this.#active = this.#active.filter((d) => {
      const p = (now - d.born) / d.dur;
      if (p >= 1) return false;
      const w = ctx.measureText(d.text).width;
      const x = d.mode === 'scroll' ? this.#canvas.width - p * (this.#canvas.width + w) : (this.#canvas.width - w) / 2;
      const y = 12 + d.lane * 28;
      ctx.strokeText(d.text, x, y);
      ctx.fillStyle = d.color;
      ctx.fillText(d.text, x, y);
      return true;
    });
    ctx.restore();
  }
}
