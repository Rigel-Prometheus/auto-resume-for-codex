//! Open-chat detection with two routes:
//!
//! - **title route**: the focused window's title, where it names the chat (macOS);
//! - **header route**: the chat title the app shows at the top of its window, read
//!   read-only through the OS accessibility API. Primary on Windows, fallback on macOS.
//!
//! Both routes only ever compare text with chat names from `thread/list`, so they
//! can change which of the user's chats is preselected but can never invent a
//! target. Where to look and how to extract the name come from a small,
//! user-editable profile (`detection.toml` in auto-resume's data folder).

use crate::codex::ThreadSummary;
use crate::detection::{match_title_with_schedules, normalize, MatchResult};
use crate::platform::{Platform, PromptBox, TitleProbe, UiProbe, UiQuery, UiText};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const PROFILE_FILE: &str = "detection.toml";
const SCHEMA: u32 = 1;
/// Band candidates shorter than this are off-screen (e.g. scrolled-away messages
/// that report the top edge as their position) and are ignored.
const MIN_VISIBLE_HEIGHT: f64 = 4.0;
/// Two results closer than this, for different chats, are ambiguous.
pub const TIE: f32 = 0.05;
/// Width-to-height ratio from which a button is taken to carry text, not an icon.
const TEXT_BUTTON_ASPECT: f64 = 1.5;
const KNOWN_ROLES: [&str; 5] = ["text", "textfield", "heading", "button", "link"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub schema: u32,
    pub title: TitleProfile,
    pub header: HeaderProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TitleProfile {
    /// Window/page titles that only name the app (e.g. the New-chat screen).
    /// They are never matched against chat names.
    pub ignore: Vec<String>,
    /// Regexes with a `name` group; the first that matches gives the text to
    /// match. Empty: the whole title.
    pub extract: Vec<String>,
    /// Below this, a title match hands over to the header route.
    pub min_confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct HeaderProfile {
    /// Use texts inside a toolbar when there are any; otherwise the top band.
    pub prefer_toolbar: bool,
    /// Height of the top band, in points/DIPs from the window's top edge.
    pub band: f64,
    /// Element kinds that may carry the chat title.
    pub roles: Vec<String>,
    /// Skip lists (the sidebar's chat rows) entirely.
    pub skip_lists: bool,
    /// Regexes with a `name` group, as for titles. Empty: the whole text.
    pub extract: Vec<String>,
    /// Highest confidence for a match found only by position (not in a toolbar)
    /// and not backed by a title; below 1.0 the panel asks for a confirm.
    pub band_max_confidence: f32,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            schema: SCHEMA,
            title: TitleProfile::default(),
            header: HeaderProfile::default(),
        }
    }
}

impl Default for TitleProfile {
    fn default() -> Self {
        TitleProfile {
            ignore: vec!["ChatGPT".into()],
            extract: Vec::new(),
            min_confidence: 0.75,
        }
    }
}

impl Default for HeaderProfile {
    fn default() -> Self {
        HeaderProfile {
            prefer_toolbar: true,
            band: 80.0,
            // Codex shows the chat title as a button (it renames the chat) in newer versions.
            roles: vec!["text".into(), "textfield".into(), "heading".into(), "button".into()],
            skip_lists: true,
            extract: Vec::new(),
            band_max_confidence: 0.85,
        }
    }
}

/// A validated profile with its regexes compiled.
#[derive(Debug, Clone)]
pub struct Compiled {
    pub profile: Profile,
    pub source: String,
    title_re: Vec<Regex>,
    header_re: Vec<Regex>,
}

fn compile_all(patterns: &[String], what: &str) -> Result<Vec<Regex>> {
    patterns
        .iter()
        .map(|p| {
            // The regex crate runs in linear time (no backtracking); cap the size.
            let re = RegexBuilder::new(p)
                .size_limit(1 << 20)
                .build()
                .with_context(|| format!("{what}.extract: invalid regex {p:?}"))?;
            if !re.capture_names().any(|n| n == Some("name")) {
                bail!("{what}.extract: regex {p:?} has no `(?P<name>…)` group");
            }
            Ok(re)
        })
        .collect()
}

impl Compiled {
    pub fn new(profile: Profile, source: impl Into<String>) -> Result<Self> {
        if profile.schema != SCHEMA {
            bail!("unsupported profile schema {} (expected {SCHEMA})", profile.schema);
        }
        let h = &profile.header;
        if !(h.band > 0.0 && h.band <= 400.0) {
            bail!("header.band must be between 0 and 400");
        }
        if h.roles.is_empty() {
            bail!("header.roles must not be empty");
        }
        if let Some(r) = h.roles.iter().find(|r| !KNOWN_ROLES.contains(&r.as_str())) {
            bail!("header.roles: unknown role {r:?} (known: {})", KNOWN_ROLES.join(", "));
        }
        for (v, name) in [
            (h.band_max_confidence, "header.band_max_confidence"),
            (profile.title.min_confidence, "title.min_confidence"),
        ] {
            if !(0.0..=1.0).contains(&v) {
                bail!("{name} must be between 0 and 1");
            }
        }
        let title_re = compile_all(&profile.title.extract, "title")?;
        let header_re = compile_all(&profile.header.extract, "header")?;
        Ok(Compiled {
            profile,
            source: source.into(),
            title_re,
            header_re,
        })
    }

    pub fn builtin() -> Self {
        Compiled::new(Profile::default(), "built-in").expect("the built-in profile is valid")
    }

    pub fn parse(text: &str, source: impl Into<String>) -> Result<Self> {
        let profile: Profile = toml::from_str(text).context("parse detection profile")?;
        Compiled::new(profile, source)
    }

    /// Whether a window title names only the app, so the chat must be read from the window.
    pub fn is_app_only(&self, title: &str) -> bool {
        is_app_only_title(self, Some(title))
    }

    pub fn query(&self) -> UiQuery {
        UiQuery {
            band: self.profile.header.band,
            skip_lists: self.profile.header.skip_lists,
            max_elements: 5000,
            max_depth: 80,
            message_box: false,
        }
    }
}

/// The default profile as TOML, for users to copy and edit.
pub fn default_profile_toml() -> String {
    let body = toml::to_string_pretty(&Profile::default()).unwrap_or_default();
    format!(
        "# auto-resume chat-detection profile. Save it as {PROFILE_FILE} in the\n\
         # auto-resume data folder (see `auto-resume doctor`). Regexes need a `name` group,\n\
         # e.g. '^.+ / (?P<name>.+)$'. Matches are still checked against your chat list.\n\n{body}"
    )
}

pub fn profile_path() -> Result<PathBuf> {
    Ok(crate::paths::data_dir()?.join(PROFILE_FILE))
}

/// Load the user's profile, or the built-in one. An invalid user profile is
/// ignored as a whole; the error is returned for display.
pub fn load_profile(explicit: Option<&Path>) -> (Compiled, Option<String>) {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => match profile_path() {
            Ok(p) if p.is_file() => p,
            _ => return (Compiled::builtin(), None),
        },
    };
    let loaded = std::fs::read_to_string(&path)
        .with_context(|| format!("read {}", path.display()))
        .and_then(|t| Compiled::parse(&t, path.display().to_string()));
    match loaded {
        Ok(c) => (c, None),
        Err(e) => (
            Compiled::builtin(),
            Some(format!("detection profile {} ignored: {e:#}", path.display())),
        ),
    }
}

fn extract(res: &[Regex], text: &str) -> Option<String> {
    if res.is_empty() {
        return Some(text.trim().to_string()).filter(|s| !s.is_empty());
    }
    res.iter().find_map(|re| {
        let s = re.captures(text)?.name("name")?.as_str().trim().to_string();
        (!s.is_empty()).then_some(s)
    })
}

type Schedules = HashMap<String, Option<DateTime<Utc>>>;

/// Match a window or page title, unless it is an app-only title.
pub fn match_window_title(
    c: &Compiled,
    title: &str,
    threads: &[ThreadSummary],
    schedules: &Schedules,
) -> Option<MatchResult> {
    let n = normalize(title);
    if n.is_empty() || c.profile.title.ignore.iter().any(|i| normalize(i) == n) {
        return None;
    }
    let text = extract(&c.title_re, title)?;
    Some(match_title_with_schedules(&text, threads, schedules))
}

/// Where the header text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HeaderSource {
    Toolbar,
    Band,
    None,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeaderOutcome {
    pub source: HeaderSource,
    /// The header text that matched best (a chat name, or app text when nothing matched).
    pub text: Option<String>,
    pub result: Option<MatchResult>,
    pub corroborated: bool,
    /// A title names a different chat exactly: never resolve.
    pub conflict: bool,
    pub candidates: usize,
}

/// One header candidate, without its text, for `detect --explain`.
#[derive(Debug, Clone, Serialize)]
pub struct ExplainRow {
    pub order: usize,
    pub role: String,
    pub x: f64,
    pub y: f64,
    pub height: f64,
    pub width: f64,
    pub in_toolbar: bool,
    pub candidate: bool,
    pub matched_chat: bool,
}

fn header_candidates<'a>(c: &Compiled, texts: &'a [UiText]) -> (HeaderSource, Vec<&'a UiText>) {
    let h = &c.profile.header;
    let allowed: Vec<&UiText> = texts.iter().filter(|t| h.roles.iter().any(|r| *r == t.role)).collect();
    let toolbar: Vec<&UiText> = allowed.iter().copied().filter(|t| t.in_toolbar).collect();
    // A toolbar holding only buttons is the app's controls, not a header: buttons
    // alone never make the toolbar the source (they still count in the band).
    if h.prefer_toolbar && toolbar.iter().any(|t| t.role != "button") {
        return (HeaderSource::Toolbar, toolbar);
    }
    let mut band: Vec<&UiText> = allowed
        .into_iter()
        .filter(|t| t.y >= 0.0 && t.y < h.band && t.height >= MIN_VISIBLE_HEIGHT)
        .collect();
    band.sort_by_key(|t| t.order);
    if band.is_empty() {
        (HeaderSource::None, band)
    } else {
        (HeaderSource::Band, band)
    }
}

/// The chat header, from (in this order):
/// 1. the usual kinds of element at the top of the window (`header.roles`);
/// 2. any other kind there whose name is exactly a chat's: Codex has changed the title's
///    kind before (text, button, button with a menu);
/// 3. the page title, when it is exactly a chat's name.
pub fn resolve_header(
    c: &Compiled,
    window_title: Option<&str>,
    page_title: Option<&str>,
    texts: &[UiText],
    threads: &[ThreadSummary],
    schedules: &Schedules,
) -> HeaderOutcome {
    let (mut source, cands) = header_candidates(c, texts);
    let strings = header_strings(c, &cands);
    let mut results: Vec<(String, MatchResult)> = strings
        .into_iter()
        .map(|s| {
            let m = match_title_with_schedules(&s, threads, schedules);
            (s, m)
        })
        .filter(|(_, m)| m.suggested.is_some())
        .collect();
    if results.is_empty() {
        let h = &c.profile.header;
        results = texts
            .iter()
            .filter(|t| !h.roles.contains(&t.role) && t.height >= MIN_VISIBLE_HEIGHT)
            .filter(|t| t.in_toolbar || (t.y >= 0.0 && t.y < h.band))
            .filter_map(|t| extract(&c.header_re, &t.text))
            .map(|s| {
                let m = match_title_with_schedules(&s, threads, schedules);
                (s, m)
            })
            .filter(|(_, m)| m.tier == "exact")
            .collect();
        if !results.is_empty() {
            source = HeaderSource::Band; // found by position: confirmed by a title, or by the user
        }
    }
    if results.is_empty() {
        results = page_title
            .and_then(|t| Some((t.trim().to_string(), match_window_title(c, t, threads, schedules)?)))
            .filter(|(_, m)| m.tier == "exact")
            .into_iter()
            .collect();
    }
    results.sort_by(|a, b| b.1.confidence.partial_cmp(&a.1.confidence).unwrap_or(std::cmp::Ordering::Equal));

    let mut out = HeaderOutcome {
        source,
        text: cands.first().map(|t| t.text.clone()),
        result: None,
        corroborated: false,
        conflict: false,
        candidates: cands.len(),
    };
    let Some((text, mut best)) = results.first().cloned() else {
        return out;
    };
    out.text = Some(text);
    let best_id = best.suggested.as_ref().map(|s| s.id.clone());
    // Different header texts naming different chats about equally well.
    let rival = results.iter().skip(1).any(|(_, m)| {
        m.suggested.as_ref().map(|s| s.id.clone()) != best_id && (best.confidence - m.confidence).abs() < TIE
    });
    if rival {
        best.ambiguous = true;
        best.resolved = None;
    }
    if let Some(id) = best.resolved.as_ref().map(|r| r.id.clone()) {
        for title in [window_title, page_title].into_iter().flatten() {
            let Some(tm) = match_window_title(c, title, threads, schedules) else {
                continue;
            };
            match tm.resolved {
                Some(ref r) if r.id == id => out.corroborated = true,
                Some(_) if tm.tier == "exact" => out.conflict = true,
                _ => {}
            }
        }
        if out.conflict {
            best.resolved = None;
            best.tier = "conflict".into();
        } else if source == HeaderSource::Band && !out.corroborated {
            let cap = c.profile.header.band_max_confidence;
            if best.confidence > cap {
                best.confidence = cap;
            }
            // Not "exact": the panel asks for a one-tap confirm.
            best.tier = "header-position".into();
        }
    }
    out.result = Some(best);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Title,
    Header,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenKind {
    Chat,
    NewSession,
    Other,
    Unavailable,
    /// Codex's window is still being read (its accessibility tree is filling in).
    Loading,
}

#[derive(Debug, Clone, Serialize)]
pub struct Detection {
    pub route: Route,
    /// Which screen Codex Desktop appears to be showing.
    pub screen: ScreenKind,
    /// The text that was matched (window title or header text). App-only titles are not shown.
    pub text: Option<String>,
    pub result: Option<MatchResult>,
    pub title_error: Option<String>,
    pub header_error: Option<String>,
    /// What the window read came across (no text from it), for the log.
    #[serde(skip_serializing)]
    pub note: String,
    pub header: Option<HeaderOutcome>,
    pub explain: Vec<ExplainRow>,
    pub header_millis: Option<u64>,
    pub header_visited: Option<usize>,
    /// In-memory only: visible button/popup labels near the composer when on the
    /// New Session screen. Never serialized, stored, or logged.
    #[serde(skip_serializing)]
    pub composer_controls: Vec<String>,
    /// In-memory only, as `composer_controls`: names there that belong to no button.
    #[serde(skip_serializing)]
    pub composer_names: Vec<String>,
    /// In-memory only: header texts that matched none of the chats checked, when the
    /// New Session screen was inferred despite them. The caller checks them against
    /// the full chat list (`still_new_session`) before trusting the screen.
    #[serde(skip_serializing)]
    pub unmatched_header: Vec<String>,
    /// In-memory only: the message box's text, if the window's walk was asked for it.
    #[serde(skip_serializing)]
    pub prompt_box: Option<PromptBox>,
    /// What the New Session check saw, for `detect --explain`: a message box, titles
    /// that name only the app, and a title button naming no chat.
    #[serde(skip_serializing)]
    pub new_session_checks: Option<NewSessionChecks>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewSessionChecks {
    pub has_composer: bool,
    pub app_only_titles: bool,
    pub unknown_title: bool,
}

/// The header strings a set of candidate texts yields (each one, and all joined).
fn header_strings(c: &Compiled, cands: &[&UiText]) -> Vec<String> {
    let mut strings: Vec<String> = cands.iter().filter_map(|t| extract(&c.header_re, &t.text)).collect();
    if cands.len() > 1 {
        // A header split into parts (e.g. a project and a chat name).
        let joined = cands.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" ");
        if let Some(s) = extract(&c.header_re, &joined) {
            strings.push(s);
        }
    }
    strings
}

/// Whether an inferred New Session screen holds up against the full chat list: an
/// older or archived chat's header, missing from the recent chats `route` saw,
/// would otherwise be read as the New Session screen.
pub fn still_new_session(d: &Detection, all_threads: &[ThreadSummary], schedules: &Schedules) -> bool {
    d.unmatched_header
        .iter()
        .all(|s| match_title_with_schedules(s, all_threads, schedules).suggested.is_none())
}

fn is_app_only_title(c: &Compiled, title: Option<&str>) -> bool {
    let Some(t) = title else {
        return true;
    };
    let n = normalize(t);
    n.is_empty() || c.profile.title.ignore.iter().any(|i| normalize(i) == n)
}

/// A button wide enough to carry words (a chat title, a mode switch), as opposed to
/// the square icon buttons of the window's chrome (sidebar, back, forward). Shape,
/// not label, so it holds in every language.
fn is_text_button(t: &UiText) -> bool {
    t.role == "button" && t.height > 0.0 && t.width >= TEXT_BUTTON_ASPECT * t.height
}

fn is_resolved(m: &MatchResult, min: f32) -> bool {
    m.resolved.is_some() && !m.ambiguous && m.confidence >= min
}

/// Route detection: the window title first where it names the chat, then the
/// header. `title` and `ui` are called lazily, so the header walk runs only
/// when needed.
pub fn route(
    c: &Compiled,
    title_names_chat: bool,
    title: impl FnOnce() -> TitleProbe,
    ui: impl FnOnce(&UiQuery) -> UiProbe,
    threads: &[ThreadSummary],
    schedules: &Schedules,
) -> Detection {
    let mut d = Detection {
        route: Route::None,
        screen: ScreenKind::Unavailable,
        text: None,
        result: None,
        title_error: None,
        header_error: None,
        note: String::new(),
        header: None,
        explain: Vec::new(),
        header_millis: None,
        header_visited: None,
        composer_controls: Vec::new(),
        composer_names: Vec::new(),
        unmatched_header: Vec::new(),
        new_session_checks: None,
        prompt_box: None,
    };
    let mut title_result: Option<(String, MatchResult)> = None;
    if title_names_chat {
        match title() {
            TitleProbe::Available(t) => {
                if let Some(m) = match_window_title(c, &t, threads, schedules) {
                    if is_resolved(&m, c.profile.title.min_confidence) {
                        d.route = Route::Title;
                        d.screen = ScreenKind::Chat;
                        d.text = Some(t);
                        d.result = Some(m);
                        return d;
                    }
                    title_result = Some((t, m));
                }
            }
            TitleProbe::Unavailable(e) => d.title_error = Some(e),
        }
    }

    match ui(&c.query()) {
        UiProbe::Available {
            window_title,
            page_title,
            texts,
            has_composer,
            title_area,
            prompt_box,
            composer_controls,
            composer_names,
            visited,
            millis,
            note,
        } => {
            let kind = |t: Option<&str>| match t {
                None => "none",
                Some(_) if is_app_only_title(c, t) => "app name",
                Some(s) if match_window_title(c, s, threads, schedules).is_some_and(|m| m.resolved.is_some()) => {
                    "names a chat"
                }
                Some(_) => "other",
            };
            d.note = format!(
                "window title {}, page title {}, read {visited} in {millis} ms, {note}",
                kind(window_title.as_deref()),
                kind(page_title.as_deref())
            );
            d.prompt_box = prompt_box;
            d.header_millis = Some(millis);
            d.header_visited = Some(visited);
            let ho = resolve_header(
                c,
                window_title.as_deref(),
                page_title.as_deref(),
                &texts,
                threads,
                schedules,
            );
            let (_, used) = header_candidates(c, &texts);
            let matched: Vec<usize> = texts
                .iter()
                .filter(|t| match_title_with_schedules(&t.text, threads, schedules).suggested.is_some())
                .map(|t| t.order)
                .collect();
            d.explain = texts
                .iter()
                .map(|t| ExplainRow {
                    order: t.order,
                    role: t.role.clone(),
                    x: t.x,
                    y: t.y,
                    height: t.height,
                    width: t.width,
                    in_toolbar: t.in_toolbar,
                    candidate: used.iter().any(|u| u.order == t.order),
                    matched_chat: matched.contains(&t.order),
                })
                .collect();
            if let Some(m) = ho.result.as_ref().filter(|m| m.resolved.is_some() && !m.ambiguous) {
                d.route = Route::Header;
                d.screen = ScreenKind::Chat;
                d.text = ho.text.clone();
                d.result = Some(m.clone());
                d.header = Some(ho);
                return d;
            }
            let app_only_titles = !title_names_chat
                || (is_app_only_title(c, window_title.as_deref())
                    && is_app_only_title(c, page_title.as_deref()));
            // A title button that names no Codex chat: some other chat is open (e.g. a
            // ChatGPT chat in the same window), not the New Session screen, which has none.
            // Only where a title can be: not in the sidebar, nor an offer on the right
            // ("Increase limits").
            let in_title_area = |t: &UiText| title_area.map_or(true, |a| a.holds(t));
            let unknown_title = ho.source == HeaderSource::Band
                && header_candidates(c, &texts).1.iter().any(|t| is_text_button(t) && in_title_area(t));
            d.new_session_checks = Some(NewSessionChecks { has_composer, app_only_titles, unknown_title });
            if ho.source == HeaderSource::Toolbar {
                d.screen = ScreenKind::Chat;
            } else if ho.result.is_none() && has_composer && app_only_titles && !unknown_title {
                d.screen = ScreenKind::NewSession;
                d.composer_controls = composer_controls;
                d.composer_names = composer_names;
                if ho.source == HeaderSource::Band {
                    d.unmatched_header = header_strings(c, &header_candidates(c, &texts).1);
                }
            } else {
                d.screen = ScreenKind::Other;
            }
            if ho.source == HeaderSource::None && d.screen != ScreenKind::NewSession {
                d.header_error = Some("no chat header found in the Codex window".into());
            }
            d.header = Some(ho);
        }
        UiProbe::Unavailable(e) => {
            d.screen = ScreenKind::Unavailable;
            d.header_error = Some(e);
        }
        UiProbe::Loading => d.screen = ScreenKind::Loading,
    }

    // Nothing resolved: keep whichever route has picker candidates.
    if let Some((t, m)) = title_result.filter(|(_, m)| !m.candidates.is_empty()) {
        d.route = Route::Title;
        d.text = Some(t);
        d.result = Some(m);
    } else if let Some(ho) = d.header.as_ref().filter(|h| h.result.is_some()) {
        d.route = Route::Header;
        d.text = ho.text.clone();
        d.result = ho.result.clone();
    }
    d
}

impl Detection {
    /// Why no chat was found, or none for certain, for the log: counts and fixed wording,
    /// never a chat name or anything read from the window.
    pub fn failure(&self) -> String {
        let candidates = self.result.as_ref().map_or(0, |m| m.candidates.len());
        let ambiguous = self.result.as_ref().is_some_and(|m| m.ambiguous);
        let mut out = format!("screen {:?}, header {:?}", self.screen, self.header.as_ref().map(|h| h.source));
        if ambiguous {
            out += &format!(", {candidates} chats match equally");
        } else if candidates > 0 {
            out += &format!(", {candidates} weak matches");
        }
        for (what, e) in [("title", &self.title_error), ("window", &self.header_error)] {
            if let Some(e) = e {
                out += &format!("; {what}: {e}");
            }
        }
        if let Some(n) = &self.new_session_checks {
            out += &format!(
                "; message box {}, app-only titles {}, other title {}",
                n.has_composer, n.app_only_titles, n.unknown_title
            );
        }
        if !self.note.is_empty() {
            out += &format!("; {}", self.note);
        }
        let rows: Vec<String> = self
            .explain
            .iter()
            .filter(|r| r.height >= MIN_VISIBLE_HEIGHT)
            .take(24)
            .map(|r| {
                let place = if r.in_toolbar { " toolbar" } else { "" };
                format!("#{} {}{place} x{:.0} y{:.0} {:.0}x{:.0}", r.order, r.role, r.x, r.y, r.width, r.height)
            })
            .collect();
        if !rows.is_empty() {
            out += &format!("; top [{}]", rows.join(", "));
        }
        out
    }
}

/// Detect the open chat on this machine.
pub fn detect(
    platform: &dyn Platform,
    c: &Compiled,
    threads: &[ThreadSummary],
    schedules: &Schedules,
) -> Detection {
    route(
        c,
        platform.title_names_chat(),
        || platform.focused_window_title(),
        |q| platform.focused_window_ui(q),
        threads,
        schedules,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, name: &str, updated: i64) -> ThreadSummary {
        ThreadSummary {
            id: id.into(),
            name: Some(name.into()),
            preview: None,
            source: Some("appServer".into()),
            thread_source: Some("vscode".into()),
            updated_at: Some(updated),
            recency_at: Some(updated),
            cwd: None,
        }
    }

    fn txt(text: &str, y: f64, in_toolbar: bool, order: usize) -> UiText {
        UiText {
            text: text.into(),
            role: "text".into(),
            x: 320.0,
            y,
            height: 20.0,
            width: 200.0,
            in_toolbar,
            order,
        }
    }

    fn ui(window: Option<&str>, page: Option<&str>, texts: Vec<UiText>) -> UiProbe {
        UiProbe::Available {
            window_title: window.map(Into::into),
            page_title: page.map(Into::into),
            texts,
            has_composer: false,
            title_area: None,
            prompt_box: None,
            composer_controls: Vec::new(),
            composer_names: Vec::new(),
            visited: 100,
            millis: 5,
            note: String::new(),
        }
    }

    fn ui_with_composer(
        window: Option<&str>,
        page: Option<&str>,
        texts: Vec<UiText>,
        has_composer: bool,
        controls: Vec<&str>,
    ) -> UiProbe {
        UiProbe::Available {
            window_title: window.map(Into::into),
            page_title: page.map(Into::into),
            texts,
            has_composer,
            title_area: Some(crate::platform::TitleArea { left: 300.0, middle: 750.0, bottom: 44.0 }),
            prompt_box: None,
            composer_controls: controls.into_iter().map(Into::into).collect(),
            composer_names: Vec::new(),
            visited: 150,
            millis: 12,
            note: String::new(),
        }
    }

    fn threads() -> Vec<ThreadSummary> {
        vec![
            t("short", "Weekly notes", 10),
            t("long", "Weekly notes (2)", 20),
            t("gpt", "ChatGPT", 30),
            t("other", "Refactor", 40),
        ]
    }

    fn resolved_id(d: &Detection) -> Option<String> {
        d.result.as_ref()?.resolved.as_ref().map(|r| r.id.clone())
    }

    #[test]
    fn title_route_wins_when_it_resolves() {
        let c = Compiled::builtin();
        let d = route(
            &c,
            true,
            || TitleProbe::Available("Weekly notes (2)".into()),
            |_| panic!("header must not be read when the title resolves"),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.route, Route::Title);
        assert_eq!(resolved_id(&d).as_deref(), Some("long"));
    }

    #[test]
    fn app_only_title_falls_back_to_header() {
        // A chat really named "ChatGPT": the window title is ignored, the header finds it.
        let c = Compiled::builtin();
        let d = route(
            &c,
            true,
            || TitleProbe::Available("ChatGPT".into()),
            |_| ui(Some("ChatGPT"), Some("ChatGPT"), vec![txt("ChatGPT", 16.0, true, 5)]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.route, Route::Header);
        assert_eq!(resolved_id(&d).as_deref(), Some("gpt"));
        assert_eq!(d.result.unwrap().tier, "exact");
    }

    #[test]
    fn new_chat_screen_resolves_nothing() {
        // Titles "ChatGPT" and no header: never the chat named "ChatGPT".
        let c = Compiled::builtin();
        let d = route(
            &c,
            true,
            || TitleProbe::Available("ChatGPT".into()),
            |_| ui(Some("ChatGPT"), Some("ChatGPT"), vec![]),
            &threads(),
            &HashMap::new(),
        );
        assert!(resolved_id(&d).is_none());
        assert!(d.text.is_none(), "an app-only title is not shown as a chat name");
        assert_eq!(d.screen, ScreenKind::Other);
        assert!(d.header_error.is_some());
    }

    #[test]
    fn new_session_screen_detected_when_composer_present_without_header() {
        let c = Compiled::builtin();
        // macOS: app-only title "ChatGPT", no toolbar header, visible composer textarea.
        let d = route(
            &c,
            true,
            || TitleProbe::Available("ChatGPT".into()),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"), vec![], true, vec!["Change project: dummy"]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.screen, ScreenKind::NewSession);
        assert!(resolved_id(&d).is_none());
        assert!(d.header_error.is_none());
        assert_eq!(d.composer_controls, vec!["Change project: dummy"]);

        // Settings page on macOS: non-app-only title "Settings", no composer.
        let s = route(
            &c,
            true,
            || TitleProbe::Available("Settings".into()),
            |_| ui_with_composer(Some("Settings"), Some("Settings"), vec![], false, vec![]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(s.screen, ScreenKind::Other);

        // Windows: static "ChatGPT" title, no toolbar header, visible composer.
        let w = route(
            &c,
            false,
            || panic!("title must not be read on Windows"),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"), vec![], true, vec!["Change project: dummy"]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(w.screen, ScreenKind::NewSession);
    }

    #[test]
    fn new_session_screen_ignores_unmatched_top_band_chrome_text() {
        let c = Compiled::builtin();
        // Regression: non-chat UI labels in the top 80px band (outside toolbar)
        // produce HeaderSource::Band with result=None and must still detect NewSession.
        let chrome = vec![txt("Codex", 18.0, false, 10), txt("Projects", 42.0, false, 12)];
        let mac = route(
            &c,
            true,
            || TitleProbe::Available("ChatGPT".into()),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"), chrome.clone(), true, vec!["Change project: dummy"]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(mac.screen, ScreenKind::NewSession);
        assert_eq!(mac.composer_controls, vec!["Change project: dummy"]);
        assert!(mac.header_error.is_none());

        let win = route(
            &c,
            false,
            || panic!("title must not be read on Windows"),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"), chrome, true, vec!["Change project: dummy"]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(win.screen, ScreenKind::NewSession);

        // Conversely, if a top-band text matches two chats ambiguously (ho.result is Some),
        // it must NOT be misclassified as NewSession.
        let dup_threads = vec![t("a", "Same name", 10), t("b", "Same name", 20)];
        let ambig = route(
            &c,
            false,
            || panic!("title must not be read on Windows"),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"), vec![txt("Same name", 20.0, false, 5)], true, vec![]),
            &dup_threads,
            &HashMap::new(),
        );
        assert_ne!(ambig.screen, ScreenKind::NewSession);
    }

    fn button(text: &str, y: f64, in_toolbar: bool, order: usize) -> UiText {
        UiText { role: "button".into(), height: 28.0, width: 140.0, ..txt(text, y, in_toolbar, order) }
    }

    fn icon(text: &str, order: usize) -> UiText {
        UiText { width: 28.0, ..button(text, 12.0, false, order) }
    }

    #[test]
    fn a_chat_title_shown_as_a_button_is_found() {
        let c = Compiled::builtin();
        // Newer Codex on Windows: the title is a (rename) button in the top band.
        for in_toolbar in [false, true] {
            let d = route(
                &c,
                false,
                || panic!("title must not be read on Windows"),
                |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"),
                    vec![button("Weekly notes", 20.0, in_toolbar, 3)], true, vec![]),
                &threads(),
                &HashMap::new(),
            );
            assert_eq!(resolved_id(&d), Some("short".into()), "in_toolbar={in_toolbar}");
            assert_eq!(d.screen, ScreenKind::Chat);
        }
        // A title button naming no Codex chat (a ChatGPT chat): not the New Session screen.
        let d = route(
            &c,
            false,
            || panic!("title must not be read on Windows"),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"),
                vec![button("Dinner ideas", 20.0, false, 3)], true, vec![]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.screen, ScreenKind::Other);
        assert!(resolved_id(&d).is_none());
        // Codex's New Session screen: only the square icon buttons of the window's
        // chrome in the top band (sidebar, back, forward).
        let d = route(
            &c,
            false,
            || panic!("title must not be read on Windows"),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"),
                vec![icon("Toggle sidebar", 1), icon("Back", 2), icon("Forward", 3)], true, vec![]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.screen, ScreenKind::NewSession);
        // ChatGPT's own new chat: the Chat / Work switch is made of text buttons.
        let d = route(
            &c,
            false,
            || panic!("title must not be read on Windows"),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"),
                vec![icon("Toggle sidebar", 1), button("Chat", 12.0, false, 2), button("Work", 12.0, false, 3)], true, vec![]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.screen, ScreenKind::Other);
        // Toolbar buttons alone are app controls: the New Session screen stands.
        let d = route(
            &c,
            false,
            || panic!("title must not be read on Windows"),
            |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"),
                vec![button("Toggle sidebar", 200.0, true, 1)], true, vec![]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.screen, ScreenKind::NewSession);
    }

    #[test]
    fn first_message_in_the_windows_header_identifies_an_existing_chat() {
        let thread = ThreadSummary::from_list_entry(&serde_json::json!({
            "id": "chat", "name": null, "preview": "First\nmessage"
        })).unwrap();
        let chats = [thread];
        let profile = Compiled::builtin();
        let schedules = Schedules::new();
        let detect = |in_toolbar, threads: &[ThreadSummary]| {
            route(&profile, false, || panic!("no title on Windows"),
                |_| ui_with_composer(None, None, vec![txt("First message", 20.0, in_toolbar, 1)], true, vec![]),
                threads, &schedules)
        };
        for in_toolbar in [true, false] {
            let d = detect(in_toolbar, &chats);
            assert_eq!(d.screen, ScreenKind::Chat);
            assert_eq!(resolved_id(&d).as_deref(), Some("chat"));
        }
        let d = detect(false, &[]);
        assert_eq!(d.screen, ScreenKind::NewSession);
        assert!(!still_new_session(&d, &chats, &schedules));
    }

    #[test]
    fn an_older_chat_is_not_taken_for_the_new_session_screen() {
        let c = Compiled::builtin();
        let probe = |texts: Vec<UiText>| {
            move |_: &UiQuery| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"), texts.clone(), true, vec![])
        };
        let old = vec![txt("Thermodynamics review", 20.0, false, 5)];
        let d = route(&c, false, || panic!("no title on Windows"), probe(old), &threads(), &HashMap::new());
        // The recent chats don't include it, so the screen is only inferred ...
        assert_eq!(d.screen, ScreenKind::NewSession);
        assert!(!d.unmatched_header.is_empty());
        // ... and the full chat list overturns it.
        let mut all = threads();
        all.push(t("old", "Thermodynamics review", 1));
        assert!(!still_new_session(&d, &all, &HashMap::new()));
        // App chrome matches no chat, so the real New Session screen stands.
        let chrome = vec![txt("Codex", 18.0, false, 10), txt("Projects", 42.0, false, 12)];
        let d = route(&c, false, || panic!("no title on Windows"), probe(chrome), &threads(), &HashMap::new());
        assert!(still_new_session(&d, &all, &HashMap::new()));
        // With no header text at all there is nothing to check.
        let d = route(&c, false, || panic!("no title on Windows"), probe(vec![]), &threads(), &HashMap::new());
        assert_eq!(d.screen, ScreenKind::NewSession);
        assert!(d.unmatched_header.is_empty());
    }

    #[test]
    fn windows_skips_the_static_title() {
        let c = Compiled::builtin();
        let d = route(
            &c,
            false,
            || panic!("title must not be read where it doesn't name the chat"),
            |_| ui(Some("ChatGPT"), Some("ChatGPT"), vec![txt("Refactor", 12.0, true, 3)]),
            &threads(),
            &HashMap::new(),
        );
        assert_eq!(d.route, Route::Header);
        assert_eq!(resolved_id(&d).as_deref(), Some("other"));
    }

    #[test]
    fn longest_name_wins_in_the_header() {
        let c = Compiled::builtin();
        let o = resolve_header(&c, None, None, &[txt("Weekly notes (2)", 16.0, true, 1)], &threads(), &HashMap::new());
        assert_eq!(o.result.unwrap().resolved.unwrap().id, "long");
    }

    #[test]
    fn band_fallback_without_toolbar_needs_confirm_unless_corroborated() {
        let c = Compiled::builtin();
        let texts = vec![txt("Refactor", 20.0, false, 4), txt("Weekly notes", 600.0, false, 9)];
        let o = resolve_header(&c, None, None, &texts, &threads(), &HashMap::new());
        assert_eq!(o.source, HeaderSource::Band);
        let m = o.result.unwrap();
        assert_eq!(m.resolved.unwrap().id, "other");
        assert_eq!(m.tier, "header-position");
        assert!(m.confidence <= 0.85);

        let o = resolve_header(&c, Some("Refactor"), None, &texts, &threads(), &HashMap::new());
        assert!(o.corroborated);
        assert_eq!(o.result.unwrap().tier, "exact");
    }

    #[test]
    fn a_wide_button_away_from_the_title_is_not_another_chat() {
        let c = Compiled::builtin();
        let screen = |buttons: Vec<UiText>| {
            route(
                &c,
                true,
                || TitleProbe::Available("ChatGPT".into()),
                |_| ui_with_composer(Some("ChatGPT"), Some("ChatGPT"), buttons, true, vec![]),
                &threads(),
                &HashMap::new(),
            )
            .screen
        };
        // As on a Mac on 2026-12-26: a sidebar button, icons and an offer on the right.
        let sidebar = UiText { x: 12.0, width: 88.0, ..button("Codex", 53.0, false, 23) };
        let offer = UiText { x: 1050.0, width: 138.0, ..button("Increase limits", 6.0, false, 85) };
        assert_eq!(screen(vec![sidebar.clone(), icon("Hide sidebar", 69), offer.clone()]), ScreenKind::NewSession);
        // The switch is below the title's row, however far the sidebar reaches.
        let wide = UiText { x: 290.0, width: 112.0, ..button("Codex", 53.0, false, 23) };
        assert_eq!(screen(vec![wide, icon("Hide sidebar", 68)]), ScreenKind::NewSession);
        // Where a title goes, it is one.
        assert_eq!(screen(vec![sidebar, button("Trip ideas", 9.0, false, 75), offer]), ScreenKind::Other);
    }

    #[test]
    fn a_title_of_an_unknown_kind_is_found_by_its_exact_name() {
        let c = Compiled::builtin();
        let other = |text: &str| UiText { role: "other".into(), ..txt(text, 12.0, false, 4) };
        let header = |page, texts: &[UiText]| resolve_header(&c, Some("ChatGPT"), page, texts, &threads(), &HashMap::new());
        // Confirmed by the page title, or else by the user.
        let m = header(Some("Weekly notes"), &[other("Weekly notes")]).result.unwrap();
        assert_eq!((m.resolved.unwrap().id.as_str(), m.tier.as_str()), ("short", "exact"));
        let m = header(None, &[other("Weekly notes")]).result.unwrap();
        assert_eq!((m.resolved.unwrap().id.as_str(), m.tier.as_str()), ("short", "header-position"));
        // Not part of a longer name, nor when it is scrolled away or below the top band.
        assert!(header(None, &[other("Weekly notes, 3 messages")]).result.is_none());
        assert!(header(None, &[UiText { height: 1.0, ..other("Weekly notes") }]).result.is_none());
        assert!(header(None, &[UiText { y: 300.0, ..other("Weekly notes") }]).result.is_none());
        // The usual kinds come first.
        let m = header(None, &[other("Weekly notes"), txt("Refactor", 12.0, false, 5)]).result.unwrap();
        assert_eq!(m.resolved.unwrap().id, "other");
        // The page names another chat: no choice is made.
        let o = header(Some("Refactor"), &[other("Weekly notes")]);
        assert!(o.conflict && o.result.unwrap().resolved.is_none());
    }

    #[test]
    fn the_page_title_names_the_chat_when_nothing_at_the_top_does() {
        let c = Compiled::builtin();
        let detect = |page: Option<&str>, texts| {
            route(
                &c,
                true,
                || TitleProbe::Available("ChatGPT".into()),
                |_| ui_with_composer(Some("ChatGPT"), page, texts, true, vec![]),
                &threads(),
                &HashMap::new(),
            )
        };
        for texts in [vec![], vec![txt("Share", 12.0, false, 3)], vec![txt("Share", 12.0, true, 3)]] {
            let d = detect(Some("Weekly notes (2)"), texts);
            assert_eq!(resolved_id(&d), Some("long".into()));
            assert_eq!((d.screen, d.result.unwrap().tier.as_str()), (ScreenKind::Chat, "exact"));
        }
        // Only a whole name counts, and the app's own name is still the New Session screen.
        assert_eq!(resolved_id(&detect(Some("About Weekly notes"), vec![])), None);
        assert_eq!(detect(Some("ChatGPT"), vec![]).screen, ScreenKind::NewSession);
    }

    #[test]
    fn message_text_below_the_band_is_never_a_candidate() {
        let c = Compiled::builtin();
        let texts = vec![txt("Weekly notes", 600.0, false, 9)];
        let o = resolve_header(&c, None, None, &texts, &threads(), &HashMap::new());
        assert_eq!(o.source, HeaderSource::None);
        assert!(o.result.is_none());
    }

    #[test]
    fn scrolled_away_messages_at_the_top_edge_are_ignored() {
        // Observed on macOS: messages scrolled out of view report y=0 with no height.
        let c = Compiled::builtin();
        let mut msg = txt("Refactor", 0.0, false, 9);
        msg.height = 0.0;
        let o = resolve_header(&c, None, None, &[msg], &threads(), &HashMap::new());
        assert_eq!(o.source, HeaderSource::None);
        assert!(o.result.is_none());
    }

    #[test]
    fn title_naming_another_chat_is_a_conflict() {
        let c = Compiled::builtin();
        let o = resolve_header(
            &c,
            Some("Refactor"),
            None,
            &[txt("Weekly notes (2)", 16.0, true, 1)],
            &threads(),
            &HashMap::new(),
        );
        assert!(o.conflict);
        assert!(o.result.unwrap().resolved.is_none());
    }

    #[test]
    fn duplicate_names_stay_on_the_picker() {
        let c = Compiled::builtin();
        let dup = vec![t("a", "Same", 1), t("b", "Same", 2)];
        let o = resolve_header(&c, None, None, &[txt("Same", 16.0, true, 1)], &dup, &HashMap::new());
        let m = o.result.unwrap();
        assert!(m.ambiguous && m.resolved.is_none());
    }

    #[test]
    fn two_header_texts_naming_different_chats_are_ambiguous() {
        let c = Compiled::builtin();
        let texts = vec![txt("Refactor", 16.0, true, 1), txt("Weekly notes", 16.0, true, 2)];
        let o = resolve_header(&c, None, None, &texts, &threads(), &HashMap::new());
        assert!(o.result.unwrap().resolved.is_none());
    }

    #[test]
    fn split_header_uses_profile_regex() {
        let p = Profile {
            header: HeaderProfile {
                extract: vec![r"^.+ / (?P<name>.+)$".into()],
                ..HeaderProfile::default()
            },
            ..Profile::default()
        };
        let c = Compiled::new(p, "test").unwrap();
        let o = resolve_header(&c, None, None, &[txt("my-project / Refactor", 16.0, true, 1)], &threads(), &HashMap::new());
        let m = o.result.unwrap();
        assert_eq!(m.resolved.unwrap().id, "other");
        assert_eq!(m.tier, "exact");
    }

    #[test]
    fn stored_ellipsis_names_match_exactly() {
        let c = Compiled::builtin();
        // Codex stores a long name shortened to 59 characters plus "…".
        let name = format!("{}…", "abcdefghij".repeat(6).chars().take(59).collect::<String>());
        let name = name.as_str();
        let list = vec![t("x", name, 1)];
        let o = resolve_header(&c, Some(name), Some(name), &[txt(name, 16.0, true, 1)], &list, &HashMap::new());
        let m = o.result.unwrap();
        assert_eq!(m.tier, "exact");
        assert_eq!(m.resolved.unwrap().id, "x");
    }

    #[test]
    fn invalid_profiles_are_rejected() {
        assert!(Compiled::parse("schema = 2", "t").is_err());
        assert!(Compiled::parse("[header]\nextract = ['(no group)']", "t").is_err());
        assert!(Compiled::parse("[header]\nextract = ['(?P<name>']", "t").is_err());
        assert!(Compiled::parse("[header]\nroles = ['banner']", "t").is_err());
        assert!(Compiled::parse("[header]\nband = 0.0", "t").is_err());
        assert!(Compiled::parse("unknown_key = 1", "t").is_err());
        assert!(Compiled::parse("", "t").is_ok());
    }

    #[test]
    fn default_profile_round_trips() {
        let text = default_profile_toml();
        let c = Compiled::parse(&text, "t").unwrap();
        assert_eq!(c.profile, Profile::default());
    }
}
