//! What several helpers need to read names and words.

use std::ops::Range;

use crate::claritty::overlay::links::entity::{Anchor, Entity, Expect, Position};
use crate::claritty::overlay::links::root::Root;

/// The text of a line without the blank cells behind it.
pub fn trimmed(line: &[char]) -> &[char] {
    let length = line.iter().rposition(|c| !is_blank(*c)).map_or(0, |last| last + 1);
    &line[..length]
}

pub fn path_entity(path: String, expect: Expect) -> Entity {
    Entity::Path { path, position: None, expect, anchor: Anchor::Directory }
}

/// A path that does not mean anything else, like `~` would.
pub fn relative(path: &str) -> String {
    if path.starts_with('/') { path.into() } else { format!("./{path}") }
}

pub fn join(directory: &str, name: &str) -> String {
    if name.starts_with('/') {
        return name.into();
    }
    format!("{}/{name}", directory.trim_end_matches('/'))
}

/// Where the relative paths in some output start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    /// Written like a path in [`Entity::Path`].
    pub directory: String,
    /// Not in the directory itself, but in one above it.
    pub root: Option<Root>,
}

impl Base {
    pub fn new(directory: String) -> Self {
        Self { directory, root: None }
    }

    pub fn entity(&self, path: &str, position: Option<Position>, expect: Expect) -> Entity {
        let (path, anchor) = match self.root {
            Some(root) if !path.starts_with('/') => {
                (path.to_owned(), Anchor::Above(root, self.directory.clone()))
            },
            _ => (join(&self.directory, path), Anchor::Directory),
        };
        Entity::Path { path, position, expect, anchor }
    }
}

pub fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

/// Read a name that is either the whole text or a string of the C language, like `git` writes
/// them.
pub fn read_name(text: &[char]) -> Option<String> {
    if text.first() != Some(&'"') {
        return (!text.is_empty()).then(|| string(text));
    }
    read_c(text, 0).filter(|(_, end)| *end == text.len()).map(|(name, _)| name)
}

/// The next characters without blanks.
pub fn next_word(line: &[char], position: usize) -> Option<Range<usize>> {
    let start = position + line.get(position..)?.iter().position(|c| !is_blank(*c))?;
    let length = line[start..].iter().take_while(|c| !is_blank(**c)).count();
    Some(start..start + length)
}

/// Read a string of the C language, returns it and where it ends.
pub fn read_c(line: &[char], start: usize) -> Option<(String, usize)> {
    line.get(start).filter(|c| **c == '"')?;
    let end = escaped_end(line, start + 1, '"')?;
    Some((unescape(&line[start + 1..end])?, end + 1))
}

/// Position of the closing quote.
pub fn escaped_end(line: &[char], start: usize, quote: char) -> Option<usize> {
    let mut position = start;
    while *line.get(position)? != quote {
        position += if line[position] == '\\' { 2 } else { 1 };
    }
    Some(position)
}

pub fn unescape(text: &[char]) -> Option<String> {
    String::from_utf8(unescape_bytes(text)?).ok()
}

/// Replace the escape sequences of the C language.
pub fn unescape_bytes(text: &[char]) -> Option<Vec<u8>> {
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

pub fn push(bytes: &mut Vec<u8>, c: char) {
    bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
}

pub fn string(text: &[char]) -> String {
    text.iter().collect()
}

/// Where `pattern` starts in the text, from `start` on.
pub fn find(text: &[char], start: usize, pattern: &str) -> Option<usize> {
    let pattern: Vec<char> = pattern.chars().collect();
    let found = text.get(start..)?.windows(pattern.len()).position(|window| window == pattern);
    found.map(|index| start + index)
}

/// Whether the text at `start` is `pattern`.
pub fn starts_with(text: &[char], start: usize, pattern: &str) -> bool {
    text.len() >= start && {
        let mut rest = text[start..].iter();
        pattern.chars().all(|c| rest.next() == Some(&c))
    }
}

/// A number counted from 1, and where it ends.
pub fn read_number(text: &[char], start: usize) -> Option<(u32, usize)> {
    let length = text.get(start..)?.iter().take_while(|c| c.is_ascii_digit()).count();
    let number = string(&text[start..start + length]).parse().ok().filter(|number| *number > 0)?;
    Some((number, start + length))
}

/// Split `path:line:column`, both numbers being optional.
pub fn location(text: &[char]) -> (String, Option<Position>) {
    let number_before = |end: usize| {
        let colon = text[..end].iter().rposition(|c| *c == ':').filter(|colon| *colon > 0)?;
        let (number, number_end) = read_number(text, colon + 1)?;
        (number_end == end).then_some((number, colon))
    };
    let Some((last, last_colon)) = number_before(text.len()) else { return (string(text), None) };
    let (position, end) = match number_before(last_colon) {
        Some((line, colon)) => (Position { line, column: Some(last) }, colon),
        None => (Position { line: last, column: None }, last_colon),
    };
    (string(&text[..end]), Some(position))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations() {
        let read = |text: &str| {
            let (path, position) = location(&text.chars().collect::<Vec<_>>());
            (path, position.map(|position| (position.line, position.column)))
        };
        assert_eq!(read("a b.rs:12:5"), ("a b.rs".into(), Some((12, Some(5)))));
        assert_eq!(read("a.rs:12"), ("a.rs".into(), Some((12, None))));
        assert_eq!(read("a:x:12"), ("a:x".into(), Some((12, None))));
        for text in ["a.rs", "a.rs:0", "a.rs:", ":12", "a.rs:12x", "a:99999999999", ""] {
            assert_eq!(read(text), (text.into(), None), "{text}");
        }
    }
}
