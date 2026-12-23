use std::fmt::{self, Display, Formatter};
use std::io;

/// Everything that can go wrong in the store.
#[derive(Debug)]
pub enum StoreError {
    /// SQLite reported an error.
    Sqlite(rusqlite::Error),

    /// Creating the database directory or file failed.
    Io(io::Error),

    /// The database was written by a newer Claritty.
    SchemaTooNew { found: i64, supported: i64 },

    /// A read-only open found a database that was never initialised or is out of date. Start
    /// Claritty once so it can migrate the database.
    SchemaNotCurrent { found: i64, expected: i64 },

    /// A user supplied redaction pattern is not a valid regular expression.
    Pattern(regex::Error),

    /// The operation needs a writable store.
    ReadOnly,

    /// The recorder thread is gone.
    Disconnected,
}

pub type Result<T> = std::result::Result<T, StoreError>;

impl Display for StoreError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(err) => write!(f, "database error: {err}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::SchemaTooNew { found, supported } => write!(
                f,
                "history database has schema version {found}, this build supports up to \
                 {supported}"
            ),
            Self::SchemaNotCurrent { found, expected } => write!(
                f,
                "history database has schema version {found}, expected {expected}; start \
                 Claritty once to migrate it"
            ),
            Self::Pattern(err) => write!(f, "invalid redaction pattern: {err}"),
            Self::ReadOnly => write!(f, "history database is opened read-only"),
            Self::Disconnected => write!(f, "history recorder is not running"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Pattern(err) => Some(err),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err)
    }
}

impl From<io::Error> for StoreError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<regex::Error> for StoreError {
    fn from(err: regex::Error) -> Self {
        Self::Pattern(err)
    }
}
