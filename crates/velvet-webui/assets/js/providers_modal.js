import { api } from './api.js';
import { t } from './i18n.js';
import { icon } from './icons.js';
import {
  bindAuthTabs,
  bindBilibiliAuth,
  renderAlistAuthSection,
  renderBilibiliAuthSection,
} from './providers_auth.js';
import { $, closeModal, esc, openModal, toast } from './ui.js';

function authPill(p) {
  const o = p.options || {};
  if (p.kind === 'alist') {
    if (o.token) return `<span class="badge ok">${esc(t('auth_has_token'))}</span>`;
    if (o.username) return `<span class="badge ok">${esc(t('auth_has_account'))}</span>`;
    return `<span class="badge warn">${esc(t('auth_not_logged'))}</span>`;
  }
  if (p.kind === 'bilibili') {
    if (o.cookie) return `<span class="badge ok">${esc(t('auth_has_cookie'))}</span>`;
    return `<span class="badge warn">${esc(t('auth_not_logged'))}</span>`;
  }
  return '';
}

function defaultHostName(ep) {
  try { return new URL(ep).host || 'OpenList'; } catch { return 'OpenList'; }
}

export async function showProvidersModal(initialTab = 'bilibili', onChanged = null) {
  let activeTab = ['bilibili', 'alist', 'local'].includes(initialTab) ? initialTab : 'bilibili';
  let pollTimer = null;
  let editing = null;
  const stopPoll = () => { if (pollTimer) { clearInterval(pollTimer); pollTimer = null; } };
  const setPoll = (id) => { stopPoll(); pollTimer = id; };

  const box = openModal(`
    <div class="modal-head">
      <h3>${esc(t('providers_title'))}</h3>
      <button type="button" class="btn ghost icon-btn" id="m-x">${icon('close', 'sm')}</button>
    </div>
    <div class="cat-tabs" id="prov-cat-tabs">
      <button type="button" class="cat-tab" data-cat="bilibili">${esc(t('tab_bili_accounts'))}</button>
      <button type="button" class="cat-tab" data-cat="alist">${esc(t('tab_openlist'))}</button>
      <button type="button" class="cat-tab" data-cat="local">${esc(t('tab_local_dir'))}</button>
    </div>
    <div id="prov-body" class="hint">${esc(t('loading'))}</div>
  `, true);

  $('#m-x', box).onclick = () => { stopPoll(); closeModal(); if (onChanged) onChanged(); };

  const render = async () => {
    stopPoll();
    box.querySelectorAll('#prov-cat-tabs .cat-tab').forEach((b) => {
      b.classList.toggle('active', b.dataset.cat === activeTab);
    });
    try {
      const res = await api.listProviders();
      const all = res?.providers || [];
      const list = all.filter((p) => p.kind === activeTab);
      const isEdit = Boolean(editing && editing.kind === activeTab);
      const opts = isEdit ? (editing.options || {}) : {};

      const listHtml = list.length
        ? `<ul class="list" style="margin-bottom:14px">${list.map((p) => `
            <li class="prov-item">
              ${icon(p.kind === 'local' ? 'folder' : p.kind === 'bilibili' ? 'user' : 'server', 'sm')}
              <span class="grow"><b>${esc(p.name)}</b> ${authPill(p)}${p.kind !== 'bilibili' ? `<br><small class="hint">${esc(p.endpoint)}</small>` : ''}</span>
              <span class="prov-actions">
                ${p.kind !== 'bilibili' ? `<button class="btn sm ghost" type="button" data-edit="${esc(p.id)}">${esc(t('edit'))}</button>` : ''}
                <button class="btn sm ghost danger" type="button" data-del="${esc(p.id)}">${icon('trash', 'sm')}<span>${esc(t('delete'))}</span></button>
              </span>
            </li>`).join('')}</ul>`
        : `<p class="hint" style="margin:4px 0 12px">${esc(activeTab === 'bilibili' ? t('bili_no_accounts') : activeTab === 'alist' ? t('alist_no_sources') : t('local_no_sources'))}</p>`;

      let formHtml = '';
      if (activeTab === 'bilibili') {
        formHtml = `<div id="bili-add-card" class="card" style="padding:14px">${renderBilibiliAuthSection({}, 'qr')}</div>`;
      } else if (activeTab === 'alist') {
        formHtml = `
          <form id="alist-form" class="card" style="padding:14px">
            <div class="row between" style="margin-bottom:6px">
              <b>${esc(isEdit ? t('edit_provider') : t('tab_openlist'))}</b>
              ${isEdit ? `<button type="button" class="btn sm ghost" id="btn-cancel-edit">${esc(t('prov_cancel_edit'))}</button>` : ''}
            </div>
            <div class="form-grid">
              <label>${esc(t('prov_endpoint'))}<input name="endpoint" value="${esc(isEdit ? editing.endpoint : '')}" placeholder="${esc(t('prov_alist_ep_ph'))}" required></label>
              <label>${esc(t('prov_name'))}<input name="name" value="${esc(isEdit ? editing.name : '')}" placeholder="${esc(t('alist_name_ph'))}"></label>
            </div>
            <div class="form-grid">
              <label>${esc(t('prov_root_path'))}<input name="root_path" value="${esc(opts.root_path || '')}" placeholder="${esc(t('prov_root_path_ph'))}"></label>
              <label>${esc(t('prov_dir_pwd'))}<input name="dir_password" type="password" placeholder="${esc(t('prov_dir_pwd_ph'))}"></label>
            </div>
            ${renderAlistAuthSection(opts, 'account', isEdit)}
            <div class="row" style="justify-content:flex-end;margin-top:8px">
              <button class="btn primary sm" type="submit">${icon('plus', 'sm')}<span>${esc(isEdit ? t('save_provider') : t('alist_login_add'))}</span></button>
            </div>
          </form>`;
      } else {
        formHtml = `
          <form id="local-form" class="card" style="padding:14px">
            <div class="row between" style="margin-bottom:6px">
              <b>${esc(isEdit ? t('edit_provider') : t('tab_local_dir'))}</b>
              ${isEdit ? `<button type="button" class="btn sm ghost" id="btn-cancel-edit">${esc(t('prov_cancel_edit'))}</button>` : ''}
            </div>
            <div class="form-grid">
              <label>${esc(t('prov_name'))}<input name="name" value="${esc(isEdit ? editing.name : '')}" placeholder="${esc(t('local_name_ph'))}" required></label>
              <label>${esc(t('prov_local_path'))}<input name="endpoint" value="${esc(isEdit ? editing.endpoint : '')}" placeholder="${esc(t('prov_local_ph'))}" required></label>
            </div>
            <div class="row" style="justify-content:flex-end;margin-top:8px">
              <button class="btn primary sm" type="submit">${icon('plus', 'sm')}<span>${esc(isEdit ? t('save_provider') : t('add_provider'))}</span></button>
            </div>
          </form>`;
      }

      $('#prov-body', box).innerHTML = listHtml + formHtml;

      box.querySelectorAll('[data-edit]').forEach((b) => {
        b.onclick = () => { editing = list.find((x) => x.id === b.dataset.edit) || null; render(); };
      });
      box.querySelectorAll('[data-del]').forEach((b) => {
        b.onclick = async () => {
          try {
            await api.deleteProvider(b.dataset.del);
            if (editing?.id === b.dataset.del) editing = null;
            toast(t('prov_deleted'));
            await render();
          } catch (err) { toast(err.message, true); }
        };
      });
      const cancelBtn = $('#btn-cancel-edit', box);
      if (cancelBtn) cancelBtn.onclick = () => { editing = null; render(); };

      if (activeTab === 'bilibili') {
        bindBilibiliAuth($('#bili-add-card', box), null, { stopPoll, setPoll, onUpdated: render });
      } else if (activeTab === 'alist') {
        const form = $('#alist-form', box);
        bindAuthTabs(form, 'alist');
        form.onsubmit = async (e) => {
          e.preventDefault();
          const stEl = $('#alist-auth-status', form);
          const endpoint = form.elements.endpoint.value.trim();
          const name = form.elements.name.value.trim() || defaultHostName(endpoint);
          const username = form.elements.username?.value?.trim() || null;
          const password = form.elements.password?.value || null;
          const otp_code = form.elements.otp_code?.value?.trim() || null;
          const token = form.elements.token?.value?.trim() || null;
          const options = { ...(isEdit ? editing.options : {}) };
          const rp = form.elements.root_path?.value?.trim();
          if (rp) options.root_path = rp; else delete options.root_path;
          const dp = form.elements.dir_password?.value?.trim();
          if (dp) options.dir_password = dp;
          if (username) options.username = username;
          if (password) options.password = password;
          if (token) options.token = token;
          try {
            if (username || password || token) {
              stEl.className = 'auth-status grow';
              stEl.textContent = t('prov_alist_testing');
              const loginRes = await api.alistLogin({ provider_id: isEdit ? editing.id : null, endpoint, username, password, otp_code, token });
              if (loginRes?.token) options.token = loginRes.token;
              if (loginRes?.username) options.username = loginRes.username;
            }
            if (isEdit) { await api.updateProvider(editing.id, { name, endpoint, options }); toast(t('prov_saved')); }
            else { await api.createProvider({ name, kind: 'alist', endpoint, options }); toast(t('prov_added')); }
            editing = null;
            await render();
          } catch (err) {
            stEl.className = 'auth-status grow err';
            stEl.textContent = err.message;
          }
        };
      } else {
        const form = $('#local-form', box);
        form.onsubmit = async (e) => {
          e.preventDefault();
          const name = form.elements.name.value.trim();
          const endpoint = form.elements.endpoint.value.trim();
          try {
            if (isEdit) { await api.updateProvider(editing.id, { name, endpoint }); toast(t('prov_saved')); }
            else { await api.createProvider({ name, kind: 'local', endpoint, options: {} }); toast(t('prov_added')); }
            editing = null;
            await render();
          } catch (err) { toast(err.message, true); }
        };
      }
    } catch (err) {
      $('#prov-body', box).innerHTML = `<p class="error">${esc(err.message)}</p>`;
    }
  };

  box.querySelectorAll('#prov-cat-tabs .cat-tab').forEach((btn) => {
    btn.onclick = () => { activeTab = btn.dataset.cat; editing = null; render(); };
  });

  await render();
}
