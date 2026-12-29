// The settings window: every setting, applied at once, and About with the update check.
// The shell (src/settings.rs) creates it and shows it once it is drawn.
let state = null;
let upd = "idle"; // idle | checking | latest | failed | busy | newer
let offer = null; // a newer release: {version, current, notes, cut, install}

function showPage(name) {
  const known = $("nav").querySelector(`button[data-page="${name}"]:not([hidden])`) ? name : "general";
  for (const b of $("nav").querySelectorAll("button")) {
    b.classList.toggle("on", b.dataset.page === known);
    if (b.dataset.page === known) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  }
  for (const s of $("pages").querySelectorAll("section")) s.hidden = s.dataset.page !== known;
  $("pages").scrollTop = 0;
}

const SPIN_ICON =
  '<svg class="st-spin" viewBox="0 0 16 16" aria-hidden="true"><path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>';

function renderUpdate() {
  const go = $("upd-go");
  const newer = upd === "newer" || (upd === "busy" && offer);
  $("upd-title").textContent = newer ? t("settings.update.new", { latest: offer.version })
    : upd === "latest" ? `${t("tray.update.up_to_date")} ✓`
      : upd === "failed" ? t("tray.update.offline") : t("settings.updates");
  $("upd-sub").textContent = newer ? t("settings.update.have", { current: offer.current }) : t("settings.updates.about");
  go.disabled = upd === "checking" || upd === "busy";
  go.setAttribute("aria-busy", String(upd === "checking" || upd === "busy"));
  go.classList.toggle("primary", upd === "newer");
  const label = upd === "busy" ? t("tray.update.installing")
    : upd === "newer" ? t(offer.install ? "tray.update.install" : "tray.update.download")
      : t("tray.check_updates");
  if (upd === "checking") {
    go.innerHTML = SPIN_ICON;
    go.append(document.createTextNode(label));
  } else {
    go.textContent = label;
  }
  const notes = Boolean(newer && offer.notes && offer.notes.trim());
  $("upd-notes-row").hidden = !notes;
  // No notes here, or only their start: the rest is a click away on GitHub.
  $("upd-page").hidden = !newer || (notes && !offer.cut);
}

function render() {
  if (!state) return;
  I18N.apply();
  renderGeneral();
  renderDefaultPrompt();
  // Only where Codex's message box can be read (else null).
  $("prompt-box-row").hidden = state.prompt_box == null;
  $("prompt-box").checked = Boolean(state.prompt_box);
  numbers("start-wait", [1, 2, 5, 10, 15, 30, 60], state.start_wait, minutes);
  numbers("start-retries", [0, 1, 2, 3, 5, 10], state.start_retries, String);
  $("focus-refresh").checked = state.focus_refresh;
  pickSeg("seg-follow", state.follow_up);
  $("projectless-path").textContent = state.projectless_root;
  $("projectless-reset").hidden = state.projectless_default;
  // Only on a computer with WSL (else null); the restart offer only while its chats show.
  const nav = $("nav").querySelector('[data-page="wsl"]');
  nav.hidden = state.wsl_chats == null;
  if (nav.hidden && nav.classList.contains("on")) showPage("general");
  $("wsl-chats").checked = Boolean(state.wsl_chats);
  $("restart-wsl-row").hidden = !state.wsl_chats;
  $("restart-wsl").checked = state.restart_prompt_wsl;
  $("ver").textContent = state.version;
  $("license").textContent = state.license;
  renderUpdate();
}

function renderDefaultPrompt() {
  // Not while it is being typed in (or saved): a refresh mustn't undo the last keystrokes.
  const box = $("default-prompt");
  const shownPrompt = promptPendingValue !== null ? promptPendingValue : state.default_prompt;
  if (document.activeElement !== box) box.value = shownPrompt;
  const visiblePrompt = document.activeElement === box ? box.value.trim() : shownPrompt;
  $("default-prompt-reset").hidden = !visiblePrompt;
}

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
  $("default-prompt-reset").hidden = !$("default-prompt").value.trim();
  clearTimeout(promptTimer);
  promptTimer = setTimeout(() => saveDefaultPrompt(), 600);
});
$("default-prompt").addEventListener("blur", () => saveDefaultPrompt({ normalize: true }));
// Keep focus off a blur-triggered save when the user clicks ↺ right after typing.
$("default-prompt-reset").addEventListener("mousedown", (e) => e.preventDefault());
$("default-prompt-reset").addEventListener("click", () => {
  $("default-prompt").value = "";
  $("default-prompt-reset").hidden = true;
  persistDefaultPrompt("");
});
window.addEventListener("blur", () => saveDefaultPrompt({ normalize: true }));

// Only the latest refresh draws: replies can arrive out of order.
let refreshSeq = 0;
async function refresh() {
  const seq = ++refreshSeq;
  let next = state;
  try { next = await invoke("popover_state"); } catch (e) { console.error(e); }
  if (seq !== refreshSeq) return;
  state = next;
  render();
}

$("nav").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (b) showPage(b.dataset.page);
});
onSeg("seg-follow", "follow_up");
$("start-wait").addEventListener("change", (e) => set("start_wait", e.target.value));
$("start-retries").addEventListener("change", (e) => set("start_retries", e.target.value));
$("prompt-box").addEventListener("change", (e) => set("prompt_box", e.target.checked));
$("focus-refresh").addEventListener("change", (e) => set("focus_refresh", e.target.checked));
$("wsl-chats").addEventListener("change", (e) => set("wsl_chats", e.target.checked));
$("restart-wsl").addEventListener("change", (e) => set("restart_prompt_wsl", e.target.checked));
$("projectless").addEventListener("click", async () => {
  try { await invoke("popover_pick_projectless"); } catch (e) { console.error(e); }
  await refresh();
});
$("projectless-reset").addEventListener("click", () => set("projectless_root", ""));

const updAction = (name) => invoke("popover_update", { action: name }).catch((e) => console.error(e));
$("upd-go").addEventListener("click", async () => {
  if (upd === "newer") {
    if (offer.install) {
      upd = "busy";
      renderUpdate();
      try {
        await invoke("popover_update", { action: "install" });
      } catch (e) {
        console.error(e);
        if (upd === "busy") {
          upd = offer ? "newer" : "idle";
          renderUpdate();
        }
      }
      return;
    }
    updAction("download");
    return;
  }
  upd = "checking";
  offer = null;
  renderUpdate();
  let found = null;
  try { found = await invoke("popover_check_updates"); } catch (e) { console.error(e); }
  const status = (found && found.status) || "failed";
  if (status === "newer" && found.offer) {
    offer = found.offer;
    renderNotes(offer.notes, $("upd-notes"));
  }
  upd = status === "newer" && !offer ? "failed" : status;
  renderUpdate();
});
$("upd-page").addEventListener("click", () => updAction("page"));
for (const id of ["website", "repository"]) {
  $(id).addEventListener("click", () => invoke("popover_action", { action: id }).catch((e) => console.error(e)));
}

// Settings can change elsewhere (the popover, the command line, System Settings).
window.addEventListener("focus", () => { if (state) refresh(); });

async function start() {
  let pref = "auto";
  try { pref = await invoke("ui_locale"); } catch { /* preview */ }
  try { applyTheme(await invoke("ui_theme")); } catch { /* preview */ }
  await I18N.init(pref);
  await refresh();
  const listen = (name, fn) => tauri.event.listen(name, fn).catch((e) => console.error(e));
  // Opened (again): on the page asked for, else the last one, without an old check's result.
  const page = async () => {
    if (upd === "latest" || upd === "failed") {
      upd = "idle";
      renderUpdate();
    }
    const p = await invoke("settings_page").catch(() => null);
    if (p) showPage(p);
  };
  const ready = (show) => invoke("settings_ready", { title: t("settings.title"), show }).catch((e) => console.error(e));
  listen("locale-changed", async (e) => { await I18N.init(e.payload); render(); ready(false); });
  listen("theme-changed", (e) => applyTheme(e.payload));
  listen("settings-saved", () => refresh());
  listen("settings-page", page);
  listen("update-ended", () => {
    if (upd !== "busy") return;
    upd = offer ? "newer" : "idle";
    renderUpdate();
  });
  showPage("general");
  await page();
  ready(true);
}

start();
