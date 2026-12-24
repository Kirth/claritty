//! Text patterns of the search language: literal text with wildcards.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

/// Size limit of compiled patterns. Terms are limited in length by the parser, this only has to be
/// large enough for all of those.
const REGEX_SIZE_LIMIT: usize = 64 * 1024 * 1024;

/// Trigrams of one text that are looked up in the index at most. The matches are checked anyway.
const MAX_TRIGRAMS: usize = 24;

/// Part of a [`Pattern`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Text(String),
    /// `?`, exactly one character.
    One,
    /// `*`, any number of characters.
    Many,
}

/// Text to search for, which may contain wildcards.
///
/// It ignores case unless it contains an uppercase letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pieces: Vec<Piece>,
    at_start: bool,
    at_end: bool,
    case_sensitive: bool,
}

/// What a pattern is compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Any part of a command line. Wildcards match line breaks.
    Command,
    /// Any part of a line of output.
    Line,
    /// A whole name.
    Name,
}

impl Pattern {
    /// Text without wildcards.
    pub fn literal(text: &str) -> Self {
        Self::new(text.chars().map(|c| (c, true)))
    }

    /// Text where `*` and `?` are wildcards, unless they are marked as literal.
    pub(crate) fn new(chars: impl IntoIterator<Item = (char, bool)>) -> Self {
        let mut pieces = Vec::new();
        let mut case_sensitive = false;
        for (c, literal) in chars {
            match (c, literal) {
                ('*', false) => {
                    if pieces.last() != Some(&Piece::Many) {
                        pieces.push(Piece::Many);
                    }
                },
                ('?', false) => pieces.push(Piece::One),
                _ => {
                    case_sensitive |= c.is_uppercase();
                    match pieces.last_mut() {
                        Some(Piece::Text(text)) => text.push(c),
                        _ => pieces.push(Piece::Text(c.into())),
                    }
                },
            }
        }
        Self { pieces, at_start: false, at_end: false, case_sensitive }
    }

    /// Only match at the start or the end.
    pub(crate) fn anchored(mut self, at_start: bool, at_end: bool) -> Self {
        self.at_start = at_start;
        self.at_end = at_end;
        self
    }

    /// Whether there is nothing but wildcards.
    pub(crate) fn is_blank(&self) -> bool {
        !self.pieces.iter().any(|piece| matches!(piece, Piece::Text(_)))
    }

    /// The only piece, if the pattern is nothing but text that can be anywhere, in any case.
    fn plain_text(&self) -> Option<&str> {
        match &self.pieces[..] {
            [Piece::Text(text)] if !self.at_start && !self.at_end && !self.case_sensitive => {
                Some(text)
            },
            _ => None,
        }
    }

    fn texts(&self) -> impl Iterator<Item = &str> {
        self.pieces.iter().filter_map(|piece| match piece {
            Piece::Text(text) => Some(text.as_str()),
            _ => None,
        })
    }

    /// Full text query for an index of trigrams with positions, `None` if all texts are too short.
    ///
    /// The flag tells whether the matches are those of the pattern, instead of some more.
    pub(crate) fn phrase_query(&self) -> Option<(String, bool)> {
        let phrases: Vec<_> =
            self.texts().filter(|text| is_indexable(text)).map(fts_string).collect();
        let exact = self.plain_text().is_some_and(is_indexable);
        (!phrases.is_empty()).then(|| (phrases.join(" AND "), exact))
    }

    /// Full text query for an index of trigrams without positions, which finds more than the
    /// pattern does. `None` if all texts are too short.
    pub(crate) fn trigram_query(&self) -> Option<String> {
        let mut trigrams = Vec::new();
        for text in self.texts() {
            let chars: Vec<char> = text.chars().collect();
            for trigram in chars.windows(3) {
                let trigram = fts_string(&trigram.iter().collect::<String>());
                if !trigrams.contains(&trigram) {
                    trigrams.push(trigram);
                }
                if trigrams.len() == MAX_TRIGRAMS {
                    break;
                }
            }
        }
        (!trigrams.is_empty()).then(|| trigrams.join(" AND "))
    }

    /// Every text is a group of its own.
    pub(crate) fn regex(&self, scope: Scope) -> Result<Regex, regex::Error> {
        let whole = scope == Scope::Name;
        let mut regex = String::new();
        if self.at_start || whole {
            regex.push_str(r"\A");
        }
        let last = self.pieces.len().saturating_sub(1);
        for (index, piece) in self.pieces.iter().enumerate() {
            match piece {
                Piece::Text(text) => {
                    regex.push('(');
                    regex.push_str(&regex::escape(text));
                    regex.push(')');
                },
                Piece::One => regex.push('.'),
                // Pointless at the ends.
                Piece::Many if !whole && (index == 0 && !self.at_start) => (),
                Piece::Many if !whole && (index == last && !self.at_end) => (),
                Piece::Many => regex.push_str(".*?"),
            }
        }
        if whole {
            regex.push_str(r"\z");
        } else if self.at_end {
            regex.push_str(r"[\r\n]*\z");
        }
        build_regex(&regex, !self.case_sensitive, scope != Scope::Line)
    }
}

impl std::fmt::Display for Pattern {
    /// In the syntax of the search language.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.at_start {
            f.write_str("^")?;
        }
        let quoted = self.texts().any(|text| {
            text.contains(|c: char| c.is_whitespace() || matches!(c, '*' | '?' | '"' | ','))
        });
        if quoted {
            f.write_str("\"")?;
        }
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) if quoted => {
                    f.write_str(&text.replace('\\', "\\\\").replace('"', "\\\""))?;
                },
                Piece::Text(text) => f.write_str(text)?,
                Piece::One if quoted => f.write_str("\"?\"")?,
                Piece::One => f.write_str("?")?,
                Piece::Many if quoted => f.write_str("\"*\"")?,
                Piece::Many => f.write_str("*")?,
            }
        }
        if quoted {
            f.write_str("\"")?;
        }
        if self.at_end {
            f.write_str("$")?;
        }
        Ok(())
    }
}

pub(crate) fn build_regex(
    regex: &str,
    ignore_case: bool,
    dot_matches_new_line: bool,
) -> Result<Regex, regex::Error> {
    RegexBuilder::new(regex)
        .case_insensitive(ignore_case)
        .dot_matches_new_line(dot_matches_new_line)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
}

/// The trigram tokenizer finds nothing shorter.
fn is_indexable(text: &str) -> bool {
    text.chars().nth(2).is_some()
}

/// A string in the full text query syntax.
fn fts_string(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// Finds where the terms of a search occur in a text, to show them.
#[derive(Debug, Clone, Default)]
pub struct Highlighter {
    patterns: Vec<Regex>,
}

impl Highlighter {
    /// Patterns in command lines.
    pub fn commands<'a>(patterns: impl IntoIterator<Item = &'a Pattern>) -> Self {
        Self::new(patterns, Scope::Command)
    }

    /// Patterns in output.
    pub fn output<'a>(patterns: impl IntoIterator<Item = &'a Pattern>) -> Self {
        Self::new(patterns, Scope::Line)
    }

    fn new<'a>(patterns: impl IntoIterator<Item = &'a Pattern>, scope: Scope) -> Self {
        let patterns = patterns
            .into_iter()
            .filter(|pattern| !pattern.is_blank())
            .filter_map(|pattern| pattern.regex(scope).ok())
            .collect();
        Self { patterns }
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Text that is matched literally, sorted and without overlaps. Only looks at the first `limit`
    /// matches of every pattern.
    pub fn find(&self, text: &str, limit: usize) -> Vec<Range<usize>> {
        let mut found: Vec<Range<usize>> = Vec::new();
        for pattern in &self.patterns {
            for captures in pattern.captures_iter(text).take(limit) {
                found.extend(captures.iter().skip(1).flatten().map(|group| group.range()));
            }
        }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `*` and `?` are wildcards.
    fn glob(text: &str) -> Pattern {
        Pattern::new(text.chars().map(|c| (c, false)))
    }

    fn matches(pattern: &Pattern, scope: Scope, text: &str) -> bool {
        pattern.regex(scope).unwrap().is_match(text)
    }

    #[test]
    fn wildcards() {
        let command = |pattern: &str, text| matches(&glob(pattern), Scope::Command, text);
        assert!(command("git*push", "sudo git -C x push -f"));
        assert!(!command("git*push", "push git"));
        assert!(command("git*push", "gitpush"));
        assert!(command("v?.txt", "cat v1.txt.bak"));
        assert!(!command("v?.txt", "cat v.txt"));
        assert!(!command("v?.txt", "cat v1xtxt"));
        assert!(command("a*b", "a\nb"));
        assert!(command("*x*", "x") && command("**", ""));

        assert!(matches(&Pattern::literal("a*b"), Scope::Command, "1a*b2"));
        assert!(!matches(&Pattern::literal("a*b"), Scope::Command, "axb"));

        // Output is matched line by line, names as a whole.
        assert!(!matches(&glob("a*b"), Scope::Line, "a\nb"));
        assert!(matches(&glob("a*b"), Scope::Line, "x\n1a2b\n"));
        assert!(matches(&glob("feat/*"), Scope::Name, "feat/a/b"));
        assert!(!matches(&glob("feat"), Scope::Name, "feat/a"));
        assert!(!matches(&glob("feat*"), Scope::Name, "a feat"));
    }

    #[test]
    fn smart_case() {
        assert!(matches(&glob("make"), Scope::Command, "MAKE it"));
        assert!(!matches(&glob("Make"), Scope::Command, "make"));
        assert!(matches(&glob("äpfel"), Scope::Command, "ÄPFEL"));
        assert!(!matches(&glob("Äpfel"), Scope::Command, "äpfel"));
    }

    #[test]
    fn anchors() {
        let anchored = |start, end, text| {
            matches(&Pattern::literal("ls").anchored(start, end), Scope::Command, text)
        };
        assert!(anchored(true, false, "ls -l") && !anchored(true, false, "false"));
        assert!(anchored(false, true, "echo ls\n") && !anchored(false, true, "ls -l"));
        assert!(anchored(true, true, "ls") && !anchored(true, true, "lsls "));
        assert!(!anchored(true, false, "x\nls"), "not at every line");
    }

    #[test]
    fn index_queries() {
        let phrase = |pattern: Pattern| pattern.phrase_query();
        assert_eq!(phrase(glob("cargo")), Some(("\"cargo\"".into(), true)));
        assert_eq!(phrase(glob("Cargo")), Some(("\"Cargo\"".into(), false)));
        assert_eq!(phrase(glob("git*push*x")), Some(("\"git\" AND \"push\"".into(), false)));
        assert_eq!(phrase(glob("say\"x")), Some(("\"say\"\"x\"".into(), true)));
        assert_eq!(phrase(glob("ls")), None);
        assert!(!phrase(glob("cargo").anchored(true, false)).unwrap().1);

        assert_eq!(glob("err*42").trigram_query().unwrap(), "\"err\"");
        assert_eq!(glob("abcabc").trigram_query().unwrap(), "\"abc\" AND \"bca\" AND \"cab\"");
        assert_eq!(glob("a*42").trigram_query(), None);
        let long: String = ('a'..='z').chain('0'..='9').collect();
        assert_eq!(glob(&long).trigram_query().unwrap().matches("AND").count(), MAX_TRIGRAMS - 1);
    }

    #[test]
    fn highlights() {
        let find = |patterns: &[Pattern], text: &str| Highlighter::commands(patterns).find(text, 9);
        assert_eq!(find(&[glob("test")], "cargo test --TEST x"), [6..10, 13..17]);
        assert_eq!(find(&[glob("test"), glob("cargo")], "cargo test"), [0..5, 6..10]);
        // Overlapping and touching ranges are merged.
        let overlapping = [glob("abc"), glob("cde"), glob("f")];
        assert_eq!(find(&overlapping, "abcdef"), vec![Range { start: 0, end: 6 }]);
        // Only the text of a pattern with wildcards.
        assert_eq!(find(&[glob("git*pu?h")], "git -v push"), [0..3, 7..9, 10..11]);
        assert_eq!(find(&[glob("ls")], "äls"), vec![Range { start: 2, end: 4 }]);
        assert!(find(&[glob("*")], "ls").is_empty() && find(&[], "ls").is_empty());
        assert_eq!(Highlighter::commands(&[glob("a")]).find("aXaXa", 2).len(), 2);
    }

    #[test]
    fn long_patterns_compile() {
        assert!(matches(&glob(&"s".repeat(2000)), Scope::Command, &"S".repeat(2000)));
    }
}
