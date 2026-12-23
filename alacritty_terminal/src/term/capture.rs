//! Claritty: plain text capture of a command's output.
//!
//! The capture mirrors what the terminal does to the current line: characters are written at
//! the terminal's cursor column, so carriage returns, backspaces and cursor movement within a
//! line resolve the same way they do on screen and a progress bar keeps its final content. Soft
//! wraps keep the logical line together; a line feed ends it.
//!
//! Movement to other lines (cursor up, absolute positioning) is not mirrored: a line is final
//! once a line feed ended it.

use std::cmp::{max, min};
use std::mem;

use claritty_core::{CapturedOutput, TRUNCATION_MARKER};

/// Cell the terminal skipped, for example because a wide character did not fit in the row.
const SKIPPED: char = '\0';

/// Second cell of a wide character.
const WIDE_PAD: char = '\u{1}';

/// Cells a tab moved over.
const TAB_PAD: char = '\u{2}';

/// A logical line longer than this is flushed at the next soft wrap, to keep memory bounded.
const LINE_FLUSH_CHARS: usize = 4096;

/// Maximum number of zero-width characters kept for one logical line.
///
/// Lines are flushed at [`LINE_FLUSH_CHARS`], so this leaves room for several on every cell.
const MAX_ZERO_WIDTH: usize = 4 * LINE_FLUSH_CHARS;

/// Minimum slack of the tail buffer before its front is dropped.
const MIN_TAIL_SLACK: usize = 4096;

/// Cell of the current line.
#[derive(Debug, Clone, Copy)]
struct CapturedCell {
    c: char,

    /// Key of the cell's zero-width characters, 0 without any. Overwriting the cell drops them.
    zero_width: u32,
}

impl CapturedCell {
    const BLANK: Self = Self::new(' ');

    const fn new(c: char) -> Self {
        Self { c, zero_width: 0 }
    }
}

/// Output of a running command, captured as plain text.
#[derive(Debug)]
pub struct Capture {
    /// Cells of the current logical line, one entry per terminal cell.
    line: Vec<CapturedCell>,

    /// Zero-width characters with the key of their cell. Entries whose key is no longer on a
    /// cell are stale.
    zero_width: Vec<(u32, char)>,
    next_zero_width: u32,

    /// Index into `line` at which the current physical row starts. This is negative when the
    /// start of the row was flushed already.
    row_start: isize,

    /// Position of what may be the mark zsh prints for output without a trailing line feed, and
    /// the width of the terminal.
    eol_mark: Option<(usize, usize)>,

    /// Whether part of the current logical line was already flushed.
    line_flushed: bool,

    /// Reused buffer for building a line.
    scratch: String,

    /// Start of the output, up to `head_cap` bytes.
    head: String,
    head_cap: usize,
    head_closed: bool,

    /// End of the output, holding at least the last `tail_cap` bytes once the head is closed.
    tail: String,
    tail_cap: usize,
    tail_at_line_start: bool,

    /// Bytes and lines of output seen in total.
    total_bytes: u64,
    total_lines: u64,
}

impl Capture {
    /// Start a capture at terminal column `column` that keeps at most `limit` bytes of text.
    pub fn new(limit: usize, column: usize) -> Self {
        let head_cap = limit / 2;
        Self {
            // What is left of the output does not belong to it.
            line: vec![CapturedCell::new(SKIPPED); column],
            zero_width: Vec::new(),
            next_zero_width: 1,
            row_start: 0,
            eol_mark: None,
            line_flushed: false,
            scratch: String::new(),
            head: String::new(),
            head_cap,
            head_closed: false,
            tail: String::new(),
            tail_cap: limit - head_cap,
            tail_at_line_start: true,
            total_bytes: 0,
            total_lines: 0,
        }
    }

    /// A character of `width` cells was written at terminal column `column`.
    #[inline]
    pub fn write(&mut self, column: usize, c: char, width: usize) {
        self.set(column, c);
        if width == 2 {
            self.set(column + 1, WIDE_PAD);
        }
    }

    /// A zero-width character was attached to the cell at terminal column `column`.
    pub fn zero_width(&mut self, column: usize, c: char) {
        let Some(index) = self.index(column) else { return };
        if self.zero_width.len() >= MAX_ZERO_WIDTH && !self.compact_zero_width() {
            return;
        }

        if index >= self.line.len() {
            self.line.resize(index + 1, CapturedCell::BLANK);
        }
        let cell = &mut self.line[index];
        if cell.zero_width == 0 {
            cell.zero_width = self.next_zero_width;
            self.next_zero_width += 1;
        }
        self.zero_width.push((cell.zero_width, c));
    }

    /// A tab moved the cursor from `from` to `to`, writing a tab character at `from` if the cell
    /// there was blank.
    pub fn tab(&mut self, from: usize, to: usize) {
        let (Some(start), Some(end)) = (self.index(from), self.index(to)) else { return };

        // Over existing text a tab only moves the cursor.
        let existing = self.line.get(start..min(end, self.line.len())).unwrap_or_default();
        if start >= end || existing.iter().any(|cell| cell.c != ' ') {
            return;
        }

        if self.line.len() < end {
            self.line.resize(end, CapturedCell::BLANK);
        }
        self.line[start].c = '\t';
        self.line[start + 1..end].fill(CapturedCell::new(TAB_PAD));
    }

    /// Cells `start..end` of the current row were erased, `end` being the number of columns when
    /// erasing to the end of the row.
    pub fn erase(&mut self, start: usize, end: usize, columns: usize) {
        let start = self.clamped_index(start);
        self.split_pad(start);
        if end >= columns {
            self.line.truncate(start);
            return;
        }

        let end = self.clamped_index(end);
        self.split_pad(end);
        self.line[start..max(start, end)].fill(CapturedCell::BLANK);
    }

    /// Everything on the screen up to and including `column` of the current row was erased.
    pub fn erase_above(&mut self, column: usize) {
        let end = self.clamped_index(column + 1);
        self.split_pad(end);
        self.line[..end].fill(CapturedCell::BLANK);
    }

    /// The screen was cleared, so whatever follows is not part of the current line.
    pub fn clear(&mut self) {
        if self.line_flushed || self.line.iter().any(|cell| !is_blank(cell.c)) {
            self.linefeed();
        } else {
            self.reset_line();
        }
    }

    /// `count` cells were deleted at `column`, shifting the rest of the row left.
    pub fn delete(&mut self, column: usize, count: usize) {
        let start = self.clamped_index(column);
        let end = min(start.saturating_add(count), self.line.len());
        self.split_pad(start);
        self.split_pad(end);
        self.line.drain(start..end);
    }

    /// `count` blank cells were inserted at `column`, shifting the rest of the row right and out
    /// of its `columns` cells.
    pub fn insert(&mut self, column: usize, count: usize, columns: usize) {
        let start = self.clamped_index(column);
        if start == self.line.len() {
            return;
        }

        self.split_pad(start);
        let count = min(count, columns.saturating_sub(column));
        self.line.splice(start..start, std::iter::repeat_n(CapturedCell::BLANK, count));
        self.line.truncate(usize::try_from(self.row_start + columns as isize).unwrap_or(0));
    }

    /// The line soft wrapped onto a new row of `columns` cells.
    pub fn wrap(&mut self, columns: usize) {
        self.row_start += columns as isize;
        let row_start = usize::try_from(self.row_start).unwrap_or(0);
        if self.line.len() < row_start {
            self.line.resize(row_start, CapturedCell::new(SKIPPED));
        }

        // The padding of zsh's mark wraps once, wait for that before deciding what it is.
        let eol_mark = self.eol_mark.is_some_and(|(index, _)| index + columns >= row_start);
        if self.line.len() >= LINE_FLUSH_CHARS && !eol_mark {
            self.flush_line(false, false);
        }
    }

    /// The next character to be written at `column` looks like zsh's mark for output without a
    /// trailing line feed.
    pub fn eol_mark(&mut self, column: usize, columns: usize) {
        self.eol_mark = self.index(column).map(|index| (index, columns));
    }

    /// Remove zsh's mark for output without a trailing line feed.
    ///
    /// Before drawing a prompt zsh prints an inverse `%` or `#`, pads it with blanks up to the
    /// width of the terminal, and returns to the start of the row. After a line feed that leaves
    /// a blank row, but otherwise the mark stays behind the output.
    fn remove_eol_mark(&mut self) {
        let Some((index, columns)) = self.eol_mark else { return };
        let is_mark = self.line.get(index).is_some_and(|cell| matches!(cell.c, '%' | '#'))
            && self.line.len() >= index + columns
            && self.line[index + 1..].iter().all(|cell| is_blank(cell.c));
        if is_mark {
            self.line.truncate(index);
        }
    }

    /// Position in the logical line of terminal column `column`.
    pub fn position(&self, column: usize) -> isize {
        self.row_start + column as isize
    }

    /// Reflow moved the cell at `position` to terminal column `column`.
    pub fn reflow(&mut self, position: isize, column: usize) {
        self.row_start = position - column as isize;
    }

    /// The line was ended by a line feed.
    pub fn linefeed(&mut self) {
        self.flush_line(true, true);
        self.total_lines += 1;
        self.line_flushed = false;
    }

    /// Finish the capture.
    pub fn finish(mut self) -> CapturedOutput {
        self.remove_eol_mark();

        // Keep a final line without line feed, unless nothing visible is on it.
        let visible = self.line.iter().any(|cell| !is_blank(cell.c));
        if visible || self.line_flushed {
            self.flush_line(true, false);
            self.total_lines += 1;
        }

        let mut head = self.head;
        let mut tail = self.tail;

        if tail.len() > self.tail_cap {
            let cut = ceil_char_boundary(&tail, tail.len() - self.tail_cap);
            self.tail_at_line_start = tail.as_bytes()[cut - 1] == b'\n';
            tail.drain(..cut);
        }

        let mut dropped = self.total_bytes - (head.len() + tail.len()) as u64;
        if dropped == 0 {
            head.push_str(&tail);
            return CapturedOutput {
                text: head,
                truncated_bytes: 0,
                total_lines: self.total_lines,
            };
        }

        // Cut at line boundaries, so the marker sits between whole lines where possible.
        if let Some(end) = head.rfind('\n') {
            dropped += (head.len() - end - 1) as u64;
            head.truncate(end + 1);
        }
        if !self.tail_at_line_start {
            if let Some(start) = tail.find('\n').filter(|&start| start + 1 < tail.len()) {
                dropped += start as u64 + 1;
                tail.drain(..=start);
            }
        }

        let mut text = head;
        text.reserve(TRUNCATION_MARKER.len() + 2 + tail.len());
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(TRUNCATION_MARKER);
        text.push('\n');
        text.push_str(&tail);

        CapturedOutput { text, truncated_bytes: dropped, total_lines: self.total_lines }
    }

    /// Index into the line of a terminal column, `None` if that cell was flushed already.
    #[inline]
    fn index(&self, column: usize) -> Option<usize> {
        usize::try_from(self.row_start + column as isize).ok()
    }

    /// Index into the line of a terminal column, limited to the cells there are.
    fn clamped_index(&self, column: usize) -> usize {
        min(self.index(column).unwrap_or(0), self.line.len())
    }

    /// Write `c` to the cell at terminal column `column`.
    #[inline]
    fn set(&mut self, column: usize, c: char) {
        let Some(index) = self.index(column) else { return };
        if index == self.line.len() {
            self.line.push(CapturedCell::new(c));
        } else if index < self.line.len() {
            self.detach(index);
            self.line[index] = CapturedCell::new(c);
        } else {
            self.line.resize(index, CapturedCell::BLANK);
            self.line.push(CapturedCell::new(c));
        }
    }

    /// Blank the other cells of the tab or wide character that the cell at `index` is part of.
    fn detach(&mut self, index: usize) {
        match self.line[index].c {
            '\t' | TAB_PAD => {
                let mut start = index;
                while start > 0 && self.line[start].c == TAB_PAD {
                    start -= 1;
                }
                self.line[start] = CapturedCell::BLANK;
                for cell in self.line[start + 1..].iter_mut().take_while(|cell| cell.c == TAB_PAD) {
                    *cell = CapturedCell::BLANK;
                }
            },
            WIDE_PAD => self.line[index.saturating_sub(1)] = CapturedCell::BLANK,
            _ => {
                if let Some(next) = self.line.get_mut(index + 1).filter(|next| next.c == WIDE_PAD) {
                    *next = CapturedCell::BLANK;
                }
            },
        }
    }

    /// Break up a tab or wide character that extends across the front of the cell at `index`.
    fn split_pad(&mut self, index: usize) {
        if self.line.get(index).is_some_and(|cell| matches!(cell.c, WIDE_PAD | TAB_PAD)) {
            self.detach(index);
        }
    }

    /// Drop zero-width characters of overwritten cells, returning whether that made enough room.
    fn compact_zero_width(&mut self) -> bool {
        let mut keys: Vec<u32> =
            self.line.iter().map(|cell| cell.zero_width).filter(|&key| key != 0).collect();
        keys.sort_unstable();
        self.zero_width.retain(|(key, _)| keys.binary_search(key).is_ok());

        // Requiring some room keeps this from running for every single character.
        if self.zero_width.len() > MAX_ZERO_WIDTH / 2 {
            // Give up on further ones for this line.
            self.zero_width.resize(MAX_ZERO_WIDTH, (0, SKIPPED));
            return false;
        }
        true
    }

    fn reset_line(&mut self) {
        self.line.clear();
        self.zero_width.clear();
        self.next_zero_width = 1;
        self.row_start = 0;
        self.eol_mark = None;
    }

    /// Move the current line to the output.
    ///
    /// `end_of_line` is false when only the front of a long line is flushed.
    fn flush_line(&mut self, end_of_line: bool, linefeed: bool) {
        let mut scratch = mem::take(&mut self.scratch);
        scratch.clear();

        // Trailing blanks of a finished line are invisible; keep them when the line continues.
        let end = if end_of_line {
            self.line.iter().rposition(|cell| !is_blank(cell.c)).map_or(0, |end| end + 1)
        } else {
            self.line.len()
        };

        let cells = &self.line[..end];
        if self.zero_width.is_empty() {
            scratch.extend(cells.iter().map(|cell| cell.c).filter(|&c| !is_pad(c)));
        } else {
            // The sort is stable, so the characters of a cell stay in order.
            self.zero_width.sort_by_key(|(key, _)| *key);
            for cell in cells {
                if !is_pad(cell.c) {
                    scratch.push(cell.c);
                }
                if cell.zero_width != 0 {
                    let start = self.zero_width.partition_point(|(key, _)| *key < cell.zero_width);
                    let attached = self.zero_width[start..].iter();
                    let attached = attached.take_while(|(key, _)| *key == cell.zero_width);
                    scratch.extend(attached.map(|(_, c)| *c));
                }
            }
        }

        if linefeed {
            scratch.push('\n');
        }

        self.push(&scratch);
        self.scratch = scratch;

        // Keep the row aligned with the terminal when only the front of the line was flushed.
        let row_start = self.row_start - self.line.len() as isize;
        self.reset_line();
        if !end_of_line {
            self.row_start = row_start;
        }
        self.line_flushed = !linefeed;
    }

    /// Append text to the output, keeping the head and the tail within their limits.
    fn push(&mut self, mut text: &str) {
        self.total_bytes += text.len() as u64;

        if !self.head_closed {
            let room = self.head_cap - self.head.len();
            if text.len() <= room {
                self.head.push_str(text);
                return;
            }

            let cut = floor_char_boundary(text, room);
            self.head.push_str(&text[..cut]);
            self.tail_at_line_start =
                if cut == 0 { self.head.is_empty() || self.head.ends_with('\n') } else { false };
            text = &text[cut..];
            self.head_closed = true;
        }

        self.tail.push_str(text);

        // Drop the front of the tail once it holds enough slack, so this stays amortized O(1).
        if self.tail.len() > self.tail_cap + max(self.tail_cap, MIN_TAIL_SLACK) {
            let cut = ceil_char_boundary(&self.tail, self.tail.len() - self.tail_cap);
            self.tail_at_line_start = self.tail.as_bytes()[cut - 1] == b'\n';
            self.tail.drain(..cut);
        }
    }
}

/// Whether a cell is a placeholder rather than a character of its own.
#[inline]
fn is_pad(c: char) -> bool {
    c <= TAB_PAD
}

/// Whether a cell shows nothing at the end of a line.
fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t') || is_pad(c)
}

/// Largest char boundary of `text` at or below `index`.
fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = min(index, text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Smallest char boundary of `text` at or above `index`.
fn ceil_char_boundary(text: &str, index: usize) -> usize {
    let mut index = min(index, text.len());
    while !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_str(capture: &mut Capture, column: &mut usize, text: &str) {
        for c in text.chars() {
            capture.write(*column, c, 1);
            *column += 1;
        }
    }

    #[test]
    fn carriage_return_overwrites() {
        let mut capture = Capture::new(1024, 0);
        let mut column = 0;
        write_str(&mut capture, &mut column, "10%");
        column = 0;
        write_str(&mut capture, &mut column, "100%");
        capture.linefeed();
        let output = capture.finish();
        assert_eq!(output.text, "100%\n");
        assert_eq!(output.total_lines, 1);
        assert_eq!(output.truncated_bytes, 0);
    }

    #[test]
    fn truncation_keeps_head_and_tail() {
        let mut capture = Capture::new(40, 0);
        for i in 0..100 {
            let mut column = 0;
            write_str(&mut capture, &mut column, &format!("line {i:03}"));
            capture.linefeed();
        }
        let output = capture.finish();
        assert_eq!(output.total_lines, 100);
        assert!(output.text.starts_with("line 000\nline 001\n"), "{}", output.text);
        assert!(output.text.ends_with("line 098\nline 099\n"), "{}", output.text);
        assert!(output.text.contains(&format!("\n{TRUNCATION_MARKER}\n")));
        let kept = output.text.len() - TRUNCATION_MARKER.len() - 1;
        assert_eq!(kept as u64 + output.truncated_bytes, 900);
    }

    #[test]
    fn truncation_at_char_boundaries() {
        let mut capture = Capture::new(11, 0);
        let mut column = 0;
        write_str(&mut capture, &mut column, &"ä".repeat(50));
        let output = capture.finish();
        assert!(output.truncated_bytes > 0);
        assert!(output.text.contains(TRUNCATION_MARKER));
        assert_eq!(output.total_lines, 1);
    }

    #[test]
    fn long_lines_are_flushed() {
        let mut capture = Capture::new(usize::MAX / 4, 0);
        for _ in 0..1000 {
            let mut column = 0;
            write_str(&mut capture, &mut column, &"x".repeat(80));
            capture.wrap(80);
            assert!(capture.line.len() <= LINE_FLUSH_CHARS + 80);
        }
        let output = capture.finish();
        assert_eq!(output.text.len(), 80_000);
        assert_eq!(output.total_lines, 1);
    }

    #[test]
    fn zero_width_characters_are_bounded_and_follow_their_cell() {
        let mut capture = Capture::new(usize::MAX / 4, 0);

        // A spinner redrawing the same cell must not use up the budget.
        for _ in 0..3 * MAX_ZERO_WIDTH {
            capture.write(0, 'e', 1);
            capture.zero_width(0, '\u{301}');
            assert!(capture.zero_width.len() <= MAX_ZERO_WIDTH);
        }

        // Out of order writes keep their characters.
        capture.write(2, 'c', 1);
        capture.zero_width(2, '\u{303}');
        capture.write(1, 'b', 1);
        capture.zero_width(1, '\u{302}');
        capture.linefeed();

        // More on a single cell than fit are dropped without growing.
        capture.write(0, 'x', 1);
        for _ in 0..3 * MAX_ZERO_WIDTH {
            capture.zero_width(0, '\u{301}');
        }
        assert!(capture.zero_width.len() <= MAX_ZERO_WIDTH);
        capture.linefeed();

        let output = capture.finish();
        assert!(output.text.starts_with("e\u{301}b\u{302}c\u{303}\nx\u{301}"));
    }

    #[test]
    fn flushed_front_keeps_rows_aligned() {
        let mut capture = Capture::new(usize::MAX / 4, 0);
        for _ in 0..52 {
            write_str(&mut capture, &mut 0, &"x".repeat(80));
            capture.wrap(80);
        }
        assert!(capture.line_flushed);
        write_str(&mut capture, &mut 0, "tail");

        // Growing the terminal pulls flushed cells into the cursor's row.
        let position = capture.position(4);
        capture.reflow(position, 44);
        capture.write(0, '!', 1);
        capture.write(44, '.', 1);
        capture.linefeed();
        let output = capture.finish();
        assert_eq!(output.text, format!("{}tail.\n", "x".repeat(52 * 80)));
    }
}
