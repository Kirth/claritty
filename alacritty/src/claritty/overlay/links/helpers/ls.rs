//! Output of `ls`.
//!
//! Written for GNU ls, whose output on a terminal is unambiguous: names that contain spaces or
//! anything else out of the ordinary are quoted. Its layouts are read according to the options of
//! the command, never by what the text looks like:
//!
//! - columns, with names separated by at least two blanks, and one name per line (`-1`),
//! - the long format, with or without owner (`-g`), group (`-o`, `-G`) and author, numeric (`-n`),
//!   dates in most locales and any `--time-style` made of numbers, and targets of symbolic links,
//! - inode numbers and sizes in front of the name (`-i`, `-s`) in all of these,
//! - the quoting styles `shell`, `literal`, `escape` and `c`,
//! - indicators behind the name (`-F`, `-p`, `--file-type`).
//!
//! Names are relative to what is listed. That is an argument or the working directory, or with
//! several arguments or `-R` what the header above says.
//!
//! Commands with options that lead to anything else (`-m`, `-Z`, `--zero`, ...) are not matched.

use std::ops::Range;

use super::shell::Word;
use super::{BlockContext, Helper, Item, ParsedCommand, RowsView};
use crate::claritty::overlay::links::entity::{Entity, Expect};

pub struct Ls;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Columns,
    Single,
    Long,
}

/// How names are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// Quoted for a shell if necessary, the default on a terminal.
    Shell,
    Literal,
    /// Special characters and blanks behind a backslash.
    Escape,
    /// Always in double quotes.
    C,
}

/// The options which decide about the output.
#[derive(Debug)]
struct Options<'a> {
    layout: Layout,
    style: Style,
    /// Characters that can follow a name to tell what it is.
    indicators: &'static str,
    inode: bool,
    blocks: bool,
    owner: bool,
    group: bool,
    author: bool,
    /// Number of words in a date, if it has a format of its own.
    date_words: Option<usize>,
    recursive: bool,
    /// Directories are listed themselves instead of their contents.
    directory: bool,
    operands: Vec<&'a Word>,
}

/// What the names on a line are relative to.
enum Section<'a> {
    /// They are in this directory.
    Directory(String),
    /// They are arguments, or what the shell made of them.
    Arguments,
    /// They are in the only argument, unless they are the argument itself.
    Only(&'a Word),
    /// The line names the directory of the lines below it.
    Header(String, Range<usize>),
}

/// A name on a line.
struct Name {
    text: String,
    range: Range<usize>,
    /// Where the text behind it continues.
    end: usize,
}

/// Where a line in the long format has its names.
struct LongLine {
    /// First character of the mode.
    kind: char,
    executable: bool,
    name: usize,
}

impl Helper for Ls {
    fn matches(&self, command: &ParsedCommand) -> bool {
        command.name() == "ls" && Options::new(command).is_some()
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        let Some(options) = Options::new(context.command) else { return Vec::new() };
        let length = rows.line.iter().rposition(|c| !is_blank(*c)).map_or(0, |last| last + 1);
        let line = &rows.line[..length];
        if line.is_empty() || is_message(context.command, &line.iter().collect::<String>()) {
            return Vec::new();
        }

        let Some(section) = options.section(context.command, rows) else { return Vec::new() };
        if let Section::Header(directory, range) = section {
            let entity = path_entity(directory, Expect::Existing);
            return vec![Item { range, entity }];
        }

        let mut items = Vec::new();
        match options.layout {
            Layout::Long => {
                let Some(entry) = options.long_line(line) else { return items };
                let is_link = entry.kind == 'l';
                let arrow = is_link.then(|| find_arrow(line, entry.name, options.style)).flatten();
                let end = arrow.unwrap_or(line.len());
                let indicators = options.long_indicators(&entry);
                let name = options.name(&line[..end], entry.name, false, indicators);
                let Some(name) = name else { return items };

                let paths = options.long_paths(&section, &name.text, is_link, context, rows);
                let Some(path) = paths else { return items };
                items.push(Item {
                    range: name.range,
                    entity: path_entity(path.clone(), Expect::Listed),
                });

                // Not a file name but relative to one.
                if let Some(arrow) = arrow
                    && let Some(target) = options.name(line, arrow + 4, false, options.indicators)
                {
                    let parent = path.rsplit_once('/').map_or(".", |(parent, _)| parent);
                    let path = join(parent, &target.text);
                    let entity = path_entity(path, Expect::Existing);
                    items.push(Item { range: target.range, entity });
                }
            },
            Layout::Columns | Layout::Single => {
                let is_columns = options.layout == Layout::Columns;
                let mut position = 0;
                while position < line.len() {
                    let Some(start) = options.skip_numbers(line, position) else { break };
                    let Some(name) = options.name(line, start, is_columns, options.indicators)
                    else {
                        // Continue with the next column.
                        position = column_end(line, start, Style::Literal);
                        continue;
                    };
                    position = name.end;
                    for (path, expect) in section.paths(&name.text) {
                        let entity = path_entity(path, expect);
                        items.push(Item { range: name.range.clone(), entity });
                    }
                }
            },
        }
        items
    }
}

impl<'a> Options<'a> {
    /// Read the arguments, `None` if the output is not one that can be read.
    fn new(command: &'a ParsedCommand) -> Option<Self> {
        let mut options = Self {
            layout: Layout::Columns,
            style: Style::Shell,
            indicators: "",
            inode: false,
            blocks: false,
            owner: true,
            group: true,
            author: false,
            date_words: None,
            recursive: false,
            directory: false,
            operands: Vec::new(),
        };
        if let Some(style) = command.variable("QUOTING_STYLE") {
            options.style = Style::new(style)?;
        }
        if let Some(style) = command.variable("TIME_STYLE") {
            options.date_words = date_words(style)?;
        }

        let mut unsorted = false;
        let mut arguments = command.arguments.iter();
        while let Some(argument) = arguments.next() {
            let text = argument.text.as_str();
            if text == "--" {
                options.operands.extend(arguments);
                break;
            } else if let Some(option) = text.strip_prefix("--") {
                let (name, value) = match option.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (option, None),
                };
                let is_pattern = matches!(name, "hide" | "ignore");
                if argument.opaque && !is_pattern {
                    return None;
                }
                let mut required = || match value {
                    Some(value) => Some(value),
                    None => arguments.next().filter(|word| !word.opaque).map(|word| &*word.text),
                };
                match name {
                    "all"
                    | "almost-all"
                    | "color"
                    | "dereference"
                    | "dereference-command-line"
                    | "dereference-command-line-symlink-to-dir"
                    | "group-directories-first"
                    | "hide-control-chars"
                    | "human-readable"
                    | "hyperlink"
                    | "ignore-backups"
                    | "kibibytes"
                    | "reverse"
                    | "show-control-chars"
                    | "si" => (),
                    "block-size" | "sort" | "tabsize" | "time" | "width" => drop(required()?),
                    "hide" | "ignore" if value.is_some() => (),
                    "hide" | "ignore" => drop(arguments.next()?),
                    "author" => options.author = true,
                    "directory" => options.directory = true,
                    "escape" => options.style = Style::Escape,
                    "file-type" => options.indicators = "/=>@|",
                    "classify" => {
                        let never = matches!(value, Some("never" | "no" | "none"));
                        options.indicators = if never { "" } else { "/=>@|*" };
                    },
                    "format" => match required()? {
                        "long" | "verbose" => options.layout = Layout::Long,
                        "single-column" => options.layout = Layout::Single,
                        "across" | "horizontal" | "vertical" => options.layout = Layout::Columns,
                        _ => return None,
                    },
                    "full-time" => (options.layout, options.date_words) = (Layout::Long, None),
                    "indicator-style" => {
                        options.indicators = match required()? {
                            "none" => "",
                            "slash" => "/",
                            "file-type" => "/=>@|",
                            "classify" => "/=>@|*",
                            _ => return None,
                        }
                    },
                    "inode" => options.inode = true,
                    "literal" => options.style = Style::Literal,
                    "no-group" => options.group = false,
                    "numeric-uid-gid" => options.layout = Layout::Long,
                    "quote-name" => options.style = Style::C,
                    "quoting-style" => options.style = Style::new(required()?)?,
                    "recursive" => options.recursive = true,
                    "size" => options.blocks = true,
                    "time-style" => options.date_words = date_words(required()?)?,
                    // Also abbreviated ones.
                    _ => return None,
                }
            } else if text.len() > 1 && text.starts_with('-') {
                let mut flags = text[1..].chars();
                while let Some(flag) = flags.next() {
                    match flag {
                        // These have a value, which may be a pattern.
                        'I' | 'T' | 'w' => {
                            if flags.as_str().is_empty() {
                                arguments.next()?;
                            }
                            break;
                        },
                        _ if argument.opaque => return None,
                        'l' | 'n' => options.layout = Layout::Long,
                        'g' => (options.layout, options.owner) = (Layout::Long, false),
                        'o' => (options.layout, options.group) = (Layout::Long, false),
                        '1' if options.layout == Layout::Long => (),
                        '1' => options.layout = Layout::Single,
                        'C' | 'x' => options.layout = Layout::Columns,
                        'G' => options.group = false,
                        'i' => options.inode = true,
                        's' => options.blocks = true,
                        'F' => options.indicators = "/=>@|*",
                        'p' => options.indicators = "/",
                        'b' => options.style = Style::Escape,
                        'N' => options.style = Style::Literal,
                        'Q' => options.style = Style::C,
                        'R' => options.recursive = true,
                        'd' => options.directory = true,
                        'f' => unsorted = true,
                        'A' | 'B' | 'H' | 'L' | 'S' | 'U' | 'X' | 'a' | 'c' | 'h' | 'k' | 'q'
                        | 'r' | 't' | 'u' | 'v' => (),
                        _ => return None,
                    }
                }
            } else {
                options.operands.push(argument);
            }
        }

        // Whether `-f` turns off the long format depends on the version.
        (!unsorted || options.layout != Layout::Long).then_some(options)
    }

    /// Find out what names on a line are relative to.
    fn section(&self, command: &ParsedCommand, rows: &RowsView<'_>) -> Option<Section<'a>> {
        if self.directory {
            return Some(Section::Arguments);
        }
        if !self.recursive {
            match self.operands[..] {
                [] => return Some(Section::Directory(".".into())),
                [only] if !only.opaque => return Some(Section::Only(only)),
                _ => (),
            }
        }

        // Every directory has a paragraph of its own with a header. There may be one without in
        // front of them, for arguments that are files.
        let paragraph = rows.paragraph()?;
        let lines = paragraph.lines.iter().enumerate();
        let (index, head) = lines.into_iter().find(|(_, line)| !is_message(command, line))?;
        Some(match self.header(head) {
            Some((directory, range)) if paragraph.current == Some(index) => {
                Section::Header(relative(&directory), range)
            },
            Some((directory, _)) => Section::Directory(relative(&directory)),
            None => Section::Arguments,
        })
    }

    /// Read the header above the contents of a directory.
    fn header(&self, line: &str) -> Option<(String, Range<usize>)> {
        let line: Vec<char> = line.trim_end().strip_suffix(':')?.chars().collect();
        let name = self.name(&line, 0, false, "").filter(|name| name.end == line.len())?;
        let is_operand = |operand: &Word| {
            // What the shell made of these is not known.
            if operand.opaque || operand.home {
                return operand.opaque || name.text.starts_with('/');
            }
            let rest = name.text.strip_prefix(operand.text.as_str());
            rest.is_some_and(|rest| {
                rest.is_empty()
                    || self.recursive && (rest.starts_with('/') || operand.text.ends_with('/'))
            })
        };
        let expected = if self.operands.is_empty() {
            name.text == "." || name.text.starts_with("./")
        } else {
            self.operands.iter().any(|operand| is_operand(operand))
        };
        expected.then_some((name.text, name.range))
    }

    /// Path of an entry in the long format, which always has a single reading.
    fn long_paths(
        &self,
        section: &Section<'_>,
        name: &str,
        is_link: bool,
        context: &BlockContext<'_>,
        rows: &RowsView<'_>,
    ) -> Option<String> {
        if let Section::Only(only) = section
            && only.text == name
            && !is_link
        {
            // Directories start with a total, files do not.
            let paragraph = rows.paragraph()?;
            let head = paragraph.lines.iter().find(|line| !is_message(context.command, line))?;
            let head: Vec<char> = head.chars().collect();
            let is_file = self.long_line(&head).is_some();
            return Some(if is_file { relative(name) } else { join(&only.path(), name) });
        }
        if let Section::Only(only) = section
            && only.text == name
        {
            // Contents of links are only listed with a slash at the end.
            return Some(relative(name));
        }
        section.paths(name).into_iter().next().map(|(path, _)| path)
    }

    /// Indicators that can follow the name in the long format, where its kind is known.
    fn long_indicators(&self, entry: &LongLine) -> &'static str {
        let indicator = match entry.kind {
            'd' => "/",
            'p' => "|",
            's' => "=",
            'D' => ">",
            '-' if entry.executable => "*",
            _ => "",
        };
        if self.indicators.contains(indicator) { indicator } else { "" }
    }

    /// Skip the numbers in front of a name, `None` if there are none where some should be.
    fn skip_numbers(&self, line: &[char], mut position: usize) -> Option<usize> {
        for _ in 0..usize::from(self.inode) + usize::from(self.blocks) {
            let number = next_word(line, position).filter(|word| is_number(&line[word.clone()]))?;
            position = number.end;
        }
        // Names are aligned if some of them are quoted.
        let first = position + line[position..].iter().take_while(|c| is_blank(**c)).count();
        Some(first)
    }

    /// Read everything in front of the name in the long format.
    fn long_line(&self, line: &[char]) -> Option<LongLine> {
        let mut position = self.skip_numbers(line, 0)?;
        let mut next = || {
            let word = next_word(line, position)?;
            position = word.end;
            Some(&line[word])
        };

        let mode = next()?;
        let is_mode = (10..=11).contains(&mode.len())
            && "-bcCdDlMnpPs?".contains(mode[0])
            && mode[1..10].iter().all(|c| "-rwxsStT?".contains(*c))
            && mode.get(10).is_none_or(|c| "+.@".contains(*c));
        if !is_mode || !is_number(next()?) {
            return None;
        }
        for _ in [self.owner, self.group, self.author].iter().filter(|field| **field) {
            next()?;
        }
        // Devices have two numbers instead of a size.
        let size = next()?;
        if !is_number(size) || size.ends_with(&[',']) && !is_number(next()?) {
            return None;
        }

        let (date, padding) = match self.date_words {
            Some(words) => {
                for _ in 0..words {
                    next()?;
                }
                (position, 0)
            },
            None => date_end(line, position)?,
        };
        let blanks = line[date..].iter().take_while(|c| is_blank(**c)).count();
        let blanks = if self.style == Style::Literal { blanks.min(1 + padding) } else { blanks };
        let executable = mode[1..10].iter().any(|c| "xst".contains(*c));
        let name = date + blanks;
        (blanks > 0 && name < line.len()).then_some(LongLine { kind: mode[0], executable, name })
    }

    /// Read a name.
    ///
    /// It ends with the line, or in front of two blanks if there can be other `columns`.
    fn name(&self, line: &[char], start: usize, columns: bool, indicators: &str) -> Option<Name> {
        let first = *line.get(start)?;
        let quoted = match self.style {
            Style::Shell => matches!(first, '\'' | '"') || line[start..].starts_with(&['$', '\'']),
            Style::C => true,
            Style::Literal | Style::Escape => false,
        };

        if quoted {
            let (text, end) = match self.style {
                Style::C => read_c(line, start)?,
                _ => read_quoted(line, start)?,
            };
            let indicator = line.get(end).is_some_and(|c| indicators.contains(*c));
            let next = end + usize::from(indicator);
            let complete = match line.get(next) {
                None => true,
                Some(c) => columns && is_blank(*c),
            };
            return complete.then_some(Name { text, range: start..end, end: next });
        }

        let next = if columns { column_end(line, start, self.style) } else { line.len() };
        let mut end = next;
        // With its default style GNU ls would have quoted a name that ends with one of these. So
        // it got `-F` in a way that the command does not tell, like from a function in fish.
        let implied = if self.style == Style::Shell { "*|" } else { "" };
        let last = line[end - 1];
        if end - start > 1 && (indicators.contains(last) || implied.contains(last)) {
            end -= 1;
        }

        let raw = &line[start..end];
        let text = match self.style {
            // Backslashes would have been quoted as well. This is the escape style, set by a
            // variable.
            Style::Escape | Style::Shell if raw.contains(&'\\') => unescape(raw)?,
            _ => raw.iter().collect(),
        };
        Some(Name { text, range: start..end, end: next })
    }
}

impl Style {
    fn new(name: &str) -> Option<Self> {
        match name {
            "literal" => Some(Self::Literal),
            "shell" | "shell-always" | "shell-escape" | "shell-escape-always" => Some(Self::Shell),
            "escape" => Some(Self::Escape),
            "c" => Some(Self::C),
            _ => None,
        }
    }
}

impl Section<'_> {
    /// Paths a name can stand for, best first.
    fn paths(&self, name: &str) -> Vec<(String, Expect)> {
        match self {
            Self::Directory(directory) if !name.contains('/') => {
                vec![(join(directory, name), Expect::Listed)]
            },
            Self::Arguments => vec![(relative(name), Expect::Listed)],
            // This is the argument itself, which can only have a slash there.
            Self::Only(only) if name.contains('/') => {
                let expected = name == only.text || only.home && name.starts_with('/');
                expected.then(|| (relative(name), Expect::Listed)).into_iter().collect()
            },
            // Either a file, or something in a directory of the same name.
            Self::Only(only) if name == only.text => vec![
                (join(&only.path(), name), Expect::Listed),
                (relative(name), Expect::ListedFile),
            ],
            Self::Only(only) => vec![(join(&only.path(), name), Expect::Listed)],
            Self::Directory(_) | Self::Header(..) => Vec::new(),
        }
    }
}

impl Word {
    /// The path this argument stands for.
    fn path(&self) -> String {
        match (self.home, self.text.as_str()) {
            (true, "~") => "~/".into(),
            (true, path) => path.into(),
            (false, path) => relative(path),
        }
    }
}

fn path_entity(path: String, expect: Expect) -> Entity {
    Entity::Path { path, position: None, expect }
}

/// A path that does not mean anything else, like `~` would.
fn relative(path: &str) -> String {
    if path.starts_with('/') { path.into() } else { format!("./{path}") }
}

fn join(directory: &str, name: &str) -> String {
    if name.starts_with('/') {
        return name.into();
    }
    format!("{}/{name}", directory.trim_end_matches('/'))
}

/// Whether a line is not part of the listing.
fn is_message(command: &ParsedCommand, line: &str) -> bool {
    let is_error = line.strip_prefix(command.program.as_str()).is_some_and(|l| l.starts_with(": "));
    is_error || line.starts_with("ls: ") || line.starts_with("[sudo] ")
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

/// The next characters without blanks.
fn next_word(line: &[char], position: usize) -> Option<Range<usize>> {
    let start = position + line.get(position..)?.iter().position(|c| !is_blank(*c))?;
    let length = line[start..].iter().take_while(|c| !is_blank(**c)).count();
    Some(start..start + length)
}

/// Whether this is a count or size, like `12`, `1,234`, `4.0K` or, if unknown, `?`.
fn is_number(word: &[char]) -> bool {
    word == ['?']
        || word.first().is_some_and(char::is_ascii_digit)
            && word.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ','))
}

/// Where the column starting at `start` ends.
fn column_end(line: &[char], start: usize, style: Style) -> usize {
    let mut position = start;
    while position < line.len() {
        match line[position] {
            '\\' if style != Style::Literal => position += 1,
            '\t' => return position,
            ' ' if line.get(position + 1).is_none_or(|c| is_blank(*c)) => return position,
            _ => (),
        }
        position += 1;
    }
    line.len()
}

/// Where the arrow between a symbolic link and its target starts.
fn find_arrow(line: &[char], start: usize, style: Style) -> Option<usize> {
    let quoted = match style {
        Style::Shell if matches!(line[start], '\'' | '"' | '$') => read_quoted(line, start),
        Style::C => read_c(line, start),
        _ => None,
    };
    let from = quoted.map_or(start, |(_, end)| end);
    let arrow = line[from..].windows(4).position(|window| window == [' ', '-', '>', ' '])?;
    Some(from + arrow)
}

/// Where a date ends, and with how many blanks it is padded.
fn date_end(line: &[char], position: usize) -> Option<(usize, usize)> {
    let is_digits = |word: &[char], pattern: &str| {
        word.len() == pattern.len()
            && word.iter().zip(pattern.chars()).all(|(c, pattern)| match pattern {
                '0' => c.is_ascii_digit(),
                pattern => *c == pattern,
            })
    };
    // With seconds and their fractions as well.
    let is_time = |word: &[char]| {
        let clock = word.split(|c| *c == '.').next().unwrap_or_default();
        ["0:00", "00:00", "00:00:00"].iter().any(|pattern| is_digits(clock, pattern))
    };

    let first = next_word(line, position)?;
    let word = &line[first.clone()];
    if word == ['?'] {
        return Some((first.end, 0));
    }
    let is_date = is_digits(word, "0000-00-00");
    if is_date || is_digits(word, "00-00") {
        let time = next_word(line, first.end).filter(|time| is_time(&line[time.clone()]));
        // The time of old files is left out by the style `iso`, but not its place.
        let Some(time) = time else { return is_date.then_some((first.end, 1)) };
        let zone = next_word(line, time.end).filter(|zone| {
            let zone = &line[zone.clone()];
            is_digits(zone, "+0000") || is_digits(zone, "-0000")
        });
        return Some((zone.map_or(time.end, |zone| zone.end), 0));
    }

    // Day and month in the order and language of the locale, then the time or the year.
    let mut end = first.end;
    for _ in 0..2 {
        let word = next_word(line, end)?;
        end = word.end;
        if is_time(&line[word.clone()]) || is_digits(&line[word], "0000") {
            return Some((end, 0));
        }
    }
    None
}

/// Number of words in dates with a `--time-style`.
///
/// `None` if they can have any number of them, `Some(None)` if they are recognised by themselves.
fn date_words(style: &str) -> Option<Option<usize>> {
    let Some(format) = style.strip_prefix('+') else { return Some(None) };
    // These contain blanks or can be empty, or start a new line.
    let unpredictable = ["%c", "%x", "%X", "%r", "%+", "%p", "%P", "%n", "%t", "\n"];
    if unpredictable.iter().any(|directive| format.contains(directive)) {
        return None;
    }
    Some(Some(format.split_whitespace().count()))
}

/// Read text quoted for a shell, returns it and where it ends.
fn read_quoted(line: &[char], start: usize) -> Option<(String, usize)> {
    let mut bytes = Vec::new();
    let mut position = start;
    loop {
        match line[position..] {
            ['\'', ..] | ['"', ..] => {
                let quote = line[position];
                position += 1;
                while *line.get(position)? != quote {
                    if quote == '"' && line[position] == '\\' {
                        position += 1;
                    }
                    push(&mut bytes, *line.get(position)?);
                    position += 1;
                }
                position += 1;
            },
            ['$', '\'', ..] => {
                let content = position + 2;
                let end = escaped_end(line, content, '\'')?;
                bytes.extend(unescape_bytes(&line[content..end])?);
                position = end + 1;
            },
            ['\\', c, ..] => {
                push(&mut bytes, c);
                position += 2;
            },
            _ => break,
        }
    }
    Some((String::from_utf8(bytes).ok()?, position))
}

/// Read a string of the C language, returns it and where it ends.
fn read_c(line: &[char], start: usize) -> Option<(String, usize)> {
    line.get(start).filter(|c| **c == '"')?;
    let end = escaped_end(line, start + 1, '"')?;
    Some((unescape(&line[start + 1..end])?, end + 1))
}

/// Position of the closing quote.
fn escaped_end(line: &[char], start: usize, quote: char) -> Option<usize> {
    let mut position = start;
    while *line.get(position)? != quote {
        position += if line[position] == '\\' { 2 } else { 1 };
    }
    Some(position)
}

fn unescape(text: &[char]) -> Option<String> {
    String::from_utf8(unescape_bytes(text)?).ok()
}

/// Replace the escape sequences of the C language.
fn unescape_bytes(text: &[char]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut chars = text.iter().copied().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            push(&mut bytes, c);
            continue;
        }
        match chars.next()? {
            'a' => bytes.push(0x07),
            'b' => bytes.push(0x08),
            'e' => bytes.push(0x1b),
            'f' => bytes.push(0x0c),
            'n' => bytes.push(b'\n'),
            'r' => bytes.push(b'\r'),
            't' => bytes.push(b'\t'),
            'v' => bytes.push(0x0b),
            digit @ '0'..='7' => {
                let mut value = digit.to_digit(8)?;
                for _ in 0..2 {
                    let Some(digit) = chars.next_if(|c| c.is_digit(8)) else { break };
                    value = value * 8 + digit.to_digit(8)?;
                }
                bytes.push(u8::try_from(value).ok()?);
            },
            c => push(&mut bytes, c),
        }
    }
    Some(bytes)
}

fn push(bytes: &mut Vec<u8>, c: char) {
    bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
}

#[cfg(test)]
mod tests;
