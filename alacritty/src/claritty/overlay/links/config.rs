//! `[links]` config section.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use log::warn;
use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;
use claritty_core::production::Rules;

use crate::claritty::remote::files::{Settings, split_words};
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

    /// Look at files on other machines, and open them, over a connection of its own.
    ///
    /// Only for `ssh` without a password. It is made when it is needed the first time.
    pub remote_files: bool,

    /// Time without use after which that connection is closed, like `90s`, `10m` or `1h`.
    pub remote_idle: String,

    /// Largest file that is fetched, like `500KB`, `50MB` or `1GB`.
    pub remote_max_size: String,

    /// What opens fetched files: `default` for the application of the desktop, or a command in which
    /// `{file}`, `{host}`, `{user}`, `{path}` and `{line}` are replaced.
    pub remote_open: String,

    /// Directory for downloads, `~/Downloads` without it.
    pub download_dir: Option<PathBuf>,

    /// Commands that are `kubectl` as well, if the shell does not say what an alias stands for.
    pub kubectl_names: Vec<String>,

    /// Mark states that need attention, and count them next to the command.
    pub kubectl_marks: bool,

    /// Restarts of a pod from which on they are marked, 0 for never.
    pub kubectl_restarts: u32,

    /// Run `kubectl get` for the resource the pointer rests on.
    pub kubectl_live: bool,

    /// Seconds for which its answer is used.
    pub kubectl_cache: u64,
}

impl Links {
    /// Time the pointer has to rest on a path before the card shows, at most a minute.
    pub fn hover_delay(&self) -> Duration {
        Duration::from_millis(self.hover_delay.min(60_000))
    }

    /// Settings for files on other machines.
    pub fn remote_settings(&self, rules: Arc<Rules>, home: Option<&Path>) -> Settings {
        let default = Self::default();
        let idle = parse_duration(&self.remote_idle).unwrap_or_else(|| {
            warn!("Not a time in links.remote_idle: {:?}", self.remote_idle);
            parse_duration(&default.remote_idle).unwrap_or_default()
        });
        let max_size = parse_size(&self.remote_max_size).unwrap_or_else(|| {
            warn!("Not a size in links.remote_max_size: {:?}", self.remote_max_size);
            parse_size(&default.remote_max_size).unwrap_or_default()
        });
        let open = Some(self.remote_open.trim()).filter(|open| !matches!(*open, "" | "default"));
        let words = open.and_then(split_words);
        if open.is_some() && words.is_none() {
            warn!("Not a command in links.remote_open: {:?}", self.remote_open);
        }
        let in_home = |path: &PathBuf| match (path.strip_prefix("~"), home) {
            (Ok(rest), Some(home)) => home.join(rest),
            _ => path.clone(),
        };
        let downloads = self.download_dir.as_ref().map(in_home);
        let downloads = downloads.or_else(|| Some(home?.join("Downloads")));
        Settings {
            is_enabled: self.enabled && self.remote && self.remote_files,
            idle,
            max_size,
            open: words,
            download_dir: downloads.filter(|path| path.is_absolute()),
            rules,
        }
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
            remote_files: true,
            remote_idle: "10m".into(),
            remote_max_size: "50MB".into(),
            remote_open: "default".into(),
            download_dir: None,
            kubectl_names: ["k", "ku", "kubecolor", "oc"].map(Into::into).into(),
            kubectl_marks: true,
            kubectl_restarts: 5,
            kubectl_live: true,
            kubectl_cache: 6,
        }
    }
}

/// A number and what comes after it.
fn parse_quantity(text: &str) -> Option<(f64, String)> {
    let text = text.trim();
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let number: f64 = text[..end].parse().ok()?;
    Some((number, text[end..].trim().to_ascii_lowercase()))
}

fn parse_duration(text: &str) -> Option<Duration> {
    let (number, unit) = parse_quantity(text)?;
    let seconds = match unit.as_str() {
        "" | "s" => 1.,
        "m" | "min" => 60.,
        "h" => 3600.,
        _ => return None,
    };
    Duration::try_from_secs_f64((number * seconds).min(7. * 86400.)).ok()
}

fn parse_size(text: &str) -> Option<u64> {
    let (number, unit) = parse_quantity(text)?;
    let factor: u64 = match unit.trim_end_matches('b').trim_end_matches('i') {
        "" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        _ => return None,
    };
    // Editing keeps a file in memory.
    Some(((number * factor as f64) as u64).min(4 << 30))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantities() {
        let seconds = |text| parse_duration(text).map(|time| time.as_secs());
        assert_eq!([seconds("10m"), seconds("90"), seconds("1.5 h")], [600, 90, 5400].map(Some));
        assert_eq!([seconds(""), seconds("x"), seconds("5 days")], [None; 3]);
        let sizes = ["50MB", "1 GiB", "10k", "7"].map(parse_size);
        assert_eq!(sizes, [50 << 20, 1 << 30, 10 << 10, 7].map(Some));
        assert_eq!([parse_size("MB"), parse_size("1TB")], [None; 2]);
    }

    #[test]
    fn remote_settings() {
        let home = Path::new("/home/me");
        let settings = |links: &Links| links.remote_settings(Arc::default(), Some(home));
        let default = settings(&Links::default());
        assert!(default.is_enabled && default.open.is_none());
        assert_eq!(default.download_dir.as_deref(), Some(Path::new("/home/me/Downloads")));
        let links = Links {
            remote_open: "edit '{file} x' +{line}".into(),
            download_dir: Some("~/in".into()),
            remote_idle: "soon".into(),
            ..Links::default()
        };
        let settings = settings(&links);
        assert_eq!(settings.open.unwrap(), ["edit", "{file} x", "+{line}"]);
        assert_eq!(settings.download_dir.as_deref(), Some(Path::new("/home/me/in")));
        assert_eq!(settings.idle, default.idle);
    }
}
