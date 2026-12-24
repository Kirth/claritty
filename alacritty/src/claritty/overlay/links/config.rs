//! `[links]` config section.

use std::time::Duration;

use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;

use crate::config::ModsWrapper;

/// Mouse button that opens the menu of a link.
#[derive(ConfigDeserialize, Serialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuButton {
    /// Double clicks with the left button do what is first in the menu.
    #[default]
    Right,
    /// With a single click. Double clicks select text.
    Left,
}

/// Clickable paths in the output of commands.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Links {
    /// Make existing paths clickable.
    pub enabled: bool,

    /// Modifiers that have to be held for paths to become links.
    #[serde(skip_serializing)]
    pub mods: ModsWrapper,

    /// Mouse button that opens the menu.
    pub menu_button: MenuButton,

    /// Run `cd` and `ls` for directories instead of only putting them at the prompt.
    pub execute: bool,

    /// Editor command, or a template with `{path}`, `{line}` and `{column}`.
    pub editor: Option<String>,

    /// Use what is known about the output of specific commands.
    pub helpers: bool,

    /// Show a card with details while the pointer rests on a path.
    pub hover_card: bool,

    /// Milliseconds before the card shows.
    pub hover_delay: u64,

    /// Links in the output of shells on other machines.
    pub remote: bool,
}

impl Links {
    /// Time the pointer has to rest on a path before the card shows, at most a minute.
    pub fn hover_delay(&self) -> Duration {
        Duration::from_millis(self.hover_delay.min(60_000))
    }
}

impl Default for Links {
    fn default() -> Self {
        Self {
            enabled: true,
            mods: Default::default(),
            menu_button: Default::default(),
            execute: true,
            editor: None,
            helpers: true,
            hover_card: true,
            hover_delay: 350,
            remote: true,
        }
    }
}
