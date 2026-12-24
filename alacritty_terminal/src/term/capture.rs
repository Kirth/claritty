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
    /// Cells of the current logical line, one entry per terminal cell. Unused while `is_plain`.
    line: Vec<CapturedCell>,

    /// Whether the current logical line consists of printable ASCII written left to right, which is
    /// what most output looks like. Such a line is written to `text` right away. Anything else goes
    /// through [`Self::expand`].
    is_plain: bool,

    /// Zero-width characters with the key of their cell. Entries whose key is no longer on a
    /// cell are stale.
    zero_width: Vec<(u32, char)>,
    next_zero_width: u32,

    /// Whether this line has so many zero-width characters that further ones are dropped.
    zero_width_exhausted: bool,

    /// Index into `line` at which the current physical row starts. This is negative when the
    /// start of the row was flushed already.
    row_start: isize,

    /// Position of what may be the mark zsh prints for output without a trailing line feed, and
    /// the width of the terminal.
    eol_mark: Option<(usize, usize)>,

    /// Whether part of the current logical line was already flushed.
    line_flushed: bool,

    /// Output that was not dropped yet, except for what is in `head`. Always valid UTF-8.
    text: Vec<u8>,

    /// Where the current logical line starts in `text`.
    line_start: usize,

    /// Length of `text` at which its middle or front is dropped. There is some slack, so the cost
    /// of that is proportional to the output.
    drop_at: usize,

    /// Start of the output, up to `head_cap` bytes. Split off from `text` when the limit is
    /// exceeded for the first time.
    head: Option<Vec<u8>>,
    head_cap: usize,

    /// Bytes to keep of the end of the output, and whether `text` starts with a whole line.
    tail_cap: usize,
    tail_at_line_start: bool,

    /// Bytes of output that were dropped, and lines seen in total.
    dropped: u64,
    total_lines: u64,
}

impl Capture {
    /// Start a capture at terminal column `column` that keeps at most `limit` bytes of text.
    pub fn new(limit: usize, column: usize) -> Self {
        let head_cap = limit / 2;
        let tail_cap = limit - head_cap;
        Self {
            // What is left of the output does not belong to it.
            line: vec![CapturedCell::new(SKIPPED); column],
            is_plain: column == 0,
            zero_width: Vec::new(),
            next_zero_width: 1,
            zero_width_exhausted: false,
            row_start: 0,
            eol_mark: None,
            line_flushed: false,
            text: Vec::new(),
            line_start: 0,
            drop_at: limit + max(tail_cap, MIN_TAIL_SLACK),
            head: None,
            head_cap,
            tail_cap,
            tail_at_line_start: true,
            dropped: 0,
            total_lines: 0,
        }
    }

    /// A character of one cell was written at terminal column `column`. Returns `false` without
    /// doing anything unless it extends a line of plain characters, [`Self::write`] is for that.
    #[inline(always)]
    pub fn write_plain(&mut self, column: usize, c: char) -> bool {
        // What may be zsh's mark for output without a line feed needs a closer look.
        let is_plain = self.is_plain
            && matches!(c, ' '..='~')
            && !matches!(c, '%' | '#')
            && self.position(column) == (self.text.len() - self.line_start) as isize
            && self.text.len() < self.text.capacity();
        if is_plain {
            self.text.push(c as u8);
        }
        is_plain
    }

    /// A character of `width` cells was written at terminal column `column`.
    pub fn write(&mut self, column: usize, c: char, width: usize) {
        if self.is_plain
            && matches!(c, ' '..='~')
            && self.position(column) == (self.text.len() - self.line_start) as isize
        {
            self.text.push(c as u8);
        } else {
            self.write_cells(column, c, width);
        }
    }

    fn write_cells(&mut self, column: usize, c: char, width: usize) {
        self.expand();
        self.set(column, c);
        if width == 2 {
            self.set(column + 1, WIDE_PAD);
        }
    }

    /// A zero-width character was attached to the cell at terminal column `column`.
    pub fn zero_width(&mut self, column: usize, c: char) {
        let Some(index) = self.index(column).filter(|_| !self.zero_width_exhausted) else { return };
        self.expand();
        if self.zero_width.len() >= MAX_ZERO_WIDTH {
            self.compact_zero_width();
            if self.zero_width_exhausted {
                return;
            }
        }

        if index >= self.line.len() {
            self.line.resize(index + 1, CapturedCell::BLANK);
        }
        let cell = &mut self.line[index];
        if cell.zero_width == 0 {
            // Keys are not reused within a line, so there are none left at some point.
            if self.next_zero_width == u32::MAX {
                self.zero_width_exhausted = true;
                return;
            }
            cell.zero_width = self.next_zero_width;
            self.next_zero_width += 1;
        }
        self.zero_width.push((cell.zero_width, c));
    }

    /// A tab moved the cursor from `from` to `to`, writing a tab character at `from` if the cell
    /// there was blank.
    pub fn tab(&mut self, from: usize, to: usize) {
        self.expand();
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
        if self.is_plain && end >= columns {
            let start = self.line_start + self.index(start).unwrap_or(0);
            self.text.truncate(start);
            return;
        }

        self.expand();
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
        self.expand();
        let end = self.clamped_index(column + 1);
        self.split_pad(end);
        self.line[..end].fill(CapturedCell::BLANK);
    }

    /// The screen was cleared, so whatever follows is not part of the current line.
    pub fn clear(&mut self) {
        self.expand();
        if self.line_flushed || self.line.iter().any(|cell| !is_blank(cell.c)) {
            self.linefeed();
        } else {
            self.reset_line();
        }
    }

    /// What follows is the output of something else, until [`Self::resume`]. This ends the line, so
    /// there is nothing to keep in place while the terminal is resized.
    pub fn suspend(&mut self) {
        self.remove_eol_mark();
        self.clear();
    }

    /// Go on after [`Self::suspend`], with the cursor at terminal column `column`.
    pub fn resume(&mut self, column: usize) {
        // What is left of the output does not belong to it.
        self.line = vec![CapturedCell::new(SKIPPED); column];
        self.is_plain = column == 0;
    }

    /// `count` cells were deleted at `column`, shifting the rest of the row left.
    pub fn delete(&mut self, column: usize, count: usize) {
        self.expand();
        let start = self.clamped_index(column);
        let end = min(start.saturating_add(count), self.line.len());
        self.split_pad(start);
        self.split_pad(end);
        self.line.drain(start..end);
    }

    /// `count` blank cells were inserted at `column`, shifting the rest of the row right and out
    /// of its `columns` cells.
    pub fn insert(&mut self, column: usize, count: usize, columns: usize) {
        self.expand();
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
        if self.len() < row_start {
            self.expand();
            self.line.resize(row_start, CapturedCell::new(SKIPPED));
        }

        // The padding of zsh's mark wraps once, wait for that before deciding what it is. Marks
        // may keep coming, so there is a limit to that.
        let eol_mark = self.eol_mark.is_some_and(|(index, _)| index + columns >= row_start)
            && self.len() < LINE_FLUSH_CHARS + 2 * columns;
        if self.len() >= LINE_FLUSH_CHARS && !eol_mark {
            self.flush_line(false, false);
        }
    }

    /// Cells in the current logical line.
    fn len(&self) -> usize {
        if self.is_plain { self.text.len() - self.line_start } else { self.line.len() }
    }

    /// Switch to the representation that can hold any line.
    #[inline]
    fn expand(&mut self) {
        if self.is_plain {
            self.is_plain = false;
            let cells = self.text.drain(self.line_start..);
            self.line.extend(cells.map(|c| CapturedCell::new(c.into())));
        }
    }

    /// The next character to be written at `column` looks like zsh's mark for output without a
    /// trailing line feed.
    pub fn eol_mark(&mut self, column: usize, columns: usize) {
        self.eol_mark = self.index(column).map(|index| (index, columns));
    }

    /// Remove zsh's mark for output without a trailing line feed, returning whether there was one.
    ///
    /// Before drawing a prompt zsh prints an inverse `%` or `#`, pads it with blanks up to the
    /// width of the terminal, and returns to the start of the row. After a line feed that leaves
    /// a blank row, but otherwise the mark stays behind the output.
    pub fn remove_eol_mark(&mut self) -> bool {
        let Some((index, columns)) = self.eol_mark else { return false };
        self.expand();
        let is_mark = self.line.get(index).is_some_and(|cell| matches!(cell.c, '%' | '#'))
            && self.line.len() >= index + columns
            && self.line[index + 1..].iter().all(|cell| is_blank(cell.c));
        if is_mark {
            self.line.truncate(index);
        }
        is_mark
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
    #[inline]
    pub fn linefeed(&mut self) {
        self.total_lines += 1;
        if self.is_plain {
            self.flush_plain_line();
        } else {
            self.flush_line(true, true);
        }
    }

    /// Like [`Self::flush_line`] for a line of plain characters that was ended by a line feed.
    #[inline]
    fn flush_plain_line(&mut self) {
        self.trim_plain_line();
        self.text.push(b'\n');
        self.line_start = self.text.len();
        self.eol_mark = None;
        self.row_start = 0;
        self.line_flushed = false;
        if self.line_start > self.drop_at {
            self.drop_middle();
        }
    }

    /// Remove trailing blanks from a line of plain characters.
    #[inline]
    fn trim_plain_line(&mut self) {
        while self.text.len() > self.line_start && self.text.last() == Some(&b' ') {
            self.text.pop();
        }
    }

    /// Finish the capture.
    pub fn finish(mut self) -> CapturedOutput {
        self.expand();

        // Keep a final line without line feed, unless nothing visible is on it.
        let visible = self.line.iter().any(|cell| !is_blank(cell.c));
        if visible || self.line_flushed {
            self.flush_line(true, false);
            self.total_lines += 1;
        }

        if self.head.is_none() && self.text.len() <= self.head_cap + self.tail_cap {
            return CapturedOutput {
                text: into_string(self.text),
                truncated_bytes: 0,
                total_lines: self.total_lines,
            };
        }

        self.drop_middle();
        let mut head = into_string(self.head.unwrap_or_default());
        let mut tail = into_string(self.text);
        let mut dropped = self.dropped;

        // Cut at line boundaries, so the marker sits between whole lines where possible.
        if let Some(end) = head.rfind('\n') {
            dropped += (head.len() - end - 1) as u64;
            head.truncate(end + 1);
        }
        if !self.tail_at_line_start
            && let Some(start) = tail.find('\n').filter(|&start| start + 1 < tail.len())
        {
            dropped += start as u64 + 1;
            tail.drain(..=start);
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

    /// Drop zero-width characters of overwritten cells.
    fn compact_zero_width(&mut self) {
        let mut keys: Vec<u32> =
            self.line.iter().map(|cell| cell.zero_width).filter(|&key| key != 0).collect();
        keys.sort_unstable();
        self.zero_width.retain(|(key, _)| keys.binary_search(key).is_ok());

        // Requiring some room keeps this from running for every single character.
        self.zero_width_exhausted = self.zero_width.len() > MAX_ZERO_WIDTH / 2;
    }

    fn reset_line(&mut self) {
        self.line.clear();
        self.is_plain = true;
        self.line_start = self.text.len();
        self.zero_width.clear();
        self.zero_width_exhausted = false;
        self.next_zero_width = 1;
        self.row_start = 0;
        self.eol_mark = None;
    }

    /// Move the current line to the output.
    ///
    /// `end_of_line` is false when only the front of a long line is flushed.
    fn flush_line(&mut self, end_of_line: bool, linefeed: bool) {
        // Keep the row aligned with the terminal when only the front of the line was flushed.
        let row_start = self.row_start - self.len() as isize;

        if !self.is_plain {
            self.flush_cells(end_of_line);
        } else if end_of_line {
            self.trim_plain_line();
        }
        if linefeed {
            self.text.push(b'\n');
        }

        if self.is_plain {
            self.line_start = self.text.len();
            self.eol_mark = None;
        } else {
            self.reset_line();
        }
        self.row_start = if end_of_line { 0 } else { row_start };
        self.line_flushed = !linefeed;

        if self.text.len() > self.drop_at {
            self.drop_middle();
        }
    }

    fn flush_cells(&mut self, end_of_line: bool) {
        // Trailing blanks of a finished line are invisible; keep them when the line continues.
        let end = if end_of_line {
            self.line.iter().rposition(|cell| !is_blank(cell.c)).map_or(0, |end| end + 1)
        } else {
            self.line.len()
        };

        // The sort is stable, so the characters of a cell stay in order.
        self.zero_width.sort_by_key(|(key, _)| *key);
        for cell in &self.line[..end] {
            if !is_pad(cell.c) {
                push_char(&mut self.text, cell.c);
            }
            if cell.zero_width != 0 {
                let start = self.zero_width.partition_point(|(key, _)| *key < cell.zero_width);
                let attached = self.zero_width[start..].iter();
                for (_, c) in attached.take_while(|(key, _)| *key == cell.zero_width) {
                    push_char(&mut self.text, *c);
                }
            }
        }
    }

    /// Drop everything between the head and the tail of the output.
    #[cold]
    fn drop_middle(&mut self) {
        let head_end = if self.head.is_none() {
            let end = floor_char_boundary(&self.text, self.head_cap);
            self.head = Some(self.text[..end].to_vec());
            end
        } else {
            0
        };

        let tail_start = self.text.len().saturating_sub(self.tail_cap);
        let tail_start = max(ceil_char_boundary(&self.text, tail_start), head_end);
        if tail_start > 0 {
            self.dropped += (tail_start - head_end) as u64;
            self.tail_at_line_start = self.text[tail_start - 1] == b'\n';
            self.text.drain(..tail_start);
        }

        self.line_start = self.text.len();
        self.drop_at = self.tail_cap + max(self.tail_cap, MIN_TAIL_SLACK);
    }
}

fn push_char(text: &mut Vec<u8>, c: char) {
    if c.is_ascii() {
        text.push(c as u8);
    } else {
        text.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
}

fn into_string(text: Vec<u8>) -> String {
    String::from_utf8(text)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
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

/// Whether a character starts at `index`, or the text ends there.
fn is_char_boundary(text: &[u8], index: usize) -> bool {
    text.get(index).is_none_or(|byte| byte & 0xc0 != 0x80)
}

/// Largest char boundary of `text` at or below `index`.
fn floor_char_boundary(text: &[u8], index: usize) -> usize {
    let mut index = min(index, text.len());
    while !is_char_boundary(text, index) {
        index -= 1;
    }
    index
}

/// Smallest char boundary of `text` at or above `index`.
fn ceil_char_boundary(text: &[u8], index: usize) -> usize {
    let mut index = min(index, text.len());
    while !is_char_boundary(text, index) {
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
            assert!(capture.len() <= LINE_FLUSH_CHARS + 80);
        }
        let output = capture.finish();
        assert_eq!(output.text.len(), 80_000);
        assert_eq!(output.total_lines, 1);
    }

    #[test]
    fn endless_eol_marks_are_flushed() {
        for marks_per_row in [1, 80] {
            let mut capture = Capture::new(1000, 0);
            for _ in 0..2000 {
                for column in 0..80 {
                    if column < marks_per_row {
                        capture.eol_mark(column, 80);
                    }
                    capture.write(column, '#', 1);
                }
                capture.wrap(80);
                assert!(capture.len() <= LINE_FLUSH_CHARS + 2 * 80);
            }
            capture.remove_eol_mark();
            assert_eq!(capture.finish().total_lines, 1);
        }
    }

    #[test]
    fn endless_zero_width_characters_are_cheap() {
        let mut capture = Capture::new(1000, 0);
        capture.write(0, 'x', 1);

        // Looking at all of them for every further one takes minutes.
        let start = std::time::Instant::now();
        for i in 0..3_000_000 {
            capture.zero_width(0, '\u{301}');
            if i % 1024 == 0 {
                assert!(start.elapsed() < std::time::Duration::from_secs(10), "{i}");
            }
        }
        assert!(capture.zero_width_exhausted);
        assert!(capture.zero_width.len() <= MAX_ZERO_WIDTH);

        // The next line has room again.
        capture.linefeed();
        write_str(&mut capture, &mut 0, "e");
        capture.zero_width(0, '\u{301}');
        assert!(capture.finish().text.ends_with("e\u{301}"));
    }

    #[test]
    fn zero_width_keys_run_out() {
        let mut capture = Capture::new(1000, 0);
        capture.next_zero_width = u32::MAX - 1;
        for column in 0..3 {
            capture.write(column, 'e', 1);
            capture.zero_width(column, '\u{301}');
        }
        capture.linefeed();
        capture.write(0, 'e', 1);
        capture.zero_width(0, '\u{301}');
        assert_eq!(capture.finish().text, "e\u{301}ee\ne\u{301}");
    }

    #[test]
    fn plain_and_general_lines_agree() {
        let run = |general: bool| {
            let mut capture = Capture::new(100_000, 0);
            for i in 0..600 {
                let mut column = 0;
                for j in 0..(i * 7) % 260 {
                    if general {
                        capture.expand();
                    }
                    if column == 40 {
                        capture.wrap(40);
                        column = 0;
                    }
                    let c = if j % 9 == 8 { ' ' } else { 'a' };
                    capture.write(column, c, 1);
                    column += 1;
                }
                match i % 4 {
                    0 => capture.erase(column, 40, 40),
                    1 => capture.erase(column / 2, 40, 40),
                    2 => capture.write(0, 'X', 1),
                    _ => (),
                }
                if i % 50 != 0 {
                    capture.linefeed();
                }
            }
            capture.finish()
        };
        assert_eq!(run(false), run(true));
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
