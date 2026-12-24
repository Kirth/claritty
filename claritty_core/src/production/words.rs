//! Splits a command line into the commands it consists of.
//!
//! This reads what bash, zsh and fish have in common, leniently: it always finds something, and
//! rather finds a command too much than one too few.

use std::mem;

/// Commands inside of commands that are followed.
pub(super) const MAX_DEPTH: usize = 8;

/// Most commands read from a line.
const MAX_COMMANDS: usize = 512;

/// A word without its quotes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Word {
    pub text: String,
    /// It has a `*`, `?` or `[` the shell replaces.
    pub is_pattern: bool,
}

/// One command with its arguments.
#[derive(Debug, Clone, Default)]
pub(super) struct Command {
    pub words: Vec<Word>,
    /// Files that are truncated by `>`.
    pub truncated: Vec<String>,
    /// Whether there is a `>>` to somewhere.
    pub appends: bool,
    /// Here-documents and here-strings.
    pub input: Vec<String>,
    /// It reads the output of the command before it.
    pub is_piped: bool,
    /// The part of the line it was read from.
    pub source: String,
}

/// What a command line consists of.
#[derive(Debug, Default)]
pub(super) struct Script {
    pub commands: Vec<Command>,
    /// Something in it cannot be known, like `!!`.
    pub is_unknown: bool,
}

impl Script {
    /// Read a line. A `#` starts a comment in bash, but not in every zsh.
    pub fn parse(line: &str, has_comments: bool) -> Self {
        let mut script = Self::default();
        let is_replacing = line.trim_start().starts_with('^');
        script.is_unknown = is_replacing && line.matches('^').count() > 1;
        script.read(line, has_comments, 0);
        script
    }

    fn read(&mut self, line: &str, has_comments: bool, depth: usize) {
        let mut parser = Parser {
            chars: line.chars().collect(),
            position: 0,
            has_comments,
            documents: Vec::new(),
            script: self,
        };
        parser.list(false, depth);
    }
}

struct Parser<'a> {
    chars: Vec<char>,
    position: usize,
    has_comments: bool,
    /// Here-documents that start on the next line: index of the command, and what ends them.
    documents: Vec<(usize, String)>,
    script: &'a mut Script,
}

/// What the next word is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    Argument,
    /// The file of a `>`.
    Truncated,
    /// The file of any other redirection.
    File,
    /// The end of a here-document.
    Delimiter,
    /// A here-string.
    Text,
}

/// A command that is being read.
struct Current {
    index: usize,
    start: usize,
    word: Option<Word>,
    expect: Expect,
}

impl Parser<'_> {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.position + offset).copied()
    }

    /// Go on if this is next.
    fn eat(&mut self, text: &str) -> bool {
        let is_next = text.chars().enumerate().all(|(offset, c)| self.peek(offset) == Some(c));
        if is_next {
            self.position += text.chars().count();
        }
        is_next
    }

    fn start(&mut self, is_piped: bool) -> Current {
        self.script.commands.push(Command { is_piped, ..Default::default() });
        Current {
            index: self.script.commands.len() - 1,
            start: self.position,
            word: None,
            expect: Expect::Argument,
        }
    }

    fn end_word(&mut self, current: &mut Current) {
        let Some(word) = current.word.take() else { return };
        let command = &mut self.script.commands[current.index];
        match mem::replace(&mut current.expect, Expect::Argument) {
            Expect::Argument => command.words.push(word),
            Expect::Truncated => command.truncated.push(word.text),
            Expect::File => (),
            Expect::Delimiter => self.documents.push((current.index, word.text)),
            Expect::Text => command.input.push(word.text),
        }
    }

    fn end_command(&mut self, current: &mut Current, end: usize) {
        self.end_word(current);
        let source: String = self.chars[current.start.min(end)..end].iter().collect();
        self.script.commands[current.index].source = source.trim().into();
    }

    /// Read commands up to the end, or to the `)` of a substitution.
    fn list(&mut self, is_nested: bool, depth: usize) {
        if depth > MAX_DEPTH || self.script.commands.len() > MAX_COMMANDS {
            self.script.is_unknown = true;
            self.position = self.chars.len();
            return;
        }

        let mut open = 0;
        let mut current = self.start(false);
        while let Some(c) = self.peek(0) {
            let start = self.position;
            self.position += 1;
            match c {
                ' ' | '\t' | '\r' => self.end_word(&mut current),
                '#' if self.has_comments && current.word.is_none() => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.position += 1;
                    }
                },
                ')' if is_nested && open == 0 => {
                    self.end_command(&mut current, start);
                    return;
                },
                '\n' | ';' | '(' | ')' => {
                    match c {
                        '(' => open += 1,
                        ')' => open = usize::saturating_sub(open, 1),
                        _ => (),
                    }
                    self.end_command(&mut current, start);
                    if c == '\n' {
                        self.read_documents();
                    }
                    current = self.start(false);
                },
                '&' if self.peek(0) == Some('>') => self.redirect(&mut current, depth),
                '&' | '|' => {
                    self.end_command(&mut current, start);
                    let is_pipe = c == '|' && !self.eat("|");
                    self.position += usize::from(self.peek(0) == Some('&'));
                    current = self.start(is_pipe);
                },
                '<' | '>' => {
                    self.position -= 1;
                    // The number of what is redirected.
                    let is_number = |word: &Word| word.text.chars().all(|c| c.is_ascii_digit());
                    if current.word.as_ref().is_some_and(is_number) {
                        current.word = None;
                    }
                    self.redirect(&mut current, depth);
                },
                _ => {
                    let mut word = current.word.take().unwrap_or_default();
                    self.character(c, &mut word, depth);
                    current.word = Some(word);
                },
            }
        }
        self.end_command(&mut current, self.chars.len());
    }

    /// Read an operator with `<` or `>`.
    fn redirect(&mut self, current: &mut Current, depth: usize) {
        if self.peek(1) == Some('(') {
            self.position += 2;
            self.list(true, depth + 1);
            current.word.get_or_insert_default().text.push_str("/dev/fd/0");
            return;
        }
        self.end_word(current);
        current.expect = if self.eat("<<<") {
            Expect::Text
        } else if self.eat("<<-") || self.eat("<<") {
            Expect::Delimiter
        } else if self.eat(">>") {
            self.script.commands[current.index].appends = true;
            Expect::File
        } else if self.eat(">|") || self.eat(">!") || self.eat(">&") || self.eat(">") {
            Expect::Truncated
        } else {
            self.position += 1;
            self.position += usize::from(matches!(self.peek(0), Some('&' | '>')));
            Expect::File
        };
    }

    /// Read here-documents, which start here.
    fn read_documents(&mut self) {
        for (index, delimiter) in mem::take(&mut self.documents) {
            let rest: String = self.chars[self.position..].iter().collect();
            let mut length = 0;
            let mut is_closed = false;
            for line in rest.split_inclusive('\n') {
                if line.trim() == delimiter {
                    is_closed = true;
                    self.script.commands[index].input.push(rest.chars().take(length).collect());
                    length += line.chars().count();
                    break;
                }
                length += line.chars().count();
            }
            // Without an end it was something else, like `1 << 2`.
            if is_closed {
                self.position += length;
            }
        }
    }

    /// Read what starts with a character that is part of a word.
    fn character(&mut self, c: char, word: &mut Word, depth: usize) {
        match c {
            '\\' => {
                if let Some(next) = self.peek(0) {
                    self.position += 1;
                    if next != '\n' {
                        word.text.push(next);
                    }
                }
            },
            '\'' => {
                while let Some(c) = self.peek(0) {
                    self.position += 1;
                    if c == '\'' {
                        break;
                    }
                    word.text.push(c);
                }
            },
            '"' => {
                while let Some(c) = self.peek(0) {
                    self.position += 1;
                    match c {
                        '"' => break,
                        '\\' if self.peek(0).is_some_and(|c| "\\\"$`\n".contains(c)) => {
                            word.text.extend(self.peek(0).filter(|c| *c != '\n'));
                            self.position += 1;
                        },
                        '!' if self.peek(0) != Some('"') => self.history(word),
                        '$' | '`' => self.substitution(c, word, depth),
                        c => word.text.push(c),
                    }
                }
            },
            '$' if self.eat("'") => {
                while let Some(c) = self.peek(0) {
                    self.position += 1;
                    match (c, self.peek(0)) {
                        ('\'', _) => break,
                        ('\\', Some(escaped)) => {
                            self.position += 1;
                            word.text.push(match escaped {
                                'n' | 'r' => '\n',
                                't' => '\t',
                                c => c,
                            });
                        },
                        _ => word.text.push(c),
                    }
                }
            },
            '$' | '`' => self.substitution(c, word, depth),
            '!' => self.history(word),
            c => {
                word.is_pattern |= matches!(c, '*' | '?' | '[');
                word.text.push(c);
            },
        }
    }

    /// Whether a `!` stands for a command of the history. Only the shell knows for which one.
    fn history(&mut self, word: &mut Word) {
        let is_plain = self.peek(0).is_none_or(|c| c.is_whitespace() || "=(;&|)'".contains(c));
        let is_after = word.text.ends_with(['$', '{', '[']);
        self.script.is_unknown |= !is_plain && !is_after;
        word.text.push('!');
    }

    /// Read the commands of a `$(…)` or of backticks, and leave a `$` in place of their output.
    fn substitution(&mut self, c: char, word: &mut Word, depth: usize) {
        word.text.push('$');
        if c == '$' {
            if self.eat("(") {
                self.list(true, depth + 1);
            }
            return;
        }

        let mut inner = String::new();
        while let Some(c) = self.peek(0) {
            self.position += 1;
            match c {
                '`' => break,
                '\\' if self.peek(0).is_some_and(|c| "\\`$".contains(c)) => {
                    inner.extend(self.peek(0));
                    self.position += 1;
                },
                c => inner.push(c),
            }
        }
        self.script.read(&inner, self.has_comments, depth + 1);
    }
}
