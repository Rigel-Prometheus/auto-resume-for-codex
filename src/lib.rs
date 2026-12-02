//! auto-resume core library.
//!
//! Existing sessions accept queue insertions. Explicit new-session schedules start
//! a fresh turn through the public app-server. OS-specific code is in [`platform`].
//! [`detection`] (name matching), [`header`] (open-chat detection routes) and [`service`] are shared by the CLI, the
//! temporary `m1b-detect` test tool, and the GUI.

pub mod attach;
pub mod codex;
pub mod detection;
pub mod gate;
pub mod header;
pub mod model;
pub mod paths;
pub mod platform;
pub mod scheduler;
pub mod service;
pub mod store;

/// The version to show people. A CI build of a branch other than `main` (a test
/// build) adds its commit, so a tester can tell it from the release it replaces.
pub fn version_label() -> String {
    let version = env!("CARGO_PKG_VERSION");
    match (option_env!("GITHUB_REF_NAME"), option_env!("GITHUB_REF_TYPE"), option_env!("GITHUB_SHA")) {
        (Some(r), Some("branch"), Some(sha)) if r != "main" && sha.len() >= 7 => {
            format!("{version} (test build {})", &sha[..7])
        }
        _ => version.to_string(),
    }
}
