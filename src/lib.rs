//! auto-resume core library.
//!
//! The shipped binary is queue-only. M1b adds session recognition here so the
//! temporary CLI wrapper (and later the GUI) can use the same code.

pub mod codex;
pub mod detection;
pub mod gate;
pub mod model;
pub mod paths;
pub mod platform;
pub mod scheduler;
pub mod service;
pub mod store;
