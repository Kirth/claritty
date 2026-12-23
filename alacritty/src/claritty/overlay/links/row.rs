//! Reading terminal rows as text.

use std::ops::{Range, RangeInclusive};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;

/// Most rows followed in each direction when a line is wrapped.
const MAX_WRAPPED_ROWS: i32 = 8;

/// Text of a line in the terminal, which can span several rows when it is wrapped.
pub struct Row {
    pub text: Vec<char>,
    /// The cell of each character.
    cells: Vec<Point>,
}

impl Row {
    /// Read the line a point is on.
    pub fn read<T>(terminal: &Term<T>, point: Point) -> Self {
        let grid = terminal.grid();
        let last_column = grid.last_column();
        let wraps = |line: Line| grid[line][last_column].flags.contains(Flags::WRAPLINE);

        let mut start = point.line;
        while start > grid.topmost_line()
            && start > point.line - MAX_WRAPPED_ROWS
            && wraps(start - 1)
        {
            start -= 1;
        }
        let mut end = point.line;
        while end < grid.bottommost_line() && end < point.line + MAX_WRAPPED_ROWS && wraps(end) {
            end += 1;
        }

        let mut row = Self { text: Vec::new(), cells: Vec::new() };
        for line in (start.0..=end.0).map(Line) {
            for column in (0..grid.columns()).map(Column) {
                let cell = &grid[line][column];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                for c in
                    std::iter::once(cell.c).chain(cell.zerowidth().into_iter().flatten().copied())
                {
                    row.text.push(c);
                    row.cells.push(Point::new(line, column));
                }
            }
        }
        row
    }

    /// First and last row the line is on, as far as it was read.
    pub fn rows(&self) -> (Line, Line) {
        (self.cells[0].line, self.cells[self.cells.len() - 1].line)
    }

    /// Index of the character at a point.
    pub fn index(&self, point: Point) -> Option<usize> {
        // The second half of a wide character belongs to the first one.
        self.cells.partition_point(|cell| *cell <= point).checked_sub(1)
    }

    /// Cells of a non-empty range of characters.
    pub fn cells(&self, range: Range<usize>) -> RangeInclusive<Point> {
        self.cells[range.start]..=self.cells[range.end - 1]
    }

    /// Text within a range of cells.
    pub fn text_in(&self, cells: &RangeInclusive<Point>) -> String {
        let text = self.text.iter().zip(&self.cells);
        text.filter(|(_, cell)| cells.contains(cell)).map(|(c, _)| c).collect()
    }
}
