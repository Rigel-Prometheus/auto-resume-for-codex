# Translations

Every piece of text the desktop app shows lives here, one JSON file per language, named by its
language tag (`en-US.json`, `zh-CN.json`, …). The app code only uses the keys.

**To improve a translation:** edit the value next to a key. Keep `{placeholders}` such as `{n}` or
`{time}` exactly as they are; the app fills them in. Dates and times are formatted for the language
automatically.

**To add a language:**
1. Copy `en-US.json` to `<tag>.json` (for example `ja-JP.json`) and translate the values. Set
   `_language` to the language's own name (for example `日本語`); it is shown in the tray popover's Language list.
2. Add the tag to `SUPPORTED` in `../i18n.js` (and how system languages map to it in `pick`).
3. In `../../src/main.rs`, add the tag and its name to `LOCALES` (the tray popover's Language list) and the
   file to `LOCALE_FILES` (the app embeds the files at build time).

Missing keys fall back to English, so a partial translation still works. Keep strings short: the
panel shows labels and status words, not sentences; longer explanations belong in the `*.info` keys,
most of which only appear when someone hovers the ⓘ, and in the `*.about` keys
(one short line under a setting in the settings window).
