import { api } from './api.js';
import { t } from './i18n.js';
import { icon } from './icons.js';
import { showProvidersModal } from './providers_modal.js';
import { $, closeModal, esc, formatBytes, openModal, toast } from './ui.js';

function renderBreadcrumbs(el, path, onNav) {
  const parts = path.split('/').filter(Boolean);
  let html = `<button type="button" data-bc="/">${icon('folder', 'sm')} ${esc(t('mp_root'))}</button>`;
  let acc = '';
  for (const part of parts) {
    acc += `/${part}`;
    html += `<span>/</span><button type="button" data-bc="${esc(acc)}">${esc(part)}</button>`;
  }
  el.innerHTML = html;
  el.querySelectorAll('[data-bc]').forEach((b) => { b.onclick = () => onNav(b.dataset.bc); });
}

export async function showMediaPickerModal(roomId, onAdded) {
  const box = openModal(`
    <div class="modal-head">
      <h3>${esc(t('mp_title'))}</h3>
      <button type="button" class="btn ghost icon-btn" id="m-x">${icon('close', 'sm')}</button>
    </div>
    <div class="cat-tabs" id="mp-tabs">
      <button type="button" class="cat-tab" data-tab="bilibili">${esc(t('kind_bilibili'))}</button>
      <button type="button" class="cat-tab" data-tab="alist">${esc(t('tab_openlist'))}</button>
      <button type="button" class="cat-tab" data-tab="local">${esc(t('tab_local_dir'))}</button>
      <button type="button" class="cat-tab" data-tab="direct">${esc(t('tab_direct_url'))}</button>
    </div>
    <div id="mp-body" class="hint">${esc(t('mp_loading'))}</div>
  `, true);
  $('#m-x', box).onclick = closeModal;

  let providers = [];
  try { providers = (await api.listProviders())?.providers || []; } catch (e) { toast(e.message, true); }

  const biliList = providers.filter((p) => p.kind === 'bilibili');
  const alistList = providers.filter((p) => p.kind === 'alist');
  const localList = providers.filter((p) => p.kind === 'local');
  let activeTab = biliList.length ? 'bilibili' : alistList.length ? 'alist' : localList.length ? 'local' : 'bilibili';

  const submitDirectOrBili = async (providerKind, providerId, target, customTitle) => {
    const res = await api.resolveMedia({ provider_id: providerId || null, provider_kind: providerKind, target });
    const title = customTitle || res?.resolved?.title || target.split('/').pop() || t('default_media_title');
    const created = await api.addPlaylistItem(roomId, {
      title,
      provider_id: providerId || null,
      provider_kind: providerKind,
      source: target,
      duration_secs: res?.resolved?.duration_secs ?? null,
      headers: res?.resolved?.headers || {},
      subtitles: res?.resolved?.subtitles || [],
    });
    closeModal();
    onAdded(created);
  };

  const renderBrowseTab = async (kind, list, emptyMsg) => {
    const body = $('#mp-body', box);
    if (!list.length) {
      body.innerHTML = `<div class="picker-empty">${icon('server')}<p style="margin:0">${esc(emptyMsg)}</p>
        <button type="button" class="btn primary sm" id="mp-go-add">${esc(t('go_add_source'))}</button></div>`;
      $('#mp-go-add', body).onclick = () => showProvidersModal(kind, () => showMediaPickerModal(roomId, onAdded));
      return;
    }
    body.innerHTML = `
      <div class="row" style="margin-bottom:8px">
        <select id="mp-prov" class="grow">${list.map((p) => `<option value="${esc(p.id)}">${esc(p.name)}</option>`).join('')}</select>
        <button id="mp-up" class="btn sm outline" type="button">${icon('up', 'sm')}<span>${esc(t('mp_up'))}</span></button>
      </div>
      <div id="mp-bc" class="breadcrumbs"></div>
      <ul id="mp-list" class="list" style="max-height:320px;overflow:auto"></ul>`;
    let curPath = '/';
    const provSel = $('#mp-prov', body);
    const bcEl = $('#mp-bc', body);
    const browse = async (path) => {
      curPath = path || '/';
      renderBreadcrumbs(bcEl, curPath, browse);
      const ul = $('#mp-list', body);
      ul.innerHTML = `<li class="hint">${esc(t('loading'))}</li>`;
      try {
        const res = await api.browseMedia(provSel.value, curPath);
        ul.innerHTML = (res?.entries || []).map((en) => {
          const size = !en.is_dir && en.size ? `<span class="size-tag">${esc(formatBytes(en.size))}</span>` : '';
          return `<li class="click" data-path="${esc(en.path)}" data-dir="${en.is_dir ? '1' : '0'}" data-name="${esc(en.name)}">
            ${icon(en.is_dir ? 'folder' : 'video', 'sm')}<span class="grow">${esc(en.name)}</span>${size}
            ${en.is_dir ? '' : `<span class="badge">${esc(t('mp_add'))}</span>`}
          </li>`;
        }).join('') || `<li class="hint">${esc(t('mp_empty_dir'))}</li>`;
        ul.querySelectorAll('li[data-path]').forEach((li) => {
          li.onclick = async () => {
            if (li.dataset.dir === '1') return browse(li.dataset.path);
            const created = await api.addPlaylistItem(roomId, {
              title: li.dataset.name, provider_id: provSel.value, provider_kind: kind, source: li.dataset.path,
            });
            closeModal();
            onAdded(created);
          };
        });
      } catch (err) { ul.innerHTML = `<li class="error">${esc(err.message)}</li>`; }
    };
    provSel.onchange = () => browse('/');
    $('#mp-up', body).onclick = () => { const p = curPath.split('/').filter(Boolean); p.pop(); browse('/' + p.join('/')); };
    await browse('/');
  };

  const renderTab = async () => {
    box.querySelectorAll('#mp-tabs .cat-tab').forEach((b) => b.classList.toggle('active', b.dataset.tab === activeTab));
    const body = $('#mp-body', box);

    if (activeTab === 'bilibili') {
      body.innerHTML = `
        <form id="mp-bili-form">
          <div class="row" style="margin-bottom:8px">
            <select name="provider_id" class="grow">
              ${biliList.map((p) => `<option value="${esc(p.id)}">${esc(p.name)}</option>`).join('')}
              <option value="">${esc(t('bili_guest_account'))}</option>
            </select>
            <button type="button" class="btn sm ghost" id="mp-bili-mgr">${icon('user', 'sm')}<span>${esc(t('bili_manage_accounts'))}</span></button>
          </div>
          <input name="target" placeholder="${esc(t('bili_bv_ph'))}" required>
          <input name="title" placeholder="${esc(t('mp_title_ph'))}" style="margin-top:8px">
          <div class="row" style="justify-content:flex-end;margin-top:12px">
            <button type="button" class="btn sm outline" id="mp-bili-parts">${esc(t('bili_load_parts'))}</button>
            <button type="submit" class="btn primary sm">${icon('play', 'sm')}<span>${esc(t('bili_play_now'))}</span></button>
          </div>
        </form>
        <ul id="mp-parts-list" class="list" style="max-height:220px;overflow:auto;margin-top:10px"></ul>`;
      $('#mp-bili-mgr', body).onclick = () => showProvidersModal('bilibili', () => showMediaPickerModal(roomId, onAdded));
      const form = $('#mp-bili-form', body);
      form.onsubmit = async (e) => {
        e.preventDefault();
        try { await submitDirectOrBili('bilibili', form.elements.provider_id.value, form.elements.target.value.trim(), form.elements.title.value.trim()); }
        catch (err) { toast(err.message, true); }
      };
      $('#mp-bili-parts', body).onclick = async () => {
        const target = form.elements.target.value.trim();
        const pid = form.elements.provider_id.value;
        const ul = $('#mp-parts-list', body);
        if (!target || !pid) { toast(t('bili_no_parts'), true); return; }
        ul.innerHTML = `<li class="hint">${esc(t('loading'))}</li>`;
        try {
          const res = await api.browseMedia(pid, target);
          const entries = res?.entries || [];
          ul.innerHTML = entries.map((en) => `<li class="click" data-url="${esc(en.path)}" data-name="${esc(en.name)}">${icon('play', 'sm')}<span class="grow">${esc(en.name)}</span><span class="badge">${esc(t('mp_add'))}</span></li>`).join('') || `<li class="hint">${esc(t('bili_no_parts'))}</li>`;
          ul.querySelectorAll('[data-url]').forEach((li) => {
            li.onclick = async () => {
              try { await submitDirectOrBili('bilibili', pid, li.dataset.url, li.dataset.name); }
              catch (err) { toast(err.message, true); }
            };
          });
        } catch (err) { ul.innerHTML = `<li class="error">${esc(err.message)}</li>`; }
      };
      return;
    }

    if (activeTab === 'alist') return renderBrowseTab('alist', alistList, t('alist_no_sources'));
    if (activeTab === 'local') return renderBrowseTab('local', localList, t('local_no_sources'));

    body.innerHTML = `
      <form id="mp-direct-form">
        <input name="target" placeholder="${esc(t('direct_url_ph'))}" required>
        <input name="title" placeholder="${esc(t('mp_title_ph'))}" style="margin-top:8px">
        <div class="row" style="justify-content:flex-end;margin-top:12px">
          <button type="submit" class="btn primary sm">${icon('play', 'sm')}<span>${esc(t('bili_play_now'))}</span></button>
        </div>
      </form>`;
    $('#mp-direct-form', body).onsubmit = async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      try { await submitDirectOrBili('direct', null, fd.get('target').trim(), fd.get('title').trim()); }
      catch (err) { toast(err.message, true); }
    };
  };

  box.querySelectorAll('#mp-tabs .cat-tab').forEach((btn) => {
    btn.onclick = () => { activeTab = btn.dataset.tab; renderTab(); };
  });
  await renderTab();
}
