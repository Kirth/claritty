//! Which rows to show, as typed by the user.

use std::ops::Range;

use super::detect::{Column, Row};
use super::line::Line;

/// Words that all have to be in a row.
///
/// - `web` has to be anywhere in the row, `"up 3"` keeps words together,
/// - `-web` must not be there,
/// - `status:run` has to be in the column whose name starts like that, and `-status:run` not,
/// - case does not matter, unless the word has a capital letter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    terms: Vec<Term>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Term {
    text: String,
    is_excluded: bool,
    is_exact: bool,
    /// Columns to look at, all of the row if empty.
    columns: Vec<usize>,
}

impl Filter {
    pub fn parse(query: &str, columns: &[Column]) -> Self {
        let words = split(query);
        let terms = words.into_iter().filter_map(|word| Term::parse(&word, columns));
        Self { terms: terms.collect() }
    }

    /// Whether it lets everything through.
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn matches(&self, line: &Line, row: &Row) -> bool {
        self.terms.iter().all(|term| {
            let parts = term.parts(line, row);
            parts.into_iter().any(|part| term.find(&line.text()[part]).is_some())
                != term.is_excluded
        })
    }

    /// What was searched for in a row, as bytes of the line, in order and without overlap.
    pub fn highlights(&self, line: &Line, row: &Row) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        for term in self.terms.iter().filter(|term| !term.is_excluded) {
            for part in term.parts(line, row) {
                let (mut start, text) = (part.start, &line.text()[part]);
                let mut rest = text;
                while let Some(range) = term.find(rest).filter(|range| !range.is_empty()) {
                    found.push(start + range.start..start + range.end);
                    start += range.end;
                    rest = &rest[range.end..];
                }
            }
        }
        found.sort_by_key(|range| (range.start, range.end));
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(found.len());
        for range in found {
            match merged.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => merged.push(range),
            }
        }
        merged
    }
}

impl Term {
    fn parse(word: &Word, columns: &[Column]) -> Option<Self> {
        let (is_excluded, word, quoted) = match word.text.strip_prefix('-') {
            Some(rest) if !word.is_quoted => (true, rest, false),
            _ => (false, word.text.as_str(), word.is_quoted),
        };
        let restricted = word.split_once(':').filter(|_| !quoted).and_then(|(name, text)| {
            let columns = named(columns, name);
            (!columns.is_empty()).then_some((columns, text))
        });
        let (columns, text) = restricted.unwrap_or((Vec::new(), word));
        let is_exact = text.chars().any(char::is_uppercase);
        let text = if is_exact { text.to_owned() } else { text.to_lowercase() };
        // While more is about to be typed everything stays.
        (!text.is_empty()).then_some(Self { text, is_excluded, is_exact, columns })
    }

    /// Bytes of the line to search.
    fn parts(&self, line: &Line, row: &Row) -> Vec<Range<usize>> {
        if self.columns.is_empty() {
            let whole = 0..line.text().len();
            return vec![whole];
        }
        let cells = self.columns.iter().filter_map(|column| row.cell(*column));
        cells.map(|cell| line.bytes(cell.range())).collect()
    }

    /// The first place it is at.
    fn find(&self, text: &str) -> Option<Range<usize>> {
        if self.is_exact {
            return text.find(&self.text).map(|start| start..start + self.text.len());
        }
        if text.is_ascii() {
            let (text, wanted) = (text.as_bytes(), self.text.as_bytes());
            let first = wanted[0];
            return (0..(text.len() + 1).saturating_sub(wanted.len()))
                .find(|start| {
                    text[*start].to_ascii_lowercase() == first
                        && text[*start..*start + wanted.len()].eq_ignore_ascii_case(wanted)
                })
                .map(|start| start..start + wanted.len());
        }
        text.char_indices().find_map(|(start, _)| {
            let mut wanted = self.text.chars().peekable();
            for (offset, c) in text[start..].char_indices() {
                if wanted.peek().is_none() {
                    return Some(start..start + offset);
                }
                for lower in c.to_lowercase() {
                    if wanted.next() != Some(lower) {
                        return None;
                    }
                }
            }
            wanted.peek().is_none().then_some(start..text.len())
        })
    }
}

/// The columns a name stands for: the one that is called like that, or else all that start with it.
fn named(columns: &[Column], name: &str) -> Vec<usize> {
    let simple = |name: &str| -> String {
        name.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
    };
    let name = simple(name);
    if name.is_empty() {
        return Vec::new();
    }
    let names: Vec<_> = columns.iter().map(|column| simple(&column.name)).collect();
    let all = |fits: &dyn Fn(&String) -> bool| -> Vec<usize> {
        names.iter().enumerate().filter(|(_, other)| fits(other)).map(|(index, _)| index).collect()
    };
    let exact = all(&|other| *other == name);
    if exact.is_empty() { all(&|other| other.starts_with(&name)) } else { exact }
}

#[derive(Default)]
struct Word {
    text: String,
    /// It starts with a quote.
    is_quoted: bool,
}

/// Split at blanks outside of double quotes. The last quote can be missing.
fn split(query: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut word = Word::default();
    let mut in_quotes = false;
    for c in query.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                word.is_quoted |= word.text.is_empty();
            },
            c if c.is_whitespace() && !in_quotes => words.push(std::mem::take(&mut word)),
            c => word.text.push(c),
        }
    }
    words.push(word);
    words.retain(|word| !word.text.is_empty());
    words
}
