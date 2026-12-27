import { api, getToken } from './api.js';
import { AudioEnhancer } from './audio.js';
import { DanmakuRenderer } from './danmaku.js';
import { t } from './i18n.js';
import { showMediaPickerModal } from './media_picker.js';
import { detectEngine, engineLabel, MediaPlayer } from './player.js';
import { appendChatBubble, DM_COLORS, renderMembersList, renderPlaylistPanel, renderRoomShell, updateGainSliderStyle } from './room_view.js';
import { $, toast } from './ui.js';

export function mountRoomView(root, { roomKey, onLeave }) {
  let ws = null, pingTimer = null, rttMs = 0, driftSecs = 0;
  let mySessionId = null, isHost = false, suppressSync = false;
  let members = [], playlist = [], currentMedia = null, resolvedRoomId = roomKey;
  let dmColor = DM_COLORS[0];
  let resolvedQuality = '', resolvedSourceTip = '';

  renderRoomShell(root);

  const video = $('#r-video', root), player = new MediaPlayer(video);
  const audio = new AudioEnhancer(video);
  const danmaku = new DanmakuRenderer($('#r-dm-canvas', root), video);
  audio.bindGestureResume();
  danmaku.start();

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

  $('#dm-on', root).checked = danmaku.prefs.enabled;
  $('#dm-op', root).value = danmaku.prefs.opacity;
  $('#dm-on', root).onchange = (e) => danmaku.setEnabled(e.target.checked);
  $('#dm-op', root).oninput = (e) => danmaku.setOpacity(e.target.value);
  root.querySelectorAll('#dm-swatches .swatch').forEach((sw) => {
    sw.onclick = () => {
      dmColor = sw.dataset.color;
      root.querySelectorAll('#dm-swatches .swatch').forEach((x) => x.classList.toggle('active', x === sw));
    };
  });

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

  const loadMedia = async (media) => {
    currentMedia = media;
    resolvedQuality = '';
    resolvedSourceTip = '';
    $('#r-empty', root).hidden = Boolean(media);
    const resBadge = $('#r-res', root);
    resBadge.hidden = true;
    resBadge.textContent = '';
    if (!media) { player.detach(); return; }
    try {
      const res = await api.resolveMedia({ provider_id: media.provider_id, provider_kind: media.provider_kind, target: media.source });
      const url = res?.resolved?.url || media.source;
      const eng = detectEngine(media, res?.resolved);
      const sniff = res?.resolved?.sniff;
      resolvedQuality = sniff?.reason || '';
      const kindLabel = t(`kind_${media.provider_kind}`) || media.provider_kind;
      resolvedSourceTip = [kindLabel, sniff?.mime_type, resolvedQuality].filter(Boolean).join(' · ');
      if (resolvedQuality) {
        resBadge.textContent = resolvedQuality;
        resBadge.title = resolvedSourceTip;
        resBadge.hidden = false;
      }
      $('#r-eng', root).textContent = engineLabel(eng, media, res?.resolved);
      $('#r-eng', root).title = resolvedSourceTip;
      await player.attach(url, eng, res?.resolved?.subtitles || media.subtitles);
      const [roomDm, extDm] = await Promise.all([
        api.listDanmaku(resolvedRoomId, media.id).catch(() => ({ items: [] })),
        media.provider_kind === 'bilibili'
          ? api.fetchMediaDanmaku(media.provider_id, media.provider_kind, media.source).catch(() => ({ items: [] }))
          : Promise.resolve({ items: [] }),
      ]);
      danmaku.load([...(extDm?.items || []), ...(roomDm?.items || [])]);
    } catch (e) { toast(e.message, true); }
  };

  const applyState = (st, serverMs) => {
    if (!st) return;
    if ((st.media?.id || null) !== (currentMedia?.id || null)) loadMedia(st.media);
    const elapsed = st.playing ? Math.max(0, (Date.now() - (serverMs || st.updated_at_ms)) / 1000) : 0;
    const target = Math.max(0, st.position_secs + elapsed * (st.playback_rate || 1) + rttMs / 2000);
    driftSecs = video.currentTime - target;
    $('#r-drift', root).textContent = t('drift_label', { d: `${driftSecs >= 0 ? '+' : ''}${driftSecs.toFixed(2)}` });
    suppressSync = true;
    if (Math.abs(driftSecs) > 1.5) video.currentTime = target;
    if (video.playbackRate !== (st.playback_rate || 1)) video.playbackRate = st.playback_rate || 1;
    if (st.playing && video.paused) video.play().catch(() => {});
    if (!st.playing && !video.paused) video.pause();
    setTimeout(() => { suppressSync = false; }, 120);
  };

  video.onplay = () => !suppressSync && sendWs({ type: 'play', position_secs: video.currentTime });
  video.onpause = () => !suppressSync && sendWs({ type: 'pause', position_secs: video.currentTime });
  video.onseeked = () => !suppressSync && sendWs({ type: 'seek', position_secs: video.currentTime });
  video.onratechange = () => !suppressSync && sendWs({ type: 'set_rate', playback_rate: video.playbackRate });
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
      pingTimer = setInterval(() => sendWs({ type: 'ping', client_time_ms: Date.now() }), 5000);
    };
    ws.onclose = () => {
      $('#r-dot', root).className = 'dot off';
      $('#r-ws', root).textContent = t('ws_disconnected');
      clearInterval(pingTimer);
    };
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.type === 'pong') { rttMs = Math.max(0, Date.now() - m.client_time_ms); $('#r-rtt', root).textContent = t('rtt_label', { ms: rttMs }); }
      else if (m.type === 'welcome') { mySessionId = m.session_id; isHost = m.member.is_host; members = m.members; renderMembers(); applyState(m.state, m.server_time_ms); }
      else if (m.type === 'state_sync') applyState(m.state, m.server_time_ms);
      else if (m.type === 'media_changed') { applyState(m.state); renderPlaylist(roomId); }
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

  const cleanup = () => { clearInterval(pingTimer); ws?.close(); danmaku.stop(); player.detach(); audio.destroy(); };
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
