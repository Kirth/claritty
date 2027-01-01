//! `alacritty history`: search the recorded command history from the command line.
//!
//! Opens the database directly (read-only for searching), so it works without a running
//! terminal. The configuration file is only read to find out where the database is.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Args, Subcommand, ValueHint};
use claritty_store::{
    BranchFilter, CommandFlag, CommandSummary, Context, CwdFilter, ExitFilter, HostFilter, Key,
    Parsed, Pattern, Store, StoredCommand, git_context, local_hostname, parse, scope_to_json,
};
use serde_json::{Map, Value, json};

use crate::cli::Options;
use crate::config::{self, UiConfig};

/// Search the command history recorded by Claritty.
#[derive(Args, Debug, Default, PartialEq, Eq)]
#[clap(args_conflicts_with_subcommands = true)]
pub struct HistoryOptions {
    /// What to search for, in the language of the history palette.
    ///
    /// Words must all occur in the command line. Quote phrases for the shell as well: '"cargo
    /// test"'. Exclude words with '!word', or with -word behind `--`. Filters are exit:, dir:,
    /// host:, branch:, in:, via:, as:, is:, time:, since:, before:, took: and out:, see SEARCH
    /// SYNTAX in alacritty(5).
    pub text: Vec<String>,

    /// Only commands that failed (non-zero exit status).
    #[clap(long, conflicts_with = "succeeded")]
    pub failed: bool,

    /// Only commands that succeeded (exit status 0).
    #[clap(long)]
    pub succeeded: bool,

    /// Only commands run in this directory or below it.
    #[clap(long, value_name = "PATH", value_hint = ValueHint::DirPath, conflicts_with = "here")]
    pub cwd: Option<PathBuf>,

    /// Only commands run in the current directory or below it.
    #[clap(long)]
    pub here: bool,

    /// With --cwd/--here: match the directory exactly, not its subdirectories.
    #[clap(long)]
    pub exact: bool,

    /// Only commands run on this host.
    #[clap(long)]
    pub host: Option<String>,

    /// Only commands run on this git branch.
    #[clap(long)]
    pub branch: Option<String>,

    /// Only commands from the last DURATION, e.g. `90s`, `30m`, `2h`, `7d`, `2w`.
    #[clap(long, value_name = "DURATION", value_parser = parse_duration)]
    pub since: Option<Duration>,

    /// Maximum number of results, 0 for all.
    #[clap(long, default_value_t = 50)]
    pub limit: usize,

    /// Print one JSON object per line.
    #[clap(long)]
    pub json: bool,

    /// Print what the query means instead of searching.
    #[clap(long)]
    pub explain: bool,

    /// Print the recorded output of the command with this ID.
    #[clap(long, value_name = "ID")]
    pub output: Option<i64>,

    /// History database to use instead of the default.
    #[clap(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub db: Option<PathBuf>,

    #[clap(subcommand)]
    pub command: Option<HistoryCommand>,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum HistoryCommand {
    /// Delete recorded history.
    Purge(PurgeOptions),
}

#[derive(Args, Debug, PartialEq, Eq)]
pub struct PurgeOptions {
    /// Only delete commands older than DURATION, everything when omitted.
    #[clap(long, value_name = "DURATION", value_parser = parse_duration)]
    pub before: Option<Duration>,

    /// Do not ask for confirmation.
    #[clap(short, long)]
    pub yes: bool,

    /// History database to use instead of the default.
    #[clap(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub db: Option<PathBuf>,
}

impl HistoryOptions {
    /// Database given with `--db`.
    fn db(&self) -> Option<&Path> {
        match &self.command {
            Some(HistoryCommand::Purge(purge)) => purge.db.as_deref(),
            None => self.db.as_deref(),
        }
    }
}

/// The database a terminal started with the same `global` options records to.
///
/// Unlike the terminal this does not go on without a broken configuration file: that would search
/// the wrong database, or even delete from it.
fn configured_database(global: &mut Options) -> io::Result<PathBuf> {
    let config = match config::config_path(global) {
        Some(path) => config::reload(&path, global)
            .map_err(|err| other(format!("cannot load {}: {err}", path.display())))?,
        None => {
            let mut config = UiConfig::default();
            global.override_config(&mut config);
            config
        },
    };
    Ok(config.history.database_path())
}

/// Entry point of the subcommand. Exits the process with status 1 on errors.
///
/// `global` are the options in front of `history`.
pub fn run(options: HistoryOptions, mut global: Options) {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let stderr = io::stderr();
    let database = match options.db() {
        Some(path) => Ok(path.to_owned()),
        None => configured_database(&mut global),
    };
    let result = database.and_then(|database| {
        execute(
            &options,
            &database,
            SystemTime::now(),
            &mut stdin.lock(),
            &mut stdout.lock(),
            &mut stderr.lock(),
        )
    });
    match result {
        Ok(()) => (),
        // The reader went away (`| head`).
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => (),
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        },
    }
}

/// Run the subcommand against explicit streams.
fn execute(
    options: &HistoryOptions,
    path: &Path,
    now: SystemTime,
    input: &mut impl BufRead,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<()> {
    match &options.command {
        Some(HistoryCommand::Purge(purge)) => self::purge(purge, path, now, input, out, err),
        None => search(options, path, now, out, err),
    }
}

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn search(
    options: &HistoryOptions,
    path: &Path,
    now: SystemTime,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<()> {
    if options.explain {
        let query = build_query(options, now, err)?.query;
        let conditions = query.describe(format_time);
        if conditions.is_empty() {
            writeln!(out, "every command")?;
        }
        for condition in conditions {
            writeln!(out, "{condition}")?;
        }
        return Ok(());
    }

    if !path.exists() {
        if options.output.is_some() {
            return Err(other(format!("no history database at {}", path.display())));
        }
        writeln!(err, "No history recorded yet ({} does not exist).", path.display())?;
        return Ok(());
    }
    let store = Store::open_read_only(path).map_err(other)?;

    if let Some(id) = options.output {
        let stored = store
            .get(id)
            .map_err(other)?
            .ok_or_else(|| other(format!("no command with ID {id}")))?;
        if options.json {
            writeln!(out, "{}", Value::Object(stored_to_json(&stored)))?;
        } else {
            out.write_all(stored.output.as_bytes())?;
        }
        return Ok(());
    }

    let query = build_query(options, now, err)?.query;
    let found = store.search(&query).map_err(other)?;
    if let Some(note) = found.note {
        writeln!(err, "note: {note}")?;
    }
    let rows = found.rows;
    if options.json {
        for row in &rows {
            writeln!(out, "{}", Value::Object(summary_to_json(row)))?;
        }
    } else if rows.is_empty() {
        writeln!(err, "No matching commands.")?;
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        out.write_all(format_table(&rows, home.as_deref()).as_bytes())?;
    }
    Ok(())
}

/// Read the query and add the filters given as options. Problems are reported on `err`.
///
/// An option gives way to a filter by the same property in the query, which was written for this
/// search.
fn build_query(
    options: &HistoryOptions,
    now: SystemTime,
    err: &mut impl Write,
) -> io::Result<Parsed> {
    let text = options.text.join(" ");
    let cwd = current_directory().ok();
    let context = Context {
        host: local_hostname(),
        home: home::home_dir(),
        branch: cwd.as_deref().and_then(git_context).and_then(|git| git.branch),
        cwd,
        now,
        utc_offset,
    };
    let mut parsed = parse(&text, &context);
    for diagnostic in &parsed.diagnostics {
        writeln!(err, "warning: {}", diagnostic.message)?;
    }

    // Whether to use an option.
    let mut wins = |option: Option<&str>, key: Key| -> io::Result<bool> {
        let Some(option) = option else { return Ok(false) };
        let token = parsed.filters(key).find(|token| token.used && !token.negated);
        if let Some(token) = token {
            let token = &text[token.span.clone()];
            writeln!(err, "note: --{option} is ignored, the query has {token}")?;
        }
        Ok(token.is_none())
    };
    let directory = options.cwd.as_ref().map(|_| "cwd").or(options.here.then_some("here"));
    let exit = options.failed.then_some("failed").or(options.succeeded.then_some("succeeded"));
    let use_directory = wins(directory, Key::Dir)?;
    let use_exit = wins(exit, Key::Exit)?;
    let use_host = wins(options.host.as_ref().map(|_| "host"), Key::Host)?;
    let use_branch = wins(options.branch.as_ref().map(|_| "branch"), Key::Branch)?;
    let use_since = wins(options.since.as_ref().map(|_| "since"), Key::Since)?;

    let query = &mut parsed.query;
    if use_directory {
        let path = match &options.cwd {
            Some(path) => absolute(path)?,
            None => current_directory()?,
        };
        let filter = if options.exact { CwdFilter::Exact(path) } else { CwdFilter::Prefix(path) };
        query.cwd.include = vec![filter];
    }
    if use_exit {
        let filter = if options.failed { ExitFilter::Failed } else { ExitFilter::Succeeded };
        query.exit.include = vec![filter];
    }
    if let Some(host) = options.host.as_ref().filter(|_| use_host) {
        query.host.include = vec![HostFilter::Like(Pattern::literal(host))];
    }
    if let Some(branch) = options.branch.as_ref().filter(|_| use_branch) {
        query.branch.include = vec![BranchFilter::Is(branch.clone())];
    }
    if let Some(since) = options.since.filter(|_| use_since) {
        query.since.include = vec![now.checked_sub(since).unwrap_or(UNIX_EPOCH)];
    }
    query.limit = (options.limit > 0).then_some(options.limit);
    Ok(parsed)
}

/// The shell's idea of the current directory, which keeps symlinks, as `$PWD` if it is the same
/// directory as the process's.
fn current_directory() -> io::Result<PathBuf> {
    let physical = std::env::current_dir()?;
    if let Some(pwd) = std::env::var_os("PWD").map(PathBuf::from).filter(|pwd| pwd.is_absolute())
        && matches!((pwd.canonicalize(), physical.canonicalize()), (Ok(a), Ok(b)) if a == b)
    {
        return Ok(pwd);
    }
    Ok(physical)
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() { Ok(path.to_owned()) } else { Ok(current_directory()?.join(path)) }
}

fn purge(
    options: &PurgeOptions,
    path: &Path,
    now: SystemTime,
    input: &mut impl BufRead,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<()> {
    if !path.exists() {
        writeln!(err, "No history recorded yet ({} does not exist).", path.display())?;
        return Ok(());
    }
    let mut store = Store::open(path).map_err(other)?;

    let before = options.before.map(|age| now.checked_sub(age).unwrap_or(UNIX_EPOCH));
    let count = match before {
        Some(before) => store.count_before(before),
        None => store.count(),
    }
    .map_err(other)?;
    if count == 0 {
        writeln!(out, "Nothing to delete.")?;
        return Ok(());
    }

    if !options.yes {
        let scope = if options.before.is_some() { "matching " } else { "" };
        write!(err, "Delete {count} {scope}recorded commands from {}? [y/N] ", path.display())?;
        err.flush()?;
        let mut answer = String::new();
        input.read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes" | "YES") {
            writeln!(out, "Aborted.")?;
            return Ok(());
        }
    }

    let deleted = store.purge(before).map_err(other)?;
    writeln!(out, "Deleted {deleted} commands.")?;
    Ok(())
}

// --------------------------------------------------------------------------------- formatting

/// Fields of a JSON line. The names are a stable interface.
fn summary_to_json(row: &CommandSummary) -> Map<String, Value> {
    let Value::Object(map) = json!({
        "id": row.id,
        "session_id": row.session_id,
        "block_id": row.block.0,
        "command": row.command,
        "cwd": row.cwd.as_ref().map(|cwd| cwd.to_string_lossy().into_owned()),
        "host": row.host,
        "git_branch": row.git_branch,
        "git_commit": row.git_commit,
        "exit_code": row.exit_code,
        "started_at": row.started_at_ms(),
        "duration_ms": u64::try_from(row.duration.as_millis()).unwrap_or(u64::MAX),
        "output_truncated_bytes": row.output_truncated_bytes,
        "total_lines": row.total_lines,
        "scopes": row.scopes.iter().map(scope_to_json).collect::<Vec<_>>(),
        "flags": CommandFlag::of(&row.flags).map(CommandFlag::name).collect::<Vec<_>>(),
    }) else {
        unreachable!("json! of an object literal is an object")
    };
    map
}

fn stored_to_json(stored: &StoredCommand) -> Map<String, Value> {
    let mut map = summary_to_json(&stored.summary);
    map.insert("output".into(), Value::String(stored.output.clone()));
    map
}

const CWD_WIDTH: usize = 28;

/// Aligned columns: id, status, start, duration, directory, command.
fn format_table(rows: &[CommandSummary], home: Option<&Path>) -> String {
    let cells: Vec<[String; 6]> = rows
        .iter()
        .map(|row| {
            let mark = match row.exit_code {
                Some(0) => "✓",
                Some(_) => "✗",
                None => "·",
            };
            [
                row.id.to_string(),
                mark.to_owned(),
                format_time(row.started_at),
                format_duration(row.duration),
                format_cwd(row.cwd.as_deref(), home),
                row.command.replace('\n', "↵"),
            ]
        })
        .collect();

    let width =
        |column: usize| cells.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let (id_width, time_width, duration_width, cwd_width) =
        (width(0), width(2), width(3), width(4));

    let mut table = String::new();
    for row in &cells {
        table.push_str(&format!(
            "{:>id_width$}  {}  {:<time_width$}  {:>duration_width$}  {:<cwd_width$}  {}\n",
            row[0], row[1], row[2], row[3], row[4], row[5],
        ));
    }
    table
}

fn format_cwd(cwd: Option<&Path>, home: Option<&Path>) -> String {
    let Some(cwd) = cwd else { return "-".into() };
    let shown = match home.and_then(|home| cwd.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => cwd.display().to_string(),
    };
    let length = shown.chars().count();
    if length > CWD_WIDTH {
        let tail: String = shown.chars().skip(length - (CWD_WIDTH - 1)).collect();
        format!("…{tail}")
    } else {
        shown
    }
}

pub fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1000 {
        format!("{millis}ms")
    } else if millis < 60_000 {
        format!("{:.1}s", millis as f64 / 1000.0)
    } else if millis < 3_600_000 {
        format!("{}m{:02}s", millis / 60_000, millis / 1000 % 60)
    } else {
        format!("{}h{:02}m", millis / 3_600_000, millis / 60_000 % 60)
    }
}

/// `YYYY-MM-DD HH:MM` in local time.
fn format_time(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    let (year, month, day, hour, minute) = local_time_parts(secs);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Seconds local time is ahead of UTC at a Unix time.
#[cfg(unix)]
pub fn utc_offset(secs: i64) -> i64 {
    let time = secs as libc::time_t;
    // SAFETY: `tm` is plain data and `localtime_r` only writes to it.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&time, &mut tm).is_null() { 0 } else { tm.tm_gmtoff as i64 }
    }
}

#[cfg(not(unix))]
pub fn utc_offset(_secs: i64) -> i64 {
    0
}

/// Year, month, day, hour and minute of a Unix time in the local time zone.
#[cfg(unix)]
pub fn local_time_parts(secs: i64) -> (i64, u32, u32, u32, u32) {
    let time = secs as libc::time_t;
    // SAFETY: `tm` is plain data and `localtime_r` only writes to it.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&time, &mut tm).is_null() {
            return utc_time_parts(secs);
        }
        tm
    };
    (
        i64::from(tm.tm_year) + 1900,
        tm.tm_mon as u32 + 1,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
    )
}

#[cfg(not(unix))]
pub fn local_time_parts(secs: i64) -> (i64, u32, u32, u32, u32) {
    utc_time_parts(secs)
}

fn utc_time_parts(secs: i64) -> (i64, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, (rest / 3600) as u32, (rest % 3600 / 60) as u32)
}

/// Parse `90s`, `30m`, `2h`, `7d`, `2w`.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 =
        number.parse().map_err(|_| format!("`{text}` is not a duration like 2h or 7d"))?;
    let seconds = match unit.trim() {
        "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        "w" | "week" | "weeks" => 7 * 86_400,
        "" => return Err(format!("`{text}` needs a unit: s, m, h, d or w")),
        other => return Err(format!("unknown duration unit `{other}`, use s, m, h, d or w")),
    };
    number
        .checked_mul(seconds)
        .map(Duration::from_secs)
        .ok_or_else(|| format!("`{text}` is too large"))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use clap::{Parser, Subcommand};
    use claritty_core::{
        BlockId, CapturedOutput, CommandRecord, ScopeKind, ScopeLevel, ScopeTarget,
    };
    use claritty_store::{GitContext, NewCommand};

    use super::*;
    use crate::cli::Subcommands;

    #[derive(Parser, Debug)]
    struct TestCli {
        #[clap(subcommand)]
        command: TestCommand,
    }

    #[derive(Subcommand, Debug)]
    enum TestCommand {
        History(HistoryOptions),
    }

    fn parse(args: &[&str]) -> Result<HistoryOptions, clap::Error> {
        let args = ["alacritty", "history"].into_iter().chain(args.iter().copied());
        TestCli::try_parse_from(args).map(|cli| match cli.command {
            TestCommand::History(options) => options,
        })
    }

    #[test]
    fn parses_defaults() {
        let options = parse(&[]).unwrap();
        assert_eq!(options.limit, 50);
        assert!(options.text.is_empty());
        assert!(!options.failed && !options.json && options.command.is_none());
    }

    #[test]
    fn parses_filters() {
        let options = parse(&[
            "cargo", "test", "--failed", "--cwd", "/tmp/x", "--host", "box", "--branch", "main",
            "--since", "2h", "--limit", "5", "--json",
        ])
        .unwrap();
        assert_eq!(options.text, ["cargo", "test"]);
        assert!(options.failed && options.json);
        assert_eq!(options.cwd.as_deref(), Some(Path::new("/tmp/x")));
        assert_eq!(options.host.as_deref(), Some("box"));
        assert_eq!(options.branch.as_deref(), Some("main"));
        assert_eq!(options.since, Some(Duration::from_secs(7200)));
        assert_eq!(options.limit, 5);

        let options = parse(&["--here", "--exact", "--succeeded", "--output", "12"]).unwrap();
        assert!(options.here && options.exact && options.succeeded);
        assert_eq!(options.output, Some(12));
    }

    #[test]
    fn parses_purge() {
        let options = parse(&["purge", "--before", "30d", "--yes"]).unwrap();
        assert_eq!(
            options.command,
            Some(HistoryCommand::Purge(PurgeOptions {
                before: Some(Duration::from_secs(30 * 86_400)),
                yes: true,
                db: None,
            }))
        );
        assert!(matches!(
            parse(&["purge"]).unwrap().command,
            Some(HistoryCommand::Purge(PurgeOptions { before: None, yes: false, .. }))
        ));
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse(&["--failed", "--succeeded"]).is_err());
        assert!(parse(&["--cwd", "/a", "--here"]).is_err());
        assert!(parse(&["--since", "soon"]).is_err());
        assert!(parse(&["--since", "5"]).is_err());
        assert!(parse(&["--limit", "many"]).is_err());
        // The subcommand must come first; later it is just a search word.
        assert_eq!(parse(&["--failed", "purge"]).unwrap().text, ["purge"]);
        assert!(parse(&["purge", "--failed"]).is_err());
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_duration("30m"), Ok(Duration::from_secs(1800)));
        assert_eq!(parse_duration("2h"), Ok(Duration::from_secs(7200)));
        assert_eq!(parse_duration("7d"), Ok(Duration::from_secs(604_800)));
        assert_eq!(parse_duration("2w"), Ok(Duration::from_secs(1_209_600)));
        assert!(parse_duration("").is_err());
        assert!(parse_duration("h").is_err());
        assert!(parse_duration("3x").is_err());
        assert!(parse_duration("-3h").is_err());
        assert!(parse_duration("99999999999999999999d").is_err());
        assert!(parse_duration("18446744073709551615w").is_err());
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc_time_parts(0), (1970, 1, 1, 0, 0));
        assert_eq!(utc_time_parts(951_782_400 + 3600 * 13 + 60 * 7), (2000, 2, 29, 13, 7));
        assert_eq!(utc_time_parts(1_700_000_000), (2023, 11, 14, 22, 13));
        assert_eq!(utc_time_parts(-1), (1969, 12, 31, 23, 59));
    }

    #[test]
    fn duration_and_cwd_formats() {
        assert_eq!(format_duration(Duration::from_millis(350)), "350ms");
        assert_eq!(format_duration(Duration::from_millis(1500)), "1.5s");
        assert_eq!(format_duration(Duration::from_secs(125)), "2m05s");
        assert_eq!(format_duration(Duration::from_secs(3 * 3600 + 5 * 60)), "3h05m");

        let home = Path::new("/home/u");
        assert_eq!(format_cwd(Some(Path::new("/home/u/proj")), Some(home)), "~/proj");
        assert_eq!(format_cwd(Some(Path::new("/home/u")), Some(home)), "~");
        assert_eq!(format_cwd(Some(Path::new("/home/user2")), Some(home)), "/home/user2");
        assert_eq!(format_cwd(None, Some(home)), "-");
        let long =
            format_cwd(Some(Path::new("/very/long/directory/name/that/does/not/fit/here")), None);
        assert_eq!(long.chars().count(), CWD_WIDTH);
        assert!(long.starts_with('…') && long.ends_with("not/fit/here"));
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn fixture(dir: &Path) -> PathBuf {
        let path = dir.join("history.db");
        let mut store = Store::open(&path).unwrap();
        let me = ScopeTarget { user: Some("me".into()), ..Default::default() };
        let sudo: Arc<[_]> = Arc::new([ScopeLevel::new(ScopeKind::Sudo, &me)]);
        let rows = [
            ("cargo build", "/home/u/proj", Some(0), 1000, "laptop", Some("main"), "Compiling\n"),
            ("cargo test", "/home/u/proj", Some(101), 2000, "laptop", Some("main"), "FAILED\n"),
            ("echo \"quoted\"\nmore", "/srv", None, 3000, "box", None, "quoted\n"),
        ];
        for (command, cwd, exit, started, host, branch, output) in rows {
            let record = CommandRecord {
                block: BlockId(started),
                command: command.into(),
                cwd: Some(cwd.into()),
                host: Some(host.into()),
                scopes: if host == "box" { sudo.clone() } else { Default::default() },
                is_scope_uncertain: false,
                exit_code: exit,
                started_at: at(started),
                duration: Duration::from_millis(started * 2),
                output: CapturedOutput { text: output.into(), truncated_bytes: 0, total_lines: 1 },
                flags: Default::default(),
            };
            let git = branch.map(|b| GitContext { branch: Some(b.into()), commit: None });
            store.insert(&NewCommand { record, session_id: "sess".into(), git }).unwrap();
        }
        path
    }

    fn run_with(options: &HistoryOptions, now: u64, input: &str) -> (String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let path = options.db().unwrap();
        execute(options, path, at(now), &mut input.as_bytes(), &mut out, &mut err).unwrap();
        (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn json_output() {
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture(tmp.path());
        let mut options = parse(&["cargo", "--json"]).unwrap();
        options.db = Some(db.clone());
        let (out, err) = run_with(&options, 5000, "");
        assert_eq!(err, "");

        let lines: Vec<Value> =
            out.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            json!({
                "id": 2,
                "session_id": "sess",
                "block_id": 2000,
                "command": "cargo test",
                "cwd": "/home/u/proj",
                "host": "laptop",
                "git_branch": "main",
                "git_commit": null,
                "exit_code": 101,
                "started_at": 2_000_000,
                "duration_ms": 4000,
                "output_truncated_bytes": 0,
                "total_lines": 1,
                "scopes": [],
                "flags": [],
            })
        );
        assert_eq!(lines[1]["command"], "cargo build");

        // One line per object even for multi-line commands.
        let mut options = parse(&["--json", "--host", "box"]).unwrap();
        options.db = Some(db.clone());
        let (out, _) = run_with(&options, 5000, "");
        assert_eq!(out.lines().count(), 1);
        let value: Value = serde_json::from_str(out.trim_end()).unwrap();
        assert_eq!(value["command"], "echo \"quoted\"\nmore");
        assert_eq!(value["exit_code"], Value::Null);
        assert_eq!(value["scopes"], json!([{ "kind": "sudo", "label": "me", "user": "me" }]));

        // `--output --json` adds the output.
        let mut options = parse(&["--json", "--output", "2"]).unwrap();
        options.db = Some(db);
        let (out, _) = run_with(&options, 5000, "");
        let value: Value = serde_json::from_str(out.trim_end()).unwrap();
        assert_eq!(value["output"], "FAILED\n");
        assert_eq!(value["id"], 2);
    }

    #[test]
    fn filters_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture(tmp.path());
        let commands = |args: &[&str], now: u64| {
            let mut options = parse(args).unwrap();
            options.db = Some(db.clone());
            let (out, _) = run_with(&options, now, "");
            out.lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(commands(&["--json", "--failed"], 5000), [2]);
        assert_eq!(commands(&["--json", "--succeeded"], 5000), [1]);
        assert_eq!(commands(&["--json", "--cwd", "/home/u"], 5000), [2, 1]);
        assert_eq!(commands(&["--json", "--cwd", "/home/u", "--exact"], 5000), Vec::<i64>::new());
        assert_eq!(commands(&["--json", "--branch", "main"], 5000), [2, 1]);
        // 5000 - 3500 = 1500: only commands started at or after t=1500.
        assert_eq!(commands(&["--json", "--since", "3500s"], 5000), [3, 2]);
        assert_eq!(commands(&["--json", "--limit", "1"], 5000), [3]);
        assert_eq!(commands(&["--json", "--limit", "0"], 5000), [3, 2, 1]);
    }

    #[test]
    fn query_language() {
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture(tmp.path());
        let run = |args: &[&str]| {
            let mut options = parse(args).unwrap();
            options.db = Some(db.clone());
            options.json = !options.explain;
            let (out, err) = run_with(&options, 5000, "");
            if options.explain {
                return (out.lines().map(str::to_owned).collect(), err);
            }
            let ids = out
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].to_string());
            (ids.collect::<Vec<_>>(), err)
        };

        assert_eq!(run(&["\"cargo test\""]).0, ["2"]);
        assert_eq!(run(&["cargo", "!test"]).0, ["1"]);
        assert_eq!(run(&["--limit", "9", "--", "-cargo"]).0, ["3"]);
        assert_eq!(run(&["dir:pro*", "took:>3s"]).0, ["2"]);
        let (rows, err) = run(&["out:failed"]);
        assert_eq!((rows, err.as_str()), (vec!["2".to_owned()], ""));
        assert_eq!(run(&["host:lap*,box", "exit:ok"]).0, ["1"]);

        // Options and filters are combined, unless they are about the same.
        assert_eq!(run(&["--failed", "host:laptop"]).0, ["2"]);
        assert_eq!(run(&["--cwd", "/home", "!host:x", "!dir:proj"]).0, Vec::<String>::new());
        let (rows, err) = run(&["--failed", "exit:0"]);
        assert_eq!(rows, ["1"]);
        assert_eq!(err, "note: --failed is ignored, the query has exit:0\n");
        let (rows, err) = run(&["--cwd", "/srv", "dir:*"]);
        assert_eq!(rows.len(), 3);
        assert!(err.contains("--cwd is ignored"));

        // Problems are no reason to find nothing.
        let (rows, err) = run(&["cargo", "since:banana"]);
        assert_eq!(rows, ["2", "1"]);
        assert!(err.starts_with("warning: since:banana is ignored"), "{err}");

        let explain = ["--explain", "cargo", "!x", "--failed", "host:a*,b", "took:>3s", "exit:q"];
        let (lines, err) = run(&explain);
        assert_eq!(
            lines,
            [
                "command matches cargo",
                "not: command matches x",
                "host matches a* or matches b",
                "exit status is not 0",
                "duration > 3s",
            ]
        );
        assert!(err.contains("exit:q is ignored"));
        assert_eq!(run(&["--explain"]).0, ["every command"]);
    }

    #[test]
    fn here_uses_current_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture(tmp.path());
        let mut options = parse(&["--here", "--json"]).unwrap();
        options.db = Some(db);
        let (out, _) = run_with(&options, 5000, "");
        assert_eq!(out, "", "the test's working directory has no history");
    }

    #[test]
    fn human_output() {
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture(tmp.path());
        let mut options = parse(&[]).unwrap();
        options.db = Some(db);
        let (out, _) = run_with(&options, 5000, "");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("3  ·  "), "{:?}", lines[0]);
        assert!(lines[0].contains("/srv") && lines[0].ends_with("echo \"quoted\"↵more"));
        assert!(
            lines[1].starts_with("2  ✗  ") && lines[1].ends_with("cargo test"),
            "{:?}",
            lines[1]
        );
        assert!(lines[2].starts_with("1  ✓  ") && lines[2].ends_with("cargo build"));
        assert!(lines[2].contains("2.0s"));
        // Everything before the command is padded to the same width.
        let prefix = |line: &str, command: &str| line.chars().count() - command.chars().count();
        assert_eq!(prefix(lines[1], "cargo test"), prefix(lines[2], "cargo build"));
        assert_eq!(prefix(lines[0], "echo \"quoted\"↵more"), prefix(lines[2], "cargo build"));
    }

    #[test]
    fn database_of_the_configuration() {
        let tmp = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = tmp.path().join(name);
            std::fs::write(&path, text).unwrap();
            path.into_os_string().into_string().unwrap()
        };
        let database = |args: &[&str]| {
            let args = ["alacritty"].iter().chain(args);
            let mut global = Options::try_parse_from(args).unwrap();
            // As in `Options::new`, which reads the real command line.
            global.config_options = global.window_options.config_overrides();
            assert!(matches!(global.subcommands.take(), Some(Subcommands::History(_))));
            configured_database(&mut global)
        };

        let config = file("a.toml", "[history]\npath = '/data/h.db'");
        assert_eq!(
            database(&["--config-file", &config, "history"]).unwrap(),
            Path::new("/data/h.db")
        );
        // Also from an import, below the home directory, or on the command line.
        let config = file("b.toml", "general.import = ['a.toml']");
        assert_eq!(
            database(&["--config-file", &config, "history"]).unwrap(),
            Path::new("/data/h.db")
        );
        let home_config = file("c.toml", "[history]\npath = '~/h.db'");
        assert_eq!(
            database(&["--config-file", &home_config, "history"]).unwrap(),
            home::home_dir().unwrap().join("h.db")
        );
        let option = "history.path='/other.db'";
        assert_eq!(
            database(&["-o", option, "--config-file", &config, "history"]).unwrap(),
            Path::new("/other.db")
        );
        let config = file("empty.toml", "");
        assert_eq!(
            database(&["--config-file", &config, "history"]).unwrap(),
            claritty_store::default_db_path()
        );

        // Never fall back to another database.
        let config = file("broken.toml", "[history");
        assert!(database(&["--config-file", &config, "history", "purge"]).is_err());
        assert!(database(&["--config-file", "/does/not/exist.toml", "history"]).is_err());
    }

    #[test]
    fn db_option_wins() {
        assert_eq!(parse(&["--db", "/x"]).unwrap().db(), Some(Path::new("/x")));
        assert_eq!(parse(&["purge", "--db", "/x"]).unwrap().db(), Some(Path::new("/x")));
        assert_eq!(parse(&["purge"]).unwrap().db(), None);
    }

    #[test]
    fn output_command() {
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture(tmp.path());
        let mut options = parse(&["--output", "1"]).unwrap();
        options.db = Some(db.clone());
        assert_eq!(run_with(&options, 5000, "").0, "Compiling\n");

        options.output = Some(99);
        let mut out = Vec::new();
        let error = execute(&options, &db, at(1), &mut "".as_bytes(), &mut out, &mut Vec::new())
            .unwrap_err();
        assert!(error.to_string().contains("no command with ID 99"));
    }

    #[test]
    fn missing_database_is_not_an_error_for_searches() {
        let tmp = tempfile::tempdir().unwrap();
        let mut options = parse(&[]).unwrap();
        options.db = Some(tmp.path().join("none.db"));
        let (out, err) = run_with(&options, 1, "");
        assert_eq!(out, "");
        assert!(err.contains("No history recorded yet"));
        assert!(!tmp.path().join("none.db").exists(), "must not create the database");
    }

    #[test]
    fn purge_confirmation_and_deletion() {
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture(tmp.path());
        let purge_args = |args: &[&str]| {
            let mut options = parse(args).unwrap();
            let Some(HistoryCommand::Purge(purge)) = &mut options.command else { panic!() };
            purge.db = Some(db.clone());
            options
        };

        // Declined.
        let (out, err) = run_with(&purge_args(&["purge"]), 5000, "n\n");
        assert_eq!(out.trim(), "Aborted.");
        assert!(err.contains("Delete 3 recorded commands"));
        assert_eq!(Store::open(&db).unwrap().count().unwrap(), 3);

        // Older than 3000 s at now = 5000: started before t=2000, which is only the first.
        let (out, _) = run_with(&purge_args(&["purge", "--before", "3000s", "--yes"]), 5000, "");
        assert_eq!(out.trim(), "Deleted 1 commands.");
        assert_eq!(Store::open(&db).unwrap().count().unwrap(), 2);

        // Confirmed interactively.
        let (out, _) = run_with(&purge_args(&["purge"]), 5000, "y\n");
        assert_eq!(out.trim(), "Deleted 2 commands.");
        assert_eq!(Store::open(&db).unwrap().count().unwrap(), 0);

        let (out, _) = run_with(&purge_args(&["purge", "--yes"]), 5000, "");
        assert_eq!(out.trim(), "Nothing to delete.");
    }
}
