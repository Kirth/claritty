use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use claritty_core::{BlockId, CommandFlags, ScopeKind, ScopeLevel};

use crate::flags::CommandFlag;
use crate::pattern::Pattern;

/// Conditions on one property of a command.
///
/// It has to match one of the included values, if there are any, and none of the excluded ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values<T> {
    pub include: Vec<T>,
    pub exclude: Vec<T>,
}

impl<T> Default for Values<T> {
    fn default() -> Self {
        Self { include: Vec::new(), exclude: Vec::new() }
    }
}

impl<T> Values<T> {
    /// Only this value.
    pub fn only(value: T) -> Self {
        Self { include: vec![value], exclude: Vec::new() }
    }

    /// Whether there is no condition.
    pub fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }

    pub(crate) fn try_map<U, E>(
        &self,
        mut f: impl FnMut(&T) -> Result<U, E>,
    ) -> Result<Values<U>, E> {
        Ok(Values {
            include: self.include.iter().map(&mut f).collect::<Result<_, _>>()?,
            exclude: self.exclude.iter().map(&mut f).collect::<Result<_, _>>()?,
        })
    }
}

/// How to compare the working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CwdFilter {
    /// Exactly this directory.
    Exact(PathBuf),

    /// This directory and everything below it.
    Prefix(PathBuf),

    /// Directories matching a pattern.
    Glob(CwdGlob),
}

/// Pattern for directories, made by [`crate::parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CwdGlob {
    /// The pattern as it was written.
    pub(crate) source: String,

    /// Regular expression for the whole path.
    pub(crate) regex: String,
}

/// How to compare the host name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostFilter {
    /// This machine, see [`crate::same_host`].
    Same(String),

    /// The name with or without its domain. Without, if the pattern has no dot.
    Like(Pattern),
}

/// How to compare the git branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchFilter {
    Is(String),
    Like(Pattern),
}

/// Filter on the exit status. Commands without a recorded status match none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitFilter {
    Failed,
    Succeeded,
    Compare(Comparison, i64),
}

/// Filter on how long a command ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationFilter {
    pub comparison: Comparison,
    pub duration: Duration,
}

/// Filter on when a command started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    pub from: SystemTime,
    /// The first moment after the range, `None` if it has no end.
    pub to: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Less,
    LessOrEqual,
    Equal,
    GreaterOrEqual,
    Greater,
}

impl Comparison {
    /// The operator, the same in SQL and in the search language.
    pub(crate) fn operator(self) -> &'static str {
        match self {
            Self::Less => "<",
            Self::LessOrEqual => "<=",
            Self::Equal => "=",
            Self::GreaterOrEqual => ">=",
            Self::Greater => ">",
        }
    }
}

/// Search over the recorded commands. Everything set narrows the result; the default query matches
/// everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Patterns which must all occur in the command line.
    pub words: Vec<Pattern>,

    /// Patterns none of which may occur in the command line.
    pub without: Vec<Pattern>,

    pub cwd: Values<CwdFilter>,
    pub host: Values<HostFilter>,
    pub branch: Values<BranchFilter>,
    pub exit: Values<ExitFilter>,

    /// Kinds of scopes around the command.
    pub scope: Values<ScopeKind>,

    /// Hosts on the way to the one the command ran on.
    pub via: Values<Pattern>,

    /// User of the innermost scope.
    pub user: Values<Pattern>,

    /// Whether it ran in production, and the like.
    pub flag: Values<CommandFlag>,

    /// Commands that started within a time.
    pub time: Values<TimeRange>,

    /// Commands that started at or after a time.
    pub since: Values<SystemTime>,

    /// Commands that started before a time.
    pub before: Values<SystemTime>,

    pub took: Values<DurationFilter>,

    /// Patterns in a line of the recorded output.
    pub output: Values<Pattern>,

    /// Maximum number of results, `None` for all.
    pub limit: Option<usize>,

    pub offset: usize,
}

impl Query {
    /// The conditions in words, for people who wonder what their search means.
    pub fn describe(&self, format_time: impl Fn(SystemTime) -> String) -> Vec<String> {
        fn values<T>(
            lines: &mut Vec<String>,
            what: &str,
            values: &Values<T>,
            f: impl Fn(&T) -> String,
        ) {
            if !values.include.is_empty() {
                let list: Vec<_> = values.include.iter().map(&f).collect();
                lines.push(format!("{what} {}", list.join(" or ")));
            }
            for value in &values.exclude {
                lines.push(format!("not: {what} {}", f(value)));
            }
        }

        let mut lines = Vec::new();
        lines.extend(self.words.iter().map(|word| format!("command matches {word}")));
        lines.extend(self.without.iter().map(|word| format!("not: command matches {word}")));
        values(&mut lines, "directory", &self.cwd, |filter| match filter {
            CwdFilter::Exact(path) => format!("is {}", path.display()),
            CwdFilter::Prefix(path) => format!("is or is below {}", path.display()),
            CwdFilter::Glob(glob) => format!("matches {}", glob.source),
        });
        values(&mut lines, "host", &self.host, |filter| match filter {
            HostFilter::Same(host) => format!("is {host}"),
            HostFilter::Like(pattern) => format!("matches {pattern}"),
        });
        values(&mut lines, "branch", &self.branch, |filter| match filter {
            BranchFilter::Is(branch) => format!("is {branch}"),
            BranchFilter::Like(pattern) => format!("matches {pattern}"),
        });
        values(&mut lines, "exit status", &self.exit, |filter| match filter {
            ExitFilter::Failed => "is not 0".into(),
            ExitFilter::Succeeded => "is 0".into(),
            ExitFilter::Compare(comparison, status) => {
                format!("{} {status}", comparison.operator())
            },
        });
        values(&mut lines, "scope is", &self.scope, |kind| kind.name().into());
        values(&mut lines, "connected through host", &self.via, |name| format!("matching {name}"));
        values(&mut lines, "user of the scope matches", &self.user, Pattern::to_string);
        values(&mut lines, "command", &self.flag, |flag| match flag {
            CommandFlag::Production => "ran in production".into(),
            CommandFlag::Confirmed => "was risky and confirmed".into(),
            CommandFlag::Unguarded => "was risky and ran without a question".into(),
            CommandFlag::Uncertain => "ran in a scope that is uncertain".into(),
        });
        values(&mut lines, "started", &self.time, |TimeRange { from, to }| match to {
            Some(to) => format!("from {} until {}", format_time(*from), format_time(*to)),
            None => format!("at or after {}", format_time(*from)),
        });
        values(&mut lines, "started at or after", &self.since, |time| format_time(*time));
        values(&mut lines, "started before", &self.before, |time| format_time(*time));
        values(&mut lines, "duration", &self.took, |filter| {
            format!("{} {:?}", filter.comparison.operator(), filter.duration)
        });
        values(&mut lines, "output matches", &self.output, Pattern::to_string);
        lines
    }
}

/// Results of a search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// Newest first.
    pub rows: Vec<CommandSummary>,

    /// Why some matches may be missing.
    pub note: Option<SearchNote>,
}

/// Limits of a search for output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchNote {
    /// Output recorded by an earlier version is still being added to the index.
    Indexing { percent: u8 },

    /// There is no index. Only this many commands were searched.
    NotIndexed { searched: usize },

    /// The text is too short for the index. Only this many commands were searched.
    TooShort { searched: usize },

    /// The index is not precise enough. Only the output of this many commands was compared.
    Checked { searched: usize },
}

impl fmt::Display for SearchNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Indexing { percent } => write!(f, "indexing output… {percent}%"),
            Self::NotIndexed { searched } => {
                write!(f, "output is not indexed, searching the newest {searched} commands only")
            },
            Self::TooShort { searched } => write!(
                f,
                "out: needs three characters for the index, searching the newest {searched} \
                 commands only"
            ),
            Self::Checked { searched } => {
                write!(f, "very common output, compared the newest {searched} candidates only")
            },
        }
    }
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

    /// The scopes the command ran in, the outermost one first. Empty for the first shell.
    pub scopes: Arc<[ScopeLevel]>,

    /// Whether it ran in production, and was confirmed.
    pub flags: CommandFlags,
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
