//! `[links]` config section.

use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;

use crate::config::ModsWrapper;

/// Clickable paths in the output of commands.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Links {
    /// Make existing paths clickable.
    pub enabled: bool,

    /// Modifiers that have to be held for paths to become links.
    #[serde(skip_serializing)]
    pub mods: ModsWrapper,

    /// Editor command, or a template with `{path}`, `{line}` and `{column}`.
    pub editor: Option<String>,
}

impl Default for Links {
    fn default() -> Self {
        Self { enabled: true, mods: Default::default(), editor: None }
    }
}
