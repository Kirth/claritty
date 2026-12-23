//! Claritty: command blocks reported through shell integration.
//!
//! The shell marks prompts and commands with `OSC 133` and announces its working directory with
//! `OSC 7` (see [`claritty_core`] for the wire format). From those the terminal tracks command
//! blocks: the prompt, the command line, its output and its exit status.
//!
//! Where a block sits in the grid is stored in the grid itself, as a [`RowMark`] on the cell the
//! prompt starts at and on the cell the output starts at. The marks move with the content through
//! scrolling and reflow, so line positions are always derived from the grid rather than stored.
//! A block extends up to the next mark of another block. The grid remembers which block the
//! topmost rows continue once its marks were evicted, and repeats marks in the history, so that
//! finding the block of a row never takes a walk through all of its output. Blocks without any
//! rows left are pruned.
//!
//! # Cost of queries
//!
//! [`Term::visible_blocks`], [`Term::block_at`] and [`Term::row_marks`] are bounded by the number
//! of rows on the screen (or asked for) plus a constant, so they can be used for every frame. So
//! are the lookups by id. [`Term::block_lines`], [`Term::block_output_text`],
//! [`Term::prev_prompt`] and [`Term::next_prompt`] may walk the whole history and are meant for
//! user actions.
//!
//! All line based queries refer to the primary screen; blocks never live on the alternate screen.

use std::cmp::{max, min};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use claritty_core::{
    BlockId, BlockState, CommandRecord, RowKind, ShellMark, WorkingDirectory, parse_shell_mark,
    parse_working_directory,
};
use log::debug;

use crate::event::{Event, EventListener};
use crate::grid::{Dimensions, Grid, RowMark};
use crate::index::{Column, Line, Point};
use crate::term::capture::Capture;
use crate::term::cell::{Cell, Flags, LineLength};
use crate::term::{Term, TermMode};

/// Longest command line kept, in bytes.
pub const MAX_COMMAND_BYTES: usize = 32 * 1024;

/// Most blocks kept at once.
const MAX_BLOCKS: usize = 10_000;

/// Most bytes of text (commands, paths, hosts) kept across all blocks.
const MAX_BLOCK_TEXT_BYTES: usize = 8 * 1024 * 1024;

/// Number of blocks below which no sweep for evicted blocks is done.
const MIN_PRUNE_THRESHOLD: usize = 64;

/// Longest working directory path accepted from `OSC 7`, in bytes.
const MAX_PATH_BYTES: usize = 4096;

/// Longest host name accepted from `OSC 7`, in bytes.
const MAX_HOST_BYTES: usize = 255;

/// Most rows searched for the prompt when reading back a command line.
const MAX_COMMAND_ROWS: usize = 10_000;

/// New blocks are only checked for evicted ones once there is one per this many rows, to keep the
/// cost of these sweeps in proportion to the marks causing them.
const ROWS_PER_BLOCK: usize = 16;

/// A command block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Identifier, unique for the lifetime of the terminal.
    pub id: BlockId,

    /// Whether the prompt is showing, the command is running or it finished.
    pub state: BlockState,

    /// Command line, once the command was started.
    pub command: Option<String>,

    /// Working directory, as last reported when the prompt or the command started.
    pub cwd: Option<PathBuf>,

    /// Host the shell reported along with the working directory.
    pub host: Option<String>,

    /// Exit status, once finished and when the shell reported one.
    pub exit_code: Option<i32>,

    /// Wall clock time at which the command started.
    pub started_at: Option<SystemTime>,

    /// How long the command ran, once finished.
    pub duration: Option<Duration>,
}

impl Block {
    fn new(id: BlockId, working_directory: Option<&WorkingDirectory>) -> Self {
        Self {
            id,
            state: BlockState::Prompt,
            command: None,
            cwd: working_directory.map(|wd| wd.path.clone()),
            host: working_directory.and_then(|wd| wd.host.clone()),
            exit_code: None,
            started_at: None,
            duration: None,
        }
    }

    /// Bytes of text held by this block, for the memory budget.
    fn text_bytes(&self) -> usize {
        self.command.as_ref().map_or(0, String::len)
            + self.cwd.as_ref().map_or(0, |cwd| cwd.as_os_str().len())
            + self.host.as_ref().map_or(0, String::len)
    }
}

/// Lines of a block in the primary grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockLines {
    /// First line of the block that is left in the grid.
    pub start: Line,

    /// First line of the prompt, `None` if the shell did not mark one or it was evicted. If the
    /// shell drew the prompt several times this is the last one, below `start`.
    pub prompt: Option<Line>,

    /// First line of the output that is left in the grid, `None` if there is no output.
    pub output: Option<Line>,

    /// Last line of the block.
    pub end: Line,

    /// Column on the `end` line at which the next block starts, when they share that line. This
    /// happens when the output does not end with a line feed.
    pub end_column: Option<Column>,

    /// Whether the start of the block was evicted from the scrollback history.
    pub truncated: bool,
}

/// Part of a block within a range of lines, see [`Term::visible_blocks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibleBlock {
    pub id: BlockId,

    /// First line within the range that belongs to the block.
    pub first: Line,

    /// Last line within the range that belongs to the block. The next block may start on the
    /// same line.
    pub last: Line,

    /// Line the prompt starts on, if within the range.
    pub prompt: Option<Line>,

    /// Line the output starts on, if within the range.
    pub output: Option<Line>,
}

/// Where a block sits in the grid.
struct Extent {
    start: Point,
    prompt: Option<Line>,
    output: Option<Point>,

    /// First cell behind the block.
    end: Point,
    truncated: bool,
}

/// The block whose prompt is showing or whose command is running.
#[derive(Debug)]
struct Active {
    id: BlockId,

    /// Start of the user's input (`B`), as rows below the prompt line and column.
    input_start: Option<(usize, Column)>,

    /// Whether the mark of the prompt was cleared off the screen.
    prompt_erased: bool,

    /// When the command started (`C`).
    started: Option<Instant>,
}

/// Command blocks of a terminal.
#[derive(Debug)]
pub struct Blocks {
    /// Known blocks, ordered by id.
    blocks: VecDeque<Block>,
    next_id: u64,
    active: Option<Active>,
    last_finished: Option<BlockId>,
    working_directory: Option<WorkingDirectory>,

    /// Output capture of the running command.
    pub(super) capture: Option<Capture>,
    capture_limit: usize,

    /// Number of blocks above which the next new block triggers a sweep for evicted blocks.
    prune_threshold: usize,

    /// Bytes of text held by all blocks.
    text_bytes: usize,
}

impl Blocks {
    pub(super) fn new(capture_limit: usize) -> Self {
        Self {
            blocks: VecDeque::new(),
            next_id: 0,
            active: None,
            last_finished: None,
            working_directory: None,
            capture: None,
            capture_limit,
            prune_threshold: MIN_PRUNE_THRESHOLD,
            text_bytes: 0,
        }
    }

    /// Change the capture limit, taking effect with the next command.
    pub(super) fn set_capture_limit(&mut self, capture_limit: usize) {
        self.capture_limit = capture_limit;
    }

    /// Look up a block.
    pub fn get(&self, id: BlockId) -> Option<&Block> {
        let index = self.index(id)?;
        self.blocks.get(index)
    }

    /// All known blocks, oldest first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Block> + ExactSizeIterator {
        self.blocks.iter()
    }

    /// Number of known blocks.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether no blocks are known.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// The block whose prompt is showing or whose command is running.
    pub fn active(&self) -> Option<&Block> {
        self.get(self.active.as_ref()?.id)
    }

    /// The most recently finished block, while it is still known.
    pub fn last_finished(&self) -> Option<&Block> {
        self.get(self.last_finished?)
    }

    /// Working directory and host as last reported by the shell.
    pub fn working_directory(&self) -> Option<&WorkingDirectory> {
        self.working_directory.as_ref()
    }

    fn index(&self, id: BlockId) -> Option<usize> {
        self.blocks.binary_search_by_key(&id, |block| block.id).ok()
    }

    fn get_mut(&mut self, id: BlockId) -> Option<&mut Block> {
        let index = self.index(id)?;
        self.blocks.get_mut(index)
    }

    fn active_state(&self) -> Option<BlockState> {
        self.active().map(|block| block.state)
    }

    /// Create a new block and make it the active one.
    fn create(&mut self) -> BlockId {
        let id = BlockId(self.next_id);
        self.next_id += 1;

        let block = Block::new(id, self.working_directory.as_ref());
        self.text_bytes += block.text_bytes();
        self.blocks.push_back(block);
        self.active = Some(Active { id, input_start: None, prompt_erased: false, started: None });

        id
    }

    /// Keep only blocks in `live` (sorted) and the active block.
    fn retain_live(&mut self, live: &[BlockId], rows: usize) {
        let active = self.active.as_ref().map(|active| active.id);
        self.blocks
            .retain(|block| Some(block.id) == active || live.binary_search(&block.id).is_ok());
        self.text_bytes = self.blocks.iter().map(Block::text_bytes).sum();
        self.prune_threshold =
            max(self.blocks.len() * 2, MIN_PRUNE_THRESHOLD).max(rows / ROWS_PER_BLOCK);
    }

    /// Drop the oldest blocks while over the memory limits.
    fn enforce_limits(&mut self) {
        while self.blocks.len() > 1
            && (self.blocks.len() > MAX_BLOCKS || self.text_bytes > MAX_BLOCK_TEXT_BYTES)
        {
            if let Some(block) = self.blocks.pop_front() {
                self.text_bytes -= block.text_bytes();
            }
        }
    }
}

impl<T> Term<T> {
    /// Command blocks reported by the shell.
    pub fn blocks(&self) -> &Blocks {
        &self.blocks
    }

    /// Look up a command block.
    pub fn block(&self, id: BlockId) -> Option<&Block> {
        self.blocks.get(id)
    }

    /// Working directory and host as last reported by the shell with `OSC 7`.
    pub fn working_directory(&self) -> Option<&WorkingDirectory> {
        self.blocks.working_directory()
    }

    /// The most recently finished block, while it is still known.
    pub fn last_finished_block(&self) -> Option<BlockId> {
        self.blocks.last_finished().map(|block| block.id)
    }

    /// Where prompts and outputs start within `start..=end` of the primary grid, top to bottom.
    ///
    /// A line has two marks when the output of a block ends on the line the next prompt starts
    /// on. The rows above the first mark belong to [`Self::block_at`] of `start`. The cost is
    /// proportional to the number of lines.
    pub fn row_marks(&self, start: Line, end: Line) -> impl Iterator<Item = (Line, RowMark)> + '_ {
        let grid = self.primary_grid();
        let start = max(start, grid.topmost_line());
        let end = min(end, grid.bottommost_line());
        (start.0..=end.0)
            .map(Line)
            .flat_map(|line| grid[line].marks().iter().map(move |mark| (line, mark)))
            .filter(|(_, mark)| !mark.continued)
    }

    /// The block a line of the primary grid belongs to.
    ///
    /// When the output of a block ends on the line the next prompt starts on, this is the block
    /// of the prompt. Lines printed after a finished block without a new prompt following (the
    /// shell stopped reporting) count as part of that block.
    ///
    /// The cost is bounded by the size of the screen.
    pub fn block_at(&self, line: Line) -> Option<BlockId> {
        let grid = self.primary_grid();
        if line < grid.topmost_line() || line > grid.bottommost_line() {
            return None;
        }

        self.blocks.get(grid.owner(line)?.block).map(|block| block.id)
    }

    /// Blocks within `start..=end` of the primary grid, top to bottom, for drawing them.
    ///
    /// Blank lines below the cursor are not part of any block. The cost is proportional to the
    /// number of lines, plus the bounded cost of finding the block at the top.
    pub fn visible_blocks(&self, start: Line, end: Line) -> Vec<VisibleBlock> {
        let grid = self.primary_grid();
        let start = max(start, grid.topmost_line());
        let end = min(end, grid.bottommost_line());

        let mut visible: Vec<VisibleBlock> = Vec::new();
        if start > end {
            return visible;
        }

        // The block at the top continues from above, unless one starts on the very first cell.
        let above = grid.owner(start - 1).or_else(|| {
            // At the top of the grid this is the block cut off by eviction.
            grid.marks_up(start, 0).last().map(|(_, mark)| mark).filter(|mark| mark.continued)
        });
        if let Some(mark) = above {
            let (prompt, output) = (None, None);
            visible.push(VisibleBlock { id: mark.block, first: start, last: end, prompt, output });
        }

        let mut last_mark = Point::new(start, Column(0));
        for (line, mark) in self.row_marks(start, end) {
            last_mark = Point::new(line, mark.column);
            if visible.last().is_none_or(|block| block.id != mark.block) {
                // The previous block ends in front of this mark.
                if let Some(previous) = visible.last_mut() {
                    previous.last = if mark.column > 0 { line } else { line - 1 };
                    if previous.last < previous.first {
                        visible.pop();
                    }
                }
                let (prompt, output) = (None, None);
                visible.push(VisibleBlock {
                    id: mark.block,
                    first: line,
                    last: end,
                    prompt,
                    output,
                });
            }

            if let Some(block) = visible.last_mut() {
                match mark.kind {
                    RowKind::Prompt => block.prompt = Some(line),
                    RowKind::Output => block.output = Some(line),
                }
            }
        }

        // The last one ends at the cursor, if that is in the range.
        if let Some(block) = visible.last_mut() {
            let cursor_end = self.content_end(block.id, last_mark);
            let last = if cursor_end.column > 0 { cursor_end.line } else { cursor_end.line - 1 };
            block.last = max(min(block.last, last), last_mark.line);
            if last < block.first && block.prompt.is_none() {
                visible.pop();
            }
        }

        visible.retain(|block| self.blocks.get(block.id).is_some());
        visible
    }

    /// Lines of a block in the primary grid, `None` if it has none left.
    ///
    /// This may walk the whole history.
    pub fn block_lines(&self, id: BlockId) -> Option<BlockLines> {
        let extent = self.block_extent(id)?;
        if extent.end <= extent.start {
            return None;
        }

        // The next block only shares the line when there is something in front of it.
        let shared = extent.end.column > 0;
        let end = if shared { extent.end.line } else { extent.end.line - 1 };
        let next_starts =
            shared && self.row_marks(end, end).any(|(_, mark)| mark.column == extent.end.column);

        Some(BlockLines {
            start: extent.start.line,
            prompt: extent.prompt,
            output: extent.output.filter(|output| *output < extent.end).map(|output| output.line),
            end,
            end_column: next_starts.then_some(extent.end.column),
            truncated: extent.truncated,
        })
    }

    /// Where a block sits in the primary grid, `None` if none of its marks are left.
    fn block_extent(&self, id: BlockId) -> Option<Extent> {
        self.blocks.get(id)?;
        let grid = self.primary_grid();

        let mut prompt = None;
        let mut output = None;
        let mut first: Option<(Point, bool)> = None;
        let mut last = None;
        let mut next = None;
        for (line, mark) in grid.marks_up(grid.bottommost_line(), usize::MAX) {
            let point = Point::new(line, mark.column);
            if mark.block != id {
                if first.is_some() {
                    break;
                }
                next = Some(point);
                continue;
            }

            last.get_or_insert(point);
            // A cursor moved left can put the output in front of the prompt on the same row.
            let start = first.map_or(point, |(first, _)| min(first, point));
            first = Some((start, mark.continued));
            match mark.kind {
                // The prompt may have been drawn several times, the last one counts.
                RowKind::Prompt if !mark.continued => prompt = prompt.or(Some(line)),
                RowKind::Prompt => (),
                RowKind::Output => output = Some(point),
            }
        }

        let (start, truncated) = first?;
        let end = next.unwrap_or_else(|| self.content_end(id, last.unwrap_or(start)));
        Some(Extent { start, prompt, output, end, truncated })
    }

    /// First cell behind the last block in the grid, whose last mark is at `last_mark`.
    fn content_end(&self, id: BlockId, last_mark: Point) -> Point {
        let grid = self.primary_grid();
        let mut cursor = grid.cursor.point;
        cursor.column += usize::from(grid.cursor.input_needs_wrap);
        let in_progress = self.blocks.active.as_ref().is_some_and(|active| active.id == id);

        if cursor < last_mark {
            // The cursor was moved up, so it says nothing about the end.
            Point::new(grid.bottommost_line() + 1, Column(0))
        } else if in_progress {
            Point::new(cursor.line + 1, Column(0))
        } else {
            // The cursor sits where the next prompt will be drawn.
            cursor
        }
    }

    /// Start of the block before the one containing `line`, or of the one containing it when
    /// `line` is below its start.
    ///
    /// Prompts that never ran a command are skipped. This may walk the whole history.
    pub fn prev_prompt(&self, line: Line) -> Option<Line> {
        let grid = self.primary_grid();
        let line = min(line, grid.bottommost_line());
        if line <= grid.topmost_line() {
            return None;
        }

        // Skip earlier drawings of the prompt when starting from one.
        let current = grid[line].marks().get(RowKind::Prompt).map(|mark| mark.block);

        let mut marks = grid
            .marks_up(line - 1, usize::MAX)
            .skip_while(|(_, mark)| Some(mark.block) == current)
            .skip_while(|(_, mark)| !self.is_jump_target(*mark))
            .peekable();
        let (mut start, first) = *marks.peek()?;
        for (line, mark) in marks.take_while(|(_, mark)| mark.block == first.block) {
            start = line;
            if mark.kind == RowKind::Prompt && !mark.continued {
                break;
            }
        }
        Some(start)
    }

    /// Start of the first block below `line`.
    ///
    /// Prompts that never ran a command are skipped. This may walk the whole history.
    pub fn next_prompt(&self, line: Line) -> Option<Line> {
        let grid = self.primary_grid();
        let line = max(line, grid.topmost_line() - 1);

        let mut previous = grid.owner(line).map(|mark| mark.block);
        let mut marks = self.row_marks(line + 1, grid.bottommost_line());
        let (mut start, first) = marks.find(|(_, mark)| {
            previous.replace(mark.block) != Some(mark.block) && self.is_jump_target(*mark)
        })?;

        // When the prompt was drawn several times, go to the last one.
        for (line, _) in
            marks.take_while(|(_, mark)| mark.block == first.block && mark.kind == RowKind::Prompt)
        {
            start = line;
        }
        Some(start)
    }

    fn is_jump_target(&self, mark: RowMark) -> bool {
        self.blocks.get(mark.block).is_some_and(|block| block.state != BlockState::Abandoned)
    }

    /// Output of a block as currently shown in the primary grid.
    ///
    /// `None` if the block has no lines left in the grid or never ran a command. When the start
    /// of the output was evicted, see [`BlockLines::truncated`], this is the rest of it. This may
    /// walk the whole history.
    pub fn block_output_text(&self, id: BlockId) -> Option<String> {
        if matches!(self.blocks.get(id)?.state, BlockState::Prompt | BlockState::Abandoned) {
            return None;
        }

        let extent = self.block_extent(id)?;
        let (start, mut end) = (extent.output?, extent.end);

        // Leave out zsh's mark for output without a trailing line feed: an inverse `%` or `#`
        // whose padding wraps onto the row of the next prompt.
        let grid = self.primary_grid();
        if end.column == 0 && end.line > start.line {
            let row: &crate::grid::Row<Cell> = &grid[end.line - 1];
            let last = (0..grid.columns()).rev().map(Column).find(|&column| row[column].c != ' ');
            let is_mark = |column: Column| {
                matches!(row[column].c, '%' | '#') && row[column].flags.contains(Flags::INVERSE)
            };
            if row[grid.last_column()].flags.contains(Flags::WRAPLINE) {
                if let Some(column) = last.filter(|&column| is_mark(column)) {
                    end = Point::new(end.line - 1, column);
                }
            }
        }

        let mut text = self.grid_text(grid, start, end);
        let trimmed = text.trim_end_matches(['\n', ' ']).len();
        text.truncate(trimmed);
        Some(text)
    }

    /// Whether nothing was typed yet at the prompt that is showing.
    ///
    /// `None` when there is no way to tell: no prompt is showing, the shell did not mark where
    /// the input starts, or there is text behind a cursor that sits at that start. A right prompt
    /// (`RPROMPT` in zsh) is recognised by its position and does not count as input.
    ///
    /// The cost is bounded by the size of the screen.
    pub fn prompt_input_is_empty(&self) -> Option<bool> {
        /// Fewest blank cells in front of a right prompt, and most behind it.
        const RIGHT_PROMPT_GAP: usize = 8;
        const RIGHT_PROMPT_INDENT: usize = 1;

        let active = self.blocks.active.as_ref()?;
        if self.mode.contains(TermMode::ALT_SCREEN)
            || self.blocks.active_state() != Some(BlockState::Prompt)
        {
            return None;
        }

        let grid = &self.grid;
        let (rows, column) = active.input_start?;
        let start = Point::new(prompt_line(grid, active.id, self.screen_lines())? + rows, column);
        let mut cursor = grid.cursor.point;
        if grid.cursor.input_needs_wrap {
            cursor = Point::new(cursor.line + 1, Column(0));
        }
        if cursor != start {
            return Some(false);
        }

        // The cursor may have been moved back to the start of the input.
        for line in (start.line.0..=grid.bottommost_line().0).map(Line) {
            let row = &grid[line];
            let first = if line == start.line { start.column.0 } else { 0 };
            let is_text = |column: &usize| row[Column(*column)].c != ' ';
            let Some(text_start) = (first..grid.columns()).find(is_text) else { continue };
            let text_end = (first..grid.columns()).rfind(is_text).unwrap_or(text_start);

            let is_right_prompt = line == start.line
                && text_start - first >= RIGHT_PROMPT_GAP
                && text_end + RIGHT_PROMPT_INDENT >= grid.last_column().0
                && !row[grid.last_column()].flags.contains(Flags::WRAPLINE);
            if !is_right_prompt {
                return None;
            }
        }
        Some(true)
    }

    /// The primary grid, which is where blocks live.
    pub(super) fn primary_grid(&self) -> &Grid<Cell> {
        if self.mode.contains(TermMode::ALT_SCREEN) { &self.inactive_grid } else { &self.grid }
    }

    fn primary_grid_mut(&mut self) -> &mut Grid<Cell> {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            &mut self.inactive_grid
        } else {
            &mut self.grid
        }
    }

    /// Text of `grid` from `start` up to but excluding `end`, with trailing blanks removed from lines.
    fn grid_text(&self, grid: &Grid<Cell>, start: Point, end: Point) -> String {
        let mut text = String::new();
        if end <= start {
            return text;
        }

        // Make the end inclusive.
        let end = if end.column > 0 {
            Point::new(end.line, end.column - 1)
        } else {
            Point::new(end.line - 1, grid.last_column())
        };

        let start_line = max(start.line, grid.topmost_line());
        let end_line = min(end.line, grid.bottommost_line());
        for line in (start_line.0..=end_line.0).map(Line) {
            let row = &grid[line];
            let first = if line == start.line { start.column } else { Column(0) };
            let last = if line == end.line { end.column } else { grid.last_column() };
            let length = min(row.line_length(), last + 1);

            let mut tab_mode = false;
            for column in (first.0..length.0).map(Column) {
                let cell = &row[column];

                // Skip the cells a tab moved over, like selection does.
                if tab_mode {
                    if (column.0 < self.tabs.tabs.len() && self.tabs[column]) || cell.c != ' ' {
                        tab_mode = false;
                    } else {
                        continue;
                    }
                }
                if cell.c == '\t' {
                    tab_mode = true;
                }

                if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    text.push(cell.c);
                    for c in cell.zerowidth().into_iter().flatten() {
                        text.push(*c);
                    }
                }
            }

            let wrapped = row[grid.last_column()].flags.contains(Flags::WRAPLINE);
            if line != end_line && !wrapped {
                let trimmed = text.trim_end_matches(' ').len();
                text.truncate(trimmed);
                text.push('\n');
            }
        }

        let trimmed = text.trim_end_matches(' ').len();
        text.truncate(trimmed);
        text
    }

    /// Drop blocks that have no rows left in the grid.
    pub(super) fn sweep_blocks(&mut self) {
        let grid = self.primary_grid();
        let rows = grid.total_lines();
        let mut live: Vec<BlockId> =
            grid.marks_up(grid.bottommost_line(), usize::MAX).map(|(_, mark)| mark.block).collect();
        live.sort_unstable();
        live.dedup();

        self.blocks.retain_live(&live, rows);
    }

    /// Account for marks of the active block that were just cleared off the primary screen.
    ///
    /// What a running command prints from here on still belongs to it, so its output continues at
    /// `line`.
    #[inline]
    pub(super) fn restore_erased_marks(&mut self, line: Line) {
        if self.primary_grid().has_erased() {
            self.restore_active_mark(line);
        }
    }

    #[cold]
    fn restore_active_mark(&mut self, line: Line) {
        let erased = self.primary_grid_mut().take_erased();
        let state = self.blocks.active_state();
        let Some(active) = &mut self.blocks.active else { return };
        let block = active.id;

        let is_active = |kind| erased.get(kind).is_some_and(|mark| mark.block == block);
        if state == Some(BlockState::Prompt) && is_active(RowKind::Prompt) {
            active.prompt_erased = true;
            active.input_start = None;
        } else if state == Some(BlockState::Running) && is_active(RowKind::Output) {
            let grid = self.primary_grid_mut();
            let cursor = grid.cursor.point;
            let shared = line == cursor.line && !grid[line].marks().is_empty();
            let column = if shared { cursor.column } else { Column(0) };
            let kind = RowKind::Output;
            grid.set_mark(line, RowMark { block, kind, column, continued: false });
        }
    }

    /// Replace the start of the input by a mark that reflow will move along with its cell.
    ///
    /// Returns whether there is one, for [`Self::finish_input_reflow`].
    pub(super) fn begin_input_reflow(&mut self) -> bool {
        let Some(active) = &mut self.blocks.active else { return false };
        let (id, Some((rows, column))) = (active.id, active.input_start.take()) else {
            return false;
        };

        let grid = self.primary_grid_mut();
        let Some(prompt) = prompt_line(grid, id, MAX_COMMAND_ROWS) else { return false };
        let line = prompt + rows;

        // The output of the previous block may start on this very row. That mark is more
        // important than reading back the command.
        if line > grid.bottommost_line() || grid[line].marks().get(RowKind::Output).is_some() {
            return false;
        }

        let kind = RowKind::Output;
        grid.set_mark(line, RowMark { block: id, kind, column, continued: false });
        true
    }

    /// Restore the start of the input after reflow.
    pub(super) fn finish_input_reflow(&mut self) {
        let Some(id) = self.blocks.active.as_ref().map(|active| active.id) else { return };

        let grid = self.primary_grid_mut();
        let input = grid
            .marks_up(grid.bottommost_line(), usize::MAX)
            .take_while(|(_, mark)| mark.block == id)
            .find(|(_, mark)| mark.kind == RowKind::Output && !mark.continued);
        let Some((line, mark)) = input else { return };
        grid[line].marks_mut().remove(RowKind::Output);

        let prompt = prompt_line(grid, id, usize::MAX);
        if let (Some(active), Some(prompt)) = (&mut self.blocks.active, prompt) {
            active.input_start = Some(((line - prompt).0 as usize, mark.column));
        }
    }
}

impl<T: EventListener> Term<T> {
    /// Handle `OSC 7`.
    pub(super) fn handle_working_directory(&mut self, params: &[&[u8]]) {
        let Some(working_directory) = parse_working_directory(params) else {
            debug!("Ignoring invalid working directory");
            return;
        };

        let too_long = working_directory.path.as_os_str().len() > MAX_PATH_BYTES
            || working_directory.host.as_ref().is_some_and(|host| host.len() > MAX_HOST_BYTES);
        if too_long {
            debug!("Ignoring overlong working directory");
            return;
        }

        // A prompt that is showing moves along; a running command keeps where it started.
        if let Some(id) = self.blocks.active.as_ref().map(|active| active.id) {
            if let Some(block) = self.blocks.get_mut(id) {
                if block.state == BlockState::Prompt {
                    let old_bytes = block.text_bytes();
                    block.cwd = Some(working_directory.path.clone());
                    block.host.clone_from(&working_directory.host);
                    let new_bytes = block.text_bytes();
                    self.blocks.text_bytes = self.blocks.text_bytes - old_bytes + new_bytes;
                }
            }
        }

        self.blocks.working_directory = Some(working_directory);
    }

    /// Handle `OSC 133`.
    pub(super) fn handle_semantic_prompt(&mut self, params: &[&[u8]]) {
        let Some(mark) = parse_shell_mark(params) else {
            debug!("Ignoring unknown semantic prompt mark");
            return;
        };

        // Blocks live on the primary screen only, but a command may end while a program still
        // shows the alternate screen.
        let alt_screen = self.mode.contains(TermMode::ALT_SCREEN);
        match mark {
            ShellMark::CommandEnd { exit_code } => self.command_end(exit_code),
            _ if alt_screen => debug!("Ignoring semantic prompt mark on the alternate screen"),
            ShellMark::PromptStart => self.prompt_start(),
            ShellMark::InputStart => self.input_start(),
            ShellMark::OutputStart { command } => self.output_start(command),
        }
    }

    /// `OSC 133 ; A`: a prompt starts at the cursor.
    fn prompt_start(&mut self) {
        match self.blocks.active_state() {
            Some(BlockState::Prompt) => {
                // Marks are part of the prompt, so the shell repeats them whenever it draws the
                // prompt again, possibly on another row. Earlier drawings keep their mark, they
                // are not output of the previous command.
                let Some(active) = &mut self.blocks.active else { return };
                let block = active.id;
                active.input_start = None;
                active.prompt_erased = false;
                self.mark_cursor(block, RowKind::Prompt);
                return;
            },
            // The command ended without the shell telling us.
            Some(BlockState::Running) => self.finish_active(None),
            _ => self.blocks.active = None,
        }

        let id = self.create_block();
        self.mark_cursor(id, RowKind::Prompt);
    }

    /// `OSC 133 ; B`: the user's input starts at the cursor.
    fn input_start(&mut self) {
        if self.blocks.active_state() != Some(BlockState::Prompt) {
            self.prompt_start();

            // The prompt is what is in front of the cursor, unless that is the previous output.
            let line = self.grid.cursor.point.line;
            let marks = self.grid[line].marks_mut();
            if let (None, Some(mark)) = (marks.get(RowKind::Output), marks.get(RowKind::Prompt)) {
                marks.set(RowMark { column: Column(0), ..mark });
            }
        }

        let mut cursor = self.grid.cursor.point;
        if self.grid.cursor.input_needs_wrap {
            cursor = Point::new(cursor.line + 1, Column(0));
        }

        // A prompt fits the screen, so there is no need to look further than that.
        let screen_lines = self.screen_lines();
        let Some(active) = &mut self.blocks.active else { return };
        active.input_start = if active.prompt_erased {
            None
        } else {
            prompt_line(&self.grid, active.id, screen_lines)
                .map(|line| ((cursor.line - line).0 as usize, cursor.column))
        };
    }

    /// `OSC 133 ; C`: the command was accepted and its output starts at the cursor.
    fn output_start(&mut self, command: Option<String>) {
        match self.blocks.active_state() {
            Some(BlockState::Prompt) => (),
            Some(BlockState::Running) => {
                self.finish_active(None);
                self.create_block();
            },
            _ => {
                self.create_block();
            },
        }

        let Some(id) = self.blocks.active.as_ref().map(|active| active.id) else { return };

        let command = command.or_else(|| self.read_back_command(id));
        // Leading spaces stay: they are how a command is kept out of the history.
        let command = command.map(|command| {
            let command = command.trim_start_matches(['\n', '\r']).trim_end();
            truncate(command, MAX_COMMAND_BYTES)
        });
        let command = command.filter(|command| !command.is_empty());

        self.mark_cursor(id, RowKind::Output);

        let working_directory = self.blocks.working_directory.clone();
        let Some(block) = self.blocks.get_mut(id) else { return };
        let old_bytes = block.text_bytes();
        block.state = BlockState::Running;
        block.command = command;
        if let Some(working_directory) = working_directory {
            block.cwd = Some(working_directory.path);
            block.host = working_directory.host;
        }
        block.started_at = Some(SystemTime::now());
        let new_bytes = block.text_bytes();
        self.blocks.text_bytes = self.blocks.text_bytes - old_bytes + new_bytes;

        if let Some(active) = &mut self.blocks.active {
            active.started = Some(Instant::now());
            active.input_start = None;
        }

        let capture_limit = self.blocks.capture_limit;
        self.blocks.capture = (capture_limit > 0).then(|| {
            let column = self.grid.cursor.point.column.0;
            let column = if self.grid.cursor.input_needs_wrap { column + 1 } else { column };
            Capture::new(capture_limit, column)
        });

        self.blocks.enforce_limits();
    }

    /// `OSC 133 ; D`: the command finished.
    fn command_end(&mut self, exit_code: Option<i32>) {
        match self.blocks.active_state() {
            Some(BlockState::Running) => self.finish_active(exit_code),
            // Nothing ran: an empty command line or an interrupted prompt.
            Some(BlockState::Prompt) => self.abandon_active(),
            _ => self.blocks.active = None,
        }
    }

    /// Create a block, pruning old ones when there are many.
    fn create_block(&mut self) -> BlockId {
        let id = self.blocks.create();

        if self.blocks.len() > self.blocks.prune_threshold {
            self.sweep_blocks();
        }
        self.blocks.enforce_limits();

        id
    }

    /// Finish the running command and report it.
    fn finish_active(&mut self, exit_code: Option<i32>) {
        let Some(active) = self.blocks.active.take() else { return };
        let output = self.blocks.capture.take().map(Capture::finish).unwrap_or_default();
        let duration = active.started.map(|started| started.elapsed()).unwrap_or_default();

        let Some(block) = self.blocks.get_mut(active.id) else { return };
        block.state = BlockState::Finished;
        block.exit_code = exit_code;
        block.duration = Some(duration);

        let record = CommandRecord {
            block: block.id,
            command: block.command.clone().unwrap_or_default(),
            cwd: block.cwd.clone(),
            host: block.host.clone(),
            exit_code,
            started_at: block.started_at.unwrap_or_else(SystemTime::now),
            duration,
            output,
        };

        self.blocks.last_finished = Some(active.id);
        self.event_proxy.send_event(Event::CommandFinished(Arc::new(record)));
    }

    /// The active prompt never ran a command.
    ///
    /// Its rows are still there, so the block is kept to tell them from the previous output.
    fn abandon_active(&mut self) {
        let Some(active) = self.blocks.active.take() else { return };
        if let Some(block) = self.blocks.get_mut(active.id) {
            block.state = BlockState::Abandoned;
        }
    }

    /// Mark the cell at the cursor of the active grid.
    fn mark_cursor(&mut self, block: BlockId, kind: RowKind) {
        let cursor = &self.grid.cursor;
        let line = cursor.point.line;
        let column =
            if cursor.input_needs_wrap { cursor.point.column + 1 } else { cursor.point.column };

        self.grid.set_mark(line, RowMark { block, kind, column, continued: false });
        let columns = self.columns();
        self.damage.damage_line(line.0 as usize, 0, columns - 1);
    }

    /// Read the command line back from the grid, between `B` and the cursor.
    fn read_back_command(&self, id: BlockId) -> Option<String> {
        let (rows, column) = self.blocks.active.as_ref()?.input_start?;

        let cursor = &self.grid.cursor;
        let start = Point::new(prompt_line(&self.grid, id, MAX_COMMAND_ROWS)? + rows, column);
        let end = if cursor.input_needs_wrap {
            Point::new(cursor.point.line, cursor.point.column + 1)
        } else {
            cursor.point
        };

        Some(self.grid_text(&self.grid, start, end))
    }
}

/// Line the prompt of the newest block starts on, looking at `limit` rows above the cursor.
fn prompt_line(grid: &Grid<Cell>, id: BlockId, limit: usize) -> Option<Line> {
    grid.marks_up(grid.cursor.point.line, limit)
        .take_while(|(_, mark)| mark.block == id)
        .find(|(_, mark)| mark.kind == RowKind::Prompt && !mark.continued)
        .map(|(line, _)| line)
}

/// Shorten `text` to at most `max` bytes at a char boundary.
fn truncate(text: &str, max: usize) -> String {
    let mut end = min(max, text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use claritty_core::{CapturedOutput, TRUNCATION_MARKER, percent_encode};

    use crate::term::Config;
    use crate::term::test::TermSize;
    use crate::vte::ansi::Processor;

    const A: &str = "\x1b]133;A\x07";
    const B: &str = "\x1b]133;B\x1b\\";
    const C: &str = "\x1b]133;C\x07";

    /// Event listener keeping finished command records.
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<Arc<CommandRecord>>>>);

    impl Recorder {
        fn records(&self) -> Vec<Arc<CommandRecord>> {
            self.0.lock().unwrap().clone()
        }
    }

    impl EventListener for Recorder {
        fn send_event(&self, event: Event) {
            if let Event::CommandFinished(record) = event {
                self.0.lock().unwrap().push(record);
            }
        }
    }

    struct Harness {
        term: Term<Recorder>,
        parser: Processor,
        recorder: Recorder,
    }

    impl Harness {
        fn new(columns: usize, lines: usize) -> Self {
            Self::with_config(columns, lines, Config::default())
        }

        fn with_config(columns: usize, lines: usize, config: Config) -> Self {
            let recorder = Recorder::default();
            let term = Term::new(config, &TermSize::new(columns, lines), recorder.clone());
            Self { term, parser: Processor::new(), recorder }
        }

        fn feed(&mut self, text: &str) {
            self.parser.advance(&mut self.term, text.as_bytes());
        }

        fn feed_bytes(&mut self, bytes: &[u8]) {
            self.parser.advance(&mut self.term, bytes);
        }

        /// Draw a prompt, as a shell with integration does.
        fn prompt(&mut self) {
            self.feed(&format!("{A}$ {B}"));
        }

        /// Type and run a command, the shell reporting it with `cmdline_url`.
        fn run(&mut self, command: &str, output: &str, exit_code: i32) {
            self.prompt();
            let encoded = percent_encode(command.as_bytes());
            self.feed(&format!("{command}\r\n\x1b]133;C;cmdline_url={encoded}\x07"));
            self.feed(output);
            self.feed(&format!("\x1b]133;D;{exit_code}\x07"));
        }

        fn records(&self) -> Vec<Arc<CommandRecord>> {
            self.recorder.records()
        }

        fn last_record(&self) -> Arc<CommandRecord> {
            self.records().last().cloned().expect("no command record")
        }

        /// Check the indexed queries against a plain walk through the grid.
        fn check_invariants(&self) {
            let grid = self.term.primary_grid();
            let (top, bottom) = (grid.topmost_line(), grid.bottommost_line());
            assert!(!grid.has_erased());
            for line in (top.0..=bottom.0).map(Line) {
                let full = grid.marks_up(line, usize::MAX).next().map(|(_, mark)| mark.block);
                let bounded = grid.owner(line).map(|mark| mark.block);
                assert_eq!(bounded, full, "owner of {line:?}");
                for mark in grid[line].marks().iter() {
                    assert!(mark.column <= grid.columns());
                }
            }

            let visible = self.term.visible_blocks(top, bottom);
            for pair in visible.windows(2) {
                assert!(pair[0].last <= pair[1].first, "{visible:?}");
            }
            for block in &visible {
                assert!(top <= block.first && block.first <= block.last && block.last <= bottom);
                let lines = self.term.block_lines(block.id);
                let text = self.term.block_output_text(block.id);
                assert!(lines.is_some() || text.is_none_or(|text| text.is_empty()));
            }
            for block in self.term.blocks().iter() {
                if let Some(lines) = self.term.block_lines(block.id) {
                    assert!(top <= lines.start && lines.start <= lines.end && lines.end <= bottom);
                }
            }
            for line in (top.0..=bottom.0).step_by(7).map(Line) {
                assert!(self.term.prev_prompt(line).is_none_or(|prompt| prompt < line));
                assert!(self.term.next_prompt(line).is_none_or(|prompt| prompt > line));
            }
        }

        fn row_text(&self, line: i32) -> String {
            let grid = self.term.primary_grid();
            let end = Point::new(Line(line + 1), Column(0));
            self.term.grid_text(grid, Point::new(Line(line), Column(0)), end)
        }

        fn marks(&self) -> Vec<(i32, RowMark)> {
            let grid = self.term.primary_grid();
            self.term
                .row_marks(grid.topmost_line(), grid.bottommost_line())
                .map(|(line, mark)| (line.0, mark))
                .collect()
        }
    }

    fn prompt_mark(id: u64) -> RowMark {
        RowMark { block: BlockId(id), kind: RowKind::Prompt, column: Column(0), continued: false }
    }

    fn output_mark(id: u64) -> RowMark {
        RowMark { kind: RowKind::Output, ..prompt_mark(id) }
    }

    fn at(mark: RowMark, column: usize) -> RowMark {
        RowMark { column: Column(column), ..mark }
    }

    fn numbers(count: usize) -> String {
        (1..=count).map(|i| format!("{i}\r\n")).collect()
    }

    #[test]
    fn command_lifecycle_and_record() {
        let mut h = Harness::new(20, 10);
        h.feed("\x1b]7;file://build-02/home/dev/my%20project\x07");
        assert_eq!(
            h.term.working_directory(),
            Some(&WorkingDirectory {
                host: Some("build-02".into()),
                path: PathBuf::from("/home/dev/my project"),
            })
        );

        h.prompt();
        let block = h.term.blocks().active().unwrap().clone();
        assert_eq!(block.state, BlockState::Prompt);
        assert_eq!(block.cwd, Some(PathBuf::from("/home/dev/my project")));

        h.feed("echo hi\r\n\x1b]133;C;cmdline_url=echo%20hi\x07");
        assert_eq!(h.term.blocks().active().unwrap().state, BlockState::Running);
        assert!(h.term.blocks().active().unwrap().started_at.is_some());

        h.feed("hi\r\n\x1b]133;D;3\x07");
        assert!(h.term.blocks().active().is_none());

        let records = h.records();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.block, BlockId(0));
        assert_eq!(record.command, "echo hi");
        assert_eq!(record.cwd, Some(PathBuf::from("/home/dev/my project")));
        assert_eq!(record.host, Some("build-02".into()));
        assert_eq!(record.exit_code, Some(3));
        assert!(record.duration < Duration::from_secs(5));
        assert_eq!(
            record.output,
            CapturedOutput { text: "hi\n".into(), truncated_bytes: 0, total_lines: 1 }
        );

        let block = h.term.block(BlockId(0)).unwrap();
        assert_eq!(block.state, BlockState::Finished);
        assert_eq!(block.exit_code, Some(3));
        assert_eq!(block.command.as_deref(), Some("echo hi"));
        assert_eq!(block.duration, Some(record.duration));
        assert_eq!(block.started_at, Some(record.started_at));
        assert_eq!(h.term.last_finished_block(), Some(BlockId(0)));

        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (1, output_mark(0))]);
        assert_eq!(
            h.term.block_lines(BlockId(0)),
            Some(BlockLines {
                start: Line(0),
                prompt: Some(Line(0)),
                output: Some(Line(1)),
                end: Line(1),
                end_column: None,
                truncated: false,
            })
        );
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("hi"));
        assert_eq!(h.term.block_at(Line(0)), Some(BlockId(0)));
        assert_eq!(h.term.block_at(Line(1)), Some(BlockId(0)));

        // The next prompt ends the previous block.
        h.prompt();
        assert_eq!(h.term.block_at(Line(2)), Some(BlockId(1)));
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().end, Line(1));
        assert_eq!(h.term.block_lines(BlockId(1)).unwrap().end, Line(2));
    }

    #[test]
    fn working_directory_follows_prompt_but_not_running_command() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed("\x1b]7;file:///tmp\x07");
        assert_eq!(h.term.blocks().active().unwrap().cwd, Some(PathBuf::from("/tmp")));

        h.feed(&format!("cd /\r\n{C}\x1b]7;file:///\x07"));
        assert_eq!(h.term.blocks().active().unwrap().cwd, Some(PathBuf::from("/tmp")));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().cwd, Some(PathBuf::from("/tmp")));
        assert_eq!(h.term.working_directory().unwrap().path, PathBuf::from("/"));
    }

    #[test]
    fn command_read_back_from_grid() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("ls  -la   \r\n{C}"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, "ls  -la");
        assert_eq!(h.last_record().output, CapturedOutput::default());
    }

    #[test]
    fn leading_space_of_command_is_kept() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!(" ls  \r\n{C}"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, " ls");

        h.prompt();
        h.feed("\r\n\x1b]133;C;cmdline_url=%20make%20\x07\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, " make");
    }

    #[test]
    fn multi_line_command_read_back() {
        let mut h = Harness::new(10, 10);
        h.prompt();

        // Input wrapping over three rows, then a continuation line.
        h.feed("echo 0123456789abcdef \\\r\n> next\r\n");
        h.feed(C);
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, "echo 0123456789abcdef \\\n> next");
        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (4, output_mark(0))]);
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().output, None);
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().end, Line(3));
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some(""));
    }

    #[test]
    fn prompt_input_empty() {
        let mut h = Harness::new(20, 5);
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed(&numbers(10));
        h.feed(&format!("{A}first line\r\n$ "));
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed(B);
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));

        // A single space counts, and so does what is left after moving the cursor back.
        h.feed(" ");
        assert_eq!(h.term.prompt_input_is_empty(), Some(false));
        h.feed("ls");
        assert_eq!(h.term.prompt_input_is_empty(), Some(false));
        h.feed("\r\x1b[2C");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed("\x1b[K");
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));

        // Input wrapping onto more rows, scrolling the prompt up.
        h.feed("0123456789012345678901234567890123456789");
        assert_eq!(h.term.prompt_input_is_empty(), Some(false));

        // Not while a command or a full-screen program runs.
        h.feed(&format!("\r\n{C}"));
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed("output\r\n\x1b]133;D;0\x07");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.prompt();
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));
        h.feed("\x1b[?1049h");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed("\x1b[?1049l");
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));

        h.term.resize(TermSize::new(30, 5));
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));
        h.feed("ls");
        h.term.resize(TermSize::new(12, 5));
        assert_eq!(h.term.prompt_input_is_empty(), Some(false));
    }

    #[test]
    fn prompt_input_empty_with_prompt_filling_the_row() {
        let mut h = Harness::new(4, 5);
        h.feed(&format!("{A}abc${B}"));
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));
        h.feed("l");
        assert_eq!(h.term.prompt_input_is_empty(), Some(false));
    }

    #[test]
    fn prompt_input_empty_with_right_prompt() {
        let mut h = Harness::new(20, 5);
        h.prompt();
        h.feed("\x1b[16Gmain\x1b[3G");
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));

        // Indented text that does not reach the right edge, or continues below.
        h.feed("\x1b[K\x1b[14Gmain\x1b[3G");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed("\x1b[K          01234567890\x1b[1;3H");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        // Too close to the cursor to be sure.
        h.feed("\x1b[J\x1b[8Gmain main ma\x1b[3G");
        assert_eq!(h.term.prompt_input_is_empty(), None);
    }

    #[test]
    fn prompt_filling_the_row() {
        let mut h = Harness::new(4, 10);
        h.feed(&format!("{A}abc${B}ls\r\n{C}"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, "ls");
    }

    #[test]
    fn command_end_without_output_start() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed("\r\n\x1b]133;D\x07");
        assert!(h.records().is_empty());
        assert_eq!(h.term.block(BlockId(0)).unwrap().state, BlockState::Abandoned);
        assert_eq!(h.term.blocks().active(), None);
        assert_eq!(h.term.last_finished_block(), None);

        // A stray D without any block does nothing either.
        h.feed("\x1b]133;D;1\x07");
        assert!(h.records().is_empty());

        h.prompt();
        assert_eq!(h.term.blocks().active().unwrap().id, BlockId(1));
        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (1, prompt_mark(1))]);
    }

    #[test]
    fn prompt_while_running_finishes_command() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("sleep 1\r\n{C}zzz\r\n"));
        h.prompt();

        let record = h.last_record();
        assert_eq!(record.command, "sleep 1");
        assert_eq!(record.exit_code, None);
        assert_eq!(record.output.text, "zzz\n");

        let block = h.term.block(BlockId(0)).unwrap();
        assert_eq!(block.state, BlockState::Finished);
        assert_eq!(block.exit_code, None);
        assert_eq!(h.term.blocks().active().unwrap().id, BlockId(1));
    }

    #[test]
    fn redrawn_prompt_keeps_block() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("\r\x1b[K{A}$ {B}"));
        assert_eq!(h.term.blocks().len(), 1);
        assert_eq!(h.marks(), vec![(0, prompt_mark(0))]);

        // The same goes for one drawn on another line.
        h.feed(&format!("ls\r\n{A}$ {B}pwd"));
        assert_eq!(h.term.blocks().len(), 1);
        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (1, prompt_mark(0))]);
        assert!(h.records().is_empty());

        h.feed(&format!("\r\n{C}/\r\n\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "pwd");
        let lines = h.term.block_lines(BlockId(0)).unwrap();
        assert_eq!((lines.start, lines.prompt), (Line(0), Some(Line(1))));
        h.prompt();
        assert_eq!(h.term.prev_prompt(Line(3)), Some(Line(1)));
        assert_eq!(h.term.prev_prompt(Line(1)), None);
    }

    #[test]
    fn output_start_without_prompt() {
        let mut h = Harness::new(20, 10);
        h.feed(&format!("{C}out\r\n\x1b]133;D;0\x07"));

        let record = h.last_record();
        assert_eq!(record.command, "");
        assert_eq!(record.output.text, "out\n");
        assert_eq!(h.term.block(BlockId(0)).unwrap().command, None);
        assert_eq!(h.marks(), vec![(0, output_mark(0))]);
        assert_eq!(
            h.term.block_lines(BlockId(0)),
            Some(BlockLines {
                start: Line(0),
                prompt: None,
                output: Some(Line(0)),
                end: Line(0),
                end_column: None,
                truncated: false,
            })
        );

        // A second C while running closes the first command.
        h.feed(&format!("{C}a\r\n{C}b\r\n\x1b]133;D;0\x07"));
        let records = h.records();
        assert_eq!(records.len(), 3);
        assert_eq!(records[1].output.text, "a\n");
        assert_eq!(records[1].exit_code, None);
        assert_eq!(records[2].output.text, "b\n");
    }

    #[test]
    fn input_start_without_prompt_start() {
        let mut h = Harness::new(20, 10);
        h.feed(&format!("$ {B}pwd\r\n{C}/\r\n\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "pwd");
        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (1, output_mark(0))]);
    }

    #[test]
    fn alternate_screen_is_not_captured_or_marked() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("vim\r\n{C}before\r\n\x1b[?1049h"));
        h.feed(&format!("vim screen{A}{B}\r\n{C}more\r\n"));
        assert_eq!(h.term.blocks().len(), 1);
        assert!((0..10).all(|line| h.term.grid()[Line(line)].marks().is_empty()));

        // Queries still answer for the primary screen.
        assert_eq!(h.term.block_at(Line(1)), Some(BlockId(0)));

        h.feed("\x1b[?1049lafter\r\n\x1b]133;D;0\x07");
        let record = h.last_record();
        assert_eq!(record.command, "vim");
        assert_eq!(record.output.text, "before\nafter\n");
        assert_eq!(record.output.total_lines, 2);
        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (1, output_mark(0))]);
    }

    #[test]
    fn command_end_on_alternate_screen() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("x\r\n{C}\x1b[?1049h\x1b]133;D;0\x07"));
        assert_eq!(h.records().len(), 1);
    }

    #[test]
    fn clear_drops_marks_and_blocks() {
        let mut h = Harness::new(20, 5);
        for i in 0..3 {
            h.run(&format!("echo {i}"), &format!("{i}\r\n"), 0);
        }
        h.prompt();
        assert_eq!(h.term.blocks().len(), 4);

        // `clear` with the shell's next prompt.
        h.feed(&format!("clear\r\n{C}\x1b[H\x1b[2J\x1b[3J\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "clear");
        h.prompt();

        assert_eq!(h.term.history_size(), 0);
        assert_eq!(h.marks(), vec![(0, output_mark(3)), (0, prompt_mark(4))]);
        for id in 0..4 {
            assert_eq!(h.term.block_lines(BlockId(id)), None);
            let text = h.term.block_output_text(BlockId(id));
            assert!(text.is_none_or(|text| text.is_empty()));
        }

        // Blocks cleared away are pruned, except the one `clear` itself ran in.
        let ids: Vec<_> = h.term.blocks().iter().map(|block| block.id).collect();
        assert_eq!(ids, [BlockId(3), BlockId(4)]);
    }

    #[test]
    fn clear_screen_keeps_blocks_in_history() {
        let mut h = Harness::new(20, 5);
        h.run("echo a", "a\r\n", 0);
        h.prompt();
        h.feed("\x1b[H\x1b[2J");
        let lines = h.term.block_lines(BlockId(0)).unwrap();
        assert!(lines.start < Line(0));
        assert_eq!(h.row_text(lines.start.0), "$ echo a");
    }

    #[test]
    fn reset_drops_marks_and_finished_blocks() {
        let mut h = Harness::new(20, 5);
        h.run("echo a", "a\r\n", 0);
        h.prompt();
        h.feed(&format!("reset\r\n{C}\x1bc"));
        assert_eq!(h.marks(), vec![(0, output_mark(1))]);
        assert_eq!(h.term.blocks().len(), 1);

        h.feed("done\r\n\x1b]133;D;0\x07");
        let record = h.last_record();
        assert_eq!(record.command, "reset");
        assert_eq!(record.output.text, "done\n");
        assert_eq!(h.term.block_output_text(BlockId(1)).as_deref(), Some("done"));
    }

    #[test]
    fn marks_while_scrolled() {
        let mut h = Harness::new(20, 5);
        h.run("seq 10", &(1..=10).map(|i| format!("{i}\r\n")).collect::<String>(), 0);
        h.term.scroll_display(crate::grid::Scroll::Top);
        assert!(h.term.grid().display_offset() > 0);

        h.run("true", "", 0);
        let lines = h.term.block_lines(BlockId(1)).unwrap();
        assert_eq!(h.row_text(lines.prompt.unwrap().0), "$ true");
        assert_eq!(h.term.block_output_text(BlockId(0)).unwrap(), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10");
    }

    #[test]
    fn marks_scroll_into_history() {
        let mut h = Harness::new(20, 5);
        h.run("seq 20", &(1..=20).map(|i| format!("{i}\r\n")).collect::<String>(), 0);
        h.prompt();

        let lines = h.term.block_lines(BlockId(0)).unwrap();
        assert_eq!(lines.prompt, Some(Line(-17)));
        assert_eq!(lines.output, Some(Line(-16)));
        assert_eq!(lines.end, Line(3));
        assert_eq!(h.row_text(-17), "$ seq 20");
        assert_eq!(h.row_text(-16), "1");
        assert_eq!(h.row_text(4), "$");
        assert_eq!(h.term.block_at(Line(-10)), Some(BlockId(0)));
        assert_eq!(h.term.block_at(Line(4)), Some(BlockId(1)));
    }

    #[test]
    fn prompt_jumping() {
        let mut h = Harness::new(20, 20);
        h.run("a", "1\r\n2\r\n", 0);
        h.run("b", "3\r\n", 0);
        h.feed(&format!("{C}4\r\n\x1b]133;D;0\x07"));
        h.prompt();
        // Lines: 0 prompt a, 1-2 output, 3 prompt b, 4 output, 5 output of C-only block, 6 prompt.

        assert_eq!(h.term.prev_prompt(Line(6)), Some(Line(5)));
        assert_eq!(h.term.prev_prompt(Line(5)), Some(Line(3)));
        assert_eq!(h.term.prev_prompt(Line(4)), Some(Line(3)));
        assert_eq!(h.term.prev_prompt(Line(3)), Some(Line(0)));
        assert_eq!(h.term.prev_prompt(Line(2)), Some(Line(0)));
        assert_eq!(h.term.prev_prompt(Line(0)), None);

        assert_eq!(h.term.next_prompt(Line(0)), Some(Line(3)));
        assert_eq!(h.term.next_prompt(Line(1)), Some(Line(3)));
        assert_eq!(h.term.next_prompt(Line(3)), Some(Line(5)));
        assert_eq!(h.term.next_prompt(Line(5)), Some(Line(6)));
        assert_eq!(h.term.next_prompt(Line(6)), None);
    }

    #[test]
    fn resize_with_reflow_keeps_marks() {
        let mut h = Harness::new(10, 10);
        h.run("echo abcdef", "0123456789ABCDE\r\n", 0);
        h.prompt();
        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (2, output_mark(0)), (4, prompt_mark(1))]);

        h.term.resize(TermSize::new(5, 10));
        let marks = h.marks();
        let lines = h.term.block_lines(BlockId(0)).unwrap();
        assert_eq!(h.row_text(lines.prompt.unwrap().0), "$ ech");
        assert_eq!(h.row_text(lines.output.unwrap().0), "01234");
        let next = h.term.block_lines(BlockId(1)).unwrap();
        assert_eq!(h.row_text(next.prompt.unwrap().0), "$");
        assert_eq!(lines.end, next.start - 1);
        assert_eq!(marks.len(), 3);
        assert_eq!(
            h.term.block_output_text(BlockId(0)).unwrap(),
            "0123456789ABCDE",
            "reflowed output reads back unchanged"
        );

        h.term.resize(TermSize::new(30, 10));
        let lines = h.term.block_lines(BlockId(0)).unwrap();
        assert_eq!(h.row_text(lines.prompt.unwrap().0), "$ echo abcdef");
        assert_eq!(h.row_text(lines.output.unwrap().0), "0123456789ABCDE");
        assert_eq!(lines.output.unwrap(), lines.prompt.unwrap() + 1);
        let next = h.term.block_lines(BlockId(1)).unwrap();
        assert_eq!(next.prompt, Some(lines.output.unwrap() + 1));
    }

    #[test]
    fn reflow_merging_a_marked_row_keeps_its_mark() {
        let mut h = Harness::new(10, 10);
        h.feed(&format!("{C}x\r\n0123456789X{A}$ "));
        assert_eq!(h.marks(), vec![(0, output_mark(0)), (2, at(prompt_mark(1), 1))]);

        h.term.resize(TermSize::new(20, 10));
        assert_eq!(h.marks(), vec![(0, output_mark(0)), (1, at(prompt_mark(1), 11))]);
        assert_eq!(h.row_text(1), "0123456789X$");

        h.term.resize(TermSize::new(6, 10));
        assert_eq!(h.marks(), vec![(-2, output_mark(0)), (0, at(prompt_mark(1), 5))]);
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("x\n0123456789X"));
    }

    #[test]
    fn resize_lines_keeps_marks() {
        let mut h = Harness::new(20, 10);
        h.run("seq 6", &(1..=6).map(|i| format!("{i}\r\n")).collect::<String>(), 0);
        h.prompt();
        h.term.resize(TermSize::new(20, 4));
        assert_eq!(h.row_text(h.term.block_lines(BlockId(0)).unwrap().start.0), "$ seq 6");
        h.term.resize(TermSize::new(20, 12));
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().start, Line(0));
        assert_eq!(h.term.block_lines(BlockId(1)).unwrap().start, Line(7));
    }

    #[test]
    fn evicted_blocks_are_pruned() {
        let config = Config { scrolling_history: 20, ..Config::default() };
        let mut h = Harness::with_config(20, 5, config);
        for i in 0..500 {
            h.run(&format!("echo {i}"), &format!("{i}\r\n"), 0);
        }
        h.prompt();

        assert_eq!(h.records().len(), 500);
        assert!(h.term.blocks().len() <= 2 * MIN_PRUNE_THRESHOLD, "{}", h.term.blocks().len());
        assert_eq!(h.term.block_lines(BlockId(0)), None);
        assert_eq!(h.term.block_output_text(BlockId(499)).as_deref(), Some("499"));
        assert_eq!(h.term.last_finished_block(), Some(BlockId(499)));
    }

    #[test]
    fn output_capture_resolves_carriage_returns() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("dl\r\n{C}"));
        h.feed("[    ] 10%\r[##  ] 50%\r[####] 100%\r\n");
        h.feed("working\r\x1b[Kdone\r\n");
        h.feed("abc\x08\x08X\r\n");
        h.feed("a\tb\r\n");
        h.feed("\x1b[31mred\x1b[0m 日本 e\u{301}\r\n");
        h.feed("old text\r\x1b[2Knew\r\n");
        h.feed("12345\r\x1b[2C\x1b[1P\r\n");
        h.feed("no newline");
        h.feed("\x1b]133;D;0\x07");

        let output = &h.last_record().output;
        assert_eq!(
            output.text,
            "[####] 100%\ndone\naXc\na\tb\nred 日本 e\u{301}\nnew\n1245\nno newline"
        );
        assert_eq!(output.total_lines, 8);
        assert_eq!(output.truncated_bytes, 0);
    }

    #[test]
    fn output_capture_of_wrapped_lines() {
        let mut h = Harness::new(10, 10);
        h.prompt();
        h.feed(&format!("x\r\n{C}"));
        h.feed("0123456789abcdefghij-\r\n");
        // Overwriting after a soft wrap only touches the current row, like the terminal does.
        h.feed("0123456789abc\rX\r\n");
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().output.text, "0123456789abcdefghij-\n0123456789Xbc\n");
    }

    #[test]
    fn output_capture_truncates() {
        let config = Config { output_capture_limit: 64, ..Config::default() };
        let mut h = Harness::with_config(20, 10, config);
        let output: String = (0..1000).map(|i| format!("line {i}\r\n")).collect();
        h.run("seq", &output, 0);

        let output = &h.last_record().output;
        assert_eq!(output.total_lines, 1000);
        assert!(output.text.starts_with("line 0\nline 1\n"), "{}", output.text);
        assert!(output.text.ends_with("line 998\nline 999\n"), "{}", output.text);
        assert!(output.text.contains(&format!("\n{TRUNCATION_MARKER}\n")));
        let total: usize = (0..1000).map(|i| format!("line {i}\n").len()).sum();
        let kept = output.text.len() - TRUNCATION_MARKER.len() - 1;
        assert_eq!(kept as u64 + output.truncated_bytes, total as u64);
        assert!(kept <= 64);
    }

    #[test]
    fn output_capture_disabled() {
        let config = Config { output_capture_limit: 0, ..Config::default() };
        let mut h = Harness::with_config(20, 10, config);
        h.run("echo hi", "hi\r\n", 0);
        assert_eq!(h.last_record().output, CapturedOutput::default());
        assert!(h.term.blocks.capture.is_none());
    }

    #[test]
    fn very_long_output() {
        let mut h = Harness::new(80, 24);
        h.prompt();
        h.feed(&format!("cat big\r\n{C}"));
        let line = format!("{}\r\n", "y".repeat(200));
        for _ in 0..20_000 {
            h.feed(&line);
        }
        h.feed("\x1b]133;D;0\x07");

        let output = &h.last_record().output;
        assert_eq!(output.total_lines, 20_000);
        assert!(output.truncated_bytes > 0);
        assert!(output.text.len() <= claritty_core::DEFAULT_CAPTURE_LIMIT + 64);
        assert!(output.text.ends_with(&format!("{}\n", "y".repeat(200))));
    }

    #[test]
    fn invalid_sequences_are_ignored() {
        let mut h = Harness::new(20, 10);
        h.feed("\x1b]7;file://host/tmp/%ff%fe\x07");
        assert_eq!(h.term.working_directory(), None);
        h.feed("\x1b]7;https://example.org/\x07\x1b]7;file://\x07\x1b]7\x07");
        assert_eq!(h.term.working_directory(), None);
        h.feed(&format!("\x1b]7;file://{}/tmp\x07", "h".repeat(300)));
        assert_eq!(h.term.working_directory(), None);
        h.feed(&format!("\x1b]7;file:///{}\x07", "p".repeat(5000)));
        assert_eq!(h.term.working_directory(), None);

        h.feed("\x1b]133\x07\x1b]133;Z\x07\x1b]133;D;notanumber\x07");
        assert!(h.term.blocks().is_empty());

        h.prompt();
        h.feed_bytes(b"\r\n\x1b]133;C;cmdline_url=caf%C3%A9%FF%zz\x07\x1b]133;D;99999999999\x07");
        let record = h.last_record();
        assert_eq!(record.command, "caf\u{e9}\u{fffd}%zz");
        assert_eq!(record.exit_code, None);
    }

    #[test]
    fn hostile_marks_stay_bounded() {
        let config = Config { scrolling_history: 100, ..Config::default() };
        let mut h = Harness::with_config(20, 5, config);

        // Endless prompts on the same and on new lines.
        for i in 0..20_000 {
            h.feed(A);
            if i % 2 == 0 {
                h.feed("\r\n");
            }
        }
        assert!(h.term.blocks().len() <= 2 * MIN_PRUNE_THRESHOLD + 105);

        // Huge command lines are cut.
        let command = "x".repeat(MAX_COMMAND_BYTES * 2);
        for _ in 0..50 {
            h.feed(&format!("{A}\r\n\x1b]133;C;cmdline_url={command}\x07\x1b]133;D;0\x07\r\n"));
        }
        assert_eq!(h.last_record().command.len(), MAX_COMMAND_BYTES);
        assert!(h.term.blocks.text_bytes <= MAX_BLOCK_TEXT_BYTES);

        // Random marks in random order do not panic.
        let rows = h.term.total_lines();
        assert!(rows <= 105);
        let marks = [A, B, C, "\x1b]133;D\x07", "\x1b]133;D;1\x07", "\r\n", "\x1b[2J", "\x1bc"];
        let mut state = 12345u32;
        for _ in 0..20_000 {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            h.feed(marks[(state >> 16) as usize % marks.len()]);
        }
        h.term.resize(TermSize::new(7, 3));
        h.term.resize(TermSize::new(30, 9));
        assert!(h.term.blocks().len() <= 2 * MIN_PRUNE_THRESHOLD + 110);
        assert_eq!(
            h.term.blocks.text_bytes,
            h.term.blocks().iter().map(Block::text_bytes).sum::<usize>()
        );
    }

    #[test]
    fn abandoned_prompts_are_not_output() {
        let mut h = Harness::new(20, 12);
        h.run("echo a", "a\r\n", 0);

        // Enter on an empty prompt, then Ctrl+C on a typed command.
        for _ in 0..3 {
            h.prompt();
            h.feed("\r\n\x1b]133;D\x07");
        }
        h.prompt();
        h.feed("foo^C\r\n\x1b]133;D\x07");
        h.prompt();

        assert_eq!(h.records().len(), 1);
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("a"));
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().end, Line(1));
        assert_eq!(h.term.last_finished_block(), Some(BlockId(0)));
        for id in 1..5 {
            let id = BlockId(id);
            assert_eq!(h.term.block(id).unwrap().state, BlockState::Abandoned);
            assert_eq!(h.term.block_output_text(id), None);
            let lines = h.term.block_lines(id).unwrap();
            assert_eq!(lines.start, Line(id.0 as i32 + 1));
            assert_eq!(lines.end, lines.start);
            assert_eq!(h.term.block_at(lines.start), Some(id));
        }

        // Jumping skips them.
        assert_eq!(h.term.prev_prompt(Line(6)), Some(Line(0)));
        assert_eq!(h.term.next_prompt(Line(0)), Some(Line(6)));
    }

    #[test]
    fn repeated_prompt_marks_are_one_prompt() {
        let mut h = Harness::new(20, 6);
        h.run("echo a", "a\r\n", 0);

        // The first prompt of zsh can have `A` twice, and themes may leave out `B`.
        h.feed(&format!("{A}{A}% "));
        assert_eq!(h.term.blocks().len(), 2);
        assert_eq!(h.term.blocks().active().unwrap().id, BlockId(1));

        // Redrawing in place, on other rows, and after clearing the screen.
        for i in 0..200 {
            h.feed(&format!("\r\x1b[J{A}% {B}"));
            h.feed(&format!("ec\r\n{A}% {B}"));
            if i % 10 == 0 {
                h.feed(&format!("\x1b[H\x1b[2J{A}% {B}"));
            }
        }
        assert_eq!(h.term.blocks().len(), 2);
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("a"));
        assert_eq!(h.records().len(), 1);

        h.feed(&format!("true\r\n{C}ok\r\n\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "true");
        assert_eq!(h.last_record().block, BlockId(1));
        assert_eq!(h.term.block_output_text(BlockId(1)).as_deref(), Some("ok"));
        h.prompt();
        assert_eq!(h.term.blocks().len(), 3);
        h.check_invariants();
    }

    #[test]
    fn prompt_without_input_start() {
        let mut h = Harness::new(20, 6);
        h.feed(&format!("{A}% ls\r\n\x1b]133;C;cmdline_url=ls\x07a\r\n\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "ls");
        assert_eq!(h.last_record().output.text, "a\n");

        // Without any report of the command it stays unknown rather than wrong.
        h.feed(&format!("{A}% ls\r\n{C}a\r\n\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "");
        assert_eq!(h.last_record().output.text, "a\n");
    }

    #[test]
    fn unknown_mark_options_are_ignored() {
        let mut h = Harness::new(20, 6);
        h.feed("\x1b]133;A;click_events=1\x07> \x1b]133;B;click_events=1\x07ls\r\n");
        h.feed("\x1b]133;C;x=1;cmdline_url=ls;click_events=1\x07a\r\n\x1b]133;D;2;x=1\x07");
        let record = h.last_record();
        assert_eq!((record.command.as_str(), record.exit_code), ("ls", Some(2)));
        assert_eq!(record.output.text, "a\n");
    }

    #[test]
    fn zsh_end_of_line_mark_is_not_output() {
        for (columns, output, expected) in [
            (20, "foo", "foo"),
            (20, "a\r\n0123456789012345678", "a\n0123456789012345678"),
            (20, "0123456789abcdefghijk", "0123456789abcdefghijk"),
            (20, "foo\r\n", "foo\n"),
            (20, "100%", "100%"),
            (20, "50 \x1b[7m%\x1b[0m", "50 %"),
            (20, "", ""),
        ] {
            let mut h = Harness::new(columns, 10);
            h.run(
                "x",
                &format!(
                    "{output}\x1b[1m\x1b[7m%\x1b[27m\x1b[1m\x1b[0m{}\r \r",
                    " ".repeat(columns - 1)
                ),
                0,
            );
            h.prompt();
            assert_eq!(h.last_record().output.text, expected);
            let text = h.term.block_output_text(BlockId(0)).unwrap();
            assert_eq!(text, expected.trim_end(), "{output:?}");
        }

        // Without the padding it is ordinary output.
        assert_eq!(capture(20, "50\x1b[7m%\x1b[0m"), "50%");
        assert_eq!(capture(20, "50\x1b[7m%\x1b[0m\r\n"), "50%\n");
    }

    #[test]
    fn output_longer_than_history() {
        let config = Config { scrolling_history: 1000, ..Config::default() };
        let mut h = Harness::with_config(20, 10, config);
        h.run("echo first", "first\r\n", 0);
        h.prompt();
        h.feed(&format!("seq 5000\r\n{C}"));
        h.feed(&numbers(5000));

        // Still running.
        let id = BlockId(1);
        let top = h.term.topmost_line();
        for line in top.0..=9 {
            assert_eq!(h.term.block_at(Line(line)), Some(id));
        }
        let lines = h.term.block_lines(id).unwrap();
        assert!(lines.truncated);
        assert_eq!((lines.start, lines.prompt, lines.output), (top, None, Some(top)));
        assert_eq!(lines.end, Line(9));
        let visible = h.term.visible_blocks(Line(-500), Line(-490));
        assert_eq!(
            visible,
            [VisibleBlock { id, first: Line(-500), last: Line(-490), prompt: None, output: None }]
        );
        h.term.sweep_blocks();
        assert_eq!(h.term.blocks().iter().map(|block| block.id).collect::<Vec<_>>(), [id]);

        // Finished, followed by another prompt.
        h.feed("\x1b]133;D;0\x07");
        h.prompt();
        h.term.sweep_blocks();
        let lines = h.term.block_lines(id).unwrap();
        assert_eq!((lines.start, lines.end, lines.truncated), (top, Line(8), true));
        let text = h.term.block_output_text(id).unwrap();
        assert!(text.starts_with("3992\n3993\n"), "{}", &text[..20]);
        assert!(text.ends_with("\n5000"));

        // Reflow and a smaller history keep the attribution.
        h.term.resize(TermSize::new(3, 6));
        assert!(h.term.block_lines(id).unwrap().truncated);
        h.check_invariants();
        let config = Config { scrolling_history: 20, ..Config::default() };
        h.term.set_options(config);
        assert_eq!(h.term.block_at(Line(-20)), Some(id));
        assert_eq!(h.term.topmost_line(), Line(-20));
        h.check_invariants();
    }

    #[test]
    fn output_without_trailing_newline() {
        let mut h = Harness::new(20, 10);
        h.run("printf foo", "foo", 0);
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("foo"));
        h.run("printf '1\\n2'", "1\r\n2", 0);
        h.prompt();

        let marks = vec![
            (0, prompt_mark(0)),
            (1, output_mark(0)),
            (1, at(prompt_mark(1), 3)),
            (2, output_mark(1)),
            (3, at(prompt_mark(2), 1)),
        ];
        assert_eq!(h.marks(), marks);
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("foo"));
        assert_eq!(h.term.block_output_text(BlockId(1)).as_deref(), Some("1\n2"));
        let lines = h.term.block_lines(BlockId(0)).unwrap();
        assert_eq!((lines.output, lines.end), (Some(Line(1)), Line(1)));
        assert_eq!(lines.end_column, Some(Column(3)));
        assert_eq!(h.term.block_at(Line(1)), Some(BlockId(1)));
        assert_eq!(h.last_record().command, "printf '1\\n2'");

        let visible = h.term.visible_blocks(Line(0), Line(9));
        let ranges: Vec<_> =
            visible.iter().map(|block| (block.id.0, block.first.0, block.last.0)).collect();
        assert_eq!(ranges, [(0, 0, 1), (1, 1, 3), (2, 3, 3)]);

        // Reflow through narrow and wide sizes restores the exact marks.
        for columns in [2, 3, 7, 40, 5, 20] {
            h.term.resize(TermSize::new(columns, 10));
            assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("foo"));
            assert_eq!(h.term.block_output_text(BlockId(1)).as_deref(), Some("1\n2"));
        }
        let kinds = |marks: Vec<(i32, RowMark)>| marks.into_iter().map(|(_, m)| m);
        assert!(kinds(h.marks()).eq(kinds(marks)));
    }

    #[test]
    fn prompt_after_output_filling_the_row() {
        let mut h = Harness::new(5, 10);
        h.run("x", "12345", 0);
        h.prompt();
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("12345"));
        assert_eq!(h.marks()[2], (2, prompt_mark(1)));
    }

    #[test]
    fn output_after_clear() {
        for clear in ["\x1b[H\x1b[2J\x1b[3J", "\x1b[2J\x1b[H", "\x1b[H\x1b[J", "\x1bc", "\x1b[?3h"]
        {
            // Clearing before and after anything was printed.
            for before in ["", "old\r\n"] {
                let mut h = Harness::new(20, 6);
                h.run("echo a", "a\r\n", 0);
                h.prompt();
                h.feed(&format!("clear; make\r\n{C}{before}{clear}cc a.c\r\ncc b.c\r\n"));
                let id = BlockId(1);
                assert_eq!(h.term.block_at(Line(0)), Some(id), "{clear:?} {before:?}");
                assert_eq!(h.term.block_at(Line(1)), Some(id), "{clear:?} {before:?}");

                h.feed("\x1b]133;D;0\x07");
                h.prompt();
                let text = h.term.block_output_text(id).unwrap();
                assert!(text.ends_with("cc a.c\ncc b.c"), "{clear:?} {before:?} {text:?}");
                assert_eq!(h.term.block_lines(id).unwrap().end, Line(1));
                h.check_invariants();
            }
        }
    }

    #[test]
    fn prompt_after_clear_keeps_block() {
        // The prompt has not drawn anything yet, so clearing erases its mark.
        let mut h = Harness::new(20, 6);
        h.feed(&format!("text\r\n{A}\x1b[2J{B}"));
        assert!(h.marks().is_empty());
        h.feed(&format!("{A}$ {B}ls\r\n{C}\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().block, BlockId(0));
        assert_eq!(h.last_record().command, "ls");
    }

    #[test]
    fn marks_with_scroll_regions_and_line_edits() {
        let mut h = Harness::new(20, 8);
        h.run("a", "1\r\n", 0);
        h.run("b", "2\r\n", 0);
        h.prompt();
        // Lines: 0 prompt a, 1 output, 2 prompt b, 3 output, 4 prompt.

        // Inserting and deleting lines moves the marks along.
        h.feed("\x1b[2;1H\x1b[2L");
        let lines: Vec<_> = h.marks().into_iter().map(|(line, _)| line).collect();
        assert_eq!(lines, [0, 3, 4, 5, 6]);
        h.feed("\x1b[2M");
        let lines: Vec<_> = h.marks().into_iter().map(|(line, _)| line).collect();
        assert_eq!(lines, [0, 1, 2, 3, 4]);

        // Scrolling a region only touches the marks inside of it.
        h.feed("\x1b[3;4r\x1b[4;1H\n\x1b[r");
        let marks = vec![
            (0, prompt_mark(0)),
            (1, output_mark(0)),
            (2, output_mark(1)),
            (4, prompt_mark(2)),
        ];
        assert_eq!(h.marks(), marks);
        assert_eq!(h.term.block_output_text(BlockId(1)).as_deref(), Some("2"));

        // Reverse index at the top pushes rows off the bottom of the region.
        h.feed("\x1b[1;5r\x1b[1;1H\x1bM\x1b[r");
        assert_eq!(h.marks().len(), 3);
        assert_eq!(h.marks()[0], (1, prompt_mark(0)));
        h.check_invariants();
    }

    #[test]
    fn running_command_deleting_its_first_line() {
        let mut h = Harness::new(20, 8);
        h.prompt();
        h.feed(&format!("top\r\n{C}one\r\ntwo\r\n\x1b[2;1H\x1b[1Mnew\r\n"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.marks(), vec![(0, prompt_mark(0)), (1, output_mark(0))]);
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("new"));
    }

    #[test]
    fn no_scrolling_history() {
        let config = Config { scrolling_history: 0, ..Config::default() };
        let mut h = Harness::with_config(20, 5, config);
        h.run("echo a", "a\r\n", 0);
        h.run("seq 20", &numbers(20), 0);
        assert_eq!(h.term.block_lines(BlockId(0)), None);
        let lines = h.term.block_lines(BlockId(1)).unwrap();
        assert_eq!((lines.start, lines.truncated), (Line(0), true));
        assert_eq!(h.term.block_output_text(BlockId(1)).as_deref(), Some("17\n18\n19\n20"));
        h.prompt();
        h.check_invariants();
        h.run("clear", "\x1b[H\x1b[2J", 0);
        h.run("echo b", "b\r\n", 0);
        assert_eq!(h.last_record().block, BlockId(3));
        assert_eq!(h.term.block_output_text(BlockId(3)).as_deref(), Some("b"));
        h.check_invariants();
    }

    #[test]
    fn command_read_back_after_resize() {
        let mut h = Harness::new(20, 10);
        h.feed(&format!("{A}user@host:~/src $ {B}"));
        h.feed("cargo te");
        for columns in [10, 30, 18] {
            h.term.resize(TermSize::new(columns, 10));
        }
        assert_eq!(h.marks().len(), 1);
        h.feed(&format!("st\r\n{C}\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "cargo test");
    }

    #[test]
    fn visible_blocks_ends_at_cursor() {
        let mut h = Harness::new(20, 10);
        assert!(h.term.visible_blocks(Line(0), Line(9)).is_empty());
        h.feed("no integration\r\n");
        assert!(h.term.visible_blocks(Line(0), Line(9)).is_empty());

        h.run("a", "1\r\n2\r\n", 0);
        assert_eq!(
            h.term.visible_blocks(Line(-5), Line(20)),
            [VisibleBlock {
                id: BlockId(0),
                first: Line(1),
                last: Line(3),
                prompt: Some(Line(1)),
                output: Some(Line(2)),
            }]
        );
        h.prompt();
        let visible = h.term.visible_blocks(Line(3), Line(9));
        assert_eq!(visible.len(), 2);
        assert_eq!(
            (visible[0].id, visible[0].first, visible[0].last),
            (BlockId(0), Line(3), Line(3))
        );
        assert_eq!(
            (visible[1].id, visible[1].first, visible[1].last),
            (BlockId(1), Line(4), Line(4))
        );
    }

    /// Run `output` as a command and return what was captured.
    fn capture(columns: usize, output: &str) -> String {
        let mut h = Harness::new(columns, 10);
        h.run("x", output, 0);
        h.last_record().output.text.clone()
    }

    #[test]
    fn output_capture_of_erased_screen() {
        assert_eq!(capture(40, "Downloading 100%\r\x1b[Jdone\r\n"), "done\n");
        assert_eq!(capture(40, "abcdef\x1b[3D\x1b[1J\r\n"), "    ef\n");
        assert_eq!(capture(40, "abc\x1b[2J\x1b[Hdef\r\n"), "abc\ndef\n");
        assert_eq!(capture(40, "abc\r\n\x1b[H\x1b[2Jdef\r\n"), "abc\ndef\n");
        assert_eq!(capture(40, "\x1b[H\x1b[2J\x1b[3J"), "");
    }

    #[test]
    fn output_capture_of_inserted_characters() {
        assert_eq!(capture(40, "abc\r\x1b[@X\r\n"), "Xabc\n");
        assert_eq!(capture(40, "abc\r\x1b[4hXY\x1b[4l\r\n"), "XYabc\n");
        assert_eq!(capture(5, "abcde\r\x1b[2@X\r\n"), "X abc\n");
        assert_eq!(capture(5, "12345abcde\r\x1b[2@X\r\n"), "12345X abc\n");
    }

    #[test]
    fn output_capture_of_line_drawing() {
        assert_eq!(capture(40, "\x1b(0lqqk\x1b(B lqqk\r\n"), "┌──┐ lqqk\n");
    }

    #[test]
    fn output_capture_of_overwritten_cells() {
        assert_eq!(capture(40, "\u{26a0}\u{fe0f} x\r\x1b[Kdone\r\n"), "done\n");
        assert_eq!(capture(40, "e\u{301}e\u{302}\ra\r\n"), "ae\u{302}\n");
        assert_eq!(capture(40, "e\u{301}x\r\x1b[P\r\n"), "x\n");
        assert_eq!(capture(40, "e\u{301}x\r\x1b[@\r\n"), " e\u{301}x\n");

        // Overwriting part of a tab or wide character leaves the rest blank.
        assert_eq!(capture(40, "a\tb\rxyz\r\n"), "xyz     b\n");
        assert_eq!(capture(40, "a\tb\rx\r\n"), "x\tb\n");
        assert_eq!(capture(40, "日本\rx\r\n"), "x 本\n");
        assert_eq!(capture(40, "日本\r\x1b[Cx\r\n"), " x本\n");
    }

    #[test]
    fn output_capture_starting_behind_text() {
        let mut h = Harness::new(40, 10);
        h.feed(&format!("{A}$ {B}ls{C}out\r\n\x1b]133;D;0\x07"));
        assert_eq!(h.last_record().command, "ls");
        assert_eq!(h.last_record().output.text, "out\n");
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("out"));
    }

    #[test]
    fn output_capture_with_resize_in_line() {
        let text: String = ('0'..='z').cycle().take(100).collect();
        for (before, written, after) in [(80, 60, 40), (80, 100, 120), (80, 80, 40), (40, 95, 13)] {
            let text = &text[..written];

            // Continuing the line.
            let mut h = Harness::new(before, 10);
            h.prompt();
            h.feed(&format!("x\r\n{C}{text}"));
            h.term.resize(TermSize::new(after, 10));
            h.feed("END\r\n\x1b]133;D;0\x07");
            assert_eq!(h.last_record().output.text, format!("{text}END\n"), "{before} {after}");

            // Returning to the start of the row matches what the screen shows.
            let mut h = Harness::new(before, 10);
            h.prompt();
            h.feed(&format!("x\r\n{C}{text}"));
            h.term.resize(TermSize::new(after, 10));
            h.feed("\r!\r\n\x1b]133;D;0\x07");
            let shown = h.term.block_output_text(BlockId(0)).unwrap();
            assert_eq!(h.last_record().output.text, shown + "\n", "{before} {after}");
        }
    }

    #[test]
    fn repeated_marks_bound_the_search() {
        let mut h = Harness::new(20, 10);
        h.feed(&numbers(1000));
        h.prompt();
        h.feed(&format!("x\r\n{C}{}", numbers(3000)));
        h.check_invariants();
        assert_eq!(h.term.block_at(Line(-3500)), None);
        assert_eq!(h.marks().len(), 2, "repeated marks are not reported");

        for (columns, lines) in [(2, 50), (30, 3), (20, 10)] {
            h.term.resize(TermSize::new(columns, lines));
            h.check_invariants();
        }
        h.feed(&numbers(300));
        h.check_invariants();
        assert!(!h.term.block_lines(BlockId(0)).unwrap().truncated);
    }

    #[test]
    fn random_input_keeps_invariants() {
        let sequences = [
            A,
            B,
            C,
            A,
            B,
            C,
            "\x1b]133;D\x07",
            "\x1b]133;D;1\x07",
            "\r\n",
            "\r\n",
            "\r\n",
            "text",
            "some longer text that wraps",
            "日本語",
            "e\u{301}",
            "\t",
            "\r",
            "\x08",
            "\x1b[2J",
            "\x1b[J",
            "\x1b[1J",
            "\x1b[3J",
            "\x1b[K",
            "\x1b[1K",
            "\x1b[H",
            "\x1b[3;4H",
            "\x1b[5A",
            "\x1b[2B",
            "\x1b[3C",
            "\x1b[L",
            "\x1b[3L",
            "\x1b[M",
            "\x1b[4M",
            "\x1b[2S",
            "\x1b[3T",
            "\x1bM",
            "\x1b[2;4r",
            "\x1b[r",
            "\x1b[1;3r",
            "\x1b[3@",
            "\x1b[2P",
            "\x1b[4h",
            "\x1b[4l",
            "\x1b[?1049h",
            "\x1b[?1049l",
            "\x1b[?1049l",
            "\x1b[3X",
            "\x1b[?7l",
            "\x1b[?7h",
            "\x1b[?3h",
            "\x1bc",
            "\x1b#8",
            "\x1b7",
            "\x1b8",
            "\x1b(0",
            "\x1b(B",
            "\x1b[7m%",
            "\x1b[0m",
            "\x1b]7;file:///tmp\x07",
        ];

        for history in [0, 7, 1000] {
            let config = Config {
                scrolling_history: history,
                output_capture_limit: 500,
                ..Config::default()
            };
            let mut h = Harness::with_config(20, 6, config);
            let mut state = 0x2545_f491_4f6c_dd1du64 + history as u64;
            let mut random = |limit: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 20) as usize % limit
            };

            for step in 0..60_000 {
                match random(200) {
                    0 => h.term.resize(TermSize::new(2 + random(40), 1 + random(12))),
                    1 => h.feed(&numbers(random(400))),
                    2 => h.term.scroll_display(crate::grid::Scroll::Delta(random(20) as i32 - 10)),
                    _ => h.feed(sequences[random(sequences.len())]),
                }
                if step % 16 == 0 {
                    h.check_invariants();
                }
            }

            let rows = h.term.primary_grid().total_lines();
            assert!(h.term.blocks().len() <= 2 * MIN_PRUNE_THRESHOLD + 4 * rows);
            let bytes = h.term.blocks().iter().map(Block::text_bytes).sum::<usize>();
            assert_eq!(h.term.blocks.text_bytes, bytes);
        }
    }

    #[test]
    fn mark_floods_are_cheap() {
        // An active prompt whose mark was scrolled away or erased, below a full history.
        for lose_mark in ["\x1b[2J", "\x1b[H\x1b[M", "\x1b[H\x1b[50L"] {
            let config = Config { scrolling_history: 100_000, ..Config::default() };
            let mut h = Harness::with_config(20, 50, config);
            h.feed(&"\r\n".repeat(100_100));

            let start = Instant::now();
            h.feed(&format!("{A}{lose_mark}{B}").repeat(5_000));
            h.feed(&B.repeat(20_000));
            h.feed(&format!("{A}{B}\r\n{C}\x1b]133;D\x07").repeat(5_000));

            // With a walk through the history per mark this takes minutes.
            assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
        }
    }

    #[test]
    fn block_count_limit() {
        let mut blocks = Blocks::new(0);
        for _ in 0..MAX_BLOCKS + 10 {
            blocks.create();
        }
        blocks.enforce_limits();
        assert_eq!(blocks.len(), MAX_BLOCKS);
        assert_eq!(blocks.iter().next().unwrap().id, BlockId(10));
        assert!(blocks.get(BlockId(9)).is_none());
        assert!(blocks.get(BlockId(10)).is_some());
    }

    #[test]
    fn event_debug() {
        let record = CommandRecord {
            block: BlockId(7),
            command: String::new(),
            cwd: None,
            host: None,
            exit_code: None,
            started_at: SystemTime::UNIX_EPOCH,
            duration: Duration::ZERO,
            output: CapturedOutput::default(),
        };
        assert_eq!(format!("{:?}", Event::CommandFinished(Arc::new(record))), "CommandFinished(7)");
    }
}
