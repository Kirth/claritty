//! Output of `grep` and programs like it: `rg`, `ag`, `ack` and `git grep`.
//!
//! There are two layouts. Lines are `path:12:3:text`, or the path is on a line of its own as a
//! heading, and `12:3:text` below that, with a blank line in front of the next file. Which one it
//! is, and whether there are numbers, follows from the options, and from whether it is a pipeline.
//! Lines of context have `-` in place of `:`. If only one file is searched its name is left out.
//! In that case, and below headings, the numbers are the links.
//!
//! Neither paths nor text are quoted, so `path:12:text` can often be read in several ways. All of
//! them are proposed, the longest path first. They are only read as paths that the arguments can
//! lead to.

use std::ops::Range;

use super::options::{Argument, Values, arguments};
use super::shell::{Kept, Word};
use super::text::{Base, read_c, read_name, read_number, starts_with, string, trimmed};
use super::{BlockContext, Helper, Item, ParsedCommand, RowsView};
use crate::claritty::overlay::links::entity::{Anchor, Entity, Expect, Position};
use crate::claritty::overlay::links::root::Root;

/// Most ways to read a line.
const MAX_READINGS: usize = 8;

pub struct Grep;

/// What there is on a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Content {
    Matches,
    /// `path:3`
    Counts,
    /// Only the path.
    Names,
}

/// Whether something is printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Yes,
    No,
    /// That depends on what the arguments are.
    Either,
}

/// The options which decide about the output.
#[derive(Debug)]
pub struct Options<'a> {
    base: Base,
    content: Content,
    heading: bool,
    names: Shown,
    numbers: bool,
    columns: bool,
    /// Names with special characters are strings of the C language.
    quoted: bool,
    /// Lines may be missing above any other.
    filtered: bool,
    /// Files and directories that were searched, if they are known.
    operands: Vec<&'a Word>,
}

impl Helper for Grep {
    fn matches(&self, command: &ParsedCommand) -> bool {
        Options::new(command).is_some()
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        let line = trimmed(rows.line);
        let text = string(line);
        if is_message(context.command.name(), &text) {
            return Vec::new();
        }
        Options::new(context.command).map_or_else(Vec::new, |options| options.parse(line, rows))
    }
}

/// Whether a line is not about a match, like errors and notices about binary files.
fn is_message(program: &str, line: &str) -> bool {
    let is_from = |name: &str| line.strip_prefix(name).is_some_and(|line| line.starts_with(": "));
    is_from(program)
        || is_from("grep")
        || line.starts_with("ERR: ")
        || line.starts_with("Binary file ") && line.ends_with(" matches")
        || line.contains(": binary file matches")
        || line.contains("WARNING: stopped searching binary file ")
}

impl<'a> Options<'a> {
    fn new(command: &'a ParsedCommand) -> Option<Self> {
        let words = &command.arguments;
        let is_piped = command.pipe.is_some();
        let mut options = match command.name() {
            "grep" | "egrep" | "fgrep" if command.variable("GREP_OPTIONS").is_none() => {
                Self::grep(words)
            },
            "rg" if command.variable("RIPGREP_CONFIG_PATH").is_none() => {
                Self::ripgrep(words, is_piped)
            },
            "ag" => Self::silver_searcher(words, is_piped),
            "ack" => Self::ack(words, is_piped),
            _ => None,
        }?;
        options.filtered = command.pipe == Some(Kept::Some);
        options.checked()
    }

    fn plain(names: Shown, numbers: bool) -> Self {
        Self {
            base: Base::new(".".into()),
            content: Content::Matches,
            heading: false,
            names,
            numbers,
            columns: false,
            quoted: false,
            filtered: false,
            operands: Vec::new(),
        }
    }

    /// Give up on what cannot be read.
    fn checked(self) -> Option<Self> {
        let has_headings = self.heading && self.content == Content::Matches;
        // Headings and lines of text look the same without numbers. In a pipeline headings may be
        // missing.
        (!has_headings || self.numbers && !self.filtered).then_some(self)
    }

    fn grep(words: &'a [Word]) -> Option<Self> {
        let values = Values {
            short: "efmABCdD",
            attached: "",
            long: &[
                "regexp",
                "file",
                "max-count",
                "after-context",
                "before-context",
                "context",
                "include",
                "exclude",
                "exclude-from",
                "exclude-dir",
                "binary-files",
                "directories",
                "devices",
            ],
        };
        let mut options = Self::plain(Shown::Either, false);
        let (mut names, mut recursive, mut has_pattern) = (None, false, false);
        for argument in arguments(words, &values)? {
            match argument {
                Argument::Operand(word) => options.operands.push(word),
                Argument::Short('n') | Argument::Long("line-number", _) => options.numbers = true,
                Argument::Short('H') | Argument::Long("with-filename", _) => {
                    names = Some(Shown::Yes);
                },
                Argument::Short('h') | Argument::Long("no-filename", _) => names = Some(Shown::No),
                Argument::Short('r' | 'R')
                | Argument::Long("recursive" | "dereference-recursive", _) => recursive = true,
                Argument::Short('l' | 'L')
                | Argument::Long("files-with-matches" | "files-without-match", _) => {
                    options.content = Content::Names;
                },
                Argument::Short('c') | Argument::Long("count", _) => {
                    if options.content == Content::Matches {
                        options.content = Content::Counts;
                    }
                },
                Argument::Short('e' | 'f') | Argument::Long("regexp" | "file", _) => {
                    has_pattern = true;
                },
                Argument::Short(flag)
                    if flag.is_ascii_digit() || "iyvwxsoqEFGPaIUmABCdD".contains(flag) => {},
                Argument::Long(
                    "ignore-case" | "no-ignore-case" | "invert-match" | "word-regexp"
                    | "line-regexp" | "no-messages" | "only-matching" | "extended-regexp"
                    | "fixed-strings" | "basic-regexp" | "perl-regexp" | "text" | "binary-files"
                    | "max-count" | "after-context" | "before-context" | "context" | "include"
                    | "exclude" | "exclude-from" | "exclude-dir" | "directories" | "devices"
                    | "color" | "colour" | "line-buffered",
                    _,
                ) => (),
                _ => return None,
            }
        }
        options.take_pattern(has_pattern)?;

        let is_known = options.operands.iter().all(|word| !word.opaque);
        options.names = match (names, &options.operands[..]) {
            (Some(names), _) => names,
            (None, []) if recursive => Shown::Yes,
            // This is what was typed.
            (None, []) => return None,
            (None, [_]) if is_known && !recursive => Shown::No,
            (None, [_]) => Shown::Either,
            (None, _) => Shown::Yes,
        };
        Some(options)
    }

    fn ripgrep(words: &'a [Word], is_piped: bool) -> Option<Self> {
        let values = Values {
            short: "efgtTmMdjrABC",
            attached: "",
            long: &[
                "regexp",
                "file",
                "glob",
                "iglob",
                "type",
                "type-not",
                "max-count",
                "max-columns",
                "max-depth",
                "max-filesize",
                "threads",
                "replace",
                "after-context",
                "before-context",
                "context",
                "sort",
                "sortr",
                "color",
                "colors",
                "encoding",
                "engine",
                "ignore-file",
            ],
        };
        let mut options = Self::plain(Shown::Either, !is_piped);
        options.heading = !is_piped;
        let (mut has_pattern, mut lists_files) = (false, false);
        let (mut numbers, mut heading) = (None, None);
        for argument in arguments(words, &values)? {
            match argument {
                Argument::Operand(word) => options.operands.push(word),
                Argument::Short('n') | Argument::Long("line-number", _) => numbers = Some(true),
                Argument::Short('N') | Argument::Long("no-line-number", _) => {
                    numbers = Some(false);
                },
                Argument::Long("heading", _) => heading = Some(true),
                Argument::Long("no-heading", _) => heading = Some(false),
                Argument::Short('p') | Argument::Long("pretty", _) => {
                    (numbers, heading) = (Some(true), Some(true));
                },
                Argument::Long("column", _) => options.columns = true,
                Argument::Long("vimgrep", _) => {
                    options.columns = true;
                    (numbers, heading, options.names) = (Some(true), Some(false), Shown::Yes);
                },
                Argument::Short('H') | Argument::Long("with-filename", _) => {
                    options.names = Shown::Yes;
                },
                Argument::Short('I') | Argument::Long("no-filename", _) => {
                    options.names = Shown::No;
                },
                Argument::Short('l')
                | Argument::Long("files-with-matches" | "files-without-match", _) => {
                    options.content = Content::Names;
                },
                Argument::Long("files", _) => {
                    options.content = Content::Names;
                    lists_files = true;
                },
                Argument::Short('c') | Argument::Long("count" | "count-matches", _) => {
                    options.content = Content::Counts;
                },
                Argument::Short('e' | 'f') | Argument::Long("regexp" | "file", _) => {
                    has_pattern = true;
                },
                Argument::Short(flag) if "isSvwxoFPUaLugtTmMdjrABCz.".contains(flag) => (),
                Argument::Long(
                    "ignore-case"
                    | "case-sensitive"
                    | "smart-case"
                    | "invert-match"
                    | "word-regexp"
                    | "line-regexp"
                    | "only-matching"
                    | "fixed-strings"
                    | "pcre2"
                    | "multiline"
                    | "multiline-dotall"
                    | "text"
                    | "follow"
                    | "unrestricted"
                    | "hidden"
                    | "no-ignore"
                    | "no-ignore-vcs"
                    | "no-ignore-global"
                    | "no-ignore-parent"
                    | "no-ignore-dot"
                    | "glob"
                    | "iglob"
                    | "type"
                    | "type-not"
                    | "max-count"
                    | "max-columns"
                    | "max-columns-preview"
                    | "max-depth"
                    | "max-filesize"
                    | "threads"
                    | "replace"
                    | "after-context"
                    | "before-context"
                    | "context"
                    | "sort"
                    | "sortr"
                    | "color"
                    | "colors"
                    | "encoding"
                    | "engine"
                    | "ignore-file"
                    | "no-messages"
                    | "line-buffered"
                    | "no-config"
                    | "search-zip"
                    | "trim"
                    | "crlf"
                    | "one-file-system",
                    _,
                ) => (),
                _ => return None,
            }
        }
        options.take_pattern(has_pattern || lists_files)?;
        // Asking for columns implies numbers.
        options.numbers = numbers.unwrap_or(options.numbers || options.columns);
        options.heading = heading.unwrap_or(options.heading);
        Some(options)
    }

    fn silver_searcher(words: &'a [Word], is_piped: bool) -> Option<Self> {
        let values = Values {
            short: "GmpW",
            attached: "ABC",
            long: &["ignore", "ignore-dir", "depth", "file-search-regex", "max-count", "width"],
        };
        let mut options = Self::plain(Shown::Either, true);
        options.heading = !is_piped;
        for argument in arguments(words, &values)? {
            match argument {
                Argument::Operand(word) => options.operands.push(word),
                Argument::Long("column", _) => options.columns = true,
                Argument::Long("group" | "heading", _) => options.heading = true,
                Argument::Long("nogroup" | "noheading", _) => options.heading = false,
                Argument::Short('l' | 'L')
                | Argument::Long("files-with-matches" | "files-without-matches", _) => {
                    options.content = Content::Names;
                },
                Argument::Short('c') | Argument::Long("count", _) => {
                    options.content = Content::Counts;
                },
                Argument::Short(flag)
                    if flag.is_ascii_digit() || "isSQFvwatuUzfGmABC".contains(flag) => {},
                Argument::Long(
                    "ignore-case" | "case-sensitive" | "smart-case" | "literal" | "fixed-strings"
                    | "invert-match" | "word-regexp" | "all-types" | "all-text" | "unrestricted"
                    | "hidden" | "follow" | "ignore" | "ignore-dir" | "depth" | "file-search-regex"
                    | "max-count" | "color" | "nocolor" | "numbers" | "after" | "before"
                    | "context" | "silent",
                    _,
                ) => (),
                _ => return None,
            }
        }
        options.take_pattern(false)?;
        Some(options)
    }

    fn ack(words: &'a [Word], is_piped: bool) -> Option<Self> {
        let values = Values {
            short: "ABCmt",
            attached: "",
            long: &["type", "ignore-dir", "ignore-file", "max-count"],
        };
        let mut options = Self::plain(Shown::Either, true);
        options.heading = !is_piped;
        for argument in arguments(words, &values)? {
            match argument {
                Argument::Operand(word) => options.operands.push(word),
                Argument::Long("column", _) => options.columns = true,
                Argument::Short('H') | Argument::Long("with-filename", _) => {
                    options.names = Shown::Yes;
                },
                Argument::Long("group" | "heading", _) => options.heading = true,
                Argument::Long("nogroup" | "noheading", _) => options.heading = false,
                Argument::Short('l' | 'L')
                | Argument::Long("files-with-matches" | "files-without-matches", _) => {
                    options.content = Content::Names;
                },
                Argument::Short('c') | Argument::Long("count", _) => {
                    options.content = Content::Counts;
                },
                Argument::Short(flag) if "iISvwQrRnABCmt".contains(flag) => (),
                Argument::Long(
                    "ignore-case" | "no-ignore-case" | "smart-case" | "invert-match"
                    | "word-regexp" | "literal" | "recurse" | "no-recurse" | "type" | "ignore-dir"
                    | "ignore-file" | "max-count" | "color" | "nocolor" | "follow",
                    _,
                ) => (),
                _ => return None,
            }
        }
        options.take_pattern(false)?;
        // The numbers of a single file are left out along with its name.
        if options.names == Shown::Either && options.operands.len() == 1 {
            options.names = Shown::Yes;
        }
        Some(options)
    }

    /// Read the options of `git grep`.
    pub fn git(base: Base, words: &'a [Word], pipe: Option<Kept>) -> Option<Self> {
        let values = Values {
            short: "efmABC",
            attached: "",
            long: &[
                "after-context",
                "before-context",
                "context",
                "max-count",
                "max-depth",
                "threads",
            ],
        };
        let mut options = Self::plain(Shown::Yes, false);
        let (mut breaks, mut full) = (false, false);
        // The operands are not kept, there can be commits and patterns among them.
        for argument in arguments(words, &values)? {
            match argument {
                Argument::Operand(_) => (),
                Argument::Short('n') | Argument::Long("line-number", _) => options.numbers = true,
                Argument::Short('h') => options.names = Shown::No,
                Argument::Short('H') => options.names = Shown::Yes,
                Argument::Long("column", _) => options.columns = true,
                Argument::Long("heading", _) => options.heading = true,
                Argument::Long("break", _) => breaks = true,
                Argument::Long("full-name", _) => full = true,
                Argument::Short('l' | 'L')
                | Argument::Long("files-with-matches" | "name-only" | "files-without-match", _) => {
                    options.content = Content::Names
                },
                Argument::Short('c') | Argument::Long("count", _) => {
                    options.content = Content::Counts;
                },
                Argument::Short(flag)
                    if flag.is_ascii_digit() || "iIawvEGPFWqoefmABC".contains(flag) => {},
                Argument::Long(
                    "ignore-case" | "text" | "word-regexp" | "invert-match" | "extended-regexp"
                    | "basic-regexp" | "perl-regexp" | "fixed-strings" | "function-context"
                    | "only-matching" | "cached" | "untracked" | "recurse-submodules" | "and"
                    | "or" | "not" | "all-match" | "after-context" | "before-context" | "context"
                    | "max-count" | "max-depth" | "threads" | "color" | "no-color",
                    _,
                ) => (),
                _ => return None,
            }
        }
        if options.heading && !breaks {
            return None;
        }
        if full {
            options.base = Base { root: Some(Root::Repository), ..base };
        } else {
            options.base = base;
        }
        options.quoted = true;
        options.filtered = pipe == Some(Kept::Some);
        options.checked()
    }

    /// Remove the pattern from the operands, unless an option has it.
    fn take_pattern(&mut self, has_pattern: bool) -> Option<()> {
        if !has_pattern {
            if self.operands.is_empty() {
                return None;
            }
            // Without quotes it could be several words.
            if self.operands.remove(0).opaque {
                self.names = Shown::Either;
            }
        }
        Some(())
    }

    /// Find the paths on a line.
    pub fn parse(&self, line: &[char], rows: &RowsView<'_>) -> Vec<Item> {
        let is_git_message =
            self.quoted && ["fatal: ", "error: "].iter().any(|start| starts_with(line, 0, start));
        if line.is_empty() || is_git_message {
            return Vec::new();
        }
        let whole = || {
            let name = self.name(line)?;
            Some(Item::new(0..line.len(), self.base.entity(&name, None, Expect::ListedFile)))
        };
        match self.content {
            Content::Names => whole().into_iter().collect(),
            Content::Counts => {
                let colon = line.iter().rposition(|c| *c == ':');
                let is_count = |colon: &usize| {
                    let count = &line[colon + 1..];
                    !count.is_empty() && count.iter().all(char::is_ascii_digit)
                };
                let end = colon.filter(is_count);
                let name = end.and_then(|end| Some((end, self.name(&line[..end])?)));
                let item = name.map(|(end, name)| {
                    Item::new(0..end, self.base.entity(&name, None, Expect::ListedFile))
                });
                item.into_iter().collect()
            },
            Content::Matches => {
                if let Some((position, end)) = self.position(line, 0) {
                    if let Some(entity) = self.file_above(rows, position) {
                        return vec![Item::new(0..end, entity)];
                    }
                    if self.heading {
                        return Vec::new();
                    }
                }
                if !self.heading {
                    return self.readings(line);
                }
                // Text without a number is a heading, but only if it is in the right place.
                let head = rows.paragraph().and_then(|paragraph| {
                    let head = paragraph.lines.iter().position(|line| !is_any_message(line))?;
                    (paragraph.current == Some(head)).then_some(())
                });
                head.and_then(|()| whole()).into_iter().collect()
            },
        }
    }

    /// The file that lines without a name of their own are from.
    fn file_above(&self, rows: &RowsView<'_>, position: Position) -> Option<Entity> {
        let (position, expect) = (Some(position), Expect::ListedFile);
        if self.heading && self.names != Shown::No {
            let paragraph = rows.paragraph()?;
            let lines = paragraph.lines.iter().enumerate();
            let (index, head) = lines.into_iter().find(|(_, line)| !is_any_message(line))?;
            let head: Vec<char> = head.chars().collect();
            if self.position(&head, 0).is_none() {
                let name = self.name(&head).filter(|_| paragraph.current != Some(index))?;
                return Some(self.base.entity(&name, position, expect));
            }
            // Only a single file has no heading.
        }
        let [only] = self.operands[..] else { return None };
        if self.names == Shown::Yes || only.opaque {
            return None;
        }
        let (path, anchor) = (only.path(), Anchor::Directory);
        Some(Entity::Path { path, position, expect, anchor })
    }

    /// Read the numbers at the start of `12:3:text`, returns where they end as well.
    fn position(&self, line: &[char], start: usize) -> Option<(Position, usize)> {
        if !self.numbers {
            return None;
        }
        let (number, end) = read_number(line, start)?;
        let separator = *line.get(end).filter(|c| matches!(c, ':' | '-'))?;
        // Only matches have a column.
        let column = (self.columns && separator == ':')
            .then(|| read_number(line, end + 1))
            .flatten()
            .filter(|(_, end)| line.get(*end) == Some(&separator));
        let position = Position { line: number, column: column.map(|(column, _)| column) };
        Some((position, column.map_or(end, |(_, end)| end)))
    }

    /// All ways to read a line that starts with a path.
    fn readings(&self, line: &[char]) -> Vec<Item> {
        if self.names == Shown::No {
            return Vec::new();
        }
        let quoted = if self.quoted && line[0] == '"' {
            let Some((_, end)) = read_c(line, 0) else { return Vec::new() };
            Some(end)
        } else {
            None
        };

        let mut items = Vec::new();
        let ends: Range<usize> = quoted.map_or(1..line.len(), |end| end..end + 1);
        for end in ends {
            let Some(separator) = line.get(end).filter(|c| matches!(c, ':' | '-')) else {
                continue;
            };
            let (position, item_end) = if self.numbers {
                let Some((position, item_end)) = self.position(line, end + 1) else { continue };
                if line.get(end + 1 + digits(position.line)) != Some(separator) {
                    continue;
                }
                (Some(position), item_end)
            } else if *separator == ':' {
                (None, end)
            } else {
                // Any dash could be this.
                continue;
            };
            let Some(name) = self.name(&line[..end]) else { continue };
            items.push(Item::new(
                0..item_end,
                self.base.entity(&name, position, Expect::ListedFile),
            ));
            if items.len() == MAX_READINGS {
                break;
            }
        }
        items.reverse();
        items
    }

    /// Read a path that the arguments can lead to.
    fn name(&self, text: &[char]) -> Option<String> {
        let name = if self.quoted { read_name(text)? } else { string(text) };
        let is_expected =
            self.operands.is_empty() || self.operands.iter().any(|operand| operand.leads_to(&name));
        (is_expected && !name.is_empty()).then_some(name)
    }
}

/// Number of digits of a line number.
fn digits(number: u32) -> usize {
    number.to_string().len()
}

/// Messages in front of a heading.
fn is_any_message(line: &str) -> bool {
    ["rg", "ag", "ack"].iter().any(|program| is_message(program, line))
}

#[cfg(test)]
mod tests;
