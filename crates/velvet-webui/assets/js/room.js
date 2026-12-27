import { api, getToken } from './api.js';
import { AudioEnhancer } from './audio.js';
import { DanmakuRenderer } from './danmaku.js';
import { t } from './i18n.js';
import { icon } from './icons.js';
import { showMediaPickerModal } from './media_picker.js';
import { detectEngine, engineLabel, MediaPlayer } from './player.js';
import {
  appendChatBubble,
  DM_COLORS,
  PLAYBACK_RATES,
  renderMembersList,
  renderPlaylistPanel,
  renderRoomShell,
  renderShortcutsHtml,
  updateGainSliderStyle,
} from './room_view.js';
import { $, closeModal, formatTime, openModal, toast } from './ui.js';

const QN_KEY = 'velvet_bili_qn';
const CDN_KEY = 'velvet_bili_cdn';
const VOL_KEY = 'velvet_volume';
const THEATER_KEY = 'velvet_theater';

function loadPrefNum(key, fallback = null) {
  const raw = localStorage.getItem(key);
  if (raw === null) return fallback;
  const n = Number(raw);
  return Number.isFinite(n) ? n : fallback;
}

function loadPrefStr(key) {
  const v = localStorage.getItem(key);
  return v && v.trim() ? v.trim() : null;
}

function isEditableTarget(el) {
  if (!el) return false;
  const tag = (el.tagName || '').toUpperCase();
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || el.isContentEditable;
}

export function mountRoomView(root, { roomKey, onLeave }) {
  let ws = null, pingTimer = null, driftTimer = null, heartbeatTimer = null;
  let idleTimer = null, hudTimer = null, scrubbing = false;
  let rttMs = 0, driftSecs = 0, clockOffsetMs = 0, hasClockOffset = false;
  let mySessionId = null, isHost = false;
  let suppressUntil = 0, pendingRemoteSeek = null;
  let roomState = null, mediaLoading = false, switchingStream = false, loadSeq = 0;
  let members = [], playlist = [], currentMedia = null, resolvedRoomId = roomKey;
  let dmColor = DM_COLORS[0];
  let resolvedQuality = '', resolvedSourceTip = '';
  let preferredQn = loadPrefNum(QN_KEY, null);
  let preferredCdn = loadPrefStr(CDN_KEY);
  let theater = localStorage.getItem(THEATER_KEY) === '1';

  renderRoomShell(root);

  const watchEl = $('#r-watch', root);
  const stageEl = $('#r-stage', root);
  const dockEl = $('#r-dock', root);
  const hudEl = $('#r-hud', root);
  const video = $('#r-video', root);
  const player = new MediaPlayer(video);
  const audio = new AudioEnhancer(video);
  const danmaku = new DanmakuRenderer($('#r-dm-canvas', root), video);
  const qnSelect = $('#r-quality', root);
  const cdnSelect = $('#r-cdn', root);
  const playBtn = $('#c-play', root);
  const muteBtn = $('#c-mute', root);
  const volSlider = $('#c-vol', root);
  const rateSelect = $('#c-rate', root);
  const fsBtn = $('#c-fs', root);
  const curEl = $('#c-cur', root);
  const durEl = $('#c-dur', root);
  const scrubWrap = $('#r-scrub', root);
  const scrubFill = $('#r-fill', root);
  const scrubBuf = $('#r-buf', root);
  const scrubThumb = $('#r-thumb', root);
  const scrubTip = $('#r-scrub-tip', root);

  const savedVol = loadPrefNum(VOL_KEY, 1);
  video.volume = Math.min(1, Math.max(0, savedVol));
  volSlider.value = String(video.volume);
  watchEl.classList.toggle('theater', theater);

  audio.bindGestureResume();
  danmaku.start();

  const serverNowMs = () => Date.now() + clockOffsetMs;
  const suppressFor = (ms = 800) => {
    suppressUntil = Math.max(suppressUntil, performance.now() + ms);
  };
  const isSuppressed = () => mediaLoading || switchingStream || performance.now() < suppressUntil;

  const flashHud = (content) => {
    hudEl.innerHTML = content;
    hudEl.hidden = false;
    clearTimeout(hudTimer);
    hudTimer = setTimeout(() => { hudEl.hidden = true; }, 750);
  };

  const resetIdle = () => {
    stageEl.classList.remove('idle');
    clearTimeout(idleTimer);
    if (!video.paused && !video.ended && !scrubbing) {
      idleTimer = setTimeout(() => {
        if (!dockEl.matches(':hover')) stageEl.classList.add('idle');
      }, 2600);
    }
  };
  stageEl.addEventListener('pointermove', resetIdle, { passive: true });
  stageEl.addEventListener('pointerdown', resetIdle, { passive: true });
  dockEl.addEventListener('pointerenter', () => { clearTimeout(idleTimer); stageEl.classList.remove('idle'); });
  dockEl.addEventListener('pointerleave', resetIdle);

  const updateDockState = () => {
    const dur = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : 0;
    const cur = video.currentTime || 0;
    curEl.textContent = formatTime(cur);
    durEl.textContent = formatTime(dur);
    if (!scrubbing && dur > 0) {
      const pct = Math.min(100, Math.max(0, (cur / dur) * 100));
      scrubFill.style.width = `${pct}%`;
      scrubThumb.style.left = `${pct}%`;
    }
    if (dur > 0 && video.buffered?.length) {
      const end = video.buffered.end(video.buffered.length - 1);
      scrubBuf.style.width = `${Math.min(100, Math.max(0, (end / dur) * 100))}%`;
    }
    playBtn.innerHTML = icon(video.paused || video.ended ? 'play' : 'pause', 'sm');
    muteBtn.innerHTML = icon(video.muted || video.volume === 0 ? 'mute' : 'volume', 'sm');
    volSlider.value = String(video.muted ? 0 : video.volume);
    const rateVal = PLAYBACK_RATES.find((r) => Math.abs(r - (video.playbackRate || 1)) < 0.01);
    if (rateVal) rateSelect.value = String(rateVal);
    fsBtn.innerHTML = icon(document.fullscreenElement === stageEl ? 'exitfs' : 'fullscreen', 'sm');
  };

  const togglePlay = () => {
    if (!currentMedia) return;
    if (video.paused || video.ended) {
      video.play().catch(() => {});
      flashHud(`${icon('play', 'sm')}<span>${t('hud_play')}</span>`);
    } else {
      video.pause();
      flashHud(`${icon('pause', 'sm')}<span>${t('hud_pause')}</span>`);
    }
    resetIdle();
  };

  const seekBy = (delta) => {
    if (!currentMedia) return;
    const dur = Number.isFinite(video.duration) ? video.duration : Infinity;
    const next = Math.min(dur, Math.max(0, (video.currentTime || 0) + delta));
    video.currentTime = next;
    updateDockState();
    flashHud(`${icon(delta < 0 ? 'rewind' : 'forward', 'sm')}<span>${delta > 0 ? '+' : ''}${delta}s · ${formatTime(next)}</span>`);
    resetIdle();
  };

  const setVolume = (v) => {
    const clamped = Math.min(1, Math.max(0, v));
    video.volume = clamped;
    video.muted = clamped === 0;
    localStorage.setItem(VOL_KEY, String(clamped));
    updateDockState();
    flashHud(`${icon(clamped === 0 ? 'mute' : 'volume', 'sm')}<span>${Math.round(clamped * 100)}%</span>`);
  };

  const toggleMute = () => {
    video.muted = !video.muted;
    updateDockState();
    flashHud(`${icon(video.muted ? 'mute' : 'volume', 'sm')}<span>${t(video.muted ? 'hud_muted' : 'hud_unmuted')}</span>`);
  };

  const toggleFullscreen = async () => {
    try {
      if (document.fullscreenElement === stageEl) await document.exitFullscreen();
      else await stageEl.requestFullscreen();
    } catch { /* ignore */ }
    updateDockState();
  };

  const toggleTheater = () => {
    theater = !theater;
    watchEl.classList.toggle('theater', theater);
    localStorage.setItem(THEATER_KEY, theater ? '1' : '0');
  };

  const togglePip = async () => {
    try {
      if (document.pictureInPictureElement) await document.exitPictureInPicture();
      else if (document.pictureInPictureEnabled && currentMedia) await video.requestPictureInPicture();
    } catch { /* ignore */ }
  };

  const stepRate = (delta) => {
    const cur = video.playbackRate || 1;
    let idx = PLAYBACK_RATES.findIndex((r) => Math.abs(r - cur) < 0.05);
    if (idx < 0) idx = 2;
    const next = PLAYBACK_RATES[Math.min(PLAYBACK_RATES.length - 1, Math.max(0, idx + delta))];
    video.playbackRate = next;
    updateDockState();
    flashHud(`<span>${next}×</span>`);
  };

  playBtn.onclick = togglePlay;
  $('#c-back10', root).onclick = () => seekBy(-10);
  $('#c-fwd10', root).onclick = () => seekBy(10);
  muteBtn.onclick = toggleMute;
  volSlider.oninput = (e) => {
    const v = Number(e.target.value);
    video.volume = v;
    video.muted = v === 0;
    localStorage.setItem(VOL_KEY, String(v));
    updateDockState();
  };
  rateSelect.onchange = () => {
    const r = Number(rateSelect.value);
    if (Number.isFinite(r) && r > 0) {
      video.playbackRate = r;
      flashHud(`<span>${r}×</span>`);
    }
  };
  $('#c-pip', root).onclick = togglePip;
  $('#c-theater', root).onclick = toggleTheater;
  fsBtn.onclick = toggleFullscreen;
  document.addEventListener('fullscreenchange', updateDockState);

  const openShortcuts = () => {
    const box = openModal(renderShortcutsHtml(), false);
    const closeBtn = $('#sc-close', box);
    if (closeBtn) closeBtn.onclick = closeModal;
  };
  $('#r-shortcuts-btn', root).onclick = openShortcuts;

  // Click stage to play/pause, double-click for fullscreen
  let clickTimer = null;
  stageEl.addEventListener('click', (e) => {
    if (e.target.closest('.player-dock') || e.target.closest('.empty')) return;
    if (clickTimer) { clearTimeout(clickTimer); clickTimer = null; return; }
    clickTimer = setTimeout(() => { clickTimer = null; togglePlay(); }, 210);
  });
  stageEl.addEventListener('dblclick', (e) => {
    if (e.target.closest('.player-dock') || e.target.closest('.empty')) return;
    clearTimeout(clickTimer);
    clickTimer = null;
    toggleFullscreen();
  });

  // Scrub bar drag & hover preview
  const scrubPosFromEvent = (e) => {
    const rect = scrubWrap.getBoundingClientRect();
    if (!rect.width) return 0;
    return Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
  };
  scrubWrap.addEventListener('pointermove', (e) => {
    const dur = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : 0;
    if (!dur) return;
    const ratio = scrubPosFromEvent(e);
    scrubTip.textContent = formatTime(ratio * dur);
    scrubTip.style.left = `${ratio * 100}%`;
    scrubTip.hidden = false;
    if (scrubbing) {
      scrubFill.style.width = `${ratio * 100}%`;
      scrubThumb.style.left = `${ratio * 100}%`;
    }
  });
  scrubWrap.addEventListener('pointerleave', () => { if (!scrubbing) scrubTip.hidden = true; });
  scrubWrap.addEventListener('pointerdown', (e) => {
    const dur = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : 0;
    if (!dur) return;
    scrubbing = true;
    scrubWrap.classList.add('dragging');
    scrubWrap.setPointerCapture(e.pointerId);
    const ratio = scrubPosFromEvent(e);
    scrubFill.style.width = `${ratio * 100}%`;
    scrubThumb.style.left = `${ratio * 100}%`;
  });
  scrubWrap.addEventListener('pointerup', (e) => {
    if (!scrubbing) return;
    scrubbing = false;
    scrubWrap.classList.remove('dragging');
    scrubTip.hidden = true;
    const dur = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : 0;
    if (dur > 0) {
      const target = scrubPosFromEvent(e) * dur;
      video.currentTime = target;
      updateDockState();
    }
  });

  // Audio enhancer collapsible toggle
  const audioPanel = $('#a-panel', root);
  $('#a-toggle', root).onclick = () => { audioPanel.hidden = !audioPanel.hidden; };
  const gainEl = $('#a-gain', root), pctEl = $('#a-pct', root), loudEl = $('#a-loud', root);
  const syncAudioUI = () => {
    loudEl.checked = audio.prefs.loudness;
    gainEl.value = audio.prefs.gainPct;
    updateGainSliderStyle(gainEl, pctEl, audio.prefs.gainPct);
  };
  syncAudioUI();
  loudEl.onchange = (e) => audio.setLoudness(e.target.checked);
  gainEl.oninput = (e) => {
    audio.setGainPct(e.target.value);
    updateGainSliderStyle(gainEl, pctEl, audio.prefs.gainPct);
  };
  $('#a-reset', root).onclick = () => { audio.reset(); syncAudioUI(); };

  const dmOnEl = $('#dm-on', root);
  dmOnEl.checked = danmaku.prefs.enabled;
  $('#dm-op', root).value = danmaku.prefs.opacity;
  dmOnEl.onchange = (e) => danmaku.setEnabled(e.target.checked);
  $('#dm-op', root).oninput = (e) => danmaku.setOpacity(e.target.value);
  root.querySelectorAll('#dm-swatches .swatch').forEach((sw) => {
    sw.onclick = () => {
      dmColor = sw.dataset.color;
      root.querySelectorAll('#dm-swatches .swatch').forEach((x) => x.classList.toggle('active', x === sw));
    };
  });

  // Global keyboard shortcuts for watch room
  const onKeyDown = (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === 'Escape') {
      if (isEditableTarget(document.activeElement)) document.activeElement.blur();
      return;
    }
    if (isEditableTarget(document.activeElement)) return;
    if (!$('#modal-host')?.hidden && e.key !== '?') return;

    const k = e.key;
    if (k === ' ' || k === 'k' || k === 'K') { e.preventDefault(); togglePlay(); }
    else if (k === 'ArrowLeft') { e.preventDefault(); seekBy(e.shiftKey ? -10 : -5); }
    else if (k === 'ArrowRight') { e.preventDefault(); seekBy(e.shiftKey ? 10 : 5); }
    else if (k === 'j' || k === 'J') { e.preventDefault(); seekBy(-10); }
    else if (k === 'l' || k === 'L') { e.preventDefault(); seekBy(10); }
    else if (k === 'ArrowUp') { e.preventDefault(); setVolume(video.volume + 0.05); }
    else if (k === 'ArrowDown') { e.preventDefault(); setVolume(video.volume - 0.05); }
    else if (k === 'm' || k === 'M') { e.preventDefault(); toggleMute(); }
    else if (k === 'f' || k === 'F') { e.preventDefault(); toggleFullscreen(); }
    else if (k === 't' || k === 'T') { e.preventDefault(); toggleTheater(); }
    else if (k === 'p' || k === 'P') { e.preventDefault(); togglePip(); }
    else if (k === 'd' || k === 'D') {
      e.preventDefault();
      const next = !danmaku.prefs.enabled;
      danmaku.setEnabled(next);
      dmOnEl.checked = next;
      flashHud(`<span>${t(next ? 'hud_dm_on' : 'hud_dm_off')}</span>`);
    }
    else if (k === 'c' || k === 'C') { e.preventDefault(); $('#dm-input', root)?.focus(); }
    else if (k === '[') { e.preventDefault(); stepRate(-1); }
    else if (k === ']') { e.preventDefault(); stepRate(1); }
    else if (k === '?' || (k === '/' && e.shiftKey)) {
      e.preventDefault();
      if ($('#modal-host')?.hidden) openShortcuts();
      else closeModal();
    } else if (/^[0-9]$/.test(k) && Number.isFinite(video.duration) && video.duration > 0) {
      e.preventDefault();
      const pct = Number(k) * 0.1;
      video.currentTime = video.duration * pct;
      updateDockState();
      flashHud(`<span>${Math.round(pct * 100)}% · ${formatTime(video.currentTime)}</span>`);
    }
  };
  document.addEventListener('keydown', onKeyDown);

  root.querySelectorAll('.tabs button').forEach((b) => {
    b.onclick = () => {
      root.querySelectorAll('.tabs button').forEach((x) => x.classList.toggle('active', x === b));
      ['chat', 'playlist', 'members'].forEach((k) => { $(`#tab-${k}`, root).hidden = k !== b.dataset.tab; });
      $('#chat-form', root).hidden = b.dataset.tab !== 'chat';
    };
  });

  const sendWs = (msg) => ws?.readyState === 1 && ws.send(JSON.stringify(msg));
  const openPicker = () => showMediaPickerModal(resolvedRoomId, async (created) => {
    await refreshRoom(resolvedRoomId);
    if (!currentMedia && created?.id) {
      sendWs({ type: 'set_media', playlist_item_id: created.id, media: null });
    }
  });
  $('#r-empty-add', root).onclick = openPicker;

  const renderMembers = () => renderMembersList(
    $('#tab-members', root), members, mySessionId, isHost,
    (target) => sendWs({ type: 'transfer_host', target_session_id: target }),
  );
  const renderPlaylist = (roomId) => renderPlaylistPanel(
    $('#tab-playlist', root), playlist, currentMedia, openPicker,
    (itemId) => sendWs({ type: 'set_media', playlist_item_id: itemId, media: null }),
    async (itemId) => { await api.removePlaylistItem(roomId, itemId); refreshRoom(roomId); },
  );

  const populateSelect = (el, items, activeVal, getVal, getLabel) => {
    if (!items || items.length === 0) {
      el.hidden = true;
      el.innerHTML = '';
      return;
    }
    el.innerHTML = '';
    for (const item of items) {
      const opt = document.createElement('option');
      opt.value = String(getVal(item));
      opt.textContent = getLabel(item);
      if (activeVal != null && String(getVal(item)) === String(activeVal)) opt.selected = true;
      el.appendChild(opt);
    }
    el.hidden = false;
  };

  const computeTargetPos = (st) => {
    if (!st) return 0;
    const baseMs = st.updated_at_ms || serverNowMs();
    const elapsed = st.playing ? Math.max(0, (serverNowMs() - baseMs) / 1000) : 0;
    return Math.max(0, (st.position_secs || 0) + elapsed * (st.playback_rate || 1));
  };

  const applyDriftDisplay = (target) => {
    driftSecs = (video.currentTime || 0) - target;
    $('#r-drift', root).textContent = t('drift_label', { d: `${driftSecs >= 0 ? '+' : ''}${driftSecs.toFixed(2)}` });
    return driftSecs;
  };

  const waitLoadedMetadata = (seq) => new Promise((resolve) => {
    if (video.readyState >= 1) { resolve(); return; }
    const done = () => {
      video.removeEventListener('loadedmetadata', done);
      video.removeEventListener('error', done);
      resolve();
    };
    video.addEventListener('loadedmetadata', done, { once: true });
    video.addEventListener('error', done, { once: true });
    setTimeout(() => { if (seq === loadSeq) done(); }, 5000);
  });

  const applyStateToVideo = (st, hardSync = true) => {
    if (!st || mediaLoading || switchingStream) return;
    const target = computeTargetPos(st);
    const drift = applyDriftDisplay(target);
    const rate = st.playback_rate || 1;
    suppressFor(800);
    if (hardSync && Math.abs(drift) > 2.0) {
      pendingRemoteSeek = target;
      try { video.currentTime = target; } catch { /* ignore */ }
    } else if (!hardSync && Math.abs(drift) > 2.0) {
      pendingRemoteSeek = target;
      try { video.currentTime = target; } catch { /* ignore */ }
    } else if (!hardSync && st.playing && Math.abs(drift) >= 0.35 && Math.abs(drift) <= 2.0) {
      const nudge = drift > 0 ? rate * 0.94 : rate * 1.06;
      if (Math.abs(video.playbackRate - nudge) > 0.005) video.playbackRate = nudge;
    } else if (Math.abs(video.playbackRate - rate) > 0.005) {
      video.playbackRate = rate;
    }
    if (st.playing && video.paused) video.play().catch(() => {});
    if (!st.playing && !video.paused) video.pause();
    updateDockState();
  };

  const resolvePayload = (media, override = {}) => {
    const payload = {
      provider_id: media.provider_id,
      provider_kind: media.provider_kind,
      target: media.source,
    };
    if (media.provider_kind === 'bilibili') {
      const qn = override.quality !== undefined ? override.quality : preferredQn;
      const cdn = override.cdn !== undefined ? override.cdn : preferredCdn;
      if (qn) payload.quality = qn;
      if (cdn) payload.cdn = cdn;
    }
    return payload;
  };

  const loadMedia = async (media, opts = {}) => {
    const seq = ++loadSeq;
    const isSwitch = Boolean(opts.isSwitch);
    const restoreTime = opts.restoreTime ?? 0;
    const restorePlaying = Boolean(opts.restorePlaying);
    currentMedia = media;
    resolvedQuality = '';
    resolvedSourceTip = '';
    $('#r-empty', root).hidden = Boolean(media);
    const resBadge = $('#r-res', root);
    if (!isSwitch) {
      resBadge.hidden = true;
      resBadge.textContent = '';
      qnSelect.hidden = true;
      cdnSelect.hidden = true;
    }
    if (!media) {
      mediaLoading = false;
      switchingStream = false;
      player.detach();
      updateDockState();
      return;
    }

    if (isSwitch) switchingStream = true;
    else mediaLoading = true;

    try {
      const res = await api.resolveMedia(resolvePayload(media, opts));
      if (seq !== loadSeq) return;
      const resolved = res?.resolved || {};
      const url = resolved.url || media.source;
      const eng = detectEngine(media, resolved);
      const sniff = resolved.sniff;
      resolvedQuality = sniff?.reason || '';
      const kindLabel = t(`kind_${media.provider_kind}`) || media.provider_kind;
      resolvedSourceTip = [kindLabel, sniff?.mime_type, resolvedQuality].filter(Boolean).join(' · ');
      if (resolvedQuality) {
        resBadge.textContent = resolvedQuality;
        resBadge.title = resolvedSourceTip;
        resBadge.hidden = false;
      }
      $('#r-eng', root).textContent = engineLabel(eng, media, resolved);
      $('#r-eng', root).title = resolvedSourceTip;

      populateSelect(qnSelect, resolved.qualities, resolved.active_quality, (q) => q.id, (q) => q.label);
      populateSelect(cdnSelect, resolved.cdns, resolved.active_cdn, (c) => c.id, (c) => c.label);

      await player.attach(url, eng, resolved.subtitles || media.subtitles);
      if (seq !== loadSeq) return;
      await waitLoadedMetadata(seq);
      if (seq !== loadSeq) return;

      suppressFor(800);
      if (isSwitch) {
        if (restoreTime > 0) {
          pendingRemoteSeek = restoreTime;
          try { video.currentTime = restoreTime; } catch { /* ignore */ }
        }
        if (restorePlaying) video.play().catch(() => {});
        else video.pause();
      } else if (roomState) {
        const rawTarget = computeTargetPos(roomState);
        const maxDur = Number.isFinite(video.duration) && video.duration > 1 ? video.duration - 0.5 : Infinity;
        const target = Math.min(rawTarget, maxDur);
        if (target > 0.2) {
          pendingRemoteSeek = target;
          try { video.currentTime = target; } catch { /* ignore */ }
          if (!roomState.playing) toast(t('resumed_at', { t: formatTime(target) }));
        }
        if (roomState.playback_rate && video.playbackRate !== roomState.playback_rate) {
          video.playbackRate = roomState.playback_rate;
        }
        if (roomState.playing) video.play().catch(() => {});
      }
      updateDockState();

      if (!isSwitch) {
        const [roomDm, extDm] = await Promise.all([
          api.listDanmaku(resolvedRoomId, media.id).catch(() => ({ items: [] })),
          media.provider_kind === 'bilibili'
            ? api.fetchMediaDanmaku(media.provider_id, media.provider_kind, media.source).catch(() => ({ items: [] }))
            : Promise.resolve({ items: [] }),
        ]);
        if (seq === loadSeq) danmaku.load([...(extDm?.items || []), ...(roomDm?.items || [])]);
      }
    } catch (e) {
      if (seq === loadSeq) toast(e.message, true);
    } finally {
      if (seq === loadSeq) {
        mediaLoading = false;
        switchingStream = false;
        resetIdle();
      }
    }
  };

  const switchStream = (override) => {
    if (!currentMedia) return;
    const restoreTime = video.currentTime || 0;
    const restorePlaying = !video.paused && !video.ended;
    toast(t('quality_switching'));
    loadMedia(currentMedia, { isSwitch: true, restoreTime, restorePlaying, ...override });
  };

  qnSelect.onchange = () => {
    const qn = Number(qnSelect.value);
    if (!Number.isFinite(qn) || qn <= 0) return;
    preferredQn = qn;
    localStorage.setItem(QN_KEY, String(qn));
    switchStream({ quality: qn });
  };
  cdnSelect.onchange = () => {
    const cdn = cdnSelect.value;
    if (!cdn) return;
    preferredCdn = cdn;
    localStorage.setItem(CDN_KEY, cdn);
    switchStream({ cdn });
  };

  const applyState = (st, triggeredBy) => {
    if (!st) return;
    roomState = st;
    if ((st.media?.id || null) !== (currentMedia?.id || null)) {
      loadMedia(st.media);
      return;
    }
    if (triggeredBy && mySessionId && triggeredBy === mySessionId) {
      applyDriftDisplay(computeTargetPos(st));
      updateDockState();
      return;
    }
    applyStateToVideo(st, true);
  };

  video.onplay = () => {
    updateDockState();
    resetIdle();
    if (!isSuppressed()) sendWs({ type: 'play', position_secs: video.currentTime });
  };
  video.onpause = () => {
    updateDockState();
    resetIdle();
    if (!isSuppressed()) sendWs({ type: 'pause', position_secs: video.currentTime });
  };
  video.onseeked = () => {
    updateDockState();
    if (pendingRemoteSeek != null && Math.abs((video.currentTime || 0) - pendingRemoteSeek) < 1.5) {
      pendingRemoteSeek = null;
      return;
    }
    if (!isSuppressed()) sendWs({ type: 'seek', position_secs: video.currentTime });
  };
  video.onratechange = () => {
    updateDockState();
    if (!isSuppressed()) sendWs({ type: 'set_rate', playback_rate: video.playbackRate });
  };
  video.addEventListener('timeupdate', updateDockState, { passive: true });
  video.addEventListener('progress', updateDockState, { passive: true });
  video.addEventListener('durationchange', updateDockState, { passive: true });
  video.onerror = () => {
    if (video.getAttribute('src')) toast(t('video_play_error'), true);
  };
  const updateResBadge = () => {
    const w = video.videoWidth;
    const h = video.videoHeight;
    const badge = $('#r-res', root);
    if (!w || !h) return;
    const tier = h >= 2160 ? '4K' : h >= 1440 ? '2K' : h >= 1080 ? '1080P' : h >= 720 ? '720P' : h >= 480 ? '480P' : '360P';
    badge.textContent = resolvedQuality ? `${w}×${h} · ${resolvedQuality}` : `${w}×${h} (${tier})`;
    badge.title = [resolvedSourceTip, `${w}×${h}`].filter(Boolean).join(' · ');
    badge.hidden = false;
  };
  video.addEventListener('loadedmetadata', updateResBadge);
  video.addEventListener('resize', updateResBadge);

  $('#chat-form', root).onsubmit = (e) => {
    e.preventDefault();
    const inp = e.target.elements.text;
    if (inp.value.trim()) { sendWs({ type: 'chat', text: inp.value.trim() }); inp.value = ''; }
  };
  const sendDm = () => {
    const inp = $('#dm-input', root);
    if (!inp.value.trim()) return;
    sendWs({ type: 'danmaku', text: inp.value.trim(), time_secs: video.currentTime || 0, mode: 'scroll', color: dmColor });
    inp.value = '';
  };
  $('#dm-send', root).onclick = sendDm;
  $('#dm-input', root).onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); sendDm(); } };

  const refreshRoom = async (id) => {
    const detail = await api.getRoom(id);
    resolvedRoomId = detail.room.id;
    $('#r-title', root).textContent = detail.room.name;
    playlist = detail.playlist || [];
    renderPlaylist(resolvedRoomId);
    return detail;
  };

  const connectWs = (roomId) => {
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    ws = new WebSocket(`${proto}//${location.host}/api/rooms/${encodeURIComponent(roomId)}/ws?token=${encodeURIComponent(getToken())}`);
    ws.onopen = () => {
      $('#r-dot', root).className = 'dot on';
      $('#r-ws', root).textContent = t('ws_connected');
      sendWs({ type: 'ping', client_time_ms: Date.now() });
      pingTimer = setInterval(() => sendWs({ type: 'ping', client_time_ms: Date.now() }), 5000);
      heartbeatTimer = setInterval(() => {
        if (isHost && currentMedia && !mediaLoading && !switchingStream && !video.paused && !video.ended) {
          sendWs({
            type: 'sync_update',
            position_secs: video.currentTime || 0,
            playing: !video.paused,
            playback_rate: video.playbackRate || 1,
          });
        }
      }, 5000);
      driftTimer = setInterval(() => {
        if (!roomState || !currentMedia || mediaLoading || switchingStream) return;
        if (isHost) {
          applyDriftDisplay(computeTargetPos(roomState));
          return;
        }
        applyStateToVideo(roomState, false);
      }, 1000);
    };
    ws.onclose = () => {
      $('#r-dot', root).className = 'dot off';
      $('#r-ws', root).textContent = t('ws_disconnected');
      clearInterval(pingTimer);
      clearInterval(heartbeatTimer);
      clearInterval(driftTimer);
    };
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.type === 'pong') {
        const now = Date.now();
        rttMs = Math.max(0, now - m.client_time_ms);
        $('#r-rtt', root).textContent = t('rtt_label', { ms: rttMs });
        if (typeof m.server_time_ms === 'number') {
          const sample = m.server_time_ms - (m.client_time_ms + rttMs / 2);
          if (!hasClockOffset) {
            clockOffsetMs = sample;
            hasClockOffset = true;
          } else {
            clockOffsetMs = clockOffsetMs * 0.75 + sample * 0.25;
          }
        }
      }
      else if (m.type === 'welcome') {
        mySessionId = m.session_id;
        isHost = m.member.is_host;
        members = m.members;
        if (typeof m.server_time_ms === 'number' && !hasClockOffset) {
          clockOffsetMs = m.server_time_ms - Date.now();
          hasClockOffset = true;
        }
        renderMembers();
        applyState(m.state, null);
      }
      else if (m.type === 'state_sync') applyState(m.state, m.triggered_by || m.state?.updated_by || null);
      else if (m.type === 'media_changed') { applyState(m.state, null); renderPlaylist(roomId); }
      else if (m.type === 'member_joined') {
        if (!members.some((x) => x.session_id === m.member.session_id)) members.push(m.member);
        renderMembers();
      }
      else if (m.type === 'member_left') { members = members.filter((x) => x.session_id !== m.session_id); renderMembers(); }
      else if (m.type === 'member_updated') { members = members.map((x) => (x.session_id === m.member.session_id ? m.member : x)); renderMembers(); }
      else if (m.type === 'host_changed') { members.forEach((x) => (x.is_host = x.session_id === m.new_host_session_id)); isHost = mySessionId === m.new_host_session_id; renderMembers(); }
      else if (m.type === 'chat') appendChatBubble($('#tab-chat', root), m.sender_name, m.text);
      else if (m.type === 'danmaku') danmaku.pushLive(m.item);
      else if (m.type === 'error') toast(m.message, true);
    };
  };

  refreshRoom(roomKey).then((d) => connectWs(d.room.id)).catch((e) => toast(e.message, true));

  const persistOnLeave = () => {
    if (!mediaLoading && currentMedia && (video.currentTime || 0) > 0 && ws?.readyState === 1) {
      sendWs({
        type: 'sync_update',
        position_secs: video.currentTime || 0,
        playing: false,
        playback_rate: video.playbackRate || 1,
      });
    }
  };

  const cleanup = () => {
    persistOnLeave();
    clearInterval(pingTimer);
    clearInterval(heartbeatTimer);
    clearInterval(driftTimer);
    clearTimeout(idleTimer);
    clearTimeout(hudTimer);
    document.removeEventListener('keydown', onKeyDown);
    document.removeEventListener('fullscreenchange', updateDockState);
    ws?.close();
    danmaku.stop();
    player.detach();
    audio.destroy();
  };
  $('#r-back', root).onclick = () => { cleanup(); onLeave(); };
  $('#r-share', root).onclick = async () => {
    try {
      await navigator.clipboard.writeText(location.href);
      toast(t('room_copied'));
    } catch {
      window.prompt(t('room_share'), location.href);
    }
  };
  return cleanup;
}
