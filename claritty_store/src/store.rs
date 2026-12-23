use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use claritty_core::BlockId;
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};

use crate::error::{Result, StoreError};
use crate::git::GitContext;
use crate::query::{
    CommandSummary, CwdFilter, ExitFilter, Query, StoredCommand, from_millis, to_millis,
};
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
const MIGRATIONS: &[&str] = &[r#"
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
"#];

/// Schema version this build writes.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

const SUMMARY_COLUMNS: &str = "id, session_id, block_id, command, cwd, host, git_branch, \
                               git_commit, exit_code, started_at, duration_ms, \
                               output_truncated_bytes, total_lines";

/// Handle on the history database.
///
/// A `Store` wraps one SQLite connection: it is `Send` but not `Sync`. Threads that need the
/// database open their own (WAL mode lets readers run while the recorder writes), and so can
/// other processes.
pub struct Store {
    conn: Connection,
    path: PathBuf,
    read_only: bool,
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

        let mut store = Self { conn, path: path.to_owned(), read_only: false };
        store.migrate()?;
        restrict_sidecars(path);
        Ok(store)
    }

    /// Open an existing, current database for reading only. Never creates or migrates.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let version = user_version(&conn)?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::SchemaTooNew { found: version, supported: SCHEMA_VERSION });
        }
        if version < SCHEMA_VERSION {
            return Err(StoreError::SchemaNotCurrent { found: version, expected: SCHEMA_VERSION });
        }
        Ok(Self { conn, path: path.to_owned(), read_only: true })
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

    fn require_writable(&self) -> Result<()> {
        if self.read_only { Err(StoreError::ReadOnly) } else { Ok(()) }
    }

    // ---------------------------------------------------------------------------------- writing

    /// Insert one command as it is. Redaction is the caller's business, see [`crate::Recorder`].
    pub fn insert(&mut self, new: &NewCommand) -> Result<i64> {
        self.require_writable()?;
        insert_row(&self.conn, new)
    }

    /// Insert many commands in one transaction. A command that fails to insert is logged and
    /// skipped. Returns how many were stored.
    pub fn insert_batch(&mut self, batch: &[NewCommand]) -> Result<usize> {
        self.require_writable()?;
        let tx = self.conn.transaction()?;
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
                let deleted = self
                    .conn
                    .execute("DELETE FROM commands WHERE started_at < ?1", [to_millis(before)])?;
                self.shrink()?;
                Ok(deleted)
            },
            None => {
                let deleted = self.conn.execute("DELETE FROM commands", [])?;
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
        let mut deleted = 0;
        if let Some(max_age) = max_age {
            let cutoff = now.checked_sub(max_age).unwrap_or(SystemTime::UNIX_EPOCH);
            deleted += self
                .conn
                .execute("DELETE FROM commands WHERE started_at < ?1", [to_millis(cutoff)])?;
        }
        if let Some(max_rows) = max_rows {
            deleted += self.conn.execute(
                "DELETE FROM commands WHERE id IN (SELECT id FROM commands ORDER BY started_at \
                 DESC, id DESC LIMIT -1 OFFSET ?1)",
                [i64::try_from(max_rows).unwrap_or(i64::MAX)],
            )?;
        }
        if deleted > 0 {
            self.shrink()?;
        }
        Ok(deleted)
    }

    /// Give free pages back to the file system and fold the write-ahead log into the database.
    fn shrink(&self) -> Result<()> {
        self.conn.execute_batch("PRAGMA incremental_vacuum")?;
        self.checkpoint();
        Ok(())
    }

    fn checkpoint(&self) {
        if let Err(err) = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
            log::debug!("WAL checkpoint failed: {err}");
        }
    }

    // ---------------------------------------------------------------------------------- reading

    /// Commands matching `query`, newest first.
    pub fn query(&self, query: &Query) -> Result<Vec<CommandSummary>> {
        // Find the ids of the page first, mostly from indexes alone, and read only those rows:
        // sorting whole rows would drag the recorded output of every match through the cache.
        let mut sql = String::from("SELECT id FROM commands");
        let mut clauses: Vec<String> = Vec::new();
        let mut args: Vec<Value> = Vec::new();

        if let Some(text) = &query.text {
            // One full text search for all long terms, which intersects them inside the index.
            let long: Vec<_> = text
                .split_whitespace()
                .filter(|term| term.chars().count() >= 3)
                .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
                .collect();
            if !long.is_empty() {
                clauses.push(
                    "id IN (SELECT rowid FROM commands_fts WHERE commands_fts MATCH ?)".into(),
                );
                args.push(Value::Text(long.join(" AND ")));
            }
            for term in text.split_whitespace() {
                if term.chars().count() < 3 {
                    clauses.push("command LIKE ? ESCAPE '\\'".into());
                    args.push(Value::Text(format!("%{}%", escape_like(term))));
                }
            }
        }

        match &query.cwd {
            Some(CwdFilter::Exact(path)) => {
                clauses.push("cwd = ?".into());
                args.push(Value::Text(path.to_string_lossy().into_owned()));
            },
            Some(CwdFilter::Prefix(path)) => {
                // Everything below `path/` sorts between `path/` and `path0` ('0' follows '/').
                let path = path.to_string_lossy();
                let path = path.trim_end_matches('/');
                clauses.push("(cwd = ? OR (cwd >= ? AND cwd < ?))".into());
                args.push(Value::Text(if path.is_empty() { "/".into() } else { path.into() }));
                args.push(Value::Text(format!("{path}/")));
                args.push(Value::Text(format!("{path}0")));
            },
            None => (),
        }

        if let Some(host) = &query.host {
            clauses.push("host = ?".into());
            args.push(Value::Text(host.clone()));
        }

        match query.exit {
            ExitFilter::Any => (),
            ExitFilter::Failed => clauses.push("exit_code IS NOT NULL AND exit_code != 0".into()),
            ExitFilter::Succeeded => clauses.push("exit_code = 0".into()),
        }

        if let Some(branch) = &query.branch {
            clauses.push("git_branch = ?".into());
            args.push(Value::Text(branch.clone()));
        }
        if let Some(since) = query.since {
            clauses.push("started_at >= ?".into());
            args.push(Value::Integer(to_millis(since)));
        }
        if let Some(until) = query.until {
            clauses.push("started_at < ?".into());
            args.push(Value::Integer(to_millis(until)));
        }

        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY started_at DESC, id DESC");

        let limit = query.limit.map_or(-1, |limit| i64::try_from(limit).unwrap_or(i64::MAX));
        sql.push_str(" LIMIT ? OFFSET ?");
        args.push(Value::Integer(limit));
        args.push(Value::Integer(i64::try_from(query.offset).unwrap_or(i64::MAX)));

        let sql = format!(
            "SELECT {SUMMARY_COLUMNS} FROM commands WHERE id IN ({sql}) ORDER BY started_at DESC, \
             id DESC"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(args), summary_from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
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
        let sql = format!("SELECT {SUMMARY_COLUMNS}, output FROM commands WHERE id = ?1");
        Ok(self
            .conn
            .query_row(&sql, [id], |row| {
                Ok(StoredCommand { summary: summary_from_row(row)?, output: row.get(13)? })
            })
            .optional()?)
    }

    /// Summary of one command.
    pub fn summary(&self, id: i64) -> Result<Option<CommandSummary>> {
        let sql = format!("SELECT {SUMMARY_COLUMNS} FROM commands WHERE id = ?1");
        Ok(self.conn.query_row(&sql, [id], summary_from_row).optional()?)
    }

    /// The most recent earlier run of the same command line in the same directory, for diffing.
    pub fn previous_run(&self, id: i64) -> Result<Option<CommandSummary>> {
        let columns = SUMMARY_COLUMNS.split(", ").map(|c| format!("p.{c}")).collect::<Vec<_>>();
        let sql = format!(
            "SELECT {} FROM commands cur JOIN commands p ON p.command = cur.command AND p.cwd IS \
             cur.cwd AND (p.started_at < cur.started_at OR (p.started_at = cur.started_at AND \
             p.id < cur.id)) WHERE cur.id = ?1 ORDER BY p.started_at DESC, p.id DESC LIMIT 1",
            columns.join(", ")
        );
        Ok(self.conn.query_row(&sql, [id], summary_from_row).optional()?)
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
    let mut statement = conn.prepare_cached(
        "INSERT INTO commands (session_id, block_id, command, cwd, host, git_branch, git_commit, \
         exit_code, started_at, duration_ms, output, output_truncated_bytes, total_lines) VALUES \
         (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
    ])?;
    Ok(conn.last_insert_rowid())
}

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<CommandSummary> {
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
    })
}

fn escape_like(term: &str) -> String {
    let mut escaped = String::with_capacity(term.len());
    for ch in term.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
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
