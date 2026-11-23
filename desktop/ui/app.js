const core = window.__TAURI__ && window.__TAURI__.core;
const events = window.__TAURI__ && window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

let payload = null;
let panelOpen = false;
let lowConfidence = false;
let anchor = "top-right";
let lastBounds = null;
let pollBusy = false;
let transition = false;
let overlayHold = false;
let holdTimer = 0;

function holdOverlay() {
  // Raised before the window can lose Codex focus; poll() must not hide while
  // it is set. A fallback clears it if the click never becomes a panel.
  log("hold");
  overlayHold = true;
  clearTimeout(holdTimer);
  holdTimer = setTimeout(() => {
    if (!panelOpen) overlayHold = false;
  }, 3000);
}

const pill = $("pill");
const panel = $("panel");
const statusEl = $("detect-status");
const detailEl = $("detect-detail");
const threadEl = $("thread");
const confirmRow = $("confirm-row");
const confirmEl = $("confirm");
const messageEl = $("message");
const timingEl = $("timing");
const atField = $("at-field");
const atEl = $("at");
const wakeEl = $("wake");
const queueEl = $("queue");
const resultEl = $("result");
const schedulesEl = $("schedules");
const scheduleList = $("schedule-list");
const newScheduleEl = $("new-schedule");
const deleteEditEl = $("delete-edit");

let editingId = null;

function log(msg) {
  try {
    invoke("ui_log", { msg: String(msg) }).catch(() => {});
  } catch {
    /* logging must never affect the UI */
  }
}

function invoke(command, args) {
  if (!core) {
    return Promise.reject(new Error("This screen must run inside the auto-resume desktop app."));
  }
  return core.invoke(command, args);
}

function setStatus(text, isError = false) {
  statusEl.textContent = text;
  statusEl.classList.toggle("error", isError);
}

function setResult(text, isError = false) {
  resultEl.textContent = text;
  resultEl.classList.toggle("error", isError);
}

function showDetail(name, meta) {
  detailEl.hidden = false;
  detailEl.replaceChildren();
  const n = document.createElement("div");
  n.className = "detect-name";
  n.textContent = name;
  detailEl.appendChild(n);
  if (meta) {
    const m = document.createElement("div");
    m.className = "detect-meta";
    m.textContent = meta;
    detailEl.appendChild(m);
  }
}

function formatTs(seconds) {
  if (!seconds) return "";
  try {
    return new Date(seconds * 1000).toLocaleString();
  } catch {
    return "";
  }
}

function basename(path) {
  if (!path) return "";
  const parts = String(path).split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : "";
}

function optionLabel(t) {
  const bits = [t.name];
  const cwd = basename(t.cwd);
  if (cwd) bits.push(cwd);
  const activity = formatTs(t.updated_at);
  if (activity) bits.push("last " + activity);
  bits.push(t.id.slice(0, 8));
  return bits.join(" · ");
}

function updateQueueState() {
  const hasThread = Boolean(threadEl.value);
  const needConfirm = lowConfidence && !confirmEl.checked;
  queueEl.disabled = !hasThread || needConfirm;
}

function threadLabel(id) {
  const all = payload ? [...payload.threads, ...payload.candidates] : [];
  const t = all.find((x) => x.id === id);
  return t ? t.name : id.slice(0, 8);
}

function toLocalInput(iso) {
  const d = new Date(iso);
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function scheduleWhen(s) {
  if (s.fire_kind === "after_reset" || !s.fire_at) return "next reset";
  return new Date(s.fire_at).toLocaleString();
}

function editable(s) {
  return s.state === "pending" || s.state === "waiting_reset";
}

function ensureThreadOption(id) {
  if ([...threadEl.options].some((o) => o.value === id)) return;
  const opt = document.createElement("option");
  opt.value = id;
  opt.textContent = id.slice(0, 8);
  threadEl.appendChild(opt);
}

function beginEdit(s, quiet = false) {
  editingId = s.id;
  ensureThreadOption(s.thread_id);
  threadEl.value = s.thread_id;
  messageEl.value = s.message;
  timingEl.value = s.fire_kind === "after_reset" ? "after_reset" : "at";
  atField.hidden = timingEl.value !== "at";
  if (s.fire_at) atEl.value = toLocalInput(s.fire_at);
  wakeEl.checked = Boolean(s.keep_awake);
  lowConfidence = false;
  confirmRow.hidden = true;
  confirmEl.checked = false;
  queueEl.textContent = "Update schedule";
  newScheduleEl.hidden = false;
  deleteEditEl.hidden = false;
  deleteEditEl.textContent = "Delete";
  editDeleteArmed = false;
  clearTimeout(editDeleteTimer);
  updateQueueState();
  if (!quiet) setResult(`Editing ${s.id.slice(0, 8)}`);
  panel.scrollTop = 0;
}

function resetEdit() {
  editingId = null;
  queueEl.textContent = "Queue in Codex";
  newScheduleEl.hidden = true;
  deleteEditEl.hidden = true;
  deleteEditEl.textContent = "Delete";
  editDeleteArmed = false;
  clearTimeout(editDeleteTimer);
  updateQueueState();
}

function enterCreateMode() {
  resetEdit();
  messageEl.value = "";
  timingEl.value = "after_reset";
  atField.hidden = true;
  atEl.value = defaultLocalTime();
  wakeEl.checked = false;
  lowConfidence = false;
  confirmRow.hidden = true;
  confirmEl.checked = false;
  setResult("");
  panel.scrollTop = 0;
}

function renderSchedules(list, autoEdit) {
  // Only active, editable schedules are relevant to this panel. Queued and
  // terminal rows are history, not editable schedules.
  const visible = list.filter(editable).slice(0, 20);
  schedulesEl.hidden = visible.length === 0;
  scheduleList.replaceChildren();
  if (visible.length === 0) {
    enterCreateMode();
    return;
  }
  // Auto-edit only a schedule that belongs to the detected chat. Loading another
  // chat's schedule would silently replace the detected chat in the form.
  const detectedId = payload && payload.resolved ? payload.resolved.id : null;
  const own = detectedId ? visible.find((s) => s.thread_id === detectedId) : null;
  if (autoEdit && !editingId && own) beginEdit(own, true);
  for (const s of visible) {
    const li = document.createElement("li");
    li.className = "schedule-row";
    const main = document.createElement("div");
    main.className = "schedule-main";
    const msg = document.createElement("div");
    msg.className = "schedule-message";
    msg.textContent = s.message.replace(/\s+/g, " ").trim() || "(empty)";
    msg.title = s.message;
    const meta = document.createElement("div");
    meta.className = "schedule-meta";
    meta.textContent = `${threadLabel(s.thread_id)} · ${scheduleWhen(s)} · ${s.state}` +
      (s.keep_awake ? " · keep awake" : "");
    main.append(msg, meta);
    li.appendChild(main);

    const actions = document.createElement("div");
    actions.className = "schedule-actions";
    if (editable(s)) {
      const edit = document.createElement("button");
      edit.textContent = "Edit";
      edit.addEventListener("click", () => beginEdit(s));
      const del = document.createElement("button");
      del.textContent = "Delete";
      let armed = false;
      let disarm = 0;
      del.addEventListener("click", async () => {
        if (!armed) {
          armed = true;
          del.textContent = "Confirm?";
          disarm = setTimeout(() => {
            armed = false;
            del.textContent = "Delete";
          }, 3000);
          return;
        }
        clearTimeout(disarm);
        try {
          await invoke("cancel_schedule", { id: s.id });
          setResult("Schedule canceled");
          enterCreateMode();
          await loadSchedules(true);
        } catch (e) {
          setResult(String(e), true);
        }
      });
      actions.append(edit, del);
    }
    li.appendChild(actions);
    scheduleList.appendChild(li);
  }
  if (editingId && !visible.some((s) => s.id === editingId)) enterCreateMode();
}

async function loadSchedules(autoEdit = false) {
  try {
    const list = await invoke("list_schedules");
    renderSchedules(list, autoEdit);
  } catch (e) {
    setResult(String(e), true);
  }
}

function renderThreads() {
  if (!payload) return;
  let choices = [];
  if (payload.resolved) choices.push(payload.resolved);
  for (const t of payload.candidates) {
    if (!choices.some((c) => c.id === t.id)) choices.push(t);
  }
  for (const t of payload.threads) {
    if (!choices.some((c) => c.id === t.id)) choices.push(t);
  }

  threadEl.replaceChildren();
  if (choices.length === 0) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "No chats found";
    threadEl.appendChild(opt);
    threadEl.disabled = true;
    updateQueueState();
    return;
  }

  threadEl.disabled = false;
  if (!payload.resolved) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "Choose a chat…";
    opt.disabled = true;
    opt.selected = true;
    threadEl.appendChild(opt);
  }
  for (const t of choices) {
    const opt = document.createElement("option");
    opt.value = t.id;
    let suffix = t.scheduled ? " · already scheduled" : "";
    opt.textContent = optionLabel(t) + suffix;
    threadEl.appendChild(opt);
  }
  if (payload.resolved) threadEl.value = payload.resolved.id;
  updateQueueState();
}

function renderDetection() {
  if (!payload) return;
  const parts = [];
  if (payload.title) parts.push("title: " + payload.title);
  if (payload.confidence != null) {
    parts.push("match " + Math.round(payload.confidence * 100) + "%");
  }

  lowConfidence = Boolean(payload.resolved && payload.tier && payload.tier !== "exact");
  confirmRow.hidden = !lowConfidence;
  confirmEl.checked = false;

  if (payload.resolved) {
    if (lowConfidence) {
      setStatus("Possible match — confirm the chat below.");
      parts.push("partial title match; confirm it");
    } else {
      setStatus("Detected the open chat.");
    }
    if (payload.resolved.scheduled) {
      parts.push(payload.resolved.scheduled_at
        ? "already scheduled for " + new Date(payload.resolved.scheduled_at).toLocaleString()
        : "already has a live schedule");
    }
    showDetail(payload.resolved.name, parts.join(" · "));
  } else if (payload.ambiguous) {
    setStatus("Several chats match — choose one.");
    showDetail("Ambiguous title", payload.title || "Choose the chat below.");
  } else if (payload.title_error) {
    setStatus("Could not read the Codex window title.", true);
    showDetail("Choose a chat", payload.title_error);
  } else {
    setStatus("No chat matched — choose one.");
    showDetail("Choose a chat", payload.title || "Pick from the list below.");
  }
  renderThreads();
}

async function detect() {
  setStatus("Detecting the open chat…");
  detailEl.hidden = true;
  queueEl.disabled = true;
  lowConfidence = false;
  confirmRow.hidden = true;
  try {
    payload = await invoke("detect_active");
    renderDetection();
  } catch (e) {
    payload = null;
    setStatus(String(e), true);
    threadEl.replaceChildren();
    threadEl.disabled = true;
  } finally {
    updateQueueState();
  }
}

async function setOpen(next) {
  if (transition || panelOpen === next) return;
  log(`setOpen start next=${next} lastBounds=${Boolean(lastBounds)}`);
  transition = true;
  overlayHold = true;
  // Mark the panel open before awaiting the resize/position command: showing
  // the Tauri window makes Codex lose focus, and the poll must not interpret
  // that as "Codex is gone" and hide the pill mid-click.
  panelOpen = next;
  pill.hidden = next;
  panel.hidden = !next;
  try {
    if (next && !lastBounds) {
      const b = await invoke("active_codex_window");
      if (b) lastBounds = b;
    }
    await invoke("toggle_panel", {
      open: next,
      bounds: next ? lastBounds : null,
    });
  } catch (e) {
    log(`setOpen error ${e}`);
    panelOpen = !next;
    overlayHold = false;
    pill.hidden = !next;
    panel.hidden = next;
    setResult(String(e), true);
    transition = false;
    return;
  }
  log(`setOpen ok next=${next}`);
  transition = false;
  if (!next) overlayHold = false;
  if (next) {
    enterCreateMode();
    await detect();
    await loadSchedules(true);
  } else {
    enterCreateMode();
  }
}

async function poll() {
  if (pollBusy || transition) return;
  if (!panelOpen && overlayHold) return;
  pollBusy = true;
  try {
    const b = await invoke("active_codex_window");
    log(`poll active=${Boolean(b)} panelOpen=${panelOpen} hold=${overlayHold}`);
    if (b) lastBounds = b;
    if (panelOpen) {
      // The panel steals focus from Codex; keep it anchored to the last known
      // Codex window instead of hiding it as soon as Codex loses focus.
      if (lastBounds) {
        await invoke("position_overlay", { bounds: lastBounds, open: true });
      }
    } else if (b) {
      await invoke("position_overlay", { bounds: b, open: false });
    } else if (!panelOpen && !overlayHold) {
      log("poll hide");
      await invoke("hide_overlay");
    }
  } catch {
    // Transient Accessibility/app-server failures just leave the last state.
  } finally {
    pollBusy = false;
  }
}

async function initOverlay() {
  try {
    anchor = await invoke("overlay_anchor");
  } catch {
    anchor = "top-right";
  }
  if (events) {
    events.listen("open-panel", () => {
      if (!panelOpen) setOpen(true);
    });
    events.listen("overlay-anchor-changed", (e) => {
      anchor = e.payload || "top-right";
      if (panelOpen && lastBounds) {
        invoke("position_overlay", { bounds: lastBounds, open: true }).catch(() => {});
      }
    });
  }
  poll();
  setInterval(poll, 1200);
}

function defaultLocalTime() {
  const d = new Date(Date.now() + 30 * 60 * 1000);
  d.setSeconds(0, 0);
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

timingEl.addEventListener("change", () => {
  atField.hidden = timingEl.value !== "at";
});

threadEl.addEventListener("change", () => {
  if (!threadEl.value) confirmEl.checked = false;
  updateQueueState();
});

confirmEl.addEventListener("change", updateQueueState);

const openButton = $("open");
openButton.addEventListener("pointerdown", () => { log("pointerdown"); holdOverlay(); });
openButton.addEventListener("mousedown", () => { log("mousedown"); holdOverlay(); });
openButton.addEventListener("pointerup", () => log("pointerup"));
openButton.addEventListener("click", () => {
  log("click");
  holdOverlay();
  setOpen(true);
});
$("close").addEventListener("click", () => setOpen(false));

queueEl.addEventListener("click", async () => {
  setResult("");
  const threadId = threadEl.value;
  const message = messageEl.value.trim();
  if (!threadId) {
    setResult("Choose a chat first.", true);
    return;
  }
  if (!message) {
    messageEl.focus();
    setResult("Write a prompt first.", true);
    return;
  }
  if (lowConfidence && !confirmEl.checked) {
    setResult("Confirm the possible chat match first.", true);
    return;
  }
  if (timingEl.value === "at") {
    const when = new Date(atEl.value);
    if (!atEl.value || Number.isNaN(when.getTime())) {
      atEl.focus();
      setResult("Choose a valid time.", true);
      return;
    }
    if (when.getTime() <= Date.now()) {
      atEl.focus();
      setResult("Choose a future time, or use Now.", true);
      return;
    }
  }
  queueEl.disabled = true;
  try {
    const at = timingEl.value === "at" ? atEl.value.replace("T", " ") : null;
    if (editingId) {
      const req = {
        id: editingId,
        thread_id: threadId,
        message,
        timing: timingEl.value,
        at,
        keep_awake: wakeEl.checked,
      };
      const updated = await invoke("update_schedule", { req });
      setResult(`Updated · ${scheduleWhen(updated)} · ${updated.id.slice(0, 8)}`, false);
      await loadSchedules(false);
    } else {
      const req = {
        thread_id: threadId,
        message,
        timing: timingEl.value,
        at,
        keep_awake: wakeEl.checked,
      };
      const created = await invoke("queue_prompt", { req });
      const when = created.fire_at
        ? new Date(created.fire_at).toLocaleString()
        : "the next reset";
      setResult(`Scheduled · ${when} · ${created.id.slice(0, 8)}`, false);
      enterCreateMode();
      await loadSchedules(true);
    }
  } catch (e) {
    setResult(String(e), true);
  } finally {
    updateQueueState();
  }
});

newScheduleEl.addEventListener("click", enterCreateMode);

let editDeleteArmed = false;
let editDeleteTimer = 0;
deleteEditEl.addEventListener("click", async () => {
  if (!editingId) return;
  if (!editDeleteArmed) {
    editDeleteArmed = true;
    deleteEditEl.textContent = "Confirm delete?";
    editDeleteTimer = setTimeout(() => {
      editDeleteArmed = false;
      deleteEditEl.textContent = "Delete";
    }, 3000);
    return;
  }
  clearTimeout(editDeleteTimer);
  editDeleteArmed = false;
  deleteEditEl.textContent = "Delete";
  deleteEditEl.disabled = true;
  try {
    await invoke("cancel_schedule", { id: editingId });
    enterCreateMode();
    await loadSchedules(true);
    setResult("Schedule deleted");
  } catch (e) {
    setResult(String(e), true);
  } finally {
    deleteEditEl.disabled = false;
  }
});

messageEl.addEventListener("keydown", (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !queueEl.disabled) {
    queueEl.click();
  }
});

initOverlay();
