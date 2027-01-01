//! Changing the filters in the text of a search.

use super::{Context, Key, TokenKind, is_blank, parse};

/// Replace the filters by `keys` in `input` with `filter`, like `exit:fail`, or remove them.
///
/// The first of them is replaced and the others go; without any `filter` is added at the end. The
/// rest of the text stays as it is. `cursor` is a position in bytes. Returns the new text and the
/// position of the cursor in it, which is next to the same text as before.
pub fn set_filter(
    input: &str,
    cursor: usize,
    keys: &[Key],
    filter: Option<&str>,
) -> (String, usize) {
    // Where the tokens are does not depend on the context.
    let context = Context::default();
    let parsed = parse(input, &context);
    let found: Vec<_> = parsed
        .tokens
        .iter()
        .filter(|token| matches!(token.kind, TokenKind::Filter(key) if keys.contains(&key)))
        .map(|token| token.span.clone())
        .collect();

    let mut text = input.to_owned();
    let mut cursor = cursor.min(text.len());
    for (index, mut span) in found.iter().cloned().enumerate().rev() {
        let replacement = filter.filter(|_| index == 0).unwrap_or_default();
        if replacement.is_empty() {
            // One of the blanks around it goes as well.
            let next = text[span.end..].chars().next().filter(|c| is_blank(*c));
            let previous = text[..span.start].chars().next_back().filter(|c| is_blank(*c));
            match (next, previous) {
                (Some(next), _) => span.end += next.len_utf8(),
                (None, Some(previous)) => span.start -= previous.len_utf8(),
                (None, None) => (),
            }
        }
        text.replace_range(span.clone(), replacement);
        if cursor >= span.end {
            cursor = cursor - span.len() + replacement.len();
        } else if cursor > span.start {
            cursor = span.start + replacement.len();
        }
    }

    let Some(filter) = filter.filter(|_| found.is_empty()) else { return (text, cursor) };
    if text.chars().all(is_blank) {
        // What is typed next is another token.
        text = format!("{filter} ");
        cursor = text.len();
        return (text, cursor);
    }
    let appended = format!("{text} {filter}");
    match parse(&appended, &context).tokens.last() {
        // The last token has no closing quote and takes everything that follows.
        Some(last) if last.span.len() != filter.len() => {
            text.insert_str(last.span.start, &format!("{filter} "));
            if cursor >= last.span.start {
                cursor += filter.len() + 1;
            }
            (text, cursor)
        },
        // The cursor stays in front of it, to go on typing there.
        _ => (appended, cursor),
    }
}

/// A value for a filter that only matches `text`, as far as its case matters.
pub fn quoted(text: &str) -> String {
    let is_plain =
        !matches!(text, "" | ".") && !text.contains(|c| is_blank(c) || ",\"*?".contains(c));
    if is_plain {
        return text.into();
    }
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` is the cursor.
    fn set(input: &str, key: Key, filter: Option<&str>) -> String {
        let cursor = input.find('|').expect("a cursor");
        let (mut text, cursor) = set_filter(&input.replacen('|', "", 1), cursor, &[key], filter);
        text.insert(cursor, '|');
        text
    }

    #[test]
    fn adding_and_removing_restores_the_text() {
        for (before, after) in [
            ("|", "exit:fail |"),
            ("cargo te|", "cargo te| exit:fail"),
            ("cargo |", "cargo | exit:fail"),
            ("ca|rgo -x", "ca|rgo -x exit:fail"),
            ("\"cargo te|", "exit:fail \"cargo te|"),
            ("ls out:\"a b|", "ls exit:fail out:\"a b|"),
            ("host:|", "host:| exit:fail"),
        ] {
            assert_eq!(set(before, Key::Exit, Some("exit:fail")), after);
            assert_eq!(set(after, Key::Exit, None), before);
        }
    }

    #[test]
    fn quoted_values_mean_themselves() {
        use crate::pattern::Pattern;
        use crate::query::{BranchFilter, Values};

        assert_eq!(quoted("feat/x-1"), "feat/x-1");
        for text in
            ["main", ".", "a b", "a,b", "v*?", "say \"hi\"", r"back\slash", r"a \ b", "it's"]
        {
            let parsed = parse(&format!("x branch:{} y", quoted(text)), &Context::default());
            assert_eq!(parsed.diagnostics, [], "{text}");
            let expected = BranchFilter::Like(Pattern::literal(text));
            assert_eq!(parsed.query.branch, Values::only(expected), "{text}");
            assert_eq!(parsed.query.words.len(), 2);
        }
    }

    #[test]
    fn replaces_in_place() {
        let exit = |input| set(input, Key::Exit, Some("exit:ok"));
        assert_eq!(exit("a exit:fail b|"), "a exit:ok b|");
        assert_eq!(exit("|a exit:fail b"), "|a exit:ok b");
        assert_eq!(exit("a ex|it:fail b"), "a exit:ok| b");
        assert_eq!(exit("a -exit:1 b exit:2|"), "a exit:ok b|");
        assert_eq!(set("a exit:1 b| exit:2", Key::Exit, None), "a b|");
        assert_eq!(set("exit:1 exit:2|", Key::Exit, None), "|");
        // Not a filter.
        assert_eq!(exit("\"exit:1\"|"), "\"exit:1\"| exit:ok");
        let (text, _) = set_filter("since:2d ls before:1d", 0, &[Key::Since, Key::Before], None);
        assert_eq!(text, "ls");
    }
}
