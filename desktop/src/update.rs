//! "Check for updates…" and, when the user chooses it, installing the update.
//!
//! Nothing here runs on its own: the tray item starts it, and every network request
//! goes to this repository on GitHub. The check is one anonymous GET for the latest
//! release. Installing (only after the user clicks Install) downloads that release's
//! installer from the repository's own release downloads, checks it against the
//! SHA-256 digest GitHub publishes for the file, and then:
//!   - Windows (installed copy): runs the setup program silently; it closes this app,
//!     upgrades in place and starts the new version.
//!   - macOS (a writable app bundle, including a user-owned app in /Applications):
//!     mounts the .dmg, checks that the new app is signed like the running one (same
//!     designated requirement), replaces the bundle contents in place and relaunches.
//! Anywhere else (the portable zip, a bare executable) it offers the release page.

use crate::{diag, label};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

const RELEASES_API: &str = "https://api.github.com/repos/Rigel-Prometheus/auto-resume-for-codex/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/latest";
/// Release files are only ever downloaded from here (GitHub then redirects to its
/// download servers).
const DOWNLOAD_PREFIX: &str = "https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/download/";
const USER_AGENT: &str = concat!("auto-resume/", env!("CARGO_PKG_VERSION"));

pub struct Release {
    pub version: String,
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
    Ok(Release { version: tag.trim_start_matches(['v', 'V']).to_string(), assets })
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

/// How this copy can update itself, if it can.
enum Target {
    /// Installed by the setup program (its uninstaller sits next to us).
    WindowsInstalled,
    /// An app bundle we may update (its own contents or its folder are writable).
    MacApp(PathBuf),
}

fn install_target() -> Option<Target> {
    let exe = std::env::current_exe().ok()?;
    if cfg!(windows) {
        return exe.parent()?.join("unins000.exe").is_file().then_some(Target::WindowsInstalled);
    }
    if cfg!(target_os = "macos") {
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?.to_path_buf();
        let folder = app.parent()?;
        // Prefer writable app contents: a user-installed app in /Applications is
        // commonly owned by the user even though /Applications itself is not
        // writable. This is the path Codex Cockpit successfully uses, and it needs
        // no administrator prompt. Fall back to the folder-writable whole-bundle
        // swap only when the contents are not writable.
        let app_writable = can_write(&app);
        let folder_writable = can_write(folder);
        return (app_writable || folder_writable).then_some(Target::MacApp(app));
    }
    None
}

/// The release file this copy would install from.
fn asset_for<'a>(release: &'a Release, target: &Target) -> Option<&'a Asset> {
    let suffix = match target {
        Target::WindowsInstalled => "-windows-x64-setup.exe",
        Target::MacApp(_) if cfg!(target_arch = "aarch64") => "-macos-arm64.dmg",
        Target::MacApp(_) => return None,
    };
    release
        .assets
        .iter()
        .find(|a| a.name.ends_with(suffix) && a.url.starts_with(DOWNLOAD_PREFIX) && a.sha256.is_some())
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

/// Windows: start the setup program silently and quit. Inno Setup closes anything
/// left of this app, upgrades in place, and (for /autoresumeupdate=1) starts it again.
#[cfg(windows)]
fn install_windows(app: &tauri::AppHandle, setup: &Path) -> Result<(), String> {
    std::process::Command::new(setup)
        .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/autoresumeupdate=1"])
        .spawn()
        .map_err(|e| e.to_string())?;
    app.exit(0);
    Ok(())
}

#[cfg(target_os = "macos")]
fn can_write(path: &Path) -> bool {
    let probe = path.join(".auto-resume-write-test");
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// macOS: update a user-owned app in place. The app bundle is writable even when
/// /Applications is not, so this avoids an administrator prompt. A complete backup
/// is restored if copying or signature verification fails.
#[cfg(target_os = "macos")]
fn in_place_macos_install(new_app: &Path, current: &Path) -> Result<(), String> {
    use std::process::Command;
    let run = |cmd: &mut Command| -> Result<String, String> {
        let out = cmd.output().map_err(|e| e.to_string())?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() { Ok(text) } else { Err(text.trim().to_string()) }
    };
    let backup = work_dir().join("backup.app");
    let current_contents = current.join("Contents");
    let backup_contents = backup.join("Contents");
    let new_contents = new_app.join("Contents");
    let _ = std::fs::remove_dir_all(&backup);
    run(Command::new("/usr/bin/ditto").arg(current).arg(&backup))
        .map_err(|e| format!("could not stage a backup: {e}"))?;
    let copy = std::fs::remove_dir_all(&current_contents)
        .map_err(|e| e.to_string())
        .and_then(|_| run(Command::new("/usr/bin/ditto").arg(&new_contents).arg(&current_contents)));
    let verify = copy.and_then(|_| {
        run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(current))
    });
    if let Err(e) = verify {
        let restore = std::fs::remove_dir_all(&current_contents)
            .map_err(|e| e.to_string())
            .and_then(|_| run(Command::new("/usr/bin/ditto").arg(&backup_contents).arg(&current_contents)));
        let _ = std::fs::remove_dir_all(&backup);
        return match restore {
            Ok(_) => Err(format!("update failed and was rolled back: {e}")),
            Err(restore) => Err(format!("update failed ({e}); rollback also failed ({restore})")),
        };
    }
    let _ = std::fs::remove_dir_all(&backup);
    Ok(())
}

/// macOS: replace the running app bundle with the one in the .dmg, after checking it
/// is signed like this one, then relaunch it and quit.
#[cfg(target_os = "macos")]
fn install_macos(app: &tauri::AppHandle, dmg: &Path, current: &Path) -> Result<(), String> {
    use std::process::Command;
    let run = |cmd: &mut Command| -> Result<String, String> {
        let out = cmd.output().map_err(|e| e.to_string())?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if out.status.success() {
            Ok(text)
        } else {
            Err(text.trim().to_string())
        }
    };
    // The running app's designated requirement: the new app must meet it (same bundle
    // id, same signing certificate), which also keeps the Accessibility permission.
    let dr = run(Command::new("/usr/bin/codesign").arg("-d").arg("-r-").arg(current))?;
    let requirement = dr
        .lines()
        .find_map(|l| l.strip_prefix("designated => "))
        .ok_or("this app has no designated requirement")?
        .to_string();
    if requirement.contains("cdhash") {
        return Err("this copy is signed ad hoc, so an update can't be checked against it".into());
    }
    let dir = dmg.parent().ok_or("bad download folder")?;
    let mount = dir.join("mnt");
    std::fs::create_dir_all(&mount).map_err(|e| e.to_string())?;
    run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"])
        .arg(&mount)
        .arg(dmg))?;
    let result = (|| -> Result<(), String> {
        let new_app = std::fs::read_dir(&mount)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .ok_or("no app in the disk image")?;
        run(Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(format!("-R={requirement}"))
            .arg(&new_app))
        .map_err(|e| format!("the new app isn't signed like this one: {e}"))?;
        let folder = current.parent().ok_or("bad app path")?;
        if can_write(current) {
            in_place_macos_install(&new_app, current)
        } else if can_write(folder) {
            let staged = folder.join(".auto-resume-update.app");
            let old = folder.join(".auto-resume-previous.app");
            let _ = std::fs::remove_dir_all(&staged);
            let _ = std::fs::remove_dir_all(&old);
            run(Command::new("/usr/bin/ditto").arg(&new_app).arg(&staged))?;
            std::fs::rename(current, &old).map_err(|e| e.to_string())?;
            if let Err(e) = std::fs::rename(&staged, current) {
                let _ = std::fs::rename(&old, current);
                return Err(e.to_string());
            }
            let _ = std::fs::remove_dir_all(&old);
            Ok(())
        } else {
            Err("the app bundle is not writable; download the new version instead".into())
        }
    })();
    let _ = Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount).arg("-quiet").output();
    let _ = app;
    result
}

/// macOS: start the swapped-in app; it waits for this copy to let go of the
/// single-instance lock, and this copy quits right after.
#[cfg(target_os = "macos")]
fn relaunch(current: &Path) -> Result<(), String> {
    std::process::Command::new("/usr/bin/open")
        .arg("-n")
        .arg(current)
        .args(["--args", "--after-update"])
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn install(app: &tauri::AppHandle, release: &Release, target: &Target) -> Result<(), String> {
    let asset = asset_for(release, target).ok_or("no installer for this system in the release")?;
    let dir = work_dir();
    let _ = std::fs::remove_dir_all(&dir);
    let result = download(asset, &dir).and_then(|file| {
        diag(&format!("update {}: downloaded and verified {}", release.version, asset.name));
        run_installer(app, target, &file)
    });
    // Windows: the setup program is running from this folder; the next start removes it.
    if result.is_err() || cfg!(target_os = "macos") {
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[cfg(target_os = "macos")]
    if let (Ok(()), Target::MacApp(current)) = (&result, target) {
        relaunch(current)?;
        app.exit(0);
    }
    result
}

fn run_installer(app: &tauri::AppHandle, target: &Target, file: &Path) -> Result<(), String> {
    match target {
        #[cfg(windows)]
        Target::WindowsInstalled => install_windows(app, file),
        #[cfg(target_os = "macos")]
        Target::MacApp(current) => install_macos(app, file, current),
        #[allow(unreachable_patterns)]
        _ => {
            let _ = (app, file);
            Err("not supported on this system".into())
        }
    }
}

/// The tray's "Check for updates…".
pub fn check_for_updates(app: &tauri::AppHandle) {
    let current = env!("CARGO_PKG_VERSION");
    let fill = |key: &str, fallback: &str, latest: &str| {
        label(app, key, fallback).replace("{latest}", latest).replace("{current}", current)
    };
    let dialog = |text: String| app.dialog().message(text).title("auto-resume");
    let open_page = || {
        let _ = app.opener().open_url(RELEASES_PAGE, None::<&str>);
    };
    match latest_release() {
        Ok(release) if is_newer(&release.version, current) => {
            let latest = release.version.clone();
            let target = install_target().filter(|t| asset_for(&release, t).is_some());
            let action = if target.is_some() {
                label(app, "tray.update.install", "Install")
            } else {
                label(app, "tray.update.download", "Download page")
            };
            let go = dialog(fill("tray.update.available", "auto-resume {latest} is available. You have {current}.", &latest))
                .kind(MessageDialogKind::Info)
                .buttons(MessageDialogButtons::OkCancelCustom(action, label(app, "tray.update.later", "Later")))
                .blocking_show();
            if !go {
                return;
            }
            let Some(target) = target else {
                open_page();
                return;
            };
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
        Ok(_) => {
            dialog(fill("tray.update.latest", "You have the latest version ({current}).", ""))
                .kind(MessageDialogKind::Info)
                .blocking_show();
        }
        Err(e) => {
            diag(&format!("update check failed: {e}"));
            dialog(label(app, "tray.update.failed", "Couldn't reach GitHub. Check your connection and try again."))
                .kind(MessageDialogKind::Warning)
                .blocking_show();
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
        let win = asset_for(&r, &Target::WindowsInstalled).unwrap();
        assert!(win.url.starts_with(DOWNLOAD_PREFIX));
        // The .dmg has no digest: never installed.
        assert!(asset_for(&r, &Target::MacApp(PathBuf::from("/Applications/A.app"))).is_none());
    }
}
