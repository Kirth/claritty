//! The command line while it is typed.

use claritty_core::completion::MAX_LINE_BYTES;
use claritty_core::{BlockId, BlockState};

use super::{prompt_line, row_cells};
use crate::event::EventListener;
use crate::grid::{Dimensions, Grid};
use crate::index::{Column, Line, Point};
use crate::term::cell::{Cell, Flags};
use crate::term::{Term, TermMode};
use crate::vte::ansi::{Color, NamedColor};

/// A command line up to the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedLine {
    pub block: BlockId,
    pub text: String,
    /// Where each character of the text is. Empty if that is not known.
    points: Vec<Point>,
    cursor: Point,
}

impl TypedLine {
    /// Where a character is, by its number. The cursor, if there is no telling.
    pub fn point(&self, index: usize) -> Point {
        self.points.get(index).copied().unwrap_or(self.cursor)
    }

    pub fn cursor(&self) -> Point {
        self.cursor
    }
}

/// What the shell said about the line being typed. The inner option is empty if there is something
/// in the way of completing it, like another word right behind the cursor.
pub(super) type Reported = Option<Option<String>>;

impl<T: EventListener> Term<T> {
    /// `OSC 133 ; P ; k=line`: the line up to the cursor, right before it is drawn.
    pub(super) fn line_reported(&mut self, line: Option<String>) {
        if self.blocks.active_state() == Some(BlockState::Prompt)
            && let Some(active) = &mut self.blocks.active
        {
            active.reported = Some(line);
        }
    }

    /// Whether a prompt is showing where a command can be typed.
    pub fn is_prompt_showing(&self) -> bool {
        !self.mode.contains(TermMode::ALT_SCREEN)
            && self.blocks.active_state() == Some(BlockState::Prompt)
    }

    /// The command line in front of the cursor, if nothing but blanks or a suggestion of the shell
    /// is behind it.
    ///
    /// `None` when that is not certain: the line has several rows that are not one long line, the
    /// shell did not mark where it starts, or it says something else than what is on the screen.
    ///
    /// The cost is bounded by the length of the line.
    pub fn typed_line(&self) -> Option<TypedLine> {
        if !self.is_prompt_showing() {
            return None;
        }
        let active = self.blocks.active.as_ref()?;
        let screen = self.line_on_screen();
        match (&active.reported, screen) {
            // The shell is right about what is behind the cursor.
            (Some(Some(reported)), Some((line, _))) if line.text == *reported => Some(line),
            // It is about to draw it.
            (Some(Some(_)), Some(_)) => None,
            (Some(Some(reported)), None) => Some(TypedLine {
                block: active.id,
                text: reported.clone(),
                points: Vec::new(),
                cursor: self.grid.cursor.point,
            }),
            (Some(None), _) => None,
            (None, screen) => screen.filter(|(_, is_end)| *is_end).map(|(line, _)| line),
        }
    }

    /// The line in front of the cursor, and whether that is its end.
    fn line_on_screen(&self) -> Option<(TypedLine, bool)> {
        let grid = &self.grid;
        let active = self.blocks.active.as_ref()?;
        let (rows, column) = active.input_start?;
        let start = Point::new(prompt_line(grid, active.id, self.screen_lines())? + rows, column);
        let cursor = grid.cursor.point;
        let needs_wrap = grid.cursor.input_needs_wrap;
        if start.line > cursor.line {
            // The prompt fills its row.
            let is_empty = needs_wrap && start == Point::new(cursor.line + 1, Column(0));
            let line =
                TypedLine { block: active.id, text: String::new(), points: Vec::new(), cursor };
            return is_empty.then_some((line, true));
        }

        let mut text = String::new();
        let mut points = Vec::new();
        for line in (start.line.0..=cursor.line.0).map(Line) {
            let first = if line == start.line { start.column.0 } else { 0 };
            let end = if line < cursor.line {
                match row_cells(grid, line) {
                    (end, true) => end,
                    // Another line starts below.
                    (_, false) => return None,
                }
            } else {
                cursor.column.0 + usize::from(needs_wrap)
            };
            for column in (first..end).map(Column) {
                let cell = &grid[line][column];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                for c in
                    [cell.c].into_iter().chain(cell.zerowidth().unwrap_or_default().iter().copied())
                {
                    text.push(c);
                    points.push(Point::new(line, column));
                }
            }
            if text.len() > MAX_LINE_BYTES {
                return None;
            }
        }
        // The cursor was moved in front of the input.
        if start.line == cursor.line && start.column > cursor.column {
            return None;
        }
        let is_end = needs_wrap || is_end(grid, cursor);
        Some((TypedLine { block: active.id, text, points, cursor }, is_end))
    }
}

/// Whether nothing was typed at a place, though there may be a suggestion.
fn is_end(grid: &Grid<Cell>, point: Point) -> bool {
    let cell = &grid[point];
    if cell.c == ' ' {
        return true;
    }
    if cell.flags.contains(Flags::DIM) {
        return true;
    }
    // By default they are gray in zsh and fish.
    let is_gray = match cell.fg {
        Color::Named(NamedColor::BrightBlack) | Color::Indexed(8 | 232..=255) => true,
        Color::Spec(rgb) => rgb.r == rgb.g && rgb.g == rgb.b,
        _ => false,
    };
    let before = (point.column.0 > 0).then(|| grid[point.line][point.column - 1].fg);
    is_gray && before != Some(cell.fg)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::event::VoidListener;
    use crate::term::Config;
    use crate::term::test::TermSize;
    use crate::vte::ansi::Processor;

    const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";

    fn term(columns: usize, text: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(columns, 6), VoidListener);
        feed(&mut term, PROMPT);
        feed(&mut term, text);
        term
    }

    fn feed(term: &mut Term<VoidListener>, text: &str) {
        Processor::<crate::vte::ansi::StdSyncHandler>::new().advance(term, text.as_bytes());
    }

    fn typed(columns: usize, text: &str) -> Option<String> {
        term(columns, text).typed_line().map(|line| line.text)
    }

    #[test]
    fn on_screen() {
        assert_eq!(typed(20, "").as_deref(), Some(""));
        assert_eq!(typed(20, "cat a/b").as_deref(), Some("cat a/b"));
        // Blanks count.
        assert_eq!(typed(20, "cd ").as_deref(), Some("cd "));
        // Rows of one line, up to the last column as well.
        assert_eq!(typed(6, "cat abc/def").as_deref(), Some("cat abc/def"));
        assert_eq!(typed(6, "cat ").as_deref(), Some("cat "));
        assert_eq!(typed(6, "cat abcdef").as_deref(), Some("cat abcdef"));
        // Wide characters, also where one does not fit the row.
        assert_eq!(typed(20, "cat 日本/a").as_deref(), Some("cat 日本/a"));
        assert_eq!(typed(7, "cat 日本/a").as_deref(), Some("cat 日本/a"));
        assert_eq!(typed(20, "cat e\u{301}a").as_deref(), Some("cat e\u{301}a"));
    }

    #[test]
    fn places() {
        let line = term(7, "cat 日本/a").typed_line().unwrap();
        let point = |line, column| Point::new(Line(line), Column(column));
        assert_eq!(line.point(0), point(0, 2));
        // It did not fit.
        assert_eq!(line.point(4), point(1, 0));
        assert_eq!(line.point(6), point(1, 4));
        assert_eq!(line.point(8), line.cursor());
        assert_eq!(line.cursor(), point(1, 6));
    }

    #[test]
    fn behind_the_cursor() {
        // In the middle of a word.
        assert_eq!(typed(20, "cat a/bc\x1b[2D"), None);
        assert_eq!(typed(20, "\x1b[32mcat a/bc\x1b[2D"), None);
        // In front of another one.
        assert_eq!(typed(20, "cat a/b c\x1b[2D").as_deref(), Some("cat a/b"));
        // Suggestions of zsh and fish.
        assert_eq!(typed(20, "cat a\x1b[90m/bc\x1b[m\x1b[3D").as_deref(), Some("cat a"));
        assert_eq!(typed(20, "cat a\x1b[38;5;8m/bc\x1b[m\x1b[3D").as_deref(), Some("cat a"));
        assert_eq!(typed(20, "cat a\x1b[2m/bc\x1b[m\x1b[3D").as_deref(), Some("cat a"));
        assert_eq!(typed(20, "cat a\x1b[38;2;99;99;99m/b\x1b[m\x1b[2D").as_deref(), Some("cat a"));
        // A right prompt.
        assert_eq!(typed(20, "\x1b[16Gmain\x1b[3Gcat a").as_deref(), Some("cat a"));
        // In front of the input.
        assert_eq!(typed(20, "cat a\x1b[1G"), None);
    }

    #[test]
    fn not_at_a_prompt() {
        // Rows that are not one line.
        assert_eq!(typed(20, "for a in b\r\n> cat a"), None);
        // While a command runs, on the alternate screen, and where no input starts.
        assert_eq!(typed(20, "cat a\r\n\x1b]133;C\x07cat b"), None);
        assert_eq!(typed(20, "cat a\x1b[?1049h"), None);
        assert_eq!(typed(20, "\r\n\x1b]133;A\x07$ cat a"), None);
        let mut term = Term::new(Config::default(), &TermSize::new(20, 6), VoidListener);
        feed(&mut term, "$ cat a");
        assert_eq!(term.typed_line(), None);
    }

    #[test]
    fn reported() {
        let line = |text: &str| format!("\x1b]133;P;k=line;line={text}\x07");
        // What is behind the cursor is up to the shell, in any color.
        assert_eq!(typed(20, &format!("{}cat abc\x1b[2D", line("cat%20a"))), Some("cat a".into()));
        assert_eq!(typed(20, "\x1b]133;P;k=line\x07cat a"), None);
        // Not drawn yet, or no longer reported.
        assert_eq!(typed(20, &format!("{}cat a", line("cat%20ab"))), None);
        // Where the screen does not tell.
        let two = format!("{}a\r\n> b", line("a%0Ab"));
        assert_eq!(typed(20, &two).as_deref(), Some("a\nb"));
        // It is about one prompt.
        let next = format!("{}a\r\n\x1b]133;C\x07\x1b]133;D\x07{PROMPT}cd ", line("a"));
        assert_eq!(typed(20, &next).as_deref(), Some("cd "));
        // Nor anything a program says.
        assert_eq!(typed(20, &format!("a\r\n\x1b]133;C\x07{}", line("a"))), None);
    }
}
