// Skill pills in the prompt box: pure functions (no DOM). Loaded by index.html before app.js
// (as window.SkillTokens) and by the Node tests (../ui-tests/tokens.test.cjs).
//
// Display text (in the textarea): NBSP + U+2007 + U+202F + NNBSP + name + NBSP. The layer
// behind the textarea draws the cube icon over U+2007 U+202F and tints the whole token.
// Saved text (stored and sent): $name, or [$name](path) when two skills share the name.
(function () {
"use strict";
const NB = "\u00A0"; // no-break space: the pill's side room
const NN = "\u202F"; // narrow no-break space: the gap after the symbol
// Reserved under the cube icon the layer draws: a figure space and a narrow no-break space
// (invisible, no-break, silent for screen readers, about the cube's width).
const SYM = "\u2007\u202F";
// Names may contain . : - inside, but end in a letter, digit or _: a sentence's full stop or
// colon after `$name` is not part of it.
const NAME = "[A-Za-z0-9_](?:[A-Za-z0-9_.:-]*[A-Za-z0-9_])?";
// In the box a name's hyphens are non-breaking (U+2011), so a pill never wraps inside its
// name ("-" is a line-break opportunity; ".", ":" and "_" are not).
const NBH = "\u2011";
const SHOWN_NAME = "[A-Za-z0-9_](?:[A-Za-z0-9_.:\u2011]*[A-Za-z0-9_])?";
const TOKEN_RE = new RegExp(`${NB}${SYM}${NN}(${SHOWN_NAME})${NB}`, "g");
const shown = (name) => name.replace(/-/g, NBH);
const unshown = (name) => name.replace(/\u2011/g, "-");
// `$name` not glued to a word before it, or a Markdown link `[$name](path)`. A path may
// contain spaces ("/Volumes/Work Disk/…") and one level of parentheses ("Projects (old)").
const PATH = "(?:[^()\\n]|\\([^()\\n]*\\))+";
const SAVED_RE = new RegExp(`\\[\\$(${NAME})\\]\\((${PATH})\\)|(?<![A-Za-z0-9_$])\\$(${NAME})`, "g");

const tokenText = (name) => `${NB}${SYM}${NN}${shown(name)}${NB}`;

/** A token's text in three parts: the leading space, the reserved spaces the cube is drawn
 * over, and the rest (the gap, the name and the trailing space). */
function tokenParts(token) {
  return [token.slice(0, 1), token.slice(1, 1 + SYM.length), token.slice(1 + SYM.length)];
}

/** Every token in `text`: { start, end, name }. */
function scan(text) {
  const out = [];
  for (const m of text.matchAll(TOKEN_RE)) out.push({ start: m.index, end: m.index + m[0].length, name: unshown(m[1]) });
  return out;
}

const withName = (skills, name) => skills.filter((s) => s.name === name);
const isShared = (skills, name) => withName(skills, name).length > 1;

/**
 * A record for a token nobody told us about: unique → ok, shared → choose, unknown → missing.
 * Its path is only inferred from the name (`pinned` false), so it follows the chat's skills.
 */
function resolve(skills, name) {
  const found = withName(skills, name);
  if (found.length === 1) return { name, path: found[0].path, state: "ok", pinned: false };
  if (found.length > 1) return { name, path: null, state: "choose", pinned: false };
  return { name, path: null, state: "missing", pinned: false };
}

/**
 * A record checked again against a chat's current skills (another chat's folder, or a fresh
 * list). A pinned copy (picked among skills sharing the name, or named by a link that isn't
 * listed) stays that copy, missing if it's gone. A path only inferred from a unique name is
 * matched by name again.
 */
function recheck(r, skills) {
  const listed = r.path && skills.some((s) => s.path === r.path);
  if (r.pinned && r.path) return { ...r, state: listed ? "ok" : "missing" };
  if (listed) return { ...r, state: "ok" };
  return { ...resolve(skills, r.name), start: r.start };
}

/**
 * Saved → display. `bare`: whether a bare `$name` becomes a token (on load, yes; on paste,
 * no, so a pasted "$name" stays text, as typed; pills paste back through the HTML).
 * `bareAt`: offsets of bare `$name`s that become tokens anyway (a pasted pill with no chosen
 * copy). Returns { text, records }.
 */
function toDisplay(saved, skills, { bare = true, bareAt = null } = {}) {
  let text = "";
  const records = [];
  let last = 0;
  for (const m of saved.matchAll(SAVED_RE)) {
    let rec = null;
    if (m[1]) {
      const hit = skills.find((s) => s.path === m[2]);
      // A link names one copy: pinned when that matters (the name is shared, or the copy
      // isn't listed here); a link to a unique skill behaves like its $name.
      rec = hit
        ? { name: hit.name, path: hit.path, state: "ok", pinned: isShared(skills, hit.name) }
        : { name: m[1], path: m[2], state: "missing", pinned: true };
    } else if ((bare || (bareAt && bareAt.has(m.index))) && withName(skills, m[3]).length) {
      rec = resolve(skills, m[3]);
    }
    if (!rec) continue;
    text += saved.slice(last, m.index);
    records.push({ ...rec, start: text.length });
    text += tokenText(rec.name);
    last = m.index + m[0].length;
  }
  return { text: text + saved.slice(last), records };
}

/**
 * HTML for the clipboard: the text, with each pill as a span that names its skill. The
 * attributes are the ones the Codex app itself puts on the clipboard for a skill pill
 * (observed), so a pill pastes back as a pill, here and in Codex; plain text in the
 * selection, a typed "$name" included, stays plain text.
 */
function toClipboardHtml(display, records, skills) {
  const esc = (x) => x.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  const text = (x) => esc(x).replace(/\n/g, "<br>");
  let html = "";
  let last = 0;
  for (const t of scan(display)) {
    const rec = records.find((r) => r.start === t.start && r.name === t.name) || resolve(skills, t.name);
    const sk = rec.path && skills.find((s) => s.path === rec.path);
    const label = (sk && sk.label) || t.name;
    html += text(display.slice(last, t.start));
    html += `<span skill-mention-name="${esc(t.name)}" skill-mention-display-name="${esc(label)}"` +
      (rec.path ? ` skill-mention-path="${esc(rec.path)}" data-prompt-link-href="${esc(rec.path)}"` : "") +
      ` data-prompt-link-label="$${esc(t.name)}">$${esc(t.name)}</span>`;
    last = t.end;
  }
  return `<meta charset="utf-8"><p>${html}${text(display.slice(last))}</p>`;
}

/** Display → saved. `blocked` lists tokens that still need a choice. */
function toSaved(display, records, skills) {
  let text = "";
  let last = 0;
  const blocked = [];
  for (const t of scan(display)) {
    const rec = records.find((r) => r.start === t.start && r.name === t.name) || resolve(skills, t.name);
    text += display.slice(last, t.start);
    if (rec.state === "choose") {
      blocked.push(t);
      text += `$${t.name}`;
    } else if (rec.path && (rec.state === "missing" || isShared(skills, t.name))) {
      text += `[$${t.name}](${rec.path})`;
    } else {
      text += `$${t.name}`;
    }
    last = t.end;
  }
  return { text: text + display.slice(last), blocked };
}

/**
 * Keep records attached across an edit (any kind: typing, IME, paste, cut, undo, drag).
 * `caret`: the caret after the edit when known (it ends the inserted text), which settles
 * which of two identical neighbours was edited. Pass null for undo/redo: browsers don't put
 * the caret at the edited spot reliably then. `graveyard`: recently removed records, used to
 * bring a record back when undo restores its token. `pending`: records for tokens this edit
 * inserted on purpose (picker, paste), by display offset.
 * Returns { records, graveyard }.
 */
function track(oldText, newText, records, skills, { caret = null, graveyard = [], pending = [] } = {}) {
  const oldLen = oldText.length;
  const newLen = newText.length;
  let p = 0;
  const maxP = Math.min(oldLen, newLen);
  while (p < maxP && oldText[p] === newText[p]) p++;
  let q = 0;
  const hasCaret = caret != null && caret >= 0 && caret <= newLen;
  // With a caret, the suffix is measured on its own (the prefix may run past the real edit
  // when the edited text repeats, e.g. two identical tokens); the caret then settles it.
  const maxQ = hasCaret ? maxP : maxP - p;
  while (q < maxQ && oldText[oldLen - 1 - q] === newText[newLen - 1 - q]) q++;
  if (hasCaret) {
    // The inserted text ends at the caret: no more suffix than what follows it, and the edit
    // starts no later than the caret.
    q = Math.min(q, newLen - caret);
    p = Math.min(p, caret, maxP - q);
  }
  const oldEnd = oldLen - q; // the edit replaced old [p, oldEnd) …
  const delta = newLen - oldLen; // … with new [p, oldEnd + delta)
  const kept = [];
  // Earlier edits' dead records match only where they were; this edit's also where they'd be
  // if the edit really was before them (a misplaced edit range must not lose a copy).
  const dead = graveyard.map(({ shifted, ...r }) => r);
  for (const r of records) {
    const end = r.start + tokenText(r.name).length;
    if (end <= p) kept.push(r);
    else if (r.start >= oldEnd) kept.push({ ...r, start: r.start + delta });
    else dead.push({ ...r, shifted: r.start + delta });
  }
  const tokens = scan(newText);
  const out = [];
  for (const t of tokens) {
    // A deliberate insert (picker, paste) wins: choosing a copy for an existing token replaces
    // it with identical text, so the old record would otherwise survive the no-op edit.
    let rec = pending.find((r) => r.start === t.start && r.name === t.name);
    if (!rec) rec = kept.find((r) => r.start === t.start && r.name === t.name);
    if (!rec) {
      let i = dead.findIndex((r) => r.name === t.name && r.start === t.start);
      if (i < 0) i = dead.findIndex((r) => r.name === t.name && r.shifted === t.start);
      if (i >= 0) rec = dead.splice(i, 1)[0];
    }
    if (!rec) rec = resolve(skills, t.name);
    const { shifted, ...clean } = rec;
    out.push({ ...clean, start: t.start });
  }
  return { records: out, graveyard: dead.slice(-20) };
}

/**
 * What an edit changed, in the new text: { from, to } (empty when text was only removed), or
 * null when the text is the same.
 */
function changedRange(oldText, newText) {
  if (oldText === newText) return null;
  const maxP = Math.min(oldText.length, newText.length);
  let p = 0;
  while (p < maxP && oldText[p] === newText[p]) p++;
  let q = 0;
  while (q < maxP - p && oldText[oldText.length - 1 - q] === newText[newText.length - 1 - q]) q++;
  return { from: p, to: newText.length - q };
}

/**
 * The token at `pos`: { start, end, name } or null. `inside`: strictly inside. Otherwise the
 * token starting at or containing `pos` wins over one ending there (two tokens can touch).
 */
function tokenAt(text, pos, { inside = false } = {}) {
  const all = scan(text);
  if (inside) return all.find((t) => pos > t.start && pos < t.end) || null;
  return all.find((t) => pos >= t.start && pos < t.end) || all.find((t) => pos === t.end) || null;
}

// Only ordinary whitespace separates words: a token's own no-break spaces don't.
const SPACE = /[ \t\n\r]/;

/** Ordinary spaces to put around a token inserted at [from, to) so it doesn't glue to neighbours. */
function padFor(text, from, to) {
  const before = from > 0 && !SPACE.test(text[from - 1]) ? " " : "";
  const after = to < text.length && SPACE.test(text[to]) ? "" : " ";
  return { before, after };
}

/** The `$query` the caret is typing, if any: { from, query }. `$` must start a word. */
function dollarQuery(text, caret) {
  const m = /(^|\s)\$([A-Za-z0-9_.:-]*)$/.exec(text.slice(0, caret));
  return m ? { from: caret - m[2].length - 1, query: m[2] } : null;
}

/** The `/query` slash command the caret is typing, if any: { from, query }. `/` must start a word. */
function slashQuery(text, caret) {
  const m = /(^|\s)\/([A-Za-z0-9_-]*)$/.exec(text.slice(0, caret));
  return m ? { from: caret - m[2].length - 1, query: m[2] } : null;
}

/** Skills matching a picker query: name prefix first, then name/label/description. */
function filterSkills(skills, query, onlyName = null) {
  const q = query.toLowerCase();
  const pool = onlyName ? skills.filter((s) => s.name === onlyName) : skills;
  const score = (s) => {
    const n = s.name.toLowerCase();
    if (n.startsWith(q)) return 0;
    if (n.includes(q) || (s.label || "").toLowerCase().includes(q)) return 1;
    if ((s.description || "").toLowerCase().includes(q)) return 2;
    return 3;
  };
  return pool.map((s) => [score(s), s]).filter(([k]) => k < 3).sort((a, b) => a[0] - b[0]).map(([, s]) => s);
}

/**
 * Where a step from `c` lands when it would end at or inside a pill: the pill's far edge
 * (one character back or forward, as ← → Backspace Delete), else null.
 */
function pillEdge(display, c, back) {
  const tk = scan(display).find((x) => (back ? x.start < c && c <= x.end : x.start <= c && c < x.end));
  return tk ? (back ? tk.start : tk.end) : null;
}

/**
 * The same for a word step (Option/Ctrl with ← → Backspace Delete), where the browser can't be
 * asked for its own step (app.js wordStep): a step that starts at the pill or reaches it
 * across spaces covers the whole pill.
 */
function wordEdge(display, c, back) {
  let p = c;
  if (back) while (p > 0 && (display[p - 1] === " " || display[p - 1] === "\t")) p--;
  else while (p < display.length && (display[p] === " " || display[p] === "\t")) p++;
  return pillEdge(display, p, back);
}

/** Saved text with each skill link shown as its `$name` (the schedule list's preview). */
function linkNames(saved) {
  return saved.replace(SAVED_RE, (all, linkName) => (linkName ? `$${linkName}` : all));
}

const api = { NB, NN, SYM, recheck, pillEdge, wordEdge, linkNames, tokenParts, toClipboardHtml, tokenText, scan, isShared, resolve, toDisplay, toSaved, track, changedRange, tokenAt, padFor, dollarQuery, slashQuery, filterSkills };
if (typeof module !== "undefined" && module.exports) module.exports = api;
else globalThis.SkillTokens = api;
})();
