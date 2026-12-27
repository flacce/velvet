import { api } from './api.js';
import { t } from './i18n.js';
import { renderQrSvg } from './qr_svg.js';
import { $, esc, toast } from './ui.js';

export function parseBiliCookiesInput(raw) {
  const trimmed = String(raw || '').trim();
  if (!trimmed) return [];
  if (trimmed.startsWith('{')) {
    try {
      const obj = JSON.parse(trimmed);
      if (obj.cookies && typeof obj.cookies === 'object') {
        const cookie = Object.entries(obj.cookies).map(([k, v]) => `${k}=${v}`).join('; ');
        return cookie ? [{ uid: obj.cookies.DedeUserID || '', cookie }] : [];
      }
      const list = [];
      for (const [uid, entry] of Object.entries(obj)) {
        if (entry && entry.cookies && typeof entry.cookies === 'object') {
          const cookie = Object.entries(entry.cookies).map(([k, v]) => `${k}=${v}`).join('; ');
          if (cookie) list.push({ uid: entry.cookies.DedeUserID || uid, cookie });
        }
      }
      if (list.length) return list;
    } catch {
      // fall through to raw cookie string
    }
  }
  return [{ uid: '', cookie: trimmed }];
}

export function renderAccountChip(info) {
  if (!info || !info.logged_in) {
    return `<span class="hint">${esc(t('bili_logged_out'))}</span>`;
  }
  const avatar = info.face ? `<img src="${esc(info.face)}" alt="">` : '';
  const vip = info.is_vip ? `<span class="badge vip">${esc(info.vip_label || t('bili_vip_badge'))}</span>` : '';
  return `<div class="account-chip">${avatar}<b>${esc(info.uname || info.mid || t('default_bili_name'))}</b>${vip}</div>`;
}

export function renderAlistAuthSection(opts = {}, activeTab = 'account', isEdit = false) {
  return `
    <div class="auth-tabs" data-auth-tabs="alist">
      <button type="button" class="auth-tab ${activeTab === 'account' ? 'active' : ''}" data-tab="account">${esc(t('prov_tab_account'))}</button>
      <button type="button" class="auth-tab ${activeTab === 'token' ? 'active' : ''}" data-tab="token">${esc(t('prov_tab_token'))}</button>
    </div>
    <div data-pane="account" ${activeTab === 'account' ? '' : 'hidden'}>
      <div class="form-grid">
        <label>${esc(t('prov_alist_user'))}<input name="username" value="${esc(opts.username || '')}" placeholder="${esc(t('prov_alist_user_ph'))}"></label>
        <label>${esc(t('prov_alist_pwd'))}<input name="password" type="password" placeholder="${esc(isEdit ? t('prov_alist_pwd_ph') : t('alist_pwd_ph_new'))}"></label>
      </div>
      <label>${esc(t('prov_alist_otp'))}<input name="otp_code" inputmode="numeric" placeholder="${esc(t('prov_alist_otp_ph'))}"></label>
    </div>
    <div data-pane="token" ${activeTab === 'token' ? '' : 'hidden'}>
      <label>${esc(t('prov_alist_token'))}<input name="token" value="${esc(opts.token || '')}" placeholder="${esc(t('prov_alist_token_ph'))}"></label>
    </div>
    <div class="row" style="margin-top:8px">
      <span id="alist-auth-status" class="auth-status grow"></span>
    </div>`;
}

export function renderBilibiliAuthSection(opts = {}, activeTab = 'qr') {
  return `
    <p class="hint" style="margin:2px 0 8px">${esc(t('bili_add_tip'))}</p>
    <div class="auth-tabs" data-auth-tabs="bilibili">
      <button type="button" class="auth-tab ${activeTab === 'qr' ? 'active' : ''}" data-tab="qr">${esc(t('bili_tab_qr'))}</button>
      <button type="button" class="auth-tab ${activeTab === 'cookie' ? 'active' : ''}" data-tab="cookie">${esc(t('bili_tab_cookie'))}</button>
    </div>
    <div data-pane="qr" ${activeTab === 'qr' ? '' : 'hidden'}>
      <div class="qr-card">
        <div class="qr-frame" id="bili-qr-box"><span class="hint">${esc(t('bili_qr_auto_save'))}</span></div>
        <div id="bili-qr-status" class="auth-status" style="margin:0;text-align:center"></div>
        <button type="button" class="btn sm primary" id="btn-bili-qr-gen">${esc(t('bili_qr_gen'))}</button>
      </div>
    </div>
    <div data-pane="cookie" ${activeTab === 'cookie' ? '' : 'hidden'}>
      <label>${esc(t('bili_cookie_label'))}
        <textarea name="cookie" rows="4" placeholder="${esc(t('bili_cookie_ph'))}">${esc(opts.cookie || '')}</textarea>
      </label>
      <div class="row">
        <button type="button" class="btn sm primary" id="btn-bili-verify">${esc(t('bili_cookie_import'))}</button>
        <span id="bili-cookie-status" class="auth-status grow"></span>
      </div>
    </div>
    <div id="bili-account-box" style="margin-top:10px"></div>`;
}

export function bindAuthTabs(container, group) {
  container.querySelectorAll(`[data-auth-tabs="${group}"] [data-tab]`).forEach((btn) => {
    btn.onclick = () => {
      const tab = btn.dataset.tab;
      container.querySelectorAll(`[data-auth-tabs="${group}"] [data-tab]`).forEach((b) => b.classList.toggle('active', b === btn));
      container.querySelectorAll('[data-pane]').forEach((p) => { p.hidden = p.dataset.pane !== tab; });
    };
  });
}

async function saveBiliAccount(cookie, account, providerId) {
  const label = account?.uname || account?.mid || t('default_bili_name');
  const vipSuffix = account?.is_vip && account?.vip_label ? `（${account.vip_label}）` : '';
  const name = `哔哩哔哩 · ${label}${vipSuffix}`;
  if (providerId) {
    await api.updateProvider(providerId, { name, options: { cookie } });
  } else {
    await api.createProvider({ name, kind: 'bilibili', endpoint: 'https://www.bilibili.com', options: { cookie }, enabled: true });
  }
}

export function bindBilibiliAuth(root, providerId, { stopPoll, setPoll, onUpdated }) {
  const qrBox = $('#bili-qr-box', root);
  const qrStatus = $('#bili-qr-status', root);
  const qrBtn = $('#btn-bili-qr-gen', root);
  const verifyBtn = $('#btn-bili-verify', root);
  const cookieInput = root.querySelector('textarea[name="cookie"]');
  const cookieStatus = $('#bili-cookie-status', root);
  const accBox = $('#bili-account-box', root);

  bindAuthTabs(root, 'bilibili');
  root.querySelectorAll('[data-auth-tabs="bilibili"] [data-tab]').forEach((btn) => {
    const orig = btn.onclick;
    btn.onclick = () => { if (btn.dataset.tab !== 'qr') stopPoll(); orig(); };
  });

  if (qrBtn) {
    qrBtn.onclick = async () => {
      stopPoll();
      qrStatus.className = 'auth-status';
      qrStatus.textContent = t('bili_qr_loading');
      try {
        const gen = await api.bilibiliQrGenerate();
        qrBox.innerHTML = renderQrSvg(gen.url, { size: 168 });
        qrBtn.textContent = t('bili_qr_refresh');
        qrStatus.textContent = t('bili_qr_pending');
        setPoll(setInterval(async () => {
          try {
            const p = await api.bilibiliQrPoll(gen.qrcode_key, providerId || '');
            if (p.status === 'scanned') qrStatus.textContent = t('bili_qr_scanned');
            else if (p.status === 'expired') { stopPoll(); qrStatus.className = 'auth-status err'; qrStatus.textContent = t('bili_qr_expired'); }
            else if (p.status === 'confirmed') {
              stopPoll();
              if (!providerId && p.cookie) await saveBiliAccount(p.cookie, p.account, null);
              qrStatus.className = 'auth-status ok';
              qrStatus.textContent = t('bili_qr_confirmed');
              accBox.innerHTML = renderAccountChip(p.account);
              toast(t('prov_added'));
              if (onUpdated) onUpdated();
            }
          } catch (err) {
            stopPoll();
            qrStatus.className = 'auth-status err';
            qrStatus.textContent = err.message;
          }
        }, 2000));
      } catch (err) {
        qrStatus.className = 'auth-status err';
        qrStatus.textContent = err.message;
      }
    };
  }

  if (verifyBtn) {
    verifyBtn.onclick = async () => {
      const entries = parseBiliCookiesInput(cookieInput?.value);
      if (!entries.length) { toast(t('bili_cookie_invalid'), true); return; }
      cookieStatus.className = 'auth-status grow';
      cookieStatus.textContent = t('bili_cookie_verifying');
      verifyBtn.disabled = true;
      try {
        let imported = 0;
        let lastInfo = null;
        for (const item of entries) {
          const info = await api.bilibiliStatus({ provider_id: providerId || null, cookie: item.cookie, save: Boolean(providerId) });
          if (info?.logged_in) {
            if (!providerId) await saveBiliAccount(item.cookie, info, null);
            imported += 1;
            lastInfo = info;
          }
        }
        if (imported === 0) {
          cookieStatus.className = 'auth-status grow err';
          cookieStatus.textContent = t('bili_cookie_invalid');
        } else {
          accBox.innerHTML = renderAccountChip(lastInfo);
          cookieStatus.className = 'auth-status grow ok';
          cookieStatus.textContent = imported > 1 ? t('bili_cookie_multi_ok', { n: imported }) : t('bili_qr_confirmed');
          toast(imported > 1 ? t('bili_cookie_multi_ok', { n: imported }) : t('prov_added'));
          if (cookieInput && !providerId) cookieInput.value = '';
          if (onUpdated) onUpdated();
        }
      } catch (err) {
        cookieStatus.className = 'auth-status grow err';
        cookieStatus.textContent = err.message;
      } finally {
        verifyBtn.disabled = false;
      }
    };
  }
}
