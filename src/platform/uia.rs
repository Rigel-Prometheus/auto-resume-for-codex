//! Windows UI Automation reader for the chat header.
//!
//! Read-only: it builds one cached snapshot of the Codex window's raw UIA tree
//! (names, control types, bounds, off-screen flag) and walks it locally. It never
//! invokes patterns, sets focus or sends input. Expected behaviour comes from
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

use super::{UiProbe, UiQuery, UiText};
use windows::core::Interface;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_None, CUIAutomation8, HeadingLevel_None, IUIAutomation,
    IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationElement8, TreeScope_Subtree, UIA_BoundingRectanglePropertyId,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_HeadingLevelPropertyId, UIA_HyperlinkControlTypeId,
    UIA_IsOffscreenPropertyId, UIA_ListControlTypeId, UIA_NamePropertyId,
    UIA_TextControlTypeId, UIA_ToolBarControlTypeId, UIA_TreeControlTypeId, UIA_CONTROLTYPE_ID,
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
    composer_top: Option<i32>,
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
        composer_top: None,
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
        if query.skip_lists && (ct == UIA_ListControlTypeId || ct == UIA_TreeControlTypeId) {
            continue;
        }
        if ct == UIA_DocumentControlTypeId && snap.doc_top.is_none() {
            snap.page_title = name_of(&e);
            snap.doc_top = unsafe { e.CachedBoundingRectangle() }.ok().map(|r| r.top);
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
                    snap.composer_top = Some(r.top);
                }
            }
        }
        if let (Some(role), Some(text)) = (role_of(ct, heading), name_of(&e)) {
            if let Ok(r) = unsafe { e.CachedBoundingRectangle() } {
                let offscreen = unsafe { e.CachedIsOffscreen() }.map_or(false, |b| b.as_bool());
                snap.raw.push(Raw {
                    text,
                    role,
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
    let mut snap: Option<Snapshot> = None;
    let mut last_err = None;
    let mut settled = false;
    for attempt in 0..ATTEMPTS {
        match snapshot(&uia, hwnd, query) {
            Ok(s) => {
                // Chromium fills its tree in over a few requests. A chat or New Session
                // screen is complete once its composer shows; any other screen once two
                // reads in a row find the same tree.
                let same = snap.as_ref().is_some_and(|p| {
                    p.doc_top.is_some() == s.doc_top.is_some() && p.raw.len() == s.raw.len()
                });
                settled = (s.doc_top.is_some() && s.composer_top.is_some()) || same;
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
    if snap.as_ref().is_some_and(|s| !settled || (s.doc_top.is_some() && s.raw.is_empty())) {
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
    // SAFETY: plain query on the window handle.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f64;
    let scale = 96.0 / dpi;
    let origin = snap.doc_top.unwrap_or(snap.window_top);
    let composer_y = snap
        .composer_top
        .map(|t| (t - origin) as f64 * scale)
        .filter(|y| *y >= query.band);
    let mut composer_controls = Vec::new();
    let mut seen_controls = std::collections::HashSet::new();
    let mut texts = Vec::new();
    for r in snap.raw {
        let y = (r.top - origin) as f64 * scale;
        if let Some(cy) = composer_y {
            if !r.in_toolbar
                && r.role == "button"
                && r.width > 0
                && r.height > 0
                && y >= query.band
                && (y - cy).abs() <= 120.0
                && seen_controls.insert(r.text.clone())
            {
                composer_controls.push(r.text.clone());
            }
        }
        let keep = r.in_toolbar || (y >= 0.0 && y < query.band);
        if keep {
            texts.push(UiText {
                text: r.text,
                role: r.role.into(),
                y,
                height: r.height.max(0) as f64 * scale,
                width: r.width.max(0) as f64 * scale,
                in_toolbar: r.in_toolbar,
                order: r.order,
            });
        }
    }
    UiProbe::Available {
        window_title: snap.window_title,
        page_title: snap.page_title,
        texts,
        has_composer: composer_y.is_some(),
        composer_controls,
        visited: snap.visited,
        millis: started.elapsed().as_millis() as u64,
    }
}
