// Tests for the prompt box's skill pills (desktop/ui/tokens.js). Run: node --test desktop/ui-tests/tokens.test.cjs
// (kept outside ui/, which is bundled into the app).
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { recheck, pillEdge, wordEdge, linkNames, tokenParts, toDisplay, toSaved, toClipboardHtml, track, tokenText, scan, dollarQuery, slashQuery, padFor, tokenAt, changedRange } = require("../ui/tokens.js");

const A = "/u/.agents/skills/inspire/SKILL.md";
const C = "/u/other/skills/inspire/SKILL.md";
const W = "/u/.agents/skills/wait-what/SKILL.md";
const skills = [
  { name: "wait-what", path: W },
  { name: "inspire", path: A },
  { name: "inspire", path: C },
  { name: "pdf:pdf", path: "/u/p/SKILL.md" },
];
const T = tokenText;

test("round trip of every saved form", () => {
  for (const s of [
    "$wait-what Recheck the sign.",
    `Then [$inspire](${A}) and [$inspire](${C}).`,
    `Twice the same: [$inspire](${A}) [$inspire](${A})`,
    "Plugin: $pdf:pdf.",
    "Not skills: $5, $HOME, a$wait-what, $unknown.",
    "Line one\n$wait-what\nline three",
  ]) {
    const d = toDisplay(s, skills);
    const back = toSaved(d.text, d.records, skills);
    assert.equal(back.text, s);
    assert.deepEqual(back.blocked, []);
  }
});

test("a pill's name never wraps: hyphens are non-breaking in the box only", () => {
  assert.ok(!T("wait-what").includes("-"));
  const d = toDisplay("Use $wait-what now.", skills);
  assert.equal(scan(d.text)[0].name, "wait-what");
  assert.equal(toSaved(d.text, d.records, skills).text, "Use $wait-what now.");
});

test("punctuation after a name is not part of it", () => {
  const d = toDisplay("Use $wait-what. Then $pdf:pdf: done.", skills);
  assert.equal(d.records.length, 2);
  assert.equal(toSaved(d.text, d.records, skills).text, "Use $wait-what. Then $pdf:pdf: done.");
});

test("load: tokens, untouched text, missing and choose states", () => {
  const d = toDisplay(`$wait-what $5 [$gone](/x/SKILL.md) $inspire`, skills);
  assert.equal(d.text, `${T("wait-what")} $5 ${T("gone")} ${T("inspire")}`);
  assert.deepEqual(d.records.map((r) => r.state), ["ok", "missing", "choose"]);
  const s = toSaved(d.text, d.records, skills);
  assert.equal(s.blocked.length, 1); // a bare shared name can't be sent as is
  assert.equal(s.text, `$wait-what $5 [$gone](/x/SKILL.md) $inspire`);
});

test("plain-text paste keeps links but leaves a bare $name as text", () => {
  const d = toDisplay(`$wait-what and [$inspire](${C})`, skills, { bare: false });
  assert.equal(d.text, `$wait-what and ${T("inspire")}`);
  assert.equal(d.records[0].path, C);
});

test("clipboard HTML names every pill, and leaves a typed $name as text", () => {
  // The user's case: two pills next to each other, then a typed $wait-what.
  const d = toDisplay(`Go. [$inspire](${C}) $wait-what `, skills);
  const html = toClipboardHtml(d.text + "and $wait-what", d.records, skills);
  const spans = [...html.matchAll(/skill-mention-name="([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(spans, ["inspire", "wait-what"]);
  assert.ok(html.includes(`skill-mention-path="${C}"`));
  assert.ok(html.endsWith("and $wait-what</p>")); // the typed one stays plain text
});

function edit(display, records, from, to, insert, opts = {}) {
  const next = display.slice(0, from) + insert + display.slice(to);
  const caret = from + insert.length;
  return { text: next, ...track(display, next, records, skills, { caret, ...opts }) };
}

test("same name twice, different copies: delete the first keeps the second's copy", () => {
  const d = toDisplay(`x [$inspire](${A}) [$inspire](${C}) y`, skills);
  const [t1] = scan(d.text);
  const r = edit(d.text, d.records, t1.start, t1.end + 1, ""); // the token and its space
  assert.equal(r.records.length, 1);
  assert.equal(r.records[0].path, C);
  assert.equal(toSaved(r.text, r.records, skills).text, `x [$inspire](${C}) y`);
});

test("same name twice, adjacent, delete the second keeps the first's copy", () => {
  const d = toDisplay(`[$inspire](${A}) [$inspire](${C})`, skills);
  const [, t2] = scan(d.text);
  const r = edit(d.text, d.records, t2.start - 1, t2.end, "");
  assert.equal(toSaved(r.text, r.records, skills).text, `[$inspire](${A})`);
});

test("same name twice, same copy, typing between them", () => {
  const d = toDisplay(`[$inspire](${A}) [$inspire](${A})`, skills);
  const [t1] = scan(d.text);
  const r = edit(d.text, d.records, t1.end, t1.end, " and then");
  assert.equal(toSaved(r.text, r.records, skills).text, `[$inspire](${A}) and then [$inspire](${A})`);
});

test("editing a token's name (caret forced inside) leaves a missing token, saved as $name", () => {
  const d = toDisplay(`a $wait-what b`, skills);
  const [t] = scan(d.text);
  const at = t.start + T("wait-what").indexOf("wait") + 1; // after the name's first letter
  const r = edit(d.text, d.records, at, at, "X");
  assert.deepEqual(r.records.map((x) => [x.name, x.state]), [["wXait-what", "missing"]]);
  assert.equal(toSaved(r.text, r.records, skills).text, "a $wXait-what b");
});

test("deleting one of two identical neighbours by Backspace picks the right one", () => {
  const d = toDisplay(`[$inspire](${A}) [$inspire](${C})`, skills);
  const [t1] = scan(d.text);
  // Backspace at the first token's end with the token selected: caret ends at t1.start.
  const r = edit(d.text, d.records, t1.start, t1.end, "");
  assert.equal(toSaved(r.text, r.records, skills).text, ` [$inspire](${C})`);
});

test("undo of a deletion brings the record back", () => {
  const d = toDisplay(`x [$inspire](${C}) y`, skills);
  const [t] = scan(d.text);
  const del = edit(d.text, d.records, t.start, t.end, "");
  assert.equal(del.records.length, 0);
  const undo = track(del.text, d.text, del.records, skills, { graveyard: del.graveyard });
  assert.equal(undo.records[0].path, C);
  assert.equal(undo.records[0].state, "ok");
});

test("a restored shared token with no history needs a choice", () => {
  const text = `x ${T("inspire")} y`;
  const r = track("x  y", text, [], skills);
  assert.equal(r.records[0].state, "choose");
  assert.equal(toSaved(text, r.records, skills).blocked.length, 1);
});

test("picker insert: pending record wins", () => {
  const before = "Then $ins";
  const q = dollarQuery(before, before.length);
  assert.deepEqual(q, { from: 5, query: "ins" });
  const pad = padFor(before, q.from, before.length);
  const ins = pad.before + T("inspire") + pad.after;
  const next = before.slice(0, q.from) + ins;
  const pending = [{ name: "inspire", path: C, state: "ok", start: q.from + pad.before.length }];
  const r = track(before, next, [], skills, { caret: next.length, pending });
  assert.equal(toSaved(next, r.records, skills).text, `Then [$inspire](${C}) `);
});

test("choosing a copy for a 'choose' token (identical text) takes effect", () => {
  const d = toDisplay("Use $inspire here", skills);
  assert.equal(d.records[0].state, "choose");
  const [t] = scan(d.text);
  const pending = [{ name: "inspire", path: A, state: "ok", start: t.start }];
  const r = track(d.text, d.text, d.records, skills, { caret: t.end, pending });
  assert.equal(toSaved(d.text, r.records, skills).text, `Use [$inspire](${A}) here`);
});

test("undo of CJK text typed before a shared token keeps its copy", () => {
  const d = toDisplay(`a [$inspire](${C}) b`, skills);
  const [t] = scan(d.text);
  // IME: "ni" composes, then becomes 你好 (two composition inputs, caret at its end).
  const s1 = edit(d.text, d.records, t.start, t.start, "ni");
  const s2 = edit(s1.text, s1.records, t.start, t.start + 2, "你好");
  assert.equal(toSaved(s2.text, s2.records, skills).text, `a 你好[$inspire](${C}) b`);
  // Undo removes 你好; the browser leaves the caret at the end of the text. Without the caret
  // hint (history input) the pill keeps its copy.
  const u = track(s2.text, d.text, s2.records, skills, { caret: null, graveyard: s2.graveyard });
  assert.equal(toSaved(d.text, u.records, skills).text, `a [$inspire](${C}) b`);
  // Even with a wrong caret hint, the dropped record is found at its shifted place.
  const w = track(s2.text, d.text, s2.records, skills, { caret: d.text.length, graveyard: s2.graveyard });
  assert.equal(toSaved(d.text, w.records, skills).text, `a [$inspire](${C}) b`);
});

test("a token inserted right after another gets a real space between them", () => {
  const text = `a ${T("inspire")}`;
  assert.deepEqual(padFor(text, text.length, text.length), { before: " ", after: " " });
});

test("where two tokens touch, the one starting there wins", () => {
  const text = `${T("inspire")}${T("inspire")}`;
  const [t1, t2] = scan(text);
  assert.equal(t1.end, t2.start);
  assert.equal(tokenAt(text, t2.start).start, t2.start);
  assert.equal(tokenAt(text, t1.start).start, t1.start);
  assert.equal(tokenAt(text, t2.end).start, t2.start);
});

test("cut and paste back within the box keeps the copy (via saved form)", () => {
  const d = toDisplay(`a [$inspire](${C}) b`, skills);
  const [t] = scan(d.text);
  const clip = toSaved(d.text.slice(t.start, t.end), [{ ...d.records[0], start: 0 }], skills).text;
  assert.equal(clip, `[$inspire](${C})`);
  const cut = edit(d.text, d.records, t.start, t.end, "");
  const p = toDisplay(clip, skills, { bare: false });
  const at = cut.text.length;
  const pending = p.records.map((r) => ({ ...r, start: r.start + at }));
  const r = edit(cut.text, cut.records, at, at, p.text, { pending });
  assert.equal(toSaved(r.text, r.records, skills).text, "a  b" + `[$inspire](${C})`);
});

test("changedRange: what an undo put back, and nothing more", () => {
  const pill = T("inspire");
  // Undo removed 测试 before "Use ": nothing was put back, so an empty range at 0.
  assert.deepEqual(changedRange(`测试Use ${pill}`, `Use ${pill}`), { from: 0, to: 0 });
  // Undo put back a deleted word.
  assert.deepEqual(changedRange(`a  b`, `a word b`), { from: 2, to: 6 });
  assert.equal(changedRange("same", "same"), null);
});

test("paths with spaces and one level of parentheses round-trip", () => {
  const spaced = "/Volumes/Work Disk/Projects (old)/.agents/skills/inspire/SKILL.md";
  const many = [...skills, { name: "inspire", path: spaced }];
  const saved = `Use [$inspire](${spaced}) now.`;
  const d = toDisplay(saved, many);
  assert.equal(d.records.length, 1);
  assert.equal(d.records[0].path, spaced);
  assert.equal(toSaved(d.text, d.records, many).text, saved);
});

test("a pasted pill with no chosen copy comes back amber (bareAt)", () => {
  const d = toDisplay("x $inspire y", skills, { bare: false, bareAt: new Set([2]) });
  assert.deepEqual(d.records.map((r) => r.state), ["choose"]);
  const typed = toDisplay("x $inspire y", skills, { bare: false });
  assert.equal(typed.records.length, 0); // typed text stays text
});

test("tokenParts splits a token into lead, reserved spaces and the rest", () => {
  const [lead, sym, rest] = tokenParts(T("wait-what"));
  assert.equal(lead + sym + rest, T("wait-what"));
  assert.equal(sym.length, 2);
  assert.ok(rest.endsWith("\u00A0"));
});

test("a pill whose path was only inferred follows the new folder's skill by name", () => {
  const other = [{ name: "wait-what", path: "/v/.agents/skills/wait-what/SKILL.md" }];
  const d = toDisplay("Use $wait-what now.", skills); // inferred from the old folder
  assert.equal(d.records[0].pinned, false);
  const r = recheck(d.records[0], other);
  assert.equal(r.state, "ok");
  assert.equal(r.path, other[0].path);
  assert.equal(recheck(d.records[0], []).state, "missing");
});

test("a chosen copy of a shared name stays that copy, missing where it isn't listed", () => {
  const d = toDisplay(`[$inspire](${C})`, skills);
  assert.equal(d.records[0].pinned, true);
  const other = [{ name: "inspire", path: "/v/inspire/SKILL.md" }];
  assert.deepEqual([recheck(d.records[0], other).state, recheck(d.records[0], other).path], ["missing", C]);
  assert.equal(recheck(d.records[0], skills).state, "ok");
  // A link to a unique skill isn't pinned: it behaves like its $name.
  const u = toDisplay(`[$wait-what](${W})`, skills);
  assert.equal(u.records[0].pinned, false);
});

test("a word step that reaches a pill covers the whole pill", () => {
  const d = toDisplay("Use $wait-what now", skills).text;
  const [tk] = scan(d);
  // From the pill's end, or across spaces to it: the whole pill.
  assert.equal(wordEdge(d, tk.end, true), tk.start);
  assert.equal(wordEdge(d, tk.end + 1, true), tk.start); // after "now"'s leading space
  assert.equal(wordEdge(d, tk.start, false), tk.end);
  assert.equal(wordEdge(d, tk.start - 1, false), tk.end); // across the space before it
  // A word that doesn't reach a pill is left to the browser.
  assert.equal(wordEdge(d, d.length, true), null);
  assert.equal(wordEdge(d, 0, false), null);
  // One character: only from inside or at the pill's edge.
  assert.equal(pillEdge(d, tk.end, true), tk.start);
  assert.equal(pillEdge(d, tk.end, false), null);
  assert.equal(pillEdge(d, tk.start, false), tk.end);
});

test("the list preview shows skill links as $name, paths with spaces too", () => {
  const spaced = "/Volumes/Work Disk/Projects (old)/.agents/skills/inspire/SKILL.md";
  assert.equal(linkNames(`Run [$inspire](${spaced}) and $wait-what now`), "Run $inspire and $wait-what now");
  assert.equal(linkNames("costs $5 [x](y)"), "costs $5 [x](y)");
});

test("slashQuery detects /mcp at start or after whitespace, never mid-word", () => {
  assert.deepEqual(slashQuery("/", 1), { from: 0, query: "" });
  assert.deepEqual(slashQuery("/mcp", 4), { from: 0, query: "mcp" });
  assert.deepEqual(slashQuery("Check /mc", 9), { from: 6, query: "mc" });
  assert.deepEqual(slashQuery("line1\n/m", 8), { from: 6, query: "m" });
  // Mid-word slashes (URLs, paths) must not trigger the picker.
  assert.equal(slashQuery("https://example/mcp", 19), null);
  assert.equal(slashQuery("foo/mcp", 7), null);
  // Deleting /mcp before a skill pill preserves the pill's record and offset.
  const d = toDisplay("Check /mcp with $inspire now", skills);
  const slash = slashQuery(d.text, 10);
  assert.deepEqual(slash, { from: 6, query: "mcp" });
  const afterDelete = d.text.slice(0, slash.from) + d.text.slice(10);
  const tracked = track(d.text, afterDelete, d.records, skills, { caret: slash.from });
  assert.equal(tracked.records.length, 1);
  assert.equal(tracked.records[0].name, "inspire");
  assert.equal(tracked.records[0].start, scan(afterDelete)[0].start);
});
