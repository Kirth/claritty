//! A line of output, addressed by the cells of the terminal it takes.

use std::ops::Range;

/// Text and where it is, in cells from the start of the line.
///
/// Lines that the terminal wrapped have to be joined before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    text: String,
    /// The cell of each character and its byte. Empty as long as every character is one byte in one
    /// cell, which is what most lines look like.
    chars: Vec<(u32, u32)>,
    width: u32,
}

impl AsRef<Line> for Line {
    fn as_ref(&self) -> &Line {
        self
    }
}

impl Line {
    /// Text whose characters all take one cell.
    pub fn plain(text: &str) -> Self {
        let mut line = Self::default();
        text.chars().for_each(|c| line.push(c, 1));
        line
    }

    /// Add a character: wide ones take two cells, combining ones none, and tabs as many as they skip.
    pub fn push(&mut self, c: char, cells: usize) {
        if self.chars.is_empty() && !(c.is_ascii() && cells == 1) {
            self.chars = (0..self.width).map(|cell| (cell, cell)).collect();
            self.chars.reserve(1);
            self.push_indexed(c, cells);
        } else if self.chars.is_empty() {
            self.text.push(c);
            self.width += 1;
        } else {
            self.push_indexed(c, cells);
        }
    }

    fn push_indexed(&mut self, c: char, cells: usize) {
        // What is combined with a character is in the same cell.
        let cell = match self.chars.last() {
            Some((cell, _)) if cells == 0 => *cell,
            _ => self.width,
        };
        self.chars.push((cell, self.text.len() as u32));
        self.text.push(c);
        self.width += cells as u32;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Cells it takes.
    pub fn width(&self) -> usize {
        self.width as usize
    }

    /// The bytes of the characters that start in a range of cells.
    pub fn bytes(&self, cells: Range<usize>) -> Range<usize> {
        let end = cells.end.max(cells.start);
        if self.chars.is_empty() {
            let length = self.text.len();
            return cells.start.min(length)..end.min(length);
        }
        let byte = |cell: usize| {
            let index = self.chars.partition_point(|(start, _)| (*start as usize) < cell);
            self.chars.get(index).map_or(self.text.len(), |(_, byte)| *byte as usize)
        };
        byte(cells.start)..byte(end)
    }

    /// Text in a range of cells.
    pub fn slice(&self, cells: Range<usize>) -> &str {
        &self.text[self.bytes(cells)]
    }

    /// The cell of the character at a byte.
    pub fn cell_of(&self, byte: usize) -> usize {
        if self.chars.is_empty() {
            return byte.min(self.width());
        }
        let index = self.chars.partition_point(|(_, start)| (*start as usize) < byte);
        self.chars.get(index).map_or(self.width(), |(cell, _)| *cell as usize)
    }

    /// Whether there is something to see in a cell.
    pub(super) fn is_occupied(&self, cell: usize) -> bool {
        if cell >= self.width() {
            return false;
        }
        if self.chars.is_empty() {
            return !is_blank(char::from(self.text.as_bytes()[cell]));
        }
        // The last character that starts there or before, which may be a wide one.
        let index = self.chars.partition_point(|(start, _)| *start as usize <= cell);
        let Some((start, _)) = index.checked_sub(1).map(|index| self.chars[index]) else {
            return false;
        };
        let first = self.chars.partition_point(|(other, _)| *other < start);
        let byte = self.chars[first].1 as usize;
        self.text[byte..].chars().next().is_some_and(|c| !is_blank(c))
    }

    /// The part of a range of cells between blanks at its ends, `None` if there is nothing else.
    pub fn trim(&self, cells: Range<usize>) -> Option<Range<usize>> {
        let end = cells.end.min(self.width());
        let bytes = self.bytes(cells.start.min(end)..end);
        let text = &self.text[bytes.clone()];
        let front = text.len() - text.trim_start_matches(is_blank).len();
        let kept = text.trim_matches(is_blank);
        if kept.is_empty() {
            return None;
        }
        let start = bytes.start + front;
        let behind = start + kept.len();
        // The last character may take two cells.
        let end = if behind == self.text.len() && !kept.is_empty() {
            self.width()
        } else {
            self.cell_of(behind)
        };
        Some(self.cell_of(start)..end.min(cells.end.max(start)))
    }

    pub(super) fn is_blank(&self) -> bool {
        self.text.chars().all(is_blank)
    }

    /// Runs of characters that `is_part` holds for, as cells.
    pub(super) fn runs(&self, is_part: impl Fn(char) -> bool) -> Vec<Range<usize>> {
        let mut runs = Vec::new();
        let mut start = None;
        for (byte, c) in self.text.char_indices() {
            match (is_part(c), start) {
                (true, None) => start = Some(byte),
                (false, Some(first)) => {
                    runs.push(self.cell_of(first)..self.cell_of(byte));
                    start = None;
                },
                _ => (),
            }
        }
        runs.extend(start.map(|first| self.cell_of(first)..self.width()));
        runs
    }

    /// The words, as cells.
    pub fn words(&self) -> Vec<Range<usize>> {
        self.runs(|c| !is_blank(c))
    }
}

pub(super) fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{a0}')
}
