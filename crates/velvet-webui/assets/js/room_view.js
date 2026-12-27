import { t } from './i18n.js';
import { icon } from './icons.js';
import { $, esc, formatTime } from './ui.js';

export const DM_COLORS = ['#ffffff', '#ff5a64', '#fbbf24', '#34d399', '#60a5fa', '#c084fc'];
export const PLAYBACK_RATES = [0.5, 0.75, 1, 1.25, 1.5, 2];

export function renderRoomShell(root) {
  root.innerHTML = `
    <div class="room-head">
      <div class="row">
        <button id="r-back" class="btn ghost sm" type="button">${icon('back', 'sm')}<span>${esc(t('room_back'))}</span></button>
        <h3 id="r-title">${esc(t('room_default_title'))}</h3>
        <button id="r-share" class="btn ghost sm" type="button">${icon('link', 'sm')}<span>${esc(t('room_share'))}</span></button>
      </div>
      <div class="statusbar">
        <span class="ws-pill"><span id="r-dot" class="dot"></span><span id="r-ws">${esc(t('ws_connecting'))}</span></span>
        <span class="badge" id="r-rtt">${esc(t('rtt_label', { ms: '--' }))}</span>
        <span class="badge" id="r-drift">${esc(t('drift_label', { d: '--' }))}</span>
        <span class="badge" id="r-res" hidden></span>
        <select id="r-quality" class="quality-select" title="${esc(t('quality_title'))}" hidden></select>
        <select id="r-cdn" class="quality-select" title="${esc(t('cdn_title'))}" hidden></select>
        <span class="badge eng" id="r-eng">${esc(t('eng_native'))}</span>
        <button id="r-shortcuts-btn" class="btn ghost sm icon-pill" type="button" title="${esc(t('shortcuts_title'))} (?)">${icon('keyboard', 'sm')}<span>?</span></button>
      </div>
    </div>
    <div class="watch" id="r-watch">
      <div class="watch-main">
        <div class="stage" id="r-stage" tabindex="0">
          <video id="r-video" playsinline crossorigin="anonymous"></video>
          <canvas id="r-dm-canvas"></canvas>
          <div id="r-hud" class="stage-hud" hidden></div>
          <div id="r-empty" class="empty">
            ${icon('film')}
            <div>${esc(t('stage_empty'))}</div>
            <button id="r-empty-add" class="btn primary sm" type="button">${icon('plus', 'sm')}<span>${esc(t('stage_empty_cta'))}</span></button>
          </div>
          <div class="player-dock" id="r-dock">
            <div class="scrub-wrap" id="r-scrub">
              <div class="scrub-tip" id="r-scrub-tip" hidden>00:00</div>
              <div class="scrub-rail">
                <div class="scrub-buf" id="r-buf"></div>
                <div class="scrub-fill" id="r-fill"></div>
                <div class="scrub-thumb" id="r-thumb"></div>
              </div>
            </div>
            <div class="dock-row">
              <div class="dock-group">
                <button id="c-play" class="dock-btn" type="button" title="${esc(t('ctrl_play_pause'))}">${icon('play', 'sm')}</button>
                <button id="c-back10" class="dock-btn" type="button" title="${esc(t('ctrl_back_10'))}">${icon('rewind', 'sm')}</button>
                <button id="c-fwd10" class="dock-btn" type="button" title="${esc(t('ctrl_fwd_10'))}">${icon('forward', 'sm')}</button>
                <div class="vol-wrap">
                  <button id="c-mute" class="dock-btn" type="button" title="${esc(t('ctrl_mute'))}">${icon('volume', 'sm')}</button>
                  <input id="c-vol" class="vol-slider" type="range" min="0" max="1" step="0.02" value="1" aria-label="${esc(t('ctrl_volume'))}">
                </div>
                <span class="time-readout"><b id="c-cur">00:00</b><span class="sep">/</span><span id="c-dur">00:00</span></span>
              </div>
              <div class="dock-group">
                <select id="c-rate" class="dock-select" title="${esc(t('ctrl_speed'))}">
                  ${PLAYBACK_RATES.map((r) => `<option value="${r}" ${r === 1 ? 'selected' : ''}>${r}×</option>`).join('')}
                </select>
                <button id="c-pip" class="dock-btn" type="button" title="${esc(t('ctrl_pip'))}">${icon('pip', 'sm')}</button>
                <button id="c-theater" class="dock-btn" type="button" title="${esc(t('ctrl_theater'))}">${icon('theater', 'sm')}</button>
                <button id="c-fs" class="dock-btn" type="button" title="${esc(t('ctrl_fullscreen'))}">${icon('fullscreen', 'sm')}</button>
              </div>
            </div>
          </div>
        </div>
        <div class="card composer-bar">
          <div class="ctrl-row">
            <label class="switch"><input id="dm-on" type="checkbox" checked><span class="track"></span><span>${esc(t('dm_toggle'))}</span></label>
            <input id="dm-op" class="op-slider" type="range" min="0.1" max="1" step="0.1" value="0.9" title="${esc(t('dm_opacity_title'))}">
            <div class="swatches" id="dm-swatches">
              ${DM_COLORS.map((c, i) => `<button type="button" class="swatch ${i === 0 ? 'active' : ''}" data-color="${c}" style="background:${c}" aria-label="${c}"></button>`).join('')}
            </div>
            <input id="dm-input" placeholder="${esc(t('dm_input_ph'))}" class="grow" autocomplete="off">
            <button id="dm-send" class="btn sm primary" type="button">${icon('send', 'sm')}<span>${esc(t('dm_send'))}</span></button>
            <button id="a-toggle" class="btn sm outline" type="button" title="${esc(t('audio_gain_title'))}">${icon('sliders', 'sm')}<span>${esc(t('audio_panel_toggle'))}</span></button>
          </div>
          <div class="audio-panel" id="a-panel" hidden>
            <span class="audio-label" title="${esc(t('audio_gain_title'))}">${icon('volume', 'sm')}<span>${esc(t('audio_gain_title'))}</span></span>
            <input id="a-gain" class="gain-slider" type="range" min="0" max="300" value="100">
            <span id="a-pct" class="pct">100%</span>
            <button id="a-reset" class="btn sm outline" type="button" title="${esc(t('audio_reset'))}">100%</button>
            <label class="switch"><input id="a-loud" type="checkbox"><span class="track"></span><span>${esc(t('audio_loudness'))}</span></label>
          </div>
        </div>
      </div>
      <aside class="card side">
        <div class="tabs">
          <button class="active" data-tab="chat">${esc(t('tab_chat'))}</button>
          <button data-tab="playlist">${esc(t('tab_playlist'))}</button>
          <button data-tab="members">${esc(t('tab_members'))}</button>
        </div>
        <div id="tab-chat" class="pane"><div class="empty-state" id="chat-empty">${icon('chat')}<span>${esc(t('chat_empty'))}</span></div></div>
        <div id="tab-playlist" class="pane" hidden></div>
        <div id="tab-members" class="pane" hidden></div>
        <form id="chat-form" class="row" style="margin-top:10px">
          <input name="text" placeholder="${esc(t('chat_ph'))}" class="grow" autocomplete="off">
          <button class="btn sm primary" type="submit">${icon('send', 'sm')}</button>
        </form>
      </aside>
    </div>`;
}

export function renderShortcutsHtml() {
  const rows = [
    ['Space / K', t('sc_play')],
    ['← / →', t('sc_seek5')],
    ['J / L', t('sc_seek10')],
    ['↑ / ↓', t('sc_vol')],
    ['M', t('sc_mute')],
    ['F', t('sc_fs')],
    ['T', t('sc_theater')],
    ['D', t('sc_dm')],
    ['C', t('sc_focus_dm')],
    ['P', t('sc_pip')],
    ['[ / ]', t('sc_speed')],
    ['0 – 9', t('sc_pct')],
    ['?', t('sc_help')],
  ];
  return `
    <div class="modal-head">
      <h3>${esc(t('shortcuts_title'))}</h3>
      <button class="btn icon-btn ghost" id="sc-close" type="button">${icon('close', 'sm')}</button>
    </div>
    <div class="shortcuts-grid">
      ${rows.map(([k, desc]) => `<div class="sc-row"><kbd>${esc(k)}</kbd><span>${esc(desc)}</span></div>`).join('')}
    </div>`;
}

export function updateGainSliderStyle(slider, pctEl, pct) {
  const fill = `${Math.min(100, Math.max(0, (pct / 300) * 100)).toFixed(1)}%`;
  const boost = pct > 100;
  slider.style.setProperty('--gain-fill', fill);
  slider.style.setProperty('--gain-color', boost ? (pct >= 200 ? 'var(--rose)' : 'var(--amber)') : 'var(--accent)');
  pctEl.textContent = `${pct}%`;
  pctEl.classList.toggle('boost', boost);
}

export function appendChatBubble(pane, name, text) {
  const empty = $('#chat-empty', pane);
  if (empty) empty.remove();
  const ts = new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  const div = document.createElement('div');
  div.className = 'chat-msg';
  div.innerHTML = `<div class="chat-meta"><b>${esc(name)}</b><time>${ts}</time></div><div>${esc(text)}</div>`;
  pane.appendChild(div);
  pane.scrollTop = pane.scrollHeight;
}

export function renderMembersList(el, members, mySessionId, isHost, onTransfer) {
  el.innerHTML = `<ul class="list">${members.map((m) => {
    const ch = esc((m.username || '?').slice(0, 1).toUpperCase());
    return `<li>
      <span class="avatar">${ch}</span>
      <span class="grow">${m.is_host ? `<span class="crown">${icon('crown', 'sm')}</span> ` : ''}${esc(m.username)}${m.session_id === mySessionId ? `<small class="hint">${esc(t('members_you'))}</small>` : ''}</span>
      ${isHost && m.session_id !== mySessionId ? `<button class="btn sm ghost" data-host="${esc(m.session_id)}">${esc(t('members_make_host'))}</button>` : ''}
    </li>`;
  }).join('')}</ul>`;
  el.querySelectorAll('[data-host]').forEach((b) => { b.onclick = () => onTransfer(b.dataset.host); });
}

export function renderPlaylistPanel(el, playlist, currentMedia, onAdd, onPlay, onDel) {
  el.innerHTML = `<div class="row" style="margin-bottom:8px"><button id="pl-add" class="btn sm primary grow">${icon('plus', 'sm')}<span>${esc(t('playlist_add'))}</span></button></div>
    <ul class="list">${playlist.map((it) => `
      <li class="click ${currentMedia?.id === it.media.id ? 'active' : ''}" data-play="${esc(it.id)}">
        ${icon(currentMedia?.id === it.media.id ? 'play' : 'video', 'sm')}
        <span class="grow" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(it.media.title)}${it.media.duration_secs ? ` <small class="hint">${formatTime(it.media.duration_secs)}</small>` : ''}</span>
        <button class="btn icon-btn ghost danger" data-del="${esc(it.id)}" title="${esc(t('delete'))}">${icon('close', 'sm')}</button>
      </li>`).join('') || `<li class="hint">${esc(t('playlist_empty'))}</li>`}</ul>`;
  $('#pl-add', el).onclick = onAdd;
  el.querySelectorAll('[data-play]').forEach((li) => {
    li.onclick = (e) => { if (!e.target.closest('[data-del]')) onPlay(li.dataset.play); };
  });
  el.querySelectorAll('[data-del]').forEach((b) => {
    b.onclick = (e) => { e.stopPropagation(); onDel(b.dataset.del); };
  });
}
