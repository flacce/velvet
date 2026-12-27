import ZH from './i18n_zh.js';
import EN from './i18n_en.js';

const LANG_KEY = 'velvet_lang';
const DICTS = { 'zh-CN': ZH, en: EN };
const listeners = new Set();

let currentLang = (() => {
  try {
    const saved = localStorage.getItem(LANG_KEY);
    if (saved && DICTS[saved]) return saved;
  } catch {
    // ignore storage errors
  }
  return 'zh-CN';
})();

export function getLang() {
  return currentLang;
}

export function setLang(lang) {
  if (!DICTS[lang] || lang === currentLang) return;
  currentLang = lang;
  try {
    localStorage.setItem(LANG_KEY, lang);
  } catch {
    // ignore storage errors
  }
  applyStaticI18n();
  for (const cb of listeners) cb(currentLang);
}

export function toggleLang() {
  setLang(currentLang === 'zh-CN' ? 'en' : 'zh-CN');
}

export function onLangChange(cb) {
  listeners.add(cb);
  return () => listeners.delete(cb);
}

export function t(key, params) {
  const dict = DICTS[currentLang] || ZH;
  let str = dict[key] ?? ZH[key] ?? key;
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      str = str.replaceAll(`{${k}}`, String(v));
    }
  }
  return str;
}

export function applyStaticI18n() {
  document.documentElement.lang = currentLang;
  document.title = t('app_title');
  document.querySelectorAll('[data-i18n]').forEach((el) => {
    el.textContent = t(el.dataset.i18n);
  });
  document.querySelectorAll('[data-i18n-html]').forEach((el) => {
    el.innerHTML = t(el.dataset.i18nHtml);
  });
  document.querySelectorAll('[data-i18n-ph]').forEach((el) => {
    el.setAttribute('placeholder', t(el.dataset.i18nPh));
  });
  document.querySelectorAll('[data-i18n-title]').forEach((el) => {
    el.setAttribute('title', t(el.dataset.i18nTitle));
  });
}
