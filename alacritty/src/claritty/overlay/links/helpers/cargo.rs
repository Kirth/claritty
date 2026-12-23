//! Output of `cargo` and `rustc`.
//!
//! - places in diagnostics (`--> src/lib.rs:2:9`, `::: src/lib.rs:1:1`), also in the short format,
//! - panics (`thread 'main' panicked at src/main.rs:3:5:`),
//! - `Compiling`, `Checking` and `Documenting` with the directory of a package,
//! - `Running` with the source and the binary of tests, or the program,
//! - `Generated` with the documentation.
//!
//! cargo starts the compiler in the root of the workspace, wherever it was started itself. So this
//! is where paths of the compiler start. The one exception are problems in manifests, which cargo
//! finds itself. Sources of tests are relative to their package.
//!
//! Lines of the programs that `cargo run`, `test` and `bench` start are left to the default helper.

use std::ops::Range;

use super::options::{Argument, Values, arguments};
use super::text::{
    Base, find, is_blank, location, path_entity, relative, starts_with, string, trimmed,
};
use super::{BlockContext, Helper, Item, ParsedCommand, RowsView};
use crate::claritty::overlay::links::entity::Expect;
use crate::claritty::overlay::links::root::Root;

pub struct Cargo;

/// What the options tell about the output.
struct Options {
    /// Where the compiler ran.
    compiler: Base,
    /// Where cargo ran.
    own: Base,
    /// Of the only package there are tests of.
    package: Option<Base>,
    /// Diagnostics on a single line.
    short: bool,
    /// Runs other programs.
    runs: bool,
    is_cargo: bool,
}

impl Helper for Cargo {
    fn matches(&self, command: &ParsedCommand) -> bool {
        Options::new(command).is_some()
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        let line = trimmed(rows.line);
        let options = Options::new(context.command);
        options.and_then(|options| options.parse(line)).unwrap_or_default()
    }

    fn is_foreign(&self, context: &BlockContext<'_>, line: &[char]) -> bool {
        let options = Options::new(context.command);
        options.is_some_and(|options| options.runs && options.parse(trimmed(line)).is_none())
    }
}

impl Options {
    fn new(command: &ParsedCommand) -> Option<Self> {
        match command.name() {
            "cargo" => Self::cargo(command),
            "rustc" => {
                let is_plain = command.arguments.iter().all(|word| {
                    !word.text.starts_with("--error-format") && !word.text.starts_with("--json")
                });
                let base = Base::new(".".into());
                is_plain.then(|| Self {
                    compiler: base.clone(),
                    own: base,
                    package: None,
                    short: false,
                    runs: false,
                    is_cargo: false,
                })
            },
            _ => None,
        }
    }

    fn cargo(command: &ParsedCommand) -> Option<Self> {
        let mut words = &command.arguments[..];
        let name = loop {
            let (word, rest) = words.split_first().filter(|(word, _)| !word.opaque)?;
            words = rest;
            match word.text.as_str() {
                "-q" | "--quiet" | "-v" | "-vv" | "--verbose" | "--locked" | "--offline"
                | "--frozen" => (),
                "--color" => words = words.get(1..)?,
                option if option.starts_with("--color=") => (),
                toolchain if toolchain.starts_with('+') => (),
                option if option.starts_with('-') => return None,
                name => break name,
            }
        };
        let runs = match name {
            "build" | "b" | "check" | "c" | "clippy" | "doc" | "d" | "rustc" | "rustdoc"
            | "fix" => false,
            "test" | "t" | "bench" | "run" | "r" => true,
            _ => return None,
        };

        // What follows is for another program.
        let end = words.iter().position(|word| word.text == "--").unwrap_or(words.len());
        let words = &words[..end];
        let mut directory = ".".to_owned();
        let mut one_package = true;
        let mut short = false;

        if let Some(index) = words.iter().position(|word| word.text.starts_with("--manifest-path"))
        {
            let manifest = match words[index].text.split_once('=') {
                Some((_, _)) if words[index].opaque => return None,
                Some((_, path)) => relative(path),
                None => words.get(index + 1).filter(|word| !word.opaque)?.path(),
            };
            directory = manifest.rsplit_once('/')?.0.to_owned();
            if directory.is_empty() {
                return None;
            }
        }
        if words.iter().any(|word| word.opaque) {
            // Some options may not be known.
            one_package = false;
        }
        let values =
            Values { short: "pFjZ", long: &["message-format", "package"], ..Values::default() };
        let mut words_left = words.iter();
        while let Some(word) = words_left.next() {
            if word.text == "--message-format" {
                short = is_short(&words_left.next()?.text)?;
            } else if let Some(format) = word.text.strip_prefix("--message-format=") {
                short = is_short(format)?;
            }
        }
        for argument in arguments(words, &values).unwrap_or_default() {
            match argument {
                Argument::Short('p') | Argument::Long("package" | "workspace" | "all", _) => {
                    one_package = false;
                },
                // They run in another directory, or are not there afterwards.
                Argument::Long("config" | "directory", _) | Argument::Short('C') => return None,
                _ => (),
            }
        }

        let at = |root| Base { directory: directory.clone(), root: Some(root) };
        Some(Self {
            compiler: at(Root::Workspace),
            own: Base::new(".".into()),
            package: one_package.then(|| at(Root::Package)),
            short,
            runs,
            is_cargo: true,
        })
    }

    /// Items on a line, `None` if it is none that cargo or the compiler print.
    fn parse(&self, line: &[char]) -> Option<Vec<Item>> {
        let start = line.iter().position(|c| !is_blank(*c))?;
        if starts_with(line, start, "--> ") || starts_with(line, start, "::: ") {
            return Some(self.place(line, start + 4..line.len()).into_iter().collect());
        }
        if start == 0 {
            return self.panic(line).or_else(|| self.short_diagnostic(line));
        }
        if self.is_cargo { self.progress(line, start) } else { None }
    }

    /// A place in a file, always with line and column.
    fn place(&self, line: &[char], range: Range<usize>) -> Option<Item> {
        let (path, position) = location(&line[range.clone()]);
        let position = position.filter(|position| position.column.is_some())?;
        let is_manifest = self.is_cargo && path.rsplit('/').next() == Some("Cargo.toml");
        let base = if is_manifest { &self.own } else { &self.compiler };
        let entity = base.entity(&path, Some(position), Expect::ListedFile);
        (!path.is_empty()).then(|| Item::new(range, entity))
    }

    /// `thread 'name' (123) panicked at src/lib.rs:1:2:`
    fn panic(&self, line: &[char]) -> Option<Vec<Item>> {
        const PANICKED: &str = " panicked at ";
        if !starts_with(line, 0, "thread '") || line.last() != Some(&':') {
            return None;
        }
        let start = find(line, 0, PANICKED)? + PANICKED.len();
        self.place(line, start..line.len() - 1).map(|item| vec![item])
    }

    /// `src/lib.rs:2:9: warning: unused variable`
    fn short_diagnostic(&self, line: &[char]) -> Option<Vec<Item>> {
        if !self.short {
            return None;
        }
        let end = find(line, 0, ": ")?;
        let levels = ["error", "warning", "note", "help"];
        let is_diagnostic = levels.iter().any(|level| starts_with(line, end + 2, level));
        self.place(line, 0..end).filter(|_| is_diagnostic).map(|item| vec![item])
    }

    /// A line with a verb that is aligned to the right.
    fn progress(&self, line: &[char], start: usize) -> Option<Vec<Item>> {
        const VERB_END: usize = 12;
        let end = start + line[start..].iter().position(|c| *c == ' ')?;
        if end != VERB_END {
            return None;
        }
        let rest = end + 1;
        // What is in parentheses at the end.
        let inner = || {
            let open = line.windows(2).rposition(|window| window == [' ', '('])?;
            let range = open + 2..line.len() - 1;
            (line.last() == Some(&')') && open >= rest && !range.is_empty())
                .then_some((open, range))
        };

        let item = |range: Range<usize>, entity| vec![Item::new(range, entity)];
        Some(match string(&line[start..end]).as_str() {
            "Compiling" | "Checking" | "Documenting" | "Fresh" | "Dirty" => {
                let package = inner().filter(|(_, range)| line[range.start] == '/');
                package.map_or_else(Vec::new, |(_, range)| {
                    let path = string(&line[range.clone()]);
                    item(range, path_entity(path, Expect::Existing))
                })
            },
            "Running" | "Executable" if line.get(rest) == Some(&'`') => {
                let program = &line[rest + 1..];
                let length = program.iter().position(|c| matches!(c, ' ' | '`'))?;
                let path = string(&program[..length]);
                // Anything that is not plain text is quoted.
                if path.is_empty() || path.contains(['\'', '"', '\\', '=']) {
                    return Some(Vec::new());
                }
                let entity = self.own.entity(&path, None, Expect::ListedFile);
                item(rest + 1..rest + 1 + length, entity)
            },
            "Running" | "Executable" => {
                let Some((open, binary)) = inner() else { return Some(Vec::new()) };
                let skipped = "unittests ";
                let source =
                    if starts_with(line, rest, skipped) { rest + skipped.len() } else { rest };
                let mut items = Vec::new();
                if let Some(package) = self.package.as_ref().filter(|_| source < open) {
                    let path = string(&line[source..open]);
                    items.extend(item(
                        source..open,
                        package.entity(&path, None, Expect::ListedFile),
                    ));
                }
                let path = string(&line[binary.clone()]);
                items.extend(item(binary, self.own.entity(&path, None, Expect::ListedFile)));
                items
            },
            "Generated" if line.get(rest) == Some(&'/') => {
                let end = find(line, rest, " and ").unwrap_or(line.len());
                let path = string(&line[rest..end]);
                item(rest..end, path_entity(path, Expect::ListedFile))
            },
            "Finished" | "Downloaded" | "Downloading" | "Updating" | "Locking" | "Blocking"
            | "Doc-tests" | "Generated" | "Fixed" => Vec::new(),
            _ => return None,
        })
    }
}

/// Whether diagnostics have a line each. `None` for formats that people do not read.
fn is_short(format: &str) -> Option<bool> {
    match format {
        "human" => Some(false),
        "short" => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
