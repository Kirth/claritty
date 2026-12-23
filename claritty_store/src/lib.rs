//! Persistent, searchable command history for Claritty.
//!
//! Finished commands arrive as [`claritty_core::CommandRecord`]s. [`Recorder`] redacts secrets,
//! adds git context and writes them to a SQLite database on a background thread; [`Store`] reads
//! them back with [`Query`].
//!
//! Search over the command line uses an FTS5 index with the trigram tokenizer (substring match,
//! case insensitive; terms shorter than three characters fall back to `LIKE`). Output text is
//! stored but not indexed.

mod config;
mod error;
mod git;
mod query;
mod recorder;
mod redact;
mod store;

pub use config::{StoreConfig, default_db_path};
pub use error::{Result, StoreError};
pub use git::{GitContext, git_context};
pub use query::{CommandSummary, CwdFilter, ExitFilter, Query, StoredCommand};
pub use recorder::{Recorder, RecorderHandle, local_hostname, new_session_id, same_host};
pub use redact::{REDACTED, Redactor};
pub use store::{NewCommand, SCHEMA_VERSION, Store};

#[cfg(test)]
mod tests;
