use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use claritty_core::BlockId;
use rusqlite::types::Value;
use rusqlite::vtab::array;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};

use crate::error::{Result, StoreError};
use crate::flags;
use crate::git::GitContext;
use crate::output_index;
use crate::query::{CommandSummary, StoredCommand, from_millis, to_millis};
use crate::recorder::same_host;
use crate::scopes;
use claritty_core::CommandRecord;

/// A command ready to be stored.
#[derive(Debug, Clone)]
pub struct NewCommand {
    pub record: CommandRecord,

    /// Identifier of the terminal session.
    pub session_id: String,

    /// Repository state. When `None` the recorder looks it up from the working directory.
    pub git: Option<GitContext>,
}

/// Schema migrations. Entry `n` upgrades `user_version` from `n` to `n + 1`.
pub(crate) const MIGRATIONS: &[&str] = &[
    COMMANDS,
    output_index::MIGRATION,
    scopes::MIGRATION,
    scopes::CHAINS_MIGRATION,
    flags::MIGRATION,
];

/// First version of the schema.
pub(crate) const COMMANDS: &str = r#"
CREATE TABLE commands (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    block_id INTEGER NOT NULL,
    command TEXT NOT NULL,
    cwd TEXT,
    host TEXT,
    git_branch TEXT,
    git_commit TEXT,
    exit_code INTEGER,
    started_at INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    output TEXT NOT NULL DEFAULT '',
    output_truncated_bytes INTEGER NOT NULL DEFAULT 0,
    total_lines INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX commands_started_at ON commands (started_at);
CREATE INDEX commands_cwd ON commands (cwd, started_at);
CREATE INDEX commands_host ON commands (host, started_at);
CREATE INDEX commands_branch ON commands (git_branch, started_at);
CREATE INDEX commands_exit ON commands (exit_code, started_at);
CREATE INDEX commands_session ON commands (session_id, block_id);
CREATE INDEX commands_same_run ON commands (command, cwd, started_at);

-- Substring search over command lines. The trigram tokenizer needs at least three characters per
-- term; shorter terms are matched with LIKE.
CREATE VIRTUAL TABLE commands_fts USING fts5(
    command, content='commands', content_rowid='id', tokenize='trigram'
);
CREATE TRIGGER commands_fts_insert AFTER INSERT ON commands BEGIN
    INSERT INTO commands_fts (rowid, command) VALUES (new.id, new.command);
END;
CREATE TRIGGER commands_fts_delete AFTER DELETE ON commands BEGIN
    INSERT INTO commands_fts (commands_fts, rowid, command) VALUES ('delete', old.id, old.command);
END;
"#;

/// Schema version this build writes.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// Oldest schema version that can be read without migrating it: only the index over the output and
/// the scopes and flags are missing.
const MIN_READABLE_VERSION: i64 = 1;

/// Commands deleted in one transaction, so others do not wait for the database for long.
const DELETE_BATCH: usize = 500;

/// The same if their output has to be removed from the index, which takes about 20 ms each.
const INDEXED_DELETE_BATCH: usize = 20;

/// Indexing the output of a command is this many times faster than removing it from the index.
const REINDEX_FACTOR: usize = 64;

/// Pages returned to the file system in one transaction.
const VACUUM_BATCH: u32 = 1000;

/// Runs of a command to look at for [`Store::recent_durations`].
const MAX_RECENT_RUNS: i64 = 1000;

/// Served by the index `commands_same_run`, which has them in this order.
pub(crate) const RECENT_RUNS: &str = "SELECT exit_code, host, duration_ms FROM commands WHERE \
                                      command = ?1 AND cwd = ?2 ORDER BY started_at DESC, id DESC \
                                      LIMIT ?3";

const SUMMARY_COLUMNS: &str = "id, session_id, block_id, command, cwd, host, git_branch, \
                               git_commit, exit_code, started_at, duration_ms, \
                               output_truncated_bytes, total_lines";

/// Handle on the history database.
///
/// A `Store` wraps one SQLite connection: it is `Send` but not `Sync`. Threads that need the
/// database open their own (WAL mode lets readers run while the recorder writes), and so can
/// other processes.
pub struct Store {
    pub(crate) conn: Connection,
    path: PathBuf,
    read_only: bool,
    /// The database is known to have scopes, see [`Self::has_scopes`].
    has_scopes: Cell<bool>,
    /// The same for flags.
    has_flags: Cell<bool>,
    /// Bytes of output to index in the next batch.
    pub(crate) index_bytes: usize,
}

impl Store {
    /// Open the database for reading and writing, creating and migrating it when needed.
    ///
    /// The directory (if it has to be created) gets mode 0700 and the file 0600 before SQLite
    /// writes anything to it.
    pub fn open(path: &Path) -> Result<Self> {
        prepare_file(path)?;
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // Only has an effect on a database that is still empty.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // Deleted text (possibly a secret that slipped through) must not linger in free pages.
        conn.pragma_update(None, "secure_delete", "ON")?;

        array::load_module(&conn)?;

        let mut store = Self {
            conn,
            path: path.to_owned(),
            read_only: false,
            has_scopes: Cell::new(true),
            has_flags: Cell::new(true),
            index_bytes: output_index::FIRST_BATCH_BYTES,
        };
        store.migrate()?;
        restrict_sidecars(path);
        Ok(store)
    }

    /// Open an existing database for reading only. Never creates or migrates.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let version = user_version(&conn)?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::SchemaTooNew { found: version, supported: SCHEMA_VERSION });
        }
        if version < MIN_READABLE_VERSION {
            return Err(StoreError::SchemaNotCurrent { found: version, expected: SCHEMA_VERSION });
        }
        array::load_module(&conn)?;
        Ok(Self {
            conn,
            path: path.to_owned(),
            read_only: true,
            has_scopes: Cell::new(false),
            has_flags: Cell::new(false),
            index_bytes: 0,
        })
    }

    /// Location of the database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn migrate(&mut self) -> Result<()> {
        if user_version(&self.conn)? > SCHEMA_VERSION {
            let found = user_version(&self.conn)?;
            return Err(StoreError::SchemaTooNew { found, supported: SCHEMA_VERSION });
        }

        scopes::register_functions(&self.conn)?;
        loop {
            // Take the write lock first, so two processes opening a fresh database do not both
            // run the same migration.
            let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let version = user_version(&tx)?;
            if version > SCHEMA_VERSION {
                return Err(StoreError::SchemaTooNew { found: version, supported: SCHEMA_VERSION });
            }
            let Some(sql) = MIGRATIONS.get(version as usize) else { return Ok(()) };
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version + 1)?;
            tx.commit()?;
        }
    }

    pub(crate) fn require_writable(&self) -> Result<()> {
        if self.read_only { Err(StoreError::ReadOnly) } else { Ok(()) }
    }

    // ---------------------------------------------------------------------------------- writing

    /// Insert one command as it is. Redaction is the caller's business, see [`crate::Recorder`].
    pub fn insert(&mut self, new: &NewCommand) -> Result<i64> {
        self.require_writable()?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = insert_row(&tx, new)?;
        tx.commit()?;
        Ok(id)
    }

    /// Insert many commands in one transaction. A command that fails to insert is logged and
    /// skipped. Returns how many were stored.
    pub fn insert_batch(&mut self, batch: &[NewCommand]) -> Result<usize> {
        self.require_writable()?;
        // This reads before it writes, and others must not write in between.
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stored = 0;
        for new in batch {
            match insert_row(&tx, new) {
                Ok(_) => stored += 1,
                Err(err) => log::error!("Failed to record command: {err}"),
            }
        }
        tx.commit()?;
        Ok(stored)
    }

    /// Delete one command. Returns whether it existed.
    pub fn delete(&mut self, id: i64) -> Result<bool> {
        self.require_writable()?;
        let deleted = self.conn.execute("DELETE FROM commands WHERE id = ?1", [id])?;
        Ok(deleted > 0)
    }

    /// Delete commands that started before `before`, everything for `None` (followed by a
    /// vacuum that returns the space to the file system). Returns the number deleted.
    pub fn purge(&mut self, before: Option<SystemTime>) -> Result<usize> {
        self.require_writable()?;
        match before {
            Some(before) => {
                let expired =
                    self.ids("SELECT id FROM commands WHERE started_at < ?1", to_millis(before))?;
                self.delete_all(expired)
            },
            None => {
                let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let todo = output_index::todo_when_empty(&tx)?;
                // Nothing is in the index from here on, so the trigger has nothing to do.
                output_index::clear(&tx, i64::MAX)?;
                let deleted = tx.execute("DELETE FROM commands", [])?;
                output_index::clear(&tx, todo)?;
                tx.commit()?;
                self.conn.execute_batch("VACUUM")?;
                self.checkpoint();
                Ok(deleted)
            },
        }
    }

    /// Apply the retention limits. Returns the number of deleted commands.
    pub fn apply_retention(
        &mut self,
        max_age: Option<Duration>,
        max_rows: Option<usize>,
        now: SystemTime,
    ) -> Result<usize> {
        self.require_writable()?;
        let expired = self.expired(max_age, max_rows, now)?;
        self.delete_all(expired)
    }

    /// Commands beyond the retention limits.
    pub(crate) fn expired(
        &self,
        max_age: Option<Duration>,
        max_rows: Option<usize>,
        now: SystemTime,
    ) -> Result<Vec<i64>> {
        let mut expired = Vec::new();
        if let Some(max_age) = max_age {
            let cutoff = now.checked_sub(max_age).unwrap_or(SystemTime::UNIX_EPOCH);
            expired =
                self.ids("SELECT id FROM commands WHERE started_at < ?1", to_millis(cutoff))?;
        }
        if let Some(max_rows) = max_rows {
            expired.extend(self.ids(
                "SELECT id FROM commands ORDER BY started_at DESC, id DESC LIMIT -1 OFFSET ?1",
                i64::try_from(max_rows).unwrap_or(i64::MAX),
            )?);
            expired.sort_unstable();
            expired.dedup();
        }
        Ok(expired)
    }

    fn ids(&self, sql: &str, argument: i64) -> Result<Vec<i64>> {
        let mut statement = self.conn.prepare(sql)?;
        let ids = statement.query_map([argument], |row| row.get(0))?;
        Ok(ids.collect::<std::result::Result<_, _>>()?)
    }

    fn delete_all(&mut self, mut ids: Vec<i64>) -> Result<usize> {
        self.before_deleting(ids.len())?;
        let mut deleted = 0;
        while !ids.is_empty() {
            let start = Instant::now();
            deleted += self.delete_some(&mut ids)?;
            // Let others write to the database.
            thread::sleep(start.elapsed() / 4);
        }
        Ok(deleted)
    }

    /// Prepare for deleting `count` commands.
    ///
    /// If that is a large part of them the index over the output is emptied, and what is left is
    /// indexed again by [`Self::index_outputs`]. Removing them one by one would take longer.
    pub(crate) fn before_deleting(&mut self, count: usize) -> Result<()> {
        let left = (self.count()? as usize).saturating_sub(count);
        let indexed = output_index::indexed_above(&self.conn)?.is_some();
        if indexed && count > INDEXED_DELETE_BATCH && count.saturating_mul(REINDEX_FACTOR) > left {
            self.restart_output_index()?;
        }
        Ok(())
    }

    /// Delete a bounded number of commands and take them from the list. Returns how many of them
    /// there were. The last call returns the space to the file system.
    pub(crate) fn delete_some(&mut self, ids: &mut Vec<i64>) -> Result<usize> {
        let indexed = output_index::indexed_above(&self.conn)?;
        let is_indexed = |id: &i64| indexed.is_some_and(|above| *id > above);
        let batch = if ids.iter().any(is_indexed) { INDEXED_DELETE_BATCH } else { DELETE_BATCH };
        let batch = ids.split_off(ids.len().saturating_sub(batch));
        let batch = Rc::new(batch.into_iter().map(Value::from).collect::<Vec<_>>());
        let deleted = self.conn.execute("DELETE FROM commands WHERE id IN rarray(?1)", [batch])?;
        if ids.is_empty() {
            self.shrink()?;
        }
        Ok(deleted)
    }

    /// Give free pages back to the file system and fold the write-ahead log into the database.
    pub(crate) fn shrink(&self) -> Result<()> {
        let free = || self.conn.query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0));
        let mut left = free()?;
        while left > 0 {
            // Every step returns one page.
            let mut statement =
                self.conn.prepare(&format!("PRAGMA incremental_vacuum({VACUUM_BATCH})"))?;
            let mut rows = statement.query([])?;
            while rows.next()?.is_some() {}
            drop(rows);
            // Nothing happens in a database without `auto_vacuum`.
            let before = std::mem::replace(&mut left, free()?);
            if left >= before {
                break;
            }
        }
        self.checkpoint();
        Ok(())
    }

    fn checkpoint(&self) {
        if let Err(err) = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
            log::debug!("WAL checkpoint failed: {err}");
        }
    }

    // ---------------------------------------------------------------------------------- reading

    /// Whether scopes are stored. They are not in a database that nobody migrated yet, which another
    /// process may do at any time.
    pub(crate) fn has_scopes(&self) -> bool {
        self.has_version(&self.has_scopes, scopes::VERSION)
    }

    /// Whether flags are stored.
    pub(crate) fn has_flags(&self) -> bool {
        self.has_version(&self.has_flags, flags::VERSION)
    }

    fn has_version(&self, is_known: &Cell<bool>, version: i64) -> bool {
        if !is_known.get() {
            is_known.set(user_version(&self.conn).unwrap_or(0) >= version);
        }
        is_known.get()
    }

    /// Columns for [`summary_from_row`], of a table that is called `table`.
    pub(crate) fn summary_columns(&self, table: &str) -> String {
        let columns = SUMMARY_COLUMNS.split(", ").map(|column| format!("{table}.{column}, "));
        let scopes = if self.has_scopes() {
            format!("(SELECT chain FROM scope_chains WHERE scope_chains.id = {table}.scope_chain)")
        } else {
            "NULL".into()
        };
        let flags = if self.has_flags() { format!(", {table}.flags") } else { ", 0".into() };
        columns.chain([scopes, flags]).collect()
    }

    /// Recorded output of a command, `None` when there is no such command.
    pub fn output(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT output FROM commands WHERE id = ?1", [id], |row| row.get(0))
            .optional()?)
    }

    /// A command with its output.
    pub fn get(&self, id: i64) -> Result<Option<StoredCommand>> {
        let columns = self.summary_columns("commands");
        let sql = format!("SELECT {columns}, output FROM commands WHERE id = ?1");
        Ok(self
            .conn
            .query_row(&sql, [id], |row| {
                Ok(StoredCommand { summary: summary_from_row(row)?, output: row.get(15)? })
            })
            .optional()?)
    }

    /// Summary of one command.
    pub fn summary(&self, id: i64) -> Result<Option<CommandSummary>> {
        let columns = self.summary_columns("commands");
        let sql = format!("SELECT {columns} FROM commands WHERE id = ?1");
        Ok(self.conn.query_row(&sql, [id], summary_from_row).optional()?)
    }

    /// The most recent earlier run of the same command line in the same directory, for diffing.
    pub fn previous_run(&self, id: i64) -> Result<Option<CommandSummary>> {
        let sql = format!(
            "SELECT {} FROM commands cur JOIN commands p ON p.command = cur.command AND p.cwd IS \
             cur.cwd AND (p.started_at < cur.started_at OR (p.started_at = cur.started_at AND \
             p.id < cur.id)) WHERE cur.id = ?1 ORDER BY p.started_at DESC, p.id DESC LIMIT 1",
            self.summary_columns("p")
        );
        Ok(self.conn.query_row(&sql, [id], summary_from_row).optional()?)
    }

    /// How long the latest successful runs of exactly this command in this directory took, the
    /// newest first. They count if they ran on `host`, with or without its domain, or for `None` on
    /// an unknown one.
    ///
    /// Only looks at a bounded number of runs, so few may be found of a command that hardly ever
    /// succeeds there.
    pub fn recent_durations(
        &self,
        command: &str,
        cwd: &Path,
        host: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Duration>> {
        let mut statement = self.conn.prepare(RECENT_RUNS)?;
        let mut rows = statement.query(params![command, cwd.to_string_lossy(), MAX_RECENT_RUNS])?;
        let mut durations = Vec::new();
        while durations.len() < limit
            && let Some(row) = rows.next()?
        {
            let on_same_host = match (row.get::<_, Option<String>>(1)?.as_deref(), host) {
                (Some(a), Some(b)) => same_host(a, b),
                (a, b) => a == b,
            };
            if row.get::<_, Option<i64>>(0)? == Some(0) && on_same_host {
                let millis = row.get::<_, i64>(2)?;
                durations.push(Duration::from_millis(u64::try_from(millis).unwrap_or(0)));
            }
        }
        Ok(durations)
    }

    /// Number of recorded commands.
    pub fn count(&self) -> Result<u64> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM commands", [], |r| r.get(0))?;
        Ok(count as u64)
    }

    /// Number of commands that started before `before`.
    pub fn count_before(&self, before: SystemTime) -> Result<u64> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM commands WHERE started_at < ?1",
            [to_millis(before)],
            |r| r.get(0),
        )?;
        Ok(count as u64)
    }
}

fn insert_row(conn: &Connection, new: &NewCommand) -> Result<i64> {
    let record = &new.record;
    let git = new.git.as_ref();
    let chain = scopes::store(conn, &record.scopes)?;
    let mut statement = conn.prepare_cached(
        "INSERT INTO commands (session_id, block_id, command, cwd, host, git_branch, git_commit, \
         exit_code, started_at, duration_ms, output, output_truncated_bytes, total_lines, \
         scope_chain, flags) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
         ?15)",
    )?;
    statement.execute(params![
        new.session_id,
        record.block.0 as i64,
        record.command,
        record.cwd.as_ref().map(|cwd| cwd.to_string_lossy().into_owned()),
        record.host,
        git.and_then(|git| git.branch.as_deref()),
        git.and_then(|git| git.commit.as_deref()),
        record.exit_code,
        to_millis(record.started_at),
        i64::try_from(record.duration.as_millis()).unwrap_or(i64::MAX),
        record.output.text,
        i64::try_from(record.output.truncated_bytes).unwrap_or(i64::MAX),
        i64::try_from(record.output.total_lines).unwrap_or(i64::MAX),
        chain,
        flags::encode(&record.flags),
    ])?;
    Ok(conn.last_insert_rowid())
}

pub(crate) fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<CommandSummary> {
    Ok(CommandSummary {
        id: row.get(0)?,
        session_id: row.get(1)?,
        block: BlockId(row.get::<_, i64>(2)? as u64),
        command: row.get(3)?,
        cwd: row.get::<_, Option<String>>(4)?.map(PathBuf::from),
        host: row.get(5)?,
        git_branch: row.get(6)?,
        git_commit: row.get(7)?,
        exit_code: row.get(8)?,
        started_at: from_millis(row.get(9)?),
        duration: Duration::from_millis(row.get::<_, i64>(10)?.max(0) as u64),
        output_truncated_bytes: row.get::<_, i64>(11)?.max(0) as u64,
        total_lines: row.get::<_, i64>(12)?.max(0) as u64,
        scopes: row.get::<_, Option<String>>(13)?.map(|it| scopes::decode(&it)).unwrap_or_default(),
        flags: flags::decode(row.get(14)?),
    })
}

fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Create the directory (0700) and the file (0600) if missing, and tighten the file if it exists.
fn prepare_file(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        create_private_dir(parent)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path) {
            Ok(_) => (),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            },
            Err(err) => return Err(err.into()),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = fs::OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    }
    Ok(())
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    Ok(())
}

/// SQLite derives the permissions of `-wal` and `-shm` from the database file; make sure.
fn restrict_sidecars(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in ["-wal", "-shm"] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            let sidecar = PathBuf::from(name);
            if sidecar.exists() {
                let _ = fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}
