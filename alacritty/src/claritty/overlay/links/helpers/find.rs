//! Output of `find`, `fd` and `tree`.
//!
//! `find` and `fd` print a path per line, which starts with one of the directories they were told
//! to search. With `-l`, `fd` runs `ls`, whose helper reads that.
//!
//! In the output of `tree` a line only has the last part of a path. The rest comes from the lines
//! above that are less indented, up to the directory that was asked for.

use super::ls::Ls;
use super::options::{Argument, Values, arguments};
use super::shell::{Kept, Word};
use super::text::{
    Base, find, join, path_entity, relative, starts_with, string, trimmed, unescape,
};
use super::{BlockContext, Helper, Item, ParsedCommand, RowsView};
use crate::claritty::overlay::links::entity::Expect;

pub struct Find;

pub struct Tree;

/// Where the paths on the lines start.
struct Starts<'a> {
    /// `None` if any path can be there.
    words: Option<Vec<&'a Word>>,
    /// The lines are those of `ls -ld`.
    long: bool,
}

impl Helper for Find {
    fn matches(&self, command: &ParsedCommand) -> bool {
        let starts = Starts::new(command);
        starts.is_some_and(|starts| !starts.long || Ls.matches(&long_listing(command)))
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        let Some(starts) = Starts::new(context.command) else { return Vec::new() };
        if starts.long {
            return Ls.parse(&BlockContext { command: &long_listing(context.command) }, rows);
        }
        let line = trimmed(rows.line);
        let path = string(line);
        let is_expected =
            starts.words.is_none_or(|words| words.iter().any(|start| start.leads_to(&path)));
        if line.is_empty() || !is_expected {
            return Vec::new();
        }
        vec![Item::new(0..line.len(), path_entity(relative(&path), Expect::Listed))]
    }
}

/// What `fd -l` runs.
fn long_listing(command: &ParsedCommand) -> ParsedCommand {
    let word = |text: &str| Word { text: text.into(), ..Word::default() };
    ParsedCommand {
        program: "ls".into(),
        arguments: vec![word("-l"), word("-h"), word("-d")],
        ..command.clone()
    }
}

impl<'a> Starts<'a> {
    fn new(command: &'a ParsedCommand) -> Option<Self> {
        match command.name() {
            "find" => Self::find(&command.arguments),
            "fd" | "fdfind" => Self::fd(&command.arguments),
            _ => None,
        }
    }

    fn find(words: &'a [Word]) -> Option<Self> {
        // These print something else, or run programs that do.
        let is_printing = |word: &Word| {
            let options = ["-ls", "-print0"];
            options.contains(&&*word.text)
                || ["-fls", "-printf", "-fprint", "-exec", "-ok"]
                    .iter()
                    .any(|start| word.text.starts_with(start))
        };
        if words.iter().any(is_printing) {
            return None;
        }

        let is_option =
            |word: &&Word| matches!(&*word.text, "-H" | "-L" | "-P") || word.text.starts_with("-O");
        let is_start =
            |word: &&Word| !word.text.starts_with('-') && !matches!(&*word.text, "(" | "!" | ",");
        let starts: Vec<_> = words.iter().skip_while(is_option).take_while(is_start).collect();
        // Without one it is `.`, which is how all lines start then.
        static HERE: std::sync::LazyLock<Word> =
            std::sync::LazyLock::new(|| Word { text: ".".into(), ..Word::default() });
        let words = if starts.is_empty() { vec![&*HERE] } else { starts };
        Some(Self { words: Some(words), long: false })
    }

    fn fd(words: &'a [Word]) -> Option<Self> {
        let values = Values {
            short: "detESjco",
            attached: "",
            long: &[
                "max-depth",
                "min-depth",
                "exact-depth",
                "type",
                "extension",
                "exclude",
                "size",
                "threads",
                "color",
                "owner",
                "changed-within",
                "changed-before",
                "newer",
                "older",
                "and",
                "max-results",
                "search-path",
                "ignore-file",
            ],
        };
        let (mut operands, mut is_known, mut long) = (Vec::new(), true, false);
        for argument in arguments(words, &values)? {
            match argument {
                Argument::Operand(word) => operands.push(word),
                Argument::Short('l') | Argument::Long("list-details", _) => long = true,
                Argument::Short('a') | Argument::Long("absolute-path" | "search-path", _) => {
                    is_known = false;
                },
                Argument::Short(flag) if "HIusigFLpdetESjco1".contains(flag) => (),
                Argument::Long(
                    "hidden" | "no-ignore" | "no-ignore-vcs" | "no-ignore-parent" | "unrestricted"
                    | "case-sensitive" | "ignore-case" | "glob" | "regex" | "fixed-strings"
                    | "follow" | "full-path" | "max-depth" | "min-depth" | "exact-depth" | "type"
                    | "extension" | "exclude" | "size" | "threads" | "color" | "owner"
                    | "changed-within" | "changed-before" | "newer" | "older" | "and"
                    | "max-results" | "ignore-file" | "strip-cwd-prefix" | "one-file-system"
                    | "prune" | "hyperlink" | "show-errors",
                    _,
                ) => (),
                _ => return None,
            }
        }
        // The first one is the pattern.
        is_known &= !operands.iter().any(|word| word.opaque) && operands.len() > 1;
        let words = is_known.then(|| operands.split_off(1));
        Some(Self { words, long })
    }
}

/// The options of `tree` that decide about the output.
struct TreeOptions<'a> {
    /// Lines have whole paths.
    full: bool,
    indicators: bool,
    starts: Vec<&'a Word>,
}

/// A line of a tree.
struct Entry<'a> {
    /// 0 for the directory at the top.
    level: usize,
    start: usize,
    text: &'a [char],
}

impl Helper for Tree {
    fn matches(&self, command: &ParsedCommand) -> bool {
        // Without the lines above there is no path.
        command.name() == "tree"
            && command.pipe <= Some(Kept::Start)
            && TreeOptions::new(command).is_some()
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        let Some(options) = TreeOptions::new(context.command) else { return Vec::new() };
        options.parse(rows).unwrap_or_default()
    }
}

impl<'a> TreeOptions<'a> {
    fn new(command: &'a ParsedCommand) -> Option<Self> {
        if command.variables.iter().any(|(name, _)| name == "TREE_CHARSET") {
            return None;
        }
        let values = Values {
            short: "LIP",
            attached: "",
            long: &["sort", "filelimit", "gitfile", "infofile"],
        };
        let mut options = Self { full: false, indicators: false, starts: Vec::new() };
        for argument in arguments(&command.arguments, &values)? {
            match argument {
                Argument::Operand(word) => options.starts.push(word),
                Argument::Short('f') => options.full = true,
                Argument::Short('F') => options.indicators = true,
                Argument::Short(
                    'a' | 'd' | 'x' | 'L' | 'I' | 'P' | 'n' | 'C' | 'r' | 't' | 'v' | 'c' | 'U',
                )
                | Argument::Long(
                    "dirsfirst" | "filesfirst" | "noreport" | "gitignore" | "prune" | "matchdirs"
                    | "ignore-case" | "sort" | "filelimit" | "gitfile",
                    _,
                ) => (),
                _ => return None,
            }
        }
        Some(options)
    }

    fn parse(&self, rows: &RowsView<'_>) -> Option<Vec<Item>> {
        let line = trimmed(rows.line);
        let entry = Entry::read(line)?;
        if entry.level == 0 {
            let path = self.top(entry.text)?;
            return Some(vec![Item::new(0..line.len(), path_entity(path, Expect::Existing))]);
        }

        // Directories this is in, from the inside.
        let mut parents = Vec::new();
        let mut level = entry.level;
        let mut top = None;
        rows.walk_up(&mut |above| {
            // Most lines are beside or below this one.
            let start: Vec<char> = (0..INDENTATION * level).map(above.cell).collect();
            if indentation(&start) >= level {
                return true;
            }
            let text = (above.text)();
            let Some(above) = Entry::read(trimmed(&text)) else { return false };
            if above.level == 0 {
                top = self.top(above.text).filter(|_| level == 1);
                return false;
            }
            // It cannot be several levels at once.
            if above.level + 1 != level {
                return false;
            }
            level = above.level;
            parents.extend(self.name(above.text));
            true
        });
        let mut directory = top?;
        if self.full {
            directory = ".".into();
        } else {
            // All of them have to be known.
            if parents.len() + 1 != entry.level {
                return None;
            }
            for parent in parents.iter().rev() {
                directory = join(&directory, parent);
            }
        }

        // A name can contain what looks like an arrow. That it is a link is only known from colors.
        let text = without_error(entry.text);
        let arrow = find(text, 0, " -> ").filter(|arrow| *arrow > 0);
        let mut items = Vec::new();
        for end in [Some(text.len()), arrow].into_iter().flatten() {
            if let Some(name) = self.name(&text[..end]) {
                let entity = Base::new(directory.clone()).entity(&name, None, Expect::Listed);
                items.push(Item::new(entry.start..entry.start + end, entity));
            }
        }
        Some(items)
    }

    /// The path of the directory at the top.
    fn top(&self, text: &[char]) -> Option<String> {
        let name = string(text);
        let is_start = |start: &&Word| {
            let known = start.leads_to(&name) && (start.opaque || start.home || start.text == name);
            known || self.indicators && name.strip_suffix('/') == Some(&start.text)
        };
        let is_here = self.starts.is_empty() && (name == "." || name == "./");
        (is_here || self.starts.iter().any(is_start)).then(|| relative(&name))
    }

    fn name(&self, text: &[char]) -> Option<String> {
        let mut text = without_error(text);
        if self.indicators
            && let Some((last, rest)) = text.split_last()
            && "/*=|>".contains(*last)
        {
            text = rest;
        }
        // Special characters are escaped, but not the backslash itself.
        if text.contains(&'\\') { None } else { unescape(text).filter(|name| !name.is_empty()) }
    }
}

/// Remove the note about a directory that cannot be read.
fn without_error(text: &[char]) -> &[char] {
    const ERROR: &str = "  [error opening dir]";
    let end = text.len().saturating_sub(ERROR.len());
    if starts_with(text, end, ERROR) { &text[..end] } else { text }
}

/// Characters drawn for every level.
const INDENTATION: usize = 4;

/// How many levels the lines at the start of the text stand for.
fn indentation(text: &[char]) -> usize {
    let mut level = 0;
    for part in text.as_chunks::<INDENTATION>().0 {
        let is_blank = |c: &char| matches!(c, ' ' | '\u{a0}');
        match part {
            ['│' | '|' | ' ' | '\u{a0}', rest @ ..] if rest.iter().all(is_blank) => level += 1,
            ['├' | '└', '─', '─', ' '] | ['|' | '`', '-', '-', ' '] => return level + 1,
            // These lines have to end at a name.
            _ => return 0,
        }
    }
    level
}

impl<'a> Entry<'a> {
    /// Take off the lines drawn in front of a name.
    fn read(line: &'a [char]) -> Option<Self> {
        let level = indentation(line);
        let start = level * INDENTATION;
        let is_name = level == 0 || matches!(line.get(start - 2), Some('─' | '-'));
        (is_name && start < line.len()).then(|| Self { level, start, text: &line[start..] })
    }
}

#[cfg(test)]
mod tests;
