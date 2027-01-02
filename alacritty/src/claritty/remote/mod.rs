//! Files on other machines: looking at them, and editing them here.
//!
//! See `docs/remote-files.md`.

use std::sync::Arc;

pub mod agent;
pub mod channel;
pub mod container;
pub mod diff;
pub mod files;
pub mod look;
pub mod route;
pub mod session;
pub mod transport;

#[cfg(all(test, unix))]
pub mod tests;

/// Causes a frame, from any thread.
pub type Wake = Arc<dyn Fn() + Send + Sync>;
