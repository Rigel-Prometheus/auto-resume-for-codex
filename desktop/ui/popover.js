// The tray popover: settings that apply at once, and the app's actions. The shell
// (src/popover.rs) places and shows the window, and hides it when it loses focus.
const tauri = window.__TAURI__;
const invoke = (cmd, args) => tauri.core.invoke(cmd, args);
const t = (k, p) => I18N.t(k, p);
const $ = (id) => document.getElementById(id);

if (/Mac/i.test(navigator.platform || navigator.userAgent)) document.documentElement.dataset.os = "mac";
else if (/Win/i.test(navigator.platform || navigator.userAgent)) document.documentElement.dataset.os = "win";

let state = null;
let schedules = [];
let upd = "idle"; // idle | checking | latest | failed | busy
let offer = null; // a newer release ↻ found: {version, current, notes, install}
let tip = null;

const UPD_ICON =
  '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>';

function applyTheme(theme) {
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
  else delete document.documentElement.dataset.theme;
}

function fmtTime(d) {
  const sameDay = d.toDateString() === new Date().toDateString();
  const opts = sameDay ? { hour: "2-digit", minute: "2-digit" } : { weekday: "short", hour: "2-digit", minute: "2-digit" };
  try { return new Intl.DateTimeFormat(I18N.lang, opts).format(d); } catch { return d.toLocaleTimeString(); }
}

function esc(s) {
  return String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

function renderStatus() {
  const box = $("status");
  const text = $("status-text");
  box.className = "pp-status";
  if (state && state.sessions_running) {
    box.classList.add("running");
    text.innerHTML = `<b>${esc(t("tray.status.running"))}</b>`;
    return;
  }
  if (!schedules.length) {
    text.textContent = t("tray.status.none");
    return;
  }
  box.classList.add("active");
  const times = schedules.map((s) => s.fire_at && new Date(s.fire_at)).filter((d) => d && !isNaN(d));
  let html = `<b>${esc(t("list.count", { n: schedules.length }))}</b>`;
  if (times.length) {
    const next = new Date(Math.min(...times.map((d) => d.getTime())));
    html += ` · ${esc(t("tray.status.next", { time: fmtTime(next) }))}`;
  }
  text.innerHTML = html;
}

function renderUpdate() {
  const b = $("upd");
  b.className = "pp-upd";
  b.title = t("tray.check_updates");
  b.setAttribute("aria-label", t("tray.check_updates"));
  if (upd === "latest") {
    b.textContent = t("tray.update.up_to_date") + " ✓";
    b.classList.add("ok");
  } else if (upd === "failed") {
    b.textContent = t("tray.update.offline");
    b.classList.add("bad");
  } else if (upd === "busy") {
    b.textContent = t("tray.update.installing");
  } else {
    b.innerHTML = UPD_ICON;
    if (upd === "checking") b.classList.add("spin");
  }
}

function render() {
  if (!state) return;
  I18N.apply();
  $("ver").textContent = state.version;
  $("about-ver").textContent = state.version;
  $("license").textContent = state.license;
  $("ax").hidden = !state.needs_accessibility;
  const pick = (seg, value) => {
    for (const b of $(seg).querySelectorAll("button")) {
      b.classList.toggle("on", b.dataset.v === value);
      b.setAttribute("aria-checked", String(b.dataset.v === value));
    }
  };
  pick("seg-theme", state.theme);
  pick("seg-follow", state.follow_up);
  $("autostart").checked = state.autostart;
  $("focus-refresh").checked = state.focus_refresh;
  // Not while it is being typed in (or saved): a refresh mustn't undo the last keystrokes.
  const shownPrompt = promptPendingValue !== null ? promptPendingValue : state.default_prompt;
  if (document.activeElement !== $("default-prompt")) $("default-prompt").value = shownPrompt;
  $("default-prompt-reset").hidden = !shownPrompt;
  // The folder's end matters most: a long path is cut at its start.
  $("projectless").textContent = "\u200e" + state.projectless_root + "\u200e";
  $("projectless").title = state.projectless_root;
  $("projectless-reset").hidden = state.projectless_default;
  // Rebuilt only when its items change: rebuilding closes the list if it is open.
  const lang = $("lang");
  const items = [["auto", t("tray.language.auto")], ...state.languages];
  const sig = JSON.stringify(items);
  if (lang.dataset.sig !== sig) {
    lang.replaceChildren(...items.map(([id, name]) => new Option(name, id)));
    lang.dataset.sig = sig;
  }
  if (lang.value !== state.locale) lang.value = state.locale;
  // Chats in WSL belong to the distro's own Codex: offer the choice when more than
  // one CLI is available (or the user pinned one).
  const backends = state.backends || [];
  const backendRow = $("backend-row");
  backendRow.hidden = !backends.some(([id]) => id !== "native") && !state.wsl_distro;
  const backendOptions = [["auto", t("tray.backend.auto")], ...backends.map(([id, label]) => [id, label])];
  const bSel = $("backend");
  const bsig = JSON.stringify(backendOptions);
  if (bSel.dataset.sig !== bsig) {
    bSel.replaceChildren(...backendOptions.map(([id, name]) => new Option(name, id)));
    bSel.dataset.sig = bsig;
  }
  bSel.value = state.wsl_distro || "auto";
  // Only while sessions can run in WSL.
  $("restart-wsl-row").hidden = state.wsl_distro === "native" || !backends.some(([id]) => id !== "native");
  $("restart-wsl").checked = state.restart_prompt_wsl;
  renderUpdate();
  renderStatus();
  if (tip) tip.textContent = t(tip.dataset.key);
  if (!$("v-update").hidden) renderOffer(false);
}

// Only the latest refresh draws: replies can arrive out of order.
let refreshSeq = 0;
async function refresh() {
  const seq = ++refreshSeq;
  let next = state;
  let list = schedules;
  try { next = await invoke("popover_state"); } catch (e) { console.error(e); }
  try {
    const all = await invoke("list_schedules");
    list = all.filter((s) => s.state === "pending" || s.state === "waiting_reset");
  } catch { list = []; }
  if (seq !== refreshSeq) return;
  state = next;
  schedules = list;
  render();
}

async function set(key, value) {
  try {
    await invoke("popover_set", { key, value: String(value) });
  } catch (e) {
    console.error(e);
  }
  await refresh();
}

function closeTip() {
  if (tip) { tip.remove(); tip = null; }
}

function showMain() {
  $("v-main").hidden = false;
  $("v-about").hidden = true;
  $("v-update").hidden = true;
}

// ---------- update view ----------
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

// `notes`: draw the notes too (not on a mere refresh: it would lose the scroll).
function renderOffer(notes = true) {
  if (!offer) return;
  $("upd-title").textContent = t("tray.update.available", { latest: offer.version, current: offer.current });
  const has = Boolean(offer.notes && offer.notes.trim());
  $("upd-notes-h").hidden = !has;
  $("upd-notes").hidden = !has;
  if (has && notes) renderNotes(offer.notes, $("upd-notes"));
  // No notes here, or only their start: the rest is a click away on GitHub.
  $("upd-page").hidden = has && !offer.cut;
  $("upd-go").textContent = t(offer.install ? "tray.update.install" : "tray.update.download");
}

function showUpdate() {
  closeTip();
  renderOffer();
  $("v-main").hidden = true;
  $("v-about").hidden = true;
  $("v-update").hidden = false;
  $("upd-notes").scrollTop = 0;
  $("upd-go").focus();
}

// Each time it opens: fresh settings, the main view, no leftovers from last time.
function reset() {
  if (document.activeElement === $("default-prompt")) $("default-prompt").blur();
  closeTip();
  showMain();
  $("quit-confirm").hidden = true;
  if (upd !== "checking") upd = "idle";
  renderUpdate();
}

// ---------- events ----------
$("seg-theme").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (b) set("theme", b.dataset.v);
});
$("seg-follow").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (b) set("follow_up", b.dataset.v);
});
$("lang").addEventListener("change", (e) => set("locale", e.target.value));
$("backend").addEventListener("change", (e) => set("wsl_distro", e.target.value === "auto" ? "" : e.target.value));
$("autostart").addEventListener("change", (e) => set("autostart", e.target.checked));
$("focus-refresh").addEventListener("change", (e) => set("focus_refresh", e.target.checked));
$("restart-wsl").addEventListener("change", (e) => set("restart_prompt_wsl", e.target.checked));
// The system folder picker opens over the popover; the choice is saved, then shown.
$("projectless").addEventListener("click", async () => {
  try { await invoke("popover_pick_projectless"); } catch (e) { console.error(e); }
  await refresh();
});
$("projectless-reset").addEventListener("click", () => set("projectless_root", ""));
// Saved as it is typed (a moment after the last key), on blur, and before hide/quit.
// Serialized so a late debounced save or blur can never overwrite a reset or a newer edit.
let promptTimer = null;
let promptSaveChain = Promise.resolve();
let promptSaveSeq = 0;
let promptPendingValue = null;

function persistDefaultPrompt(raw) {
  clearTimeout(promptTimer);
  promptTimer = null;
  const value = String(raw || "").trim();
  if (promptPendingValue !== null && value === promptPendingValue) return promptSaveChain;
  if (promptPendingValue === null && value === (state?.default_prompt || "")) return promptSaveChain;
  promptPendingValue = value;
  const seq = ++promptSaveSeq;
  promptSaveChain = promptSaveChain.then(async () => {
    if (seq !== promptSaveSeq) return;
    try {
      await invoke("popover_set", { key: "default_prompt", value });
    } catch (e) {
      console.error(e);
    }
    if (seq !== promptSaveSeq) return;
    promptPendingValue = null;
    await refresh();
  });
  return promptSaveChain;
}

function saveDefaultPrompt({ normalize = false } = {}) {
  clearTimeout(promptTimer);
  promptTimer = null;
  const box = $("default-prompt");
  const value = box.value.trim();
  if (normalize && box.value !== value) box.value = value;
  if (!state && !value && promptPendingValue === null) return promptSaveChain;
  return persistDefaultPrompt(value);
}

$("default-prompt").addEventListener("input", () => {
  clearTimeout(promptTimer);
  promptTimer = setTimeout(() => saveDefaultPrompt(), 600);
});
$("default-prompt").addEventListener("blur", () => saveDefaultPrompt({ normalize: true }));
// Keep focus off a blur-triggered save when the user clicks ↺ right after typing.
$("default-prompt-reset").addEventListener("mousedown", (e) => e.preventDefault());
$("default-prompt-reset").addEventListener("click", () => {
  $("default-prompt").value = "";
  persistDefaultPrompt("");
});
window.addEventListener("blur", () => saveDefaultPrompt({ normalize: true }));

document.querySelectorAll("[data-tip]").forEach((b) =>
  b.addEventListener("click", () => {
    const row = b.closest(".pp-row");
    const same = tip && tip.rowEl === row;
    closeTip();
    if (same) return;
    tip = document.createElement("div");
    tip.className = "pp-tip";
    tip.dataset.key = b.dataset.tip;
    tip.textContent = t(b.dataset.tip);
    tip.rowEl = row;
    floatTip(row);
  }),
);

// The note floats over the card instead of growing it: any change in the window's
// size makes WebView2 redraw the whole (transparent) window, a flash on Windows.
function floatTip(row) {
  const pop = $("pop");
  pop.appendChild(tip);
  const r = row.getBoundingClientRect();
  const p = pop.getBoundingClientRect();
  const below = r.bottom - p.top;
  // Under its row if it fits there, else above it.
  const top = below + tip.offsetHeight + 6 <= pop.clientHeight ? below : Math.max(6, r.top - p.top - tip.offsetHeight);
  tip.style.top = `${top}px`;
}
// A floating note covers the rows under it: a click on it only closes it; one
// elsewhere closes it and does its own thing (its own ⓘ toggles it).
document.addEventListener("click", (e) => {
  if (!tip) return;
  if (tip.contains(e.target)) {
    e.stopPropagation();
    closeTip();
    return;
  }
  const btn = e.target.closest && e.target.closest("[data-tip]");
  if (!btn) closeTip();
}, true);

$("upd").addEventListener("click", async () => {
  if (upd === "checking") return;
  upd = "checking";
  renderUpdate();
  let found = "failed";
  try { found = await invoke("popover_check_updates"); } catch (e) { console.error(e); }
  const status = found && found.status ? found.status : "failed";
  upd = status === "latest" || status === "failed" || status === "busy" ? status : "idle";
  renderUpdate();
  if (status === "newer" && found.offer) {
    offer = found.offer;
    showUpdate();
  }
});
const updAction = (name) => invoke("popover_update", { action: name }).catch((e) => console.error(e));
$("upd-later").addEventListener("click", showMain);
$("upd-page").addEventListener("click", () => updAction("page"));
$("upd-go").addEventListener("click", () => updAction(offer && offer.install ? "install" : "download"));

const action = (name) => invoke("popover_action", { action: name }).catch((e) => { console.error(e); return ""; });
$("ax-go").addEventListener("click", () => action("permission"));
$("reset").addEventListener("click", () => action("reset_position"));
$("website").addEventListener("click", () => action("website"));
$("about").addEventListener("click", () => {
  closeTip();
  $("v-main").hidden = true;
  $("v-about").hidden = false;
});
$("back").addEventListener("click", showMain);
$("quit").addEventListener("click", async () => {
  await saveDefaultPrompt({ normalize: true });
  if ((await action("quit")) === "running") $("quit-confirm").hidden = false;
});
$("quit-cancel").addEventListener("click", () => { $("quit-confirm").hidden = true; });
$("quit-anyway").addEventListener("click", async () => {
  await saveDefaultPrompt({ normalize: true });
  action("quit_anyway");
});

document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape" || e.isComposing || e.keyCode === 229) return;
  if (tip) closeTip();
  else if (!$("quit-confirm").hidden) $("quit-confirm").hidden = true;
  else if (!$("v-about").hidden || !$("v-update").hidden) showMain();
  else saveDefaultPrompt({ normalize: true }).then(() => action("hide"));
});

// The window follows the card's height.
let lastH = 0;
new ResizeObserver(() => {
  const h = Math.ceil($("pop").getBoundingClientRect().height);
  if (h && h !== lastH) {
    lastH = h;
    invoke("popover_resize", { height: h }).catch(() => {});
  }
}).observe($("pop"));

async function start() {
  let pref = "auto";
  try { pref = await invoke("ui_locale"); } catch { /* preview */ }
  try { applyTheme(await invoke("ui_theme")); } catch { /* preview */ }
  await I18N.init(pref);
  await refresh();
  const listen = (name, fn) => tauri.event.listen(name, fn).catch((e) => console.error(e));
  // Flush any pending prompt edit and reset as it hides, so it reopens at the main view's height;
  // refresh on opening.
  listen("popover-hidden", () => { saveDefaultPrompt({ normalize: true }); reset(); });
  listen("popover-opened", () => { reset(); refresh(); });
  listen("locale-changed", async (e) => { await I18N.init(e.payload); render(); });
  listen("theme-changed", (e) => applyTheme(e.payload));
  listen("settings-changed", () => refresh());
}

start();
