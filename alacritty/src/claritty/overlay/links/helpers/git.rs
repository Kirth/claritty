//! Output of `git`.
//!
//! - `git status`, long and short: relative to the working directory, with `--porcelain` to the top
//!   of the repository,
//! - `git diff`, `show`, `log` and `stash show`: the headers of patches with the lines hunks start
//!   at, `--stat`, `--numstat`, `--name-only` and `--name-status`. All of these are relative to the
//!   top of the repository, unless `--relative` is there,
//! - `git ls-files`,
//! - `git grep`, by the helper for [`grep`].
//!
//! Names with special characters are quoted like strings of the C language (`core.quotePath`).
//! Statistics leave out the start of long paths, those are not links.
//!
//! A patch contains the text of files, which can look like anything. Its lines always start with a
//! blank, `+`, `-` or a backslash, so `diff` and `@@` at the start of a line are what they seem to
//! be. Everything else is only believed if all lines between it and the `diff` line above it are
//! in order. That text itself, and messages of commits, are left to the default helper.

use std::ops::Range;

use super::grep;
use super::options::{Argument, Values, arguments};
use super::shell::{Kept, Word};
use super::text::{Base, find, is_blank, join, read_c, read_name, starts_with, string, trimmed};
use super::{BlockContext, Helper, Item, ParsedCommand, RowsView};
use crate::claritty::overlay::links::entity::{Expect, Position};
use crate::claritty::overlay::links::root::Root;

pub struct Git;

/// What a command prints.
enum Output<'a> {
    Status(Base),
    Files(Base),
    Changes(Changes),
    Matches(grep::Options<'a>),
}

/// The formats of `git diff` and similar commands.
struct Changes {
    base: Base,
    /// There are commits in front of the changes.
    commits: bool,
    patch: bool,
    stat: bool,
    numbers: bool,
    names: bool,
    states: bool,
    pipe: Option<Kept>,
}

/// Names of a file before and after a change, as `diff --git` has them.
struct Header {
    old: (String, Range<usize>),
    new: (String, Range<usize>),
}

impl Helper for Git {
    fn matches(&self, command: &ParsedCommand) -> bool {
        command.name() == "git" && Output::new(command).is_some()
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        let line = trimmed(rows.line);
        let is_filtered = context.command.pipe > Some(Kept::Start);
        let items = match Output::new(context.command) {
            Some(Output::Status(base)) => match line.first() {
                Some('\t') => long_status(&base, line, rows, is_filtered),
                _ => short_status(&base, line),
            },
            Some(Output::Files(base)) => {
                read_name(line).map(|name| vec![item(&base, 0..line.len(), &name, None)])
            },
            Some(Output::Changes(changes)) => changes.parse(line, rows),
            Some(Output::Matches(options)) => return options.parse(line, rows),
            None => None,
        };
        items.unwrap_or_default()
    }

    fn is_foreign(&self, context: &BlockContext<'_>, line: &[char]) -> bool {
        let Some(Output::Changes(changes)) = Output::new(context.command) else { return false };
        if changes.commits && starts_with(line, 0, "    ") {
            return true;
        }
        let headers = ["diff --", "--- ", "+++ ", "@@", "rename ", "copy ", "index ", "Binary "];
        changes.patch && !headers.iter().any(|header| starts_with(line, 0, header))
    }
}

impl<'a> Output<'a> {
    fn new(command: &'a ParsedCommand) -> Option<Self> {
        // Variables can move the repository, or change what is printed.
        let is_harmless = |name: &str| {
            !name.starts_with("GIT_") || matches!(name, "GIT_PAGER" | "GIT_OPTIONAL_LOCKS")
        };
        if !command.variables.iter().all(|(name, _)| is_harmless(name)) {
            return None;
        }

        let mut directory = ".".to_owned();
        let mut words = command.arguments.iter();
        let name = loop {
            let word = words.next().filter(|word| !word.opaque)?;
            match word.text.as_str() {
                "-C" => {
                    let next = words.next().filter(|word| !word.opaque && !word.text.is_empty())?;
                    let path = next.path();
                    directory = if next.home || path.starts_with('/') || directory == "." {
                        path
                    } else {
                        join(&directory, &next.text)
                    };
                },
                "-c" => {
                    let setting = words.next()?.text.to_ascii_lowercase();
                    let known = ["color.", "core.quotepath=", "core.pager="];
                    if !known.iter().any(|known| setting.starts_with(known)) {
                        return None;
                    }
                },
                "--no-pager" | "--paginate" | "-p" | "-P" | "--no-optional-locks" => (),
                option if option.starts_with('-') => return None,
                name => break name,
            }
        };

        let rest = words.as_slice();
        let base = Base::new(directory);
        match (name, rest) {
            ("status", _) => status(base, rest).map(Self::Status),
            ("ls-files", _) => files(base, rest).map(Self::Files),
            ("diff" | "show" | "log", _) => {
                Changes::new(base, name, rest, command.pipe).map(Self::Changes)
            },
            ("stash", [show, rest @ ..]) if show.text == "show" => {
                Changes::new(base, "stash", rest, command.pipe).map(Self::Changes)
            },
            ("grep", _) => grep::Options::git(base, rest, command.pipe).map(Self::Matches),
            _ => None,
        }
    }
}

/// Paths which are relative to the top of the repository instead.
fn at_top(base: Base) -> Base {
    Base { root: Some(Root::Repository), ..base }
}

fn item(base: &Base, range: Range<usize>, name: &str, status: Option<&'static str>) -> Item {
    Item { status, ..Item::new(range, base.entity(name, None, Expect::Listed)) }
}

/// Read the options of `git status`.
fn status(base: Base, words: &[Word]) -> Option<Base> {
    let values = Values { attached: "uM", ..Values::default() };
    let mut porcelain = false;
    for argument in arguments(words, &values)? {
        match argument {
            Argument::Short('s' | 'b' | 'u' | 'M') | Argument::Operand(_) => (),
            Argument::Long("porcelain", None | Some("v1" | "1")) => porcelain = true,
            Argument::Long(
                "short" | "branch" | "long" | "untracked-files" | "ignored" | "show-stash"
                | "ahead-behind" | "no-ahead-behind" | "renames" | "no-renames" | "find-renames"
                | "ignore-submodules" | "no-column",
                _,
            ) => (),
            _ => return None,
        }
    }
    Some(if porcelain { at_top(base) } else { base })
}

/// Read the options of `git ls-files`.
fn files(base: Base, words: &[Word]) -> Option<Base> {
    let values = Values {
        short: "xX",
        long: &["exclude", "exclude-from", "exclude-per-directory"],
        ..Values::default()
    };
    let mut full = false;
    for argument in arguments(words, &values)? {
        match argument {
            Argument::Short('c' | 'd' | 'o' | 'm' | 'k' | 'i' | 'x' | 'X') => (),
            Argument::Long("full-name", _) => full = true,
            Argument::Long(
                "cached"
                | "deleted"
                | "others"
                | "modified"
                | "killed"
                | "ignored"
                | "directory"
                | "no-empty-directory"
                | "error-unmatch"
                | "deduplicate"
                | "recurse-submodules"
                | "exclude"
                | "exclude-from"
                | "exclude-per-directory"
                | "exclude-standard",
                _,
            )
            | Argument::Operand(_) => (),
            _ => return None,
        }
    }
    Some(if full { at_top(base) } else { base })
}

/// A line of `git status` with a tab in front.
fn long_status(
    base: &Base,
    line: &[char],
    rows: &RowsView<'_>,
    is_filtered: bool,
) -> Option<Vec<Item>> {
    const LABELS: &[(&str, &str)] = &[
        ("modified:   ", "modified"),
        ("new file:   ", "new file"),
        ("deleted:    ", "deleted"),
        ("renamed:    ", "renamed"),
        ("copied:     ", "copied"),
        ("typechange: ", "type changed"),
        ("both modified:   ", "conflict"),
        ("both added:      ", "conflict"),
        ("both deleted:    ", "conflict"),
        ("added by us:     ", "conflict"),
        ("added by them:   ", "conflict"),
        ("deleted by us:   ", "conflict"),
        ("deleted by them: ", "conflict"),
    ];

    let start = line.iter().position(|c| !is_blank(*c))?;
    let whole = |status| {
        let name = read_name(&line[start..])?;
        Some(vec![item(base, start..line.len(), &name, status)])
    };

    // Which list this is in. It may be too long or filtered, or in another language.
    let paragraph = if is_filtered { None } else { rows.paragraph() };
    let headings = paragraph.iter().flat_map(|paragraph| &paragraph.lines);
    let heading = headings.rev().find(|line| line.ends_with(':') && !line.starts_with('\t'));
    match heading.map(String::as_str) {
        Some("Untracked files:") => return whole(Some("untracked")),
        Some("Ignored files:") => return whole(Some("ignored")),
        Some("Submodules changed but not updated:") => return None,
        _ => (),
    }

    let label = LABELS.iter().find(|(label, _)| starts_with(line, start, label));
    let Some((label, status)) = label else {
        return if heading.is_some() { None } else { whole(None) };
    };
    let start = start + label.len();
    if matches!(*status, "renamed" | "copied") {
        return renamed(base, line, start, status);
    }
    let end = without_submodule_state(line);
    let name = read_name(line.get(start..end)?)?;
    Some(vec![item(base, start..end, &name, Some(status))])
}

/// Where the name of a submodule ends if what changed in it follows.
fn without_submodule_state(line: &[char]) -> usize {
    let start = line.iter().rposition(|c| *c == '(').filter(|start| *start > 0);
    let is_state = |start: &usize| {
        let state = string(&line[*start..]);
        let state = state.trim_start_matches('(').strip_suffix(')');
        state.is_some_and(|state| {
            state.split(", ").all(|part| {
                matches!(part, "new commits" | "modified content" | "untracked content")
            })
        })
    };
    start.filter(is_state).map_or(line.len(), |start| start - 1)
}

/// Read `old -> new`.
fn renamed(base: &Base, line: &[char], start: usize, status: &'static str) -> Option<Vec<Item>> {
    const ARROW: &str = " -> ";
    let end = match line.get(start)? {
        '"' => read_c(line, start)?.1,
        _ => find(line, start, ARROW)?,
    };
    let new = end + ARROW.len();
    if !starts_with(line, end, ARROW)
        || line.get(new) != Some(&'"') && find(line, new, ARROW).is_some()
    {
        return None;
    }
    Some(vec![
        item(base, start..end, &read_name(&line[start..end])?, None),
        item(base, new..line.len(), &read_name(line.get(new..)?)?, Some(status)),
    ])
}

/// A line like ` M path`.
fn short_status(base: &Base, line: &[char]) -> Option<Vec<Item>> {
    let [index, tree, ' ', _, ..] = *line else { return None };
    let is_state = |c: char| " MTADRCU?!".contains(c);
    if !is_state(index) || !is_state(tree) || (index, tree) == (' ', ' ') {
        return None;
    }
    let status = match (index, tree) {
        ('?', '?') => "untracked",
        ('!', '!') => "ignored",
        ('?' | '!', _) | (_, '?' | '!') => return None,
        ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => "conflict",
        (' ', state) | (state @ ('A' | 'R' | 'C'), _) | (_, state @ ('D' | 'R' | 'C')) => {
            state_name(state)?
        },
        (state, _) => state_name(state)?,
    };
    if matches!(index, 'R' | 'C') || matches!(tree, 'R' | 'C') {
        return renamed(base, line, 3, status);
    }
    // Names with blanks are quoted here.
    let is_name = line[3] == '"' || !line[3..].contains(&' ');
    let name = read_name(&line[3..]).filter(|_| is_name)?;
    Some(vec![item(base, 3..line.len(), &name, Some(status))])
}

fn state_name(state: char) -> Option<&'static str> {
    Some(match state {
        'M' => "modified",
        'T' => "type changed",
        'A' => "new file",
        'D' => "deleted",
        'R' => "renamed",
        'C' => "copied",
        'U' => "conflict",
        _ => return None,
    })
}

impl Changes {
    fn new(base: Base, name: &str, words: &[Word], pipe: Option<Kept>) -> Option<Self> {
        let values = Values {
            short: "nSGO",
            attached: "UMCBDXl",
            long: &[
                "max-count",
                "skip",
                "author",
                "committer",
                "grep",
                "since",
                "after",
                "until",
                "before",
                "date",
                "diff-filter",
                "diff-algorithm",
            ],
        };
        let mut changes = Self {
            base,
            commits: matches!(name, "show" | "log"),
            patch: false,
            stat: false,
            numbers: false,
            names: false,
            states: false,
            pipe,
        };
        let mut chosen = false;
        let mut relative = false;
        for argument in arguments(words, &values)? {
            let format = match argument {
                // With untracked files.
                Argument::Short('u') if name == "stash" => continue,
                Argument::Short('p' | 'u' | 'U') | Argument::Long("patch" | "unified", _) => {
                    &mut changes.patch
                },
                Argument::Long("stat", _) => &mut changes.stat,
                Argument::Long("patch-with-stat", _) => {
                    changes.stat = true;
                    &mut changes.patch
                },
                Argument::Long("numstat", _) => &mut changes.numbers,
                Argument::Long("name-only", _) => &mut changes.names,
                Argument::Long("name-status", _) => &mut changes.states,
                Argument::Short('s') | Argument::Long("no-patch" | "shortstat" | "summary", _) => {
                    chosen = true;
                    continue;
                },
                Argument::Long("relative", None) => {
                    relative = true;
                    continue;
                },
                // Something that is not a commit is printed as it is.
                Argument::Operand(word) if name == "show" && word.text.contains(':') => {
                    return None;
                },
                Argument::Operand(_) => continue,
                Argument::Short(flag)
                    if flag.is_ascii_digit() || "nSGOMCBDXlwbaWimEFP".contains(flag) =>
                {
                    continue;
                },
                Argument::Long(option, value) if is_harmless(option, value) => continue,
                _ => return None,
            };
            *format = true;
            chosen = true;
        }
        if !chosen {
            match name {
                "stash" => changes.stat = true,
                "log" => (),
                _ => changes.patch = true,
            }
        }
        if !relative {
            changes.base = at_top(changes.base);
        }

        let is_useful =
            changes.patch || changes.stat || changes.numbers || changes.names || changes.states;
        is_useful.then_some(changes)
    }

    fn parse(&self, line: &[char], rows: &RowsView<'_>) -> Option<Vec<Item>> {
        if self.patch {
            // Lines of files can look like all other formats.
            return self.patch_line(line, rows);
        }
        if line.contains(&'\t') {
            return self.columns(line);
        }
        let first = line.first()?;
        if self.stat && *first == ' ' {
            let end = stat_end(line)?;
            let name = changed_name(&line[1..end])?;
            return Some(vec![item(&self.base, 1..end, &name, None)]);
        }
        let name = read_name(line).filter(|_| self.names && !is_blank(*first))?;
        Some(vec![item(&self.base, 0..line.len(), &name, None)])
    }

    /// Lines with columns separated by tabs.
    fn columns(&self, line: &[char]) -> Option<Vec<Item>> {
        // Tabs are followed by the blanks they skip.
        let next = |start: usize| {
            let tab = start + line.get(start..)?.iter().position(|c| *c == '\t')?;
            let next = tab + line[tab..].iter().position(|c| !is_blank(*c))?;
            Some((start..tab, next))
        };
        let (first, second) = next(0)?;
        let first = &line[first];
        if self.numbers
            && let Some((other, name)) = next(second)
            && [first, &line[other]]
                .iter()
                .all(|n| *n == ['-'] || !n.is_empty() && n.iter().all(char::is_ascii_digit))
        {
            let text = changed_name(&line[name..])?;
            return Some(vec![item(&self.base, name..line.len(), &text, None)]);
        }

        let (state, score) = first.split_first().filter(|_| self.states)?;
        let status = state_name(*state).filter(|_| score.iter().all(char::is_ascii_digit))?;
        let entry = |range: Range<usize>, status| {
            Some(item(&self.base, range.clone(), &read_name(&line[range])?, status))
        };
        match next(second) {
            Some((old, new)) if matches!(state, 'R' | 'C') => {
                Some(vec![entry(old, None)?, entry(new..line.len(), Some(status))?])
            },
            None => Some(vec![entry(second..line.len(), Some(status))?]),
            Some(_) => None,
        }
    }

    fn patch_line(&self, line: &[char], rows: &RowsView<'_>) -> Option<Vec<Item>> {
        let entry = |range: Range<usize>, name: &str| item(&self.base, range, name, None);
        for combined in ["diff --cc ", "diff --combined "] {
            if starts_with(line, 0, combined) {
                let name = read_name(&line[combined.len()..])?;
                return Some(vec![entry(combined.len()..line.len(), &name)]);
            }
        }
        if let Some(Header { old, new }) = Header::read(line) {
            return Some(vec![entry(old.1, &old.0), entry(new.1, &new.0)]);
        }
        for renamed in ["rename from ", "rename to ", "copy from ", "copy to "] {
            if starts_with(line, 0, renamed) {
                let name = read_name(&line[renamed.len()..])?;
                return Some(vec![entry(renamed.len()..line.len(), &name)]);
            }
        }

        // The rest needs the lines above.
        if self.pipe == Some(Kept::Some) {
            return None;
        }
        let is_old = starts_with(line, 0, "--- ");
        if is_old || starts_with(line, 0, "+++ ") {
            let name = trimmed(&line[4..]);
            if string(name) == "/dev/null" {
                return None;
            }
            let header = header_above(rows, u32::from(!is_old), 0)?;
            let path = if is_old { header.old.0 } else { header.new.0 };
            return Some(vec![entry(4..4 + name.len(), &path)]);
        }

        let hunk = Hunk::read(line)?;
        let header = header_above(rows, 1, 1)?;
        let position = Position { line: hunk.new, column: None };
        let entity = self.base.entity(&header.new.0, Some(position), Expect::ListedFile);
        (hunk.new > 0).then(|| vec![Item::new(0..hunk.end, entity)])
    }
}

/// Find the `diff` line of a file above one of its other lines.
///
/// Everything on the way there has to be what a patch consists of. `olds` and `news` are the
/// numbers of lines starting with `-` and `+` that can be between the line and the other headers.
fn header_above(rows: &RowsView<'_>, olds: u32, news: u32) -> Option<Header> {
    let mut found = None;
    let (mut old, mut new, mut both) = (0, 0, 0);
    let mut in_headers = false;
    rows.walk_up(&mut |line| {
        match (line.cell)(0) {
            '@' if !in_headers => {
                // The lines of this hunk were just counted.
                let hunk = Hunk::read(&(0..Hunk::MAX_LENGTH).map(line.cell).collect::<Vec<_>>());
                let is_complete = hunk.is_some_and(|hunk| {
                    (hunk.old_lines, hunk.new_lines) == (old + both, new + both)
                });
                (old, new, both) = (0, 0, 0);
                is_complete && news > 0
            },
            '-' if !in_headers => {
                old += 1;
                true
            },
            '+' if !in_headers => {
                new += 1;
                true
            },
            ' ' if !in_headers => {
                both += 1;
                true
            },
            '\\' if !in_headers => true,
            'd' if starts_with(&(line.text)(), 0, "diff --") => {
                in_headers |= (old, new, both) == (olds, news, 0);
                found = Header::read(trimmed(&(line.text)())).filter(|_| in_headers);
                false
            },
            c if c.is_ascii_lowercase() => {
                in_headers |= (old, new, both) == (olds, news, 0);
                in_headers
            },
            _ => false,
        }
    });
    found
}

/// The line in front of the changes at one place.
struct Hunk {
    old_lines: u32,
    /// Line in the new file, 0 if there are none.
    new: u32,
    new_lines: u32,
    end: usize,
}

impl Hunk {
    /// Long enough for the numbers of any file that can be shown.
    const MAX_LENGTH: usize = 48;

    /// Read `@@ -1,2 +3,4 @@`.
    fn read(line: &[char]) -> Option<Self> {
        if !starts_with(line, 0, "@@ -") {
            return None;
        }
        let end = find(line, 4, " @@")?;
        let text = string(&line[4..end]);
        let (old, new) = text.split_once(" +")?;
        let range = |range: &str| {
            let (start, lines) = range.split_once(',').unwrap_or((range, "1"));
            Some((start.parse().ok()?, lines.parse().ok()?))
        };
        let ((_, old_lines), (new, new_lines)) = (range(old)? as (u32, u32), range(new)?);
        Some(Self { old_lines, new, new_lines, end: end + 3 })
    }
}

impl Header {
    /// Read `diff --git a/old b/new`.
    fn read(line: &[char]) -> Option<Self> {
        const START: &str = "diff --git ";
        if !starts_with(line, 0, START) {
            return None;
        }
        let start = START.len();
        let split = match line.get(start)? {
            '"' => read_c(line, start)?.1,
            _ if line.last() == Some(&'"') => find(line, start, " \"")?,
            _ => {
                // Without quotes a blank can be a part of the names. They are the same unless the
                // file was renamed.
                let middle = start + (line.len() - start) / 2;
                let is_same = line.get(middle) == Some(&' ') && {
                    let names = (&line[start..middle], &line[middle + 1..]);
                    names.0 == names.1
                        || has_prefix(names.0)
                            && has_prefix(names.1)
                            && names.0[2..] == names.1[2..]
                };
                if is_same {
                    middle
                } else {
                    // Only if there is a single place where the second name can start.
                    let is_split = |i: &usize| line[*i] == ' ' && has_prefix(&line[i + 1..]);
                    let mut splits = (start..line.len()).filter(is_split);
                    let split = splits.next().filter(|_| has_prefix(&line[start..]))?;
                    if splits.next().is_some() {
                        return None;
                    }
                    split
                }
            },
        };
        if line.get(split) != Some(&' ') {
            return None;
        }
        let (old, new) = (start..split, split + 1..line.len());
        let names = (read_name(&line[old.clone()])?, read_name(&line[new.clone()])?);
        let strip = |name: &str| {
            let chars: Vec<char> = name.chars().take(3).collect();
            has_prefix(&chars).then(|| name[2..].to_owned())
        };
        // Without prefixes the names of a file that was not renamed are the same.
        let names = if names.0 == names.1 { names } else { (strip(&names.0)?, strip(&names.1)?) };
        Some(Self { old: (names.0, old), new: (names.1, new) })
    }
}

/// Whether a name starts with `a/`, `b/`, or a letter for what is compared (`diff.mnemonicPrefix`).
fn has_prefix(name: &[char]) -> bool {
    name.len() > 2 && "abciow".contains(name[0]) && name[1] == '/'
}

/// Where the name ends in ` path | 12 ++--`.
fn stat_end(line: &[char]) -> Option<usize> {
    if line.get(1).is_none_or(|c| is_blank(*c)) {
        return None;
    }
    let bar = line.windows(3).rposition(|window| window == [' ', '|', ' '])?;
    let rest = string(&line[bar + 3..]);
    let count = rest.split_whitespace().next()?;
    let is_count = count == "Bin" || count.chars().all(|c| c.is_ascii_digit());
    let end = line[..bar].iter().rposition(|c| !is_blank(*c))? + 1;
    is_count.then_some(end)
}

/// The new name of a file in statistics, where renames are written like `src/{old => new}/x`.
fn changed_name(text: &[char]) -> Option<String> {
    const ARROW: &str = " => ";
    // The start was left out, or it looks like that.
    if find(text, 0, "...").is_some() {
        return None;
    }
    let Some(arrow) = find(text, 0, ARROW) else { return read_name(text) };
    let new = arrow + ARROW.len();
    if find(text, new, ARROW).is_some() {
        return None;
    }
    if text[0] == '"' || text.last() == Some(&'"') {
        return read_name(text.get(new..)?);
    }
    let open = text[..arrow].iter().rposition(|c| *c == '{');
    let close = text[new..].iter().position(|c| *c == '}').map(|index| new + index);
    match (open, close) {
        (Some(open), Some(close)) => {
            let name = [&text[..open], &text[new..close], &text[close + 1..]].concat();
            // Nothing is there if a directory was added or removed.
            Some(string(&name).replace("//", "/").trim_start_matches('/').to_owned())
        },
        (None, None) => read_name(&text[new..]),
        _ => None,
    }
}

/// Options that do not change which paths are printed, or how.
fn is_harmless(option: &str, value: Option<&str>) -> bool {
    match option {
        "format" | "pretty" => matches!(
            value,
            Some("" | "oneline" | "short" | "medium" | "full" | "fuller" | "reference")
        ),
        "decorate" | "no-decorate" | "oneline" | "abbrev" | "no-abbrev" | "abbrev-commit"
        | "no-abbrev-commit" | "all" | "branches" | "tags" | "remotes" | "max-count" | "skip"
        | "author" | "committer" | "grep" | "since" | "after" | "until" | "before" | "date"
        | "merges" | "no-merges" | "first-parent" | "follow" | "reverse" | "topo-order"
        | "date-order" | "author-date-order" | "notes" | "no-notes" | "regexp-ignore-case" => true,
        "cached"
        | "staged"
        | "merge-base"
        | "color"
        | "no-color"
        | "color-moved"
        | "no-color-moved"
        | "no-ext-diff"
        | "textconv"
        | "no-textconv"
        | "renames"
        | "no-renames"
        | "find-renames"
        | "find-copies"
        | "find-copies-harder"
        | "break-rewrites"
        | "irreversible-delete"
        | "no-prefix"
        | "default-prefix"
        | "diff-filter"
        | "diff-algorithm"
        | "patience"
        | "minimal"
        | "histogram"
        | "indent-heuristic"
        | "exit-code"
        | "quiet"
        | "text"
        | "binary"
        | "full-index"
        | "function-context"
        | "inter-hunk-context"
        | "ignore-all-space"
        | "ignore-space-change"
        | "ignore-space-at-eol"
        | "ignore-blank-lines"
        | "ignore-cr-at-eol"
        | "ignore-submodules"
        | "pickaxe-all"
        | "pickaxe-regex"
        | "include-untracked"
        | "only-untracked" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests;
