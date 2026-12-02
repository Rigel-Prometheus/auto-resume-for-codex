// auto-resume panel. All visible text comes from I18N (locales/*.json).
const core = window.__TAURI__ && window.__TAURI__.core;
const events = window.__TAURI__ && window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const t = (k, p) => I18N.t(k, p);

const PAD = 24; // must match PAD in src/main.rs and --pad in style.css
const MORPH_MS = 190;
const IS_MAC = /Mac/i.test(navigator.platform || navigator.userAgent);
if (/Win/i.test(navigator.platform || navigator.userAgent)) document.documentElement.dataset.os = "win";

const el = {
  pill: $("pill"), pillPlus: $("pill-plus"), pillNext: $("pill-next"), pillTime: $("pill-time"),
  panel: $("panel"), card: $("card"),
  chat: $("chat"), chatName: $("chat-name"), status: $("status"), close: $("close"),
  chooser: $("chooser"), search: $("chat-search"), chatList: $("chat-list"),
  attn: $("attn"), attnText: $("attn-text"), attnName: $("attn-name"), attnBtn: $("attn-btn"),
  message: $("message"),
  when: $("when"), whenLabel: $("when-label"), whenTime: $("when-time"), whenRel: $("when-rel"),
  menu: $("when-menu"), menuReset: $("menu-reset"), menuAt: $("menu-at"),
  queue: $("queue"), queueLabel: $("queue-label"), dirty: $("dirty"), kbd: $("kbd"),
  picker: $("picker"), day: $("day"), hh: $("hh"), mm: $("mm"),
  wake: $("wake"), del: $("delete"), newBtn: $("new"), listToggle: $("list-toggle"),
  listWrap: $("list-wrap"), list: $("list"), toast: $("toast"),
  recent: $("recent-sessions"), recentList: $("recent-session-list"), recentClear: $("clear-recent-sessions"),
  attAdd: $("att-add"), attRow: $("att-row"), attMore: $("att-more"),
  preview: $("preview"), pvImg: $("pv-img"), pvCap: $("pv-cap"), pvClose: $("pv-close"),
  dropbox: $("dropbox"), dbDone: $("db-done"), dbZone: $("db-zone"), dbText: $("db-text"),
  dbBrowse: $("db-browse"), dbHint: $("db-hint"), dbRow: $("db-row"), dbMore: $("db-more"),
};

// ---------- state ----------
let payload = null;          // detection result
let schedules = [];          // editable schedules
let scheduleRequest = 0;
let recentSessions = [];
let recentRequest = 0;
let latestCompletedSession = null;
let refreshedSession = null;
let refreshedThreads = null;
let refreshingThreads = false;
let newSession = null;
let targetChoice = 0;
let threadId = null;         // selected chat
let needsConfirm = false;    // partial match not yet confirmed
let editing = null;          // schedule being edited
let baseline = "";           // form snapshot when loaded, for the unsaved marker
let timing = "after_reset";  // after_reset | at | now
let atDate = null;           // Date for "at"
let atAuto = false;          // atDate is our default (follows a fresher reset time)
let resetAt = null;          // Date when an after-reset schedule fires
let limited = false;
let panelOpen = false;
let pillOffset = { x: PAD, y: PAD };
let lastBounds = null;
let pillW = 178; // the pill's current width; its window is sized to match
let pillCounting = false;
let pollBusy = false;
let transition = false;
let overlayHold = false;
let holdTimer = 0;
let statusTimer = 0;
let toastTimer = 0;
let delArmed = false;
let delTimer = 0;

function log(msg) {
  try { invoke("ui_log", { msg: String(msg) }).catch(() => {}); } catch { /* never affects the UI */ }
}

function invoke(command, args) {
  if (!core) return Promise.reject(new Error("This screen must run inside the auto-resume desktop app."));
  return core.invoke(command, args);
}

const store = {
  get(k, d) { try { const v = localStorage.getItem("ar." + k); return v == null ? d : JSON.parse(v); } catch { return d; } },
  set(k, v) { try { localStorage.setItem("ar." + k, JSON.stringify(v)); } catch { /* optional */ } },
};

// ---------- formatting ----------
function fmtTime(d) {
  const now = new Date();
  const sameDay = d.toDateString() === now.toDateString();
  const opts = sameDay ? { hour: "2-digit", minute: "2-digit" } : { weekday: "short", hour: "2-digit", minute: "2-digit" };
  try { return new Intl.DateTimeFormat(I18N.lang, opts).format(d); } catch { return d.toLocaleTimeString(); }
}

function fmtIn(d) {
  const ms = d.getTime() - Date.now();
  if (ms < 60e3) return t("time.soon");
  const mins = Math.round(ms / 60e3);
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  return h ? t("time.hm", { h, m }) : t("time.m", { m });
}

function dayLabel(d) {
  const today = new Date();
  const tomorrow = new Date(today.getTime() + 86400e3);
  if (d.toDateString() === today.toDateString()) return t("timing.today");
  if (d.toDateString() === tomorrow.toDateString()) return t("timing.tomorrow");
  try { return new Intl.DateTimeFormat(I18N.lang, { month: "short", day: "numeric" }).format(d); } catch { return d.toDateString(); }
}

// "3m ago" for a Codex timestamp (seconds, or milliseconds if that large).
function fmtAgo(ts) {
  if (!ts) return "";
  const ms = Date.now() - (ts > 1e12 ? ts : ts * 1000);
  const m = Math.floor(ms / 60e3);
  if (m < 1) return t("time.ago_now");
  if (m < 60) return t("time.ago_m", { m });
  const h = Math.floor(m / 60);
  if (h < 48) return t("time.ago_h", { h });
  return t("time.ago_d", { d: Math.floor(h / 24) });
}

function basename(path) {
  const parts = String(path || "").split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : "";
}

function threads() { return refreshedThreads ?? payload?.threads ?? []; }
function threadById(id) { return threads().find((x) => x.id === id) || (payload && payload.candidates || []).find((x) => x.id === id); }
function chatName(id) { const x = threadById(id); return x ? (x.name || t("chat.unnamed")) : id ? id.slice(0, 8) : ""; }

function fireDate(s) {
  // A saved schedule has a pinned fire_at. Do not substitute the live reset
  // time: after the reset it moves to the next window, while the schedule is
  // about to fire at the pinned time.
  if (s && s.fire_at) return new Date(s.fire_at);
  if (s && s.fire_kind === "after_reset") return resetAt;
  return null;
}

// ---------- messages that never move the layout ----------
function flash(key) {
  el.status.textContent = t(key);
  el.status.classList.add("show");
  clearTimeout(statusTimer);
  statusTimer = setTimeout(() => el.status.classList.remove("show"), 2600);
}

function showError(text) {
  // The backend names a known error by its message key ("i18n:<key>").
  if (text.startsWith("i18n:")) text = t(text.slice(5));
  el.toast.textContent = text;
  el.toast.hidden = false;
  hideToastLater();
}
// Long enough to read (longer for long messages); kept while the pointer is on it.
function hideToastLater() {
  clearTimeout(toastTimer);
  const ms = Math.max(6000, el.toast.textContent.length * 60);
  toastTimer = setTimeout(() => { el.toast.hidden = true; }, ms);
}
el.toast.addEventListener("click", () => { el.toast.hidden = true; });
el.toast.addEventListener("pointerenter", () => clearTimeout(toastTimer));
el.toast.addEventListener("pointerleave", () => { if (!el.toast.hidden) hideToastLater(); });

// ---------- panel height follows its content ----------
let fitQueued = false;
function fit() {
  if (!panelOpen || fitQueued || previewItem) return;
  fitQueued = true;
  requestAnimationFrame(async () => {
    fitQueued = false;
    if (!panelOpen || !lastBounds) return;
    // Layout height: unlike getBoundingClientRect, it ignores the morph's scale.
    // The chooser floats over the card and may reach below it: grow the window
    // to fit it while it is open, so its list isn't cut off.
    let h = el.card.offsetHeight;
    if (!el.chooser.hidden) h = Math.max(h, el.chooser.offsetTop + el.chooser.offsetHeight + 8);
    h = Math.ceil(h);
    try { await invoke("resize_panel", { bounds: lastBounds, height: h }); } catch { /* keep the last size */ }
  });
}
new ResizeObserver(fit).observe(el.card);

// The box keeps its 4-row height and grows only once the text overflows it.
// Hidden (panel closed) it can't be measured, so it is sized again on open.
function autoGrow() {
  const m = el.message;
  m.style.height = "";
  if (!m.offsetParent || m.scrollHeight <= m.clientHeight) return;
  const border = m.offsetHeight - m.clientHeight;
  m.style.height = Math.min(m.scrollHeight + border, 320) + "px";
}

// ---------- timing ----------
function defaultAt() {
  // The reset time if known and ahead; otherwise 30 minutes from now, rounded up to 5.
  if (resetAt && resetAt.getTime() > Date.now() + 60e3) return new Date(resetAt);
  const d = new Date(Date.now() + 30 * 60e3);
  d.setSeconds(0, 0);
  d.setMinutes(Math.ceil(d.getMinutes() / 5) * 5);
  return d;
}

function setTiming(next, keepAt = false) {
  timing = next;
  if (next === "at" && (!keepAt || !atDate)) { atDate = defaultAt(); atAuto = true; }
  renderTiming();
  renderDirty();
}

function renderTiming() {
  el.when.classList.remove("warn");
  el.whenTime.textContent = "";
  el.whenRel.textContent = "";
  if (timing === "after_reset" || timing === "every_reset") {
    el.whenLabel.textContent = t(timing === "every_reset" ? "timing.every_reset" : "timing.after_reset");
    // Editing a saved schedule shows its pinned fire time, not the live reset
    // time (which moves to the next window as soon as the reset lands).
    const showAt = editing && editing.fire_kind === "after_reset" && editing.fire_at
      ? new Date(editing.fire_at)
      : resetAt;
    if (showAt) {
      el.whenTime.textContent = fmtTime(showAt);
      el.whenRel.textContent = "· " + fmtIn(showAt);
    } else {
      el.whenRel.textContent = "· " + t("timing.reset_unknown");
    }
  } else if (timing === "at") {
    el.whenLabel.textContent = t("timing.at");
    el.whenTime.textContent = fmtTime(atDate);
    if (atDate.getTime() <= Date.now()) {
      el.when.classList.add("warn");
      el.whenRel.textContent = "· " + t("timing.past");
    } else if (limited && resetAt && atDate.getTime() < resetAt.getTime()) {
      el.when.classList.add("warn");
      el.whenRel.textContent = "· " + t("timing.before_reset");
    } else {
      el.whenRel.textContent = "· " + fmtIn(atDate);
    }
  } else {
    el.whenLabel.textContent = t("timing.now");
  }
  el.picker.hidden = timing !== "at";
  if (timing === "at") {
    el.day.textContent = dayLabel(atDate);
    el.hh.value = String(atDate.getHours()).padStart(2, "0");
    el.mm.value = String(atDate.getMinutes()).padStart(2, "0");
  }
  el.menuReset.textContent = resetAt ? `${fmtTime(resetAt)} · ${fmtIn(resetAt)}` : "";
  el.menuAt.textContent = timing === "at" ? fmtTime(atDate) : "";
  for (const b of el.menu.querySelectorAll("[data-timing]")) b.classList.toggle("sel", b.dataset.timing === timing);
}

el.when.addEventListener("click", (e) => {
  e.stopPropagation();
  closeChooser();
  el.menu.hidden = !el.menu.hidden;
});
el.menu.addEventListener("click", (e) => {
  const b = e.target.closest("[data-timing]");
  if (!b) return;
  el.menu.hidden = true;
  setTiming(b.dataset.timing);
  if (timing === "at" || timing === "after_reset") store.set("timing", timing);
  if (timing === "at") el.hh.focus();
});

function setClock() {
  const h = Math.min(23, Math.max(0, parseInt(el.hh.value, 10) || 0));
  const m = Math.min(59, Math.max(0, parseInt(el.mm.value, 10) || 0));
  const d = new Date(atDate);
  d.setHours(h, m, 0, 0);
  atDate = d;
  atAuto = false;
  renderTiming();
  renderDirty();
}
for (const input of [el.hh, el.mm]) {
  input.addEventListener("change", setClock);
  input.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
    e.preventDefault();
    const step = (e.key === "ArrowUp" ? 1 : -1) * (input === el.hh ? 60 : 5);
    atDate = new Date(atDate.getTime() + step * 60e3);
    atAuto = false;
    renderTiming();
    renderDirty();
  });
}
el.day.addEventListener("click", () => {
  // Toggle today <-> tomorrow, keeping the clock time.
  const today = new Date().toDateString() === atDate.toDateString();
  atDate = new Date(atDate.getTime() + (today ? 1 : -1) * 86400e3);
  atAuto = false;
  renderTiming();
  renderDirty();
});
for (const b of el.picker.querySelectorAll("[data-add]")) {
  b.addEventListener("click", () => {
    atDate = new Date(atDate.getTime() + Number(b.dataset.add) * 60e3);
    atAuto = false;
    renderTiming();
    renderDirty();
  });
}

// ---------- form state ----------
function snapshot() {
  return JSON.stringify([threadId, newSession, el.message.value.trim(), timing, timing === "at" && atDate ? atDate.getTime() : 0, el.wake.checked, attKeys()]);
}

function renderDirty() {
  const changed = snapshot() !== baseline;
  const hasPrompt = el.message.value.trim().length > 0;
  el.dirty.hidden = !(editing && changed);
  const validTarget = Boolean(newSession ? newSession.cwd : threadId);
  el.queue.disabled = !validTarget || !hasPrompt || needsConfirm || (editing && (!changed || !editable(editing)));
}

// Focus the prompt; while it still holds the untouched default, select it so the
// first keystroke replaces it.
function focusPrompt() {
  el.message.focus();
  if (!editing && el.message.value === t("prompt.default")) el.message.select();
}

function loadForm(s) {
  closeComposer();
  editing = s;
  newSession = s?.new_session ? structuredClone(s.new_session) : null;
  if (newSession) {
    newSession.mode ??= "default";
    if (!projectRequest) void loadProjects();
  }
  delArmed = false;
  clearTimeout(delTimer);
  if (s) {
    threadId = s.thread_id;
    el.message.value = s.message;
    if (s.fire_kind === "after_reset") {
      timing = newSession?.every_reset ? "every_reset" : "after_reset";
    } else {
      timing = "at";
      atDate = new Date(s.fire_at);
      atAuto = false;
    }
    el.wake.checked = Boolean(s.keep_awake);
  } else {
    // A ready-made prompt, so Queue works without typing (an idea from
    // codex-auto-resume-windows' default continuation message).
    el.message.value = t("prompt.default");
    timing = store.get("timing", "after_reset") === "at" ? "at" : "after_reset";
    atDate = timing === "at" ? defaultAt() : null;
    atAuto = timing === "at";
    el.wake.checked = Boolean(store.get("wake", false));
  }
  el.del.hidden = !s || !(editable(s) || stoppableRepeat(s));
  el.newBtn.hidden = !s;
  el.del.textContent = t("action.delete");
  closePreview();
  setAttachments(s ? (s.attachments || []).map(fromSaved) : []);
  autoGrow();
  renderTiming();
  renderChat();
  renderList();
  baseline = snapshot();
  renderDirty();
}

function renderChat() {
  el.chatName.classList.remove("pending");
  el.chatName.textContent = newSession ? t("session.new") : threadId ? chatName(threadId) : "";
  el.queueLabel.textContent = t(editing ? "action.update" : newSession ? "session.schedule" : "action.queue");
  renderNewSession();
  if (!payload && !newSession) {
    el.chatName.textContent = t("chat.detecting");
    el.chatName.classList.add("pending");
  }
}

function renderAttention() {
  const partial = payload && payload.resolved && payload.tier && payload.tier !== "exact";
  needsConfirm = !newSession && Boolean(partial) && threadId === payload.resolved.id;
  if (needsConfirm) {
    el.attnText.textContent = t("chat.partial");
    el.attnName.textContent = payload.resolved.name;
    el.attnBtn.textContent = t("chat.confirm");
    el.attnBtn.dataset.act = "confirm";
    el.attn.hidden = false;
    el.chat.hidden = true;
  } else if (!newSession && payload && !threadId && payload.ambiguous && (payload.same_name || []).length > 1) {
    el.attnText.textContent = t("chat.ambiguous", { n: payload.same_name.length });
    el.attnName.textContent = chatName(payload.same_name[0]);
    el.attnBtn.textContent = t("chat.choose") + " ▾";
    el.attnBtn.dataset.act = "choose";
    el.attn.hidden = false;
    el.chat.hidden = true;
  } else if (!newSession && payload && !threadId) {
    el.attnText.textContent = t("chat.none");
    el.attnName.textContent = "";
    el.attnBtn.textContent = t("chat.choose") + " ▾";
    el.attnBtn.dataset.act = "choose";
    el.attn.hidden = false;
    el.chat.hidden = true;
  } else {
    el.attn.hidden = true;
    el.chat.hidden = false;
  }
}

// A partial match's name opens the chooser, like the chat name it stands in for.
el.attnName.addEventListener("click", (e) => { e.stopPropagation(); openChooser(); });

el.attnBtn.addEventListener("click", (e) => {
  e.stopPropagation();
  if (el.attnBtn.dataset.act === "confirm") {
    needsConfirm = false;
    el.attn.hidden = true;
    el.chat.hidden = false;
    renderDirty();
    focusPrompt();
  } else {
    openChooser();
  }
});

// ---------- chat chooser ----------
function openChooser() {
  el.menu.hidden = true;
  closeProjectPicker();
  el.chooser.hidden = false;
  el.search.value = "";
  renderChooser();
  el.search.focus();
  void refreshThreadsForResults();
}

async function refreshThreadsForResults() {
  if (!latestCompletedSession || latestCompletedSession === refreshedSession || refreshingThreads) return;
  const completed = latestCompletedSession;
  refreshingThreads = true;
  try {
    refreshedThreads = await invoke("refresh_threads");
    refreshedSession = completed;
    if (!el.chooser.hidden) renderChooser();
  } catch {
    // Keep the warm catalog. The next open can retry the refresh.
  } finally {
    refreshingThreads = false;
  }
}

function closeChooser() {
  if (el.chooser.hidden) return;
  el.chooser.hidden = true;
  fit();
}

// Pending schedules per chat, for the chooser's badges.
function scheduleCounts() {
  const n = new Map();
  for (const s of schedules) n.set(s.thread_id, (n.get(s.thread_id) || 0) + 1);
  return n;
}

const STOPWATCH_SVG = '<svg viewBox="0 0 100 100" aria-hidden="true"><circle cx="50" cy="57" r="31" fill="none"/><path d="M50 26V16M40 13h20" fill="none"/><path d="M43 43 L66 57 L43 71 Z" fill="currentColor" stroke-width="6"/></svg>';

// Chats whose name matched the detected one (one, or several with the same name)
// come first: those with schedules first, then by last edit. The rest by last edit.
function renderChooser() {
  const q = el.search.value.trim().toLowerCase();
  const counts = scheduleCounts();
  const recent = (a, b) => (b.updated_at || 0) - (a.updated_at || 0);
  // The near-tie group (same name), not weaker partial matches.
  const matchIds = new Set((payload && payload.same_name) || []);
  const hit = (x) => !q || (x.name || "").toLowerCase().includes(q) || basename(x.cwd).toLowerCase().includes(q);
  const all = threads().filter(hit);
  const matches = all
    .filter((x) => matchIds.has(x.id))
    .sort((a, b) => (counts.has(b.id) - counts.has(a.id)) || recent(a, b));
  const others = all.filter((x) => !matchIds.has(x.id)).sort(recent);
  el.chatList.replaceChildren();
  const newRow = document.createElement("li");
  const newButton = document.createElement("button");
  newButton.className = "new-session-option";
  newButton.textContent = "+ " + t("session.new");
  newButton.addEventListener("click", chooseNewSession);
  newRow.appendChild(newButton);
  el.chatList.appendChild(newRow);
  if (!all.length) {
    const li = document.createElement("li");
    li.className = "empty";
    li.textContent = t("chat.empty");
    el.chatList.appendChild(li);
    fit();
    return;
  }
  const label = (key) => {
    const li = document.createElement("li");
    li.className = "group";
    li.textContent = t(key);
    el.chatList.appendChild(li);
  };
  const row = (x, match) => {
    const li = document.createElement("li");
    const b = document.createElement("button");
    if (x.id === threadId) b.classList.add("sel");
    if (match) b.classList.add("match");
    const top = document.createElement("span");
    top.className = "r1";
    const n = document.createElement("span");
    n.className = "n";
    n.textContent = x.name || t("chat.unnamed");
    top.appendChild(n);
    const c = counts.get(x.id);
    if (c) {
      const badge = document.createElement("span");
      badge.className = "badge";
      badge.title = t("chat.scheduled_n", { n: c });
      badge.innerHTML = STOPWATCH_SVG; // static markup, no user text
      badge.append(String(c));
      top.appendChild(badge);
    }
    const d = document.createElement("span");
    d.className = "d";
    d.textContent = [basename(x.cwd), fmtAgo(x.updated_at)].filter(Boolean).join(" · ");
    b.append(top, d);
    b.addEventListener("click", () => chooseChat(x.id));
    li.appendChild(b);
    el.chatList.appendChild(li);
  };
  // Label the groups only when there is something to tell apart.
  const grouped = matches.length > 1 || (matches.length && others.length && payload && payload.ambiguous);
  if (grouped) label("chat.same_name");
  matches.forEach((x) => row(x, true));
  if (grouped && others.length) label("chat.others");
  others.slice(0, 200).forEach((x) => row(x, false));
  fit();
}

const sessionFields = document.getElementById("new-session-fields");
const sessionFolder = document.getElementById("session-folder");
const sessionTitle = document.getElementById("session-title");
const sessionSandbox = document.getElementById("session-sandbox");
const sessionMode = $("session-mode");
const modeInputs = [...sessionMode.querySelectorAll("input")];
const sessionBrowse = $("session-browse");
const projectButton = $("session-project");
const projectName = $("session-project-name");
const projectOptions = $("session-project-options");
let sessionProjectRoots = [];
let projectRequest = 0;

function renderNewSession() {
  closeProjectPicker();
  sessionFields.hidden = !newSession;
  el.menu.querySelector('[data-timing="every_reset"]').hidden = !newSession;
  if (!newSession) return;
  sessionTitle.value = newSession.title || "";
  sessionSandbox.value = newSession.sandbox;
  for (const input of modeInputs) input.checked = input.value === newSession.mode;
  renderProjectPicker();
}

function renderProjectPicker() {
  const project = sessionProjectRoots.find((p) =>
    p.project_id === newSession?.project_id);
  projectButton.parentElement.hidden = !sessionProjectRoots.length;
  projectName.textContent = project?.name || t("session.project");
  projectButton.title = project ? newSession.cwd : "";
  const folder = !project && newSession?.cwd || "";
  sessionFolder.hidden = !folder;
  sessionFolder.textContent = folder ? newSession.project_name || basename(folder) || folder : "";
  sessionFolder.title = folder;
  projectOptions.replaceChildren();
  for (const option of sessionProjectRoots) {
    const li = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = option.name;
    button.title = option.cwd;
    button.setAttribute("aria-pressed", String(option === project));
    button.classList.toggle("sel", option === project);
    button.addEventListener("click", () => {
      if (!newSession) return;
      newSession.cwd = option.cwd;
      newSession.project_id = option.project_id;
      newSession.project_name = option.name;
      closeComposer();
      closeProjectPicker();
      renderProjectPicker();
      renderDirty();
      projectButton.focus();
    });
    li.append(button);
    projectOptions.append(li);
  }
}

function closeProjectPicker() {
  projectOptions.hidden = true;
  projectButton.setAttribute("aria-expanded", "false");
}

async function loadProjects() {
  const request = ++projectRequest;
  try {
    const projects = await invoke("list_projects");
    if (request !== projectRequest) return;
    const roots = new Map();
    for (const { id, name, roots: projectRoots } of projects) {
      const cwd = projectRoots[0]?.path;
      if (cwd && !roots.has(id)) roots.set(id, { cwd, project_id: id, name });
    }
    sessionProjectRoots = [...roots.values()];
  } catch {
    if (request !== projectRequest) return;
    sessionProjectRoots = []; // The native folder picker is always available.
  }
  if (newSession) renderProjectPicker();
  fit();
}

function chooseNewSession() {
  targetChoice++;
  closeChooser();
  if (editing) loadForm(null);
  newSession = { cwd: "", project_id: null, title: null, sandbox: "workspace-write", mode: "default", every_reset: false };
  threadId = null;
  needsConfirm = false;
  renderChat();
  renderAttention();
  renderDirty();
  fit();
  void loadProjects();
  sessionBrowse.focus();
}

projectButton.addEventListener("click", () => {
  const open = projectOptions.hidden;
  projectOptions.hidden = !open;
  projectButton.setAttribute("aria-expanded", String(open));
});
sessionBrowse.addEventListener("click", async () => {
  const session = newSession;
  try {
    const cwd = await invoke("pick_workspace");
    if (!cwd || newSession !== session || !session) return;
    if (cwd !== session.cwd) {
      session.cwd = cwd;
      session.project_id = null;
      delete session.project_name;
    }
    closeComposer();
    renderProjectPicker();
    renderDirty();
  } catch (error) { showError(String(error)); }
});
sessionTitle.addEventListener("input", () => {
  newSession.title = sessionTitle.value.trim() || null;
  renderDirty();
});
sessionSandbox.addEventListener("change", () => {
  newSession.sandbox = sessionSandbox.value;
  renderDirty();
});

function setSessionMode(mode) {
  if (!newSession) return;
  newSession.mode = mode;
  for (const input of modeInputs) input.checked = input.value === mode;
  renderDirty();
}

sessionMode.addEventListener("change", (event) => setSessionMode(event.target.value));

function chooseChat(id) {
  targetChoice++;
  closeChooser();
  if (timing === "every_reset") setTiming("after_reset");
  newSession = null;
  threadId = id;
  needsConfirm = false;
  const own = schedules.find((s) => s.thread_id === id);
  if (own) {
    loadForm(own);
  } else {
    if (editing) loadForm(null);
    threadId = id;
    renderChat();
    baseline = snapshot();
  }
  renderAttention();
  renderDirty();
  focusPrompt();
}

el.chat.addEventListener("click", (e) => {
  e.stopPropagation();
  if (el.chooser.hidden) openChooser(); else closeChooser();
});
el.search.addEventListener("input", renderChooser);
el.search.addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    const selector = el.search.value.trim() ? "button:not(.new-session-option)" : "button";
    const first = el.chatList.querySelector(selector);
    if (first) first.click();
  }
});
document.addEventListener("click", (e) => {
  if (!el.chooser.hidden && !el.chooser.contains(e.target)) closeChooser();
  if (!el.menu.hidden && !el.menu.contains(e.target)) el.menu.hidden = true;
  if (!projectButton.parentElement.contains(e.target)) closeProjectPicker();
});

// ---------- other schedules ----------
function editable(schedule) {
  return ["pending", "waiting_reset"].includes(schedule.state);
}

function stoppableRepeat(schedule) {
  return schedule.new_session?.every_reset && ["running", "failed", "unknown", "refused"].includes(schedule.state);
}

function renderList() {
  const n = schedules.length;
  el.listToggle.hidden = n === 0;
  const open = el.listWrap.classList.contains("open");
  el.listToggle.textContent = t("list.count", { n }) + (open ? " ▾" : " ▸");
  el.list.replaceChildren();
  for (const s of schedules) {
    const li = document.createElement("li");
    const b = document.createElement("button");
    if (editing && s.id === editing.id) b.classList.add("cur");
    const m = document.createElement("div");
    m.className = "m";
    const p = document.createElement("div");
    p.className = "p";
    p.textContent = s.message.replace(/\s+/g, " ").trim();
    const c = document.createElement("div");
    c.className = "s";
    c.textContent = s.new_session
      ? [s.new_session.title || t("session.new"), s.new_session.project_name || basename(s.new_session.cwd)].filter(Boolean).join(" · ")
      : chatName(s.thread_id);
    m.append(p, c);
    const w = document.createElement("span");
    w.className = "w";
    const d = fireDate(s);
    w.textContent = s.fire_kind === "after_reset" ? t("list.after_reset") + (d ? " " + fmtTime(d) : "") : fmtTime(d);
    if (s.new_session?.every_reset) w.textContent = t("timing.every_reset") + (d ? " " + fmtTime(d) : "");
    if (!editable(s)) {
      w.classList.add("session-state");
      w.dataset.outcome = s.state;
      w.textContent = t("session.state." + s.state);
      if (s.last_error) w.title = s.last_error;
    }
    const na = (s.attachments || []).length;
    if (na) w.prepend(clipIcon(), `${na} · `);
    b.append(m, w);
    b.addEventListener("click", () => {
      targetChoice++;
      needsConfirm = false;
      loadForm(s);
      renderAttention();
      renderDirty();
      focusPrompt();
    });
    li.appendChild(b);
    el.list.appendChild(li);
  }
  if (n === 0) el.listWrap.classList.remove("open");
}

el.listToggle.addEventListener("click", () => {
  el.listWrap.classList.toggle("open");
  renderList();
});

async function loadSchedules() {
  const request = ++scheduleRequest;
  try {
    const all = await invoke("list_schedules");
    if (request !== scheduleRequest) return;
    const active = all.filter((s) => editable(s) || s.state === "running" || stoppableRepeat(s));
    const changed = panelOpen && JSON.stringify(active) !== JSON.stringify(schedules);
    schedules = active;
    if (editing?.new_session) {
      const latest = all.find((s) => s.id === editing.id);
      if (latest && latest.state !== editing.state && !(editable(editing) && editable(latest))) {
        loadForm(latest);
        if (latest.last_error) showError(latest.last_error);
      } else if (latest && (latest.state !== editing.state || latest.fire_at !== editing.fire_at)) {
        // Pinning a reset updates timing metadata while the current draft stays editable.
        editing = latest;
        renderTiming();
      }
    }
    if (changed) renderList();
  } catch (e) {
    if (request !== scheduleRequest) return;
    schedules = [];
    if (panelOpen) {
      renderList();
      showError(String(e));
    }
  }
  renderPill();
}

function renderRecentSessions() {
  el.recent.hidden = !recentSessions.length;
  el.recentList.replaceChildren();
  for (const session of recentSessions) {
    const item = document.createElement("li");
    const headline = document.createElement("div");
    headline.className = "recent-headline";
    const name = document.createElement("strong");
    name.textContent = session.title || t("session.new");
    name.title = name.textContent;
    const state = document.createElement("span");
    state.className = "session-state";
    state.dataset.outcome = session.outcome;
    state.textContent = t("session.state." + session.outcome);
    if (session.detail) state.title = session.detail;
    headline.append(name, state);

    const metadata = document.createElement("div");
    metadata.className = "recent-meta";
    if (session.workspace) {
      const workspace = document.createElement("span");
      workspace.textContent = session.workspace;
      workspace.title = session.workspace;
      metadata.append(workspace);
    }
    const date = new Date(session.finished_at);
    const time = document.createElement("time");
    time.dateTime = session.finished_at;
    time.textContent = fmtTime(date);
    time.title = date.toLocaleString(I18N.lang);
    metadata.append(time);
    item.append(headline, metadata);
    if (session.outcome === "completed" && session.transport === "standalone") {
      const hint = document.createElement("div");
      hint.className = "recent-hint";
      hint.textContent = t("session.recent.standalone");
      item.append(hint);
    }
    el.recentList.append(item);
  }
}

async function loadRecentSessions() {
  if (el.recentClear.disabled) return;
  const request = ++recentRequest;
  try {
    const recent = await invoke("list_recent_sessions");
    if (request !== recentRequest) return;
    const completed = recent.find((session) => session.outcome === "completed");
    if (completed) latestCompletedSession = completed.id + ":" + completed.finished_at;
    if (!el.chooser.hidden) void refreshThreadsForResults();
    if (JSON.stringify(recent) !== JSON.stringify(recentSessions)) {
      recentSessions = recent;
      renderRecentSessions();
    }
  } catch {
    // A transient read failure leaves existing results available.
  }
}

el.recentClear.addEventListener("click", async () => {
  recentRequest++;
  el.recentClear.disabled = true;
  try {
    await invoke("clear_recent_sessions");
    recentSessions = [];
    renderRecentSessions();
    (el.chat.hidden ? el.attnBtn : el.chat).focus();
  } catch (error) {
    showError(String(error));
  } finally {
    el.recentClear.disabled = false;
    void loadRecentSessions();
  }
});

// ---------- pill ----------
function renderPill() {
  const active = schedules.filter(editable);
  const times = active.map(fireDate).filter(Boolean).map((d) => d.getTime());
  const next = times.length ? new Date(Math.min(...times)) : null;
  const any = active.length > 0;
  el.pillPlus.hidden = any;
  el.pillNext.hidden = !any;
  el.pill.classList.toggle("counting", any);
  el.pillTime.textContent = next ? fmtIn(next) : "";
  el.pill.title = next ? t("pill.next", { time: fmtIn(next) }) : t("pill.title");
  fitPill();
}

function fitPill() {
  if (panelOpen || el.pill.hidden || drag || dragView) return;
  // While a countdown shows, only grow: a ticking countdown must not make the pill twitch.
  const counting = !el.pillNext.hidden;
  if (counting !== pillCounting) {
    pillCounting = counting;
    el.pill.style.minWidth = ""; // a new shape starts from its natural width
  } else {
    el.pill.style.minWidth = counting ? pillW + "px" : "";
  }
  const w = Math.ceil(el.pill.offsetWidth);
  if (!w || w === pillW) return;
  pillW = w;
  invoke("resize_pill", { bounds: lastBounds, width: w }).catch(() => {});
}

// ---------- attachments ----------
// Files and images sent with the prompt (see src/attach.rs). Files are references Codex
// reads when the prompt runs; images are embedded. One row: the clip, then thumbnails
// and file chips; the row scrolls, and a counter pinned at its end shows how many are
// out of view. Clicking a file reveals it in Finder / Explorer; clicking an image
// previews it, with the panel enlarged within caps.
const IMAGE_MAX_BYTES = 5 * 1024 * 1024; // attach::MAX_IMAGE_BYTES
const PREVIEW_MAX = { w: 640, h: 480, screen: 0.7 };
let atts = [];          // { kind, name, path?, dataUrl?, bytes, missing?, large?, keep? }
let previewItem = null;
let previewSeq = 0;      // the latest preview request; an older image load is ignored
let attSeq = 0;          // a local id for each attachment added in this form

// Icons are built from markup (no namespace URL needed; the UI loads nothing remote).
function svgIcon(d) {
  const tpl = document.createElement("template");
  tpl.innerHTML = `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${d}"/></svg>`;
  return tpl.content.firstElementChild;
}
const clipIcon = () => {
  const i = svgIcon("M15.5 6.5 8.4 13.6a2 2 0 0 0 2.8 2.8l7.1-7.1a4 4 0 0 0-5.7-5.7L5.5 10.7a6 6 0 0 0 8.5 8.5l6.4-6.4");
  i.classList.add("list-clip");
  return i;
};
const fileIcon = () => svgIcon("M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5");

// A saved attachment (from list_schedules) as a row item; "keep" refers to it.
function fromSaved(a) {
  return { kind: a.kind, name: a.name, reference: a.mcp || null, path: a.path || null, bytes: a.bytes || 0, missing: Boolean(a.missing), keep: a.position };
}

// What decides "unsaved changes": each item's identity.
function attKeys() {
  return atts.map((a) => (a.keep != null ? `keep:${a.keep}` : a.kind === "file" ? `file:${a.path}` : `image:${a.uid}`));
}

// The list the backend saves (service::AttachmentInput).
function attInputs() {
  return atts.map((a) => (a.keep != null ? { kind: "keep", position: a.keep }
    : a.kind === "file" ? { kind: "file", path: a.path }
    : a.kind === "skill" ? { kind: "skill", name: a.name, path: a.path }
    : a.kind === "mcp" ? { kind: "mcp", reference: a.reference }
    : { kind: "image", name: a.name, data_url: a.dataUrl }));
}

function setAttachments(list) {
  atts = list;
  renderAttachments();
}

function addAttachments(items) {
  if (!items.length) return;
  for (const a of items) a.uid = ++attSeq;
  atts = atts.concat(items);
  renderAttachments();
  renderDirty();
  // Show the newest ones in whichever row is visible.
  requestAnimationFrame(() => {
    el.attRow.scrollLeft = el.attRow.scrollWidth;
    el.dbRow.scrollLeft = el.dbRow.scrollWidth;
    updateAttMore();
  });
}

function removeAttachment(item) {
  if (item.kind === "skill") {
    el.message.value = el.message.value.replace(skillMarker(item.name), "");
    autoGrow();
  }
  atts = atts.filter((a) => a !== item);
  renderAttachments();
  renderDirty();
}

// Paths picked or dropped: ask the backend what each is (image or file).
async function addPaths(paths) {
  if (!paths || !paths.length) return;
  let results;
  try { results = await invoke("inspect_attachments", { paths }); } catch (e) { showError(String(e)); return; }
  const items = [];
  for (const r of results) {
    if (r.Err) { showError(r.Err); continue; }
    const v = r.Ok;
    items.push(v.kind === "image"
      ? { kind: "image", name: v.name, path: v.path, dataUrl: v.data_url, bytes: v.bytes }
      : { kind: "file", name: v.name, path: v.path, bytes: v.bytes, large: v.large_image });
  }
  addAttachments(items);
}

function readAsDataUrl(file) {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(r.result);
    r.onerror = () => reject(r.error);
    r.readAsDataURL(file);
  });
}

function renderAttachments() {
  renderAttachmentsInto(el.attRow);
  renderAttachmentsInto(el.dbRow);
  requestAnimationFrame(updateAttMore);
}

function ensureSavedImage(a) {
  if (a.dataUrl) return Promise.resolve(a.dataUrl);
  if (a.imagePromise) return a.imagePromise;
  a.imagePromise = invoke("attachment_image", { scheduleId: editing.id, position: a.keep })
    .then((url) => { a.dataUrl = url; return url; })
    .finally(() => { a.imagePromise = null; });
  return a.imagePromise;
}

function renderAttachmentsInto(container) {
  container.replaceChildren();
  for (const a of atts) {
    const wrap = document.createElement("div");
    wrap.className = "att";
    let body;
    if (a.kind === "image") {
      body = document.createElement("img");
      body.className = "att-thumb";
      body.alt = a.name;
      body.title = a.name;
      if (a.dataUrl) body.src = a.dataUrl;
      else if (a.keep != null && editing) {
        // A saved image: one request per item, shared by both visible rows.
        ensureSavedImage(a)
          .then((url) => { if (body.isConnected) body.src = url; })
          .catch(() => {});
      }
      body.addEventListener("click", () => { if (a.dataUrl) openPreview(a); });
    } else {
      body = document.createElement("button");
      body.className = "att-file" + (a.missing ? " missing" : "");
      const label = document.createElement("span");
      label.textContent = a.kind === "skill" ? "$" + a.name
        : a.kind === "mcp" ? "MCP · " + a.name : a.name;
      if (a.kind === "file") body.append(fileIcon());
      body.append(label);
      body.title = a.missing ? `${t("attach.missing")}: ${a.path}`
        : a.large ? `${a.path}\n${t("attach.large")}`
        : a.kind === "mcp" ? [a.reference.server, a.reference.tool, a.reference.resource].filter(Boolean).join(" · ")
        : a.path || a.name;
      body.addEventListener("click", async () => {
        if (a.kind !== "file" || !a.path) return;
        try { await invoke("reveal_file", { path: a.path }); }
        catch (e) { a.missing = true; renderAttachments(); showError(t("attach.missing")); }
      });
    }
    const x = document.createElement("button");
    x.className = "att-x";
    x.textContent = "×";
    x.title = t("attach.remove");
    x.setAttribute("aria-label", `${t("attach.remove")} ${a.name}`);
    x.addEventListener("click", (e) => { e.stopPropagation(); removeAttachment(a); });
    wrap.append(body, x);
    container.appendChild(wrap);
  }
}

// The counter at a row's end: how many are out of view to the right, or ← at
// the end. It must be measured with the counter hidden and again after showing
// it, because the counter itself takes width from the row.
function countHidden(row) {
  const right = row.getBoundingClientRect().right;
  let hidden = 0;
  for (const c of row.children) if (c.getBoundingClientRect().right > right + 1) hidden++;
  return hidden;
}

function updateMore(row, more) {
  if (!row || !more) return;
  more.hidden = true;
  let hidden = countHidden(row);
  if (hidden) {
    more.hidden = false;
    hidden = countHidden(row);
    more.textContent = `+${hidden}`;
    more.dataset.dir = "more";
  } else if (row.scrollLeft > 0) {
    more.hidden = false;
    more.textContent = "←";
    more.dataset.dir = "back";
  } else {
    more.hidden = true;
  }
}

function updateAttMore() {
  updateMore(el.attRow, el.attMore);
  updateMore(el.dbRow, el.dbMore);
}

function fmtBytes(n) {
  if (n >= 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(n / 1024))} KB`;
}

// The preview: the panel grows to show the image at up to 640 × 480 points and 70% of
// the screen, never above the image's own size, never below the panel's current size.
function openPreview(a) {
  const seq = ++previewSeq;
  const img = new Image();
  img.onload = () => {
    if (!panelOpen || seq !== previewSeq) return;
    const dpr = window.devicePixelRatio || 1;
    const natW = img.naturalWidth / dpr, natH = img.naturalHeight / dpr;
    // Cap the whole card, not just the image: the card adds padding and a caption.
    const panelMaxW = Math.min(PREVIEW_MAX.w, screen.availWidth * PREVIEW_MAX.screen);
    const panelMaxH = Math.min(PREVIEW_MAX.h, screen.availHeight * PREVIEW_MAX.screen);
    const maxW = Math.max(1, panelMaxW - 32), maxH = Math.max(1, panelMaxH - 60);
    const k = Math.min(1, maxW / natW, maxH / natH);
    const w = Math.round(natW * k), h = Math.round(natH * k);
    const cardW = el.card.offsetWidth, cardH = el.card.offsetHeight;
    const panelW = Math.max(cardW, Math.min(panelMaxW, w + 32));
    const panelH = Math.max(cardH, Math.min(panelMaxH, h + 32 + 28));
    previewItem = a;
    el.pvImg.src = a.dataUrl;
    el.pvImg.style.width = `${w}px`;
    el.pvImg.style.height = `${h}px`;
    el.pvCap.textContent = [a.name, `${img.naturalWidth} × ${img.naturalHeight}`, fmtBytes(a.bytes || Math.round((a.dataUrl.length * 3) / 4))].join(" · ");
    el.card.style.width = `${panelW}px`;
    el.card.style.minHeight = `${panelH}px`;
    el.preview.hidden = false;
    invoke("resize_panel", { bounds: lastBounds, height: panelH, width: panelW }).catch(() => {});
  };
  img.src = a.dataUrl;
}

function closePreview() {
  previewSeq++; // an image still loading must not open the preview after this
  if (!previewItem) return;
  previewItem = null;
  el.preview.hidden = true;
  el.pvImg.removeAttribute("src");
  el.card.style.width = "";
  el.card.style.minHeight = "";
  fit(); // back to the normal width and the content's height
}

// The drop box: the clip turns the panel into it. It stays up and in front (no
// stepping aside) until Done or Esc, so files can be dragged over from Finder /
// Explorer; Browse… opens the usual file picker; pasting a screenshot works too.
let dropboxOpen = false;

function renderDropText(dragging = 0) {
  el.dbZone.classList.toggle("hot", dragging > 0);
  el.dbText.textContent = dragging > 0 ? t("attach.release", { n: dragging }) : t("attach.drop_here");
  el.dbHint.textContent = t("attach.paste_hint", { key: IS_MAC ? "⌘V" : "Ctrl+V" });
}

function openDropbox() {
  if (dropboxOpen || !panelOpen) return;
  closePreview();
  dropboxOpen = true;
  el.menu.hidden = true;
  closeChooser();
  renderDropText();
  // Keep the panel's size; the drop zone fills it.
  const h = el.card.offsetHeight;
  el.card.style.minHeight = `${h}px`;
  el.card.classList.add("dropbox-mode");
  el.dropbox.hidden = false;
  const cs = getComputedStyle(el.card);
  el.dropbox.style.minHeight = `${h - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom) - 2}px`;
  invoke("set_dropbox", { open: true }).catch(() => {});
  el.dbBrowse.focus();
}

function resetDropboxChrome() {
  el.dropbox.hidden = true;
  el.dropbox.style.minHeight = "";
  el.card.classList.remove("dropbox-mode");
  el.card.style.minHeight = "";
}

function closeDropbox() {
  if (!dropboxOpen) return;
  dropboxOpen = false;
  resetDropboxChrome();
  invoke("set_dropbox", { open: false }).catch(() => {});
  renderAttachments();
  fit();
  focusPrompt();
}

el.attAdd.addEventListener("click", openDropbox);
el.dbDone.addEventListener("click", closeDropbox);
el.dbBrowse.addEventListener("click", async () => {
  try { await addPaths(await invoke("pick_attachments")); } catch (e) { showError(String(e)); }
});
function wireMore(row, more) {
  row.addEventListener("scroll", () => updateMore(row, more));
  more.addEventListener("click", () => {
    if (more.dataset.dir === "back") row.scrollLeft = 0;
    else row.scrollLeft += row.clientWidth * 0.8;
  });
}
wireMore(el.attRow, el.attMore);
wireMore(el.dbRow, el.dbMore);
el.pvImg.addEventListener("click", closePreview);
el.pvClose.addEventListener("click", closePreview);
// Pasting an image (e.g. a screenshot) attaches it; pasted text goes in as usual.
// In the drop box (the prompt box is hidden) a paste anywhere attaches it.
document.addEventListener("paste", (e) => { if (dropboxOpen) pasteImages(e); });
el.message.addEventListener("paste", pasteImages);
async function pasteImages(e) {
  const files = [...(e.clipboardData?.files || [])].filter((f) => f.type.startsWith("image/"));
  if (!files.length) return;
  e.preventDefault();
  const items = [];
  for (const f of files) {
    if (f.size > IMAGE_MAX_BYTES) { showError(t("attach.paste_too_large")); continue; }
    try { items.push({ kind: "image", name: t("attach.pasted"), dataUrl: await readAsDataUrl(f), bytes: f.size }); }
    catch (err) { showError(String(err)); }
  }
  addAttachments(items);
}

// ---------- actions ----------
const composer = document.getElementById("composer-menu");

const skillCatalogs = new Map();
let composerRequest = 0;
let composerIndex = 0;

function skillMarker(name) {
  const escaped = Array.from(name, (c) => /[\^$.*+?()[\]{}|]/.test(c) ? "\\" + c : c).join("");
  return new RegExp("(?<![\\p{L}\\p{N}_.:$-])\\$" + escaped + "(?![\\p{L}\\p{N}_.:-])", "gu");
}

function closeComposer() {
  composerRequest++;
  composer.hidden = true;
  composer.replaceChildren();
  fit();
}

function showComposer(items) {
  composer.replaceChildren();
  composerIndex = 0;
  for (const { label, detail, choose } of items) {
    const node = document.createElement(choose ? "button" : "div");
    node.textContent = label;
    if (detail) node.title = detail;
    if (choose) {
      node.addEventListener("mousedown", (event) => event.preventDefault());
      node.addEventListener("click", choose);
    }
    composer.append(node);
  }
  composer.hidden = false;
  composer.querySelector("button")?.classList.add("active");
  fit();
}

function composerCwd() {
  return newSession ? newSession.cwd : threads().find((thread) => thread.id === threadId)?.cwd;
}

function showSlashCommands(query, consume) {
  const items = [];
  if (newSession) {
    for (const mode of ["plan", "default", "goal"]) {
      items.push({
        label: "/" + mode + " · " + t("session.mode." + mode),
        choose: () => {
          consume();
          setSessionMode(mode);
        },
      });
    }
  }
  items.push({ label: "/mcp · " + t("composer.mcp"), choose: () => void openMcp(consume) });
  const matching = items.filter((item) => item.label.toLowerCase().startsWith("/" + query.toLowerCase()));
  if (matching.length) showComposer(matching);
  else closeComposer();
}

function mcpStatus(server) {
  const runtime = server.runtime_status;
  if (server.auth_status === "notLoggedIn" || runtime === "authenticationRequired") return "auth";
  if (runtime === "connected") return "connected";
  if (runtime === "starting") return "starting";
  if (runtime === "failed" || runtime === "cancelled") return "failed";
  if (runtime === "disabled") return "disabled";
  return "unknown";
}

async function openMcp(consume) {
  const request = ++composerRequest;
  const target = newSession ? null : threadId;
  showComposer([{ label: t("composer.mcp_loading") }]);
  try {
    const servers = await invoke("list_mcp", { threadId: target, cwd: composerCwd() || null });
    if (request !== composerRequest) return;
    const chooseReference = (server, tool = null, resource = null) => {
      const reference = { server: server.name, tool, resource };
      consume();
      if (!atts.some((a) => a.kind === "mcp" && a.reference.server === reference.server
          && a.reference.tool === reference.tool && a.reference.resource === reference.resource)) {
        addAttachments([{ kind: "mcp", name: tool || resource || server.name, reference }]);
      }
    };
    const serverItems = () => servers.map((server) => ({
      label: server.name + " · " + t("composer.mcp." + mcpStatus(server)),
      choose: () => showComposer([
        { label: t("composer.mcp_back"), choose: () => showComposer(serverItems()) },
        { label: t("composer.mcp_server", { name: server.name }), choose: () => chooseReference(server) },
        ...server.tools.map((tool) => ({
          label: t("composer.mcp_tool", { name: tool }),
          choose: () => chooseReference(server, tool),
        })),
        ...server.resources.map((resource) => ({
          label: t("composer.mcp_resource", { name: resource.name }),
          detail: resource.uri,
          choose: () => chooseReference(server, null, resource.uri),
        })),
      ]),
    }));
    showComposer(servers.length ? serverItems() : [{ label: t("composer.mcp_none") }]);
  } catch {
    if (request === composerRequest) showComposer([{ label: t("composer.mcp_unavailable") }]);
  }
}

async function updateComposer() {
  const message = el.message;
  const cursor = message.selectionStart;
  const slash = message.value.slice(0, cursor).match(/(?:^|\s)\/([a-z]*)$/i);
  if (slash && message.selectionEnd === cursor) {
    composerRequest++;
    const start = cursor - slash[1].length - 1;
    showSlashCommands(slash[1], () => {
      message.setRangeText("", start, cursor, "end");
      closeComposer();
      autoGrow();
      renderDirty();
    });
    return;
  }
  const match = message.value.slice(0, cursor).match(/(?:^|\s)\$([\p{L}\p{N}_.:-]*)$/u);
  const cwd = composerCwd();
  if (!match || !cwd || message.selectionEnd !== cursor) { closeComposer(); return; }
  const request = ++composerRequest;
  const start = cursor - match[1].length - 1;
  let catalog = skillCatalogs.get(cwd);
  if (!catalog) {
    catalog = invoke("list_skills", { cwd }).catch((error) => {
      skillCatalogs.delete(cwd);
      throw error;
    });
    skillCatalogs.set(cwd, catalog);
    showComposer([{ label: t("composer.loading") }]);
  }
  try {
    const query = match[1].toLocaleLowerCase();
    const skills = (await catalog).filter((s) =>
      (s.name + " " + s.description).toLocaleLowerCase().includes(query));
    if (request !== composerRequest || cwd !== composerCwd() || cursor !== message.selectionStart) return;
    showComposer(skills.length ? skills.slice(0, 30).map((skill) => ({
      label: "$" + skill.name,
      detail: skill.description + "\n" + skill.path,
      choose: () => {
        message.setRangeText("$" + skill.name + " ", start, cursor, "end");
        atts = atts.filter((a) => a.kind !== "skill" || a.name !== skill.name);
        addAttachments([{ ...skill, kind: "skill" }]);
        message.focus();
        autoGrow();
        closeComposer();
      },
    })) : [{ label: t("composer.no_skills") }]);
  } catch {
    if (request === composerRequest) showComposer([{ label: t("composer.skills_unavailable") }]);
  }
}

el.message.addEventListener("keydown", (event) => {
  if (composer.hidden || event.isComposing) return;
  const items = [...composer.querySelectorAll("button")];
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    closeComposer();
  } else if (items.length && ["ArrowDown", "ArrowUp", "Enter", "Tab"].includes(event.key)
      && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey) {
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Enter" || event.key === "Tab") items[composerIndex].click();
    else {
      items[composerIndex].classList.remove("active");
      composerIndex = (composerIndex + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
      items[composerIndex].classList.add("active");
      items[composerIndex].scrollIntoView({ block: "nearest" });
    }
  }
});
el.message.addEventListener("blur", closeComposer);
el.message.addEventListener("click", () => void updateComposer());
el.message.addEventListener("input", (event) => {
  const previous = atts.length;
  atts = atts.filter((a) => a.kind !== "skill" || skillMarker(a.name).test(el.message.value));
  if (atts.length !== previous) renderAttachments();
  autoGrow();
  renderDirty();
  if (!event.isComposing) void updateComposer();
});
el.message.addEventListener("compositionend", () => void updateComposer());

el.wake.addEventListener("change", () => {
  if (!editing) store.set("wake", el.wake.checked);
  renderDirty();
});

el.queue.addEventListener("click", async () => {
  const message = el.message.value.trim();
  if (!newSession && !threadId) return showError(t("error.no_chat"));
  if (!message) { focusPrompt(); return showError(t("error.no_prompt")); }
  if (needsConfirm) return showError(t("error.confirm"));
  if (timing === "at" && atDate.getTime() <= Date.now()) return showError(t("error.past"));
  const pad = (n) => String(n).padStart(2, "0");
  const at = timing === "at"
    ? `${atDate.getFullYear()}-${pad(atDate.getMonth() + 1)}-${pad(atDate.getDate())} ${pad(atDate.getHours())}:${pad(atDate.getMinutes())}`
    : null;
  const target = newSession ? { ...newSession, every_reset: timing === "every_reset" } : null;
  const req = {
    thread_id: threadId || "", new_session: target, message, at,
    timing: timing === "every_reset" ? "after_reset" : timing,
    keep_awake: el.wake.checked, attachments: attInputs(),
  };
  el.queue.disabled = true;
  try {
    if (editing) {
      await invoke("update_schedule", { req: { ...req, id: editing.id } });
      await loadSchedules();
      loadForm(schedules.find((s) => s.id === editing.id) || null);
      flash("status.updated");
    } else {
      const created = await invoke("queue_prompt", { req });
      await loadSchedules();
      loadForm(schedules.find((s) => s.id === created.id) || null);
      flash("status.scheduled");
    }
  } catch (e) {
    showError(String(e));
    renderDirty();
  }
});

// Editing a schedule: start another one for the same chat instead.
el.newBtn.addEventListener("click", () => {
  const chat = threadId;
  const session = newSession ? structuredClone(newSession) : null;
  loadForm(null);
  newSession = session;
  threadId = chat;
  baseline = snapshot();
  renderChat();
  renderList();
  renderDirty();
  focusPrompt();
  fit();
});

el.del.addEventListener("click", async () => {
  if (!editing) return;
  if (!delArmed) {
    delArmed = true;
    el.del.textContent = t("action.confirm_delete");
    delTimer = setTimeout(() => { delArmed = false; el.del.textContent = t("action.delete"); }, 3000);
    return;
  }
  clearTimeout(delTimer);
  try {
    await invoke("cancel_schedule", { id: editing.id });
    const keep = threadId;
    await loadSchedules();
    // Next: this chat's most recently created remaining schedule, so several can be
    // deleted in a row; an empty form only once none is left.
    const next = schedules
      .filter((s) => editable(s) && (keep ? s.thread_id === keep : s.new_session))
      .sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at))[0];
    if (next) {
      loadForm(next);
    } else {
      loadForm(null);
      threadId = keep;
      renderChat();
      baseline = snapshot();
      renderDirty();
    }
    fit();
    flash("status.deleted");
  } catch (e) {
    showError(String(e));
  }
});

document.addEventListener("keydown", (e) => {
  if (!panelOpen) return;
  if (e.key === "Escape") {
    if (previewItem) { closePreview(); return; }
    if (dropboxOpen) { closeDropbox(); return; }
    if (!el.menu.hidden || !el.chooser.hidden) { el.menu.hidden = true; closeChooser(); return; }
    if (!projectOptions.hidden) {
      closeProjectPicker();
      projectButton.focus();
      return;
    }
    setOpen(false);
  } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !el.queue.disabled) {
    e.preventDefault();
    el.queue.click();
  }
});

// ---------- detection ----------
// The reset time comes from a separate, slower (network) call. It changes rarely,
// so it is read ahead in the background and the panel never waits for it; opening
// the panel re-reads it and corrects the chip if it changed.
const RESET_MAX_AGE_MS = 5 * 60e3;
let resetReadAt = 0; // when reset_info last succeeded (ms)
let resetBusy = false;
async function refreshReset(maxAge = 0) {
  if (resetBusy || Date.now() - resetReadAt < maxAge) return;
  resetBusy = true;
  let changed = false;
  try {
    const r = await invoke("reset_info");
    const next = new Date(r.reset_at);
    changed = !resetAt || next.getTime() !== resetAt.getTime() || Boolean(r.limited) !== limited;
    resetAt = next;
    limited = Boolean(r.limited);
    store.set("reset", r.reset_at);
    resetReadAt = Date.now();
    if (atAuto && timing === "at") atDate = defaultAt();
  } catch {
    return; // keep the cached reset time
  } finally {
    resetBusy = false;
  }
  if (!changed) return;
  renderPill();
  if (!panelOpen) return;
  renderTiming();
  fit();
}

let detectionRequest = 0;
async function detect() {
  const request = ++detectionRequest;
  const choice = targetChoice;
  const catalog = refreshedThreads;
  payload = null;
  renderChat();
  let next;
  try {
    next = await invoke("detect_active");
  } catch (e) {
    next = { candidates: [], resolved: null };
    if (request === detectionRequest && panelOpen) showError(String(e));
  }
  if (request !== detectionRequest || !panelOpen) return;
  payload = next;
  if (next.threads && catalog === refreshedThreads) refreshedThreads = null;
  // A target explicitly selected while detection was running takes precedence.
  const resolved = payload.resolved;
  if (newSession || choice !== targetChoice) {
    renderAttention();
    renderChat();
    renderList();
    return;
  }
  const own = resolved ? schedules.find((s) => s.thread_id === resolved.id) : null;
  if (own) {
    loadForm(own);
  } else {
    if (editing) loadForm(null);
    threadId = resolved ? resolved.id : null;
    baseline = snapshot();
    renderTiming();
    renderChat();
  }
  renderAttention();
  renderList();
  renderDirty();
  fit();
}

// ---------- open / close with a morph between pill and panel ----------
function holdOverlay() {
  overlayHold = true;
  clearTimeout(holdTimer);
  holdTimer = setTimeout(() => { if (!panelOpen) overlayHold = false; }, 3000);
}

function morphFrom(offset) {
  // Start the card at the pill's place and size, then let it grow into place.
  const card = el.card.getBoundingClientRect();
  const sx = pillW / card.width;
  const sy = 36 / card.height;
  const dx = offset.x + pillW / 2 - (card.left + card.width / 2);
  const dy = offset.y - card.top;
  return `translate(${dx}px, ${dy}px) scale(${sx}, ${sy})`;
}

async function setOpen(next) {
  if (transition || panelOpen === next) return;
  transition = true;
  overlayHold = true;
  try {
    if (next) {
      if (!lastBounds) lastBounds = await invoke("active_codex_window");
      // Lay the panel out invisibly first so the window gets its real height.
      loadForm(newSession ? null : editing);
      el.panel.hidden = false;
      autoGrow();
      el.card.style.transition = "none";
      el.card.classList.add("from-pill");
      const height = Math.ceil(el.card.offsetHeight);
      el.pill.classList.add("gone");
      const offset = await invoke("toggle_panel", { open: true, bounds: lastBounds, height });
      if (offset) pillOffset = offset;
      panelOpen = true;
      el.card.style.transform = morphFrom(pillOffset);
      void el.card.offsetWidth;
      el.card.style.transition = "";
      el.card.classList.remove("from-pill");
      el.card.style.transform = "";
      el.pill.hidden = true;
      focusPrompt();
      fit();
      detect();
      void loadRecentSessions();
      // Always re-read on open (a reset card can move the reset at any time);
      // the read-ahead value shows until this one corrects it.
      refreshReset();
    } else {
      detectionRequest++;
      el.menu.hidden = true;
      el.chooser.hidden = true;
      // Leaving drop-box mode with the panel (the backend resets its flag on close).
      dropboxOpen = false;
      resetDropboxChrome();
      closePreview();
      el.card.style.transform = morphFrom(pillOffset);
      el.card.classList.add("from-pill");
      el.pill.hidden = false;
      el.pill.style.left = pillOffset.x + "px";
      el.pill.style.top = pillOffset.y + "px";
      await new Promise((r) => setTimeout(r, MORPH_MS));
      panelOpen = false;
      el.panel.hidden = true;
      el.card.style.transform = "";
      el.card.classList.remove("from-pill");
      el.pill.style.left = "";
      el.pill.style.top = "";
      await invoke("toggle_panel", { open: false, bounds: lastBounds });
      el.pill.classList.remove("gone");
      overlayHold = false;
      loadSchedules();
    }
  } catch (e) {
    log(`setOpen error ${e}`);
    resetDropboxChrome();
    dropboxOpen = false;
    panelOpen = false;
    el.panel.hidden = true;
    el.pill.hidden = false;
    el.pill.classList.remove("gone");
    overlayHold = false;
  } finally {
    transition = false;
  }
}

// Click opens the panel; dragging (past a few px) moves the pill. While dragging,
// the overlay covers the on-screen part of the Codex window and marks the eight
// anchors on its edges (an L in each corner, a bar mid-edge), the nearest one
// longer and in the accent colour (the pill snaps onto an anchor within a few px).
// The pill keeps that anchor and its offset.
const DRAG_START_PX = 4;
const SNAP_PX = 10;
const layer = $("drag-layer");
let marks = {};      // anchor id -> its edge mark
let nearId = "";
let drag = null;     // the drag in progress
let lastDrag = null; // the drag that just ended: its click must not open the panel
let dragView = false;
let dragEnding = false; // the drop's slide-out is running
const MARK_MS = 300; // the slide-out of .edge-mark in style.css

// Anchors whose home is off screen are neither drawn nor picked (all, if none is on screen).
function dragAnchors(v) {
  const shown = v.anchors.filter((a) => a.shown);
  return shown.length ? shown : v.anchors;
}

function dragPlace(v, d) {
  const w = el.pill.offsetWidth || pillW;
  const x = Math.max(v.min_x, Math.min(v.pill_x + d.dx, v.max_x));
  const y = Math.max(v.min_y, Math.min(v.pill_y + d.dy, v.max_y));
  let best = null;
  let dist = Infinity;
  for (const a of dragAnchors(v)) {
    const dd = Math.hypot(x - a.x, y - a.y);
    if (dd < dist) { dist = dd; best = a; }
  }
  const snap = dist <= SNAP_PX;
  const px = snap ? best.x : x;
  const py = snap ? best.y : y;
  return { x: px, y: py, w, anchor: best, snap, dx: px - best.x, dy: py - best.y };
}

function showDragView(v) {
  dragView = true;
  // One mark per anchor that is on screen, on Codex's real edges (v.codex_*).
  // Solid shapes only, sliding in from the edge rather than fading in:
  // translucent pixels reach the screen differently on some Windows setups.
  layer.replaceChildren();
  marks = {};
  nearId = "";
  const cx = v.codex_x, cy = v.codex_y, cw = v.codex_w, ch = v.codex_h;
  for (const a of dragAnchors(v)) {
    const [side, pos] = a.id.split("-");
    const mark = document.createElement("span");
    mark.className = `edge-mark ${a.id}`;
    // The anchor's point on the edge: the corner itself, or the edge's middle.
    const x = pos === "left" ? cx : pos === "right" ? cx + cw : cx + cw / 2;
    const y = side === "top" ? cy : side === "bottom" ? cy + ch : cy + ch / 2;
    mark.style.setProperty("--x", x + "px");
    mark.style.setProperty("--y", y + "px");
    layer.append(mark);
    marks[a.id] = mark;
  }
  layer.hidden = false;
  document.body.classList.add("drag-view");
  void layer.offsetWidth; // commit the marks outside the edge first, so they slide in
  layer.classList.add("on");
}

function renderDrag(d) {
  const r = dragPlace(d.view, d);
  el.pill.style.left = r.x + "px";
  el.pill.style.top = r.y + "px";
  el.pill.style.visibility = "";
  if (nearId !== r.anchor.id) {
    if (marks[nearId]) marks[nearId].classList.remove("near");
    nearId = r.anchor.id;
    if (marks[nearId]) marks[nearId].classList.add("near");
  }
}

function hideDragView() {
  dragView = false;
  layer.hidden = true;
  layer.classList.remove("on");
  layer.replaceChildren();
  marks = {};
  nearId = "";
  document.body.classList.remove("drag-view");
  el.pill.style.left = "";
  el.pill.style.top = "";
  el.pill.style.visibility = "";
}

el.pill.addEventListener("pointerdown", (e) => {
  holdOverlay();
  if (e.button !== 0 || transition || panelOpen || drag || dragEnding) return;
  drag = { sx: e.screenX, sy: e.screenY, dx: 0, dy: 0, moved: false, view: null, begin: null };
  try { el.pill.setPointerCapture(e.pointerId); } catch { /* not an active pointer */ }
});

el.pill.addEventListener("pointermove", (e) => {
  const d = drag;
  if (!d) return;
  d.dx = e.screenX - d.sx;
  d.dy = e.screenY - d.sy;
  if (!d.moved) {
    if (Math.hypot(d.dx, d.dy) < DRAG_START_PX || !lastBounds) return;
    d.moved = true;
    el.pill.classList.add("dragging");
    // Hidden for the moment the overlay grows, so the pill doesn't jump.
    el.pill.style.visibility = "hidden";
    d.begin = invoke("drag_begin", { bounds: lastBounds })
      .then((v) => {
        d.view = v;
        if (v && v.bounds) lastBounds = v.bounds;
        if (drag === d) { showDragView(v); renderDrag(d); }
        return v;
      })
      .catch(() => { el.pill.style.visibility = ""; return null; });
  }
  holdOverlay();
  if (d.view) renderDrag(d);
});

async function endDrag(e) {
  const d = drag;
  if (!d) return;
  drag = null;
  if (!d.moved) return;
  lastDrag = d; // swallows the click that follows this pointerup (if any)
  setTimeout(() => { if (lastDrag === d) lastDrag = null; }, 400);
  d.dx = e.screenX - d.sx;
  d.dy = e.screenY - d.sy;
  dragEnding = true;
  const v = d.view || (await d.begin);
  const args = { bounds: lastBounds, anchor: null, dx: 0, dy: 0 };
  if (v) {
    if (dragView) renderDrag(d); // the pill rests where it was let go (snapped)
    const r = dragPlace(v, d);
    Object.assign(args, { anchor: r.anchor.id, dx: r.dx, dy: r.dy });
  }
  // Slide the marks back into the edge while the overlay still covers Codex; only
  // then shrink the overlay back to the pill (that would cut them off mid-slide).
  if (dragView && layer.classList.contains("on")) {
    layer.classList.remove("on");
    await new Promise((r) => setTimeout(r, MARK_MS));
  }
  layer.hidden = true;
  try { await invoke("drag_end", args); } catch { /* the next poll re-places it */ }
  dragEnding = false;
  hideDragView();
  el.pill.classList.remove("dragging");
  holdOverlay();
}
el.pill.addEventListener("pointerup", endDrag);
el.pill.addEventListener("pointercancel", endDrag);

el.pill.addEventListener("click", () => {
  if (lastDrag) { lastDrag = null; return; }
  holdOverlay();
  setOpen(true);
});
el.close.addEventListener("click", () => setOpen(false));

async function poll() {
  // A drag owns the overlay until it ends (it may hold still longer than overlayHold).
  if (pollBusy || transition || drag || dragView || dragEnding) return;
  if (!panelOpen && overlayHold) return;
  pollBusy = true;
  try {
    const b = await invoke("active_codex_window");
    if (b) lastBounds = b;
    if (panelOpen) {
      // The follower (src/main.rs) owns the open panel: it hides it while another
      // app is in front and brings it back with Codex. Showing it here would undo that.
    } else if (b) {
      await invoke("position_overlay", { bounds: b, open: false });
    } else if (!overlayHold) {
      await invoke("hide_overlay");
    }
  } catch {
    // Transient failures leave the last state.
  } finally {
    pollBusy = false;
  }
}

// ---------- start ----------
async function applyLocale(pref) {
  // An untouched default prompt follows the language switch; an edited one is kept.
  const untouchedDefault = !editing && el.message.value === t("prompt.default");
  await I18N.init(pref);
  if (untouchedDefault) {
    el.message.value = t("prompt.default");
    baseline = snapshot();
  }
  el.kbd.textContent = IS_MAC ? "⌘↵" : "Ctrl+↵";
  el.queueLabel.textContent = t(editing ? "action.update" : "action.queue");
  el.del.textContent = t(delArmed ? "action.confirm_delete" : "action.delete");
  renderTiming();
  renderChat();
  renderAttention();
  renderList();
  renderRecentSessions();
  renderPill();
  try { await invoke("set_tray_labels", { labels: I18N.trayLabels() }); } catch { /* preview */ }
}

// "light" / "dark" pin the colours; "auto" follows the system (prefers-color-scheme).
function applyTheme(theme) {
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
  else delete document.documentElement.dataset.theme;
}

async function start() {
  let pref = "auto";
  try { pref = await invoke("ui_locale"); } catch { /* preview */ }
  try { applyTheme(await invoke("ui_theme")); } catch { /* preview */ }
  const cached = store.get("reset", null);
  if (cached) resetAt = new Date(cached);
  timing = "after_reset";
  await applyLocale(pref);
  if (events) {
    // Never let a listener failure (sync or async) stop start-up.
    const listen = (name, fn) =>
      Promise.resolve()
        .then(() => events.listen(name, fn))
        .catch((e) => log(`listen ${name} failed: ${e}`));
    listen("locale-changed", (e) => applyLocale(e.payload));
    listen("theme-changed", (e) => applyTheme(e.payload));
    listen("files-dropped", (e) => { if (panelOpen) addPaths(e.payload); });
    listen("files-dragging", (e) => { if (dropboxOpen) renderDropText(e.payload); });
    listen("codex-bounds", (e) => { if (!panelOpen && !drag && !dragView) lastBounds = e.payload; });
  }
  await loadSchedules();
  void loadRecentSessions();
  refreshReset();
  setInterval(() => refreshReset(RESET_MAX_AGE_MS), RESET_MAX_AGE_MS);
  poll();
  setInterval(poll, 1200);
  // Tells the shell the page is alive (it reloads a page that stays silent).
  const beat = () => invoke("heartbeat").catch(() => {});
  beat();
  setInterval(beat, 2000);
  // Refresh countdowns and the schedule list now and then.
  setInterval(() => {
    if (!panelOpen) loadSchedules();
    else renderTiming();
    renderPill();
  }, 30000);
  setInterval(() => {
    if (!panelOpen) return;
    void loadSchedules();
    void loadRecentSessions();
  }, 5000);
}

start();
