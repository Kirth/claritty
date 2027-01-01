//! The search language of the history.
//!
//! [`parse`] turns what somebody typed into a [`Query`], and tells where its tokens are and what is
//! wrong with them. It never fails: what makes no sense is reported and left out. [`set_filter`] is
//! the way back, it changes the filters in such a text.
//!
//! ```text
//! input   = { token }                         separated by blanks
//! token   = [ "-" | "!" ] ( filter | word )   negated; "--" starts a word
//! filter  = key ":" value { "," value }
//! word    = [ "^" ] text [ "$" ]
//! value   = text
//! text    = characters, `*` and `?` are wildcards, quotes make everything literal
//! ```
//!
//! In a word only a quote at the start is special, like in `"cargo test"`: commands are full of
//! quotes. Within quotes `\"` and `\\` are a quote and a backslash.

use std::ops::Range;
use std::path::PathBuf;
use std::time::SystemTime;

use claritty_core::ScopeKind;

use crate::flags::CommandFlag;
use crate::pattern::Pattern;
use crate::query::{
    BranchFilter, Comparison, CwdFilter, DurationFilter, ExitFilter, HostFilter, Query, TimeRange,
    Values,
};

mod directory;
mod edit;
mod time;

pub use edit::{quoted, set_filter};

/// Words and values in one search at most.
const MAX_TERMS: usize = 256;

/// Characters in a word or value at most.
const MAX_TERM_LENGTH: usize = 2000;

/// What `.`, `~` and relative times refer to.
#[derive(Debug, Clone)]
pub struct Context {
    /// Current directory.
    pub cwd: Option<PathBuf>,
    pub home: Option<PathBuf>,
    /// Name of this machine.
    pub host: Option<String>,
    /// Current git branch.
    pub branch: Option<String>,
    pub now: SystemTime,
    /// Seconds between UTC and local time at a Unix time, positive east of Greenwich.
    pub utc_offset: fn(i64) -> i64,
}

impl Default for Context {
    /// Knows the time, in UTC.
    fn default() -> Self {
        Self {
            cwd: None,
            home: None,
            host: None,
            branch: None,
            now: SystemTime::now(),
            utc_offset: |_| 0,
        }
    }
}

/// Properties of a command to filter by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Exit,
    Dir,
    Host,
    Branch,
    In,
    Via,
    As,
    Is,
    Time,
    Since,
    Before,
    Took,
    Out,
}

impl Key {
    pub const ALL: [Self; 13] = [
        Self::Exit,
        Self::Dir,
        Self::Host,
        Self::Branch,
        Self::In,
        Self::Via,
        Self::As,
        Self::Is,
        Self::Time,
        Self::Since,
        Self::Before,
        Self::Took,
        Self::Out,
    ];

    /// The name in front of the colon.
    pub fn name(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Dir => "dir",
            Self::Host => "host",
            Self::Branch => "branch",
            Self::In => "in",
            Self::Via => "via",
            Self::As => "as",
            Self::Is => "is",
            Self::Time => "time",
            Self::Since => "since",
            Self::Before => "before",
            Self::Took => "took",
            Self::Out => "out",
        }
    }

    /// Values it takes, for messages.
    fn examples(self) -> &'static str {
        match self {
            Self::Exit => "fail, ok, 101 or >0",
            Self::Dir => "., =., ~/src, /srv, name* or name*/",
            Self::Host => ". or a name like web-*",
            Self::Branch => ". or a name like feat/*",
            Self::In => "ssh, nix, kube, docker, sudo, su or shell",
            Self::Via => "a host like jump-*",
            Self::As => "a user like root",
            Self::Is => "prod, confirmed or unguarded",
            Self::Time => "1h, today, 7d, 2026-12-24 or 2026-12-01..2026-12-24",
            Self::Since | Self::Before => "2d, 3h, today, yesterday or 2026-12-01",
            Self::Took => ">30s, <1s or >=2m",
            Self::Out => "text in the output",
        }
    }

    /// A search with this key and what it finds, for a list of all keys.
    pub fn help(self) -> (&'static str, &'static str) {
        match self {
            Self::Exit => ("exit:fail", "how it ended, also exit:ok exit:101 exit:1,2 exit:>0"),
            Self::Dir => ("dir:~/src", "and below; dir:. is here, dir:=. only here, dir:* all"),
            Self::Host => ("host:web-*", "on these hosts; host:. is this one"),
            Self::Branch => ("branch:feat/*", "on these git branches; branch:. is the current one"),
            Self::In => ("in:ssh", "shells of a kind, also nix kube docker sudo su shell"),
            Self::Via => ("via:jump-*", "on a host that was reached through this one"),
            Self::As => ("as:root", "as this user"),
            Self::Is => ("is:prod", "in production, also confirmed unguarded uncertain"),
            Self::Time => ("time:today", "when, also 1h 7d 2026-12-24 2026-12-01..2026-12-24"),
            Self::Since => ("since:2d", "from then on, also yesterday 2026-12-01T09:30"),
            Self::Before => ("before:1h", "up to then, takes the same as since:"),
            Self::Took => ("took:>30s", "how long it ran, in ms s m h"),
            Self::Out => ("out:panicked", "in the output, also out:\"no such file\" out:err*42"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// Text in the command line.
    Word,
    Filter(Key),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenState {
    Valid,
    /// Still to be finished: no value yet, or a missing quote.
    Incomplete,
    /// At least a part of it is ignored.
    Invalid,
}

/// Part of the input, for coloring it. Ranges are in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// The whole token.
    pub span: Range<usize>,
    /// What follows the key, or the sign of a word.
    pub value: Range<usize>,
    /// Characters with a meaning, like wildcards.
    pub syntax: Vec<Range<usize>>,
    pub kind: TokenKind,
    pub negated: bool,
    pub state: TokenState,
    /// Whether it takes part in the search.
    pub used: bool,
}

/// Something to tell about the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub span: Range<usize>,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    pub query: Query,
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Parsed {
    /// Filters by a property.
    pub fn filters(&self, key: Key) -> impl Iterator<Item = &Token> {
        self.tokens.iter().filter(move |token| token.kind == TokenKind::Filter(key))
    }

    /// Whether a filter by a property takes part in the search.
    pub fn uses(&self, key: Key) -> bool {
        self.filters(key).any(|token| token.used)
    }
}

/// Text between separators, without the quotes.
#[derive(Debug, Clone, Default)]
struct Text {
    /// Characters, and whether they are literal.
    chars: Vec<(char, bool)>,
    span: Range<usize>,
    syntax: Vec<Range<usize>>,
    /// The closing quote is missing.
    unclosed: bool,
}

impl Text {
    fn plain(&self) -> String {
        self.chars.iter().map(|(c, _)| c).collect()
    }

    /// Whether this is exactly `text`, without quotes.
    fn is(&self, text: &str) -> bool {
        self.chars.iter().map(|&(c, literal)| (!literal).then_some(c)).eq(text.chars().map(Some))
    }
}

/// Characters between tokens. Control characters have no use in a search.
fn is_blank(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

struct Lexer<'a> {
    input: &'a str,
    position: usize,
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.input[self.position..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let next = self.peek()?;
        self.position += next.len_utf8();
        Some(next)
    }

    fn skip_blanks(&mut self) {
        while self.peek().is_some_and(is_blank) {
            self.next();
        }
    }

    /// The sign of a negated token. It needs something behind it, and `--long` options are words.
    fn negation(&mut self) -> bool {
        let mut chars = self.rest().chars();
        let negated = match (chars.next(), chars.next()) {
            (Some('-'), Some('-')) => false,
            (Some('-' | '!'), Some(next)) => !is_blank(next),
            _ => false,
        };
        if negated {
            self.position += 1;
        }
        negated
    }

    fn key(&mut self) -> Option<Key> {
        let (name, _) = self.rest().split_once(':')?;
        let key = Key::ALL.into_iter().find(|key| key.name() == name)?;
        self.position += name.len() + 1;
        Some(key)
    }

    /// Text up to a blank. In a list also up to a comma, and with quotes anywhere.
    fn text(&mut self, list: bool) -> Text {
        let mut text = Text { span: self.position..self.position, ..Text::default() };
        let quotes = list || self.peek() == Some('"');
        let mut quoted = false;
        while let Some(c) = self.peek() {
            if !quoted && (is_blank(c) || (list && c == ',')) {
                break;
            }
            let start = self.position;
            self.next();
            match c {
                '"' if quotes => {
                    quoted = !quoted;
                    text.syntax.push(start..self.position);
                },
                '\\' if quoted && matches!(self.peek(), Some('"' | '\\')) => {
                    text.syntax.push(start..self.position);
                    text.chars.extend(self.next().map(|c| (c, true)));
                },
                // Not in any command or output, and SQLite stops reading at some of them.
                c if c.is_control() => (),
                '*' | '?' if !quoted => {
                    text.syntax.push(start..self.position);
                    text.chars.push((c, false));
                },
                c => text.chars.push((c, quoted)),
            }
        }
        text.span.end = self.position;
        text.unclosed = quoted;
        text
    }
}

/// Condition of a filter.
enum Filter {
    Cwd(CwdFilter),
    Host(HostFilter),
    Branch(BranchFilter),
    Exit(ExitFilter),
    Scope(ScopeKind),
    Via(Pattern),
    User(Pattern),
    Flag(CommandFlag),
    Time(TimeRange),
    Since(SystemTime),
    Before(SystemTime),
    Took(DurationFilter),
    Out(Pattern),
}

/// Why a value has no effect.
#[derive(Debug)]
enum Problem {
    /// Nothing there yet.
    Missing,
    /// It is not what the key takes.
    Unknown,
    /// Something else, in words.
    Other(String),
}

impl From<&str> for Problem {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

/// A condition, `None` if everything meets it.
type Condition<T> = Result<Option<T>, Problem>;

/// Read a search. Never fails, see the module documentation.
pub fn parse(input: &str, context: &Context) -> Parsed {
    let mut parser =
        Parser { context, parsed: Parsed::default(), terms: 0, unrestricted: Vec::new() };
    let mut lexer = Lexer { input, position: 0 };
    loop {
        lexer.skip_blanks();
        if lexer.peek().is_none() {
            break;
        }
        if parser.terms >= MAX_TERMS {
            let message = format!("only the first {MAX_TERMS} terms are used");
            parser.report(lexer.position..input.len(), message);
            break;
        }
        parser.token(&mut lexer);
    }
    parser.finish()
}

/// Collects the results while reading the input.
struct Parser<'a> {
    context: &'a Context,
    parsed: Parsed,
    /// Words and values so far.
    terms: usize,
    /// Filters with a value like `*`, which makes other values pointless.
    unrestricted: Vec<Key>,
}

impl Parser<'_> {
    fn finish(mut self) -> Parsed {
        let query = &mut self.parsed.query;
        for key in self.unrestricted {
            match key {
                Key::Dir => query.cwd.include.clear(),
                Key::Host => query.host.include.clear(),
                Key::Branch => query.branch.include.clear(),
                Key::In => query.scope.include.clear(),
                Key::Via => query.via.include.clear(),
                Key::As => query.user.include.clear(),
                Key::Out => query.output.include.clear(),
                Key::Exit | Key::Is | Key::Time | Key::Since | Key::Before | Key::Took => (),
            }
        }
        self.parsed
    }

    fn report(&mut self, span: Range<usize>, message: impl Into<String>) {
        self.parsed.diagnostics.push(Diagnostic { span, message: message.into() });
    }

    fn token(&mut self, lexer: &mut Lexer) {
        let start = lexer.position;
        let negated = lexer.negation();
        let sign = start..lexer.position;
        let key = lexer.key();
        let value = lexer.position;
        let mut token = Token {
            span: start..value,
            value: value..value,
            syntax: if negated { vec![sign] } else { Vec::new() },
            kind: key.map_or(TokenKind::Word, TokenKind::Filter),
            negated,
            state: TokenState::Valid,
            used: false,
        };
        match key {
            Some(key) => self.filter(lexer, key, &mut token),
            None => self.word(lexer, &mut token),
        }
        token.span.end = lexer.position;
        token.value.end = lexer.position;
        self.parsed.tokens.push(token);
    }

    fn word(&mut self, lexer: &mut Lexer, token: &mut Token) {
        let mut rest = lexer.rest().chars();
        let at_start = rest.next() == Some('^') && rest.next().is_some_and(|next| !is_blank(next));
        if at_start {
            token.syntax.push(lexer.position..lexer.position + 1);
            lexer.next();
        }
        let mut text = lexer.text(false);
        let at_end = text.chars.len() > 1 && text.chars.last() == Some(&('$', false));
        if at_end {
            text.chars.pop();
            text.syntax.push(text.span.end - 1..text.span.end);
        }

        let condition = if text.chars.is_empty() {
            Err(Problem::Missing)
        } else {
            Ok(pattern(&text).map(|pattern| pattern.anchored(at_start, at_end)))
        };
        if let Some(Some(pattern)) = self.check(token, None, text, condition) {
            let query = &mut self.parsed.query;
            if token.negated { &mut query.without } else { &mut query.words }.push(pattern);
        }
    }

    fn filter(&mut self, lexer: &mut Lexer, key: Key, token: &mut Token) {
        let mut values = 0;
        loop {
            let text = lexer.text(true);
            let last = lexer.peek() != Some(',');
            // A comma without a value next to it is fine, as in a list that is being typed.
            if !text.span.is_empty() || (last && values == 0) {
                values += 1;
                let condition = self.condition(key, &text);
                match self.check(token, Some(key), text, condition) {
                    Some(Some(filter)) => self.add(filter, token.negated),
                    Some(None) => self.unrestricted.push(key),
                    None => (),
                }
            }
            if last {
                break;
            }
            lexer.next();
        }
    }

    fn condition(&self, key: Key, text: &Text) -> Condition<Filter> {
        let context = self.context;
        if text.chars.is_empty() {
            return Err(Problem::Missing);
        }
        Ok(match key {
            Key::Exit => Some(Filter::Exit(exit_filter(&text.plain())?)),
            Key::Dir => directory::filter(text, context)?.map(Filter::Cwd),
            Key::Host if text.is(".") => {
                let host = context.host.clone().ok_or("the name of this machine is not known")?;
                Some(Filter::Host(HostFilter::Same(host)))
            },
            Key::Host => pattern(text).map(|pattern| Filter::Host(HostFilter::Like(pattern))),
            Key::Branch if text.is(".") => {
                let branch = context.branch.clone().ok_or("there is no git branch here")?;
                Some(Filter::Branch(BranchFilter::Is(branch)))
            },
            Key::Branch => pattern(text).map(|pattern| Filter::Branch(BranchFilter::Like(pattern))),
            Key::In if pattern(text).is_none() => None,
            Key::In => {
                let kind = ScopeKind::from_name(&text.plain().to_lowercase());
                Some(Filter::Scope(kind.ok_or(Problem::Unknown)?))
            },
            Key::Via => pattern(text).map(Filter::Via),
            Key::As => pattern(text).map(Filter::User),
            Key::Is => {
                let flag = CommandFlag::from_name(&text.plain().to_lowercase());
                Some(Filter::Flag(flag.ok_or(Problem::Unknown)?))
            },
            Key::Time => Some(Filter::Time(time::range(&text.plain(), context)?)),
            Key::Since => Some(Filter::Since(time::point(&text.plain(), context)?)),
            Key::Before => Some(Filter::Before(time::point(&text.plain(), context)?)),
            Key::Took => Some(Filter::Took(duration_filter(&text.plain())?)),
            Key::Out => pattern(text).map(Filter::Out),
        })
    }

    /// Take note of a word or value. Returns its condition, or reports why it has none.
    fn check<T>(
        &mut self,
        token: &mut Token,
        key: Option<Key>,
        text: Text,
        condition: Condition<T>,
    ) -> Option<Option<T>> {
        self.terms += 1;
        let condition = match condition {
            _ if self.terms > MAX_TERMS => {
                // Reported by the caller, or for the first value too many.
                if self.terms > MAX_TERMS + 1 {
                    return None;
                }
                Err(Problem::Other(format!("only the first {MAX_TERMS} terms are used")))
            },
            _ if text.chars.len() > MAX_TERM_LENGTH => {
                Err(Problem::Other(format!("longer than {MAX_TERM_LENGTH} characters")))
            },
            Ok(None) if token.negated => Err("this would exclude everything".into()),
            condition => condition,
        };

        let missing = matches!(condition, Err(Problem::Missing));
        if (missing || text.unclosed) && token.state == TokenState::Valid {
            token.state = TokenState::Incomplete;
        }
        let span =
            if text.span.is_empty() { token.span.start..text.span.end } else { text.span.clone() };
        let name = key.map_or("", Key::name);
        let examples = key.map_or("", Key::examples);
        let message = match condition {
            Ok(condition) => {
                if text.unclosed {
                    self.report(span, "the closing quote is missing");
                }
                token.used = true;
                token.syntax.extend(text.syntax);
                return Some(condition);
            },
            Err(Problem::Missing) if key.is_none() => "nothing between the quotes".into(),
            Err(Problem::Missing) => format!("{name}: takes {examples}"),
            Err(Problem::Unknown) => {
                token.state = TokenState::Invalid;
                let value: String = text.plain().chars().take(40).collect();
                format!("{name}:{value} is ignored, {name}: takes {examples}")
            },
            Err(Problem::Other(message)) => {
                token.state = TokenState::Invalid;
                format!("ignored: {message}")
            },
        };
        self.report(span, message);
        None
    }

    fn add(&mut self, filter: Filter, negated: bool) {
        fn push<T>(values: &mut Values<T>, value: T, negated: bool) {
            if negated { &mut values.exclude } else { &mut values.include }.push(value);
        }
        let query = &mut self.parsed.query;
        match filter {
            Filter::Cwd(filter) => push(&mut query.cwd, filter, negated),
            Filter::Host(filter) => push(&mut query.host, filter, negated),
            Filter::Branch(filter) => push(&mut query.branch, filter, negated),
            Filter::Exit(filter) => push(&mut query.exit, filter, negated),
            Filter::Scope(kind) => push(&mut query.scope, kind, negated),
            Filter::Via(pattern) => push(&mut query.via, pattern, negated),
            Filter::User(pattern) => push(&mut query.user, pattern, negated),
            Filter::Flag(flag) => push(&mut query.flag, flag, negated),
            Filter::Time(range) => push(&mut query.time, range, negated),
            Filter::Since(time) => push(&mut query.since, time, negated),
            Filter::Before(time) => push(&mut query.before, time, negated),
            Filter::Took(filter) => push(&mut query.took, filter, negated),
            Filter::Out(pattern) => push(&mut query.output, pattern, negated),
        }
    }
}

/// `None` if there are only wildcards.
fn pattern(text: &Text) -> Option<Pattern> {
    let pattern = Pattern::new(text.chars.iter().copied());
    (!pattern.is_blank()).then_some(pattern)
}

/// Split a comparison off, longest operators first.
fn comparison(text: &str) -> Option<(Comparison, &str)> {
    [
        Comparison::GreaterOrEqual,
        Comparison::LessOrEqual,
        Comparison::Greater,
        Comparison::Less,
        Comparison::Equal,
    ]
    .into_iter()
    .find_map(|comparison| Some((comparison, text.strip_prefix(comparison.operator())?)))
}

fn exit_filter(text: &str) -> Result<ExitFilter, Problem> {
    match text.to_lowercase().as_str() {
        "fail" | "failed" => return Ok(ExitFilter::Failed),
        "ok" => return Ok(ExitFilter::Succeeded),
        _ => (),
    }
    let (comparison, status) = comparison(text).unwrap_or((Comparison::Equal, text));
    let status: i32 = status.parse().map_err(|_| Problem::Unknown)?;
    Ok(ExitFilter::Compare(comparison, status.into()))
}

fn duration_filter(text: &str) -> Result<DurationFilter, Problem> {
    let (comparison, duration) = comparison(text)
        .filter(|(comparison, _)| *comparison != Comparison::Equal)
        .ok_or(Problem::Unknown)?;
    let duration = time::duration(duration, &time::RUN_UNITS).ok_or(Problem::Unknown)?;
    Ok(DurationFilter { comparison, duration })
}

#[cfg(test)]
mod tests;
