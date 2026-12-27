const TOKEN_KEY = 'velvet_token';

export const getToken = () => localStorage.getItem(TOKEN_KEY) || '';
export const setToken = (t) => (t ? localStorage.setItem(TOKEN_KEY, t) : localStorage.removeItem(TOKEN_KEY));

async function req(method, path, body) {
  const headers = { Accept: 'application/json' };
  const token = getToken();
  if (token) headers.Authorization = `Bearer ${token}`;
  if (body !== undefined) headers['Content-Type'] = 'application/json';

  const res = await fetch(path, {
    method,
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });

  if (res.status === 204) return null;
  const text = await res.text();
  const data = text ? JSON.parse(text) : null;
  if (!res.ok) {
    const err = new Error(data?.message || res.statusText || `HTTP ${res.status}`);
    err.status = res.status;
    err.code = data?.code;
    throw err;
  }
  return data;
}

export const api = {
  info: () => req('GET', '/api/info'),
  login: (username, password) => req('POST', '/api/auth/login', { username, password }),
  register: (username, password, nickname) =>
    req('POST', '/api/auth/register', { username, password, nickname: nickname || null }),
  me: () => req('GET', '/api/auth/me'),
  changePassword: (oldPassword, newPassword) =>
    req('POST', '/api/auth/password', { old_password: oldPassword, new_password: newPassword }),
  listUsers: () => req('GET', '/api/admin/users'),
  adminCreateUser: (payload) => req('POST', '/api/admin/users', payload),
  adminUpdateUser: (id, payload) => req('PUT', `/api/admin/users/${encodeURIComponent(id)}`, payload),
  adminDeleteUser: (id) => req('DELETE', `/api/admin/users/${encodeURIComponent(id)}`),
  getAdminSettings: () => req('GET', '/api/admin/settings'),
  updateAdminSettings: (payload) => req('PUT', '/api/admin/settings', payload),

  listRooms: () => req('GET', '/api/rooms'),
  createRoom: (payload) => req('POST', '/api/rooms', payload),
  getRoom: (id) => req('GET', `/api/rooms/${encodeURIComponent(id)}`),
  joinRoom: (id, payload = {}) => req('POST', `/api/rooms/${encodeURIComponent(id)}/join`, payload),
  deleteRoom: (id) => req('DELETE', `/api/rooms/${encodeURIComponent(id)}`),

  addPlaylistItem: (roomId, item) => req('POST', `/api/rooms/${encodeURIComponent(roomId)}/playlist`, item),
  removePlaylistItem: (roomId, itemId) =>
    req('DELETE', `/api/rooms/${encodeURIComponent(roomId)}/playlist/${encodeURIComponent(itemId)}`),

  listProviders: () => req('GET', '/api/providers'),
  createProvider: (payload) => req('POST', '/api/providers', payload),
  updateProvider: (id, payload) => req('PUT', `/api/providers/${encodeURIComponent(id)}`, payload),
  deleteProvider: (id) => req('DELETE', `/api/providers/${encodeURIComponent(id)}`),
  alistLogin: (payload) => req('POST', '/api/providers/alist/login', payload),
  bilibiliQrGenerate: () => req('POST', '/api/providers/bilibili/qrcode/generate', {}),
  bilibiliQrPoll: (qrcodeKey, providerId) => {
    const q = new URLSearchParams({ qrcode_key: qrcodeKey });
    if (providerId) q.set('provider_id', providerId);
    return req('GET', `/api/providers/bilibili/qrcode/poll?${q.toString()}`);
  },
  bilibiliStatus: (payload) => req('POST', '/api/providers/bilibili/status', payload),

  browseMedia: (providerId, path = '/') =>
    req('GET', `/api/media/browse?provider_id=${encodeURIComponent(providerId)}&path=${encodeURIComponent(path)}`),
  resolveMedia: (payload) => req('POST', '/api/media/resolve', payload),
  fetchMediaDanmaku: (providerId, providerKind, target) => {
    const q = new URLSearchParams({ target });
    if (providerId) q.set('provider_id', providerId);
    if (providerKind) q.set('provider_kind', providerKind);
    return req('GET', `/api/media/danmaku?${q.toString()}`);
  },

  listDanmaku: (roomId, mediaId) =>
    req('GET', `/api/rooms/${encodeURIComponent(roomId)}/danmaku${mediaId ? `?media_id=${encodeURIComponent(mediaId)}` : ''}`),
  sendDanmaku: (roomId, payload) => req('POST', `/api/rooms/${encodeURIComponent(roomId)}/danmaku`, payload),
};
