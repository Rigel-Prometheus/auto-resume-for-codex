use crate::codex::ThreadSummary;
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

#[derive(Debug, Clone, Serialize)]
pub enum TitleProbe {
    Available(String),
    Unavailable(String),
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

fn candidate(
    thread: &ThreadSummary,
    title_norm: &str,
    schedules: &HashMap<String, Option<DateTime<Utc>>>,
) -> Option<ThreadMatch> {
    let name = thread.name.as_deref()?.trim();
    if name.is_empty() {
        return None;
    }
    let name_norm = normalize(name);
    if name_norm.len() < 2 {
        return None;
    }
    let (score, tier_exact) = if title_norm == name_norm {
        (1.0, true)
    } else if contains_on_boundary(title_norm, &name_norm) {
        // Longer names beat short substrings; a 1-char name never matches.
        (0.5 + 0.5 * (name_norm.len() as f32 / title_norm.len().max(name_norm.len()) as f32), false)
    } else {
        return None;
    };
    let _ = tier_exact;
    Some(ThreadMatch {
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
    })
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
    let mut candidates: Vec<ThreadMatch> = threads
        .iter()
        .filter_map(|t| candidate(t, &title_norm, schedules))
        .collect();
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            // false (no schedule) sorts before true (already scheduled)
            .then_with(|| a.scheduled.cmp(&b.scheduled))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });

    if candidates.is_empty() {
        return MatchResult {
            title: title.to_string(),
            normalized_title: title_norm,
            tier: "none".into(),
            confidence: 0.0,
            ambiguous: false,
            resolved: None,
            suggested: None,
            candidates,
        };
    }

    let best = candidates[0].clone();
    // Ambiguous when a second distinct chat is nearly as good.
    let ambiguous = candidates
        .iter()
        .skip(1)
        .any(|c| c.id != best.id && (best.score - c.score).abs() < 0.05);
    let tier = if best.score >= 0.999 {
        "exact"
    } else {
        "contains"
    };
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
/// This is the app's own top window, not the system-wide focused window, so it
/// also works when the command is run from a terminal that currently has focus.
/// - macOS: System Events (Automation permission). A Tauri AX version comes later.
/// - Windows: top-level windows in Z-order (no permission needed). **Untested**
///   until a Windows tester runs it; see TESTING-WINDOWS.md.
pub fn focused_codex_title() -> TitleProbe {
    #[cfg(target_os = "macos")]
    let probe = macos_front_title();
    #[cfg(windows)]
    let probe = win::front_title();
    #[cfg(not(any(target_os = "macos", windows)))]
    let probe = TitleProbe::Unavailable("title probe is implemented for macOS and Windows only".into());
    probe
}

#[cfg(target_os = "macos")]
fn macos_front_title() -> TitleProbe {
    let script = r#"tell application "System Events" to tell process "ChatGPT" to get name of front window"#;
    match std::process::Command::new("osascript").args(["-e", script]).output() {
        Ok(out) if out.status.success() => {
            let title = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if title.is_empty() {
                TitleProbe::Unavailable("empty window title".into())
            } else {
                TitleProbe::Available(title)
            }
        }
        Ok(out) => TitleProbe::Unavailable(format!(
            "osascript failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => TitleProbe::Unavailable(format!("osascript unavailable: {e}")),
    }
}

#[cfg(windows)]
mod win {
    //! Windows title reader (untested). Walks top-level windows in Z-order
    //! (topmost first) and returns the first visible, unowned, titled window
    //! whose process image name is one of the app's names.
    use super::TitleProbe;
    use std::collections::HashMap;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut Vec<HWND>` passed by `front_title`, alive
        // for the duration of the synchronous `EnumWindows` call.
        let list = &mut *(lparam as *mut Vec<HWND>);
        list.push(hwnd);
        1
    }

    fn image_name(pid: u32) -> Option<String> {
        // SAFETY: the handle is checked for null and closed; the buffer size is
        // passed in and updated by the API.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size);
            CloseHandle(h);
            if ok == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&buf[..size as usize]);
            path.rsplit(['\\', '/']).next().map(str::to_owned)
        }
    }

    fn title_of(hwnd: HWND) -> Option<String> {
        // SAFETY: the buffer is sized from GetWindowTextLengthW plus a terminator.
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return None;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return None;
            }
            let t = String::from_utf16_lossy(&buf[..n as usize]).trim().to_string();
            (!t.is_empty()).then_some(t)
        }
    }

    pub fn front_title() -> TitleProbe {
        let names = crate::codex::windows_app_process_names();
        let mut windows: Vec<HWND> = Vec::new();
        // SAFETY: `collect` only pushes into the Vec passed through `lparam`.
        let ok = unsafe { EnumWindows(Some(collect), &mut windows as *mut Vec<HWND> as LPARAM) };
        if ok == 0 {
            return TitleProbe::Unavailable("EnumWindows failed".into());
        }
        let mut exe_cache: HashMap<u32, Option<String>> = HashMap::new();
        for hwnd in windows {
            // SAFETY: plain queries on a window handle from EnumWindows.
            let (visible, owned, pid) = unsafe {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                (IsWindowVisible(hwnd) != 0, !GetWindow(hwnd, GW_OWNER).is_null(), pid)
            };
            if !visible || owned || pid == 0 {
                continue;
            }
            let exe = exe_cache.entry(pid).or_insert_with(|| image_name(pid)).clone();
            let is_app = exe
                .as_deref()
                .map(|e| names.iter().any(|n| n.eq_ignore_ascii_case(e)))
                .unwrap_or(false);
            if !is_app {
                continue;
            }
            if let Some(t) = title_of(hwnd) {
                return TitleProbe::Available(t);
            }
        }
        TitleProbe::Unavailable(format!(
            "no visible window of {} found. Is the Codex app open (not only in the tray)? \
             If its process has another name (Task Manager > Details), set AUTO_RESUME_APP_PROCESS",
            names.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, name: &str, updated: i64) -> ThreadSummary {
        ThreadSummary {
            id: id.into(),
            name: Some(name.into()),
            source: Some("appServer".into()),
            thread_source: Some("vscode".into()),
            updated_at: Some(updated),
            recency_at: Some(updated),
            cwd: None,
            preview: None,
        }
    }

    #[test]
    fn exact_and_suffix_titles() {
        let threads = vec![t("a", "Test session (2)", 10), t("b", "Other", 20)];
        let r = match_title("Test session (2) — Codex", &threads);
        assert_eq!(r.tier, "contains");
        assert_eq!(r.resolved.unwrap().id, "a");

        let r = match_title("Test session (2)", &threads);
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
    fn normalizes_badges_and_separators() {
        assert_eq!(normalize("  Foo — Bar  "), "foo bar");
        assert_eq!(normalize("Foo\u{200b}Bar"), "foobar");
    }
}
