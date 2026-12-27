import { api } from './api.js';
import { t } from './i18n.js';
import { icon } from './icons.js';
import { showProvidersModal } from './providers_modal.js';
import { $, closeModal, esc, openModal, toast } from './ui.js';

export { showProvidersModal };

export async function renderLobby(root, { user, onEnterRoom }) {
  root.innerHTML = `
    <section class="lobby-banner">
      <div>
        <h2>${esc(t('lobby_title'))}</h2>
        <p>${esc(t('lobby_subtitle'))}</p>
      </div>
      <div class="row">
        <button id="btn-lobby-prov" class="btn outline">${icon('server', 'sm')}<span>${esc(t('providers'))}</span></button>
        <button id="btn-refresh-rooms" class="btn ghost">${icon('refresh', 'sm')}<span>${esc(t('refresh'))}</span></button>
        <button id="btn-create-room" class="btn primary">${icon('plus', 'sm')}<span>${esc(t('create_room'))}</span></button>
      </div>
    </section>
    <div id="room-grid" class="grid"><div class="card empty-state">${icon('film')}<p>${esc(t('loading_rooms'))}</p></div></div>
  `;

  const load = async () => {
    try {
      const data = await api.listRooms();
      const rooms = Array.isArray(data) ? data : data?.rooms || [];
      const grid = $('#room-grid', root);
      if (!rooms.length) {
        grid.innerHTML = `<div class="card empty-state" style="grid-column:1/-1">${icon('film')}<p>${esc(t('no_rooms'))}</p></div>`;
        return;
      }
      grid.innerHTML = rooms
        .map((s) => {
          const r = s.room || s;
          const online = s.member_count ?? 0;
          const canDel = user?.role === 'admin' || r.owner_id === user?.id;
          return `<article class="card room-card" data-join="${esc(r.id)}" data-slug="${esc(r.slug)}" data-locked="${r.has_password ? '1' : '0'}" data-name="${esc(r.name)}">
            <div class="row between" style="flex-wrap:nowrap">
              <h3 class="grow">${esc(r.name)}</h3>
              ${r.has_password ? `<span class="badge warn" title="${esc(t('room_locked'))}">${icon('lock', 'sm')}</span>` : ''}
              ${canDel ? `<button class="btn icon-btn ghost danger" type="button" data-del-room="${esc(r.id)}" data-del-name="${esc(r.name)}" title="${esc(t('room_delete'))}">${icon('trash', 'sm')}</button>` : ''}
            </div>
            <p class="hint" style="margin:0">${esc(r.description || t('room_no_desc'))}</p>
            ${s.current_media_title ? `<div class="room-now">${icon('play', 'sm')}<span>${esc(t('room_now_playing', { title: s.current_media_title }))}</span></div>` : ''}
            <div class="row between" style="margin-top:auto;padding-top:6px">
              <span class="badge ${online > 0 ? 'ok' : ''}">${icon('users', 'sm')}<span>${esc(t('room_online', { n: online }))}</span></span>
              <button class="btn primary sm" type="button">${esc(t('room_join'))}</button>
            </div>
          </article>`;
        })
        .join('');
      grid.querySelectorAll('[data-del-room]').forEach((btn) => {
        btn.onclick = async (e) => {
          e.stopPropagation();
          if (!window.confirm(t('room_delete_confirm', { name: btn.dataset.delName }))) return;
          try {
            await api.deleteRoom(btn.dataset.delRoom);
            toast(t('room_deleted'));
            await load();
          } catch (err) {
            toast(err.message, true);
          }
        };
      });
      grid.querySelectorAll('[data-join]').forEach((card) => {
        card.onclick = () => {
          const target = card.dataset.slug || card.dataset.join;
          if (card.dataset.locked === '1') {
            showJoinPasswordModal(card.dataset.join, target, card.dataset.name, onEnterRoom);
          } else {
            onEnterRoom(target);
          }
        };
      });
    } catch (e) {
      toast(e.message, true);
    }
  };

  $('#btn-lobby-prov', root).onclick = () => showProvidersModal();
  $('#btn-refresh-rooms', root).onclick = load;
  $('#btn-create-room', root).onclick = () => showCreateRoomModal(user, onEnterRoom);
  await load();
}

function showJoinPasswordModal(roomId, slugOrId, roomName, onEnterRoom) {
  const box = openModal(`
    <div class="modal-head">
      <h3>${esc(t('room_pwd_prompt', { name: roomName }))}</h3>
      <button type="button" class="btn ghost icon-btn" id="m-x">${icon('close', 'sm')}</button>
    </div>
    <form id="join-pwd-form">
      <label>${esc(t('room_pwd'))}<input name="password" type="password" required autocomplete="off"></label>
      <p id="join-pwd-err" class="error"></p>
      <div class="row" style="margin-top:14px;justify-content:flex-end">
        <button type="button" class="btn ghost" id="m-cancel">${esc(t('cancel'))}</button>
        <button type="submit" class="btn primary">${esc(t('room_pwd_enter'))}</button>
      </div>
    </form>
  `);
  $('#m-x', box).onclick = closeModal;
  $('#m-cancel', box).onclick = closeModal;
  $('#join-pwd-form', box).onsubmit = async (e) => {
    e.preventDefault();
    const errEl = $('#join-pwd-err', box);
    errEl.textContent = '';
    const password = new FormData(e.target).get('password');
    try {
      await api.joinRoom(roomId, { password });
      closeModal();
      onEnterRoom(slugOrId);
    } catch (err) {
      errEl.textContent = err.message;
    }
  };
}

function showCreateRoomModal(user, onEnterRoom) {
  const box = openModal(`
    <div class="modal-head">
      <h3>${esc(t('create_room_title'))}</h3>
      <button type="button" class="btn ghost icon-btn" id="m-x">${icon('close', 'sm')}</button>
    </div>
    <form id="create-room-form">
      <label>${esc(t('room_name'))} <input name="name" required placeholder="${esc(t('room_name_ph'))}"></label>
      <label>${esc(t('room_slug'))} <input name="slug" placeholder="${esc(t('room_slug_ph'))}"></label>
      <label>${esc(t('room_desc'))} <input name="description" placeholder="${esc(t('room_desc_ph'))}"></label>
      <label>${esc(t('room_pwd'))} <input name="password" type="password" placeholder="${esc(t('room_pwd_ph'))}"></label>
      <label class="switch" style="margin-top:12px">
        <input name="allow_guest_control" type="checkbox"><span class="track"></span>
        <span>${esc(t('allow_guest_control'))}</span>
      </label>
      <div class="row" style="margin-top:18px;justify-content:flex-end">
        <button type="button" class="btn ghost" id="m-cancel">${esc(t('cancel'))}</button>
        <button type="submit" class="btn primary">${esc(t('create'))}</button>
      </div>
    </form>
  `);
  $('#m-x', box).onclick = closeModal;
  $('#m-cancel', box).onclick = closeModal;
  $('#create-room-form', box).onsubmit = async (e) => {
    e.preventDefault();
    const fd = new FormData(e.target);
    try {
      const res = await api.createRoom({
        name: fd.get('name').trim(),
        slug: fd.get('slug').trim() || null,
        description: fd.get('description').trim() || null,
        password: fd.get('password') || null,
        settings: { allow_guest_control: Boolean(fd.get('allow_guest_control')) },
      });
      const r = res.room || res;
      closeModal();
      onEnterRoom(r.slug || r.id);
    } catch (err) {
      toast(err.message, true);
    }
  };
}
