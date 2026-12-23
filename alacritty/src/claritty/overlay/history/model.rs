//! Filters, texts and other pure logic of the history palette.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use unicode_width::UnicodeWidthChar;

use claritty_store::{CwdFilter, ExitFilter, Query};

use crate::claritty::history_cli::local_time_parts;

/// Characters of a command line that are shown at most, before eliding it to the width.
const MAX_COMMAND_CHARS: usize = 400;

/// Columns between tab stops in recorded output.
const TAB_WIDTH: usize = 8;

/// How far back to search.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TimeWindow {
    #[default]
    Any,
    Day,
    Week,
    Month,
}

impl TimeWindow {
    fn duration(self) -> Option<Duration> {
        let days = match self {
            Self::Any => return None,
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
        };
        Some(Duration::from_secs(days * 24 * 60 * 60))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "time: any",
            Self::Day => "last 24 h",
            Self::Week => "last 7 days",
            Self::Month => "last 30 days",
        }
    }
}

/// The filter chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Filter {
    Directory,
    Exit,
    Host,
    Branch,
    Time,
}

impl Filter {
    pub const ALL: [Self; 5] = [Self::Directory, Self::Exit, Self::Host, Self::Branch, Self::Time];
}

/// Values the filters refer to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    /// Working directory of the shell.
    pub directory: Option<PathBuf>,
    /// Host the shell runs on.
    pub host: Option<String>,
    /// Git branch checked out in `directory`.
    pub branch: Option<String>,
}

/// State of the filter chips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filters {
    /// Only commands run in the current directory or below it.
    pub here: bool,
    pub exit: ExitFilter,
    pub this_host: bool,
    pub current_branch: bool,
    pub time: TimeWindow,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            here: true,
            exit: ExitFilter::Any,
            this_host: false,
            current_branch: false,
            time: TimeWindow::Any,
        }
    }
}

impl Filters {
    /// Switch a filter to its next setting. Returns `false` if there is nothing to filter by.
    pub fn cycle(&mut self, filter: Filter, context: &Context) -> bool {
        if !Self::available(filter, context) {
            return false;
        }
        match filter {
            Filter::Directory => self.here = !self.here,
            Filter::Exit => {
                self.exit = match self.exit {
                    ExitFilter::Any => ExitFilter::Failed,
                    ExitFilter::Failed => ExitFilter::Succeeded,
                    ExitFilter::Succeeded => ExitFilter::Any,
                };
            },
            Filter::Host => self.this_host = !self.this_host,
            Filter::Branch => self.current_branch = !self.current_branch,
            Filter::Time => {
                self.time = match self.time {
                    TimeWindow::Any => TimeWindow::Day,
                    TimeWindow::Day => TimeWindow::Week,
                    TimeWindow::Week => TimeWindow::Month,
                    TimeWindow::Month => TimeWindow::Any,
                };
            },
        }
        true
    }

    /// Whether the terminal told us what the filter needs to know.
    pub fn available(filter: Filter, context: &Context) -> bool {
        match filter {
            Filter::Directory => context.directory.is_some(),
            Filter::Host => context.host.is_some(),
            Filter::Branch => context.branch.is_some(),
            Filter::Exit | Filter::Time => true,
        }
    }

    /// Whether the filter narrows the results.
    pub fn active(&self, filter: Filter, context: &Context) -> bool {
        Self::available(filter, context)
            && match filter {
                Filter::Directory => self.here,
                Filter::Exit => self.exit != ExitFilter::Any,
                Filter::Host => self.this_host,
                Filter::Branch => self.current_branch,
                Filter::Time => self.time != TimeWindow::Any,
            }
    }

    pub fn label(&self, filter: Filter, context: &Context, home: Option<&Path>) -> String {
        let active = self.active(filter, context);
        match filter {
            Filter::Directory => match &context.directory {
                Some(directory) if active => {
                    format!("dir: {}", elide_start(&short_path(directory, home), 40))
                },
                _ => "dir: any".into(),
            },
            Filter::Exit => match self.exit {
                ExitFilter::Any => "exit: any".into(),
                ExitFilter::Failed => "exit: failed".into(),
                ExitFilter::Succeeded => "exit: ok".into(),
            },
            Filter::Host => match &context.host {
                Some(host) if active => format!("host: {}", elide_end(host, 24)),
                _ => "host: any".into(),
            },
            Filter::Branch => match &context.branch {
                Some(branch) if active => format!("branch: {}", elide_end(branch, 24)),
                _ => "branch: any".into(),
            },
            Filter::Time => self.time.label().into(),
        }
    }

    pub fn query(
        &self,
        text: &str,
        context: &Context,
        now: SystemTime,
        offset: usize,
        limit: usize,
    ) -> Query {
        let active = |filter| self.active(filter, context);
        let text = text.trim();
        Query {
            text: (!text.is_empty()).then(|| text.to_owned()),
            cwd: context
                .directory
                .clone()
                .filter(|_| active(Filter::Directory))
                .map(CwdFilter::Prefix),
            host: context.host.clone().filter(|_| active(Filter::Host)),
            exit: self.exit,
            branch: context.branch.clone().filter(|_| active(Filter::Branch)),
            since: self.time.duration().and_then(|duration| now.checked_sub(duration)),
            until: None,
            limit: Some(limit),
            offset,
        }
    }
}

/// `path` with the home directory written as `~`.
pub fn short_path(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// Cut text to `max` characters, dropping its end.
pub fn elide_end(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some(_) => text.chars().take(max.saturating_sub(1)).chain(['…']).collect(),
        None => text.to_owned(),
    }
}

/// Cut text to `max` characters, dropping its start.
pub fn elide_start(text: &str, max: usize) -> String {
    let length = text.chars().count();
    if length <= max {
        return text.to_owned();
    }
    let kept = max.saturating_sub(1);
    ['…'].into_iter().chain(text.chars().skip(length - kept)).collect()
}

/// A command line on a single line.
pub fn single_line(command: &str) -> String {
    let line: String = command
        .trim_end()
        .chars()
        .take(MAX_COMMAND_CHARS + 1)
        .map(|c| match c {
            '\n' => '↵',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    elide_end(&line, MAX_COMMAND_CHARS)
}

/// Where the terms of a search occur in `text`, sorted and without overlaps.
///
/// Ignores the case of ASCII letters only.
pub fn matches(text: &str, search: &str) -> Vec<Range<usize>> {
    let haystack = text.to_ascii_lowercase();
    let mut found: Vec<Range<usize>> = search
        .split_whitespace()
        .flat_map(|term| {
            let term = term.to_ascii_lowercase();
            haystack
                .match_indices(&term)
                .map(|(start, term)| start..start + term.len())
                .collect::<Vec<_>>()
        })
        .collect();
    found.sort_by_key(|range| (range.start, range.end));
    found.dedup_by(|next, previous| {
        let overlaps = next.start <= previous.end;
        if overlaps {
            previous.end = previous.end.max(next.end);
        }
        overlaps
    });
    found
}

/// A local date and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalTime {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
}

impl LocalTime {
    fn new(time: SystemTime) -> Self {
        let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
        let (year, month, day, hour, minute) = local_time_parts(seconds);
        Self { year, month, day, hour, minute }
    }

    /// Days since 1970-01-01 (Howard Hinnant's algorithm).
    fn day_number(self) -> i64 {
        let year = if self.month <= 2 { self.year - 1 } else { self.year };
        let era = year.div_euclid(400);
        let year_of_era = year.rem_euclid(400);
        let month = i64::from((self.month + 9) % 12);
        let day_of_year = (153 * month + 2) / 5 + i64::from(self.day) - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    fn weekday(self) -> &'static str {
        // 1970-01-01 was a Thursday.
        ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][self.day_number().rem_euclid(7) as usize]
    }

    fn month_name(self) -> &'static str {
        const NAMES: [&str; 12] =
            ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        NAMES.get(self.month.wrapping_sub(1) as usize).copied().unwrap_or("?")
    }
}

/// When a command ran, as seen from `now`.
pub fn relative_time(time: SystemTime, now: SystemTime) -> String {
    let age = now.duration_since(time).unwrap_or_default();
    format_relative(age, LocalTime::new(time), LocalTime::new(now))
}

fn format_relative(age: Duration, time: LocalTime, now: LocalTime) -> String {
    let minutes = age.as_secs() / 60;
    match minutes {
        0 => return "just now".into(),
        1..60 => return format!("{minutes} min ago"),
        _ => (),
    }
    match now.day_number() - time.day_number() {
        ..=0 => format!("{} h ago", minutes / 60),
        1 => "yesterday".into(),
        2..7 => format!("{} {:02}:{:02}", time.weekday(), time.hour, time.minute),
        _ if time.year == now.year => format!("{} {}", time.day, time.month_name()),
        _ => format!("{}-{:02}-{:02}", time.year, time.month, time.day),
    }
}

/// `1234567` as `1,234,567`.
pub fn group_digits(number: u64) -> String {
    let digits = number.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Make recorded output printable: tabs become spaces, other control characters go.
pub fn printable_output(output: &str) -> String {
    let mut text = String::with_capacity(output.len());
    let mut column = 0;
    for c in output.trim_end_matches(['\n', '\r']).chars() {
        match c {
            '\n' => {
                text.push(c);
                column = 0;
            },
            '\t' => {
                let spaces = TAB_WIDTH - column % TAB_WIDTH;
                text.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            },
            c if c.is_control() => (),
            c => {
                text.push(c);
                column += c.width().unwrap_or(0);
            },
        }
    }
    text
}

/// Break text into rows of at most `columns` columns.
pub fn wrap_rows(text: &str, columns: usize) -> Vec<Range<usize>> {
    let columns = columns.max(2);
    let mut rows = Vec::new();
    let mut offset = 0;
    for line in text.split('\n') {
        let (mut start, mut width) = (0, 0);
        for (index, c) in line.char_indices() {
            let c_width = c.width().unwrap_or(0);
            if width + c_width > columns {
                rows.push(offset + start..offset + index);
                (start, width) = (index, 0);
            }
            width += c_width;
        }
        rows.push(offset + start..offset + line.len());
        offset += line.len() + 1;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> Context {
        Context {
            directory: Some("/home/u/proj".into()),
            host: Some("laptop".into()),
            branch: Some("main".into()),
        }
    }

    #[test]
    fn default_filters_answer_what_ran_here() {
        let now = SystemTime::now();
        let query = Filters::default().query("  cargo test ", &context(), now, 0, 100);
        let expected = Query {
            text: Some("cargo test".into()),
            cwd: Some(CwdFilter::Prefix("/home/u/proj".into())),
            limit: Some(100),
            ..Query::default()
        };
        assert_eq!(query, expected);
        assert_eq!(Filters::default().query(" ", &context(), now, 0, 100).text, None);
    }

    #[test]
    fn every_filter_reaches_the_query() {
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86_400);
        let context = context();
        let mut filters = Filters::default();
        for filter in Filter::ALL {
            assert!(filters.cycle(filter, &context));
        }
        let expected = Query {
            text: None,
            cwd: None,
            host: Some("laptop".into()),
            exit: ExitFilter::Failed,
            branch: Some("main".into()),
            since: Some(now - Duration::from_secs(86_400)),
            until: None,
            limit: Some(50),
            offset: 200,
        };
        assert_eq!(filters.query("", &context, now, 200, 50), expected);
        assert_eq!(filters.label(Filter::Directory, &context, None), "dir: any");
        assert_eq!(filters.label(Filter::Branch, &context, None), "branch: main");
        assert_eq!(filters.label(Filter::Time, &context, None), "last 24 h");
    }

    #[test]
    fn filters_cycle_back() {
        let context = context();
        for (filter, settings) in
            [(Filter::Directory, 2), (Filter::Exit, 3), (Filter::Host, 2), (Filter::Time, 4)]
        {
            let mut filters = Filters::default();
            for step in 1..=settings {
                assert!(filters.cycle(filter, &context));
                assert_eq!(filters == Filters::default(), step == settings);
            }
        }
    }

    #[test]
    fn unknown_context_is_not_filtered_by() {
        let nothing = Context::default();
        let mut filters = Filters::default();
        assert!(!filters.cycle(Filter::Directory, &nothing));
        assert!(!filters.cycle(Filter::Branch, &nothing));
        filters.this_host = true;
        let query = filters.query("", &nothing, SystemTime::now(), 0, 10);
        assert_eq!(query, Query { limit: Some(10), ..Query::default() });
        assert_eq!(filters.label(Filter::Directory, &nothing, None), "dir: any");
    }

    #[test]
    fn relative_times() {
        let at = |month, day, hour, minute| LocalTime { year: 2026, month, day, hour, minute };
        // A Wednesday.
        let now = at(12, 23, 14, 30);
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        let day = 24 * 60;

        assert_eq!(format_relative(Duration::from_secs(59), now, now), "just now");
        assert_eq!(format_relative(minutes(2), at(12, 23, 14, 28), now), "2 min ago");
        assert_eq!(format_relative(minutes(59), at(12, 23, 13, 31), now), "59 min ago");
        assert_eq!(format_relative(minutes(330), at(12, 23, 9, 0), now), "5 h ago");
        assert_eq!(format_relative(minutes(900), at(12, 22, 23, 30), now), "yesterday");
        assert_eq!(format_relative(minutes(2 * day), at(12, 21, 16, 42), now), "Mon 16:42");
        assert_eq!(format_relative(minutes(6 * day), at(12, 17, 9, 5), now), "Thu 09:05");
        assert_eq!(format_relative(minutes(7 * day), at(12, 16, 14, 30), now), "16 Dec");
        let last_year = LocalTime { year: 2025, ..at(12, 24, 8, 0) };
        assert_eq!(format_relative(minutes(364 * day), last_year, now), "2025-12-24");

        // Shortly after midnight, and a clock that was set back.
        let midnight = at(12, 23, 0, 10);
        assert_eq!(format_relative(minutes(20), at(12, 22, 23, 50), midnight), "20 min ago");
        assert_eq!(relative_time(UNIX_EPOCH + minutes(5), UNIX_EPOCH), "just now");
    }

    #[test]
    fn day_numbers() {
        let date = |year, month, day| LocalTime { year, month, day, hour: 0, minute: 0 };
        assert_eq!(date(1970, 1, 1).day_number(), 0);
        assert_eq!(date(1969, 12, 31).day_number(), -1);
        assert_eq!(date(2000, 3, 1).day_number(), 11_017);
        assert_eq!(date(2026, 12, 23).weekday(), "Wed");
        assert_eq!(date(2024, 2, 29).weekday(), "Thu");
    }

    #[test]
    fn elision() {
        assert_eq!(elide_end("short", 5), "short");
        assert_eq!(elide_end("longer", 5), "long…");
        assert_eq!(elide_end("äöüß", 3), "äö…");
        assert_eq!(elide_start("/home/u", 7), "/home/u");
        assert_eq!(elide_start("/home/u/project", 9), "…/project");
        assert_eq!(single_line("for i in 1 2\ndo\techo\ndone\n"), "for i in 1 2↵do echo↵done");
        let long = single_line(&"x".repeat(100_000));
        assert_eq!(long.chars().count(), MAX_COMMAND_CHARS);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn paths_below_home() {
        let home = Some(Path::new("/home/u"));
        assert_eq!(short_path(Path::new("/home/u"), home), "~");
        assert_eq!(short_path(Path::new("/home/u/a"), home), "~/a");
        assert_eq!(short_path(Path::new("/home/user"), home), "/home/user");
    }

    #[test]
    fn matched_terms() {
        assert_eq!(matches("cargo test --test x", "TEST"), [6..10, 13..17]);
        assert_eq!(matches("cargo test", "test cargo"), [0..5, 6..10]);
        // Overlapping and touching ranges are merged.
        assert_eq!(matches("abcdef", "abc cde f"), vec![Range { start: 0, end: 6 }]);
        assert!(matches("ls", "").is_empty());
        assert_eq!(matches("äls", "ls"), vec![Range { start: 2, end: 4 }]);
    }

    #[test]
    fn digits() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(18_402), "18,402");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }

    #[test]
    fn output_rows() {
        assert_eq!(printable_output("a\tb\n\tc\x1b\r\n\n"), "a       b\n        c");
        let rows = |text: &str, columns| -> Vec<String> {
            wrap_rows(text, columns).into_iter().map(|row| text[row].to_owned()).collect()
        };
        assert_eq!(rows("abcdef\n\ngh", 4), ["abcd", "ef", "", "gh"]);
        assert_eq!(rows("abcd", 4), ["abcd"]);
        assert_eq!(rows("日本語", 5), ["日本", "語"]);
        assert_eq!(rows("", 4), [""]);
    }
}
