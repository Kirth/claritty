use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use claritty_core::BlockId;

/// How to compare the working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CwdFilter {
    /// Exactly this directory.
    Exact(PathBuf),

    /// This directory and everything below it.
    Prefix(PathBuf),
}

/// Filter on the exit status. Commands without a recorded status match neither `Failed` nor
/// `Succeeded`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExitFilter {
    #[default]
    Any,
    Failed,
    Succeeded,
}

/// Search over the recorded commands. Every set field narrows the result; the default query
/// matches everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Whitespace separated terms, each of which must occur in the command line (case
    /// insensitive substring match).
    pub text: Option<String>,

    pub cwd: Option<CwdFilter>,

    /// Exact host name.
    pub host: Option<String>,

    pub exit: ExitFilter,

    /// Exact git branch name.
    pub branch: Option<String>,

    /// Commands that started at or after this time.
    pub since: Option<SystemTime>,

    /// Commands that started before this time.
    pub until: Option<SystemTime>,

    /// Maximum number of results, `None` for all.
    pub limit: Option<usize>,

    pub offset: usize,
}

/// A recorded command without its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSummary {
    /// Row id, stable for the life of the database.
    pub id: i64,

    /// Terminal session that ran the command.
    pub session_id: String,

    /// Block within that session.
    pub block: BlockId,

    pub command: String,
    pub cwd: Option<PathBuf>,
    pub host: Option<String>,
    pub git_branch: Option<String>,
    pub git_commit: Option<String>,
    pub exit_code: Option<i32>,
    pub started_at: SystemTime,
    pub duration: Duration,

    /// Bytes of output that were dropped because it was too large.
    pub output_truncated_bytes: u64,

    /// Lines the command printed.
    pub total_lines: u64,
}

impl CommandSummary {
    /// Start time as Unix milliseconds.
    pub fn started_at_ms(&self) -> i64 {
        to_millis(self.started_at)
    }
}

/// A recorded command with its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCommand {
    pub summary: CommandSummary,
    pub output: String,
}

pub(crate) fn to_millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

pub(crate) fn from_millis(millis: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(millis.max(0) as u64)
}
