//! What is different between two versions of a file.

use std::time::Duration;

use similar::{ChangeTag, TextDiff};

/// Longest time to look for the best answer. A worse one is fine for that.
const TIMEOUT: Duration = Duration::from_millis(500);

/// Most lines and longest line of a comparison to show.
const MAX_LINES: usize = 2000;
const MAX_CHARS: usize = 400;

/// Larger files are only compared by their size.
const MAX_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Header,
    Same,
    Added,
    Removed,
}

/// Lines to show, in the order of a unified diff.
pub type Lines = Vec<(LineKind, String)>;

fn text(contents: &[u8]) -> Option<&str> {
    let is_text = contents.len() <= MAX_BYTES && !contents.contains(&0);
    std::str::from_utf8(contents).ok().filter(|_| is_text)
}

/// In short what changed, like `+3 −1 lines`.
pub fn summary(old: &[u8], new: &[u8]) -> String {
    let Some((old, new)) = text(old).zip(text(new)) else {
        return format!("{} → {} bytes", old.len(), new.len());
    };
    let diff = TextDiff::configure().timeout(TIMEOUT).diff_lines(old, new);
    let count = |tag| diff.iter_all_changes().filter(|change| change.tag() == tag).count();
    format!("+{} −{} lines", count(ChangeTag::Insert), count(ChangeTag::Delete))
}

/// Compare two versions line by line.
pub fn lines(old: &[u8], new: &[u8]) -> Lines {
    let Some((old, new)) = text(old).zip(text(new)) else {
        let what = format!("This is no text, or too much of it: {}", summary(old, new));
        return vec![(LineKind::Header, what)];
    };
    let diff = TextDiff::configure().timeout(TIMEOUT).diff_lines(old, new);
    let mut lines = Lines::new();
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        lines.push((LineKind::Header, hunk.header().to_string()));
        for change in hunk.iter_changes() {
            let (kind, sign) = match change.tag() {
                ChangeTag::Equal => (LineKind::Same, ' '),
                ChangeTag::Insert => (LineKind::Added, '+'),
                ChangeTag::Delete => (LineKind::Removed, '-'),
            };
            let value = change.value();
            let line = value.strip_suffix('\n').unwrap_or(value).replace('\t', "    ");
            // What is there is not to be trusted.
            let visible = |c: char| if c.is_control() { '\u{fffd}' } else { c };
            let line: String = line.chars().take(MAX_CHARS).map(visible).collect();
            lines.push((kind, format!("{sign}{line}")));
            if change.missing_newline() {
                lines.push((LineKind::Header, "\\ no newline at the end".into()));
            }
            if lines.len() >= MAX_LINES {
                lines.push((LineKind::Header, "… and more".into()));
                return lines;
            }
        }
    }
    if lines.is_empty() {
        lines.push((LineKind::Header, "They are the same.".into()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparisons() {
        assert_eq!(summary(b"a\nb\n", b"a\nc\nd\n"), "+2 −1 lines");
        assert_eq!(summary(b"a\0", b"abc"), "2 → 3 bytes");
        let shown: Vec<_> =
            lines(b"a\nb\n", b"a\n\x1b[31mc").into_iter().map(|(_, line)| line).collect();
        assert_eq!(shown[1..], [" a", "-b", "+\u{fffd}[31mc", "\\ no newline at the end"]);
        assert_eq!(lines(b"a", b"a")[0].1, "They are the same.");
        let many = "x\n".repeat(5000);
        assert_eq!(lines(b"", many.as_bytes()).len(), MAX_LINES + 1);
    }
}
