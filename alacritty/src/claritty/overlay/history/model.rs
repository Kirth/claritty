//! Filters, texts and other pure logic of the history palette.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use unicode_width::UnicodeWidthChar;

use claritty_core::ScopeLevel;
use claritty_store::{
    CwdFilter, Highlighter, Key, Parsed, Query, Token, TokenKind, parse, quoted, same_host,
    set_filter,
};

use crate::claritty::history_cli::{local_time_parts, utc_offset};
use crate::claritty::overlay::history::worker::Seen;

/// Characters of a command line that are shown at most, before eliding it to the width.
const MAX_COMMAND_CHARS: usize = 400;

/// Columns between tab stops in recorded output.
const TAB_WIDTH: usize = 8;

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

    /// Properties in the search the chip stands for.
    fn keys(self) -> &'static [Key] {
        match self {
            Self::Directory => &[Key::Dir],
            Self::Exit => &[Key::Exit],
            Self::Host => &[Key::Host],
            Self::Branch => &[Key::Branch],
            Self::Time => &[Key::Time, Key::Since, Key::Before],
        }
    }

    /// What the chip switches through, and how it is called, after not filtering at all.
    fn steps(self) -> &'static [(&'static str, &'static str)] {
        match self {
            // Not filtering is what has to be written, see [`Search::cycle`].
            Self::Directory => &[("dir:.", "")],
            Self::Exit => &[("exit:fail", "failed"), ("exit:ok", "ok")],
            Self::Host => &[("host:.", "")],
            Self::Branch => &[("branch:.", "")],
            Self::Time => &[
                ("time:1h", "last hour"),
                ("time:today", "today"),
                ("time:7d", "last 7 days"),
                ("time:30d", "last 30 days"),
            ],
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Directory => "dir",
            Self::Exit => "exit",
            Self::Host => "host",
            Self::Branch => "branch",
            Self::Time => "time",
        }
    }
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

impl Context {
    /// Whether there is something the chip can filter by.
    pub fn offers(&self, filter: Filter) -> bool {
        match filter {
            Filter::Directory => self.directory.is_some(),
            Filter::Host => self.host.is_some(),
            Filter::Branch => self.branch.is_some(),
            Filter::Exit | Filter::Time => true,
        }
    }
}

/// Something in the menu of a chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    /// What to write into the search, `None` to only take away what is there.
    pub filter: Option<String>,
    /// It is what the search has now.
    pub is_current: bool,
}

/// What a chip shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Any,
    /// One of the settings the chip switches through.
    Step(usize),
    /// Something else that was typed.
    Custom,
}

/// The text of the search and what it means.
#[derive(Debug, Clone, Default)]
pub struct Search {
    pub text: String,
    pub context: Context,
    pub parsed: Parsed,
    /// Only the current directory, because the text says nothing about directories.
    pub here: bool,
    /// Finds the terms in command lines and in output.
    pub commands: Highlighter,
    pub output: Highlighter,
}

impl Search {
    pub fn new(text: String, context: Context, now: SystemTime) -> Self {
        let mut parsed = parse(&text, &parse_context(&context, now));
        let directory = context.directory.clone().filter(|_| !parsed.uses(Key::Dir));
        let here = directory.is_some();
        parsed.query.cwd.include.extend(directory.map(CwdFilter::Prefix));
        let commands = Highlighter::commands(&parsed.query.words);
        let output = Highlighter::output(&parsed.query.output.include);
        Self { text, context, parsed, here, commands, output }
    }

    pub fn query(&self, offset: usize, limit: usize) -> Query {
        Query { offset, limit: Some(limit), ..self.parsed.query.clone() }
    }

    fn tokens(&self, filter: Filter) -> impl Iterator<Item = &Token> {
        filter.keys().iter().flat_map(|key| self.parsed.filters(*key))
    }

    /// Whether the chip can be switched.
    pub fn available(&self, filter: Filter) -> bool {
        self.context.offers(filter) || self.tokens(filter).next().is_some()
    }

    pub fn setting(&self, filter: Filter) -> Setting {
        if filter == Filter::Directory && self.here {
            return Setting::Step(0);
        }
        let mut tokens = self.tokens(filter).filter(|token| token.used);
        let Some(token) = tokens.next() else { return Setting::Any };
        if tokens.next().is_some() {
            return Setting::Custom;
        }
        let text = match &self.text[token.span.clone()] {
            "dir:*" => return Setting::Any,
            "exit:failed" => "exit:fail",
            "since:1h" => "time:1h",
            "since:today" => "time:today",
            "since:7d" | "since:1w" | "time:1w" => "time:7d",
            "since:30d" => "time:30d",
            text => text,
        };
        match filter.steps().iter().position(|(step, _)| *step == text) {
            Some(step) => Setting::Step(step),
            None => Setting::Custom,
        }
    }

    /// The text with the next setting of a chip, for a cursor at `cursor` (in bytes). `None` if
    /// there is nothing to filter by.
    pub fn cycle(&self, filter: Filter, cursor: usize) -> Option<(String, usize)> {
        if !self.available(filter) {
            return None;
        }
        let steps = filter.steps();
        let next = match (filter, self.setting(filter)) {
            // This directory is the default, all of them are not.
            (Filter::Directory, Setting::Any) if self.context.directory.is_some() => None,
            (Filter::Directory, _) => Some("dir:*"),
            (_, Setting::Any) if self.context.offers(filter) => Some(steps[0].0),
            (_, Setting::Any | Setting::Custom) => None,
            (_, Setting::Step(step)) => steps.get(step + 1).map(|(text, _)| *text),
        };
        Some(set_filter(&self.text, cursor, filter.keys(), next))
    }

    /// What the menu of a chip offers.
    pub fn choices(&self, filter: Filter, seen: &Seen) -> Vec<Choice> {
        let context = &self.context;
        let mut choices: Vec<(String, Option<String>)> = Vec::new();
        let mut add = |label: &str, filter: &str| {
            choices.push((label.into(), Some(filter.into())));
        };
        match filter {
            Filter::Directory if context.directory.is_none() => (),
            Filter::Directory => {
                add("here", "dir:=.");
                // What is searched when nothing is said about directories.
                choices.push(("here and below".into(), None));
                choices.push(("any".into(), Some("dir:*".into())));
            },
            Filter::Exit => {
                add("ok", "exit:ok");
                add("failed", "exit:fail");
            },
            Filter::Host => {
                if let Some(host) = &context.host {
                    add(&format!("this host ({host})"), "host:.");
                }
                let is_here =
                    |other: &str| context.host.as_ref().is_some_and(|host| same_host(host, other));
                for host in seen.hosts.iter().filter(|host| !is_here(host)) {
                    add(host, &format!("host:{}", quoted(host)));
                }
            },
            Filter::Branch => {
                if let Some(branch) = &context.branch {
                    add(&format!("current ({branch})"), "branch:.");
                }
                for branch in &seen.branches {
                    if context.branch.as_ref() != Some(branch) {
                        add(branch, &format!("branch:{}", quoted(branch)));
                    }
                }
            },
            Filter::Time => filter.steps().iter().for_each(|(filter, label)| add(label, filter)),
        }
        if filter != Filter::Directory || context.directory.is_none() {
            choices.push(("any".into(), None));
        }

        let setting = self.setting(filter);
        let mut tokens = self.tokens(filter).filter(|token| token.used);
        let token = tokens.next().filter(|_| tokens.next().is_none());
        let token = token.map(|token| &self.text[token.span.clone()]);
        let is_current = |choice: Option<&str>| match (setting, choice) {
            (Setting::Any, None) => filter != Filter::Directory || context.directory.is_none(),
            (Setting::Any, Some(choice)) => choice == "dir:*",
            (Setting::Step(_), None) => filter == Filter::Directory,
            (Setting::Step(step), Some(choice)) => {
                filter.steps().get(step).is_some_and(|(step, _)| *step == choice)
            },
            (Setting::Custom, choice) => choice.is_some() && choice == token,
        };
        choices
            .into_iter()
            .map(|(label, filter)| Choice {
                is_current: is_current(filter.as_deref()),
                label: elide_end(&single_line(&label), 40),
                filter,
            })
            .collect()
    }

    /// The text with something from the menu of a chip, for a cursor at `cursor` (in bytes).
    pub fn choose(&self, filter: Filter, choice: &Choice, cursor: usize) -> (String, usize) {
        set_filter(&self.text, cursor, filter.keys(), choice.filter.as_deref())
    }

    pub fn label(&self, filter: Filter, home: Option<&Path>) -> String {
        let name = filter.name();
        let context = &self.context;
        match (filter, self.setting(filter)) {
            (_, Setting::Any) => format!("{name}: any"),
            (Filter::Directory, Setting::Step(_)) => {
                let directory = context.directory.as_deref().unwrap_or(Path::new("."));
                format!("{name}: {}", elide_start(&short_path(directory, home), 40))
            },
            (Filter::Host, Setting::Step(_)) => {
                format!("{name}: {}", elide_end(context.host.as_deref().unwrap_or("."), 24))
            },
            (Filter::Branch, Setting::Step(_)) => {
                format!("{name}: {}", elide_end(context.branch.as_deref().unwrap_or("."), 24))
            },
            (_, Setting::Step(step)) => format!("{name}: {}", filter.steps()[step].1),
            (_, Setting::Custom) => {
                let values: Vec<String> = self
                    .tokens(filter)
                    .filter(|token| token.used)
                    .map(|token| {
                        let not = if token.negated { "not " } else { "" };
                        if &self.text[token.value.clone()] == "=."
                            && let Some(directory) = &context.directory
                        {
                            return format!("{not}only {}", short_path(directory, home));
                        }
                        let key = match token.kind {
                            TokenKind::Filter(key @ (Key::Since | Key::Before)) => {
                                format!("{} ", key.name())
                            },
                            _ => String::new(),
                        };
                        format!("{not}{key}{}", &self.text[token.value.clone()])
                    })
                    .collect();
                format!("{name}: {}", elide_end(&values.join(", "), 40))
            },
        }
    }
}

fn parse_context(context: &Context, now: SystemTime) -> claritty_store::Context {
    claritty_store::Context {
        cwd: context.directory.clone(),
        home: home::home_dir(),
        host: context.host.clone(),
        branch: context.branch.clone(),
        now,
        utc_offset,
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

/// The scopes a command ran in, the outermost one first.
pub fn scopes_text(scopes: &[ScopeLevel]) -> String {
    let levels: Vec<_> = scopes.iter().map(|level| single_line(&level.to_string())).collect();
    levels.join(" › ")
}

/// The same in no more than `max` characters. The innermost scopes matter most.
pub fn short_scopes(scopes: &[ScopeLevel], max: usize) -> String {
    let mut text = scopes_text(scopes);
    for start in 1..scopes.len() {
        if text.chars().count() <= max {
            break;
        }
        text = format!("… › {}", scopes_text(&scopes[start..]));
    }
    elide_end(&text, max)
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
    use claritty_core::{ScopeKind, ScopeTarget};
    use claritty_store::Values;

    use super::*;

    fn context() -> Context {
        Context {
            directory: Some("/home/u/proj".into()),
            host: Some("laptop".into()),
            branch: Some("main".into()),
        }
    }

    fn search(text: &str) -> Search {
        Search::new(text.into(), context(), SystemTime::now())
    }

    /// Switch a chip with the cursor at the end.
    fn cycle(text: &str, filter: Filter) -> String {
        search(text).cycle(filter, text.len()).unwrap().0
    }

    fn labels(text: &str) -> [String; 5] {
        let search = search(text);
        Filter::ALL.map(|filter| search.label(filter, Some(Path::new("/home/u"))))
    }

    #[test]
    fn default_search_answers_what_ran_here() {
        let search = search("cargo");
        assert!(search.here);
        let query = search.query(50, 100);
        assert_eq!(query.cwd, Values::only(CwdFilter::Prefix("/home/u/proj".into())));
        assert_eq!((query.words.len(), query.offset, query.limit), (1, 50, Some(100)));
        assert_eq!(
            labels(""),
            ["dir: ~/proj", "exit: any", "host: any", "branch: any", "time: any"]
        );
    }

    #[test]
    fn typed_directories_replace_the_default() {
        for text in ["dir:src", "dir:*", "-dir:tmp/", "dir:/x"] {
            assert!(!search(text).here, "{text}");
        }
        assert!(search("dir:*").query(0, 1).cwd.is_empty());
        assert_eq!(search("dir:/x").query(0, 1).cwd.include.len(), 1);
        // Not while there is nothing to filter by yet, or in something else.
        for text in ["dir:", "\"dir:x\"", "directory:x", "since:1d"] {
            assert!(search(text).here, "{text}");
        }
    }

    #[test]
    fn chips_write_tokens() {
        let rounds: [(Filter, &[&str]); 5] = [
            (Filter::Directory, &["ls dir:*", "ls"]),
            (Filter::Exit, &["ls exit:fail", "ls exit:ok", "ls"]),
            (Filter::Host, &["ls host:.", "ls"]),
            (Filter::Branch, &["ls branch:.", "ls"]),
            (Filter::Time, &["ls time:1h", "ls time:today", "ls time:7d", "ls time:30d", "ls"]),
        ];
        for (filter, round) in rounds {
            let mut text = "ls".to_owned();
            for expected in round {
                text = cycle(&text, filter);
                assert_eq!(text, *expected);
                assert!(search(&text).parsed.diagnostics.is_empty());
            }
        }

        // Something typed is taken away, for a directory first to look everywhere.
        assert_eq!(cycle("exit:101 ls -exit:3", Filter::Exit), "ls");
        assert_eq!(cycle("since:yesterday ls before:2h", Filter::Time), "ls");
        assert_eq!(cycle("ls dir:foo*/", Filter::Directory), "ls dir:*");
        assert_eq!(cycle("dir:. ls", Filter::Directory), "dir:* ls");
        assert_eq!(cycle("exit:x ls", Filter::Exit), "exit:fail ls");
        // The cursor stays where it was.
        assert_eq!(search("ab cd").cycle(Filter::Exit, 2).unwrap().1, 2);
    }

    #[test]
    fn chips_show_what_was_typed() {
        assert_eq!(
            labels("dir:foo*/ exit:failed host:. branch:. since:1w"),
            ["dir: foo*/", "exit: failed", "host: laptop", "branch: main", "time: last 7 days"]
        );
        assert_eq!(
            labels("dir:* exit:1,2 host:a-* -host:a-1 branch:x -since:2d before:1h"),
            [
                "dir: any",
                "exit: 1,2",
                "host: a-*, not a-1",
                "branch: x",
                "time: not since 2d, before 1h"
            ]
        );
        assert_eq!(
            labels("dir:=. exit:ok time:2026-12-01..2026-12-24"),
            [
                "dir: only ~/proj",
                "exit: ok",
                "host: any",
                "branch: any",
                "time: 2026-12-01..2026-12-24"
            ]
        );
        assert_eq!(labels("time:today")[4], "time: today");
        assert_eq!(labels("exit:q")[1], "exit: any");
        assert_eq!(search("exit:1").setting(Filter::Exit), Setting::Custom);
        assert_eq!(search("exit:ok").setting(Filter::Exit), Setting::Step(1));
    }

    #[test]
    fn menus_of_chips() {
        let seen = Seen {
            hosts: vec!["web-1".into(), "laptop".into()],
            branches: vec!["feat/a b".into(), "main".into(), "fix".into()],
        };
        let offers = |text: &str, filter| -> Vec<String> {
            let search = search(text);
            let choices = search.choices(filter, &seen);
            let entry = |choice: &Choice| {
                let mark = if choice.is_current { "*" } else { "" };
                let (text, _) = search.choose(filter, choice, text.len());
                format!("{mark}{}: {text}", choice.label)
            };
            choices.iter().map(entry).collect()
        };
        assert_eq!(
            offers("ls", Filter::Directory),
            ["here: ls dir:=.", "*here and below: ls", "any: ls dir:*"]
        );
        assert_eq!(
            offers("dir:=. ls", Filter::Directory),
            ["*here: dir:=. ls", "here and below: ls", "any: dir:* ls"]
        );
        assert_eq!(offers("dir:*", Filter::Directory)[2], "*any: dir:*");
        assert_eq!(
            offers("exit:fail x", Filter::Exit),
            ["ok: exit:ok x", "*failed: exit:fail x", "any: x"]
        );
        assert_eq!(
            offers("host:web-1", Filter::Host),
            ["this host (laptop): host:.", "*web-1: host:web-1", "any: "]
        );
        assert_eq!(
            offers("x branch:.", Filter::Branch),
            [
                "*current (main): x branch:.",
                "feat/a b: x branch:\"feat/a b\"",
                "fix: x branch:fix",
                "any: x"
            ]
        );
        assert_eq!(
            offers("since:7d", Filter::Time),
            [
                "last hour: time:1h",
                "today: time:today",
                "*last 7 days: time:7d",
                "last 30 days: time:30d",
                "any: "
            ]
        );
        // Something else that was typed is none of them.
        for (text, filter) in
            [("dir:foo", Filter::Directory), ("exit:3", Filter::Exit), ("time:2h", Filter::Time)]
        {
            assert!(!offers(text, filter).iter().any(|choice| choice.starts_with('*')), "{text}");
        }

        // What is written is what the chip shows then.
        for filter in Filter::ALL {
            let before = search("ls");
            for (index, choice) in before.choices(filter, &seen).iter().enumerate() {
                let (text, _) = before.choose(filter, choice, 0);
                let after = search(&text);
                assert_eq!(after.parsed.diagnostics, [], "{text}");
                let current = after.choices(filter, &seen);
                let current: Vec<_> = current.iter().map(|choice| choice.is_current).collect();
                let expected: Vec<_> = (0..current.len()).map(|i| i == index).collect();
                assert_eq!(current, expected, "{text}");
            }
        }

        let nowhere = Search::new("".into(), Context::default(), SystemTime::now());
        let labels = |filter| -> Vec<String> {
            let choices = nowhere.choices(filter, &Seen::default());
            choices.into_iter().map(|choice| choice.label).collect()
        };
        assert_eq!(labels(Filter::Directory), ["any"]);
        assert_eq!(labels(Filter::Host), ["any"]);
    }

    #[test]
    fn unknown_context_is_not_filtered_by() {
        let search = |text: &str| Search::new(text.into(), Context::default(), SystemTime::now());
        assert!(!search("").here && search("").query(0, 1).cwd.is_empty());
        assert_eq!(search("").cycle(Filter::Directory, 0), None);
        assert_eq!(search("").cycle(Filter::Branch, 0), None);
        assert_eq!(search("").label(Filter::Directory, None), "dir: any");
        // What was typed can be taken away.
        assert_eq!(search("branch:x").cycle(Filter::Branch, 0).unwrap().0, "");
        assert_eq!(search("dir:/x").cycle(Filter::Directory, 0).unwrap().0, "dir:*");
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

    #[test]
    fn scopes_in_little_space() {
        let level = |kind, name: &str| {
            let name = Some(name.to_owned());
            let target = ScopeTarget { host: name.clone(), name, ..Default::default() };
            ScopeLevel::new(kind, &target)
        };
        let scopes = [
            level(ScopeKind::Nix, "ops"),
            level(ScopeKind::Ssh, "jump-1"),
            level(ScopeKind::Ssh, "worker-1"),
        ];
        assert_eq!(short_scopes(&[], 10), "");
        assert_eq!(short_scopes(&scopes, 40), "nix: ops › jump-1 › worker-1");
        assert_eq!(short_scopes(&scopes, 24), "… › jump-1 › worker-1");
        assert_eq!(short_scopes(&scopes, 14), "… › worker-1");
        assert_eq!(short_scopes(&scopes, 8), "… › wor…");
    }
}
