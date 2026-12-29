//! `[completion]` config section.

use std::time::Duration;

use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;

/// Lists of what can be typed next.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// Show files and directories while a path is typed at a prompt.
    pub paths: bool,

    /// Milliseconds without typing before the list opens.
    pub delay: u64,

    /// Most rows to show at the same time.
    pub max_rows: usize,
}

impl Completion {
    /// Time without typing before the list opens, at most a minute.
    pub fn delay(&self) -> Duration {
        Duration::from_millis(self.delay.min(60_000))
    }

    /// Rows to show, at least one.
    pub fn max_rows(&self) -> usize {
        self.max_rows.clamp(1, 50)
    }
}

impl Default for Completion {
    fn default() -> Self {
        Self { paths: true, delay: 100, max_rows: 8 }
    }
}
