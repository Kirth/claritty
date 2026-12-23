//! Finding path-like tokens in terminal text.
//!
//! Whether something is a path is decided by the file system, so this only proposes readings of
//! the text under the pointer, the most specific (longest) one first.

use std::ops::Range;

/// Most readings of one piece of text; each may cost a file system access.
const MAX_CANDIDATES: usize = 24;

/// Longest path considered, in characters.
const MAX_PATH_CHARS: usize = 4096;

/// Punctuation around the pointer considered on each side of it.
const NEAREST: usize = 3;

/// A place in a file, counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: Option<u32>,
}

/// One way to read the text under the pointer as a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub path: String,
    pub position: Option<Position>,
    /// Characters of the text that make up the link, including the position.
    pub range: Range<usize>,
}

/// Paths the character at `index` may be a part of, best first.
pub fn candidates(text: &[char], index: usize) -> Vec<Candidate> {
    let mut found = Vec::new();
    if index >= text.len() {
        return found;
    }

    quoted(text, index, &mut found);
    word(text, index, &mut found);

    let mut unique: Vec<Candidate> = Vec::new();
    for candidate in found {
        if is_plausible(&candidate.path) && !unique.contains(&candidate) {
            unique.push(candidate);
        }
    }
    unique.truncate(MAX_CANDIDATES);
    unique
}

/// Whether a path is worth looking up.
pub fn is_plausible(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_CHARS
        && !path.chars().any(is_deceptive)
        // These exist, but in output they are nearly always punctuation.
        && !matches!(path, "." | "/" | "~")
        // Comments, URLs without their scheme, and network shares on Windows.
        && !path.starts_with("//")
        && !path.starts_with("\\\\")
}

/// Characters that do not show as what they are: controls and bidirectional formatting.
fn is_deceptive(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The closing quote for an opening one.
fn closing_quote(c: char) -> Option<char> {
    match c {
        '\'' | '"' | '`' => Some(c),
        '‘' => Some('’'),
        '“' => Some('”'),
        _ => None,
    }
}

/// Read the quoted text around `index`, which may contain spaces.
fn quoted(text: &[char], index: usize, found: &mut Vec<Candidate>) {
    let alphanumeric = |i: usize| text.get(i).is_some_and(|c| c.is_alphanumeric());

    let mut open = 0;
    while open < index {
        // An apostrophe within a word does not start a quote.
        let quote = closing_quote(text[open]).filter(|_| open == 0 || !alphanumeric(open - 1));
        let Some(quote) = quote else {
            open += 1;
            continue;
        };

        let mut close = open + 1;
        while close < text.len() && (text[close] != quote || alphanumeric(close + 1)) {
            close += if text[close] == '\\' && quote == '"' { 2 } else { 1 };
        }
        if close >= text.len() {
            open += 1;
            continue;
        }
        if close < index {
            open = close + 1;
            continue;
        }
        if close == index {
            return;
        }

        let content = &text[open + 1..close];
        let range = open + 1..close;
        let raw: String = content.iter().collect();

        // Python: `File "main.py", line 12`.
        let position = python_position(&text[close + 1..]);
        if quote == '"'
            && raw.contains('\\')
            && let Some(path) = unescape_c(&raw)
        {
            found.push(Candidate { path, position, range: range.clone() });
        }
        found.push(Candidate { path: raw, position, range: range.clone() });
        for at in (1..content.len()).rev() {
            if let Some((position, end)) = position_at(content, at)
                && end == content.len()
            {
                let path = content[..at].iter().collect();
                found.push(Candidate { path, position: Some(position), range: range.clone() });
            }
        }
        return;
    }
}

/// Read the word around `index`, and its parts between punctuation.
fn word(text: &[char], index: usize, found: &mut Vec<Candidate>) {
    // Whitespace separates words unless it is escaped.
    let separates = |i: usize| {
        let backslashes = text[..i].iter().rev().take_while(|c| **c == '\\').count();
        text[i].is_control() || (text[i].is_whitespace() && backslashes % 2 == 0)
    };
    if separates(index) {
        return;
    }
    let word_start = (0..index).rev().find(|&i| separates(i)).map_or(0, |i| i + 1);
    let word_end = (index..text.len()).find(|&i| separates(i)).unwrap_or(text.len());

    // Where a path can start: at the word, or after punctuation.
    let mut starts: Vec<usize> = (word_start + 1..=index)
        .rev()
        .filter(|&i| is_punctuation(text[i - 1]))
        .take(NEAREST)
        .collect();
    starts.push(word_start);

    // Where it can end: at the word, at punctuation, or in front of a position. Together with
    // where the link ends, which has to include the pointer.
    let word = &text[..word_end];
    let mut ends: Vec<(usize, Option<Position>, usize)> = vec![(word_end, None, word_end)];
    let mut after = 0;
    let punctuation = word.iter().enumerate().skip(word_start + 1);
    for (i, _) in punctuation.filter(|(_, c)| is_punctuation(**c)) {
        if let Some((position, end)) = position_at(word, i)
            && end > index
        {
            ends.push((i, Some(position), end));
        } else if i > index && after < NEAREST {
            ends.push((i, None, i));
            after += 1;
        }
    }

    // Punctuation of the sentence around it.
    for (end, position, _) in ends.clone() {
        let sentence = |c: &&char| matches!(**c, '.' | ',' | ';' | ':' | '!' | '?' | '…');
        let trimmed = end - text[word_start..end].iter().rev().take_while(sentence).count();
        if position.is_none() && trimmed != end && trimmed > index {
            ends.push((trimmed, None, trimmed));
        }
    }

    let mut parts: Vec<_> = starts
        .iter()
        .flat_map(|&start| {
            ends.iter().map(move |&(end, position, link_end)| (start, end, position, link_end))
        })
        .filter(|(start, end, ..)| start < end)
        .collect();
    parts.sort_by_key(|(start, end, ..)| std::cmp::Reverse(end - start));

    for (start, end, position, link_end) in parts {
        let raw: String = text[start..end].iter().collect();
        let range = start..link_end;
        if raw.contains('\\') {
            let path = unescape_shell(&raw);
            found.push(Candidate { path, position, range: range.clone() });
        }
        found.push(Candidate { path: raw, position, range });
    }
}

/// Characters that can be part of a file name, but often surround one.
fn is_punctuation(c: char) -> bool {
    closing_quote(c).is_some()
        || matches!(
            c,
            // The last ones are what `ls -F` appends, and the borders of tables.
            '’' | '”'
                | '='
                | ':'
                | ','
                | ';'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | '|'
                | '@'
                | '*'
                | '│'
        )
}

/// Parse a position in front of which the path ends at `at`: `:12`, `:12:5`, `(12)` or `(12,5)`.
///
/// Also returns where it ends.
fn position_at(text: &[char], at: usize) -> Option<(Position, usize)> {
    let number = |start: usize| {
        let digits: String = text[start..].iter().take_while(|c| c.is_ascii_digit()).collect();
        let number = digits.parse::<u32>().ok().filter(|number| *number > 0)?;
        Some((number, start + digits.len()))
    };

    let (line, mut end) = number(at + 1)?;
    let mut column = None;
    match text[at] {
        ':' => {
            if text.get(end) == Some(&':')
                && let Some((number, column_end)) = number(end + 1)
                && !text.get(column_end).is_some_and(|c| c.is_alphanumeric())
            {
                column = Some(number);
                end = column_end;
            }
            // Not `:12ab`.
            if text.get(end).is_some_and(|c| c.is_alphanumeric()) {
                return None;
            }
        },
        '(' => {
            if text.get(end) == Some(&',') {
                let (number, column_end) = number(end + 1)?;
                column = Some(number);
                end = column_end;
            }
            if text.get(end) != Some(&')') {
                return None;
            }
            end += 1;
        },
        _ => return None,
    }

    Some((Position { line, column }, end))
}

/// Line number in what follows the file name in a Python traceback.
fn python_position(rest: &[char]) -> Option<Position> {
    let rest: String = rest.iter().take(24).collect();
    let digits = rest.strip_prefix(", line ")?;
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let line = digits[..end].parse().ok().filter(|line| *line > 0)?;
    Some(Position { line, column: None })
}

/// Remove backslash escapes as a shell does outside of quotes.
fn unescape_shell(text: &str) -> String {
    let mut chars = text.chars();
    let mut result = String::with_capacity(text.len());
    while let Some(c) = chars.next() {
        result.push(if c == '\\' { chars.next().unwrap_or(c) } else { c });
    }
    result
}

/// Remove escapes as git writes them within double quotes, where non-ASCII bytes are octal.
fn unescape_c(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        if *first != b'\\' {
            bytes.push(*first);
            continue;
        }
        if let [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', tail @ ..] = rest {
            bytes.push((a - b'0') << 6 | (b - b'0') << 3 | (c - b'0'));
            rest = tail;
        } else if let [escaped @ (b'\\' | b'"'), tail @ ..] = rest {
            bytes.push(*escaped);
            rest = tail;
        } else {
            // A control character, or not an escape.
            return None;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// First candidate that is one of `files`, for the pointer at the `^` in `pointer`.
    fn find(text: &str, pointer: &str, files: &[&str]) -> Option<(String, u32, u32, String)> {
        let text: Vec<char> = text.chars().collect();
        let index = pointer.chars().position(|c| c == '^').unwrap();
        candidates(&text, index).into_iter().find(|c| files.contains(&c.path.as_str())).map(|c| {
            let (line, column) = c.position.map_or((0, 0), |p| (p.line, p.column.unwrap_or(0)));
            (c.path, line, column, text[c.range].iter().collect())
        })
    }

    #[test]
    fn tokens() {
        // Text, pointer, file that exists, line, column, text of the link.
        #[rustfmt::skip]
        let table: &[(&str, &str, &str, u32, u32, &str)] = &[
            // ls -l, ls -F, find.
            ("-rw-r--r-- 1 me me 45 Jan  2 03:04 README.md",
             "                                      ^", "README.md", 0, 0, "README.md"),
            ("a.txt  docs/  build.sh*  LINK.md@", "        ^", "docs/", 0, 0, "docs/"),
            ("a.txt  docs/  build.sh*  LINK.md@", "              ^", "build.sh", 0, 0, "build.sh"),
            ("a.txt  docs/  build.sh*  LINK.md@", "                          ^", "LINK.md", 0, 0, "LINK.md"),
            ("./src/main.rs", "   ^", "./src/main.rs", 0, 0, "./src/main.rs"),
            ("~/notes.txt", "^", "~/notes.txt", 0, 0, "~/notes.txt"),
            ("drwxr-xr-x ..", "            ^", "..", 0, 0, ".."),
            // git status.
            (" M src/main.rs", "    ^", "src/main.rs", 0, 0, "src/main.rs"),
            ("?? \"my file.txt\"", "      ^", "my file.txt", 0, 0, "my file.txt"),
            (r#"?? "caf\303\251 \"x\".txt""#, "      ^", "café \"x\".txt", 0, 0, r#"caf\303\251 \"x\".txt"#),
            ("R  old.rs -> new.rs", "             ^", "new.rs", 0, 0, "new.rs"),
            // Compilers.
            ("  --> src/x.rs:12:5", "        ^", "src/x.rs", 12, 5, "src/x.rs:12:5"),
            ("  --> src/x.rs:12:5", "                ^", "src/x.rs", 12, 5, "src/x.rs:12:5"),
            ("  --> src/x.rs:12:5", "                  ^", "src/x.rs", 12, 5, "src/x.rs:12:5"),
            ("src/x.c:3:7: error: no", "  ^", "src/x.c", 3, 7, "src/x.c:3:7"),
            ("src/x.c:3: error", "  ^", "src/x.c", 3, 0, "src/x.c:3"),
            ("x.cs(12,5): error", " ^", "x.cs", 12, 5, "x.cs(12,5)"),
            ("x.pas(12) Fatal", " ^", "x.pas", 12, 0, "x.pas(12)"),
            ("  File \"a b.py\", line 7, in f", "          ^", "a b.py", 7, 0, "a b.py"),
            ("panicked at src/x.rs:18:9:", "             ^", "src/x.rs", 18, 9, "src/x.rs:18:9"),
            // grep, with and without line numbers.
            ("src/x.rs:12:fn main() {", "  ^", "src/x.rs", 12, 0, "src/x.rs:12"),
            ("src/x.rs:fn main() {", "  ^", "src/x.rs", 0, 0, "src/x.rs"),
            ("src/x.rs:12fn", "  ^", "src/x.rs", 0, 0, "src/x.rs"),
            // Quotes, brackets and sentences.
            ("'My File.txt'  other", "    ^", "My File.txt", 0, 0, "My File.txt"),
            ("\"it's.txt\"", "    ^", "it's.txt", 0, 0, "it's.txt"),
            ("don't open 'a b' it", "            ^", "a b", 0, 0, "a b"),
            ("see `a.rs:3` there", "      ^", "a.rs", 3, 0, "a.rs:3"),
            ("cannot open ‘a b’: gone", "              ^", "a b", 0, 0, "a b"),
            ("My\\ File.txt x", "    ^", "My File.txt", 0, 0, "My\\ File.txt"),
            ("My\\ File.txt x", "  ^", "My File.txt", 0, 0, "My\\ File.txt"),
            ("(see src/x.rs).", "      ^", "src/x.rs", 0, 0, "src/x.rs"),
            ("Edit src/x.rs, or", "      ^", "src/x.rs", 0, 0, "src/x.rs"),
            ("Look at src/x.rs.", "          ^", "src/x.rs", 0, 0, "src/x.rs"),
            ("--config=etc/a.toml", "          ^", "etc/a.toml", 0, 0, "etc/a.toml"),
            ("{\"file\":\"src/x.rs\",\"n\":1}", "           ^", "src/x.rs", 0, 0, "src/x.rs"),
            ("├── main.rs", "     ^", "main.rs", 0, 0, "main.rs"),
            // Punctuation can belong to the name.
            ("app/[id](1).tsx", "  ^", "app/[id](1).tsx", 0, 0, "app/[id](1).tsx"),
            ("a:b:12", "^", "a:b", 12, 0, "a:b:12"),
        ];

        for (text, pointer, file, line, column, link) in table {
            let expected = Some((file.to_string(), *line, *column, link.to_string()));
            assert_eq!(find(text, pointer, &[file]), expected, "{text}\n{pointer}");
        }
    }

    #[test]
    fn longest_existing_name_wins() {
        let files = ["a.rs", "a.rs:3"];
        assert_eq!(find("a.rs:3", "^", &files).unwrap().0, "a.rs:3");
        assert_eq!(find("'a b'", "   ^", &["a b", "b"]).unwrap().0, "a b");
        // Unquoted names with spaces are ambiguous.
        assert_eq!(find("a b", "  ^", &["a b", "b"]).unwrap().0, "b");
    }

    #[test]
    fn pointer_beside_the_path() {
        assert_eq!(find("src/x.rs:fn main", "          ^", &["src/x.rs"]), None);
        assert_eq!(find("a.rs  b.rs", "    ^", &["a.rs", "b.rs"]), None);
        assert_eq!(find("'a b' c", "    ^", &["a b"]), None);
        assert!(candidates(&['a'], 1).is_empty());
        assert!(candidates(&[], 0).is_empty());
    }

    #[test]
    fn rejects_implausible() {
        for path in ["", ".", "/", "~", "//host/x", "\\\\host\\x", "a\nb", "a\x1b[0m", "a\u{202e}b"]
        {
            assert!(!is_plausible(path), "{path:?}");
        }
        for path in ["..", "a", "/a", "-rf", "$(reboot)", "a b"] {
            assert!(is_plausible(path), "{path:?}");
        }
        assert_eq!(find(r#""a\nb""#, "  ^", &["a\nb"]), None);
        assert_eq!(find(r#""a\012b""#, "  ^", &["a\nb"]), None);
    }

    #[test]
    fn work_is_bounded() {
        let text: Vec<char> = "a:1,(".repeat(2000).chars().collect();
        assert!(candidates(&text, 5000).len() <= MAX_CANDIDATES);
    }
}
