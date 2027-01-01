//! Persistent, searchable command history for Claritty.
//!
//! Finished commands arrive as [`claritty_core::CommandRecord`]s. [`Recorder`] redacts secrets,
//! adds git context and writes them to a SQLite database on a background thread; [`Store`] reads
//! them back with a [`Query`], usually made from what somebody typed by [`parse`].
//!
//! Search uses FTS5 indexes with the trigram tokenizer over the command lines and the output, see
//! `select` and `output_index`.

mod config;
mod error;
mod flags;
mod git;
mod output_index;
mod pattern;
mod query;
mod recorder;
mod redact;
mod scopes;
mod search;
mod seen;
mod select;
mod store;

pub use config::{StoreConfig, default_db_path};
pub use error::{Result, StoreError};
pub use flags::CommandFlag;
pub use git::{GitContext, git_context};
pub use output_index::OutputIndex;
pub use pattern::{Highlighter, Pattern};
pub use query::{
    BranchFilter, CommandSummary, Comparison, CwdFilter, CwdGlob, DurationFilter, ExitFilter,
    Found, HostFilter, Query, SearchNote, StoredCommand, TimeRange, Values,
};
pub use recorder::{Recorder, RecorderHandle, local_hostname, new_session_id, same_host};
pub use redact::{REDACTED, Redactor};
pub use scopes::scope_to_json;
pub use search::{
    Context, Diagnostic, Key, Parsed, Token, TokenKind, TokenState, parse, quoted, set_filter,
};
pub use store::{NewCommand, SCHEMA_VERSION, Store};

#[cfg(test)]
mod tests;
