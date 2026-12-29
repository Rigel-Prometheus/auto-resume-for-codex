//! Windows UI Automation reader for the chat header.
//!
//! Read-only: it builds one cached snapshot of the Codex window's raw UIA tree
//! (names, control types, bounds, off-screen flag) and walks it locally; the
//! message box's text is read separately (`prompt_box`). It never acts through patterns,
//! sets focus or sends input. Expected behaviour comes from
//! public Chromium/Electron/Microsoft documentation:
//! - Chromium builds its accessibility tree lazily, and turns it off again after a
//!   while with no assistive-technology client, so the first snapshot after Codex
//!   starts (or after a long idle spell) can be sparse or half-built: while it is
//!   still growing, report `Loading` (the panel says so and asks again) rather
//!   than "no header";
//! - text inside buttons/links/headings is only in the raw view, so the snapshot
//!   uses the raw view;
//! - bounds are physical pixels: offsets are converted to DIPs with the window's DPI,
//!   measured from the top of the web content (the Document element).

use super::{PromptBox, UiProbe, UiQuery, UiText};
use windows::core::Interface;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_None, CUIAutomation8, HeadingLevel_None, IUIAutomation,
    IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationElement8, IUIAutomationValuePattern, TreeScope_Children, TreeScope_Subtree, UIA_BoundingRectanglePropertyId,
    UIA_ButtonControlTypeId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_HeadingLevelPropertyId, UIA_HyperlinkControlTypeId,
    UIA_IsOffscreenPropertyId, UIA_ListControlTypeId, UIA_NamePropertyId,
    UIA_TextControlTypeId, UIA_ToolBarControlTypeId, UIA_TreeControlTypeId, UIA_ValuePatternId, UIA_CONTROLTYPE_ID,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

const RETRY_DELAY: Duration = Duration::from_millis(300);
/// Reads per call: a warm tree answers on the first; one still filling in is read
/// again until it stops changing, and reported as `Loading` if it hasn't by then.
const ATTEMPTS: usize = 3;

/// COM for this thread, released on drop if we initialised it.
struct Com(bool);

impl Com {
    fn init() -> Self {
        // SAFETY: plain COM initialisation for the current thread. A thread that is
        // already in another apartment (RPC_E_CHANGED_MODE) can still use UIA.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Com(hr.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

/// Per-monitor DPI awareness for this thread only, restored on drop, so bounds
/// are real physical pixels and match `GetDpiForWindow`.
struct DpiScope(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);

impl DpiScope {
    fn per_monitor() -> Self {
        // SAFETY: thread-level setting; the previous context is restored on drop.
        DpiScope(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: restores the context returned by the call above.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

struct Raw {
    text: String,
    role: &'static str,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    in_toolbar: bool,
    order: usize,
}

struct Snapshot {
    window_title: Option<String>,
    page_title: Option<String>,
    window_top: i32,
    doc_top: Option<i32>,
    /// The Document's left and right edges, for where the panes are.
    doc_left: Option<i32>,
    doc_right: Option<i32>,
    /// Visible edit fields big enough to be the message box. Physical pixels.
    edits: Vec<RECT>,
    /// Lists and trees (the sidebar's chat list among them). Physical pixels.
    lists: Vec<RECT>,
    raw: Vec<Raw>,
    visited: usize,
}

fn role_of(ct: UIA_CONTROLTYPE_ID, heading: bool) -> Option<&'static str> {
    Some(if ct == UIA_TextControlTypeId {
        if heading {
            "heading"
        } else {
            "text"
        }
    } else if ct == UIA_EditControlTypeId {
        "textfield"
    } else if ct == UIA_ButtonControlTypeId {
        "button"
    } else if ct == UIA_HyperlinkControlTypeId {
        "link"
    } else if ct == UIA_ComboBoxControlTypeId {
        // A picker by the message box (project, permissions, model). Not a header role.
        "combobox"
    } else {
        return None;
    })
}

fn cache_request(uia: &IUIAutomation) -> windows::core::Result<IUIAutomationCacheRequest> {
    // SAFETY: COM calls on interfaces we own.
    unsafe {
        let cr = uia.CreateCacheRequest()?;
        for p in [
            UIA_NamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_HeadingLevelPropertyId,
        ] {
            cr.AddProperty(p)?;
        }
        cr.SetTreeScope(TreeScope_Subtree)?;
        cr.SetTreeFilter(&uia.RawViewCondition()?)?;
        // Cached values only: no live references back into the app.
        cr.SetAutomationElementMode(AutomationElementMode_None)?;
        Ok(cr)
    }
}

fn name_of(e: &IUIAutomationElement) -> Option<String> {
    // SAFETY: reads a cached property.
    let s = unsafe { e.CachedName() }.ok()?.to_string();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn snapshot(uia: &IUIAutomation, hwnd: HWND, query: &UiQuery) -> windows::core::Result<Snapshot> {
    let cr = cache_request(uia)?;
    // SAFETY: COM calls; the handle is the Codex window found by the platform layer.
    let root = unsafe { uia.ElementFromHandle(hwnd)?.BuildUpdatedCache(&cr)? };
    let window_top = unsafe { root.CachedBoundingRectangle() }.map(|r| r.top).unwrap_or(0);
    let mut snap = Snapshot {
        window_title: name_of(&root),
        page_title: None,
        window_top,
        doc_top: None,
        doc_left: None,
        doc_right: None,
        edits: Vec::new(),
        lists: Vec::new(),
        raw: Vec::new(),
        visited: 0,
    };
    // (element, depth, inside a toolbar); children pushed in reverse for document order.
    let mut stack: Vec<(IUIAutomationElement, usize, bool)> = vec![(root, 0, false)];
    while let Some((e, depth, in_toolbar)) = stack.pop() {
        if snap.visited >= query.max_elements {
            break;
        }
        snap.visited += 1;
        // SAFETY: cached property reads.
        let ct = unsafe { e.CachedControlType() }.unwrap_or_default();
        if ct == UIA_ListControlTypeId || ct == UIA_TreeControlTypeId {
            if let Ok(r) = unsafe { e.CachedBoundingRectangle() } {
                let offscreen = unsafe { e.CachedIsOffscreen() }.map_or(false, |b| b.as_bool());
                if !offscreen && r.right > r.left && r.bottom > r.top {
                    snap.lists.push(r);
                }
            }
            if query.skip_lists {
                continue;
            }
        }
        if ct == UIA_DocumentControlTypeId && snap.doc_top.is_none() {
            snap.page_title = name_of(&e);
            let rect = unsafe { e.CachedBoundingRectangle() }.ok();
            snap.doc_top = rect.map(|r| r.top);
            snap.doc_left = rect.map(|r| r.left);
            snap.doc_right = rect.map(|r| r.right);
        }
        let in_toolbar = in_toolbar || ct == UIA_ToolBarControlTypeId;
        // Chromium exposes headings as Text with a heading level (Windows 10 1809+).
        let heading = e
            .cast::<IUIAutomationElement8>()
            .ok()
            .and_then(|e8| unsafe { e8.CachedHeadingLevel() }.ok())
            .map_or(false, |l| l != HeadingLevel_None);
        if !in_toolbar && ct == UIA_EditControlTypeId {
            if let Ok(r) = unsafe { e.CachedBoundingRectangle() } {
                let offscreen = unsafe { e.CachedIsOffscreen() }.map_or(false, |b| b.as_bool());
                if !offscreen && (r.right - r.left) >= 200 && (r.bottom - r.top) >= 24 {
                    snap.edits.push(r);
                }
            }
        }
        // Any other kind of element counts too, by its name ("other": see `resolve_header`),
        // except the window and its page, whose names are read above.
        let role = role_of(ct, heading).unwrap_or("other");
        let container = depth == 0 || ct == UIA_DocumentControlTypeId;
        if let (false, Some(text)) = (container, name_of(&e)) {
            if let Ok(r) = unsafe { e.CachedBoundingRectangle() } {
                let offscreen = unsafe { e.CachedIsOffscreen() }.map_or(false, |b| b.as_bool());
                snap.raw.push(Raw {
                    text,
                    role,
                    left: r.left,
                    top: r.top,
                    width: if offscreen { 0 } else { r.right - r.left },
                    height: if offscreen { 0 } else { r.bottom - r.top },
                    in_toolbar,
                    order: snap.visited,
                });
            }
        }
        if depth >= query.max_depth {
            continue;
        }
        let Ok(kids) = (unsafe { e.GetCachedChildren() }) else {
            continue;
        };
        let n = unsafe { kids.Length() }.unwrap_or(0);
        for i in (0..n).rev() {
            if let Ok(k) = unsafe { kids.GetElement(i) } {
                stack.push((k, depth + 1, in_toolbar));
            }
        }
    }
    Ok(snap)
}

/// The main pane's left edge, from the message box centred in it and the window's
/// right edge.
fn main_pane_left(box_left: i32, box_right: i32, right: i32) -> i32 {
    box_left + box_right - right
}

/// The right edge of the sidebar's list: a list starting at the window's left edge
/// (within `slack`) and ending before the message box does.
fn sidebar_right(lists: &[RECT], doc_left: i32, slack: i32, box_left: i32) -> Option<i32> {
    lists
        .iter()
        .filter(|r| {
            r.right > r.left
                && r.bottom > r.top
                && (r.left - doc_left).abs() <= slack
                && r.right <= box_left
        })
        .map(|r| r.right)
        .max()
}

/// A visible element that ends before `x` (left of the main pane: the sidebar).
fn ends_before(left: i32, width: i32, x: i32) -> bool {
    width > 0 && left + width <= x
}

/// The text typed in the message box of the Codex window `hwnd`: the widest edit field
/// below the top header band, as in `read`. Read-only; no other element's text is asked
/// for. `None`: no message box.
pub(super) fn prompt_box(hwnd: isize) -> Option<PromptBox> {
    let _com = Com::init();
    let _dpi = DpiScope::per_monitor();
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: COM calls on interfaces we own; the handle is the Codex window found by the
    // platform layer.
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96) as f64;
        let scale = 96.0 / dpi;
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        prompt_box_with(&uia, hwnd, scale, None)
    }
}

/// Shared prompt-box reader that reuses an active COM/UIA client and, when called from
/// `read()`, its already-resolved document `origin`.
unsafe fn prompt_box_with(
    uia: &IUIAutomation,
    hwnd: HWND,
    scale: f64,
    known_origin: Option<i32>,
) -> Option<PromptBox> {
    const MIN_WIDTH_DIPS: f64 = 200.0;
    const HEADER_BAND_DIPS: f64 = 80.0;
    let root = uia.ElementFromHandle(hwnd).ok()?;
    let origin = match known_origin {
        Some(top) => Some(top),
        None => {
            let doc_cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_DocumentControlTypeId.0.into())
                .ok()?;
            root.FindFirst(TreeScope_Subtree, &doc_cond)
                .ok()
                .and_then(|d| d.CurrentBoundingRectangle().ok())
                .or_else(|| root.CurrentBoundingRectangle().ok())
                .map(|r| r.top)
        }
    };
    let edits = uia
        .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_EditControlTypeId.0.into())
        .ok()?;
    let found = root.FindAll(TreeScope_Subtree, &edits).ok()?;
    let area = (0..found.Length().unwrap_or(0))
        .filter_map(|i| found.GetElement(i).ok())
        .filter(|e| !e.CurrentIsOffscreen().is_ok_and(|b| b.as_bool()))
        .filter_map(|e| {
            let r = e.CurrentBoundingRectangle().ok()?;
            let below_band = origin.is_none_or(|top| (r.top - top) as f64 * scale >= HEADER_BAND_DIPS);
            let width_dips = (r.right - r.left) as f64 * scale;
            (below_band && width_dips >= MIN_WIDTH_DIPS && r.bottom > r.top)
                .then_some((r.right - r.left, e))
        })
        .max_by_key(|(width, _)| *width)?
        .1;
    let value = area
        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        .and_then(|p| p.CurrentValue())
        .ok()
        .map(|s| s.to_string());
    // One paragraph per child of the box; a paragraph can be several texts.
    let mut lines = Vec::new();
    if value.as_deref().is_none_or(|v| super::clean_prompt_text(v).is_empty()) {
        let texts = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_TextControlTypeId.0.into())
            .ok()?;
        let all = uia.CreateTrueCondition().ok()?;
        if let Ok(paragraphs) = area.FindAll(TreeScope_Children, &all) {
            for i in 0..paragraphs.Length().unwrap_or(0) {
                let Ok(p) = paragraphs.GetElement(i) else { continue };
                let mut line = String::new();
                if let Ok(parts) = p.FindAll(TreeScope_Subtree, &texts) {
                    for j in 0..parts.Length().unwrap_or(0) {
                        if let Ok(name) = parts.GetElement(j).and_then(|t| t.CurrentName()) {
                            line.push_str(&name.to_string());
                        }
                    }
                }
                lines.push(line);
            }
        }
    }
    Some(super::prompt_box(value.as_deref(), &lines))
}

/// Read the header candidates of the Codex window `hwnd`.
pub(super) fn read(hwnd: isize, query: &UiQuery) -> UiProbe {
    let started = Instant::now();
    let _com = Com::init();
    let _dpi = DpiScope::per_monitor();
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: creates the in-process UIA client object.
    let uia: IUIAutomation = match unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) } {
        Ok(u) => u,
        Err(e) => return UiProbe::Unavailable(format!("UI Automation unavailable: {e}")),
    };
    // SAFETY: plain query on the window handle.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f64;
    let scale = 96.0 / dpi;
    let mut snap: Option<Snapshot> = None;
    let mut last_err = None;
    let mut settled = false;
    for attempt in 0..ATTEMPTS {
        match snapshot(&uia, hwnd, query) {
            Ok(s) => {
                // Chromium fills its tree in over a few requests. A chat or New Session
                // screen is complete once its composer (below the top band) shows; any
                // other screen once two reads in a row find the same tree.
                let same = snap.as_ref().is_some_and(|p| {
                    p.doc_top.is_some() == s.doc_top.is_some() && p.raw.len() == s.raw.len()
                });
                let has_composer = s
                    .doc_top
                    .is_some_and(|top| s.edits.iter().any(|r| (r.top - top) as f64 * scale >= query.band));
                settled = has_composer || same;
                snap = Some(s);
                if settled {
                    break;
                }
            }
            Err(e) => last_err = Some(e),
        }
        if attempt + 1 < ATTEMPTS {
            std::thread::sleep(RETRY_DELAY);
        }
    }
    if snap.is_none() {
        if let Some(e) = last_err {
            return UiProbe::Unavailable(format!("reading the Codex window failed: {e}"));
        }
    }
    // Still changing between reads, or a page with nothing in it yet: Codex is building
    // the tree. The caller asks again; nothing here waits without limit.
    if snap.as_ref().is_some_and(|s| !settled || (s.doc_top.is_some() && s.raw.iter().all(|r| r.role == "other"))) {
        return UiProbe::Loading;
    }
    let Some(snap) = snap else {
        return UiProbe::Unavailable("reading the Codex window failed".into());
    };
    if snap.doc_top.is_none() {
        return UiProbe::Unavailable(
            "the Codex window's content isn't available to UI Automation yet; try again".into(),
        );
    }
    let origin = snap.doc_top.unwrap_or(snap.window_top);
    // The message box: the widest edit field below the top band (a search field in
    // the sidebar is narrower; a field in the header is not the message box).
    let composer = snap
        .edits
        .iter()
        .filter(|r| (r.top - origin) as f64 * scale >= query.band)
        .max_by_key(|r| r.right - r.left)
        .copied();
    let composer_y = composer.map(|c| (c.top - origin) as f64 * scale);
    // Where the sidebar ends: anything in the top band that ends before it is the
    // sidebar's (its "Codex" button reaches into the band on Windows and would pass
    // for a chat title). Measured from the sidebar's own chat list when there is one,
    // else from the message box, which Codex centres in the main pane.
    let main_left = composer.and_then(|c| {
        let near_left = (40.0 / scale) as i32; // 40 DIPs in physical px
        let doc_left = snap.doc_left?;
        sidebar_right(&snap.lists, doc_left, near_left, c.left)
            .or_else(|| snap.doc_right.map(|right| main_pane_left(c.left, c.right, right)))
    });
    let doc_left = snap.doc_left.unwrap_or(0);
    let title_area = composer.zip(main_left).map(|(c, l)| super::TitleArea {
        left: (l - doc_left) as f64 * scale,
        middle: ((c.left + c.right) as f64 / 2.0 - doc_left as f64) * scale,
        bottom: query.band,
    });
    let mut composer_controls = Vec::new();
    let mut composer_names = Vec::new();
    let mut seen_controls = std::collections::HashSet::new();
    let mut texts = Vec::new();
    for r in snap.raw {
        let y = (r.top - origin) as f64 * scale;
        if let (Some(cy), Some(c)) = (composer_y, composer) {
            // Over or under the box, not beside it (the sidebar's projects and chats).
            let near = r.left < c.right && r.left + r.width > c.left;
            if near
                && !r.in_toolbar
                && r.role != "textfield"
                && r.width > 0
                && r.height > 0
                && y >= query.band
                && (y - cy).abs() <= 120.0
                && seen_controls.insert((matches!(r.role, "button" | "combobox"), r.text.clone()))
            {
                if matches!(r.role, "button" | "combobox") {
                    composer_controls.push(r.text.clone());
                } else {
                    composer_names.push(r.text.clone());
                }
            }
        }
        let in_sidebar = main_left.is_some_and(|l| ends_before(r.left, r.width, l));
        let keep = r.in_toolbar || (y >= 0.0 && y < query.band && !in_sidebar);
        if keep {
            texts.push(UiText {
                text: r.text,
                role: r.role.into(),
                x: (r.left - doc_left) as f64 * scale,
                y,
                height: r.height.max(0) as f64 * scale,
                width: r.width.max(0) as f64 * scale,
                in_toolbar: r.in_toolbar,
                order: r.order,
            });
        }
    }
    let prompt_box = query.message_box.then(|| {
        if composer.is_none() {
            PromptBox::Unreadable
        } else {
            // SAFETY: same COM/DPI scope and live UIA client as `snapshot` above.
            unsafe { prompt_box_with(&uia, hwnd, scale, Some(origin)) }.unwrap_or(PromptBox::Unreadable)
        }
    });
    UiProbe::Available {
        window_title: snap.window_title,
        page_title: snap.page_title,
        texts,
        has_composer: composer_y.is_some(),
        title_area,
        prompt_box,
        composer_controls,
        composer_names,
        note: String::new(),
        visited: snap.visited,
        millis: started.elapsed().as_millis() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sidebar_codex_button_is_left_of_the_main_pane() {
        // 1440-wide window, 300-wide sidebar, a 700-wide message box centred in the
        // 1140-wide main pane: 520..1220.
        let left = main_pane_left(520, 1220, 1440);
        assert_eq!(left, 300);
        assert!(ends_before(16, 88, left), "the sidebar's Codex button");
        assert!(!ends_before(310, 200, left), "a chat title in the main pane");
        assert!(!ends_before(1300, 46, left), "a title-bar button");
        // Sidebar closed: the pane starts at the window's edge, nothing is dropped.
        assert_eq!(main_pane_left(370, 1070, 1440), 0);
    }

    #[test]
    fn the_sidebar_edge_comes_from_its_chat_list() {
        let rect = |left, right| RECT { left, top: 100, right, bottom: 700 };
        // The chat list at the left edge: its right edge, whatever the main pane holds
        // (a panel on the right would throw the centring estimate off).
        let lists = [rect(4, 296), rect(520, 1220)];
        assert_eq!(sidebar_right(&lists, 0, 80, 520), Some(296));
        // Sidebar closed: no list at the left edge, so the estimate is used instead.
        assert_eq!(sidebar_right(&[rect(370, 1070)], 0, 80, 370), None);
        // A list slid off-left (collapsed sidebar) or zero-height is ignored.
        assert_eq!(sidebar_right(&[rect(-296, 4)], 0, 80, 370), None);
        assert_eq!(sidebar_right(&[RECT { left: 4, top: 100, right: 296, bottom: 100 }], 0, 80, 520), None);
    }
}
