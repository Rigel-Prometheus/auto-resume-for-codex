use crate::codex::ThreadSummary;
use crate::platform;
pub use crate::platform::TitleProbe;
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize)]
pub struct ThreadMatch {
    pub id: String,
    pub name: String,
    pub source: Option<String>,
    pub updated_at: Option<i64>,
    pub score: f32,
    /// True when this chat already has a non-terminal schedule in our store.
    pub scheduled: bool,
    pub scheduled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchResult {
    pub title: String,
    pub normalized_title: String,
    pub tier: String,
    pub confidence: f32,
    pub ambiguous: bool,
    /// Resolved only when the title identifies exactly one chat.
    pub resolved: Option<ThreadMatch>,
    /// Best candidate, even when ambiguous; for the picker's default ordering.
    pub suggested: Option<ThreadMatch>,
    pub candidates: Vec<ThreadMatch>,
}

/// Normalize a title or chat name for tolerant matching.
/// This deliberately does not assume a fixed title format: it asks which known
/// chat name appears in the title.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for ch in s.chars() {
        let mapped = match ch {
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' => continue,
            '—' | '–' | '|' | '›' | '·' | ':' | '-' | '_' => ' ',
            c => c,
        };
        for c in mapped.to_lowercase() {
            if c.is_whitespace() {
                if !last_space {
                    out.push(' ');
                    last_space = true;
                }
            } else {
                out.push(c);
                last_space = false;
            }
        }
    }
    out.trim_matches(' ').to_string()
}

/// True when `needle` occurs in `hay` as whole words: each side is either the
/// start/end of the string or a space. Both inputs are `normalize`d, so separators
/// (`—`, `|`, `:` …) are already spaces and runs of whitespace are single spaces.
/// The chat name must therefore be set off from any extra title text, so a chat
/// named "code" does not match "Codex", and "Test" does not match "Testing".
fn contains_on_boundary(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    hay.match_indices(needle).any(|(start, m)| {
        let end = start + m.len();
        let before_ok = hay[..start].chars().next_back().map_or(true, |c| c == ' ');
        let after_ok = hay[end..].chars().next().map_or(true, |c| c == ' ');
        before_ok && after_ok
    })
}

/// Codex titles a chat that has no name with its first prompt cut to this many
/// characters, then "..." (as it shortens long stored names, then "…").
const CODEX_TITLE_CHARS: usize = 59;

/// The title is Codex's own shortening of this unnamed chat's prompt: exactly its
/// first `CODEX_TITLE_CHARS` characters, so as good as the whole name.
fn is_codex_short_title(thread: &ThreadSummary, truncated_prefix: Option<&str>) -> bool {
    let (None, Some(preview), Some(prefix)) = (&thread.name, &thread.preview, truncated_prefix) else {
        return false;
    };
    preview.chars().count() > CODEX_TITLE_CHARS
        && normalize(&preview.chars().take(CODEX_TITLE_CHARS).collect::<String>()) == prefix
}

/// The score of a name that completes a title cut short with an ellipsis.
const TRUNCATED_SCORE: f32 = 0.98;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchKind {
    Exact,
    Truncated,
    Contains,
}

fn candidate(
    thread: &ThreadSummary,
    title_norm: &str,
    title_chars: usize,
    truncated_prefix: Option<&str>,
    schedules: &HashMap<String, Option<DateTime<Utc>>>,
) -> Option<(ThreadMatch, MatchKind)> {
    let name = thread.display_title()?;
    let name_norm = normalize(name);
    let name_chars = name_norm.chars().count();
    if name_chars < 2 {
        return None;
    }
    let (score, kind) = if title_norm == name_norm || is_codex_short_title(thread, truncated_prefix) {
        (1.0, MatchKind::Exact)
    } else if truncated_prefix.is_some_and(|prefix| name_norm.starts_with(prefix) && name_norm.len() > prefix.len())
    {
        // Equal for every completion. Even a literal title ending with the ellipsis
        // stays within the ambiguity threshold, so neither chat wins silently.
        (TRUNCATED_SCORE, MatchKind::Truncated)
    } else if truncated_prefix.is_none() && contains_on_boundary(title_norm, &name_norm) {
        // Not for a title cut short with "…": its chat's name is longer than what
        // shows, so a name found inside the visible part is another chat.
        // Longer names beat short substrings (counted in characters, not UTF-8 bytes);
        // a 1-char name never matches.
        (0.5 + 0.5 * (name_chars as f32 / title_chars.max(name_chars) as f32), MatchKind::Contains)
    } else {
        return None;
    };
    Some((
        ThreadMatch {
            id: thread.id.clone(),
            name: name.to_string(),
            source: thread
                .thread_source
                .clone()
                .or_else(|| thread.source.clone()),
            // Prefer the server's recency field; fall back to updatedAt.
            updated_at: thread.recency_at.or(thread.updated_at),
            score,
            scheduled: schedules.contains_key(&thread.id),
            scheduled_at: schedules.get(&thread.id).copied().flatten(),
        },
        kind,
    ))
}

/// Match a focused window title against the known chats.
pub fn match_title(title: &str, threads: &[ThreadSummary]) -> MatchResult {
    match_title_with_schedules(title, threads, &HashMap::new())
}

/// Match and rank a picker. Order: match score first (a longer/exact name must not
/// be displaced by activity), then chats **without** an existing schedule, then
/// most recent activity. Duplicate names stay ambiguous; this only orders them.
pub fn match_title_with_schedules(
    title: &str,
    threads: &[ThreadSummary],
    schedules: &HashMap<String, Option<DateTime<Utc>>>,
) -> MatchResult {
    let title_norm = normalize(title);
    let title_chars = title_norm.chars().count();
    // Only an explicit ellipsis and a substantial visible prefix justify a partial match.
    let truncated_prefix = title_norm
        .strip_suffix('…')
        .or_else(|| title_norm.strip_suffix("..."))
        .map(str::trim_end)
        .filter(|s| s.chars().filter(|c| c.is_alphanumeric()).nth(7).is_some());
    let mut matched: Vec<(ThreadMatch, MatchKind)> = threads
        .iter()
        .filter_map(|t| candidate(t, &title_norm, title_chars, truncated_prefix, schedules))
        .collect();
    matched.sort_by(|(a, _), (b, _)| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            // false (no schedule) sorts before true (already scheduled)
            .then_with(|| a.scheduled.cmp(&b.scheduled))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });

    if matched.is_empty() {
        return MatchResult {
            title: title.to_string(),
            normalized_title: title_norm,
            tier: "none".into(),
            confidence: 0.0,
            ambiguous: false,
            resolved: None,
            suggested: None,
            candidates: Vec::new(),
        };
    }

    let (best, best_kind) = matched[0].clone();
    // Ambiguous when a second distinct chat is nearly as good. A name merely found
    // inside the title (e.g. the chat that "… (2)" was copied from) never ties with
    // an exact one, however long it is; a name completing a title cut short with "…"
    // still does, so neither chat wins silently.
    let ambiguous = matched.iter().skip(1).any(|(c, kind)| {
        c.id != best.id
            && (best.score - c.score).abs() < 0.05
            && !(best_kind == MatchKind::Exact && *kind == MatchKind::Contains)
    });
    let tier = match best_kind {
        MatchKind::Exact => "exact",
        MatchKind::Truncated => "truncated",
        MatchKind::Contains => "contains",
    };
    let candidates = matched.into_iter().map(|(c, _)| c).collect();
    MatchResult {
        title: title.to_string(),
        normalized_title: title_norm,
        tier: tier.into(),
        confidence: best.score,
        ambiguous,
        resolved: if ambiguous { None } else { Some(best.clone()) },
        suggested: Some(best),
        candidates,
    }
}

/// Read the title of the Codex app's frontmost window.
///
/// Read the active Codex window title through the platform layer.
pub fn focused_codex_title() -> TitleProbe {
    platform::current().focused_window_title()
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

    #[test]
    fn an_exact_name_never_ties_with_a_name_inside_it() {
        // "… (2)" holds the other chat's whole name: with a name this long, that partial
        // match once came within the ambiguity margin of the exact one.
        let threads = [
            t("two", "Check integral convergence at Vε→0 (2)", 1),
            t("one", "Check integral convergence at Vε→0", 2),
        ];
        let m = match_title("Check integral convergence at Vε→0 (2)", &threads);
        assert!(!m.ambiguous);
        assert_eq!(m.resolved.unwrap().id, "two");
        let m = match_title("Check integral convergence at Vε→0", &threads);
        assert_eq!(m.resolved.unwrap().id, "one");
        // Two chats with the very same name stay ambiguous.
        let same = [t("a", "Same name", 1), t("b", "Same name", 2)];
        assert!(match_title("Same name", &same).ambiguous);
        // A title cut short with "…": a chat literally named so and one completing it
        // stay ambiguous, so neither wins silently.
        let cut = [t("lit", "Compare the two integral bounds…", 1), t("full", "Compare the two integral bounds again", 2)];
        let m = match_title("Compare the two integral bounds…", &cut);
        assert!(m.ambiguous, "{:?}", m.candidates.iter().map(|c| c.score).collect::<Vec<_>>());
        // A shorter chat inside a title cut short is never the one shown: alone it
        // matches nothing, and it never ties with the chat that completes the title.
        let cut = [t("short", "Refactor the scheduler", 1)];
        assert!(match_title("Refactor the scheduler for windows…", &cut).resolved.is_none());
        let cut = [t("short", "Refactor the scheduler for", 1), t("full", "Refactor the scheduler for windows now", 2)];
        let m = match_title("Refactor the scheduler for windows…", &cut);
        assert!(!m.ambiguous);
        assert_eq!(m.resolved.unwrap().id, "full");
        // Even when a contains score happens to hit TRUNCATED_SCORE (0.98 = 0.5 + 0.5 * 48/50),
        // it is still classified as Contains and never ties with an Exact match.
        let base48 = "a".repeat(48);
        let with2 = format!("{base48} 2");
        let ratio = [t("exact", &with2, 1), t("sub", &base48, 2)];
        let m = match_title(&with2, &ratio);
        assert!(!m.ambiguous);
        assert_eq!(m.resolved.unwrap().id, "exact");
        // Character-based scoring works identically for CJK names (32 chars = 96 UTF-8 bytes).
        let cjk32 = "测".repeat(32);
        let cjk_copy = format!("{cjk32} (2)");
        let cjk = [t("exact", &cjk_copy, 1), t("sub", &cjk32, 2)];
        let m = match_title(&cjk_copy, &cjk);
        assert!(!m.ambiguous);
        assert_eq!(m.resolved.unwrap().id, "exact");
    }

    #[test]
    fn matches_preview_and_only_distinctive_truncated_prefixes() {
        let thread = |id, preview| ThreadSummary::from_list_entry(&serde_json::json!({
            "id": id, "name": null, "preview": preview
        })).unwrap();
        let a = thread("a", "检查工作区中的新对话\n第一项");
        let threads = std::slice::from_ref(&a);
        assert_eq!(match_title("检查工作区中的新对话 第一项", threads).tier, "exact");
        for title in ["检查工作区中的新对话…", "检查工作区中的新对话..."] {
            let m = match_title(title, threads);
            assert_eq!(m.resolved.unwrap().id, "a");
            assert_ne!(m.tier, "exact");
        }
        for title in ["检查工…", "检查工作区中的新对话", "工作区中的新对话…"] {
            assert!(match_title(title, threads).resolved.is_none());
        }
        let b = thread("b", "检查工作区中的新对话 第二项");
        let m = match_title("检查工作区中的新对话…", &[a, b]);
        assert!(m.ambiguous);
        assert!(m.resolved.is_none());
    }

    #[test]
    fn codex_short_titles_of_unnamed_chats_match_exactly() {
        let thread = |id, preview| ThreadSummary::from_list_entry(&serde_json::json!({
            "id": id, "name": null, "preview": preview
        })).unwrap();
        let prompt = "Please create a file named “c.txt” under your workspace with the speed of light in meters per second in it.";
        let shown = "Please create a file named “c.txt” under your workspace wit...";
        let a = thread("a", prompt);
        let m = match_title(shown, std::slice::from_ref(&a));
        assert_eq!(m.tier, "exact");
        assert_eq!(m.resolved.unwrap().id, "a");
        // A prompt of 59 characters or fewer isn't shortened, so it isn't this title.
        let b = thread("b", "Please create a file named “c.txt” under your workspace");
        assert_eq!(match_title(shown, &[a.clone(), b]).resolved.unwrap().id, "a");
        // Two prompts that Codex shortens to the same title stay ambiguous.
        let c = thread("c", "Please create a file named “c.txt” under your workspace with the speed of sound.");
        let m = match_title(shown, &[a, c]);
        assert!(m.ambiguous && m.resolved.is_none());
    }

    #[test]
    fn exact_and_suffix_titles() {
        let threads = vec![t("a", "Project notes (2)", 10), t("b", "Other", 20)];
        let r = match_title("Project notes (2) — Codex", &threads);
        assert_eq!(r.tier, "contains");
        assert_eq!(r.resolved.unwrap().id, "a");

        let r = match_title("Project notes (2)", &threads);
        assert_eq!(r.tier, "exact");
    }

    #[test]
    fn no_silent_guess() {
        let threads = vec![t("a", "Alpha", 10)];
        let r = match_title("Completely different", &threads);
        assert!(r.resolved.is_none());
        assert_eq!(r.tier, "none");
    }

    #[test]
    fn ambiguous_names() {
        let threads = vec![t("a", "Test", 10), t("b", "Test", 20)];
        let r = match_title("Test — Codex", &threads);
        assert!(r.ambiguous);
        assert!(r.resolved.is_none());
        assert_eq!(r.suggested.unwrap().id, "b");
    }

    #[test]
    fn duplicate_picker_prefers_unscheduled_then_recent() {
        let threads = vec![
            t("scheduled_old", "Dup", 100),
            t("unscheduled_new", "Dup", 50),
            t("unscheduled_older", "Dup", 10),
        ];
        let mut schedules = HashMap::new();
        schedules.insert("scheduled_old".to_string(), None);
        let r = match_title_with_schedules("Dup", &threads, &schedules);
        assert!(r.ambiguous);
        let order: Vec<_> = r.candidates.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, vec!["unscheduled_new", "unscheduled_older", "scheduled_old"]);
        assert!(!r.candidates[0].scheduled);
        assert!(r.candidates[2].scheduled);
    }

    #[test]
    fn name_must_be_set_off_by_spaces_or_separators() {
        let threads = vec![t("a", "code", 10), t("b", "Test", 20)];
        // "code" inside "Codex" and "Test" inside "Testing" are not matches.
        assert_eq!(match_title("Codex", &threads).tier, "none");
        assert_eq!(match_title("Testing stuff — Codex", &threads).tier, "none");
        // Set off by a separator or a space on both sides: matches.
        assert_eq!(match_title("Test — Codex", &threads).resolved.unwrap().id, "b");
        assert_eq!(match_title("(3) Test", &threads).resolved.unwrap().id, "b");
        assert_eq!(match_title("Project | code", &threads).resolved.unwrap().id, "a");
    }

    #[test]
    fn boundary_check_scans_every_occurrence() {
        assert!(contains_on_boundary("testing test", "test"));
        assert!(!contains_on_boundary("testing contest", "test"));
        assert!(contains_on_boundary("fix bug codex", "fix bug"));
        assert!(!contains_on_boundary("prefix bug", "fix bug"));
    }

    #[test]
    fn ignores_single_char_names_including_cjk() {
        let threads = vec![t("a", "x", 10), t("b", "测", 20), t("c", "测试", 30)];
        assert_eq!(match_title("x — Codex", &threads).tier, "none");
        assert_eq!(match_title("测 — Codex", &threads).tier, "none");
        assert_eq!(match_title("测试 — Codex", &threads).resolved.unwrap().id, "c");
    }

    #[test]
    fn normalizes_badges_and_separators() {
        assert_eq!(normalize("  Foo — Bar  "), "foo bar");
        assert_eq!(normalize("Foo\u{200b}Bar"), "foobar");
    }
}
