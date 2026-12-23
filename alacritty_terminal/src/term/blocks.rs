//! Claritty: command blocks reported through shell integration.
//!
//! The shell marks prompts and commands with `OSC 133` and announces its working directory with
//! `OSC 7` (see [`claritty_core`] for the wire format). From those the terminal tracks command
//! blocks: the prompt, the command line, its output and its exit status.
//!
//! Where a block sits in the grid is stored in the grid itself, as a [`RowMark`] on the row the
//! prompt starts on and on the row the output starts on. The marks move with the content
//! through scrolling and reflow and disappear with it, so line positions are always derived from
//! the grid rather than stored. Blocks whose marks are all gone are pruned.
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

/// Most rows searched when looking for the marks of the block at the cursor.
const MAX_MARK_SCAN: usize = 10_000;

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
    /// First line of the block: the prompt line, or the output line if there is no prompt.
    pub start: Line,

    /// First line of the prompt, `None` if the shell did not mark one or it was evicted.
    pub prompt: Option<Line>,

    /// Line the output starts on, `None` before the command started, when it shares the prompt
    /// line, or when it was evicted.
    pub output: Option<Line>,

    /// Last line of the block.
    pub end: Line,
}

/// The block whose prompt is showing or whose command is running.
#[derive(Debug)]
struct Active {
    id: BlockId,

    /// Start of the user's input (`B`), as rows below the prompt line and column.
    input_start: Option<(usize, Column)>,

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
        self.active = Some(Active { id, input_start: None, started: None });

        id
    }

    fn remove(&mut self, id: BlockId) {
        if let Some(block) = self.index(id).and_then(|index| self.blocks.remove(index)) {
            self.text_bytes -= block.text_bytes();
        }
    }

    /// Keep only blocks in `live` (sorted) and the active block.
    fn retain_live(&mut self, live: &[BlockId]) {
        let active = self.active.as_ref().map(|active| active.id);
        self.blocks
            .retain(|block| Some(block.id) == active || live.binary_search(&block.id).is_ok());
        self.text_bytes = self.blocks.iter().map(Block::text_bytes).sum();
        self.prune_threshold = max(self.blocks.len() * 2, MIN_PRUNE_THRESHOLD);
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

    /// Block mark of a line of the primary grid.
    pub fn row_mark(&self, line: Line) -> Option<RowMark> {
        let grid = self.primary_grid();
        in_grid(grid, line).then(|| grid[line].mark()).flatten()
    }

    /// Block marks within `lines` of the primary grid, top to bottom.
    ///
    /// This is the cheap way to find the blocks in view: a block covers the lines from its first
    /// mark up to the next mark of another block.
    pub fn row_marks(&self, start: Line, end: Line) -> impl Iterator<Item = (Line, RowMark)> + '_ {
        let grid = self.primary_grid();
        let start = max(start, grid.topmost_line());
        let end = min(end, grid.bottommost_line());
        (start.0..=end.0).map(Line).filter_map(|line| Some((line, grid[line].mark()?)))
    }

    /// The block a line of the primary grid belongs to.
    ///
    /// This searches upward from `line` for the nearest mark, so it is proportional to the
    /// distance to the start of the block. Lines printed after a finished block without a new
    /// prompt following (the shell stopped reporting) count as part of that block.
    pub fn block_at(&self, line: Line) -> Option<BlockId> {
        let grid = self.primary_grid();
        if !in_grid(grid, line) {
            return None;
        }

        let (_, mark) = mark_above(grid, line, usize::MAX)?;
        self.blocks.get(mark.block).map(|block| block.id)
    }

    /// Lines of a block in the primary grid, `None` if none of its marked lines are left.
    pub fn block_lines(&self, id: BlockId) -> Option<BlockLines> {
        let block = self.blocks.get(id)?;
        let grid = self.primary_grid();

        let mut prompt = None;
        let mut output = None;
        let mut next_block = None;
        for line in (grid.topmost_line().0..=grid.bottommost_line().0).rev().map(Line) {
            let Some(mark) = grid[line].mark() else { continue };
            let found = prompt.is_some() || output.is_some();
            if mark.block == id {
                match mark.kind {
                    RowKind::Prompt => prompt = Some(line),
                    RowKind::Output => output = Some(line),
                }
            } else if mark.block > id && !found {
                next_block = Some(line);
            } else if mark.block < id && found {
                break;
            }
        }

        let start = prompt.or(output)?;
        let last_mark = max(prompt, output).unwrap_or(start);
        let end = match next_block {
            Some(next) => next - 1,
            None if block.state != BlockState::Finished => grid.cursor.point.line,
            None => {
                // The cursor sits where the next prompt will be drawn.
                let cursor = grid.cursor.point;
                if cursor.column == 0 && !grid.cursor.input_needs_wrap {
                    cursor.line - 1
                } else {
                    cursor.line
                }
            },
        };

        Some(BlockLines { start, prompt, output, end: max(end, last_mark) })
    }

    /// Start of the block before the one containing `line`, or of the one containing it when
    /// `line` is below its start.
    pub fn prev_prompt(&self, line: Line) -> Option<Line> {
        let grid = self.primary_grid();
        let line = min(line, grid.bottommost_line());
        if line <= grid.topmost_line() {
            return None;
        }

        block_start_above(grid, line - 1)
    }

    /// Start of the first block below `line`.
    pub fn next_prompt(&self, line: Line) -> Option<Line> {
        let grid = self.primary_grid();
        let line = max(line, grid.topmost_line());

        let mut previous = mark_above(grid, min(line, grid.bottommost_line()), usize::MAX);
        for line in (line.0 + 1..=grid.bottommost_line().0).map(Line) {
            let Some(mark) = grid[line].mark() else { continue };
            let continues_block = mark.kind == RowKind::Output
                && previous.is_some_and(|(_, previous)| {
                    previous.block == mark.block && previous.kind == RowKind::Prompt
                });
            if !continues_block {
                return Some(line);
            }
            previous = Some((line, mark));
        }

        None
    }

    /// Output of a block as currently shown in the primary grid.
    ///
    /// `None` if the block has no output line left in the grid or its command has not started.
    pub fn block_output_text(&self, id: BlockId) -> Option<String> {
        let block = self.blocks.get(id)?;
        if block.state == BlockState::Prompt {
            return None;
        }

        let lines = self.block_lines(id)?;
        let output = lines.output?;
        if lines.end < output {
            return Some(String::new());
        }

        let grid = self.primary_grid();
        let end = Point::new(lines.end, grid.last_column());
        let mut text = self.grid_text(grid, Point::new(output, Column(0)), end);
        let trimmed = text.trim_end_matches(['\n', ' ']).len();
        text.truncate(trimmed);
        Some(text)
    }

    /// The primary grid, which is where blocks live.
    fn primary_grid(&self) -> &Grid<Cell> {
        if self.mode.contains(TermMode::ALT_SCREEN) { &self.inactive_grid } else { &self.grid }
    }

    fn primary_grid_mut(&mut self) -> &mut Grid<Cell> {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            &mut self.inactive_grid
        } else {
            &mut self.grid
        }
    }

    /// Text of `grid` from `start` to `end` inclusive, with trailing blanks removed from lines.
    fn grid_text(&self, grid: &Grid<Cell>, start: Point, end: Point) -> String {
        let mut text = String::new();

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

    /// Drop blocks whose marks are no longer in the grid.
    pub(super) fn sweep_blocks(&mut self) {
        let grid = self.primary_grid();
        let mut live: Vec<BlockId> = (grid.topmost_line().0..=grid.bottommost_line().0)
            .filter_map(|line| grid[Line(line)].mark())
            .map(|mark| mark.block)
            .collect();
        live.sort_unstable();
        live.dedup();

        self.blocks.retain_live(&live);
    }

    /// `OSC 133 ; A`: a prompt starts on the cursor line.
    fn prompt_start(&mut self) {
        let line = self.grid.cursor.point.line;

        if let Some(id) = self.blocks.active.as_ref().map(|active| active.id) {
            let prompt_mark = RowMark { block: id, kind: RowKind::Prompt };
            match self.blocks.active_state() {
                // The prompt was redrawn in place.
                Some(BlockState::Prompt) if self.grid[line].mark() == Some(prompt_mark) => {
                    if let Some(active) = &mut self.blocks.active {
                        active.input_start = None;
                    }
                    return;
                },
                // The prompt was abandoned without the shell telling us.
                Some(BlockState::Prompt) => self.discard_active(),
                // The command ended without the shell telling us.
                Some(BlockState::Running) => self.finish_active(None),
                _ => self.blocks.active = None,
            }
        }

        let id = self.create_block();
        self.set_row_mark(line, RowMark { block: id, kind: RowKind::Prompt });
    }

    /// `OSC 133 ; B`: the user's input starts at the cursor.
    fn input_start(&mut self) {
        if self.blocks.active_state() != Some(BlockState::Prompt) {
            self.prompt_start();
        }

        let Some(id) = self.blocks.active.as_ref().map(|active| active.id) else { return };
        let mut cursor = self.grid.cursor.point;
        if self.grid.cursor.input_needs_wrap {
            cursor = Point::new(cursor.line + 1, Column(0));
        }

        let prompt_mark = RowMark { block: id, kind: RowKind::Prompt };
        let input_start = match mark_above(&self.grid, self.grid.cursor.point.line, MAX_MARK_SCAN) {
            Some((line, mark)) if mark == prompt_mark => {
                Some(((cursor.line - line).0 as usize, cursor.column))
            },
            _ => None,
        };

        if let Some(active) = &mut self.blocks.active {
            active.input_start = input_start;
        }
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
        let line = self.grid.cursor.point.line;

        let command = command.or_else(|| self.read_back_command(id));
        let command = command.map(|command| truncate(command.trim(), MAX_COMMAND_BYTES));
        let command = command.filter(|command| !command.is_empty());

        // A row has room for one mark; output starting on the prompt line keeps the prompt's.
        let prompt_mark = RowMark { block: id, kind: RowKind::Prompt };
        if self.grid[line].mark() != Some(prompt_mark) {
            self.set_row_mark(line, RowMark { block: id, kind: RowKind::Output });
        }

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
        }

        let capture_limit = self.blocks.capture_limit;
        self.blocks.capture = (capture_limit > 0).then(|| Capture::new(capture_limit));

        self.blocks.enforce_limits();
    }

    /// `OSC 133 ; D`: the command finished.
    fn command_end(&mut self, exit_code: Option<i32>) {
        match self.blocks.active_state() {
            Some(BlockState::Running) => self.finish_active(exit_code),
            // Nothing ran: an empty command line or an interrupted prompt.
            Some(BlockState::Prompt) => self.discard_active(),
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

    /// Forget the active block and its marks, it never ran a command.
    fn discard_active(&mut self) {
        let Some(active) = self.blocks.active.take() else { return };
        self.blocks.capture = None;
        self.blocks.remove(active.id);

        // The block is the newest one, so its marks are at the bottom.
        let grid = self.primary_grid_mut();
        let bottom = grid.bottommost_line();
        let top = max(grid.topmost_line(), bottom - MAX_MARK_SCAN);
        for line in (top.0..=bottom.0).rev().map(Line) {
            match grid[line].mark() {
                Some(mark) if mark.block == active.id => grid[line].set_mark(None),
                Some(_) => break,
                None => (),
            }
        }
    }

    /// Mark a line of the active grid.
    fn set_row_mark(&mut self, line: Line, mark: RowMark) {
        self.grid[line].set_mark(Some(mark));
        let columns = self.columns();
        self.damage.damage_line(line.0 as usize, 0, columns - 1);
    }

    /// Read the command line back from the grid, between `B` and the cursor.
    fn read_back_command(&self, id: BlockId) -> Option<String> {
        let (rows, column) = self.blocks.active.as_ref()?.input_start?;

        let cursor = &self.grid.cursor;
        let prompt_mark = RowMark { block: id, kind: RowKind::Prompt };
        let (prompt_line, _) = mark_above(&self.grid, cursor.point.line, MAX_MARK_SCAN)
            .filter(|(_, mark)| *mark == prompt_mark)?;

        let start = Point::new(prompt_line + rows, column);
        let end = if cursor.input_needs_wrap {
            cursor.point
        } else if cursor.point.column > 0 {
            Point::new(cursor.point.line, cursor.point.column - 1)
        } else {
            Point::new(cursor.point.line - 1, self.last_column())
        };

        if end < start || start.line > self.bottommost_line() {
            return None;
        }

        Some(self.grid_text(&self.grid, start, end))
    }
}

/// Whether `line` is within the grid.
fn in_grid(grid: &Grid<Cell>, line: Line) -> bool {
    line >= grid.topmost_line() && line <= grid.bottommost_line()
}

/// The nearest marked line at or above `line`, searching at most `limit` lines.
fn mark_above(grid: &Grid<Cell>, line: Line, limit: usize) -> Option<(Line, RowMark)> {
    let line = min(line, grid.bottommost_line());
    let top =
        max(grid.topmost_line().0, line.0.saturating_sub(min(limit, i32::MAX as usize) as i32));
    (top..=line.0).rev().map(Line).find_map(|line| Some((line, grid[line].mark()?)))
}

/// First line of the block containing `line`.
fn block_start_above(grid: &Grid<Cell>, line: Line) -> Option<Line> {
    let (line, mark) = mark_above(grid, line, usize::MAX)?;
    if mark.kind == RowKind::Output && line > grid.topmost_line() {
        let prompt = RowMark { block: mark.block, kind: RowKind::Prompt };
        if let Some((prompt_line, _)) =
            mark_above(grid, line - 1, usize::MAX).filter(|(_, mark)| *mark == prompt)
        {
            return Some(prompt_line);
        }
    }
    Some(line)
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

        fn row_text(&self, line: i32) -> String {
            let grid = self.term.primary_grid();
            let end = Point::new(Line(line), grid.last_column());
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
        RowMark { block: BlockId(id), kind: RowKind::Prompt }
    }

    fn output_mark(id: u64) -> RowMark {
        RowMark { block: BlockId(id), kind: RowKind::Output }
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
    fn multi_line_command_read_back() {
        let mut h = Harness::new(10, 10);
        h.prompt();

        // Input wrapping over three rows, then a continuation line.
        h.feed("echo 0123456789abcdef \\\r\n> next\r\n");
        h.feed(C);
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, "echo 0123456789abcdef \\\n> next");
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().output, Some(Line(4)));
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
        assert!(h.term.blocks().is_empty());
        assert_eq!(h.term.last_finished_block(), None);
        assert!(h.marks().is_empty());

        // A stray D without any block does nothing either.
        h.feed("\x1b]133;D;1\x07");
        assert!(h.records().is_empty());

        h.prompt();
        assert_eq!(h.term.blocks().active().unwrap().id, BlockId(1));
        assert_eq!(h.marks(), vec![(1, prompt_mark(1))]);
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

        // A prompt drawn on a new line replaces the abandoned one.
        h.feed(&format!("^C\r\n{A}$ {B}"));
        assert_eq!(h.term.blocks().len(), 1);
        assert_eq!(h.marks(), vec![(1, prompt_mark(1))]);
        assert!(h.records().is_empty());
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
            Some(BlockLines { start: Line(0), prompt: None, output: Some(Line(0)), end: Line(0) })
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
        let alt_marks = (0..10).filter(|&line| h.term.grid()[Line(line)].mark().is_some()).count();
        assert_eq!(alt_marks, 0);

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
        assert_eq!(h.marks(), vec![(0, prompt_mark(4))]);
        for id in 0..4 {
            assert_eq!(h.term.block_lines(BlockId(id)), None);
            assert_eq!(h.term.block_output_text(BlockId(id)), None);
        }

        // Blocks cleared away are pruned, except the one `clear` ran in, which was still running
        // when its marks went; it goes with the next sweep.
        let ids: Vec<_> = h.term.blocks().iter().map(|block| block.id).collect();
        assert_eq!(ids, [BlockId(3), BlockId(4)]);
        h.term.sweep_blocks();
        let ids: Vec<_> = h.term.blocks().iter().map(|block| block.id).collect();
        assert_eq!(ids, [BlockId(4)]);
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
        assert!(h.marks().is_empty());
        assert_eq!(h.term.blocks().len(), 1);

        h.feed("done\r\n\x1b]133;D;0\x07");
        let record = h.last_record();
        assert_eq!(record.command, "reset");
        assert_eq!(record.output.text, "done\n");
        assert_eq!(h.term.block_lines(BlockId(1)), None);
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
        h.feed(&format!("{C}x\r\n0123456789X{A}"));
        assert_eq!(h.marks(), vec![(0, output_mark(0)), (2, prompt_mark(1))]);

        h.term.resize(TermSize::new(20, 10));
        assert_eq!(h.marks(), vec![(0, output_mark(0)), (1, prompt_mark(1))]);
        assert_eq!(h.row_text(1), "0123456789X");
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
