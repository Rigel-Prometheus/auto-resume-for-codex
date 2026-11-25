// auto-resume panel (DESIGN §4.0c). All visible text comes from I18N (locales/*.json).
const core = window.__TAURI__ && window.__TAURI__.core;
const events = window.__TAURI__ && window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const t = (k, p) => I18N.t(k, p);

const PAD = 24; // must match PAD in src/main.rs and --pad in style.css
const MORPH_MS = 190;
const IS_MAC = /Mac/i.test(navigator.platform || navigator.userAgent);

const el = {
  pill: $("pill"), pillPlus: $("pill-plus"), pillNext: $("pill-next"),
  panel: $("panel"), card: $("card"),
  chat: $("chat"), chatName: $("chat-name"), status: $("status"), close: $("close"),
  chooser: $("chooser"), search: $("chat-search"), chatList: $("chat-list"),
  attn: $("attn"), attnText: $("attn-text"), attnName: $("attn-name"), attnBtn: $("attn-btn"),
  message: $("message"),
  when: $("when"), whenLabel: $("when-label"), whenTime: $("when-time"), whenRel: $("when-rel"),
  menu: $("when-menu"), menuReset: $("menu-reset"), menuAt: $("menu-at"),
  queue: $("queue"), queueLabel: $("queue-label"), dirty: $("dirty"), kbd: $("kbd"),
  picker: $("picker"), day: $("day"), hh: $("hh"), mm: $("mm"),
  wake: $("wake"), del: $("delete"), listToggle: $("list-toggle"),
  listWrap: $("list-wrap"), list: $("list"), toast: $("toast"),
};

// ---------- state ----------
let payload = null;          // detection result
let schedules = [];          // editable schedules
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

function basename(path) {
  const parts = String(path || "").split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : "";
}

function threads() { return payload ? payload.threads || [] : []; }
function threadById(id) { return threads().find((x) => x.id === id) || (payload && payload.candidates || []).find((x) => x.id === id); }
function chatName(id) { const x = threadById(id); return x ? (x.name || t("chat.unnamed")) : id ? id.slice(0, 8) : ""; }

function fireDate(s) {
  if (s.fire_kind === "after_reset" || !s.fire_at) return resetAt;
  return new Date(s.fire_at);
}

// ---------- messages that never move the layout ----------
function flash(key) {
  el.status.textContent = t(key);
  el.status.classList.add("show");
  clearTimeout(statusTimer);
  statusTimer = setTimeout(() => el.status.classList.remove("show"), 2600);
}

function showError(text) {
  el.toast.textContent = text;
  el.toast.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.toast.hidden = true; }, 6000);
}
el.toast.addEventListener("click", () => { el.toast.hidden = true; });

// ---------- panel height follows its content ----------
let fitQueued = false;
function fit() {
  if (!panelOpen || fitQueued) return;
  fitQueued = true;
  requestAnimationFrame(async () => {
    fitQueued = false;
    if (!panelOpen || !lastBounds) return;
    // Layout height: unlike getBoundingClientRect, it ignores the morph's scale.
    const h = Math.ceil(el.card.offsetHeight);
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
  if (timing === "after_reset") {
    el.whenLabel.textContent = t("timing.after_reset");
    if (resetAt) {
      el.whenTime.textContent = fmtTime(resetAt);
      el.whenRel.textContent = "· " + fmtIn(resetAt);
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
  el.chooser.hidden = true;
  el.menu.hidden = !el.menu.hidden;
});
el.menu.addEventListener("click", (e) => {
  const b = e.target.closest("[data-timing]");
  if (!b) return;
  el.menu.hidden = true;
  setTiming(b.dataset.timing);
  if (timing !== "now") store.set("timing", timing);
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
  return JSON.stringify([threadId, el.message.value.trim(), timing, timing === "at" && atDate ? atDate.getTime() : 0, el.wake.checked]);
}

function renderDirty() {
  const changed = snapshot() !== baseline;
  const hasPrompt = el.message.value.trim().length > 0;
  el.dirty.hidden = !(editing && changed);
  el.queue.disabled = !threadId || !hasPrompt || needsConfirm || (editing && !changed);
}

function loadForm(s) {
  editing = s;
  delArmed = false;
  clearTimeout(delTimer);
  if (s) {
    threadId = s.thread_id;
    el.message.value = s.message;
    if (s.fire_kind === "after_reset") {
      timing = "after_reset";
    } else {
      timing = "at";
      atDate = new Date(s.fire_at);
      atAuto = false;
    }
    el.wake.checked = Boolean(s.keep_awake);
  } else {
    el.message.value = "";
    timing = store.get("timing", "after_reset") === "at" ? "at" : "after_reset";
    atDate = timing === "at" ? defaultAt() : null;
    atAuto = timing === "at";
    el.wake.checked = Boolean(store.get("wake", false));
  }
  el.queueLabel.textContent = t(s ? "action.update" : "action.queue");
  el.del.hidden = !s;
  el.del.textContent = t("action.delete");
  autoGrow();
  renderTiming();
  renderChat();
  renderList();
  baseline = snapshot();
  renderDirty();
}

function renderChat() {
  el.chatName.classList.remove("pending");
  el.chatName.textContent = threadId ? chatName(threadId) : "";
  if (!payload) {
    el.chatName.textContent = t("chat.detecting");
    el.chatName.classList.add("pending");
  }
}

function renderAttention() {
  const partial = payload && payload.resolved && payload.tier && payload.tier !== "exact";
  needsConfirm = Boolean(partial) && threadId === payload.resolved.id;
  if (needsConfirm) {
    el.attnText.textContent = t("chat.partial") + ":";
    el.attnName.textContent = payload.resolved.name;
    el.attnBtn.textContent = t("chat.confirm");
    el.attnBtn.dataset.act = "confirm";
    el.attn.hidden = false;
  } else if (payload && !threadId) {
    el.attnText.textContent = t("chat.none");
    el.attnName.textContent = "";
    el.attnBtn.textContent = t("chat.choose") + " ▾";
    el.attnBtn.dataset.act = "choose";
    el.attn.hidden = false;
  } else {
    el.attn.hidden = true;
  }
}

el.attnBtn.addEventListener("click", (e) => {
  e.stopPropagation();
  if (el.attnBtn.dataset.act === "confirm") {
    needsConfirm = false;
    el.attn.hidden = true;
    renderDirty();
    el.message.focus();
  } else {
    openChooser();
  }
});

// ---------- chat chooser ----------
function openChooser() {
  el.menu.hidden = true;
  el.chooser.hidden = false;
  el.search.value = "";
  renderChooser();
  el.search.focus();
}

function renderChooser() {
  const q = el.search.value.trim().toLowerCase();
  const list = [...threads()]
    .sort((a, b) => (b.updated_at || 0) - (a.updated_at || 0))
    .filter((x) => !q || (x.name || "").toLowerCase().includes(q) || basename(x.cwd).toLowerCase().includes(q));
  el.chatList.replaceChildren();
  if (!list.length) {
    const li = document.createElement("li");
    li.className = "empty";
    li.textContent = t("chat.empty");
    el.chatList.appendChild(li);
    return;
  }
  for (const x of list.slice(0, 200)) {
    const li = document.createElement("li");
    const b = document.createElement("button");
    if (x.id === threadId) b.classList.add("sel");
    const n = document.createElement("span");
    n.className = "n";
    n.textContent = x.name || t("chat.unnamed");
    const d = document.createElement("span");
    d.className = "d";
    d.textContent = basename(x.cwd);
    b.append(n, d);
    b.addEventListener("click", () => chooseChat(x.id));
    li.appendChild(b);
    el.chatList.appendChild(li);
  }
}

function chooseChat(id) {
  el.chooser.hidden = true;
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
  el.message.focus();
}

el.chat.addEventListener("click", (e) => {
  e.stopPropagation();
  if (el.chooser.hidden) openChooser(); else el.chooser.hidden = true;
});
el.search.addEventListener("input", renderChooser);
el.search.addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    const first = el.chatList.querySelector("button");
    if (first) first.click();
  }
});
document.addEventListener("click", (e) => {
  if (!el.chooser.hidden && !el.chooser.contains(e.target)) el.chooser.hidden = true;
  if (!el.menu.hidden && !el.menu.contains(e.target)) el.menu.hidden = true;
});

// ---------- other schedules ----------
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
    c.textContent = chatName(s.thread_id);
    m.append(p, c);
    const w = document.createElement("span");
    w.className = "w";
    const d = fireDate(s);
    w.textContent = s.fire_kind === "after_reset" ? t("list.after_reset") + (d ? " " + fmtTime(d) : "") : fmtTime(d);
    b.append(m, w);
    b.addEventListener("click", () => {
      needsConfirm = false;
      loadForm(s);
      renderAttention();
      renderDirty();
      el.message.focus();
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
  try {
    const all = await invoke("list_schedules");
    schedules = all.filter((s) => s.state === "pending" || s.state === "waiting_reset");
  } catch (e) {
    schedules = [];
    if (panelOpen) showError(String(e));
  }
  renderPill();
}

// ---------- pill ----------
function renderPill() {
  const times = schedules.map(fireDate).filter(Boolean).map((d) => d.getTime());
  const next = times.length ? new Date(Math.min(...times)) : null;
  const any = schedules.length > 0;
  el.pillPlus.hidden = any;
  el.pillNext.hidden = !any;
  el.pill.classList.toggle("counting", any);
  el.pillNext.textContent = next ? "⏱ " + fmtIn(next) : "⏱";
  el.pill.title = next ? t("pill.next", { time: fmtIn(next) }) : t("pill.title");
  fitPill();
}

function fitPill() {
  if (panelOpen || el.pill.hidden) return;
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

// ---------- actions ----------
el.message.addEventListener("input", () => { autoGrow(); renderDirty(); });
el.wake.addEventListener("change", () => {
  if (!editing) store.set("wake", el.wake.checked);
  renderDirty();
});

el.queue.addEventListener("click", async () => {
  const message = el.message.value.trim();
  if (!threadId) return showError(t("error.no_chat"));
  if (!message) { el.message.focus(); return showError(t("error.no_prompt")); }
  if (needsConfirm) return showError(t("error.confirm"));
  if (timing === "at" && atDate.getTime() <= Date.now()) return showError(t("error.past"));
  const pad = (n) => String(n).padStart(2, "0");
  const at = timing === "at"
    ? `${atDate.getFullYear()}-${pad(atDate.getMonth() + 1)}-${pad(atDate.getDate())} ${pad(atDate.getHours())}:${pad(atDate.getMinutes())}`
    : null;
  const req = { thread_id: threadId, message, timing, at, keep_awake: el.wake.checked };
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
    loadForm(null);
    threadId = keep;
    renderChat();
    baseline = snapshot();
    renderDirty();
    flash("status.deleted");
  } catch (e) {
    showError(String(e));
  }
});

document.addEventListener("keydown", (e) => {
  if (!panelOpen) return;
  if (e.key === "Escape") {
    if (!el.menu.hidden || !el.chooser.hidden) { el.menu.hidden = true; el.chooser.hidden = true; return; }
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

async function detect() {
  payload = null;
  renderChat();
  try {
    payload = await invoke("detect_active");
  } catch (e) {
    payload = { threads: [], candidates: [], resolved: null };
    showError(String(e));
  }
  // The detected chat's own schedule opens for editing; another chat's never does.
  const resolved = payload.resolved;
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
      loadForm(editing);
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
      el.message.focus();
      fit();
      detect();
      // Always re-read on open (a reset card can move the reset at any time);
      // the read-ahead value shows until this one corrects it.
      refreshReset();
    } else {
      el.menu.hidden = true;
      el.chooser.hidden = true;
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
    panelOpen = false;
    el.panel.hidden = true;
    el.pill.hidden = false;
    el.pill.classList.remove("gone");
    overlayHold = false;
  } finally {
    transition = false;
  }
}

// Click opens the panel; dragging (past a few px) moves the pill, which then keeps
// that offset from its home in Codex's title bar (tray: Reset position).
const DRAG_START_PX = 4;
let drag = null;
let lastDrag = null; // the drag that just ended: its click must not open the panel
const dragSent = { busy: false, next: null }; // at most one move in flight; keep the latest
function sendDrag(dx, dy, done) {
  if (!lastBounds) return;
  const args = { bounds: lastBounds, dx, dy, done };
  if (done) dragSent.next = null; // the final position wins over a pending move
  else if (dragSent.busy) { dragSent.next = args; return; }
  dragSent.busy = true;
  invoke("drag_pill", args).catch(() => {}).finally(() => {
    dragSent.busy = false;
    const n = dragSent.next;
    dragSent.next = null;
    if (n) sendDrag(n.dx, n.dy, n.done);
  });
}
el.pill.addEventListener("pointerdown", (e) => {
  holdOverlay();
  if (e.button !== 0 || transition) return;
  drag = { x: e.screenX, y: e.screenY, moved: false };
  el.pill.setPointerCapture(e.pointerId);
});
el.pill.addEventListener("pointermove", (e) => {
  if (!drag) return;
  const dx = e.screenX - drag.x;
  const dy = e.screenY - drag.y;
  if (!drag.moved && Math.hypot(dx, dy) < DRAG_START_PX) return;
  drag.moved = true;
  el.pill.classList.add("dragging");
  holdOverlay();
  sendDrag(dx, dy, false);
});
function endDrag(e) {
  if (!drag) return;
  const d = drag;
  drag = null;
  el.pill.classList.remove("dragging");
  if (!d.moved) return;
  d.suppressClick = true;
  lastDrag = d;
  sendDrag(e.screenX - d.x, e.screenY - d.y, true);
  holdOverlay();
}
el.pill.addEventListener("pointerup", endDrag);
el.pill.addEventListener("pointercancel", endDrag);
el.pill.addEventListener("click", () => {
  if (lastDrag && lastDrag.suppressClick) { lastDrag = null; return; }
  holdOverlay();
  setOpen(true);
});
el.close.addEventListener("click", () => setOpen(false));

async function poll() {
  if (pollBusy || transition) return;
  if (!panelOpen && overlayHold) return;
  pollBusy = true;
  try {
    const b = await invoke("active_codex_window");
    if (b) lastBounds = b;
    if (panelOpen) {
      // The panel takes focus from Codex; keep it anchored to the last Codex window.
      if (lastBounds) await invoke("position_overlay", { bounds: lastBounds, open: true });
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
  await I18N.init(pref);
  el.kbd.textContent = IS_MAC ? "⌘↵" : "Ctrl+↵";
  el.queueLabel.textContent = t(editing ? "action.update" : "action.queue");
  el.del.textContent = t(delArmed ? "action.confirm_delete" : "action.delete");
  renderTiming();
  renderChat();
  renderAttention();
  renderList();
  renderPill();
  try { await invoke("set_tray_labels", { labels: I18N.trayLabels() }); } catch { /* preview */ }
}

async function start() {
  let pref = "auto";
  try { pref = await invoke("ui_locale"); } catch { /* preview */ }
  const cached = store.get("reset", null);
  if (cached) resetAt = new Date(cached);
  timing = "after_reset";
  await applyLocale(pref);
  if (events) {
    events.listen("open-panel", () => { if (!panelOpen) setOpen(true); });
    events.listen("locale-changed", (e) => applyLocale(e.payload));
  }
  await loadSchedules();
  refreshReset();
  setInterval(() => refreshReset(RESET_MAX_AGE_MS), RESET_MAX_AGE_MS);
  poll();
  setInterval(poll, 1200);
  // Refresh countdowns and the schedule list now and then.
  setInterval(() => {
    if (!panelOpen) loadSchedules();
    else renderTiming();
    renderPill();
  }, 30000);
}

start();
