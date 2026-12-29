//! Finding the path at the end of a command line.

use super::commands::{self, Takes};
use super::{Entry, Insertion, MAX_LINE_BYTES, is_typeable};

/// Quotes that are open at some place of a command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quote {
    None,
    Single,
    Double,
}

/// What a path is relative to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    /// The working directory.
    Current,
    Home,
    Root,
}

/// A path at the end of a command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    /// The command line in front of the word.
    pub before: String,
    /// The word as it was typed.
    pub raw: String,
    pub base: Base,
    /// The typed path up to its last `/`, relative to `base` and without `/` at the start.
    pub directory: String,
    /// The command only takes directories.
    pub directories_only: bool,
    /// The command goes to the directory.
    pub changes_directory: bool,

    /// Where the name behind the last `/` starts in `raw`.
    name_start: usize,
    name: String,
    /// The home directory was typed without the `/` behind it.
    lacks_slash: bool,
    /// The quotes in front of the name, and at the end.
    quote_before: Quote,
    quote: Quote,
}

impl Word {
    /// Find the path in front of the cursor. `None` if there is none, or if that is not certain.
    pub fn parse(line: &str) -> Option<Self> {
        if line.len() > MAX_LINE_BYTES || line.chars().any(char::is_control) {
            return None;
        }
        let Scan { words, last, has_moved, is_redirect } = scan(line)?;
        let start = last.start;
        let raw = &line[start..];

        if last.is_unclear || last.value.starts_with('-') || last.value.contains("://") {
            return None;
        }
        // Something like `"$HOME"x`.
        if last.is_home && !last.value.is_empty() && !last.value.starts_with('/') {
            return None;
        }
        let (directory, name) = match last.slash {
            Some(slash) => last.value.split_at(slash),
            None => ("", &*last.value),
        };
        // `host:/path`, which is on that host.
        if directory.contains(':') && !directory.starts_with('/') {
            return None;
        }

        let command = commands::command(&words).ok()?;
        let takes = match command {
            _ if is_redirect => None,
            Some((command, arguments)) => commands::next_argument(command, arguments),
            None => None,
        };
        if takes == Some(Takes::Elsewhere) {
            return None;
        }
        let looks_like_path =
            last.is_home || last.slash.is_some() || (command.is_some() && name.starts_with('.'));
        if raw.is_empty() {
            if takes != Some(Takes::Directory) {
                return None;
            }
        } else if !looks_like_path && takes.is_none() {
            return None;
        }
        // The word may be assigned to a variable, and not be a path from its start.
        if command.is_none() && !is_redirect && commands::is_assignment(&last.value) {
            return None;
        }

        let base = match directory {
            _ if last.is_home => Base::Home,
            directory if directory.starts_with('/') => Base::Root,
            // `cd`, or something that runs the command in another directory.
            _ if has_moved => return None,
            _ if command.is_some_and(|(_, words)| words.iter().any(|word| word == "-C")) => {
                return None;
            },
            _ => Base::Current,
        };

        let directory = directory.trim_start_matches('/').to_owned();
        let name = name.to_owned();
        let name_start = last.name_start - start;
        let quote_before = last.quote_before;
        let lacks_slash = last.is_home && last.slash.is_none();
        Some(Self {
            before: line[..start].into(),
            raw: raw.into(),
            base,
            directory,
            directories_only: matches!(takes, Some(Takes::Directory | Takes::Directories)),
            changes_directory: takes == Some(Takes::Directory),
            name_start,
            name,
            lacks_slash,
            quote_before,
            quote: last.quote,
        })
    }

    /// What was typed behind the last `/`, without quotes.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Characters of the command line in front of the name.
    pub fn name_offset(&self) -> usize {
        self.before.chars().count() + self.raw[..self.name_start].chars().count()
    }

    /// How to turn what was typed into an entry of the directory. `None` if that cannot be done the
    /// same way in all shells.
    pub fn insert(&self, entry: &Entry) -> Option<Insertion> {
        if !is_typeable(&entry.name) {
            return None;
        }
        // It would be an option.
        if self.name_start == 0 && entry.name.starts_with(['-', '+']) {
            return None;
        }

        let (delete, quote, rest) = match entry.name.strip_prefix(&self.name) {
            Some(rest) => ("", self.quote, rest),
            None => (&self.raw[self.name_start..], self.quote_before, &*entry.name),
        };
        let mut text = String::new();
        if self.lacks_slash {
            text.push('/');
        }
        escape(rest, quote, &mut text)?;
        if entry.is_directory {
            text.push('/');
        } else {
            match quote {
                Quote::None => (),
                Quote::Single => text.push('\''),
                Quote::Double => text.push('"'),
            }
            text.push(' ');
        }
        Some(Insertion { delete: delete.into(), text })
    }

    /// The command line after an insertion.
    pub fn line_after(&self, insertion: &Insertion) -> String {
        let raw = &self.raw[..self.raw.len() - insertion.delete.len()];
        [&self.before, raw, &insertion.text].concat()
    }
}

/// Write a part of a name so that it means itself inside of quotes.
fn escape(name: &str, quote: Quote, text: &mut String) -> Option<()> {
    for c in name.chars() {
        match quote {
            Quote::None => {
                let is_plain = if c.is_ascii() {
                    c.is_ascii_alphanumeric() || "_-./,+@%:".contains(c)
                } else {
                    !c.is_whitespace()
                };
                if !is_plain {
                    text.push('\\');
                }
                text.push(c);
            },
            // In fish a backslash is special here, elsewhere it is not.
            Quote::Single if c == '\\' => return None,
            Quote::Single if c == '\'' => text.push_str(r"'\''"),
            Quote::Single => text.push(c),
            // Bash keeps the backslash in front of the first, and fish that in front of the second.
            Quote::Double if matches!(c, '!' | '`') => return None,
            Quote::Double => {
                if matches!(c, '\\' | '"' | '$') {
                    text.push('\\');
                }
                text.push(c);
            },
        }
    }
    Some(())
}

/// A command line up to its last word.
struct Scan {
    /// Words of the last command, in front of the last word.
    words: Vec<String>,
    last: Last,
    /// Something in front of the command may have changed the directory.
    has_moved: bool,
    /// The last word is where output goes to, or input comes from.
    is_redirect: bool,
}

/// The word at the end.
struct Last {
    start: usize,
    /// Without quotes. For something in the home directory this starts with the `/` behind that.
    value: String,
    /// The end of the last slash in `value`.
    slash: Option<usize>,
    is_home: bool,
    /// There is something in it whose value is not known.
    is_unclear: bool,
    /// The end of the last slash in the line, or the start of the word.
    name_start: usize,
    quote_before: Quote,
    quote: Quote,
}

impl Last {
    fn new(start: usize) -> Self {
        Self {
            start,
            value: String::new(),
            slash: None,
            is_home: false,
            is_unclear: false,
            name_start: start,
            quote_before: Quote::None,
            quote: Quote::None,
        }
    }

    /// Add a character that ends at `end` in the line.
    fn push(&mut self, c: char, end: usize) {
        self.value.push(c);
        if c == '/' {
            self.slash = Some(self.value.len());
            self.name_start = end;
            self.quote_before = self.quote;
        }
    }
}

/// Split a command line. `None` for what goes on after the line, or is not understood.
fn scan(line: &str) -> Option<Scan> {
    let mut words = Vec::new();
    let mut has_moved = false;
    let mut is_redirect = false;
    let mut last = Last::new(0);
    let mut chars = line.char_indices().peekable();

    while let Some((index, c)) = chars.next() {
        let end = index + c.len_utf8();
        let is_start = index == last.start;
        match (last.quote, c) {
            (Quote::Single, '\'') | (Quote::Double, '"') => last.quote = Quote::None,
            // Not the same in all shells.
            (Quote::Single, '\\') => last.is_unclear = true,
            (Quote::Single, _) => last.push(c, end),

            // Commands inside of the line.
            (_, '`') => return None,
            (_, '$') => {
                let rest = &line[end..];
                if rest.starts_with(['(', '\'', '"']) {
                    return None;
                }
                let is_word_start = is_start || &line[last.start..index] == "\"";
                let home = ["HOME", "{HOME}"].iter().find(|name| rest.starts_with(**name));
                let behind = home.and_then(|name| rest[name.len()..].chars().next());
                if let Some(home) = home
                    && is_word_start
                    && behind.is_none_or(|c| "/\" ;|&<>".contains(c))
                {
                    last.is_home = true;
                    // The name of the variable does not get deleted.
                    for _ in 0..home.len() {
                        chars.next();
                    }
                    last.name_start = end + home.len();
                    last.quote_before = last.quote;
                } else {
                    last.is_unclear = true;
                    last.push(c, end);
                }
            },

            (Quote::Double, '\\') => match chars.next_if(|(_, c)| "\\\"$`".contains(*c)) {
                Some((index, c)) => last.push(c, index + 1),
                None if end == line.len() => return None,
                None => last.push(c, end),
            },
            // History, in some shells.
            (Quote::Double, '!') => {
                last.is_unclear = true;
                last.push(c, end);
            },
            (Quote::Double, _) => last.push(c, end),

            (Quote::None, '\\') => {
                let (index, c) = chars.next()?;
                // Fish knows some of the letters.
                last.is_unclear |= c.is_alphanumeric();
                last.push(c, index + c.len_utf8());
            },
            (Quote::None, '\'') => last.quote = Quote::Single,
            (Quote::None, '"') => last.quote = Quote::Double,
            (Quote::None, '~') if is_start => {
                match line[end..].chars().next() {
                    None | Some('/' | ' ' | ';' | '|' | '&') => {
                        last.is_home = true;
                        last.name_start = end;
                    },
                    // Another user, or quoted.
                    Some(_) => {
                        last.is_unclear = true;
                        last.push(c, end);
                    },
                }
            },

            (Quote::None, ' ') => {
                if !is_start && !std::mem::take(&mut is_redirect) {
                    words.push(finished(&last));
                }
                last = Last::new(end);
            },
            (Quote::None, ';' | '|' | '&') => {
                if !is_start && !std::mem::take(&mut is_redirect) {
                    words.push(finished(&last));
                }
                while chars.next_if(|(_, next)| matches!(next, ';' | '|' | '&')).is_some() {}
                // Things like `&>file`.
                if chars.peek().is_some_and(|(_, next)| *next == '>') {
                    return None;
                }
                has_moved |= !words.is_empty() && commands::is_moving(&words);
                words.clear();
                is_redirect = false;
                last = Last::new(chars.peek().map_or(line.len(), |(index, _)| *index));
            },
            (Quote::None, '<' | '>') => {
                // The number of a file, like in `2>`.
                let is_number = line[last.start..index].chars().all(|c| c.is_ascii_digit());
                if !is_start && !is_number {
                    words.push(finished(&last));
                }
                if c == '>' {
                    chars.next_if(|(_, next)| *next == '>');
                    chars.next_if(|(_, next)| matches!(next, '&' | '|'));
                }
                // Here documents, and commands inside of the line.
                if chars.peek().is_some_and(|(_, next)| matches!(next, '<' | '>' | '(' | '&')) {
                    return None;
                }
                is_redirect = true;
                // Blanks may follow.
                while chars.next_if(|(_, next)| *next == ' ').is_some() {}
                last = Last::new(chars.peek().map_or(line.len(), |(index, _)| *index));
            },
            // A comment, or commands in parentheses.
            (Quote::None, '#') if is_start => return None,
            (Quote::None, '(' | ')') => return None,
            (Quote::None, '*' | '?' | '[' | ']' | '{' | '}' | '!' | '^') => {
                last.is_unclear = true;
                last.push(c, end);
            },
            (Quote::None, c) if c.is_whitespace() => return None,
            (Quote::None, _) => last.push(c, end),
        }
    }
    Some(Scan { words, last, has_moved, is_redirect })
}

/// A word in front of the last one.
fn finished(word: &Last) -> String {
    match word.is_home {
        true => format!("~{}", word.value),
        false => word.value.clone(),
    }
}
