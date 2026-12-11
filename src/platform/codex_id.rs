//! Which of the desktop app's processes is Codex (Windows).
//!
//! The desktop app's processes are named ChatGPT.exe. Since OpenAI merged Codex
//! into the ChatGPT desktop app (July 2026), its Store package is still named Codex,
//! while the previous chat app ("ChatGPT Classic") may stay installed beside it.
//! Pure logic, so it is tested on every platform; the Windows layer supplies the
//! process's AppUserModelID and path.
// Off Windows only the tests use it; without the desktop app nothing logs `note`.
#![cfg_attr(any(not(windows), not(feature = "gui")), allow(dead_code))]

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AppIdentity {
    /// A packaged app whose package name says Codex (the family, e.g. `Name_id`).
    CodexPackage(String),
    /// Not packaged, and its executable's path names Codex.
    CodexPath,
    /// Anything else (e.g. ChatGPT Classic), with its package family if any.
    Other(Option<String>),
}

impl AppIdentity {
    pub(crate) fn is_codex(&self) -> bool {
        !matches!(self, AppIdentity::Other(_))
    }

    /// For desktop.log. Package families only: paths can hold the user's name.
    pub(crate) fn note(&self) -> String {
        match self {
            AppIdentity::CodexPackage(f) => format!("package {f}"),
            AppIdentity::CodexPath => "unpackaged, path names Codex".into(),
            AppIdentity::Other(Some(f)) => format!("package {f} (not Codex)"),
            AppIdentity::Other(None) => "unpackaged, not recognisably Codex".into(),
        }
    }
}

/// From the process's AppUserModelID (packaged apps: `Name_PublisherId!App`) or,
/// for an unpackaged app only, its executable's path. A packaged app is judged by
/// its package name alone, not by the publisher ID or install folder, so no
/// package identity is hard-coded here (AUDIT round 15).
pub(crate) fn classify(aumid: Option<&str>, path: Option<&str>) -> AppIdentity {
    if let Some(aumid) = aumid.filter(|a| !a.is_empty()) {
        let family = aumid.split('!').next().unwrap_or(aumid);
        let name = family.rsplit_once('_').map_or(family, |(name, _publisher)| name);
        if name.to_ascii_lowercase().contains("codex") {
            return AppIdentity::CodexPackage(family.to_string());
        }
        return AppIdentity::Other(Some(family.to_string()));
    }
    match path {
        Some(p) if p.to_ascii_lowercase().contains("codex") => AppIdentity::CodexPath,
        _ => AppIdentity::Other(None),
    }
}

#[cfg(test)]
mod tests {
    use super::{classify, AppIdentity};

    #[test]
    fn a_codex_package_is_codex() {
        let id = classify(Some("Pub.Codex_abc123!App"), None);
        assert_eq!(id, AppIdentity::CodexPackage("Pub.Codex_abc123".into()));
        assert!(id.is_codex());
        assert!(classify(Some("pub.codexbeta_ABC123!App"), Some(r"C:\x\ChatGPT.exe")).is_codex());
    }

    #[test]
    fn a_chatgpt_package_is_not_codex() {
        let id = classify(Some("Pub.ChatGPT-Desktop_abc123!ChatGPT"), Some(r"C:\x\ChatGPT.exe"));
        assert_eq!(id, AppIdentity::Other(Some("Pub.ChatGPT-Desktop_abc123".into())));
        assert!(!id.is_codex());
    }

    #[test]
    fn only_the_package_name_counts() {
        // "codex" in the app entry or the install folder doesn't make it Codex.
        assert!(!classify(Some("Pub.ChatGPT_abc123!Codex"), None).is_codex());
        assert!(!classify(Some("Pub.Other_codex1!App"), None).is_codex());
        assert!(!classify(Some("Pub.Other_abc123!App"), Some(r"C:\codex\ChatGPT.exe")).is_codex());
    }

    #[test]
    fn an_unpackaged_app_goes_by_its_path() {
        assert_eq!(classify(None, Some(r"C:\Tools\Codex\ChatGPT.exe")), AppIdentity::CodexPath);
        assert_eq!(classify(Some(""), Some(r"C:\Tools\Codex\ChatGPT.exe")), AppIdentity::CodexPath);
        assert!(!classify(None, Some(r"C:\Users\u\AppData\Local\ChatGPT\ChatGPT.exe")).is_codex());
        assert_eq!(classify(None, None), AppIdentity::Other(None));
    }

    #[test]
    fn notes_hold_no_paths() {
        for id in [
            classify(None, Some(r"C:\Users\someone\Codex\ChatGPT.exe")),
            classify(None, Some(r"C:\Users\someone\ChatGPT.exe")),
        ] {
            assert!(!id.note().contains("someone"));
        }
    }
}
