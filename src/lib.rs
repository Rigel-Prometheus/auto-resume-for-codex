//! auto-resume core library.
//!
//! Queue-only: prompts are delivered with `codex queue`; Codex is otherwise read
//! only through `codex app-server`. All OS-specific code is in [`platform`].
//! [`detection`] (session recognition) and [`service`] are shared by the CLI, the
//! temporary `m1b-detect` test tool, and the GUI.

pub mod codex;
pub mod detection;
pub mod gate;
pub mod model;
pub mod paths;
pub mod platform;
pub mod scheduler;
pub mod service;
pub mod store;
