//! Hosts and branches in the history, to choose from.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::types::Value;
use rusqlite::{Params, params};

use crate::error::Result;
use crate::store::Store;

/// Commands looked at to find the branches of a directory: the newest ones in it, and any below it.
const COMMANDS_HERE: usize = 5_000;
const COMMANDS_BELOW: usize = 20_000;

impl Store {
    /// Hosts on which commands ran, the one that was used last first.
    pub fn hosts(&self, limit: usize) -> Result<Vec<String>> {
        let mut last_use = self
            .conn
            .prepare_cached("SELECT COALESCE(MAX(started_at), 0) FROM commands WHERE host = ?1")?;
        let mut hosts = HashMap::new();
        for host in self.matching_names("host", |_| true)? {
            if let Value::Text(host) = host {
                let time: i64 = last_use.query_row([&host], |row| row.get(0))?;
                hosts.insert(host, time);
            }
        }
        Ok(newest(hosts, limit))
    }

    /// Git branches on which commands ran in a directory or below it, the one that was used last
    /// first. Some may be missing if there were very many commands.
    pub fn branches(&self, directory: &Path, limit: usize) -> Result<Vec<String>> {
        let directory = directory.to_string_lossy();
        let directory = directory.trim_end_matches('/');
        let itself = if directory.is_empty() { "/" } else { directory };
        let mut branches = HashMap::new();
        self.add_branches(
            "cwd = ?1 ORDER BY started_at DESC LIMIT ?2",
            params![itself, COMMANDS_HERE as i64],
            &mut branches,
        )?;
        // '0' follows '/'.
        self.add_branches(
            "cwd >= ?1 AND cwd < ?2 LIMIT ?3",
            params![format!("{directory}/"), format!("{directory}0"), COMMANDS_BELOW as i64],
            &mut branches,
        )?;
        Ok(newest(branches, limit))
    }

    fn add_branches(
        &self,
        condition: &'static str,
        arguments: impl Params,
        branches: &mut HashMap<String, i64>,
    ) -> Result<()> {
        // The index with the directory first, even if that is most of the history.
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT git_branch, started_at FROM commands INDEXED BY commands_cwd WHERE {condition}"
        ))?;
        let mut rows = statement.query(arguments)?;
        while let Some(row) = rows.next()? {
            let Some(branch) = row.get_ref(0)?.as_str_or_null().unwrap_or_default() else {
                continue;
            };
            let time: i64 = row.get(1)?;
            match branches.get_mut(branch) {
                Some(last) => *last = time.max(*last),
                None => _ = branches.insert(branch.to_owned(), time),
            }
        }
        Ok(())
    }
}

/// Names by when they were used last.
fn newest(names: HashMap<String, i64>, limit: usize) -> Vec<String> {
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_by(|(a, a_time), (b, b_time)| b_time.cmp(a_time).then_with(|| a.cmp(b)));
    names.into_iter().take(limit).map(|(name, _)| name).collect()
}
