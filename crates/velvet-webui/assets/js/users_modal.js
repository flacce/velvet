import { api } from './api.js';
import { t } from './i18n.js';
import { icon } from './icons.js';
import { $, closeModal, esc, openModal, toast } from './ui.js';

export function showChangePasswordModal() {
  const box = openModal(`
    <div class="modal-head">
      <h3>${esc(t('change_pwd'))}</h3>
      <button type="button" class="btn ghost icon-btn" id="m-x">${icon('close', 'sm')}</button>
    </div>
    <form id="chg-pwd-form">
      <label>${esc(t('old_pwd'))}<input name="old_password" type="password" required autocomplete="current-password"></label>
      <label>${esc(t('new_pwd'))}<input name="new_password" type="password" required minlength="4" autocomplete="new-password"></label>
      <p id="chg-pwd-err" class="error"></p>
      <div class="row" style="justify-content:flex-end;margin-top:12px">
        <button type="button" class="btn ghost" id="m-cancel">${esc(t('cancel'))}</button>
        <button type="submit" class="btn primary">${esc(t('save'))}</button>
      </div>
    </form>
  `);
  $('#m-x', box).onclick = closeModal;
  $('#m-cancel', box).onclick = closeModal;
  $('#chg-pwd-form', box).onsubmit = async (e) => {
    e.preventDefault();
    const errEl = $('#chg-pwd-err', box);
    errEl.textContent = '';
    const fd = new FormData(e.target);
    try {
      await api.changePassword(fd.get('old_password'), fd.get('new_password'));
      toast(t('pwd_changed'));
      closeModal();
    } catch (err) {
      errEl.textContent = err.message;
    }
  };
}

export async function showUsersModal(currentUser) {
  const box = openModal(`
    <div class="modal-head">
      <h3>${esc(t('users_title'))}</h3>
      <button type="button" class="btn ghost icon-btn" id="m-x">${icon('close', 'sm')}</button>
    </div>
    <div id="users-body" class="hint">${esc(t('loading'))}</div>
  `, true);
  $('#m-x', box).onclick = closeModal;

  const render = async () => {
    try {
      const [res, settings] = await Promise.all([
        api.listUsers(),
        api.getAdminSettings().catch(() => ({ allow_registration: false })),
      ]);
      const users = res?.users || [];
      const allowReg = Boolean(settings?.allow_registration);
      $('#users-body', box).innerHTML = `
        <div class="card row between" style="padding:12px 14px;margin-bottom:14px">
          <div class="grow">
            <b>${esc(t('admin_allow_reg'))}</b>
            <div class="hint">${esc(t('admin_allow_reg_desc'))}</div>
          </div>
          <label class="switch">
            <input id="toggle-allow-reg" type="checkbox" ${allowReg ? 'checked' : ''}><span class="track"></span>
          </label>
        </div>
        <ul class="list" style="margin-bottom:14px">
          ${users.map((u) => {
            const isSelf = u.id === currentUser?.id;
            const isAdmin = u.role === 'admin';
            return `<li class="prov-item">
              ${icon('user', 'sm')}
              <span class="grow">
                <b>${esc(u.username)}</b>
                ${u.nickname ? `<small class="hint">(${esc(u.nickname)})</small>` : ''}
                <span class="badge ${isAdmin ? 'eng' : ''}">${esc(t(isAdmin ? 'role_admin' : 'role_user'))}</span>
                <span class="badge ${u.banned ? 'warn' : 'ok'}">${esc(t(u.banned ? 'user_status_banned' : 'user_status_active'))}</span>
                ${isSelf ? `<span class="badge">${esc(t('user_self_badge'))}</span>` : ''}
              </span>
              <span class="prov-actions">
                <button class="btn sm ghost" type="button" data-pwd="${esc(u.id)}">${esc(t('user_reset_pwd'))}</button>
                ${!isSelf ? `<button class="btn sm ghost" type="button" data-role="${esc(u.id)}" data-next="${isAdmin ? 'user' : 'admin'}">${esc(t(isAdmin ? 'user_set_user' : 'user_set_admin'))}</button>` : ''}
                ${!isSelf ? `<button class="btn sm ghost" type="button" data-ban="${esc(u.id)}" data-next="${u.banned ? '0' : '1'}">${esc(t(u.banned ? 'user_unban' : 'user_ban'))}</button>` : ''}
                ${!isSelf ? `<button class="btn sm ghost danger" type="button" data-del="${esc(u.id)}" data-name="${esc(u.username)}">${icon('trash', 'sm')}<span>${esc(t('user_delete'))}</span></button>` : ''}
              </span>
            </li>`;
          }).join('') || `<li class="hint">${esc(t('user_empty'))}</li>`}
        </ul>
        <form id="user-create-form" class="card" style="padding:14px">
          <div style="margin-bottom:6px"><b>${esc(t('user_create'))}</b></div>
          <div class="form-grid">
            <label>${esc(t('user_username'))}<input name="username" required minlength="2" placeholder="${esc(t('user_username_ph'))}"></label>
            <label>${esc(t('user_password'))}<input name="password" type="password" required minlength="4" placeholder="${esc(t('user_password_ph'))}"></label>
            <label>${esc(t('user_nickname'))}<input name="nickname" placeholder="${esc(t('user_nickname_ph'))}"></label>
            <label>${esc(t('user_role'))}<select name="role">
              <option value="user">${esc(t('role_user'))}</option>
              <option value="admin">${esc(t('role_admin'))}</option>
            </select></label>
          </div>
          <div class="row" style="justify-content:flex-end;margin-top:10px">
            <button class="btn primary sm" type="submit">${icon('plus', 'sm')}<span>${esc(t('user_create'))}</span></button>
          </div>
        </form>
      `;

      const regToggle = $('#toggle-allow-reg', box);
      if (regToggle) {
        regToggle.onchange = async () => {
          try {
            const next = await api.updateAdminSettings({ allow_registration: regToggle.checked });
            toast(t(next?.allow_registration ? 'reg_opened' : 'reg_closed'));
          } catch (err) {
            regToggle.checked = !regToggle.checked;
            toast(err.message, true);
          }
        };
      }

      $('#user-create-form', box).onsubmit = async (e) => {
        e.preventDefault();
        const fd = new FormData(e.target);
        try {
          await api.adminCreateUser({
            username: fd.get('username').trim(),
            password: fd.get('password'),
            nickname: fd.get('nickname').trim() || null,
            role: fd.get('role'),
          });
          toast(t('user_created'));
          await render();
        } catch (err) {
          toast(err.message, true);
        }
      };

      box.querySelectorAll('[data-pwd]').forEach((b) => {
        b.onclick = async () => {
          const pw = window.prompt(t('user_pwd_new_ph'));
          if (!pw) return;
          try {
            await api.adminUpdateUser(b.dataset.pwd, { password: pw });
            toast(t('user_updated'));
          } catch (err) {
            toast(err.message, true);
          }
        };
      });
      box.querySelectorAll('[data-role]').forEach((b) => {
        b.onclick = async () => {
          try {
            await api.adminUpdateUser(b.dataset.role, { role: b.dataset.next });
            toast(t('user_updated'));
            await render();
          } catch (err) {
            toast(err.message, true);
          }
        };
      });
      box.querySelectorAll('[data-ban]').forEach((b) => {
        b.onclick = async () => {
          try {
            await api.adminUpdateUser(b.dataset.ban, { banned: b.dataset.next === '1' });
            toast(t('user_updated'));
            await render();
          } catch (err) {
            toast(err.message, true);
          }
        };
      });
      box.querySelectorAll('[data-del]').forEach((b) => {
        b.onclick = async () => {
          if (!window.confirm(t('user_delete_confirm', { name: b.dataset.name }))) return;
          try {
            await api.adminDeleteUser(b.dataset.del);
            toast(t('user_deleted'));
            await render();
          } catch (err) {
            toast(err.message, true);
          }
        };
      });
    } catch (err) {
      $('#users-body', box).innerHTML = `<p class="error">${esc(err.message)}</p>`;
    }
  };

  await render();
}
