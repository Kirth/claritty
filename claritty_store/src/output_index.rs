//! Full text index over the recorded output.
//!
//! `output_fts` is an external content table over `commands.output` with the trigrams of every
//! output, but not where they are (`detail='none'`), which would take several times the space.
//! Searches look up all trigrams of a text and compare the output of what they find.
//!
//! `output_index` has a single row. Every command with an id above `todo` is in the index, and none
//! of the others. New commands have the highest ids, so they are added while they are written, by a
//! trigger. What was there before is added in batches from the newest to the oldest, each of which
//! moves `todo` in the same transaction. Whenever that is interrupted, the next one goes on there.
//! `todo` is the highest possible id while the index is turned off. The trigger for deletions needs
//! `todo` as well: removing something from the index which is not in it would corrupt it.

use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::error::Result;
use crate::store::Store;

/// `todo` without an index.
const OFF: i64 = i64::MAX;

/// Commands that are added to the index in one transaction at most.
const BATCH_ROWS: usize = 256;

/// Bytes of output that are added in one transaction. The number follows from how long the last one
/// took. A single output can be larger.
pub(crate) const FIRST_BATCH_BYTES: usize = 64 * 1024;
const MIN_BATCH_BYTES: usize = 8 * 1024;
const MAX_BATCH_BYTES: usize = 1024 * 1024;

/// How long one transaction should take, during which nobody else can write.
const BATCH_TIME: Duration = Duration::from_millis(25);

/// Second version of the schema.
pub const MIGRATION: &str = r#"
CREATE VIRTUAL TABLE output_fts USING fts5(
    output, content='commands', content_rowid='id', tokenize='trigram', detail='none', columnsize=0
);
-- Really remove what is deleted, instead of marking it.
INSERT INTO output_fts (output_fts, rank) VALUES ('secure-delete', 1);

CREATE TABLE output_index (
    todo INTEGER NOT NULL,
    -- `todo` when indexing started, for the progress.
    start INTEGER NOT NULL
);
INSERT INTO output_index SELECT COALESCE(MAX(id), 0), COALESCE(MAX(id), 0) FROM commands;

CREATE TRIGGER output_fts_insert AFTER INSERT ON commands
WHEN new.id > (SELECT todo FROM output_index) BEGIN
    INSERT INTO output_fts (rowid, output) VALUES (new.id, new.output);
END;
CREATE TRIGGER output_fts_delete AFTER DELETE ON commands
WHEN old.id > (SELECT todo FROM output_index) BEGIN
    INSERT INTO output_fts (output_fts, rowid, output) VALUES ('delete', old.id, old.output);
END;
"#;

/// First version of the schema with the index.
const VERSION: i64 = 2;

/// State of the index over the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputIndex {
    /// Everything is in the index.
    Ready,

    /// Output from before there was an index is being added. The newest comes first.
    Building { percent: u8 },

    /// There is no index.
    Off,
}

/// Commands with a higher id are in the index, `None` without an index.
pub(crate) fn indexed_above(conn: &Connection) -> Result<Option<i64>> {
    // Reading also works on a database that was not migrated yet.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < VERSION {
        return Ok(None);
    }
    let todo: i64 = conn.query_row("SELECT todo FROM output_index", [], |row| row.get(0))?;
    Ok((todo != OFF).then_some(todo))
}

impl Store {
    pub fn output_index(&self) -> Result<OutputIndex> {
        let Some(todo) = indexed_above(&self.conn)? else { return Ok(OutputIndex::Off) };
        if todo == 0 {
            return Ok(OutputIndex::Ready);
        }
        let (start, first): (i64, Option<i64>) = self.conn.query_row(
            "SELECT start, (SELECT MIN(id) FROM commands) FROM output_index",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let first = match first {
            Some(first) if first <= todo => first,
            _ => return Ok(OutputIndex::Ready),
        };
        let done = (start - todo).max(0) as f64 / (start - first + 1).max(1) as f64;
        Ok(OutputIndex::Building { percent: (done * 100.) as u8 })
    }

    /// Turn the index over the output on or off.
    ///
    /// Without an index all of it is removed. When it is turned on again everything is left to
    /// [`Self::index_outputs`]. Nothing happens if this is the current state.
    pub fn set_output_index(&mut self, enabled: bool) -> Result<()> {
        self.require_writable()?;
        if indexed_above(&self.conn)?.is_some() == enabled {
            return Ok(());
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if enabled {
            tx.execute(
                "UPDATE output_index SET (todo, start) = (SELECT COALESCE(MAX(id), 0), \
                 COALESCE(MAX(id), 0) FROM commands) WHERE todo = ?1",
                [OFF],
            )?;
            tx.commit()?;
        } else {
            clear(&tx, OFF)?;
            tx.commit()?;
            self.shrink()?;
        }
        Ok(())
    }

    /// Empty the index, and leave everything to [`Self::index_outputs`].
    pub(crate) fn restart_output_index(&mut self) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if indexed_above(&tx)?.is_some() {
            let last: Option<i64> =
                tx.query_row("SELECT MAX(id) FROM commands", [], |row| row.get(0))?;
            clear(&tx, last.unwrap_or(0))?;
            tx.commit()?;
        }
        Ok(())
    }

    /// Add output to the index which was recorded before there was one, a bounded amount of it.
    ///
    /// Returns whether there may be more. It can be interrupted at any time, and other processes
    /// can do the same.
    pub fn index_outputs(&mut self) -> Result<bool> {
        self.require_writable()?;
        match indexed_above(&self.conn)? {
            None | Some(0) => return Ok(false),
            Some(_) => (),
        }

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let start = Instant::now();
        // It may have changed before the transaction started.
        let Some(todo) = indexed_above(&tx)?.filter(|todo| *todo != 0) else { return Ok(false) };
        let mut batch: Vec<(i64, String)> = Vec::new();
        {
            let mut statement = tx.prepare_cached(
                "SELECT id, output FROM commands WHERE id <= ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let mut rows = statement.query(params![todo, BATCH_ROWS as i64])?;
            let mut bytes = 0;
            while bytes < self.index_bytes
                && let Some(row) = rows.next()?
            {
                let output: String = row.get(1)?;
                bytes += output.len();
                batch.push((row.get(0)?, output));
            }
        }
        let todo = batch.last().map_or(0, |(id, _)| id - 1);
        {
            let mut statement =
                tx.prepare_cached("INSERT INTO output_fts (rowid, output) VALUES (?1, ?2)")?;
            // FTS5 writes out what it collected whenever the ids do not go up.
            for (id, output) in batch.iter().rev() {
                statement.execute(params![id, output])?;
            }
        }
        tx.execute("UPDATE output_index SET todo = ?1", [todo])?;
        tx.commit()?;

        let ratio = BATCH_TIME.as_secs_f64() / start.elapsed().as_secs_f64().max(1e-6);
        let next = self.index_bytes as f64 * ratio.clamp(0.25, 1.5);
        self.index_bytes = (next as usize).clamp(MIN_BATCH_BYTES, MAX_BATCH_BYTES);
        Ok(todo != 0)
    }
}

/// Empty the index, which is faster than removing every command from it.
pub(crate) fn clear(conn: &Connection, todo: i64) -> Result<()> {
    conn.execute("INSERT INTO output_fts (output_fts) VALUES ('delete-all')", [])?;
    conn.execute("UPDATE output_index SET todo = ?1, start = ?1", [todo])?;
    Ok(())
}

/// `todo` for a database without commands, in the same state otherwise.
pub(crate) fn todo_when_empty(conn: &Connection) -> Result<i64> {
    let todo = conn.query_row("SELECT todo FROM output_index", [], |row| row.get(0)).optional()?;
    Ok(if todo == Some(OFF) { OFF } else { 0 })
}
