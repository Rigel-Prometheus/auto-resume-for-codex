//! Everything auto-resume runs through `wsl.exe` (Windows only; elsewhere there are no
//! distros, so nothing here is ever started).
//!
//! Linux programs are started with `--exec`, which passes the arguments as they are.
//! Without it `wsl.exe` hands the whole line to the distro's shell, which would expand
//! `$names` and run text in backticks: a scheduled prompt must never go through that.
//! Only the programs and scripts written out here run inside a distro, plus its `codex`.

use std::process::{Command, Output};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Long enough for a stopped distro to start; a hung one doesn't block us for longer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Listing starts no distro, so it is quick, or there is nothing to list.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// Run a script (its text, then its arguments) in a login shell, for the user's PATH and
/// CODEX settings: bash, or sh where there is none.
const LOGIN_SCRIPT: &str = r#"if command -v bash >/dev/null; then exec bash -lc "$@"; else exec sh -lc "$@"; fi"#;

/// Print each `codex` on the login PATH, then in the folders of the standalone installer
/// and the usual Node managers (Ubuntu adds those to PATH only in interactive shells),
/// with the Windows spelling of the file it leads to: `\\wsl…` for one inside the distro,
/// `C:\…` for one on the Windows side, which WSL adds to PATH.
const FIND_CODEX_SCRIPT: &str = r#"show() { [ -f "$1" ] && [ -x "$1" ] && printf '%s\t%s\n' "$1" "$(wslpath -w "$(readlink -f "$1")" 2>/dev/null)"; }; (set -f; IFS=:; for d in $PATH; do show "$d/codex"; done); for p in "$HOME"/.local/bin/codex "$HOME"/.volta/bin/codex "$HOME"/.npm-global/bin/codex "$HOME"/.bun/bin/codex "$HOME"/.local/share/pnpm/codex "$HOME"/.nvm/versions/node/*/bin/codex "$HOME"/.local/share/fnm/node-versions/*/installation/bin/codex; do show "$p"; done; true"#;

/// Start codex without API keys, as on the other platforms, and with its own folder on
/// PATH (an npm install needs the `node` beside it). Its arguments are never parsed by
/// the shell.
const RUN_CODEX_SCRIPT: &str = r#"unset OPENAI_API_KEY CODEX_API_KEY; PATH="${0%/*}:$PATH"; exec "$0" "$@""#;

fn wsl_exe() -> Command {
    let mut cmd = Command::new("wsl.exe");
    super::hide_console(&mut cmd);
    cmd
}

/// `program` inside `distro`, started without a shell.
fn linux(distro: &str, cwd: Option<&str>, program: &str) -> Command {
    let mut cmd = wsl_exe();
    cmd.args(["-d", distro]);
    if let Some(dir) = cwd {
        cmd.args(["--cd", dir]);
    }
    cmd.args(["--exec", program]);
    cmd
}

/// The command's output if it succeeded in time.
fn output(cmd: Command) -> Option<Output> {
    let out = crate::codex::run_with_timeout(cmd, PROBE_TIMEOUT).ok()??;
    out.status.success().then_some(out)
}

/// When not to look for running distros: until then, after this many timeouts in a row.
static LIST_PAUSE: Mutex<Option<(Instant, u32)>> = Mutex::new(None);

/// How long to leave `wsl.exe` alone after `n` listings in a row that didn't answer: from
/// a minute to an hour.
fn list_pause(n: u32) -> Duration {
    Duration::from_secs((60 << n.saturating_sub(1).min(6)).min(3600))
}

/// Names of the installed distros, or only of those running now. Starts none.
///
/// The running ones are looked up on every detection. Where `wsl.exe` doesn't answer (a PC
/// without WSL may have one that waits to install it), that is not repeated each time.
pub fn distros(running_only: bool) -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut cmd = wsl_exe();
    cmd.args(["--list", "--quiet"]);
    if !running_only {
        return output(cmd).map(|out| parse_distros(&out.stdout)).unwrap_or_default();
    }
    cmd.arg("--running");
    let pause = || LIST_PAUSE.lock().unwrap_or_else(|e| e.into_inner());
    if pause().is_some_and(|(until, _)| Instant::now() < until) {
        return Vec::new();
    }
    match crate::codex::run_with_timeout(cmd, LIST_TIMEOUT) {
        Ok(None) => {
            let mut p = pause();
            let n = p.map_or(1, |(_, n)| n + 1);
            *p = Some((Instant::now() + list_pause(n), n));
            Vec::new()
        }
        // It fails when none is running.
        Ok(Some(out)) => {
            *pause() = None;
            if out.status.success() { parse_distros(&out.stdout) } else { Vec::new() }
        }
        Err(_) => Vec::new(),
    }
}

/// One name per line, in UTF-16 or (with `WSL_UTF8=1`) UTF-8. Docker Desktop's own
/// distros are left out: nobody installs Codex there.
fn parse_distros(bytes: &[u8]) -> Vec<String> {
    let text = if bytes.contains(&0) {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
        .filter(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("docker-desktop"))
        .map(str::to_owned)
        .collect()
}

/// The Linux `codex` installed in `distro`. Starts the distro if it is stopped.
pub fn codex_path(distro: &str) -> Option<String> {
    let mut cmd = linux(distro, None, "sh");
    cmd.args(["-c", LOGIN_SCRIPT, "sh", FIND_CODEX_SCRIPT]);
    pick_linux_codex(&String::from_utf8_lossy(&output(cmd)?.stdout))
}

/// The first codex that lives in the distro. One on the Windows side would list the
/// Windows chats instead of the distro's.
fn pick_linux_codex(found: &str) -> Option<String> {
    found.lines().find_map(|line| {
        let (path, target) = line.split_once('\t')?;
        let on_windows = if target.is_empty() {
            super::super::wsl::drive_path(path).is_some()
        } else {
            target.as_bytes().get(1) == Some(&b':')
        };
        (path.starts_with('/') && !on_windows).then(|| path.to_owned())
    })
}

/// `codex` (a path from [`codex_path`]) in `cwd`; the caller adds its arguments.
pub fn codex_command(distro: &str, codex: &str, cwd: Option<&str>) -> Command {
    let mut cmd = linux(distro, cwd, "sh");
    cmd.args(["-c", LOGIN_SCRIPT, "sh", RUN_CODEX_SCRIPT, codex]);
    cmd
}

/// The distro user's home folder.
pub fn home_dir(distro: &str) -> Option<String> {
    let mut cmd = linux(distro, None, "printenv");
    cmd.arg("HOME");
    let home = String::from_utf8_lossy(&output(cmd)?.stdout).trim().to_owned();
    home.starts_with('/').then_some(home)
}

pub fn is_dir(distro: &str, path: &str) -> bool {
    let mut cmd = linux(distro, None, "test");
    cmd.args(["-d", path]);
    output(cmd).is_some()
}

/// Whether `distro` answers, starting it if it is stopped: several tries, for up to about
/// two minutes. One that is cut off goes on starting, so a later try finds it.
pub fn wait_ready(distro: &str) -> bool {
    cfg!(windows)
        && (0..6).any(|n| {
            if n > 0 {
                std::thread::sleep(Duration::from_secs(5));
            }
            is_dir(distro, "/")
        })
}

pub fn is_file(distro: &str, path: &str) -> bool {
    let mut cmd = linux(distro, None, "test");
    cmd.args(["-f", path]);
    output(cmd).is_some()
}

/// Make a folder and its parents.
pub fn create_dir_all(distro: &str, path: &str) -> bool {
    let mut cmd = linux(distro, None, "mkdir");
    cmd.args(["-p", path]);
    output(cmd).is_some()
}

/// Make one folder; false if it already exists.
pub fn create_dir(distro: &str, path: &str) -> bool {
    let mut cmd = linux(distro, None, "mkdir");
    cmd.arg(path);
    output(cmd).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn codex_runs_without_the_distros_shell_parsing_the_prompt() {
        let prompt = "use $wait-what and `whoami`\n\"quoted\" it's $(id)";
        let mut cmd = codex_command("Ubuntu", "/home/a/.local/bin/codex", Some("/home/a/app"));
        cmd.args(["queue", "--thread", "T", "--message", prompt]);
        assert_eq!(cmd.get_program(), "wsl.exe");
        let args = args(&cmd);
        assert_eq!(args[..6], ["-d", "Ubuntu", "--cd", "/home/a/app", "--exec", "sh"]);
        assert_eq!(args[6..11], ["-c", LOGIN_SCRIPT, "sh", RUN_CODEX_SCRIPT, "/home/a/.local/bin/codex"]);
        assert_eq!(args.last().unwrap(), prompt);
        assert!(!args.iter().any(|a| a == "--"));
    }

    /// What `--exec` starts, run here for real with `home` as the home folder. Its login
    /// profile sets the PATH.
    #[cfg(unix)]
    fn run_here(cmd: &Command, home: &std::path::Path, path: &str) -> Output {
        std::fs::write(home.join(".profile"), format!("PATH='{path}'\n")).unwrap();
        let args = args(cmd);
        let at = args.iter().position(|a| a == "--exec").unwrap();
        Command::new(&args[at + 1])
            .args(&args[at + 2..])
            .env("HOME", home)
            .env("OPENAI_API_KEY", "secret")
            .output()
            .unwrap()
    }

    #[cfg(unix)]
    fn executable(path: &std::path::Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_run_script_passes_a_prompt_through_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let codex = dir.path().join("my codex");
        executable(&codex, "#!/bin/sh\nprintf '%s|' \"${OPENAI_API_KEY-unset}\" \"$@\"\n");
        let prompt = "use $wait-what and `whoami`\n\"quoted\" it's $(id) \\ *";
        let mut cmd = codex_command("Ubuntu", codex.to_str().unwrap(), None);
        cmd.args(["queue", "--message", prompt]);
        let out = run_here(&cmd, dir.path(), "/usr/bin:/bin");
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("unset|queue|--message|{prompt}|"));
    }

    #[cfg(unix)]
    #[test]
    fn the_find_script_skips_the_windows_codex() {
        let dir = tempfile::tempdir().unwrap();
        let (win, linux_dir, tools) = (dir.path().join("win bin"), dir.path().join("linux"), dir.path().join("tools"));
        executable(&win.join("codex"), "#!/bin/sh\n");
        executable(&linux_dir.join("codex"), "#!/bin/sh\n");
        executable(
            &tools.join("wslpath"),
            "#!/bin/sh\ncase \"$2\" in *'win bin'*) echo 'C:\\bin\\codex';; *) echo '\\\\wsl.localhost\\Ubuntu\\codex';; esac\n",
        );
        let path = format!("{}:{}:{}:/usr/bin:/bin", win.display(), linux_dir.display(), tools.display());
        let mut cmd = linux("Ubuntu", None, "sh");
        cmd.args(["-c", LOGIN_SCRIPT, "sh", FIND_CODEX_SCRIPT]);
        let out = run_here(&cmd, dir.path(), &path);
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert_eq!(pick_linux_codex(&text), Some(linux_dir.join("codex").to_string_lossy().into_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn an_npm_codex_off_the_login_path_is_found_and_runs_with_its_own_node() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join(".nvm/versions/node/v24.1.0/bin");
        executable(&bin.join("codex"), "#!/usr/bin/env node\n");
        executable(&bin.join("node"), "#!/bin/sh\necho \"node ran $2\"\n");
        let mut find = linux("Ubuntu", None, "sh");
        find.args(["-c", LOGIN_SCRIPT, "sh", FIND_CODEX_SCRIPT]);
        let out = run_here(&find, dir.path(), "/usr/bin:/bin");
        let codex = pick_linux_codex(&String::from_utf8_lossy(&out.stdout)).unwrap();
        assert_eq!(codex, bin.join("codex").to_string_lossy());
        let mut run = codex_command("Ubuntu", &codex, None);
        run.arg("--version");
        let out = run_here(&run, dir.path(), "/usr/bin:/bin");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "node ran --version\n");
    }

    #[test]
    fn picks_no_codex_when_only_windows_has_one() {
        assert_eq!(pick_linux_codex("/mnt/c/Users/a/bin/codex\tC:\\Users\\a\\bin\\codex\n"), None);
        // No answer from wslpath: go by the usual mount folder.
        assert_eq!(pick_linux_codex("/mnt/c/Users/a/bin/codex\t\n/usr/bin/codex\t\n").as_deref(), Some("/usr/bin/codex"));
        // Text a login profile prints is ignored.
        assert_eq!(pick_linux_codex("Welcome!\n"), None);
    }

    #[test]
    fn a_wsl_that_does_not_answer_is_asked_less_and_less() {
        let mins: Vec<u64> = [1, 2, 3, 7, 40].map(|n| list_pause(n).as_secs() / 60).to_vec();
        assert_eq!(mins, [1, 2, 4, 60, 60]);
    }

    #[test]
    fn reads_the_distro_list_in_either_encoding() {
        let list = "Ubuntu\r\ndocker-desktop\r\nUbuntu-24.04\r\n";
        let wide: Vec<u8> = list.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(parse_distros(&wide), ["Ubuntu", "Ubuntu-24.04"]);
        assert_eq!(parse_distros(list.as_bytes()), ["Ubuntu", "Ubuntu-24.04"]);
        assert!(parse_distros(b"").is_empty());
    }
}
