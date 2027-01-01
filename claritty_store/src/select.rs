//! Runs a [`Query`].
//!
//! Everything about the text of commands is looked up in the full text index first, which gives a
//! list of ids. Directories, hosts, branches and scopes are matched against the few different ones there
//! are, which gives a list of values. The rest is one SQL statement over the indexes of the table,
//! with functions for what neither SQL nor an index can tell.
//!
//! The index over the output finds more than what was searched for. So whatever the statement
//! returns is compared with the recorded output, newest first, until there are enough results. The
//! number of outputs that are read for that is limited.
//!
//! Nothing from the query becomes a part of a statement, it only has parameters.

use std::rc::Rc;

use claritty_core::{ScopeKind, ScopeLevel};
use regex::Regex;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, ToSql, params_from_iter};

use crate::error::{Result, StoreError};
use crate::output_index::{OutputIndex, indexed_above};
use crate::pattern::{Pattern, Scope};
use crate::query::{
    BranchFilter, CwdFilter, DurationFilter, ExitFilter, Found, HostFilter, Query, SearchNote,
    TimeRange, Values, to_millis,
};
use crate::recorder::same_host;
use crate::scopes;
use crate::store::{Store, summary_from_row};

/// Commands whose output is searched without an index.
const SCAN_LIMIT: usize = 2000;

/// Outputs that are read to compare them, and their size in total.
const CHECK_LIMIT: usize = 20_000;
const CHECK_BYTES: usize = 64 * 1024 * 1024;

/// Looking up a row by its id takes about as long as this many steps through an index.
const LOOKUP_COST: usize = 16;

/// Different values that are looked up one by one, before reading the whole index.
const DISTINCT_LOOKUPS: usize = 4000;

/// Parts of the statement that finds the ids.
#[derive(Default)]
struct Statement {
    clauses: Vec<String>,
    args: Vec<Box<dyn ToSql>>,
}

impl Statement {
    fn clause(&mut self, clause: impl Into<String>) {
        self.clauses.push(clause.into());
    }

    fn arg(&mut self, value: impl Into<Value>) {
        self.args.push(Box::new(value.into()));
    }

    fn list(&mut self, values: impl IntoIterator<Item = Value>) {
        self.args.push(Box::new(Rc::new(values.into_iter().collect::<Vec<_>>())));
    }

    /// Conditions on one property. `condition` returns SQL and adds its arguments.
    fn values<T>(
        &mut self,
        values: &Values<T>,
        mut condition: impl FnMut(&mut Self, &T) -> String,
    ) {
        if !values.include.is_empty() {
            let any: Vec<_> = values.include.iter().map(|value| condition(self, value)).collect();
            self.clause(format!("({})", any.join(" OR ")));
        }
        for value in &values.exclude {
            // Also what is not known, which is not true and not false.
            let excluded = condition(self, value);
            self.clause(format!("({excluded}) IS NOT TRUE"));
        }
    }
}

/// How the output has to be compared.
struct OutputCheck {
    include: Vec<Regex>,
    exclude: Vec<Regex>,
    /// Sorted ids of commands whose output may be excluded, if it is in the index.
    suspects: Vec<i64>,
    /// Commands with a higher id are in the index.
    indexed_above: i64,
    /// The commands are not from the index.
    scan: Option<SearchNote>,
}

impl OutputCheck {
    /// Whether the command can be told from the index.
    fn is_known(&self, id: i64) -> bool {
        self.include.is_empty()
            && id > self.indexed_above
            && self.suspects.binary_search(&id).is_err()
    }

    fn matches(&self, output: &str) -> bool {
        (self.include.is_empty() || self.include.iter().any(|regex| regex.is_match(output)))
            && !self.exclude.iter().any(|regex| regex.is_match(output))
    }
}

impl Store {
    /// Commands matching `query`, newest first.
    pub fn query(&self, query: &Query) -> Result<Vec<crate::CommandSummary>> {
        Ok(self.search(query)?.rows)
    }

    /// Commands matching `query`, newest first, and whether some may be missing.
    pub fn search(&self, query: &Query) -> Result<Found> {
        // All statements see the same state of the database.
        let _snapshot = self.conn.unchecked_transaction()?;
        let (ids, note) = self.matching_ids(query)?;
        if ids.is_empty() {
            return Ok(Found { rows: Vec::new(), note });
        }
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {} FROM commands WHERE id IN rarray(?1) ORDER BY started_at DESC, id DESC",
            self.summary_columns("commands")
        ))?;
        let ids = Rc::new(ids.into_iter().map(Value::from).collect::<Vec<_>>());
        let rows = statement.query_map([ids], summary_from_row)?;
        Ok(Found { rows: rows.collect::<std::result::Result<_, _>>()?, note })
    }

    /// Number of commands [`Self::query`] returns.
    pub fn count_matching(&self, query: &Query) -> Result<u64> {
        let _snapshot = self.conn.unchecked_transaction()?;
        Ok(self.matching_ids(query)?.0.len() as u64)
    }

    fn matching_ids(&self, query: &Query) -> Result<(Vec<i64>, Option<SearchNote>)> {
        let nothing = |note| Ok((Vec::new(), note));
        let conn = &self.conn;
        let mut statement = Statement::default();

        // Commands that are left by the full text indexes, sorted.
        let mut candidates: Option<Vec<i64>> = None;
        let mut excluded: Vec<i64> = Vec::new();
        self.command_conditions(query, &mut candidates, &mut excluded, &mut statement)?;
        let (check, note) = self.output_conditions(&query.output, &mut candidates)?;
        if let Some(candidates) = candidates {
            if candidates.is_empty() {
                return nothing(note);
            }
            self.candidates(candidates, &mut statement)?;
        }
        if !excluded.is_empty() {
            statement.clause("NOT claritty_excluded(id)");
            register(conn, "claritty_excluded", move |value| {
                value.as_i64().is_ok_and(|id| excluded.binary_search(&id).is_ok())
            })?;
        }

        if !self.name_conditions(query, &mut statement)? {
            return nothing(note);
        }
        let has_flags = self.has_flags();
        statement.values(&query.flag, |statement, flag| {
            if !has_flags {
                return "0".into();
            }
            statement.arg(flag.bit());
            // The first part is what the index is for.
            "(flags != 0 AND flags & ?)".into()
        });
        value_conditions(query, &mut statement);

        let mut sql = String::from("SELECT id FROM commands");
        if !statement.clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&statement.clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY started_at DESC, id DESC");
        if check.is_none() {
            sql.push_str(" LIMIT ? OFFSET ?");
            let limit = query.limit.map_or(-1, |limit| i64::try_from(limit).unwrap_or(i64::MAX));
            statement.arg(limit);
            statement.arg(i64::try_from(query.offset).unwrap_or(i64::MAX));
        }

        let mut prepared = conn.prepare(&sql)?;
        let ids = prepared.query_map(params_from_iter(statement.args), |row| row.get(0))?;
        match check {
            None => Ok((ids.collect::<std::result::Result<_, _>>()?, note)),
            Some(check) => {
                let (ids, limited) = self.check_output(ids, &check, query)?;
                Ok((ids, note.or(limited)))
            },
        }
    }

    /// Conditions on the command line.
    fn command_conditions(
        &self,
        query: &Query,
        candidates: &mut Option<Vec<i64>>,
        excluded: &mut Vec<i64>,
        statement: &mut Statement,
    ) -> Result<()> {
        // One full text search for all words, which intersects them inside the index.
        let mut words = Vec::new();
        let mut without = Vec::new();
        let mut include = Vec::new();
        let mut exclude = Vec::new();
        for pattern in &query.words {
            let phrases = pattern.phrase_query();
            if !phrases.as_ref().is_some_and(|(_, exact)| *exact) {
                include.push(regex(pattern, Scope::Command)?);
            }
            words.extend(phrases.map(|(phrases, _)| phrases));
        }
        for pattern in &query.without {
            match pattern.phrase_query() {
                Some((phrases, true)) => without.push(phrases),
                _ => exclude.push(regex(pattern, Scope::Command)?),
            }
        }

        if !words.is_empty() {
            let mut search = words.join(" AND ");
            if !without.is_empty() {
                search = format!("({search}) NOT ({})", without.join(" OR "));
            }
            intersect(candidates, self.full_text("commands_fts", &search)?);
        } else if !without.is_empty() {
            *excluded = self.full_text("commands_fts", &without.join(" OR "))?;
        }

        if !include.is_empty() || !exclude.is_empty() {
            statement.clause("claritty_command(command)");
            register(&self.conn, "claritty_command", move |value| {
                let command = text(value);
                include.iter().all(|regex| regex.is_match(command))
                    && !exclude.iter().any(|regex| regex.is_match(command))
            })?;
        }
        Ok(())
    }

    /// Conditions on the output, as far as the index can tell.
    fn output_conditions(
        &self,
        output: &Values<Pattern>,
        candidates: &mut Option<Vec<i64>>,
    ) -> Result<(Option<OutputCheck>, Option<SearchNote>)> {
        if output.is_empty() {
            return Ok((None, None));
        }
        let regexes = |patterns: &[Pattern]| -> Result<Vec<Regex>> {
            patterns.iter().map(|pattern| regex(pattern, Scope::Line)).collect()
        };
        let mut check = OutputCheck {
            include: regexes(&output.include)?,
            exclude: regexes(&output.exclude)?,
            suspects: Vec::new(),
            indexed_above: i64::MAX,
            scan: None,
        };
        let scan = |mut check: OutputCheck, note| {
            check.scan = Some(note);
            Ok((Some(check), Some(note)))
        };

        let Some(indexed_above) = indexed_above(&self.conn)? else {
            return scan(check, SearchNote::NotIndexed { searched: SCAN_LIMIT });
        };
        check.indexed_above = indexed_above;

        // All of the texts, or none.
        let search = |patterns: &[Pattern]| {
            let queries: Option<Vec<_>> = patterns
                .iter()
                .map(|pattern| Some(format!("({})", pattern.trigram_query()?)))
                .collect();
            queries.map(|queries| queries.join(" OR "))
        };
        if !check.exclude.is_empty() {
            match search(&output.exclude) {
                Some(search) => check.suspects = self.full_text("output_fts", &search)?,
                // Every output has to be read.
                None => check.indexed_above = i64::MAX,
            }
        }
        if !check.include.is_empty() {
            match search(&output.include) {
                Some(search) => intersect(candidates, self.full_text("output_fts", &search)?),
                None => return scan(check, SearchNote::TooShort { searched: SCAN_LIMIT }),
            }
        }
        let note = match self.output_index()? {
            OutputIndex::Building { percent } => Some(SearchNote::Indexing { percent }),
            OutputIndex::Ready | OutputIndex::Off => None,
        };
        Ok((Some(check), note))
    }

    /// Ids found by a full text index, sorted.
    fn full_text(&self, table: &'static str, search: &str) -> Result<Vec<i64>> {
        let mut statement = self
            .conn
            .prepare(&format!("SELECT rowid FROM {table} WHERE {table} MATCH ?1 ORDER BY rowid"))?;
        let ids = statement.query_map([search], |row| row.get(0))?;
        Ok(ids.collect::<std::result::Result<_, _>>()?)
    }

    /// Only consider some commands.
    fn candidates(&self, ids: Vec<i64>, statement: &mut Statement) -> Result<()> {
        let last: Option<i64> =
            self.conn.query_row("SELECT MAX(id) FROM commands", [], |row| row.get(0))?;
        if ids.len().saturating_mul(LOOKUP_COST) < last.unwrap_or(0) as usize {
            statement.clause("id IN rarray(?)");
            statement.list(ids.into_iter().map(Value::from));
            return Ok(());
        }
        // Going through all commands in order is faster than sorting that many.
        statement.clause("claritty_candidate(id)");
        register(&self.conn, "claritty_candidate", move |value| {
            value.as_i64().is_ok_and(|id| ids.binary_search(&id).is_ok())
        })
    }

    /// Conditions on directory, host, branch and scopes. Returns `false` if nothing can match.
    fn name_conditions(&self, query: &Query, statement: &mut Statement) -> Result<bool> {
        // The common directory filters are ranges of the index.
        let is_glob = |filter: &CwdFilter| matches!(filter, CwdFilter::Glob(_));
        let mut globs: Values<Regex> = Values::default();
        let mut ranges: Values<CwdFilter> = Values::default();
        for (filters, globs, ranges) in [
            (&query.cwd.include, &mut globs.include, &mut ranges.include),
            (&query.cwd.exclude, &mut globs.exclude, &mut ranges.exclude),
        ] {
            for filter in filters {
                match filter {
                    CwdFilter::Glob(glob) => globs.push(compiled(Regex::new(&glob.regex))?),
                    _ => ranges.push(filter.clone()),
                }
            }
        }
        if query.cwd.include.iter().all(is_glob) || globs.include.is_empty() {
            statement.values(&ranges, directory_range);
            if !self.names("cwd", &globs, |regex, cwd| regex.is_match(cwd), statement)? {
                return Ok(false);
            }
        } else {
            // Either a range or one of the patterns.
            let matching = self.matching_names("cwd", |cwd| {
                globs.include.iter().any(|regex| regex.is_match(cwd))
            })?;
            let mut any: Vec<_> =
                ranges.include.iter().map(|range| directory_range(statement, range)).collect();
            any.push("cwd IN rarray(?)".into());
            statement.list(matching);
            statement.clause(format!("({})", any.join(" OR ")));
            ranges.include.clear();
            globs.include.clear();
            statement.values(&ranges, directory_range);
            self.names("cwd", &globs, |regex, cwd| regex.is_match(cwd), statement)?;
        }

        let hosts = query.host.try_map(|filter| {
            let test = match filter {
                HostFilter::Same(host) => NameTest::Host(host.clone()),
                HostFilter::Like(pattern) => NameTest::Pattern(regex(pattern, Scope::Name)?),
            };
            Ok::<_, StoreError>(test)
        })?;
        let host_matches = |test: &NameTest, host: &str| match test {
            NameTest::Host(name) => same_host(name, host),
            NameTest::Pattern(regex) => {
                // The name without its domain is enough.
                let short = host.split('.').next().unwrap_or(host);
                regex.is_match(host) || regex.is_match(short)
            },
        };
        if !self.names("host", &hosts, host_matches, statement)? {
            return Ok(false);
        }

        let branches = query.branch.try_map(|filter| match filter {
            BranchFilter::Is(branch) => {
                compiled(Regex::new(&format!(r"\A{}\z", regex::escape(branch))))
            },
            BranchFilter::Like(pattern) => regex(pattern, Scope::Name),
        })?;
        if !self.names("git_branch", &branches, |regex, name| regex.is_match(name), statement)? {
            return Ok(false);
        }
        self.scope_conditions(query, statement)
    }

    /// Conditions on the scopes. Returns `false` if nothing can match.
    fn scope_conditions(&self, query: &Query, statement: &mut Statement) -> Result<bool> {
        if !self.has_scopes() {
            // They were not recorded, which is as good as not known.
            return Ok(query.scope.include.is_empty()
                && query.via.include.is_empty()
                && query.user.include.is_empty());
        }

        let (kinds, via, users) = (&query.scope, &query.via, &query.user);
        if kinds.is_empty() && via.is_empty() && users.is_empty() {
            return Ok(true);
        }
        let via = via.try_map(|pattern| regex(pattern, Scope::Name))?;
        let users = users.try_map(|pattern| regex(pattern, Scope::Name))?;
        let is_in = |levels: &[ScopeLevel], kinds: &[ScopeKind]| {
            levels.iter().any(|level| kinds.contains(&level.kind))
        };
        let is_via = |levels: &[ScopeLevel], hosts: &[Regex]| {
            scopes::goes_via(levels, |host| hosts.iter().any(|regex| regex.is_match(host)))
        };
        let is_user = |levels: &[ScopeLevel], users: &[Regex]| {
            let user = scopes::user(levels);
            user.is_some_and(|user| users.iter().any(|regex| regex.is_match(user)))
        };
        let is_excluded = |levels: &[ScopeLevel]| {
            is_in(levels, &kinds.exclude)
                || is_via(levels, &via.exclude)
                || is_user(levels, &users.exclude)
        };

        let ids = |ids: Vec<i64>| ids.into_iter().map(Value::from);
        if kinds.include.is_empty() && via.include.is_empty() && users.include.is_empty() {
            let excluded = scopes::matching(&self.conn, is_excluded)?;
            if !excluded.is_empty() {
                statement.clause("(scope_chain IN rarray(?)) IS NOT TRUE");
                statement.list(ids(excluded));
            }
            return Ok(true);
        }

        let mut found = scopes::matching(&self.conn, |levels| {
            (kinds.include.is_empty() || is_in(levels, &kinds.include))
                && (via.include.is_empty() || is_via(levels, &via.include))
                && (users.include.is_empty() || is_user(levels, &users.include))
                && !is_excluded(levels)
        })?;
        match found.len() {
            0 => return Ok(false),
            // The index has these in the right order.
            1 => {
                statement.clause("scope_chain = ?");
                statement.args.extend(found.pop().map(|id| Box::new(id) as Box<dyn ToSql>));
            },
            _ => {
                statement.clause("scope_chain IN rarray(?)");
                statement.list(ids(found));
            },
        }
        Ok(true)
    }

    /// Conditions on a column with few different values. Returns `false` if nothing can match.
    fn names<T>(
        &self,
        column: &'static str,
        tests: &Values<T>,
        matches: impl Fn(&T, &str) -> bool,
        statement: &mut Statement,
    ) -> Result<bool> {
        if !tests.include.is_empty() {
            let mut names = self.matching_names(column, |name| {
                tests.include.iter().any(|test| matches(test, name))
                    && !tests.exclude.iter().any(|test| matches(test, name))
            })?;
            match names.len() {
                0 => return Ok(false),
                // The index has these in the right order.
                1 => {
                    statement.clause(format!("{column} = ?"));
                    statement.args.extend(names.pop().map(|name| Box::new(name) as Box<dyn ToSql>));
                },
                _ => {
                    statement.clause(format!("{column} IN rarray(?)"));
                    statement.list(names);
                },
            }
        } else if !tests.exclude.is_empty() {
            let names = self.matching_names(column, |name| {
                tests.exclude.iter().any(|test| matches(test, name))
            })?;
            if !names.is_empty() {
                statement.clause(format!("({column} IN rarray(?)) IS NOT TRUE"));
                statement.list(names);
            }
        }
        Ok(true)
    }

    /// Different values of an indexed column which meet a condition.
    pub(crate) fn matching_names(
        &self,
        column: &'static str,
        matches: impl Fn(&str) -> bool,
    ) -> Result<Vec<Value>> {
        // One look into the index per value, instead of reading all of it.
        let lookups = format!(
            "WITH RECURSIVE names (name) AS (SELECT MIN({column}) FROM commands WHERE \
             {column} IS NOT NULL UNION ALL SELECT (SELECT MIN({column}) FROM commands WHERE {column} > name) FROM names WHERE name IS \
             NOT NULL) SELECT name FROM names WHERE name IS NOT NULL LIMIT {DISTINCT_LOOKUPS}"
        );
        let all = format!("SELECT DISTINCT {column} FROM commands WHERE {column} IS NOT NULL");
        for (sql, limit) in [(lookups, DISTINCT_LOOKUPS), (all, usize::MAX)] {
            let mut statement = self.conn.prepare_cached(&sql)?;
            let mut rows = statement.query([])?;
            let mut count = 0;
            let mut found = Vec::new();
            while let Some(row) = rows.next()? {
                count += 1;
                let name = text(row.get_ref(0)?);
                if matches(name) {
                    found.push(Value::from(name.to_owned()));
                }
            }
            if count < limit {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    /// Commands of `ids` with the right output, as many as the query asks for.
    fn check_output(
        &self,
        ids: impl Iterator<Item = rusqlite::Result<i64>>,
        check: &OutputCheck,
        query: &Query,
    ) -> Result<(Vec<i64>, Option<SearchNote>)> {
        let mut statement =
            self.conn.prepare_cached("SELECT output FROM commands WHERE id = ?1")?;
        let mut found = Vec::new();
        let mut skip = query.offset;
        let (mut read, mut bytes) = (0, 0);
        for (index, id) in ids.enumerate() {
            let id = id?;
            if query.limit.is_some_and(|limit| found.len() >= limit)
                || (check.scan.is_some() && index >= SCAN_LIMIT)
            {
                break;
            }
            if !check.is_known(id) {
                if read >= CHECK_LIMIT || bytes >= CHECK_BYTES {
                    return Ok((found, Some(SearchNote::Checked { searched: read })));
                }
                read += 1;
                let matches = statement
                    .query_row([id], |row| {
                        let output = text(row.get_ref(0)?);
                        bytes += output.len();
                        Ok(check.matches(output))
                    })
                    .optional()?;
                if matches != Some(true) {
                    continue;
                }
            }
            if skip > 0 {
                skip -= 1;
            } else {
                found.push(id);
            }
        }
        Ok((found, None))
    }
}

enum NameTest {
    Host(String),
    Pattern(Regex),
}

/// SQL for a directory that is no pattern.
fn directory_range(statement: &mut Statement, filter: &CwdFilter) -> String {
    match filter {
        CwdFilter::Exact(path) => {
            statement.arg(path.to_string_lossy().into_owned());
            "cwd = ?".into()
        },
        CwdFilter::Prefix(path) => {
            // Everything below `path/` sorts between `path/` and `path0` ('0' follows '/').
            let path = path.to_string_lossy();
            let path = path.trim_end_matches('/');
            statement.arg(if path.is_empty() { "/".to_owned() } else { path.to_owned() });
            statement.arg(format!("{path}/"));
            statement.arg(format!("{path}0"));
            "(cwd = ? OR (cwd >= ? AND cwd < ?))".into()
        },
        CwdFilter::Glob(_) => {
            unreachable!("patterns are matched against the different directories")
        },
    }
}

/// Conditions SQL can check.
fn value_conditions(query: &Query, statement: &mut Statement) {
    statement.values(&query.exit, |statement, filter| match filter {
        ExitFilter::Failed => "exit_code IS NOT NULL AND exit_code != 0".into(),
        ExitFilter::Succeeded => "exit_code = 0".into(),
        ExitFilter::Compare(comparison, status) => {
            statement.arg(*status);
            format!("exit_code {} ?", comparison.operator())
        },
    });
    statement.values(&query.took, |statement, DurationFilter { comparison, duration }| {
        statement.arg(i64::try_from(duration.as_millis()).unwrap_or(i64::MAX));
        format!("duration_ms {} ?", comparison.operator())
    });

    // One range of time instead of several, which is a range of the index.
    let since = &query.since;
    let before = &query.before;
    let from = since.include.iter().min().into_iter().chain(&before.exclude).max();
    let to = before.include.iter().max().into_iter().chain(&since.exclude).min();
    if let Some(from) = from {
        statement.clause("started_at >= ?");
        statement.arg(to_millis(*from));
    }
    if let Some(to) = to {
        statement.clause("started_at < ?");
        statement.arg(to_millis(*to));
    }
    time_conditions(&query.time, statement);
}

/// Conditions on the time, in a form that is a range of the index as far as possible.
fn time_conditions(time: &Values<TimeRange>, statement: &mut Statement) {
    if let [_, _, ..] = time.include[..] {
        // From the first to the last of them, and then one of them.
        statement.clause("started_at >= ?");
        statement.arg(time.include.iter().map(|range| to_millis(range.from)).min().unwrap_or(0));
        if let Some(ends) = time.include.iter().map(|range| range.to).collect::<Option<Vec<_>>>() {
            statement.clause("started_at < ?");
            statement.arg(ends.into_iter().map(to_millis).max().unwrap_or(0));
        }
    }
    if !time.include.is_empty() {
        let mut any = Vec::new();
        for TimeRange { from, to } in &time.include {
            statement.arg(to_millis(*from));
            any.push(match to {
                Some(to) => {
                    statement.arg(to_millis(*to));
                    "(started_at >= ? AND started_at < ?)"
                },
                None => "started_at >= ?",
            });
        }
        statement.clause(format!("({})", any.join(" OR ")));
    }
    for TimeRange { from, to } in &time.exclude {
        statement.arg(to_millis(*from));
        match to {
            Some(to) => {
                statement.arg(to_millis(*to));
                statement.clause("(started_at < ? OR started_at >= ?)");
            },
            None => statement.clause("started_at < ?"),
        }
    }
}

/// Keep what is in both lists, which are sorted.
fn intersect(candidates: &mut Option<Vec<i64>>, ids: Vec<i64>) {
    match candidates {
        Some(candidates) => candidates.retain(|id| ids.binary_search(id).is_ok()),
        None => *candidates = Some(ids),
    }
}

/// Define an SQL function with one argument, for the next statement.
fn register(
    conn: &Connection,
    name: &'static str,
    matches: impl Fn(ValueRef<'_>) -> bool + Send + 'static,
) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_DIRECTONLY;
    Ok(conn
        .create_scalar_function(name, 1, flags, move |context| Ok(matches(context.get_raw(0))))?)
}

/// Text as far as it is valid. All text in the database comes from Rust strings.
fn text(value: ValueRef<'_>) -> &str {
    value.as_str().unwrap_or_default()
}

fn regex(pattern: &Pattern, scope: Scope) -> Result<Regex> {
    compiled(pattern.regex(scope))
}

fn compiled(regex: std::result::Result<Regex, regex::Error>) -> Result<Regex> {
    Ok(regex?)
}
