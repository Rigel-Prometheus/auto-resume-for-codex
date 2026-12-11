//! "Check for updates…" and, when the user chooses it, installing the update.
//!
//! Nothing here runs on its own: the tray popover's ↻ starts it, and every network request
//! goes to this repository on GitHub. The check is one anonymous GET for the latest
//! release. Installing (only after the user clicks Install) downloads that release's
//! installer from the repository's own release downloads, checks it against the
//! SHA-256 digest GitHub publishes for the file, and hands it to the platform layer
//! (`Platform::install_self_update`) to install:
//!   - Windows (installed copy): runs the setup program silently; it closes this app,
//!     upgrades in place and starts the new version.
//!   - macOS (a writable app bundle, including a user-owned app in /Applications):
//!     mounts the .dmg, checks that the new app is signed like the running one (same
//!     designated requirement), replaces the bundle contents in place and relaunches.
//! Anywhere else (the portable zip, a bare executable) it offers the release page.

use crate::{diag, label};
use auto_resume::platform::{self, SelfUpdate};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
use tauri_plugin_opener::OpenerExt;

const RELEASES_API: &str = "https://api.github.com/repos/Rigel-Prometheus/auto-resume-for-codex/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/latest";
/// One release's page (its notes), followed by the tag.
const RELEASE_TAG_PAGE: &str = "https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/tag/";
/// Release files are only ever downloaded from here (GitHub then redirects to its
/// download servers).
const DOWNLOAD_PREFIX: &str = "https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/download/";
const USER_AGENT: &str = concat!("auto-resume/", env!("CARGO_PKG_VERSION"));

pub struct Release {
    pub version: String,
    /// The release's tag ("v0.2.0"), for the link to its notes.
    tag: String,
    assets: Vec<Asset>,
}

#[derive(Clone)]
struct Asset {
    name: String,
    url: String,
    /// Lowercase hex SHA-256, from GitHub's `digest` field ("sha256:…").
    sha256: Option<String>,
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(timeout_secs)))
        .build()
        .into()
}

/// The latest published release (drafts and pre-releases are never "latest").
pub fn latest_release() -> Result<Release, String> {
    let body = agent(15)
        .get(RELEASES_API)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    parse_release(&body)
}

fn parse_release(body: &str) -> Result<Release, String> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let tag = json["tag_name"].as_str().ok_or("no tag_name in the answer")?;
    let assets = json["assets"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|a| {
                    Some(Asset {
                        name: a["name"].as_str()?.to_string(),
                        url: a["browser_download_url"].as_str()?.to_string(),
                        sha256: a["digest"]
                            .as_str()
                            .and_then(|d| d.strip_prefix("sha256:"))
                            .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
                            .map(|h| h.to_ascii_lowercase()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release { version: tag.trim_start_matches(['v', 'V']).to_string(), tag: tag.to_string(), assets })
}

/// The page with this release's notes; the latest-release page if the tag holds
/// anything but the characters a version tag uses.
fn release_notes_page(release: &Release) -> String {
    let plain = !release.tag.is_empty()
        && release.tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    if plain {
        format!("{RELEASE_TAG_PAGE}{}", release.tag)
    } else {
        RELEASES_PAGE.to_string()
    }
}

/// "1.10.0" > "1.9.2": numeric parts, compared in order; a pre-release or build
/// suffix is ignored. Unparsable parts count as 0.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.split(['-', '+']).next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
    };
    let (a, b) = (parts(candidate), parts(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// The release file whose name ends with `suffix` (the platform's), from this
/// repository's downloads and with a published checksum.
fn asset_for<'a>(release: &'a Release, suffix: &str) -> Option<&'a Asset> {
    release
        .assets
        .iter()
        .find(|a| a.name.ends_with(suffix) && a.url.starts_with(DOWNLOAD_PREFIX) && a.sha256.is_some())
}

/// How this copy can update itself, if it can and the release has its file.
fn self_update_for(release: &Release) -> Option<SelfUpdate> {
    let p = platform::gui();
    let exe = std::env::current_exe().ok()?;
    p.self_update(&exe).filter(|_| p.self_update_asset_suffix().is_some_and(|s| asset_for(release, s).is_some()))
}

/// Download `asset` into `dir`, hashing as it goes; fails unless the SHA-256 matches.
fn download(asset: &Asset, dir: &Path) -> Result<PathBuf, String> {
    let expected = asset.sha256.as_deref().ok_or("GitHub published no checksum for this file")?;
    // Only a plain file name: no path parts from the answer.
    let name = Path::new(&asset.name).file_name().ok_or("bad file name")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    let mut response = agent(600)
        .get(&asset.url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    let mut reader = response.body_mut().with_config().limit(300 * 1024 * 1024).reader();
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    file.flush().map_err(|e| e.to_string())?;
    let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != expected {
        let _ = std::fs::remove_file(&path);
        return Err(format!("checksum mismatch (expected {expected}, got {got})"));
    }
    Ok(path)
}

const WORK_PREFIX: &str = "auto-resume-update-";

/// A fresh folder for this update's download, under the system temp folder.
fn work_dir() -> PathBuf {
    std::env::temp_dir().join(format!("{WORK_PREFIX}{}", std::process::id()))
}

/// Remove download folders left by earlier updates (on Windows the setup program
/// runs from its folder, so only the next start can delete it). Called at start-up.
pub fn remove_leftovers() {
    let own = work_dir();
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let ours = entry.file_name().to_string_lossy().starts_with(WORK_PREFIX);
        if ours && path != own && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

fn install(app: &tauri::AppHandle, release: &Release, how: &SelfUpdate) -> Result<(), String> {
    let p = platform::gui();
    let asset = p
        .self_update_asset_suffix()
        .and_then(|s| asset_for(release, s))
        .ok_or("no installer for this system in the release")?;
    let dir = work_dir();
    let _ = std::fs::remove_dir_all(&dir);
    let result = download(asset, &dir).and_then(|file| {
        diag(&format!("update {}: downloaded and verified {}", release.version, asset.name));
        p.install_self_update(how, &file, &dir).map_err(|e| format!("{e:#}"))
    });
    // A setup program runs from this folder; the next start removes it.
    if result.is_err() || *how != SelfUpdate::Installer {
        let _ = std::fs::remove_dir_all(&dir);
    }
    if result.is_ok() {
        app.exit(0);
    }
    result
}

/// What "Check for updates" found. Only a newer release opens a dialog; the
/// popover shows the other two in place.
pub enum Check {
    Latest,
    Failed,
    Newer(Release),
}

pub fn check() -> Check {
    match latest_release() {
        Ok(release) if is_newer(&release.version, env!("CARGO_PKG_VERSION")) => Check::Newer(release),
        Ok(_) => Check::Latest,
        Err(e) => {
            diag(&format!("update check failed: {e}"));
            Check::Failed
        }
    }
}

/// An update dialog or install is under way. A second one would download into the
/// same folder (`work_dir`) and remove it under the first.
static OFFERING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn offering() -> bool {
    OFFERING.load(std::sync::atomic::Ordering::SeqCst)
}

/// Offer a newer release: install it, read what's new, or later. Blocks until the
/// dialogs close, so call it off the main thread. Does nothing while another offer
/// (or its install) is still running.
pub fn offer(app: &tauri::AppHandle, release: Release) {
    use std::sync::atomic::Ordering;
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            OFFERING.store(false, Ordering::SeqCst);
        }
    }
    if OFFERING.swap(true, Ordering::SeqCst) {
        return;
    }
    let _done = Done;
    let current = env!("CARGO_PKG_VERSION");
    let dialog = |text: String| app.dialog().message(text).title("auto-resume");
    let open_page = || {
        let _ = app.opener().open_url(RELEASES_PAGE, None::<&str>);
    };
    let latest = release.version.clone();
    let target = self_update_for(&release);
    let text = label(app, "tray.update.available", "auto-resume {latest} is available. You have {current}.")
        .replace("{latest}", &latest)
        .replace("{current}", current);
    let later = label(app, "tray.update.later", "Later");
    let Some(target) = target else {
        // Without an in-app install the release page is the next step anyway,
        // and it shows what's new.
        let go = dialog(text)
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::OkCancelCustom(label(app, "tray.update.download", "Download page"), later))
            .blocking_show();
        if go {
            open_page();
        }
        return;
    };
    // Install, What's new (opens this release's notes on GitHub), Later.
    let install_label = label(app, "tray.update.install", "Install");
    let notes_label = label(app, "tray.update.notes", "What's new");
    let choice = dialog(text)
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::YesNoCancelCustom(install_label.clone(), notes_label.clone(), later))
        .blocking_show_with_result();
    match choice {
        MessageDialogResult::Yes => {}
        MessageDialogResult::Custom(ref b) if *b == install_label => {}
        MessageDialogResult::No => {
            let _ = app.opener().open_url(release_notes_page(&release), None::<&str>);
            return;
        }
        MessageDialogResult::Custom(ref b) if *b == notes_label => {
            let _ = app.opener().open_url(release_notes_page(&release), None::<&str>);
            return;
        }
        _ => return,
    }
    // Installing restarts this app, which ends a session running on its app-server.
    let go = crate::confirm_stopping_sessions(
        app,
        "tray.running_update",
        "A new session is starting or running inside auto-resume. Installing restarts auto-resume and stops it.",
        "tray.update.install_anyway",
        "Install anyway",
    );
    if !go {
        return;
    }
    if let Err(e) = install(app, &release, &target) {
        diag(&format!("update {latest}: install failed: {e}"));
        let page = dialog(label(
            app,
            "tray.update.install_failed",
            "Couldn't install the update. You can download it from the release page instead.",
        ))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            label(app, "tray.update.download", "Download page"),
            label(app, "tray.about.close", "Close"),
        ))
        .blocking_show();
        if page {
            open_page();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Network: run with `cargo test -- --ignored` to check the request against GitHub.
    #[test]
    #[ignore]
    fn reads_the_latest_release_from_github() {
        let r = latest_release().unwrap();
        assert!(r.version.split('.').count() >= 2, "{}", r.version);
        assert!(r.assets.iter().any(|a| a.sha256.is_some()), "no digests");
    }

    #[test]
    fn compares_release_versions_numerically() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("1.10.0", "1.9.2"));
        assert!(is_newer("0.1.1", "0.1"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0-beta", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn picks_only_this_repositorys_files_with_a_checksum() {
        let hex = "a".repeat(64);
        let body = format!(
            r#"{{"tag_name":"v0.2.0","assets":[
              {{"name":"auto-resume-v0.2.0-windows-x64-setup.exe","browser_download_url":"//evil.example/x.exe","digest":"sha256:{hex}"}},
              {{"name":"auto-resume-v0.2.0-macos-arm64.dmg","browser_download_url":"{DOWNLOAD_PREFIX}v0.2.0/auto-resume-v0.2.0-macos-arm64.dmg"}},
              {{"name":"auto-resume-v0.2.0-windows-x64-setup.exe","browser_download_url":"{DOWNLOAD_PREFIX}v0.2.0/auto-resume-v0.2.0-windows-x64-setup.exe","digest":"sha256:{hex}"}}
            ]}}"#
        );
        let r = parse_release(&body).unwrap();
        assert_eq!(r.version, "0.2.0");
        assert_eq!(release_notes_page(&r), format!("{RELEASE_TAG_PAGE}v0.2.0"));
        let odd = parse_release(r#"{"tag_name":"v1/../../x?y","assets":[]}"#).unwrap();
        assert_eq!(release_notes_page(&odd), RELEASES_PAGE);
        let win = asset_for(&r, "-windows-x64-setup.exe").unwrap();
        assert!(win.url.starts_with(DOWNLOAD_PREFIX));
        // The .dmg has no digest: never installed.
        assert!(asset_for(&r, "-macos-arm64.dmg").is_none());
    }
}
