use std::path::{Path, PathBuf};
use std::time::Duration;

/// Settings of the history store.
///
/// A plain struct: the UI crate maps its own configuration onto it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    /// Record commands at all.
    pub enabled: bool,

    /// Database location, [`default_db_path`] when `None`.
    pub path: Option<PathBuf>,

    /// Delete commands older than this. `None` keeps them forever.
    pub max_age: Option<Duration>,

    /// Keep at most this many commands, the newest. `None` for no limit.
    pub max_rows: Option<usize>,

    /// Do not record commands whose line starts with a space (the shell convention for "keep this
    /// out of my history").
    pub ignore_space_prefix: bool,

    /// Extra regular expressions. Every match in a command line or in output is replaced with
    /// `[REDACTED]`, on top of the default rules.
    pub redact: Vec<String>,

    /// Keep an index over the output, which makes searching it fast and the database larger.
    pub index_output: bool,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            path: None,
            max_age: Some(Duration::from_secs(365 * 24 * 60 * 60)),
            max_rows: Some(200_000),
            ignore_space_prefix: true,
            redact: Vec::new(),
            index_output: true,
        }
    }
}

impl StoreConfig {
    /// The database path with the default applied.
    pub fn resolved_path(&self) -> PathBuf {
        self.path.clone().unwrap_or_else(default_db_path)
    }
}

/// `$XDG_STATE_HOME/claritty/history.db`, falling back to `~/.local/state/claritty/history.db`.
pub fn default_db_path() -> PathBuf {
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| Path::new(&home).join(".local/state"))
        })
        .unwrap_or_else(|| PathBuf::from(".local/state"));
    state_home.join("claritty").join("history.db")
}
