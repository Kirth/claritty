//! Reading the output of a block off the grid, with its colors.

use std::ops::Deref;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::Color32;
use unicode_width::UnicodeWidthChar;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line as GridLine};
use alacritty_terminal::term::blocks::BlockLines;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use claritty_core::completion::command_word;
use claritty_core::table::{self, Line, Table};
use claritty_core::{BlockId, BlockState};

use crate::display::color::{DIM_FACTOR, List, Rgb};

/// Most lines read. Neither the memory nor the time for more is worth it.
pub const MAX_LINES: usize = 20_001;

/// Lines looked at to tell whether there is a table.
const SAMPLE: usize = 200;

/// Cells of a line after which the rest is left out.
const MAX_CELLS: usize = 8192;

/// How long reading may hold up a frame, and the terminal with it.
const BUDGET: Duration = Duration::from_millis(3);

/// Width of the tab stops. Programs can change them, but hardly any does.
const TAB: usize = 8;

/// A line of output, joined if the terminal wrapped it.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputLine(Arc<StyledLine>);

#[derive(Debug, Default, PartialEq)]
pub struct StyledLine {
    pub line: Line,
    /// Where the style changes, as the byte behind each run.
    pub runs: Vec<(u32, Style)>,
    /// First row of the grid it is on, counted from the start of the output.
    pub row: usize,
    /// Cells in front of each further row.
    breaks: Vec<u32>,
}

/// What text looks like. Colors that are not set are those of the terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Style {
    pub color: Option<Color32>,
    pub background: Option<Color32>,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_underlined: bool,
    pub is_struck: bool,
}

impl AsRef<Line> for OutputLine {
    fn as_ref(&self) -> &Line {
        &self.0.line
    }
}

impl Deref for OutputLine {
    type Target = StyledLine;

    fn deref(&self) -> &StyledLine {
        &self.0
    }
}

impl StyledLine {
    /// Row, counted from the start of the output, and column of a cell of the line.
    pub fn place(&self, cell: usize) -> (usize, usize) {
        let row = self.breaks.partition_point(|start| *start as usize <= cell);
        let start = row.checked_sub(1).map_or(0, |index| self.breaks[index] as usize);
        (self.row + row, cell - start)
    }
}

/// The colors of the terminal.
pub struct Palette<'a> {
    pub list: &'a List,
    pub bold_is_bright: bool,
}

impl Palette<'_> {
    /// The color `index` stands for, going by what programs changed first.
    fn color<T>(&self, terminal: &Term<T>, index: usize) -> Rgb {
        terminal.colors()[index].map_or(self.list[index], Rgb)
    }

    fn style<T>(&self, terminal: &Term<T>, color: Color, background: Color, flags: Flags) -> Style {
        let is_bold = flags.contains(Flags::BOLD);
        let is_dim = flags.contains(Flags::DIM) && !is_bold;
        let text = |color: Color| match color {
            Color::Named(NamedColor::Foreground) if !is_dim => None,
            Color::Named(NamedColor::Background) => None,
            Color::Named(name) => {
                let name = match name {
                    name if is_dim => name.to_dim(),
                    name if is_bold && self.bold_is_bright => name.to_bright(),
                    name => name,
                };
                Some(self.color(terminal, name as usize))
            },
            Color::Indexed(index) => {
                let bright = is_bold && self.bold_is_bright && index < 8;
                let index = usize::from(index) + if bright { 8 } else { 0 };
                let color = self.color(terminal, index);
                Some(if is_dim { color * DIM_FACTOR } else { color })
            },
            Color::Spec(color) => {
                let color = Rgb(color);
                Some(if is_dim { color * DIM_FACTOR } else { color })
            },
        };
        let as_color = |color: Rgb| {
            let (r, g, b) = color.as_tuple();
            Color32::from_rgb(r, g, b)
        };
        let (mut color, mut background) = (text(color), text(background));
        if flags.contains(Flags::INVERSE) {
            let named = |name: NamedColor| Some(self.color(terminal, name as usize));
            (color, background) = (
                background.or_else(|| named(NamedColor::Background)),
                color.or_else(|| named(NamedColor::Foreground)),
            );
        }
        Style {
            color: color.map(as_color),
            background: background.map(as_color),
            is_bold,
            is_italic: flags.contains(Flags::ITALIC),
            is_underlined: flags.intersects(Flags::ALL_UNDERLINES),
            is_struck: flags.contains(Flags::STRIKEOUT),
        }
    }
}

/// Read the line that starts at `first`, and return it with the first row behind it.
///
/// Nothing at or behind `end` belongs to the output.
fn read_line<T>(
    terminal: &Term<T>,
    palette: Option<&Palette<'_>>,
    lines: &BlockLines,
    output: GridLine,
    first: GridLine,
) -> (StyledLine, GridLine) {
    let grid = terminal.grid();
    let columns = grid.columns();
    let mut styled = StyledLine { row: (first - output).0 as usize, ..StyledLine::default() };
    let mut last_look = None;
    let mut row = first;
    loop {
        // The next prompt can be on the same row.
        let end = match lines.end_column.filter(|_| row == lines.end) {
            Some(column) => column.0,
            None => columns,
        };
        let cells = &grid[row];
        let wraps = cells[grid.last_column()].flags.contains(Flags::WRAPLINE);
        let length = if wraps {
            end
        } else {
            let is_empty = |column: &usize| cells[Column(*column)].c == ' ';
            (0..end).rev().find(|column| !is_empty(column)).map_or(0, |last| last + 1)
        };
        let mut column = 0;
        while column < length && styled.line.width() < MAX_CELLS {
            let cell = &cells[Column(column)];
            column += 1;
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let width = match cell.c {
                '\t' => {
                    // It leaves blanks up to the next tab stop.
                    let stop = (column - 1 + TAB) / TAB * TAB;
                    let blanks = (column..stop.min(end)).take_while(|c| cells[Column(*c)].c == ' ');
                    let skipped = blanks.count();
                    column += skipped;
                    1 + skipped
                },
                c if c.is_ascii() => 1,
                c => c.width().unwrap_or(1).max(1),
            };
            styled.line.push(cell.c, width);
            for c in cell.zerowidth().into_iter().flatten() {
                styled.line.push(*c, 0);
            }
            let Some(palette) = palette else { continue };
            // Hardly anything changes from one cell to the next.
            let look = (cell.fg, cell.bg, cell.flags);
            let end = styled.line.text().len() as u32;
            match styled.runs.last_mut() {
                Some(run) if last_look == Some(look) => run.0 = end,
                _ => {
                    let style = palette.style(terminal, cell.fg, cell.bg, cell.flags);
                    match styled.runs.last_mut() {
                        Some(run) if run.1 == style => run.0 = end,
                        _ => styled.runs.push((end, style)),
                    }
                    last_look = Some(look);
                },
            }
        }
        row += 1i32;
        if !wraps || row > lines.end {
            return (styled, row);
        }
        styled.breaks.push(styled.line.width() as u32);
    }
}

/// Where the output of a block is, `None` without any in the primary grid.
fn output<T>(terminal: &Term<T>, block: BlockId) -> Option<(BlockLines, GridLine)> {
    if terminal.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let lines = terminal.block_lines(block)?;
    Some((lines, lines.output?))
}

/// Whether names in columns are what a command prints. They line up as well.
fn lists_names(command: &str) -> bool {
    let word = command_word(command).map(|range| &command[range]);
    let name = word.map(|word| word.rsplit('/').next().unwrap_or(word));
    matches!(name, Some("ls" | "gls" | "dir" | "vdir" | "eza" | "exa" | "lsd"))
}

/// The tables at the start of the output of a block.
pub fn sample<T>(terminal: &Term<T>, block: BlockId) -> Vec<Table> {
    let known = terminal.block(block);
    let commands = known.iter().flat_map(|block| [&block.command, &block.alias]);
    if commands.flatten().any(|command| lists_names(command)) {
        return Vec::new();
    }
    let Some((lines, output)) = output(terminal, block) else { return Vec::new() };
    let mut sample = Vec::new();
    let mut row = output;
    while row <= lines.end && sample.len() < SAMPLE {
        let (line, next) = read_line(terminal, None, &lines, output, row);
        sample.push(line.line);
        row = next;
    }
    table::find(&sample)
}

/// What [`sample`] depends on, to not do it again for the same.
pub fn sample_key<T>(terminal: &Term<T>, block: BlockId) -> Option<(usize, usize, bool)> {
    let (lines, output) = output(terminal, block)?;
    let rows = ((lines.end - output).0.max(0) as usize).min(SAMPLE);
    Some((rows, terminal.columns(), lines.truncated))
}

/// Text of a row of the output, to tell whether something is still there.
pub fn row_text<T>(terminal: &Term<T>, block: BlockId, row: usize) -> Option<(GridLine, String)> {
    let (lines, output) = output(terminal, block)?;
    let line = output + i32::try_from(row).ok()?;
    (line <= lines.end).then_some(())?;
    let (styled, _) = read_line(terminal, None, &lines, output, line);
    Some((line, styled.line.text().to_owned()))
}

/// Row of the output of a block that a line of the grid is.
pub fn row_at<T>(terminal: &Term<T>, block: BlockId, line: GridLine) -> Option<usize> {
    let (lines, output) = output(terminal, block)?;
    (output..=lines.end).contains(&line).then(|| (line - output).0 as usize)
}

/// Follows the output of a block.
///
/// Rows in the scrollback do not change anymore, so only what is on the screen is read again.
pub struct Reader {
    block: BlockId,
    pub lines: Vec<OutputLine>,
    /// Lines that do not change anymore.
    stable: usize,
    /// Columns of the terminal the lines were read with.
    columns: usize,
    progress: Progress,
    /// The start of the output left the scrollback while it was read, so there is nothing to tell new
    /// rows from old ones by.
    pub is_frozen: bool,
    /// There are more lines than are read.
    pub is_cut: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Progress {
    /// There is more to read.
    Behind,
    /// Everything that was printed so far is there.
    UpToDate,
    /// Nothing will change.
    Done,
}

/// What [`Reader::update`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    None,
    /// The lines from this one on are others.
    From(usize),
    /// The output is not there anymore.
    Gone,
}

impl Reader {
    pub fn new(block: BlockId) -> Self {
        Self {
            block,
            lines: Vec::new(),
            stable: 0,
            columns: 0,
            progress: Progress::Behind,
            is_frozen: false,
            is_cut: false,
        }
    }

    /// Whether it needs to be called again without anything happening.
    pub fn is_behind(&self) -> bool {
        self.progress == Progress::Behind
    }

    /// Read what is new, for a limited time.
    pub fn update<T>(&mut self, terminal: &Term<T>, palette: &Palette<'_>) -> Change {
        let Some(state) = terminal.block(self.block).map(|block| block.state) else {
            return Change::Gone;
        };
        if terminal.mode().contains(TermMode::ALT_SCREEN) {
            return Change::Gone;
        }
        let is_resized = self.columns != terminal.columns() && !self.is_frozen;
        if self.progress == Progress::Done && !is_resized {
            return Change::None;
        }
        let Some((lines, output)) = output(terminal, self.block) else { return Change::Gone };
        // Without its start, rows are not where they were. What was read stays as it is. The start is
        // also said to be missing after a program cleared the screen, when it is still in place.
        let is_gone = |first: &OutputLine| {
            read_line(terminal, None, &lines, output, output).0.line != first.line
        };
        if lines.truncated && !is_resized && self.lines.first().is_some_and(is_gone) {
            (self.is_frozen, self.progress) = (true, Progress::Done);
            return Change::None;
        }
        let mut old = std::mem::take(&mut self.lines);
        if is_resized {
            self.columns = terminal.columns();
            self.stable = 0;
        }
        let stable = self.stable.min(old.len());
        // Where the lines that are kept end.
        let mut row = match old.get(stable) {
            Some(line) => output + line.row as i32,
            None if stable == 0 => output,
            None => {
                let last = &old[stable - 1];
                output + (last.row + last.breaks.len() + 1) as i32
            },
        };
        let replaced = old.split_off(stable);
        self.lines = old;
        if row > lines.end + 1 {
            // The screen was cleared.
            self.lines.clear();
            row = output;
        }
        let first = self.lines.len();
        let start = Instant::now();
        self.progress = Progress::UpToDate;
        while row <= lines.end {
            if self.lines.len() >= MAX_LINES {
                self.is_cut = true;
                self.progress = Progress::Done;
                break;
            }
            if self.lines.len() % 64 == 63 && start.elapsed() > BUDGET {
                self.progress = Progress::Behind;
                break;
            }
            let (line, next) = read_line(terminal, Some(palette), &lines, output, row);
            self.lines.push(OutputLine(Arc::new(line)));
            row = next;
            if next <= GridLine(0) {
                self.stable = self.lines.len();
            }
        }
        // The last one may have been cut off in the middle of it.
        self.stable = match self.progress {
            Progress::Behind => self.lines.len(),
            _ => self.stable.min(self.lines.len().saturating_sub(1)),
        };
        let is_over = !matches!(state, BlockState::Running | BlockState::Scope);
        if self.progress == Progress::UpToDate && is_over {
            self.progress = Progress::Done;
        }

        let read = &self.lines[first..];
        if read == replaced && first == stable {
            return Change::None;
        }
        let same = read.iter().zip(&replaced).take_while(|(new, old)| new == old).count();
        Change::From(first + same)
    }
}
