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

/// Stand-in for cells that hold nothing a reader would see (wide char spacers, tab padding).
const FILLER: char = '\0';

/// A logical line longer than this is flushed at the next soft wrap, to keep memory bounded.
const LINE_FLUSH_CHARS: usize = 4096;

/// Maximum number of zero-width characters remembered for one line.
const MAX_ZERO_WIDTH: usize = 256;

/// Minimum slack of the tail buffer before its front is dropped.
const MIN_TAIL_SLACK: usize = 4096;

/// Output of a running command, captured as plain text.
#[derive(Debug)]
pub struct Capture {
    /// Cells of the current logical line, one entry per terminal cell.
    line: Vec<char>,

    /// Zero-width characters of the current line, with the index of the cell they belong to.
    zero_width: Vec<(usize, char)>,

    /// Index into `line` at which the current physical row starts.
    row_start: usize,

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
    /// Start a capture that keeps at most `limit` bytes of text.
    pub fn new(limit: usize) -> Self {
        let head_cap = limit / 2;
        Self {
            line: Vec::new(),
            zero_width: Vec::new(),
            row_start: 0,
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
        let index = self.row_start + column;
        self.set(index, c);
        if width == 2 {
            self.set(index + 1, FILLER);
        }
    }

    /// A zero-width character was attached to the cell at terminal column `column`.
    pub fn zero_width(&mut self, column: usize, c: char) {
        if self.zero_width.len() < MAX_ZERO_WIDTH {
            self.zero_width.push((self.row_start + column, c));
        }
    }

    /// A tab moved the cursor from `from` to `to`, writing a tab character at `from` if the cell
    /// there was blank.
    pub fn tab(&mut self, from: usize, to: usize) {
        let index = self.row_start + from;
        if index >= self.line.len() {
            self.set(index, '\t');
            let end = self.row_start + to;
            if end > self.line.len() {
                self.line.resize(end, FILLER);
            }
        } else if self.line[index] == ' ' {
            self.line[index] = '\t';
        }
    }

    /// Cells `start..end` of the current row were erased, `end` being the number of columns when
    /// erasing to the end of the row.
    pub fn erase(&mut self, start: usize, end: usize, columns: usize) {
        let start = self.row_start + start;
        if end >= columns {
            self.line.truncate(start);
            return;
        }

        let end = min(self.row_start + end, self.line.len());
        for cell in self.line.iter_mut().take(end).skip(start) {
            *cell = ' ';
        }
    }

    /// `count` cells were deleted at `column`, shifting the rest of the row left.
    pub fn delete(&mut self, column: usize, count: usize) {
        let start = min(self.row_start + column, self.line.len());
        let end = min(start.saturating_add(count), self.line.len());
        self.line.drain(start..end);
    }

    /// The line soft wrapped onto a new row of `columns` cells.
    pub fn wrap(&mut self, columns: usize) {
        let row_end = self.row_start + columns;
        if self.line.len() < row_end {
            self.line.resize(row_end, FILLER);
        }

        if self.line.len() >= LINE_FLUSH_CHARS {
            self.flush_line(false, false);
        } else {
            self.row_start = row_end;
        }
    }

    /// The line was ended by a line feed.
    pub fn linefeed(&mut self) {
        self.flush_line(true, true);
        self.total_lines += 1;
        self.line_flushed = false;
    }

    /// Finish the capture.
    pub fn finish(mut self) -> CapturedOutput {
        // Keep a final line without line feed, unless nothing visible is on it.
        let visible = self.line.iter().any(|&c| !is_blank(c));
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

    /// Write `c` to the cell at `index` of the current line.
    #[inline]
    fn set(&mut self, index: usize, c: char) {
        if let Some(cell) = self.line.get_mut(index) {
            *cell = c;
        } else {
            self.line.resize(index, ' ');
            self.line.push(c);
        }
    }

    /// Move the current line to the output.
    ///
    /// `end_of_line` is false when only the front of a long line is flushed.
    fn flush_line(&mut self, end_of_line: bool, linefeed: bool) {
        let mut scratch = mem::take(&mut self.scratch);
        scratch.clear();

        // Trailing blanks of a finished line are invisible; keep them when the line continues.
        let end = if end_of_line {
            self.line.iter().rposition(|&c| !is_blank(c)).map_or(0, |end| end + 1)
        } else {
            self.line.len()
        };

        let cells = &self.line[..end];
        if self.zero_width.is_empty() {
            scratch.extend(cells.iter().filter(|&&c| c != FILLER));
        } else {
            let mut zero_width = self.zero_width.iter().peekable();
            for (index, &c) in cells.iter().enumerate() {
                if c != FILLER {
                    scratch.push(c);
                }
                while let Some(&&(_, zw)) =
                    zero_width.peek().filter(|(zw_index, _)| *zw_index == index)
                {
                    scratch.push(zw);
                    zero_width.next();
                }
                // Drop attachments to cells before this one, they were overwritten out of order.
                while zero_width.peek().is_some_and(|(zw_index, _)| *zw_index < index) {
                    zero_width.next();
                }
            }
        }

        if linefeed {
            scratch.push('\n');
        }

        self.push(&scratch);
        self.scratch = scratch;

        self.line.clear();
        self.zero_width.clear();
        self.row_start = 0;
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

/// Whether a cell shows nothing at the end of a line.
fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | FILLER)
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
        let mut capture = Capture::new(1024);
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
        let mut capture = Capture::new(40);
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
        let mut capture = Capture::new(11);
        let mut column = 0;
        write_str(&mut capture, &mut column, &"ä".repeat(50));
        let output = capture.finish();
        assert!(output.truncated_bytes > 0);
        assert!(output.text.contains(TRUNCATION_MARKER));
        assert_eq!(output.total_lines, 1);
    }

    #[test]
    fn long_lines_are_flushed() {
        let mut capture = Capture::new(usize::MAX / 4);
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
}
