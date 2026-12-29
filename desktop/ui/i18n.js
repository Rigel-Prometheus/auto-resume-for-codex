// Localization layer: all UI text comes from locales/<tag>.json (see locales/README.md).
// Markup marks text with data-i18n="key" (text), data-i18n-placeholder, data-i18n-title and
// data-i18n-aria (aria-label); code calls I18N.t("key", { param }).
const I18N = (() => {
  const SUPPORTED = ["en-US", "de-DE", "es-419", "fr-FR", "it-IT", "pt-BR", "ja-JP", "ko-KR", "zh-CN", "zh-TW", "zh-HK"];
  const FALLBACK = "en-US";
  let lang = FALLBACK;
  let dict = {};
  let fallback = {};

  function pick(pref) {
    if (pref && pref !== "auto" && SUPPORTED.includes(pref)) return pref;
    const wanted = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language];
    for (const w of wanted) {
      const tag = String(w || "").toLowerCase();
      if (/^(zh|yue)\b/.test(tag)) {
        // Hong Kong and Macau, other Traditional Chinese, and the rest Simplified.
        if (/-(hk|mo)\b/.test(tag) || (tag.startsWith("yue") && !tag.includes("hans"))) return tag.includes("hans") ? "zh-CN" : "zh-HK";
        return /-(tw|hant)\b/.test(tag) ? "zh-TW" : "zh-CN";
      }
      if (tag.startsWith("en")) return "en-US";
      if (tag.startsWith("de")) return "de-DE";
      if (tag.startsWith("fr")) return "fr-FR";
      if (tag.startsWith("it")) return "it-IT";
      if (tag.startsWith("ja")) return "ja-JP";
      if (tag.startsWith("ko")) return "ko-KR";
      if (tag.startsWith("pt")) return "pt-BR"; // also Portugal, until a pt-PT file exists
      if (tag.startsWith("es")) return "es-419"; // one neutral Spanish, Spain included
    }
    return FALLBACK;
  }

  // The desktop shell embeds locales/*.json and hands them over; the UI loads nothing itself.
  async function load(tag) {
    const core = window.__TAURI__ && window.__TAURI__.core;
    if (!core) throw new Error("no desktop shell");
    return JSON.parse(await core.invoke("locale_strings", { tag }));
  }

  function t(key, params) {
    let s = dict[key] ?? fallback[key] ?? key;
    if (params) s = s.replace(/\{(\w+)\}/g, (m, k) => (params[k] ?? m));
    return s;
  }

  function apply(root = document) {
    root.querySelectorAll("[data-i18n]").forEach((e) => { e.textContent = t(e.dataset.i18n); });
    root.querySelectorAll("[data-i18n-placeholder]").forEach((e) => { e.placeholder = t(e.dataset.i18nPlaceholder); });
    root.querySelectorAll("[data-i18n-title]").forEach((e) => { e.title = t(e.dataset.i18nTitle); });
    root.querySelectorAll("[data-i18n-aria]").forEach((e) => { e.setAttribute("aria-label", t(e.dataset.i18nAria)); });
  }

  async function init(pref) {
    lang = pick(pref);
    try {
      fallback = await load(FALLBACK);
    } catch {
      fallback = {};
    }
    try {
      dict = lang === FALLBACK ? fallback : await load(lang);
    } catch {
      dict = fallback;
      lang = FALLBACK;
    }
    document.documentElement.lang = lang;
    apply();
  }

  /// The tray labels, for the desktop shell's own dialogs (update, quit).
  function trayLabels() {
    const out = {};
    for (const k of Object.keys(fallback)) if (k.startsWith("tray.")) out[k] = t(k);
    return out;
  }

  return { init, t, apply, trayLabels, get lang() { return lang; } };
})();
