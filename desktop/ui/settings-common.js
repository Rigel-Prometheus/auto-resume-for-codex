// Shared by the tray popover and the settings window: the shell's bridge, the settings
// both have, and release notes. Each page defines `state` and refresh().
const tauri = window.__TAURI__;
const invoke = (cmd, args) => tauri.core.invoke(cmd, args);
const t = (k, p) => I18N.t(k, p);
const $ = (id) => document.getElementById(id);

if (/Mac/i.test(navigator.platform || navigator.userAgent)) document.documentElement.dataset.os = "mac";
else if (/Win/i.test(navigator.platform || navigator.userAgent)) document.documentElement.dataset.os = "win";

function applyTheme(theme) {
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
  else delete document.documentElement.dataset.theme;
}

async function set(key, value) {
  try {
    await invoke("popover_set", { key, value: String(value) });
  } catch (e) {
    console.error(e);
  }
  await refresh();
}

function minutes(n) {
  try {
    return new Intl.NumberFormat(I18N.lang, { style: "unit", unit: "minute", unitDisplay: "short" }).format(n);
  } catch { return `${n} min`; }
}

// A list of numbers, with `value` added if it was set to another one (command line).
// Rebuilt only when its items change: rebuilding closes the list if it is open.
function numbers(id, choices, value, label) {
  const box = $(id);
  const all = [...new Set([...choices, value])].sort((a, b) => a - b);
  const sig = JSON.stringify([I18N.lang, all]);
  if (box.dataset.sig !== sig) {
    box.replaceChildren(...all.map((n) => new Option(label(n), n)));
    box.dataset.sig = sig;
  }
  if (box.value !== String(value)) box.value = value;
}

function pickSeg(seg, value) {
  for (const b of $(seg).querySelectorAll("button")) {
    b.classList.toggle("on", b.dataset.v === value);
    b.setAttribute("aria-checked", String(b.dataset.v === value));
  }
}

function onSeg(seg, key) {
  $(seg).addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (b) set(key, b.dataset.v);
  });
}

// Appearance, language and login.
function renderGeneral() {
  pickSeg("seg-theme", state.theme);
  $("autostart").checked = state.autostart;
  // Rebuilt only when its items change: rebuilding closes the list if it is open.
  const lang = $("lang");
  const items = [["auto", t("tray.language.auto")], ...state.languages];
  const sig = JSON.stringify(items);
  if (lang.dataset.sig !== sig) {
    lang.replaceChildren(...items.map(([id, name]) => new Option(name, id)));
    lang.dataset.sig = sig;
  }
  if (lang.value !== state.locale) lang.value = state.locale;
}

onSeg("seg-theme", "theme");
$("lang").addEventListener("change", (e) => set("locale", e.target.value));
$("autostart").addEventListener("change", (e) => set("autostart", e.target.checked));

// Release notes are Markdown from this project's GitHub release. Only a few forms are
// drawn (headings, lists, paragraphs, **bold**, `code`, link text), always as text
// nodes: nothing in them becomes HTML, and links are not followed.
function inlineMd(text, parent) {
  const re = /`([^`]+)`|\*\*([^*]+)\*\*|!\[[^\]]*\]\([^)]*\)|\[([^\]]*)\]\([^)]*\)/g;
  let at = 0;
  for (const m of text.matchAll(re)) {
    if (m.index > at) parent.append(text.slice(at, m.index));
    if (m[1] != null) { const c = document.createElement("code"); c.textContent = m[1]; parent.append(c); }
    else if (m[2] != null) { const b = document.createElement("b"); b.textContent = m[2]; parent.append(b); }
    else if (m[3] != null) parent.append(m[3]);
    at = m.index + m[0].length;
  }
  if (at < text.length) parent.append(text.slice(at));
}

function renderNotes(md, box) {
  box.replaceChildren();
  let list = null;
  let para = null;
  const end = () => { list = null; para = null; };
  for (const raw of String(md || "").split("\n")) {
    const line = raw.trim();
    let m;
    if (!line) { end(); continue; }
    if ((m = line.match(/^#{1,6}\s+(.*)$/))) {
      end();
      const h = document.createElement("h4");
      inlineMd(m[1], h);
      box.append(h);
    } else if ((m = line.match(/^(?:[-*+]|(\d+)[.)])\s+(.*)$/))) {
      para = null;
      const tag = m[1] ? "OL" : "UL";
      if (!list || list.tagName !== tag) { list = document.createElement(tag); box.append(list); }
      const li = document.createElement("li");
      inlineMd(m[2], li);
      list.append(li);
    } else if (list && /^\s/.test(raw)) {
      // A wrapped list item continues on an indented line.
      list.lastChild.append(" ");
      inlineMd(line, list.lastChild);
    } else {
      list = null;
      if (para) para.append(" ");
      else { para = document.createElement("p"); box.append(para); }
      inlineMd(line, para);
    }
  }
}
