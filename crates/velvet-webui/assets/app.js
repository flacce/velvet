import { api, getToken, setToken } from './js/api.js';
import { applyStaticI18n, onLangChange, t, toggleLang } from './js/i18n.js';
import { icon } from './js/icons.js';
import { renderLobby, showProvidersModal } from './js/lobby.js';
import { mountRoomView } from './js/room.js';
import { $, toast } from './js/ui.js';
import { showChangePasswordModal, showUsersModal } from './js/users_modal.js';

let currentUser = null;
let unmountRoom = null;
let registerMode = false;
let allowRegistration = true;

const view = $('#view');
const authOverlay = $('#auth-overlay');
const authForm = $('#auth-form');
const authTitle = $('#auth-title');
const authHint = $('#auth-hint');
const nickRow = $('#nick-row');
const authToggle = $('#auth-toggle');
const authSubmit = $('#auth-submit');
const authError = $('#auth-error');

function updateAuthLabels() {
  authTitle.textContent = registerMode ? t('auth_register_title') : t('auth_login_title');
  authSubmit.textContent = registerMode ? t('auth_submit_register') : t('auth_submit_login');
  authToggle.textContent = registerMode ? t('auth_to_login') : t('auth_to_register');
  authToggle.hidden = !allowRegistration && !registerMode;
  if (registerMode) {
    authHint.textContent = t('auth_register_hint');
  } else if (!allowRegistration) {
    authHint.textContent = t('auth_reg_disabled');
  } else {
    authHint.innerHTML = t('auth_hint');
  }
}

function updateTopbar() {
  const loggedIn = Boolean(currentUser);
  const isAdmin = currentUser?.role === 'admin';
  const whoami = $('#whoami');
  whoami.hidden = !loggedIn;
  whoami.title = t('change_pwd');
  whoami.innerHTML = loggedIn ? `${icon('user', 'sm')}<span></span>` : '';
  if (loggedIn) whoami.querySelector('span').textContent = currentUser.nickname || currentUser.username;

  const usersBtn = $('#btn-users');
  usersBtn.hidden = !isAdmin;
  usersBtn.innerHTML = `${icon('users', 'sm')}<span>${t('users_manage')}</span>`;

  const provBtn = $('#btn-providers');
  provBtn.hidden = !loggedIn;
  provBtn.innerHTML = `${icon('server', 'sm')}<span>${t('providers')}</span>`;

  const outBtn = $('#btn-logout');
  outBtn.hidden = !loggedIn;
  outBtn.innerHTML = `${icon('logout', 'sm')}<span>${t('logout')}</span>`;

  $('#btn-lang').textContent = t('lang_switch');
}

function setAuthMode(reg) {
  registerMode = reg;
  nickRow.hidden = !reg;
  authError.textContent = '';
  authForm.elements.username.placeholder = reg ? t('user_username_ph') : 'root';
  if (reg) {
    authForm.elements.username.value = '';
    authForm.elements.password.value = '';
    authForm.elements.nickname.value = '';
    authForm.elements.password.setAttribute('autocomplete', 'new-password');
  } else {
    authForm.elements.password.setAttribute('autocomplete', 'current-password');
  }
  updateAuthLabels();
}

function navigate(path) {
  if (location.pathname !== path) history.pushState({}, '', path);
  renderRoute();
}

async function renderRoute() {
  if (unmountRoom) {
    unmountRoom();
    unmountRoom = null;
  }
  if (!currentUser) {
    view.innerHTML = '';
    authOverlay.hidden = false;
    updateAuthLabels();
    return;
  }
  authOverlay.hidden = true;
  const match = location.pathname.match(/^\/rooms\/([^/]+)$/);
  if (match) {
    unmountRoom = mountRoomView(view, {
      roomKey: decodeURIComponent(match[1]),
      onLeave: () => navigate('/'),
    });
  } else {
    await renderLobby(view, {
      user: currentUser,
      onEnterRoom: (slugOrId) => navigate(`/rooms/${encodeURIComponent(slugOrId)}`),
    });
  }
}

authToggle.onclick = () => setAuthMode(!registerMode);

authForm.onsubmit = async (e) => {
  e.preventDefault();
  authError.textContent = '';
  const fd = new FormData(authForm);
  const username = fd.get('username').trim();
  const password = fd.get('password');
  const nickname = fd.get('nickname')?.trim();
  try {
    const res = registerMode
      ? await api.register(username, password, nickname)
      : await api.login(username, password);
    setToken(res.token);
    currentUser = res.user;
    updateTopbar();
    await renderRoute();
  } catch (err) {
    authError.textContent = err.message;
  }
};

$('#whoami').onclick = () => currentUser && showChangePasswordModal();
$('#btn-users').onclick = () => currentUser?.role === 'admin' && showUsersModal(currentUser);
$('#btn-providers').onclick = () => showProvidersModal();
$('#btn-lang').onclick = () => toggleLang();
$('#btn-logout').onclick = async () => {
  setToken('');
  currentUser = null;
  authForm.reset();
  setAuthMode(false);
  try {
    const info = await api.info();
    if (info && typeof info.allow_registration === 'boolean') allowRegistration = info.allow_registration;
  } catch { /* ignore */ }
  updateTopbar();
  renderRoute();
};
$('#brand').onclick = (e) => {
  e.preventDefault();
  navigate('/');
};
window.onpopstate = () => renderRoute();

onLangChange(() => {
  updateTopbar();
  updateAuthLabels();
  renderRoute();
});

async function boot() {
  applyStaticI18n();
  try {
    const info = await api.info();
    if (info && typeof info.allow_registration === 'boolean') {
      allowRegistration = info.allow_registration;
    }
  } catch {
    // keep default
  }
  if (getToken()) {
    try {
      const me = await api.me();
      currentUser = me.user;
    } catch {
      setToken('');
    }
  }
  updateTopbar();
  updateAuthLabels();
  await renderRoute();
}

boot().catch((e) => toast(e.message, true));
