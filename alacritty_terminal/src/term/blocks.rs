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
//! # Context rows
//!
//! When something about the context of a prompt changed, the shell prints an empty row in front of
//! it and marks that. The row belongs to the block of the prompt. It is a row like any other, and
//! what the user interface draws there comes from the [`Block`]. A block has one such row at most:
//! when the prompt is drawn again with a new one the old one becomes a part of the earlier drawing.
//!
//! # Cost of queries
//!
//! [`Term::visible_blocks`], [`Term::block_at`] and [`Term::row_marks`] are bounded by the number
//! of rows on the screen (or asked for) plus a constant, so they can be used for every frame. So
//! are the lookups by id. [`Term::block_lines`], [`Term::block_output_text`],
//! [`Term::prev_prompt`] and [`Term::next_prompt`] may walk the whole history and are meant for
//! user actions.
//!
//! # Forged marks
//!
//! Any program can print marks, and a mark costs it next to nothing: it can have the same text read
//! back from the screen as the command line over and over, or have a cursor movement captured as a
//! long line of blanks. The size of blocks and records is limited, and so is the number of records
//! with such text: after [`MAX_FULL_RECORDS`] within [`BURST_PERIOD`], further ones only have what
//! the shell reported. Commands and blocks beyond that are still tracked and reported as usual. It
//! takes longer than that for a shell to run as many commands, and pasting more of them only costs
//! their output in the history.
//!
//! # Scopes
//!
//! A command can start another shell, which opens a [scope](super::scopes). While one is open:
//!
//! - The block of the command that opened it, its header, is in [`BlockState::Scope`]. It stays the
//!   active block until the shell inside says something, with everything printed being its output.
//! - The first `A`, `B`, `C` or `P ; k=c` after that is from the shell inside. The header is set
//!   aside, along with the output captured so far, and a block in the scope starts. From there on
//!   marks mean what they always do. A shell announced not to have the integration has to report
//!   itself first (`here`), its marks are ignored until then.
//! - `D` does not end the header, as it is still running.
//! - The scope is closed by its `exit`, or by a sign of a shell further out: its prompt (`here`), or
//!   that it opens another scope. The scopes within are closed first. Whatever ran in them ends
//!   without a status, and the header continues to run. Its own shell reports its end as usual.
//! - Rows of a block are never interrupted by others. So what the header prints after a scope with
//!   blocks gets a block of its own, which [continues](Block::continues) the header: a copy with
//!   its own rows, that ends with it. There is only a single record for all of that. It is started by
//!   `exit`, as an outer shell that shows its prompt is not followed by more output.
//!
//! `here` of an unknown shell while a command runs is from one that nobody announced, so the scope
//! is inferred from the command line. Without a scope that has any use for it, a mark means what it
//! would mean if there were no scopes.
//!
//! All of this can be forged like other marks. A scope is only opened by a running command, within a
//! shell that did report itself, so that the next prompt of that shell closes it.
//!
//! All line based queries refer to the primary screen; blocks never live on the alternate screen.

use std::cmp::{max, min};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use claritty_core::scope::{ScopeEnter, infer_scope};
use claritty_core::{
    BlockId, BlockState, CommandFlags, CommandRecord, EnvironmentKey, RowKind, ScopeId, ScopeMark,
    ScopeReason, ScopeTarget, ShellEnvironment, ShellMark, WorkingDirectory, parse_shell_mark,
    parse_working_directory,
};
use log::debug;

use crate::event::{Event, EventListener};
use crate::grid::{Dimensions, Grid, RowMark};
use crate::index::{Column, Line, Point};
use crate::term::capture::Capture;
use crate::term::cell::{Cell, Flags, LineLength};
use crate::term::scopes::{Integration, MAX_OPEN_SCOPES, Name, Scope, Scopes, Surroundings};
use crate::term::{Term, TermMode};
use crate::vte::ansi::Handler;

mod plain;
mod typed;

pub use typed::TypedLine;

/// Longest command line kept, in bytes.
pub const MAX_COMMAND_BYTES: usize = 32 * 1024;

/// Most blocks kept at once.
const MAX_BLOCKS: usize = 10_000;

/// Most bytes of text (commands, paths, hosts, environments) kept across all blocks.
const MAX_BLOCK_TEXT_BYTES: usize = 8 * 1024 * 1024;

/// Number of blocks below which no sweep for evicted blocks is done.
const MIN_PRUNE_THRESHOLD: usize = 64;

/// Longest command line read back from the screen, in bytes.
///
/// Unlike one the shell reports this costs the sender next to nothing, as the text may have been
/// on the screen before.
const MAX_READ_BACK_BYTES: usize = 4096;

/// Longest working directory path accepted from `OSC 7`, in bytes.
///
/// Every command keeps a copy, so this is well below what the system allows.
const MAX_PATH_BYTES: usize = 1024;

/// Longest host name accepted from `OSC 7`, in bytes.
const MAX_HOST_BYTES: usize = 255;

/// Most rows searched for the prompt when reading back a command line.
const MAX_COMMAND_ROWS: usize = 10_000;

/// Most finished commands reported within [`BURST_PERIOD`] with text that is not known to have cost
/// the sender as much, see the [module documentation](self).
const MAX_FULL_RECORDS: usize = 200;

/// Period over which finished commands are counted, starting with one of them.
const BURST_PERIOD: Duration = Duration::from_secs(1);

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

    /// Innermost scope at the time the prompt was drawn.
    pub scope: ScopeId,

    /// Scopes around that one: none for commands in the first shell.
    pub depth: usize,

    /// The scope may be another one, see [`Scope::is_uncertain`]. Decided when the command starts.
    pub is_uncertain: bool,

    /// The block whose command printed this, if this is only what it printed after a scope that it
    /// opened was left. Everything but the rows is the same as over there.
    pub continues: Option<BlockId>,

    /// The last scope the command opened, if it did.
    pub launched: Option<ScopeId>,

    /// Command line, once the command was started.
    pub command: Option<String>,

    /// What the first word of the command line stands for, if the shell reported it as an alias.
    pub alias: Option<String>,

    /// Working directory, as last reported when the prompt or the command started.
    pub cwd: Option<PathBuf>,

    /// Host the shell reported along with the working directory.
    pub host: Option<String>,

    /// What the shell reported about its environment when the prompt or the command started.
    /// Successive blocks share it while it stays the same.
    pub environment: Arc<ShellEnvironment>,

    /// Whether the command runs in production, and was confirmed. While the prompt is showing only
    /// the former.
    pub flags: CommandFlags,

    /// Which of the scopes around it are production, see [`RowDepth::production`].
    pub(super) production_levels: u16,

    /// Why there is a context row in front of the prompt, as far as the block before tells.
    pub context_change: Option<ContextChange>,

    /// Exit status, once finished and when the shell reported one.
    pub exit_code: Option<i32>,

    /// Wall clock time at which the command started.
    pub started_at: Option<SystemTime>,

    /// How long the command ran, once finished.
    pub duration: Option<Duration>,

    /// Whether zsh put its mark for output without a trailing line feed behind the output.
    eol_mark: bool,
}

/// The most important thing that is not the same as in the previous block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextChange {
    Scope(ScopeChange),
    Host,
    Directory,
    Branch,
    Environment(EnvironmentKey),
}

/// A shell inside of another was started or left, see [`Term::scope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeChange {
    Entered(ScopeId),
    Left(ScopeId),
}

impl Block {
    fn new(
        id: BlockId,
        (scope, depth): (ScopeId, usize),
        cwd: Option<PathBuf>,
        host: Option<String>,
        environment: Arc<ShellEnvironment>,
    ) -> Self {
        Self {
            id,
            state: BlockState::Prompt,
            scope,
            depth,
            is_uncertain: false,
            continues: None,
            launched: None,
            command: None,
            alias: None,
            cwd,
            host,
            environment,
            flags: CommandFlags::default(),
            production_levels: 0,
            context_change: None,
            exit_code: None,
            started_at: None,
            duration: None,
            eol_mark: false,
        }
    }

    /// Git branch of the working directory, or the short hash of a detached `HEAD`.
    pub fn branch(&self) -> Option<&str> {
        self.environment.branch.as_deref()
    }

    /// What changed since `previous`. Something that was not reported there did not change.
    fn context_change(&self, previous: &Self) -> Option<ContextChange> {
        if previous.host.is_some() && self.host != previous.host {
            Some(ContextChange::Host)
        } else if previous.cwd.is_some() && self.cwd != previous.cwd {
            Some(ContextChange::Directory)
        } else if self.branch() != previous.branch() {
            Some(ContextChange::Branch)
        } else {
            self.environment.changed(&previous.environment).map(ContextChange::Environment)
        }
    }

    /// Bytes of text held by this block, for the memory budget.
    fn text_bytes(&self) -> usize {
        self.command.as_ref().map_or(0, String::len)
            + self.alias.as_ref().map_or(0, String::len)
            + self.cwd.as_ref().map_or(0, |cwd| cwd.as_os_str().len())
            + self.host.as_ref().map_or(0, String::len)
            + self.environment.text_bytes()
    }
}

/// Lines of a block in the primary grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockLines {
    /// First line of the block that is left in the grid.
    pub start: Line,

    /// The empty line in front of the prompt that shows the context, if there is one.
    pub context: Option<Line>,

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

    /// The context row, if within the range. The prompt follows below.
    pub context: Option<Line>,

    /// Line the prompt starts on, if within the range.
    pub prompt: Option<Line>,

    /// Line the output starts on, if within the range.
    pub output: Option<Line>,
}

/// How deep in scopes the block of a line is, see [`Term::row_depths`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RowDepth {
    pub depth: usize,

    /// Whether it is in the innermost scope that is open, and that is not the first shell.
    pub is_current: bool,

    /// Which of the scopes around the line are production, as bits. The lowest one is for the
    /// outermost scope.
    pub production: u16,
}

/// Where a block sits in the grid.
struct Extent {
    start: Point,
    context: Option<Line>,
    prompt: Option<Line>,
    output: Option<Point>,

    /// First cell behind the block.
    end: Point,
    truncated: bool,
}

/// The block whose prompt is showing or whose command is running.
#[derive(Debug)]
pub(super) struct Active {
    id: BlockId,

    /// Start of the user's input (`B`), as rows below the prompt line and column.
    input_start: Option<(usize, Column)>,

    /// What was on the row behind the start of the input at that time, if anything.
    behind_input: Option<String>,

    /// Column the right prompt starts at and its text, once the shell marked both of its ends.
    right_prompt: Option<(Column, String)>,

    /// Where a right prompt started whose end was not marked yet.
    right_prompt_start: Option<Point>,

    /// The line being typed, if the shell reports it.
    reported: typed::Reported,

    /// Whether the mark of the prompt was cleared off the screen.
    prompt_erased: bool,

    /// Whether the shell marked a context row.
    has_context: bool,

    /// When the command started (`C`).
    started: Option<Instant>,

    /// Where the input started, if it is only a guess that the command did.
    guessed_from: Option<Option<(usize, Column)>>,

    /// The command has several lines, and the shell does not say what it is.
    is_continued: bool,

    /// Whether the command line was read back from the screen, as the shell did not report it.
    read_back: bool,

    /// There are blocks below, of a scope the command opened. It gets no more rows.
    has_inner_blocks: bool,

    /// The block that gets them instead.
    continuation: Option<BlockId>,

    /// Lowest line the cursor was moved up from while the command is running. A progress display
    /// drawing over itself does not make the block any shorter.
    output_end: Option<Line>,
}

impl Active {
    /// The block that gets the rows of what is printed.
    fn printing(&self) -> BlockId {
        self.continuation.unwrap_or(self.id)
    }
}

/// Counts finished commands, to notice when there are too many to be real.
#[derive(Debug, Default)]
struct Burst {
    /// When the current period started.
    start: Option<Instant>,
    count: usize,
}

impl Burst {
    /// Count a command that finished at `now`, returning whether it is one too many.
    fn count(&mut self, now: Instant) -> bool {
        if self.start.is_none_or(|start| now.duration_since(start) >= BURST_PERIOD) {
            *self = Self { start: Some(now), count: 0 };
        }
        self.count += 1;
        self.count > MAX_FULL_RECORDS
    }
}

/// Start of the user's input relative to the prompt, in terms that reflow does not change.
pub(super) struct InputOffset {
    /// Lines between them that did not soft wrap.
    lines: usize,

    /// Cells from the prompt, or from the start of the line if it is another one.
    cells: usize,
}

/// Command blocks of a terminal.
#[derive(Debug)]
pub struct Blocks {
    /// Known blocks, ordered by id.
    blocks: VecDeque<Block>,
    next_id: u64,
    active: Option<Active>,

    /// Whether any of the blocks may be in a scope.
    is_nested: bool,
    pub(super) scopes: Scopes,
    last_finished: Option<BlockId>,
    working_directory: Option<WorkingDirectory>,

    /// Host as last reported, which is known even if the working directory was not usable.
    host: Option<String>,

    /// Environment as last reported.
    environment: Arc<ShellEnvironment>,

    /// Home directory the shell reported, unless a command ran since then: that may have been
    /// another shell, which does not report it.
    shell_home: Option<String>,

    /// What happened to the scopes since the last command started, for the next context row.
    scope_change: Option<ScopeChange>,

    /// Output capture of the running command.
    pub(super) capture: Option<Capture>,
    capture_limit: usize,

    /// The alternate screen of a program in a scope was left showing when that was closed.
    pub(super) has_foreign_screen: bool,

    /// Number of blocks above which the next new block triggers a sweep for evicted blocks.
    prune_threshold: usize,

    /// Bytes of text held by all blocks.
    text_bytes: usize,

    burst: Burst,

    /// For shells that do not say when a command starts.
    enters: plain::Enters,
}

impl Blocks {
    pub(super) fn new(capture_limit: usize) -> Self {
        Self {
            blocks: VecDeque::new(),
            next_id: 0,
            active: None,
            is_nested: false,
            scopes: Scopes::new(),
            last_finished: None,
            working_directory: None,
            host: None,
            environment: Arc::default(),
            shell_home: None,
            scope_change: None,
            capture: None,
            capture_limit,
            has_foreign_screen: false,
            prune_threshold: MIN_PRUNE_THRESHOLD,
            text_bytes: 0,
            burst: Burst::default(),
            enters: Default::default(),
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

    /// Environment as last reported by the shell. Empty if it does not do that.
    pub fn environment(&self) -> &ShellEnvironment {
        &self.environment
    }

    fn cwd(&self) -> Option<PathBuf> {
        self.working_directory.as_ref().map(|working_directory| working_directory.path.clone())
    }

    fn index(&self, id: BlockId) -> Option<usize> {
        self.blocks.binary_search_by_key(&id, |block| block.id).ok()
    }

    pub(super) fn get_mut(&mut self, id: BlockId) -> Option<&mut Block> {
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

        let depth = self.scopes.depth() - 1;
        self.is_nested |= depth > 0;
        let scope = &self.scopes.top().scope;
        let mut block = Block::new(
            id,
            (scope.id, depth),
            self.cwd(),
            self.host.clone(),
            self.environment.clone(),
        );
        block.is_uncertain = scope.is_uncertain;
        self.text_bytes += block.text_bytes();
        self.blocks.push_back(block);
        self.active = Some(Active {
            id,
            input_start: None,
            behind_input: None,
            right_prompt: None,
            right_prompt_start: None,
            reported: None,
            prompt_erased: false,
            has_context: false,
            started: None,
            read_back: false,
            guessed_from: None,
            is_continued: false,
            has_inner_blocks: false,
            continuation: None,
            output_end: None,
        });

        id
    }

    /// Keep only blocks in `live` (sorted), the active block and the headers of open scopes.
    fn retain_live(&mut self, live: &[BlockId], rows: usize) {
        let active = self.active.as_ref().map(|active| [active.id, active.printing()]);
        let scopes = &self.scopes;
        self.blocks.retain(|block| {
            active.is_some_and(|active| active.contains(&block.id))
                || live.binary_search(&block.id).is_ok()
                || scopes.is_header(block.id)
        });
        self.text_bytes = self.blocks.iter().map(Block::text_bytes).sum();
        self.is_nested = self.blocks.iter().any(|block| block.depth > 0);
        self.prune_threshold =
            max(self.blocks.len() * 2, MIN_PRUNE_THRESHOLD).max(rows / ROWS_PER_BLOCK);
    }

    /// Drop the oldest blocks while over the memory limits.
    fn enforce_limits(&mut self) {
        while self.blocks.len() > 1
            && (self.blocks.len() > MAX_BLOCKS || self.text_bytes > MAX_BLOCK_TEXT_BYTES)
        {
            // Those that opened a scope are still needed. There are few of them, and the newest
            // block is none if it is in one.
            let last = self.blocks.len() - 1;
            let oldest = self.blocks.iter().take(last).position(|b| !self.scopes.is_header(b.id));
            let Some(block) = oldest.and_then(|index| self.blocks.remove(index)) else { break };
            self.text_bytes -= block.text_bytes();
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

    /// Environment of the shell as it last reported it: the branch, a Nix shell, cloud profiles.
    pub fn shell_environment(&self) -> &ShellEnvironment {
        self.blocks.environment()
    }

    /// Home directory of the shell whose prompt is showing, if it reported one.
    pub fn shell_home(&self) -> Option<&str> {
        self.blocks.shell_home.as_deref()
    }

    /// Shells that are open, each started from the one before. The first one is always there.
    pub fn scopes(&self) -> impl DoubleEndedIterator<Item = &Scope> + ExactSizeIterator {
        self.blocks.scopes.open()
    }

    /// The innermost scope, where the next command runs.
    pub fn current_scope(&self) -> &Scope {
        &self.blocks.scopes.top().scope
    }

    /// Look up a scope, `None` once it was closed and many others were since then.
    pub fn scope(&self, id: ScopeId) -> Option<&Scope> {
        self.blocks.scopes.get(id)
    }

    /// The most recently finished block, while it is still known.
    pub fn last_finished_block(&self) -> Option<BlockId> {
        self.blocks.last_finished().map(|block| block.id)
    }

    /// Where context rows, prompts and outputs start within `start..=end` of the primary grid, top to bottom.
    ///
    /// A line has several marks when the output of a block ends on the line the next one starts on. The rows above the first mark belong to [`Self::block_at`] of `start`. The cost is
    /// proportional to the number of lines.
    pub fn row_marks(&self, start: Line, end: Line) -> impl Iterator<Item = (Line, RowMark)> + '_ {
        let grid = self.primary_grid();
        let start = max(start, grid.topmost_line());
        let end = min(end, grid.bottommost_line());
        (start.0..=end.0)
            .map(Line)
            .flat_map(|line| grid.marks(line).iter().map(move |mark| (line, mark)))
            .filter(|(_, mark)| !mark.continued)
    }

    /// The block a line of the primary grid belongs to.
    ///
    /// When the output of a block ends on the line the next prompt starts on, this is the block
    /// of the prompt. Lines printed after a finished block without a new prompt following (the
    /// shell stopped reporting) count as part of that block, blank lines below the cursor do not
    /// belong to any.
    ///
    /// The cost is bounded by the size of the screen.
    pub fn block_at(&self, line: Line) -> Option<BlockId> {
        let grid = self.primary_grid();
        if line < grid.topmost_line() || line > grid.bottommost_line() {
            return None;
        }

        let (mark_line, mark) = grid.owner_at(line)?;

        // Nothing was printed below the end of the last block.
        if line >= grid.cursor.point.line && !self.marked_below(line) {
            let end = self.content_end(mark.block, Point::new(mark_line, mark.column));
            if Point::new(line, Column(0)) >= end {
                return None;
            }
        }

        self.blocks.get(mark.block).map(|block| block.id)
    }

    /// Whether a block starts below `line`, looking at the rows on the screen only.
    fn marked_below(&self, line: Line) -> bool {
        let grid = self.primary_grid();
        let first = max(line.0 + 1, 0);
        (first..=grid.bottommost_line().0).any(|line| !grid.marks(Line(line)).is_empty())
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
        let above = grid.owner_at(start - 1).or_else(|| {
            // At the top of the grid this is the block cut off by eviction.
            grid.marks_up(start, 0).last().filter(|(_, mark)| mark.continued)
        });
        let new_block = |id, first| {
            let (context, prompt, output) = (None, None, None);
            VisibleBlock { id, first, last: end, context, prompt, output }
        };

        let mut last_mark = Point::new(start, Column(0));
        if let Some((line, mark)) = above {
            last_mark = Point::new(line, mark.column);
            visible.push(new_block(mark.block, start));
        }

        // Where the output of the last block in the list starts.
        let mut output = None;

        // End the last block in front of `end`, removing it without anything in front of that.
        let close = |visible: &mut Vec<VisibleBlock>, output: Option<Point>, end: Point| {
            let Some(block) = visible.last_mut() else { return };
            let last = if end.column > 0 { end.line } else { end.line - 1 };
            block.last = min(block.last, last);
            block.context = block.context.filter(|context| *context <= block.last);
            block.prompt = block.prompt.filter(|prompt| *prompt <= block.last);
            block.output = output.filter(|output| *output < end).map(|output| output.line);
            if block.last < block.first {
                visible.pop();
            }
        };

        for (line, mark) in self.row_marks(start, end) {
            last_mark = Point::new(line, mark.column);
            if visible.last().is_none_or(|block| block.id != mark.block) {
                close(&mut visible, output.take(), last_mark);
                visible.push(new_block(mark.block, line));
            }

            match (mark.kind, visible.last_mut()) {
                // Prompts above it are earlier drawings.
                (RowKind::Context, Some(block)) => {
                    (block.context, block.prompt) = (Some(line), None);
                },
                (RowKind::Prompt, Some(block)) => block.prompt = Some(line),
                (RowKind::Output, _) => output = Some(last_mark),
                (_, None) => (),
            }
        }

        // The last one ends at the cursor, unless there are others below the range.
        if let Some(id) = visible.last().map(|block| block.id) {
            let bottom = Point::new(grid.bottommost_line() + 1, Column(0));
            let end = if self.marked_below(end) { bottom } else { self.content_end(id, last_mark) };
            close(&mut visible, output, end);
        }

        visible.retain(|block| self.blocks.get(block.id).is_some());
        visible
    }

    /// How deep in scopes the lines `start..=end` of the primary grid are, top to bottom.
    ///
    /// Lines have the depth of the block they belong to, which never changes, and those behind the
    /// end of a block that of the block. The command that opened a scope is not in it.
    ///
    /// `None` if no block is in a scope, which costs nothing to find out. Otherwise the cost is
    /// proportional to the number of lines, plus the bounded cost of finding the block at the top.
    pub fn row_depths(
        &self,
        start: Line,
        end: Line,
    ) -> Option<impl Iterator<Item = RowDepth> + '_> {
        if !self.blocks.is_nested {
            return None;
        }

        let grid = self.primary_grid();
        let current = self.current_scope();
        let depth_of = move |mark: RowMark| {
            let block = self.blocks.get(mark.block)?;
            // The header runs for as long as the scope is open, so blocks behind it are in the
            // scope, or in others that were opened from it. Or in one the same command opened
            // before.
            let is_current = current.header.is_some_and(|header| block.id > header)
                && (block.scope == current.id || block.depth >= self.blocks.scopes.depth());
            let production = block.production_levels;
            Some(RowDepth { depth: block.depth, is_current, production })
        };

        let start = max(start, grid.topmost_line());
        let end = min(end, grid.bottommost_line());
        let above = grid.owner_at(start).and_then(|(_, mark)| depth_of(mark));
        let mut depth = above.unwrap_or_default();
        Some((start.0..=end.0).map(move |line| {
            // The block of a prompt behind the output of another one gets the line.
            let mark = grid.marks(Line(line)).iter().next_back();
            depth = mark.and_then(depth_of).unwrap_or(depth);
            depth
        }))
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
            context: extent.context.filter(|context| *context <= end),
            prompt: extent.prompt.filter(|prompt| *prompt <= end),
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

        let mut context = None;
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
                RowKind::Context if !mark.continued => context = context.or(Some(line)),
                RowKind::Prompt if !mark.continued && context.is_none() => {
                    prompt = prompt.or(Some(line));
                },
                RowKind::Context | RowKind::Prompt => (),
                RowKind::Output => output = Some(point),
            }
        }

        let (start, truncated) = first?;
        let end = next.unwrap_or_else(|| self.content_end(id, last.unwrap_or(start)));
        Some(Extent { start, context, prompt, output, end, truncated })
    }

    /// First cell behind the last block in the grid, whose last mark is at `last_mark`.
    fn content_end(&self, id: BlockId, last_mark: Point) -> Point {
        let grid = self.primary_grid();
        let mut cursor = grid.cursor.point;
        cursor.column += usize::from(grid.cursor.input_needs_wrap);
        let active = self.blocks.active.as_ref().filter(|active| active.printing() == id);

        if cursor < last_mark {
            // The cursor was moved up, so it says nothing about the end.
            Point::new(grid.bottommost_line() + 1, Column(0))
        } else if let Some(active) = active {
            let last = active.output_end.map_or(cursor.line, |line| max(line, cursor.line));
            Point::new(min(last, grid.bottommost_line()) + 1, Column(0))
        } else {
            // The cursor sits where the next prompt will be drawn.
            cursor
        }
    }

    /// Start of the block before the one containing `line`, or of the one containing it when
    /// `line` is below its start. This is the context row if there is one.
    ///
    /// Prompts that never ran a command are skipped. This may walk the whole history.
    pub fn prev_prompt(&self, line: Line) -> Option<Line> {
        let grid = self.primary_grid();
        let line = min(line, grid.bottommost_line());
        if line <= grid.topmost_line() {
            return None;
        }

        // Skip earlier drawings of the prompt when starting from one.
        let current = grid.marks(line).get(RowKind::Prompt).map(|mark| mark.block);

        let mut marks = grid
            .marks_up(line - 1, usize::MAX)
            .skip_while(|(_, mark)| Some(mark.block) == current)
            .skip_while(|(_, mark)| !self.is_jump_target(*mark))
            .peekable();
        let (mut start, first) = *marks.peek()?;
        let mut in_prompt = false;
        for (line, mark) in marks.take_while(|(_, mark)| mark.block == first.block) {
            // Above the prompt there is its context row, or else an earlier drawing.
            if in_prompt && (mark.kind != RowKind::Context || mark.continued) {
                break;
            }
            start = line;
            in_prompt = mark.kind != RowKind::Output && !mark.continued;
            if in_prompt && mark.kind == RowKind::Context {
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

        // When the prompt was drawn several times, go to the last one, or its context row.
        let mut above = first.kind;
        for (line, mark) in
            marks.take_while(|(_, mark)| mark.block == first.block && mark.kind != RowKind::Output)
        {
            if above != RowKind::Context {
                start = line;
            }
            above = mark.kind;
        }
        Some(start)
    }

    fn is_jump_target(&self, mark: RowMark) -> bool {
        self.blocks
            .get(mark.block)
            .is_some_and(|block| block.state != BlockState::Abandoned && block.continues.is_none())
    }

    /// Output of a block as currently shown in the primary grid.
    ///
    /// `None` if the block has no lines left in the grid or never ran a command. When the start
    /// of the output was evicted, see [`BlockLines::truncated`], this is the rest of it. This may
    /// walk the whole history.
    ///
    /// What was printed by blocks that [continue](Block::continues) this one is included.
    pub fn block_output_text(&self, id: BlockId) -> Option<String> {
        let mut text = self.own_output_text(id);
        let blocks = self.blocks.iter().filter(|block| block.continues == Some(id));
        for more in blocks.filter_map(|block| self.own_output_text(block.id)) {
            let text = text.get_or_insert_default();
            if !text.is_empty() && !more.is_empty() {
                text.push('\n');
            }
            text.push_str(&more);
        }
        text
    }

    fn own_output_text(&self, id: BlockId) -> Option<String> {
        if matches!(self.blocks.get(id)?.state, BlockState::Prompt | BlockState::Abandoned) {
            return None;
        }

        let extent = self.block_extent(id)?;
        if extent.end <= extent.start {
            return None;
        }

        let grid = self.primary_grid();
        let mut text = self.grid_text(grid, extent.output?, extent.end, usize::MAX)?;
        let trim = |text: &mut String| text.truncate(text.trim_end_matches(['\n', ' ']).len());
        trim(&mut text);

        // Reflow moves the padding behind zsh's mark around, but nothing visible follows it.
        if self.blocks.get(id)?.eol_mark && text.ends_with(['%', '#']) {
            text.pop();
            trim(&mut text);
        }

        Some(text)
    }

    /// Whether nothing was typed yet at the prompt that is showing.
    ///
    /// `None` when there is no way to tell: no prompt is showing, the shell did not mark where
    /// the input starts, or there is text behind a cursor that sits at that start. A right prompt
    /// does not count, if the shell marked it or it was there before the input started. The latter
    /// is recognised by its position.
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

            // It is only the right prompt while nothing was drawn over it or next to it.
            let is_marked = line == start.line
                && active.right_prompt.as_ref().is_some_and(|(column, text)| {
                    text_start >= column.0
                        && text_behind(grid, Point::new(line, *column)).as_ref() == Some(text)
                });
            if is_marked {
                continue;
            }

            let is_right_prompt = line == start.line
                && active.behind_input == text_behind(grid, start)
                && text_start - first >= RIGHT_PROMPT_GAP
                && text_end + RIGHT_PROMPT_INDENT >= grid.last_column().0
                && !row[grid.last_column()].flags.contains(Flags::WRAPLINE);
            if !is_right_prompt {
                return None;
            }
        }
        Some(true)
    }

    /// Whether zsh's mark for output without a trailing line feed is in front of the cursor: an
    /// inverse `%` or `#` whose padding wrapped onto the cursor's row.
    ///
    /// The output capture finds it too, this is for when that is disabled.
    fn eol_mark_at_cursor(&self) -> bool {
        let grid = self.primary_grid();
        let cursor = &grid.cursor;
        let line = cursor.point.line - 1;
        if cursor.point.column != 0 || cursor.input_needs_wrap || line < grid.topmost_line() {
            return false;
        }

        let row: &crate::grid::Row<Cell> = &grid[line];
        let mark = row.into_iter().rev().find(|cell| cell.c != ' ');
        row[grid.last_column()].flags.contains(Flags::WRAPLINE)
            && mark.is_some_and(|cell| {
                matches!(cell.c, '%' | '#') && cell.flags.contains(Flags::INVERSE)
            })
    }

    /// Keep track of how far down the running command printed before its cursor is moved up.
    #[inline(never)]
    pub(super) fn keep_output_end(&mut self) {
        if !self.mode.contains(TermMode::ALT_SCREEN)
            && let Some(active) = &mut self.blocks.active
        {
            // This starts over with the command.
            active.output_end = active.output_end.max(Some(self.grid.cursor.point.line));
        }
    }

    /// The screen was cleared, so the running command starts over at the top.
    pub(super) fn forget_output_end(&mut self) {
        if !self.mode.contains(TermMode::ALT_SCREEN)
            && let Some(active) = &mut self.blocks.active
        {
            active.output_end = None;
        }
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
    ///
    /// `None` if this takes more than `max_bytes`.
    fn grid_text(
        &self,
        grid: &Grid<Cell>,
        start: Point,
        end: Point,
        max_bytes: usize,
    ) -> Option<String> {
        let mut text = String::new();
        if end <= start {
            return Some(text);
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

            // Blanks at the end are only removed below, but those of a single row do not matter.
            if text.len() > max_bytes {
                return None;
            }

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
        (text.len() <= max_bytes).then_some(text)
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
    /// `line`, or below the prompts and outputs that are left.
    #[inline(never)]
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
        let block = active.printing();

        let is_active = |kind| erased.get(kind).is_some_and(|mark| mark.block == block);
        if state == Some(BlockState::Prompt) && is_active(RowKind::Prompt) {
            active.prompt_erased = true;
            active.input_start = None;

            // Something shorter is drawn in place of the prompt, starting on the context row.
            if active.has_context {
                self.primary_grid_mut().update_marks(line, |marks| marks.context_to_prompt(block));
            }
        } else if matches!(state, Some(BlockState::Running | BlockState::Scope))
            && (!active.has_inner_blocks || active.continuation.is_some())
            && is_active(RowKind::Output)
        {
            let grid = self.primary_grid_mut();
            let cursor = grid.cursor.point;
            let last_mark = grid.last_mark_below(line);
            let start = match last_mark {
                None => Point::new(line, Column(0)),
                Some((line, mark)) if line == cursor.line => {
                    Point::new(line, max(cursor.column, mark.column))
                },
                Some((line, _)) if line < grid.bottommost_line() => Point::new(line + 1, Column(0)),
                Some((line, _)) => Point::new(line, Column(grid.columns())),
            };
            let (kind, column) = (RowKind::Output, start.column);
            grid.set_mark(start.line, RowMark { block, kind, column, continued: false });
        }
    }

    /// The screen was cleared from the start of this line on, so it is not a context row anymore.
    pub(super) fn clear_context_row(&mut self, line: Line) {
        if let Some(mark) = self.grid.marks(line).get(RowKind::Context) {
            self.grid.update_marks(line, |marks| marks.context_to_prompt(mark.block));
        }
    }

    /// Express the start of the input in a way that survives reflow, for
    /// [`Self::finish_input_reflow`].
    pub(super) fn begin_input_reflow(&mut self) -> Option<InputOffset> {
        let active = self.blocks.active.as_mut()?;
        active.output_end = None;
        active.behind_input = None;
        active.right_prompt = None;
        active.right_prompt_start = None;
        let (id, (rows, column)) = (active.id, active.input_start.take()?);

        let grid = self.primary_grid();
        let prompt = prompt_point(grid, id, MAX_COMMAND_ROWS)?;
        let input = Point::new(prompt.line + rows, column);
        if input.line > grid.bottommost_line() || input < prompt {
            return None;
        }

        let mut offset = InputOffset { lines: 0, cells: 0 };
        let mut start = prompt.column;
        for line in (prompt.line.0..input.line.0).map(Line) {
            let (cells, wrapped) = row_cells(grid, line);
            if wrapped {
                offset.cells += cells.saturating_sub(start.0);
            } else {
                offset = InputOffset { lines: offset.lines + 1, cells: 0 };
            }
            start = Column(0);
        }
        offset.cells += input.column.0.saturating_sub(start.0);
        Some(offset)
    }

    /// Restore the start of the input after reflow.
    pub(super) fn finish_input_reflow(&mut self, offset: Option<InputOffset>) {
        let (Some(InputOffset { mut lines, mut cells }), Some(active)) =
            (offset, &self.blocks.active)
        else {
            return;
        };

        let grid = self.primary_grid();
        let Some(prompt) = prompt_point(grid, active.id, usize::MAX) else { return };
        let mut point = prompt;

        // The input is not below the cursor.
        while point.line < grid.cursor.point.line {
            let (row, wrapped) = row_cells(grid, point.line);
            let available = row.saturating_sub(point.column.0);
            if lines == 0 {
                if cells < available {
                    break;
                }
                cells -= available;
            } else if !wrapped {
                lines -= 1;
            }
            point = Point::new(point.line + 1, Column(0));
        }
        if lines != 0 {
            return;
        }

        // Behind the last cell is the start of the next row, like for a cursor about to wrap.
        let mut column = point.column + cells;
        if column >= grid.columns() {
            point = Point::new(point.line + 1, Column(0));
            column = Column(0);
        }
        let input_start = Some(((point.line - prompt.line).0 as usize, column));
        if let Some(active) = &mut self.blocks.active {
            active.input_start = input_start;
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
        }

        // The shell did change its directory, so without a usable one it is unknown. The host still
        // tells whether files are here.
        let host = working_directory.host.as_deref().map(|host| truncate(host, MAX_HOST_BYTES));

        // That was about a shell somewhere else. This one reports its own, if it can.
        if self.blocks.host.is_some() && host != self.blocks.host {
            self.set_environment(ShellEnvironment::default());
        }
        self.blocks.host = host.clone();
        self.blocks.scopes.top_mut().has_directory = true;
        self.blocks.working_directory = (!too_long).then_some(working_directory);
        let cwd = self.blocks.cwd();

        // A prompt that is showing moves along; a running command keeps where it started.
        if let Some(id) = self.blocks.active.as_ref().map(|active| active.id)
            && let Some(block) = self.blocks.get_mut(id)
            && block.state == BlockState::Prompt
        {
            let old_bytes = block.text_bytes();
            block.cwd = cwd;
            block.host = host;
            let new_bytes = block.text_bytes();
            self.blocks.text_bytes = self.blocks.text_bytes - old_bytes + new_bytes;
        }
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
        let starts_block = matches!(
            mark,
            ShellMark::PromptStart
                | ShellMark::InputStart
                | ShellMark::ContextRow
                | ShellMark::OutputStart { .. }
        );
        if starts_block
            && !alt_screen
            && self.blocks.active_state() == Some(BlockState::Scope)
            && !self.suspend_header()
        {
            debug!("Ignoring semantic prompt mark of a shell without integration");
            return;
        }
        if starts_block && !alt_screen {
            self.blocks.scopes.top_mut().scope.prompt();
        }

        match mark {
            ShellMark::Scope(mark) => self.scope_mark(mark, alt_screen),
            ShellMark::CommandEnd { exit_code } => self.command_end(exit_code),
            _ if alt_screen => debug!("Ignoring semantic prompt mark on the alternate screen"),
            ShellMark::PromptStart => self.prompt_start(),
            ShellMark::InputStart => self.input_start(),
            ShellMark::ContextRow => self.context_row(),
            ShellMark::Continuation => self.continuation(),
            ShellMark::Environment(environment) => self.set_environment(environment),
            ShellMark::RightPromptStart => self.right_prompt_start(),
            ShellMark::RightPromptEnd => self.right_prompt_end(),
            ShellMark::OutputStart { command, alias } => self.output_start(command, alias),
            ShellMark::Alias { alias } => self.set_alias(&alias),
            ShellMark::Line(line) => self.line_reported(line),
            ShellMark::Guard(question) => self.guard_question(question),
            ShellMark::GuardLate { is_held } => self.guard_late(is_held),
        }
    }

    /// `OSC 133 ; P ; k=e`: what the shell knows about its environment.
    fn set_environment(&mut self, mut environment: ShellEnvironment) {
        // Only the prompt that is showing needs it, so blocks do not keep it.
        self.blocks.shell_home = environment.home.take();
        if *self.blocks.environment == environment {
            return;
        }
        self.blocks.environment = Arc::new(environment);

        // Like for the working directory, this is about the prompt that is showing, too.
        let environment = self.blocks.environment.clone();
        if let Some(id) = self.blocks.active.as_ref().map(|active| active.id)
            && let Some(block) = self.blocks.get_mut(id)
            && block.state == BlockState::Prompt
        {
            let old_bytes = block.text_bytes();
            block.environment = environment;
            let new_bytes = block.text_bytes();
            self.blocks.text_bytes = self.blocks.text_bytes - old_bytes + new_bytes;
        }
    }

    /// `OSC 133 ; P ; k=c`: a prompt starts, with a context row on the line of the cursor.
    fn context_row(&mut self) {
        // The command ended without the shell telling us.
        if self.blocks.active_state() == Some(BlockState::Running) {
            self.finish_active(None);
        }

        // Output without a trailing line feed is not empty.
        let cursor = &self.grid.cursor;
        if cursor.point.column > 0 || cursor.input_needs_wrap {
            self.carriage_return();
            self.linefeed();
        }

        // The padding of zsh's mark for such output wraps onto this row. It has to stay a row of its
        // own when that is undone.
        let line = self.grid.cursor.point.line;
        if line > self.grid.topmost_line() {
            let last_column = self.grid.last_column();
            self.grid[line - 1i32][last_column].flags.remove(Flags::WRAPLINE);
        }

        let id = if self.blocks.active_state() == Some(BlockState::Prompt) {
            self.redraw_context_row();
            self.blocks.active.as_ref().map(|active| active.id)
        } else {
            self.blocks.active = None;
            Some(self.create_block())
        };
        let Some(id) = id else { return };

        // The shell may have announced the prompt before it knew where that starts.
        self.grid.update_marks(line, |marks| {
            if marks.get(RowKind::Prompt).is_some_and(|mark| mark.block == id) {
                marks.remove(RowKind::Prompt);
            }
        });
        self.mark_cursor(id, RowKind::Context);

        let previous = self.blocks.index(id).and_then(|index| index.checked_sub(1));
        let previous = previous.and_then(|index| self.blocks.blocks.get(index));
        let change = previous
            .zip(self.blocks.get(id))
            .and_then(|(previous, block)| block.context_change(previous));
        let scope_change = self.blocks.scope_change.take().map(ContextChange::Scope);
        if let Some(block) = self.blocks.get_mut(id) {
            // The prompt may be drawn again.
            let earlier = block.context_change;
            let earlier = earlier.filter(|change| matches!(change, ContextChange::Scope(_)));
            block.context_change = scope_change.or(earlier).or(change);
        }
        if let Some(active) = &mut self.blocks.active {
            active.has_context = true;
        }
    }

    /// The prompt is drawn again with a context row, so an earlier one is only a part of the
    /// earlier drawing.
    fn redraw_context_row(&mut self) {
        let Some(active) = &mut self.blocks.active else { return };
        active.input_start = None;
        active.right_prompt = None;
        let id = active.id;
        if !std::mem::take(&mut active.has_context) {
            return;
        }

        // Clearing the screen moves it into the history, but not further than this.
        let limit = 2 * self.screen_lines();
        let old = self
            .grid
            .marks_up(self.grid.cursor.point.line, limit)
            .take_while(|(_, mark)| mark.block == id)
            .find(|(_, mark)| mark.kind == RowKind::Context && !mark.continued);
        if let Some((line, _)) = old {
            self.grid.update_marks(line, |marks| marks.context_to_prompt(id));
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
                active.right_prompt = None;
                active.prompt_erased = false;
                self.mark_cursor(block, RowKind::Prompt);

                // Without the mark for a context row in front of it this is no longer one.
                let line = self.grid.cursor.point.line;
                self.grid.update_marks(line, |marks| marks.context_to_prompt(block));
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
            let marks = self.grid.marks(line);
            if let (None, Some(mark)) = (marks.get(RowKind::Output), marks.get(RowKind::Prompt)) {
                self.grid.set_mark(line, RowMark { column: Column(0), ..mark });
            }
        }

        let mut cursor = self.grid.cursor.point;
        if self.grid.cursor.input_needs_wrap {
            cursor = Point::new(cursor.line + 1, Column(0));
        }

        // A prompt fits the screen, so there is no need to look further than that.
        let screen_lines = self.screen_lines();
        let Some(active) = &mut self.blocks.active else { return };
        active.behind_input = text_behind(&self.grid, cursor);
        active.is_continued = false;
        self.blocks.enters.prompt();
        active.input_start = if active.prompt_erased {
            None
        } else {
            prompt_line(&self.grid, active.id, screen_lines)
                .map(|line| ((cursor.line - line).0 as usize, cursor.column))
        };
    }

    /// `OSC 133 ; P ; k=r`: a right prompt starts at the cursor.
    fn right_prompt_start(&mut self) {
        if self.blocks.active_state() == Some(BlockState::Prompt)
            && let Some(active) = &mut self.blocks.active
        {
            active.right_prompt_start = Some(self.grid.cursor.point);
        }
    }

    /// `OSC 133 ; P ; k=r ; end`: the right prompt ends at the cursor.
    fn right_prompt_end(&mut self) {
        let cursor = &self.grid.cursor;
        let Some(active) = &mut self.blocks.active else { return };
        let start = active.right_prompt_start.take();
        active.right_prompt = start.filter(|start| start.line == cursor.point.line).map(|start| {
            let end = cursor.point.column.0 + usize::from(cursor.input_needs_wrap);
            let row = &self.grid[start.line];
            let text: String = (start.column.0..end).map(|column| row[Column(column)].c).collect();
            (start.column, text.trim_end_matches(' ').to_owned())
        });
    }

    /// `OSC 133 ; C`: the command was accepted and its output starts at the cursor.
    fn output_start(&mut self, command: Option<String>, alias: Option<String>) {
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

        let is_continued = self.blocks.active.as_ref().is_some_and(|active| active.is_continued);
        let read_back = command.is_none();
        let command = match command {
            // The prompts of the other lines are in there.
            None if is_continued => None,
            None => self.read_back_command(id),
            command => command,
        };
        // Leading spaces stay: they are how a command is kept out of the history.
        let command = command.map(|command| {
            let command = command.trim_start_matches(['\n', '\r']).trim_end();
            truncate(command, MAX_COMMAND_BYTES)
        });
        let command = command.filter(|command| !command.is_empty());
        let alias = alias.map(|alias| truncate(&alias, MAX_COMMAND_BYTES));
        let alias = alias.filter(|alias| !alias.is_empty() && command.is_some());

        self.mark_cursor(id, RowKind::Output);

        self.blocks.shell_home = None;
        self.blocks.scope_change = None;
        let (cwd, host) = (self.blocks.cwd(), self.blocks.host.clone());
        let environment = self.blocks.environment.clone();
        let is_uncertain = self.blocks.scopes.top().scope.is_uncertain;
        let flags = self.guard_command(command.as_deref(), alias.as_deref());
        let Some(block) = self.blocks.get_mut(id) else { return };
        let old_bytes = block.text_bytes();
        block.flags = flags;
        block.state = BlockState::Running;
        block.is_uncertain = is_uncertain;
        block.command = command;
        block.alias = alias;
        block.cwd = cwd;
        block.host = host;
        block.environment = environment;
        block.started_at = Some(SystemTime::now());
        let new_bytes = block.text_bytes();
        self.blocks.text_bytes = self.blocks.text_bytes - old_bytes + new_bytes;

        if let Some(active) = &mut self.blocks.active {
            active.started = Some(Instant::now());
            active.read_back = read_back;
            active.input_start = None;
            active.output_end = None;
            active.guessed_from = None;
            active.is_continued = false;
        }

        let capture_limit = self.blocks.capture_limit;
        self.blocks.capture = (capture_limit > 0).then(|| {
            let column = self.grid.cursor.point.column.0;
            let column = if self.grid.cursor.input_needs_wrap { column + 1 } else { column };
            Capture::new(capture_limit, column)
        });

        self.blocks.enforce_limits();
    }

    /// `OSC 133 ; E`: what the first word of the running command stands for.
    ///
    /// This only adds what is missing, so a program cannot change what the shell reported.
    fn set_alias(&mut self, alias: &str) {
        let Some(id) = self.blocks.active.as_ref().map(|active| active.id) else { return };
        let Some(block) = self.blocks.get_mut(id) else { return };
        if block.state != BlockState::Running
            || block.command.is_none()
            || block.alias.is_some()
            || alias.is_empty()
        {
            return;
        }

        let alias = truncate(alias, MAX_COMMAND_BYTES);
        let bytes = alias.len();
        block.alias = Some(alias);
        self.blocks.text_bytes += bytes;
        self.blocks.enforce_limits();
    }

    /// `OSC 133 ; D`: the command finished.
    fn command_end(&mut self, exit_code: Option<i32>) {
        match self.blocks.active_state() {
            Some(BlockState::Running) => self.finish_active(exit_code),
            // Nothing ran: an empty command line or an interrupted prompt.
            Some(BlockState::Prompt) => self.abandon_active(),
            // The shell inside had nothing to run yet. The command itself is still running.
            Some(BlockState::Scope) => (),
            _ => self.blocks.active = None,
        }
    }

    /// `OSC 133 ; P ; k=scope`: something about a shell inside of another.
    fn scope_mark(&mut self, mark: ScopeMark, alt_screen: bool) {
        match mark {
            ScopeMark::Enter(_) if alt_screen => debug!("Ignoring scope on the alternate screen"),
            ScopeMark::Enter(enter) => self.enter_scope(*enter),
            ScopeMark::Up { id } => {
                let index = self.blocks.scopes.position(&id);
                if let Some(scope) = index.and_then(|index| self.blocks.scopes.get_mut(index)) {
                    scope.connect();
                }
            },
            ScopeMark::Exit { id, status, reason } => {
                // The first shell takes the terminal along.
                if let Some(index) = self.blocks.scopes.position(&id).filter(|index| *index > 0) {
                    self.leave_scope(index, reason, status);
                    self.continue_header();
                }
            },
            ScopeMark::Here { id, shell, guards, starts } => {
                self.shell_reported(id.clone(), shell, alt_screen);
                self.blocks.scopes.top_mut().scope.set_guards(&id, guards);
                self.blocks.scopes.top_mut().scope.is_plain = !starts;
            },
            ScopeMark::Ready { id, will_report, shell } => {
                let index = self.blocks.scopes.position(&id).filter(|index| *index > 0);
                if let Some(scope) = index.and_then(|index| self.blocks.scopes.get_mut(index)) {
                    scope.ready(will_report, shell);
                }
            },
            ScopeMark::Ask { .. } if alt_screen => debug!("Ignoring question about a scope"),
            ScopeMark::Ask { id, nonce } => {
                if let Some(answer) = self.blocks.scopes.answer(&id, nonce) {
                    self.event_proxy.send_event(Event::PtyWrite(answer));
                }
            },
        }
    }

    /// The running command starts a shell.
    fn enter_scope(&mut self, enter: ScopeEnter) {
        // Whatever is further in than the shell that sent this is gone.
        let parent = enter.parent.as_ref().and_then(|id| self.blocks.scopes.find(id));
        if let Some((parent, name)) = parent {
            self.return_to(parent, name);
        }

        if self.blocks.scopes.position(&enter.id).is_none()
            && let Some(header) = self.next_header()
        {
            let outside = self.surroundings();
            let scope = self.blocks.scopes.enter(enter, header, outside);
            self.launch(header, scope);
        }
    }

    /// The block that can open a scope, if there is one.
    fn next_header(&self) -> Option<BlockId> {
        let scopes = &self.blocks.scopes;
        let block = self.blocks.active().filter(|block| block.state == BlockState::Running)?;
        // Without the prompt of the shell around it nothing would close it for sure.
        (scopes.top().scope.is_reporting() && scopes.depth() < MAX_OPEN_SCOPES).then_some(block.id)
    }

    fn launch(&mut self, header: BlockId, scope: ScopeId) {
        self.blocks.shell_home = None;
        if let Some(block) = self.blocks.get_mut(header) {
            block.state = BlockState::Scope;
            block.launched = Some(scope);
        }
    }

    fn surroundings(&self) -> Surroundings {
        Surroundings {
            working_directory: self.blocks.working_directory.clone(),
            host: self.blocks.host.clone(),
            environment: self.blocks.environment.clone(),
        }
    }

    /// The shell of the scope at `index` of the stack is back, going by an identifier it has.
    fn return_to(&mut self, index: usize, name: Name) {
        self.close_scopes(index + 1, ScopeReason::Unknown, None);
        let scope = &mut self.blocks.scopes.top_mut().scope;
        match name {
            Name::Own => scope.confirm(),
            // Any output in that shell could have made this up, so it does not say who is there.
            Name::Alias => scope.prompt(),
        }
    }

    /// Close the scope at `index` of the stack. The shell around it is back, even if that was not
    /// heard of since the job with both of them was continued.
    fn leave_scope(&mut self, index: usize, reason: ScopeReason, status: Option<i32>) {
        let origin = self.blocks.scopes.origin(index);
        self.close_scopes(index, reason, status);
        if let (Some(origin), Some(header)) = (origin, self.next_header()) {
            let outside = self.surroundings();
            if let Some(scope) = self.blocks.scopes.continue_origin(origin, header, outside) {
                self.launch(header, scope);
            }
        }
    }

    /// Have what the running command prints from here on belong to it again, and not to the last block
    /// of the scope that was just left.
    fn continue_header(&mut self) {
        let Some(active) = &self.blocks.active else { return };
        if !active.has_inner_blocks
            || active.continuation.is_some()
            || self.mode.contains(TermMode::ALT_SCREEN)
        {
            return;
        }
        let Some(header) = self.blocks.get(active.id) else { return };
        if header.state != BlockState::Running {
            return;
        }

        let id = BlockId(self.blocks.next_id);
        let block =
            Block { id, continues: Some(header.id), context_change: None, ..header.clone() };
        self.blocks.next_id += 1;
        self.blocks.text_bytes += block.text_bytes();
        self.blocks.blocks.push_back(block);
        if let Some(active) = &mut self.blocks.active {
            active.continuation = Some(id);
            active.output_end = None;
        }
        self.mark_cursor(id, RowKind::Output);
        self.limit_blocks();
    }

    /// Drop the block that continues a command if there is nothing in it.
    fn remove_empty_continuation(&mut self, id: BlockId) {
        let grid = self.primary_grid_mut();
        let cursor = &grid.cursor;
        let (line, column) = (cursor.point.line, cursor.point.column);
        let is_empty = !cursor.input_needs_wrap
            && grid
                .marks(line)
                .get(RowKind::Output)
                .is_some_and(|mark| (mark.block, mark.column) == (id, column) && !mark.continued);
        if is_empty {
            grid.update_marks(line, |marks| marks.remove(RowKind::Output));
            if let Some(block) =
                self.blocks.index(id).and_then(|index| self.blocks.blocks.remove(index))
            {
                self.blocks.text_bytes -= block.text_bytes();
            }
        }
    }

    /// A shell is about to show its prompt.
    fn shell_reported(&mut self, id: String, shell: Option<String>, alt_screen: bool) {
        self.forget_left_scopes(&id);
        for _ in 0..MAX_OPEN_SCOPES {
            if self.blocks.scopes.position(&id).is_some() {
                break;
            }
            let Some(index) = self.blocks.scopes.find_opened_from(&id) else { break };
            self.leave_scope(index, ScopeReason::Unknown, None);
        }
        if let Some((index, name)) = self.blocks.scopes.find(&id) {
            self.return_to(index, name);
            self.blocks.scopes.top_mut().scope.report(id, shell);
            // Nobody is left to restore the screen, even if the shell exited.
            if self.blocks.has_foreign_screen && self.mode.contains(TermMode::ALT_SCREEN) {
                self.leave_abandoned_screen();
            }
            return;
        }

        // Nothing starts there, like for all other marks.
        if alt_screen {
            debug!("Ignoring unknown shell on the alternate screen");
            return;
        }

        let state = self.blocks.active_state();
        if state != Some(BlockState::Running) {
            let is_new = state == Some(BlockState::Scope);
            let is_free = self.blocks.scopes.is_free(&id, is_new);
            let scope = &mut self.blocks.scopes.top_mut().scope;
            let is_first = !scope.is_reporting();
            if is_first && is_free {
                // The first one within a scope is the shell that was announced.
                scope.report(id, shell);
                scope.confirm();
            } else {
                // The prompt of a shell that no running command could have started.
                scope.is_uncertain = true;
                if is_free {
                    scope.report(id, shell);
                }
            }
            return;
        }

        let Some(header) = self.next_header() else {
            self.blocks.scopes.top_mut().scope.is_uncertain = true;
            return;
        };
        let outside = self.surroundings();
        if let Some(scope) = self.blocks.scopes.reopen(&id, header, outside) {
            self.blocks.scopes.top_mut().scope.report(id, shell);
            self.launch(header, scope);
            return;
        }
        let inferred = self
            .blocks
            .get(header)
            .and_then(|block| infer_scope(block.command.as_deref()?, block.alias.as_deref()));
        let (kind, target) =
            inferred.unwrap_or((claritty_core::ScopeKind::Shell, ScopeTarget::default()));
        let outside = self.surroundings();
        let scope = self.blocks.scopes.infer(kind, target, header, outside);
        self.blocks.scopes.top_mut().scope.is_opaque = self.is_opaque_header();
        self.blocks.scopes.top_mut().scope.report(id, shell);
        self.launch(header, scope);
    }

    /// A shell inside starts to report commands, so the block of the command that started it is set
    /// aside. Returns `false` if that shell should not be doing this.
    fn suspend_header(&mut self) -> bool {
        let Some(active) = &mut self.blocks.active else { return false };
        let frame = self.blocks.scopes.top_mut();
        if frame.scope.integration == Integration::Absent {
            return false;
        }
        frame.scope.integration = Integration::Present;
        active.has_inner_blocks = true;
        active.continuation = None;
        self.blocks.scope_change = Some(ScopeChange::Entered(frame.scope.id));
        let mut capture = self.blocks.capture.take();
        if let Some(capture) = &mut capture {
            capture.suspend();
        }
        frame.suspended = self.blocks.active.take().map(|active| (active, capture));

        // It is somewhere else, so what the outer shell said does not apply.
        if frame.scope.is_remote() && !frame.has_directory {
            self.blocks.host = frame.scope.target.host.clone();
            self.blocks.working_directory = None;
            self.blocks.environment = Arc::default();
        }
        true
    }

    /// Close the scope at `index` of the stack and those within.
    fn close_scopes(&mut self, index: usize, reason: ScopeReason, status: Option<i32>) {
        // Whoever would leave the alternate screen may be on the other end, or dead.
        if self.blocks.scopes.depth() > max(index, 1)
            && reason != ScopeReason::Exit
            && self.mode.contains(TermMode::ALT_SCREEN)
        {
            self.leave_abandoned_screen();
        }
        // No scope is opened while that is showing, so a program in there is what turned it on.
        self.blocks.has_foreign_screen |=
            self.blocks.scopes.depth() > max(index, 1) && self.mode.contains(TermMode::ALT_SCREEN);

        while self.blocks.scopes.depth() > max(index, 1) {
            let is_last = self.blocks.scopes.depth() == index + 1;
            let (reason, status) = match reason {
                reason if is_last => (reason, status),
                // It is on the other end of that connection.
                ScopeReason::Lost => (reason, None),
                _ => (ScopeReason::Unknown, None),
            };
            self.close_scope(reason, status);
        }
    }

    /// Leave the alternate screen of a program that is gone, and undo what such programs change. The
    /// shell sets what it needs at its next prompt.
    fn leave_abandoned_screen(&mut self) {
        self.swap_alt();
        self.keyboard_mode_stack.clear();
        self.inactive_keyboard_mode_stack.clear();
        self.mode.remove(
            TermMode::MOUSE_MODE
                | TermMode::SGR_MOUSE
                | TermMode::UTF8_MOUSE
                | TermMode::FOCUS_IN_OUT
                | TermMode::BRACKETED_PASTE
                | TermMode::APP_CURSOR
                | TermMode::APP_KEYPAD
                | TermMode::KITTY_KEYBOARD_PROTOCOL
                | TermMode::ORIGIN
                | TermMode::INSERT
                | TermMode::LINE_FEED_NEW_LINE,
        );
        self.mode.insert(TermMode::SHOW_CURSOR | TermMode::LINE_WRAP | TermMode::ALTERNATE_SCROLL);
        self.active_charset = Default::default();
        self.cursor_style = None;
        self.scroll_region = Line(0)..Line(self.screen_lines() as i32);
        self.event_proxy.send_event(Event::MouseCursorDirty);
        self.event_proxy.send_event(Event::CursorBlinkingChange);
    }

    fn close_scope(&mut self, reason: ScopeReason, status: Option<i32>) {
        let has_blocks = self.blocks.scopes.top().suspended.is_some();
        if has_blocks {
            match self.blocks.active_state() {
                Some(BlockState::Prompt) => self.abandon_active(),
                Some(_) => self.finish_active(None),
                None => (),
            }
        }

        self.keep_left_scope();
        let id = self.blocks.scopes.top().scope.id;
        let Some(closed) = self.blocks.scopes.close(reason, status) else { return };
        self.blocks.scope_change = Some(ScopeChange::Left(id));
        if let Some((active, mut capture)) = closed.suspended {
            if let Some(capture) = &mut capture {
                let cursor = &self.primary_grid().cursor;
                capture.resume(cursor.point.column.0 + usize::from(cursor.input_needs_wrap));
            }
            self.blocks.active = Some(active);
            self.blocks.capture = capture;
        }
        self.blocks.shell_home = None;
        self.blocks.working_directory = closed.outside.working_directory;
        self.blocks.host = closed.outside.host;
        self.blocks.environment = closed.outside.environment;
        if let Some(block) = closed.header.and_then(|header| self.blocks.get_mut(header)) {
            block.state = BlockState::Running;
        }
    }

    /// Create a block, pruning old ones when there are many.
    fn create_block(&mut self) -> BlockId {
        let id = self.blocks.create();
        self.start_guard(id);
        self.limit_blocks();
        id
    }

    fn limit_blocks(&mut self) {
        if self.blocks.len() > self.blocks.prune_threshold {
            self.sweep_blocks();
        }
        self.blocks.enforce_limits();
    }

    /// Finish the running command and report it.
    fn finish_active(&mut self, exit_code: Option<i32>) {
        let Some(active) = self.blocks.active.take() else { return };
        if let Some(id) = active.continuation {
            self.remove_empty_continuation(id);
        }
        let mut capture = self.blocks.capture.take();
        let eol_mark = match &mut capture {
            Some(capture) => capture.remove_eol_mark(),
            None => self.eol_mark_at_cursor(),
        };
        let mut output = capture.map(Capture::finish).unwrap_or_default();
        let now = Instant::now();
        let duration = active.started.map(|started| now - started).unwrap_or_default();

        let is_excess = self.blocks.burst.count(now);
        if is_excess {
            output.truncated_bytes += output.text.len() as u64;
            output.text = String::new();
        }

        // Leaving a shell is nothing that was done in it. Not all shells report the end of that.
        let command = self.blocks.get(active.id).and_then(|block| block.command.as_deref());
        let program = command.and_then(|command| command.split_whitespace().next());
        let is_exit = matches!(program, Some("exit" | "logout"));
        let scope = &mut self.blocks.scopes.top_mut().scope;
        if !is_exit {
            scope.commands = scope.commands.saturating_add(1);
            let is_failure = exit_code.is_some_and(|code| code != 0);
            scope.failures = scope.failures.saturating_add(is_failure.into());
        }
        let scopes = scope.chain.clone();

        let Some(block) = self.blocks.get_mut(active.id) else { return };
        block.state = BlockState::Finished;
        block.exit_code = exit_code;
        block.duration = Some(duration);
        // That is behind the last output.
        block.eol_mark = eol_mark && !active.has_inner_blocks;

        // Without a command line there is no use for the directory either.
        let is_known = !(is_excess && active.read_back);
        let record = CommandRecord {
            block: block.id,
            command: block.command.clone().filter(|_| is_known).unwrap_or_default(),
            cwd: block.cwd.clone().filter(|_| is_known),
            host: block.host.clone().filter(|_| is_known),
            scopes,
            is_scope_uncertain: block.is_uncertain,
            exit_code,
            started_at: block.started_at.unwrap_or_else(SystemTime::now),
            duration,
            output,
            flags: CommandFlags { is_uncertain: block.is_uncertain, ..block.flags },
        };

        if active.has_inner_blocks {
            let continued = self.blocks.blocks.iter_mut().rev();
            for block in continued.take_while(|block| block.id > active.id) {
                if block.continues == Some(active.id) {
                    block.state = BlockState::Finished;
                    block.exit_code = exit_code;
                    block.duration = Some(duration);
                    block.eol_mark = eol_mark && active.continuation == Some(block.id);
                }
            }
        }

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

        // Whatever is still shown behind the cursor will be drawn over, so blocks do not start
        // there anymore. Without this the new block would end at the first stale mark.
        self.grid.update_marks(line, |marks| {
            for mark in marks.iter().filter(|mark| mark.column > column) {
                if mark.block == block {
                    // The output may start left of the prompt, but not in front of the block.
                    marks.set(RowMark { column, ..mark });
                } else {
                    marks.remove(mark.kind);
                }
            }
        });
        for line in (line.0 + 1..self.screen_lines() as i32).map(Line) {
            self.grid.take_marks(line);
        }

        self.grid.set_mark(line, RowMark { block, kind, column, continued: false });
        let columns = self.columns();
        self.damage.damage_line(line.0 as usize, 0, columns - 1);
    }

    /// Read the command line back from the grid, between `B` and the cursor.
    ///
    /// `None` if it is too long, since part of a command is not safe to run again.
    fn read_back_command(&self, id: BlockId) -> Option<String> {
        let (rows, column) = self.blocks.active.as_ref()?.input_start?;

        let cursor = &self.grid.cursor;
        let start = Point::new(prompt_line(&self.grid, id, MAX_COMMAND_ROWS)? + rows, column);
        let end = if cursor.input_needs_wrap {
            Point::new(cursor.point.line, cursor.point.column + 1)
        } else {
            cursor.point
        };

        self.grid_text(&self.grid, start, end, MAX_READ_BACK_BYTES)
    }
}

/// Where the prompt of the newest block starts, looking at `limit` rows above the cursor.
fn prompt_point(grid: &Grid<Cell>, id: BlockId, limit: usize) -> Option<Point> {
    grid.marks_up(grid.cursor.point.line, limit)
        .take_while(|(_, mark)| mark.block == id)
        .find(|(_, mark)| mark.kind == RowKind::Prompt && !mark.continued)
        .map(|(line, mark)| Point::new(line, mark.column))
}

fn prompt_line(grid: &Grid<Cell>, id: BlockId, limit: usize) -> Option<Line> {
    prompt_point(grid, id, limit).map(|point| point.line)
}

/// What is on a row from `start` on, `None` if that is blank.
fn text_behind(grid: &Grid<Cell>, start: Point) -> Option<String> {
    if start.line > grid.bottommost_line() {
        return None;
    }
    let row = &grid[start.line];
    let is_text = |column: &usize| row[Column(*column)].c != ' ';
    let end = (start.column.0..grid.columns()).rfind(is_text)?;
    Some((start.column.0..=end).map(|column| row[Column(column)].c).collect())
}

/// Number of cells of a row that reflow keeps, and whether the row soft wrapped.
fn row_cells(grid: &Grid<Cell>, line: Line) -> (usize, bool) {
    let flags = grid[line][grid.last_column()].flags;
    let spacer = flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
    (grid.columns() - usize::from(spacer), flags.contains(Flags::WRAPLINE))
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

    use std::collections::HashMap;
    use std::sync::Mutex;

    use claritty_core::scope::report;
    use claritty_core::{
        CapturedOutput, ScopeLevel, ScopeProgress, TRUNCATION_MARKER, percent_encode,
    };

    use crate::term::Config;
    use crate::term::guard::{BannerKind, GuardKey};
    use crate::term::scopes::MAX_CLOSED_SCOPES;
    use crate::term::test::TermSize;
    use crate::vte::ansi::Processor;

    const A: &str = "\x1b]133;A\x07";
    const B: &str = "\x1b]133;B\x1b\\";
    const C: &str = "\x1b]133;C\x07";

    /// Start of a context row.
    const K: &str = "\x1b]133;P;k=c\x07";

    /// Event listener keeping finished command records, and what was sent to the shell.
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<Arc<CommandRecord>>>>, Arc<Mutex<Vec<String>>>);

    impl Recorder {
        fn records(&self) -> Vec<Arc<CommandRecord>> {
            self.0.lock().unwrap().clone()
        }
    }

    impl EventListener for Recorder {
        fn send_event(&self, event: Event) {
            match event {
                Event::CommandFinished(record) => self.0.lock().unwrap().push(record),
                Event::PtyWrite(text) => self.1.lock().unwrap().push(text),
                _ => (),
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

        /// Draw a prompt with a context row.
        fn context_prompt(&mut self) {
            self.feed(&format!("{K}\r\n{A}$ {B}"));
        }

        /// Report a directory and environment.
        fn report(&mut self, host: &str, directory: &str, facts: &str) {
            self.feed(&format!("\x1b]7;file://{host}{directory}\x07"));
            self.feed(&format!("\x1b]133;P;k=e;env={facts}\x07"));
        }

        /// Lines of all context rows.
        fn context_rows(&self) -> Vec<i32> {
            let marks = self.marks().into_iter();
            marks.filter(|(_, mark)| mark.kind == RowKind::Context).map(|(line, _)| line).collect()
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

        /// What the terminal sent to the shell.
        fn answers(&self) -> Vec<String> {
            std::mem::take(&mut *self.recorder.1.lock().unwrap())
        }

        fn last_record(&self) -> Arc<CommandRecord> {
            self.records().last().cloned().expect("no command record")
        }

        /// Check the indexed queries against a plain walk through the grid.
        fn check_invariants(&self) {
            let grid = self.term.primary_grid();
            let (top, bottom) = (grid.topmost_line(), grid.bottommost_line());
            assert!(!grid.has_erased());

            // None are left behind on rows that are no longer in use.
            let marked = (top.0..=bottom.0).filter(|line| grid[Line(*line)].has_marks());
            assert_eq!(marked.count(), grid.marked_rows());
            for line in (top.0..=bottom.0).map(Line) {
                let full = grid.marks_up(line, usize::MAX).next().map(|(_, mark)| mark.block);
                let bounded = grid.owner(line).map(|mark| mark.block);
                assert_eq!(bounded, full, "owner of {line:?}");
                for mark in grid.marks(line).iter() {
                    assert!(mark.column <= grid.columns());
                }
            }

            // Blocks are in order, each with its prompt in front of its output.
            let marks = self.marks();
            for pair in marks.windows(2) {
                let place = |(line, mark): &(i32, RowMark)| (*line, mark.column);
                let part = |mark: &RowMark| (mark.block, mark.kind == RowKind::Output);
                assert!(place(&pair[0]) <= place(&pair[1]), "{marks:?}");
                assert!(part(&pair[0].1) <= part(&pair[1].1), "{marks:?}");
            }

            let visible = self.term.visible_blocks(top, bottom);
            for pair in visible.windows(2) {
                assert!(pair[0].id < pair[1].id, "{visible:?}");
                assert!(pair[0].last <= pair[1].first, "{visible:?}");
            }
            for block in &visible {
                assert!(top <= block.first && block.first <= block.last && block.last <= bottom);
                let lines = self.term.block_lines(block.id);
                let text = self.term.own_output_text(block.id);
                assert!(lines.is_some() || text.is_none_or(|text| text.is_empty()));
            }
            for block in self.term.blocks().iter() {
                if let Some(lines) = self.term.block_lines(block.id) {
                    assert!(top <= lines.start && lines.start <= lines.end && lines.end <= bottom);
                }
            }
            for line in (top.0..=bottom.0).map(Line) {
                let shown = visible.iter().rev().find(|b| b.first <= line && line <= b.last);
                assert_eq!(self.term.block_at(line), shown.map(|b| b.id), "{line:?} {visible:?}");
                if line >= 0 {
                    assert!(!grid.marks(line).iter().any(|mark| mark.continued));
                }
            }
            for block in &visible {
                let range = block.first..=block.last;
                assert!(block.context.is_none_or(|line| range.contains(&line)), "{visible:?}");
                assert!(block.context.is_none() || block.context <= block.prompt.or(block.context));
                assert!(block.prompt.is_none_or(|line| range.contains(&line)), "{visible:?}");
                assert!(block.output.is_none_or(|line| range.contains(&line)), "{visible:?}");
            }
            self.check_scopes();
            self.check_depths();
            for line in (top.0..=bottom.0).step_by(7).map(Line) {
                assert!(self.term.prev_prompt(line).is_none_or(|prompt| prompt < line));
                assert!(self.term.next_prompt(line).is_none_or(|prompt| prompt > line));
            }
        }

        /// Check that scopes and blocks agree about each other.
        fn check_scopes(&self) {
            let blocks = self.term.blocks();
            let open: Vec<_> = self.term.scopes().collect();
            assert!((1..=MAX_OPEN_SCOPES).contains(&open.len()));
            assert!(blocks.scopes.closed() <= MAX_CLOSED_SCOPES);
            assert_eq!((open[0].id, open[0].header), (ScopeId::ROOT, None));
            for (depth, scope) in open.iter().enumerate() {
                assert!(scope.end.is_none());
                // More if shells further out are only heard of once they are back.
                assert!(scope.chain.len() >= depth);
                if depth > 0 {
                    let level = ScopeLevel::new(scope.kind, &scope.target);
                    let last = scope.chain.last().unwrap();
                    assert_eq!((last.kind, &last.host), (level.kind, &level.host));
                    assert!(scope.chain.starts_with(&open[depth - 1].chain));
                    assert!(scope.is_uncertain || !open[depth - 1].is_uncertain);
                    assert!(open[depth - 1].id < scope.id);
                    assert_eq!(scope.parent, Some(open[depth - 1].id));
                    let header = self.term.block(scope.header.unwrap()).unwrap();
                    assert_eq!(header.state, BlockState::Scope);
                    assert_eq!(
                        (header.scope, header.launched),
                        (open[depth - 1].id, Some(scope.id))
                    );
                }
            }
            let headers = blocks.iter().filter(|block| block.state == BlockState::Scope).count();
            assert_eq!(headers, open.len() - 1);

            let top = open[open.len() - 1];
            if let Some(active) = blocks.active() {
                match active.state {
                    BlockState::Scope => assert_eq!(top.header, Some(active.id)),
                    _ => assert_eq!(active.scope, top.id),
                }
            }
            // Nothing but the end of the command that opened a production scope makes it any less.
            let is_production = |scope: &Scope| self.term.scope_production(scope).is_some();
            let is_left = |scope: &Scope| {
                let active = blocks.active().filter(|block| block.state == BlockState::Running);
                is_production(scope) && active.is_some_and(|b| Some(b.id) == scope.header)
            };
            if is_production(top) || blocks.scopes.recently_closed().any(is_left) {
                assert!(self.term.production().is_some());
            }
            if let Some(banner) =
                self.term.guard_banner().filter(|b| b.kind == BannerKind::Unguarded)
            {
                let block = banner.block.and_then(|id| blocks.get(id));
                assert!(block.is_none_or(|block| block.flags.is_unguarded));
            }

            let is_open =
                |block: &&Block| matches!(block.state, BlockState::Prompt | BlockState::Running);
            let is_open = |block: &&Block| is_open(block) && block.continues.is_none();
            assert!(blocks.iter().filter(is_open).count() <= 1);
            for block in blocks.iter() {
                let Some(header) = block.continues.map(|id| self.term.block(id)) else { continue };
                assert!(header.is_none_or(|header| {
                    (header.depth, header.scope, header.exit_code, header.continues)
                        == (block.depth, block.scope, block.exit_code, None)
                        && header.id < block.id
                }));
            }

            // The header is set aside for as long as there is something else in the scope.
            let active = blocks.active.as_ref().map(|active| active.id);
            for (depth, frame) in blocks.scopes.frames().iter().enumerate().skip(1) {
                let header = frame.scope.header;
                let is_header_active = depth == open.len() - 1 && active == header;
                assert_eq!(frame.suspended.is_none(), is_header_active);
                if let Some((active, _)) = &frame.suspended {
                    assert_eq!((Some(active.id), active.has_inner_blocks), (header, true));
                }
            }

            let mut names = blocks.scopes.names();
            let count = names.len();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), count);

            // Records tell where their block was.
            let records = self.recorder.0.lock().unwrap();
            for record in records.iter().rev().take(3) {
                let Some(block) = self.term.block(record.block) else { continue };
                assert_eq!(record.is_scope_uncertain, block.is_uncertain);
                if let Some(scope) = self.term.scope(block.scope) {
                    assert_eq!(record.scopes, scope.chain);
                }
            }
        }

        /// Check depths against the block of every line.
        fn check_depths(&self) {
            let grid = self.term.primary_grid();
            let (top, bottom) = (grid.topmost_line(), grid.bottommost_line());
            let Some(depths) = self.term.row_depths(top, bottom) else {
                assert!(self.term.blocks().iter().all(|block| block.depth == 0));
                return;
            };
            let depths: Vec<_> = depths.collect();
            assert_eq!(depths.len(), (bottom.0 - top.0) as usize + 1);
            for (line, row) in (top.0..).zip(depths) {
                let block = self.term.block_at(Line(line)).and_then(|id| self.term.block(id));
                assert!(block.is_none_or(|block| block.depth == row.depth), "{line}");
            }
        }

        /// The output of headers that are set aside, which nothing may change.
        fn suspended_captures(&self) -> HashMap<ScopeId, String> {
            let frames = self.term.blocks.scopes.frames().iter();
            let suspended = frames.filter_map(|f| Some((f.scope.id, &f.suspended.as_ref()?.1)));
            suspended.map(|(id, capture)| (id, format!("{capture:?}"))).collect()
        }

        fn row_text(&self, line: i32) -> String {
            let grid = self.term.primary_grid();
            let end = Point::new(Line(line + 1), Column(0));
            self.term.grid_text(grid, Point::new(Line(line), Column(0)), end, usize::MAX).unwrap()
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
                context: None,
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
    fn context_row_belongs_to_the_block_below() {
        let mut h = Harness::new(20, 10);
        h.run("true", "out\r\n", 0);
        h.context_prompt();
        assert_eq!(h.context_rows(), [2]);
        assert_eq!(h.term.blocks().len(), 2);
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));
        assert_eq!(h.term.block_at(Line(1)), Some(BlockId(0)));
        assert_eq!(h.term.block_at(Line(2)), Some(BlockId(1)));
        assert_eq!(h.term.block_at(Line(3)), Some(BlockId(1)));

        let visible = h.term.visible_blocks(Line(0), Line(9));
        assert_eq!((visible[0].last, visible[0].context), (Line(1), None));
        assert_eq!((visible[1].first, visible[1].context), (Line(2), Some(Line(2))));
        assert_eq!(visible[1].prompt, Some(Line(3)));
        // Only a part of the block is in range.
        assert_eq!(h.term.visible_blocks(Line(0), Line(2))[1].prompt, None);
        assert_eq!(h.term.visible_blocks(Line(3), Line(9))[0].context, None);

        let lines = h.term.block_lines(BlockId(1)).unwrap();
        assert_eq!(
            (lines.start, lines.context, lines.prompt),
            (Line(2), Some(Line(2)), Some(Line(3)))
        );
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().end, Line(1));
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("out"));

        // Jumping goes to the context row.
        h.feed("ls\r\n\x1b]133;C;cmdline_url=ls\x07x\r\n\x1b]133;D;0\x07");
        h.prompt();
        assert_eq!(h.term.prev_prompt(Line(5)), Some(Line(2)));
        assert_eq!(h.term.prev_prompt(Line(3)), Some(Line(0)));
        assert_eq!(h.term.prev_prompt(Line(2)), Some(Line(0)));
        assert_eq!(h.term.next_prompt(Line(0)), Some(Line(2)));
        assert_eq!(h.term.next_prompt(Line(2)), Some(Line(5)));
        assert_eq!(h.last_record().command, "ls");
        h.check_invariants();
    }

    #[test]
    fn context_row_drawn_again() {
        // In place, like zsh does it.
        let mut h = Harness::new(20, 10);
        h.context_prompt();
        h.feed("\r\x1b[A\x1b[J");
        h.context_prompt();
        assert_eq!(h.context_rows(), [0]);
        assert_eq!(h.marks().len(), 2);
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));

        // Further down the earlier one is not shown anymore, but still part of the block.
        h.feed("\r\n");
        h.context_prompt();
        assert_eq!(h.context_rows(), [2]);
        assert_eq!(h.term.blocks().len(), 1);
        assert_eq!(h.term.block_at(Line(0)), Some(BlockId(0)));
        h.check_invariants();

        // Clearing the screen moves it into the history.
        h.feed("\x1b[H\x1b[2J");
        h.context_prompt();
        assert_eq!(h.context_rows(), [0]);
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));
        h.check_invariants();

        // The start of the prompt was announced on the row that became the context row.
        let mut h = Harness::new(20, 10);
        h.feed(A);
        h.context_prompt();
        assert_eq!(h.marks().len(), 2);
        assert_eq!(h.context_rows(), [0]);
        assert_eq!(h.term.visible_blocks(Line(0), Line(9))[0].prompt, Some(Line(1)));
    }

    /// A transient prompt is drawn on the context row, with marks or without.
    #[test]
    fn context_row_replaced_by_prompt() {
        for prompt in [format!("{A}> {B}"), "> ".into()] {
            let mut h = Harness::new(20, 10);
            h.context_prompt();
            h.feed(&format!("ls\r\x1b[A\x1b[J{prompt}ls\r\n{C}out\r\n\x1b]133;D;0\x07"));
            assert_eq!(h.context_rows(), [0; 0]);
            let visible = h.term.visible_blocks(Line(0), Line(9));
            assert_eq!(visible[0].prompt, Some(Line(0)), "{prompt:?}");
            assert_eq!(visible[0].output, Some(Line(1)), "{prompt:?}");
            h.check_invariants();
        }
    }

    #[test]
    fn context_row_is_empty() {
        // Output without a trailing line feed.
        let mut h = Harness::new(8, 10);
        for output in ["abc", "12345678"] {
            h.run("x", output, 0);
            h.context_prompt();
            assert_eq!(h.context_rows(), [2]);
            assert_eq!(h.row_text(2), "");
            assert_eq!(h.last_record().output.text.trim_end(), output);
            h.feed("\x1b]133;D\x07\x1b[H\x1b[2J\x1b[3J");
        }
    }

    /// Resizing must not join the context row with what is above, like the padding zsh prints.
    #[test]
    fn context_row_survives_reflow() {
        let mut h = Harness::new(20, 10);
        h.run("x", &format!("partial\x1b[7m%\x1b[0m{}\r \r", " ".repeat(19)), 0);
        h.context_prompt();
        h.feed("echo some text that wraps");
        for columns in [40, 7, 3, 60, 20] {
            h.term.resize(TermSize::new(columns, 10));
            h.check_invariants();
            let [row] = h.context_rows()[..] else { panic!("{:?}", h.marks()) };
            assert_eq!(h.row_text(row), "", "{columns}");
            let lines = h.term.block_lines(BlockId(1)).unwrap();
            assert_eq!(lines.context, Some(Line(row)));
            assert_eq!(lines.prompt, Some(Line(row + 1)), "{columns}");
        }
    }

    #[test]
    fn context_row_in_history() {
        let mut h = Harness::with_config(20, 5, config(20, 0));
        h.context_prompt();
        h.feed(&format!("x\r\n{C}{}", numbers(12)));
        assert_eq!(h.context_rows(), [-10]);
        assert_eq!(h.term.visible_blocks(Line(-10), Line(-6))[0].context, Some(Line(-10)));
        h.check_invariants();

        // Trimmed off row by row.
        h.feed(&numbers(10));
        assert_eq!(h.context_rows(), [-20]);
        h.feed("1\r\n");
        assert_eq!(h.context_rows(), [0; 0]);
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().prompt, Some(Line(-20)));
        h.check_invariants();
        h.feed("\x1b[3J");
        assert_eq!(h.marks(), []);
        h.check_invariants();
    }

    #[test]
    fn cleared_context_rows_are_gone() {
        for clear in ["\x1b[H\x1b[2J\x1b[3J", "\x1bc", "\x1b[H\x1b[J\x1b[3J"] {
            let mut h = Harness::new(20, 5);
            h.context_prompt();
            h.feed(&format!("clear\r\n{C}{clear}\x1b]133;D;0\x07"));
            assert_eq!(h.context_rows(), [0; 0], "{clear:?}");
            h.context_prompt();
            assert_eq!(h.context_rows(), [0], "{clear:?}");
            // Nothing changed.
            assert_eq!(h.term.blocks().active().unwrap().context_change, None);
            h.check_invariants();
        }
    }

    #[test]
    fn environment_and_context_changes() {
        let mut h = Harness::new(20, 30);
        let change = |h: &mut Harness| {
            h.context_prompt();
            let change = h.term.blocks().active().unwrap().context_change;
            h.feed(&format!("x\r\n{C}\x1b]133;D;0\x07"));
            change
        };
        assert!(h.term.shell_environment().is_empty());
        h.report("a", "/x", "branch=main&aws=dev");
        assert_eq!(change(&mut h), None);
        assert_eq!(change(&mut h), None);
        h.report("a", "/x", "branch=main&aws=prod");
        let aws = ContextChange::Environment(EnvironmentKey::AwsProfile);
        assert_eq!(change(&mut h), Some(aws));
        h.report("a", "/x", "branch=fix&aws=dev");
        assert_eq!(change(&mut h), Some(ContextChange::Branch));
        h.report("a", "/y", "branch=main");
        assert_eq!(change(&mut h), Some(ContextChange::Directory));
        h.report("b", "/x", "branch=main");
        assert_eq!(change(&mut h), Some(ContextChange::Host));

        let blocks: Vec<_> = h.term.blocks().iter().cloned().collect();
        assert_eq!(blocks[0].branch(), Some("main"));
        assert_eq!(blocks[0].environment.get(EnvironmentKey::AwsProfile), Some("dev"));
        assert_eq!(blocks[3].branch(), Some("fix"));
        // The same report again does not take more memory.
        assert!(Arc::ptr_eq(&blocks[0].environment, &blocks[1].environment));

        // A shell on another host that does not report it.
        assert_eq!(h.term.shell_environment().branch.as_deref(), Some("main"));
        h.feed("\x1b]7;file://c/x\x07");
        assert!(h.term.shell_environment().is_empty());

        // It follows the prompt, but not the running command.
        h.prompt();
        h.report("c", "/x", "branch=one");
        assert_eq!(h.term.blocks().active().unwrap().branch(), Some("one"));
        h.feed(&format!("\r\n{C}"));
        h.report("c", "/x", "branch=two");
        assert_eq!(h.term.blocks().active().unwrap().branch(), Some("one"));
        assert_eq!(h.term.shell_environment().branch.as_deref(), Some("two"));
    }

    #[test]
    fn home_is_known_until_a_command_runs() {
        let mut h = Harness::new(20, 10);
        assert_eq!(h.term.shell_home(), None);
        h.report("a", "/x", "home=/home/me&branch=main");
        h.prompt();
        assert_eq!(h.term.shell_home(), Some("/home/me"));
        assert_eq!(h.term.shell_environment().home, None);
        h.feed(&format!("sudo -s\r\n{C}"));
        assert_eq!(h.term.shell_home(), None);
        // A shell that reports nothing but its prompt.
        h.prompt();
        assert_eq!(h.term.shell_home(), None);

        h.report("a", "/x", "home=/home/me");
        h.feed("\x1b]7;file://b/x\x07");
        assert_eq!(h.term.shell_home(), None);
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
    fn prompt_input_empty_after_resize_to_prompt_width() {
        for columns in [18, 17, 9, 6, 30] {
            let mut h = Harness::new(20, 5);
            h.feed(&format!("{A}user@host:~/src $ {B}"));
            h.term.resize(TermSize::new(columns, 5));
            assert_eq!(h.term.prompt_input_is_empty(), Some(true), "{columns}");
            h.feed("l");
            assert_eq!(h.term.prompt_input_is_empty(), Some(false), "{columns}");
        }
    }

    #[test]
    fn prompt_input_empty_with_right_prompt() {
        let empty_with = |right: &str| {
            let mut h = Harness::new(20, 5);
            h.feed(&format!("{A}$ {right}\x1b[1;3H{B}"));
            let empty = h.term.prompt_input_is_empty();
            (h, empty)
        };

        let (mut h, empty) = empty_with("\x1b[16Gmain");
        assert_eq!(empty, Some(true));
        h.feed("l");
        assert_eq!(h.term.prompt_input_is_empty(), Some(false));
        h.feed("\x08");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        // Input drawn over it.
        h.feed(" \x1b[16Gmake\x1b[3G");
        assert_eq!(h.term.prompt_input_is_empty(), None);

        // Text that does not reach the right edge, or continues below.
        assert_eq!(empty_with("\x1b[14Gmain").1, None);
        assert_eq!(empty_with("          01234567890").1, None);
        // Too close to the cursor to be sure.
        assert_eq!(empty_with("\x1b[8Gmain main ma").1, None);
    }

    #[test]
    fn prompt_input_empty_with_marked_right_prompt() {
        const START: &str = "\x1b]133;P;k=r\x07";
        const END: &str = "\x1b]133;P;k=r;end\x07";
        let empty_with = |right: &str| {
            let mut h = Harness::new(20, 5);
            h.feed(&format!("{A}$ {B}{right}\x1b[1;3H"));
            let empty = h.term.prompt_input_is_empty();
            (h, empty)
        };

        // Anywhere on the row, up to its last cell and close to the cursor.
        for right in ["\x1b[17G", "\x1b[14G", "\x1b[4G", "\x1b[3G"] {
            assert_eq!(empty_with(&format!("{right}{START}main{END}")).1, Some(true), "{right:?}");
        }
        assert_eq!(empty_with(&format!("\x1b[9G{START} main  日本 {END}")).1, Some(true));
        assert_eq!(empty_with(&format!("\x1b[17G{START}{END}")).1, Some(true));

        // Drawn again while there is input, which is erased later.
        let (mut h, _) = empty_with("");
        h.feed(&format!("ls\x1b[16G{START}main{END}\x1b[5G"));
        assert_eq!(h.term.prompt_input_is_empty(), Some(false));
        h.feed("\x1b[3G");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed("  \x1b[3G");
        assert_eq!(h.term.prompt_input_is_empty(), Some(true));

        // Input drawn over it, next to it or below it.
        for input in ["\x1b[16Gmake", "\x1b[14Gx", "\x1b[20Gx", "\x1b[2;1Hx"] {
            let mut h = empty_with(&format!("\x1b[16G{START}main{END}")).0;
            h.feed(&format!("{input}\x1b[1;3H"));
            assert_eq!(h.term.prompt_input_is_empty(), None, "{input:?}");
        }

        // Incomplete marks, and those of an earlier drawing.
        assert_eq!(empty_with(&format!("\x1b[16G{START}main")).1, None);
        assert_eq!(empty_with(&format!("\x1b[16Gmain{END}")).1, None);
        assert_eq!(empty_with(&format!("{START}\r\n\x1b[16Gmain{END}")).1, None);
        let (mut h, _) = empty_with(&format!("\x1b[16G{START}main{END}"));
        h.feed(&format!("\r\x1b[K{A}$ {B}\x1b[16Gmain\x1b[3G"));
        assert_eq!(h.term.prompt_input_is_empty(), None);
        assert_eq!(h.term.blocks().len(), 1);

        // Without a prompt there is nothing they belong to.
        let mut h = Harness::new(20, 5);
        h.feed(&format!("{START}main{END}"));
        assert!(h.term.blocks().is_empty());
        h.feed(&format!("{A}$ {B}ls\r\n{C}{START}{END}"));
        assert_eq!(h.term.blocks().active().unwrap().state, BlockState::Running);
    }

    #[test]
    fn indented_input_is_no_right_prompt() {
        let mut h = Harness::new(20, 5);
        h.prompt();
        h.feed("\x1b[16Gmain\x1b[3G");
        assert_eq!(h.term.prompt_input_is_empty(), None);
        h.feed("             ls -l\x1b[3G");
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
                context: None,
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
        assert!((0..10).all(|line| h.term.grid().marks(Line(line)).is_empty()));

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
            assert_eq!(h.term.block_output_text(BlockId(id)), None);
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

        // An overlong one is not where the shell was before either.
        h.prompt();
        h.feed("\x1b]7;file://host/tmp\x07");
        assert!(h.term.blocks().active().unwrap().cwd.is_some());
        h.feed(&format!("\x1b]7;file://host/{}\x07", "p".repeat(MAX_PATH_BYTES)));
        assert_eq!(h.term.working_directory(), None);
        assert_eq!(h.term.blocks().active().unwrap().cwd, None);
        assert_eq!(h.term.blocks().active().unwrap().host.as_deref(), Some("host"));
        h.feed("\x1bc\x1b]133;D\x07\x1b[3J");
        h.term.sweep_blocks();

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
    fn alias_of_command() {
        let mut h = Harness::new(20, 6);
        h.prompt();
        h.feed("ll\r\n\x1b]133;C;cmdline_url=ll;alias_url=ls%20-l\x07a\r\n\x1b]133;D;0\x07");
        let block = h.term.block(BlockId(0)).unwrap();
        assert_eq!(block.command.as_deref(), Some("ll"));
        assert_eq!(block.alias.as_deref(), Some("ls -l"));
        // The record has the command as it was typed.
        assert_eq!(h.last_record().command, "ll");

        h.run("ls", "a\r\n", 0);
        assert_eq!(h.term.block(BlockId(1)).unwrap().alias, None);

        // Overlong ones are cut, and count towards the memory limit.
        let alias = "x".repeat(MAX_COMMAND_BYTES * 2);
        h.prompt();
        h.feed(&format!("ll\r\n\x1b]133;C;cmdline_url=ll;alias_url={alias}\x07"));
        let block = h.term.block(BlockId(2)).unwrap();
        assert_eq!(block.alias.as_ref().unwrap().len(), MAX_COMMAND_BYTES);
        assert_eq!(
            h.term.blocks.text_bytes,
            h.term.blocks().iter().map(Block::text_bytes).sum::<usize>()
        );
    }

    #[test]
    fn alias_after_output_start() {
        const ALIAS: &str = "\x1b]133;E;alias_url=ls%20-l\x07";
        let mut h = Harness::new(20, 10);
        let alias = |h: &Harness| h.term.blocks().iter().last().and_then(|b| b.alias.clone());

        // Not at a prompt.
        h.feed(ALIAS);
        assert!(h.term.blocks().is_empty());
        h.prompt();
        h.feed(ALIAS);
        assert_eq!(alias(&h), None);

        // Only the first one counts, and it neither starts a block nor output.
        h.feed(&format!("ll\r\n\x1b]133;C;cmdline_url=ll\x07{ALIAS}"));
        assert_eq!(alias(&h).as_deref(), Some("ls -l"));
        h.feed("\x1b]133;E;alias_url=rm\x07file\r\n\x1b]133;D;0\x07");
        h.feed(ALIAS);
        assert_eq!(alias(&h).as_deref(), Some("ls -l"));
        assert_eq!(h.term.blocks().len(), 1);
        assert_eq!(h.last_record().output.text, "file\n");
        let bytes = h.term.blocks().iter().map(Block::text_bytes).sum::<usize>();
        assert_eq!(h.term.blocks.text_bytes, bytes);

        // Without a command there is nothing it could belong to.
        h.feed(&format!("{A}{B}{C}{ALIAS}"));
        assert_eq!(alias(&h), None);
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
    fn zsh_end_of_line_mark_after_resize() {
        for limit in [0, 1000] {
            for columns in [120, 81, 79, 50, 40, 20, 3] {
                let config = Config { output_capture_limit: limit, ..Config::default() };
                let mut h = Harness::with_config(80, 10, config);
                h.run("x", &format!("a\r\nfoo\x1b[7m%\x1b[0m{}\r \r", " ".repeat(79)), 0);
                h.prompt();
                assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("a\nfoo"));
                for columns in [columns, 80] {
                    h.term.resize(TermSize::new(columns, 10));
                    let text = h.term.block_output_text(BlockId(0));
                    assert_eq!(text.as_deref(), Some("a\nfoo"), "{columns}");
                }
            }
        }

        // The same character without zsh's padding is output, even on a full row.
        let mut h = Harness::new(4, 10);
        h.run("x", "foo\x1b[7m%\x1b[0m", 0);
        h.prompt();
        assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("foo%"));
    }

    #[test]
    fn resize_with_input_on_wrapped_row() {
        // A partial line in front of a prompt so long that the input starts on the next row.
        let prompt = "p".repeat(76);
        for columns in [120, 60, 81, 30] {
            let mut h = Harness::new(80, 10);
            h.run("printf foo", "foo", 0);
            h.feed(&format!("{A}{prompt}$ {B}make"));
            h.term.resize(TermSize::new(columns, 10));
            assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("foo"));
            h.check_invariants();
            h.feed(&format!(" all\r\n{C}\x1b]133;D;0\x07"));
            assert_eq!(h.last_record().command, "make all", "{columns}");
        }

        // The same with zsh, which moves to a new row by wrapping, and a prompt of two lines.
        for columns in [120, 60, 81, 30] {
            let mut h = Harness::new(80, 10);
            h.run("printf foo", &format!("foo\x1b[7m%\x1b[0m{}\r \r", " ".repeat(79)), 0);
            h.feed(&format!("{A}~/src\r\n日本 $ {B}make"));
            h.term.resize(TermSize::new(columns, 10));
            assert_eq!(h.term.block_output_text(BlockId(0)).as_deref(), Some("foo"));
            h.feed(&format!(" all\r\n{C}\x1b]133;D;0\x07"));
            assert_eq!(h.last_record().command, "make all", "{columns}");
        }
    }

    #[test]
    fn silent_commands_have_no_visible_output() {
        let mut h = Harness::new(20, 10);
        h.run("cd /", "", 0);
        let expected = VisibleBlock {
            id: BlockId(0),
            first: Line(0),
            last: Line(0),
            context: None,
            prompt: Some(Line(0)),
            output: None,
        };
        assert_eq!(h.term.visible_blocks(Line(0), Line(9)), [expected]);
        assert_eq!(h.term.block_at(Line(1)), None);

        h.prompt();
        assert_eq!(h.term.visible_blocks(Line(0), Line(9))[0], expected);
        assert_eq!(h.term.block_at(Line(1)), Some(BlockId(1)));
        assert_eq!(h.term.block_at(Line(2)), None);
        h.check_invariants();
    }

    #[test]
    fn erasing_the_end_of_long_output() {
        for erase in ["\x1b[8A\x1b[J", "\x1b[8A\x1b[3M", "\x1b[8A\x1b[9L"] {
            for resize in [(20, 11), (19, 10), (21, 30)] {
                let mut h = Harness::new(20, 10);
                h.prompt();
                h.feed(&format!("x\r\n{C}{}", numbers(600)));
                h.term.resize(TermSize::new(resize.0, resize.1));
                h.feed(&format!("{erase}end\r\n{}", numbers(700)));
                h.check_invariants();

                // There still is a single start, far up.
                assert_eq!(h.marks().len(), 2, "{erase:?} {resize:?}");
                let text = h.term.block_output_text(BlockId(0)).unwrap();
                assert!(text.starts_with("1\n2\n3\n"), "{erase:?} {resize:?}");
                assert_eq!(h.term.block_at(h.term.bottommost_line()), Some(BlockId(0)));
            }
        }
    }

    #[test]
    fn drawing_over_older_blocks() {
        let mut h = Harness::new(20, 12);
        for i in 0..4 {
            h.run("x", &format!("{i}\r\n"), 0);
        }
        h.feed("\x1b[H");
        h.run("new", "a\x1b[K\r\nb\x1b[K\r\nc\x1b[K\r\n", 0);
        h.run("new", "d\x1b[K\r\n", 0);
        h.prompt();
        assert_eq!(h.term.block_output_text(BlockId(4)).as_deref(), Some("a\nb\nc"));
        assert_eq!(h.term.block_output_text(BlockId(5)).as_deref(), Some("d"));
        for line in 0..4 {
            assert_eq!(h.term.block_at(Line(line)), Some(BlockId(4)));
        }
        h.check_invariants();
    }

    #[test]
    fn redrawing_progress_keeps_the_block_size() {
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("x\r\n{C}1\r\n2\r\n3\r\n"));
        for redraw in ["\x1b[3A", "\x1b[K1\r\n", "\x1b[J2\r\n3\r\n", "\x1bM\x1bM"] {
            h.feed(redraw);
            assert_eq!(h.term.block_lines(BlockId(0)).unwrap().end, Line(4), "{redraw:?}");
            h.check_invariants();
        }
        h.feed("\x1b[H\x1b[2Jx\r\n");
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().end, Line(1));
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
            [VisibleBlock {
                id,
                first: Line(-500),
                last: Line(-490),
                context: None,
                prompt: None,
                output: None
            }]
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
                context: None,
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

    fn config(history: usize, limit: usize) -> Config {
        let production = claritty_core::production::Rules {
            hosts: vec!["prod-*".into()],
            kube_contexts: vec!["prod-*".into()],
            ..Default::default()
        };
        Config {
            production: Arc::new(production),
            scrolling_history: history,
            output_capture_limit: limit,
            ..Config::default()
        }
    }

    #[test]
    fn history_limit_changes_at_runtime() {
        // Below, at and above the 100 or so rows that are in the history by then.
        for limit in [0, 10, 70, 100, 105, 110, 200, 2000] {
            let mut h = Harness::with_config(20, 5, config(1000, 0));
            for i in 0..20 {
                h.run(&format!("c{i}"), "out\r\n", 0);
            }
            h.feed(&numbers(65));
            assert_eq!(h.term.history_size(), 100 + 1);

            for limit in [limit, limit + 20] {
                h.term.set_options(config(limit, 0));
                h.check_invariants();
                for _ in 0..150 {
                    h.feed("\r\n");
                    h.check_invariants();
                }
                assert!(h.term.history_size() <= limit);
            }
        }
    }

    #[test]
    fn evicted_blocks_stay_away_after_lowering_history_limit() {
        let mut h = Harness::with_config(20, 5, config(1000, 0));
        for i in 0..20 {
            h.run(&format!("c{i}"), "out\r\n", 0);
        }
        h.feed(&numbers(30));
        h.term.set_options(config(h.term.history_size() + 5, 0));
        h.prompt();
        h.feed(&format!("long\r\n{C}"));

        // Rows are reused later on.
        for _ in 0..30 {
            h.feed(&numbers(100));
            h.check_invariants();
            assert_eq!(h.term.block_at(Line(0)), Some(BlockId(20)));
            assert!(h.term.block_output_text(BlockId(20)).is_some());
        }
    }

    #[test]
    fn scrolling_several_rows_above_fixed_ones() {
        for region in ["\x1b[r", "\x1b[1;5r"] {
            let mut h = Harness::with_config(20, 6, config(0, 0));
            h.feed(&format!("{A}p0\x1b]133;D\x07\r\n{A}p1\r\nx\r\ny\r\nz\r\n"));
            assert_eq!(h.term.block_at(Line(2)), Some(BlockId(1)));
            h.feed(&format!("{region}\x1b[2S\x1b[6;1H"));
            assert_eq!(h.row_text(0), "x");
            assert_eq!(h.term.block_at(Line(0)), Some(BlockId(1)), "{region:?}");
            h.check_invariants();
        }
    }

    #[test]
    fn alternate_screen_keeps_output_end() {
        for clear in ["\x1b[2J", "\x1b[H\x1b[J", "\x1b[?3h"] {
            let mut h = Harness::new(20, 10);
            h.prompt();
            h.feed(&format!("c\r\n{C}1\r\n2\r\n3\r\n4\r\n5\x1b[4A"));
            let lines = h.term.block_lines(BlockId(0));
            assert_eq!(lines.unwrap().end, 5);
            h.feed(&format!("\x1b[?1049h{clear}\x1b[?1049l"));
            assert_eq!(h.term.block_lines(BlockId(0)), lines, "{clear:?}");
        }

        // This one clears the primary screen as well.
        let mut h = Harness::new(20, 10);
        h.prompt();
        h.feed(&format!("c\r\n{C}1\r\n2\r\n3\x1b[2A\x1b[?1049h\x1bc"));
        assert_eq!(h.term.block_lines(BlockId(0)).unwrap().end, 0);
    }

    #[test]
    fn lost_output_start_stays_below_prompt() {
        let two_blocks = || {
            let mut h = Harness::new(20, 8);
            h.run("a", "one\r\n", 0);
            h.run("b", "two\r\n", 0);
            h.prompt();
            h.feed(&format!("c\r\n{C}hello\r\nworld\r\n"));
            h
        };
        let ids = |h: &Harness| -> Vec<_> {
            h.term.visible_blocks(Line(0), Line(7)).iter().map(|block| block.id.0).collect()
        };

        // The first line of the output is pushed out of the scroll region.
        let mut h = two_blocks();
        h.feed("\x1b[1;6r\x1b[H\x1bM");
        h.check_invariants();
        assert_eq!(ids(&h), [0, 1, 2]);
        assert_eq!(h.term.block_output_text(BlockId(2)).as_deref(), Some("world"));

        // The prompt goes with it, but not the blocks above.
        let mut h = two_blocks();
        h.feed("\x1b[1;6r\x1b[H\x1b[2T");
        h.check_invariants();
        assert_eq!(ids(&h), [0, 1, 2]);
        assert_eq!(h.term.block_output_text(BlockId(2)).as_deref(), Some("world"));

        // Nothing is left below the prompt on the last row.
        let mut h = Harness::new(20, 4);
        h.run("a", "", 0);
        h.prompt();
        h.feed(&format!("c\r\n{C}hello\r\nworld\x1b[H\x1bM\x1b[H"));
        h.check_invariants();
        h.feed("\x1bM");
        h.check_invariants();
        assert_eq!(h.term.block_at(Line(2)), Some(BlockId(0)));
    }

    #[test]
    fn output_stays_behind_prompt_on_a_shared_row() {
        let mut h = Harness::with_config(20, 6, config(60, 0));
        h.feed(C);
        h.term.resize(TermSize::new(8, 10));
        h.feed(&format!("\x1b[1;3rsome longer text that wraps\x1b[2J{A}\x1b[99;99H{C}"));
        h.feed("\x1b[H\r\n\x1b[M");
        h.check_invariants();
        h.term.resize(TermSize::new(41, 5));
        h.check_invariants();
        h.feed("\x1b]133;D;1\x07");
        h.check_invariants();
    }

    #[test]
    fn commands_read_back_are_bounded() {
        let mut h = Harness::with_config(200, 50, config(0, 0));
        h.feed(&"x".repeat(200 * 49 + 100));
        let input = format!("\x1b[H{A}{B}\x1b[50;200H{C}\x1b]133;D\x07").repeat(1000);
        h.feed(&input);
        assert_eq!(h.records().len(), 1000);
        let bytes: usize = h.records().iter().map(|record| record.command.len()).sum();
        assert!(bytes < input.len(), "{bytes}");

        // Up to the limit commands are complete, beyond that they are unknown.
        for (length, expected) in
            [(MAX_READ_BACK_BYTES, MAX_READ_BACK_BYTES), (MAX_READ_BACK_BYTES + 1, 0)]
        {
            let mut h = Harness::new(200, 50);
            h.prompt();
            h.feed(&format!("{}\r\n{C}\x1b]133;D\x07", "x".repeat(length)));
            assert_eq!(h.last_record().command.len(), expected);
        }
    }

    #[test]
    fn floods_of_forged_commands_are_bounded() {
        let mut h = Harness::with_config(200, 50, config(0, 100_000));
        h.feed(&format!("\x1b]7;file:///{}\x07", "d".repeat(1000)));
        h.feed(&"x".repeat(200 * 19 + 100));
        let count = 20_000;
        let forged = format!("\x1b[H{A}{B}\x1b[20;200H{C}\x1b[199Cx\x1b]133;D;1\x07");
        let input = forged.repeat(count);
        let start = Instant::now();
        h.feed(&input);
        let periods = start.elapsed().as_secs() as usize + 1;

        // All of them are reported, but only some with their text.
        let records = h.records();
        assert_eq!(records.len(), count);
        let is_full = |record: &CommandRecord| !record.command.is_empty();
        let full = records.iter().filter(|record| is_full(record)).count();
        assert!((MAX_FULL_RECORDS..=MAX_FULL_RECORDS * periods).contains(&full), "{full}");
        assert!(records[..MAX_FULL_RECORDS].iter().all(|record| {
            is_full(record) && !record.output.text.is_empty() && record.cwd.is_some()
        }));
        for record in records.iter().filter(|record| !is_full(record)) {
            assert_eq!((&*record.output.text, record.cwd.as_ref()), ("", None));
            assert!(record.output.truncated_bytes > 0);
            assert_eq!((record.exit_code, record.output.total_lines), (Some(1), 1));
        }
        let ids: Vec<_> = records.iter().map(|record| record.block.0).collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        h.check_invariants();
    }

    #[test]
    fn commands_from_the_shell_survive_bursts() {
        let mut h = Harness::with_config(20, 5, config(100, 1000));
        h.feed("\x1b]7;file:///tmp\x07");
        for i in 0..=MAX_FULL_RECORDS {
            h.run(&format!("echo {i}"), "out\r\n", 0);
        }
        let start = h.term.blocks.burst.start.unwrap();
        if start.elapsed() < BURST_PERIOD {
            let record = h.last_record();
            assert_eq!(record.command, format!("echo {MAX_FULL_RECORDS}"));
            assert_eq!(record.cwd, Some(PathBuf::from("/tmp")));
            let expected =
                CapturedOutput { text: String::new(), truncated_bytes: 4, total_lines: 1 };
            assert_eq!(record.output, expected);
        }

        // Commands that take longer are not part of it.
        h.term.blocks.burst.start = start.checked_sub(BURST_PERIOD);
        h.run("echo done", "done\r\n", 0);
        assert_eq!(h.last_record().output.text, "done\n");

        let mut burst = Burst::default();
        let period = |burst: &mut Burst, now| (0..300).filter(|_| !burst.count(now)).count();
        assert_eq!(period(&mut burst, start), MAX_FULL_RECORDS);
        assert_eq!(period(&mut burst, start + BURST_PERIOD / 2), 0);
        assert_eq!(period(&mut burst, start + BURST_PERIOD), MAX_FULL_RECORDS);
    }

    /// Feed random input and check the invariants after every `check_every`th step. Returns the
    /// highest number of open scopes.
    fn random_input(seed: u64, history: usize, steps: usize, check_every: usize) -> usize {
        let sequences = [
            K,
            K,
            "\x1b]133;P;k=c\x07\r\n\x1b]133;A\x07",
            "\x1b]133;P;k=e;env=branch=main&aws=x\x07",
            "\x1b]133;P;k=scope;here=id=r\x07",
            "\x1b]133;P;k=scope;here=id=r\x07",
            "\x1b]133;P;k=scope;here=id=a\x07",
            "\x1b]133;P;k=scope;here=id=x\x07",
            "\x1b]133;P;k=scope;here=id=y\x07",
            "\x1b]133;C;cmdline_url=ssh%20a\x07\x1b]133;P;k=scope;enter=id=a&kind=ssh&host=a\x07",
            "\x1b]133;C;cmdline_url=ssh%20b\x07\x1b]133;P;k=scope;enter=id=b&parent=a&kind=ssh&up=0\x07",
            "\x1b]133;C\x07\x1b]133;P;k=scope;enter=id=c&kind=nix\x07\x1b]133;P;k=scope;here=id=c\x07",
            "\x1b]133;P;k=scope;enter=id=c&kind=nix\x07",
            "\x1b]133;P;k=scope;enter=id=d&kind=sudo&si=0\x07",
            "\x1b]133;P;k=scope;up=id=b\x07",
            "\x1b]133;P;k=scope;ready=id=a&si=1&shell=bash\x07",
            "\x1b]133;P;k=scope;ready=id=b&si=0\x07",
            "\x1b]133;P;k=scope;ask=id=a&n=1\x07",
            "\x1b]133;P;k=scope;ask=id=b&n=515\x07",
            "\x1b]133;P;k=scope;ask=id=r&n=3\x07",
            "\x1b]133;P;k=scope;ask=id=unknown&n=4\x07",
            "\x1b]133;P;k=scope;exit=id=a&reason=lost&status=255\x07",
            "\x1b]133;P;k=scope;exit=id=b&reason=exit&status=1\x07",
            "\x1b]133;P;k=scope;exit=id=d\x07",
            "\x1b]133;P;k=scope;exit=id=unknown\x07",
            "\x1b]133;P;k=e\x07",
            "\x1b]133;P;k=e;env=kube=prod-x\x07",
            "\x1b]133;C;cmdline_url=ssh%20prod-1\x07\x1b]133;P;k=scope;enter=id=p&kind=ssh&host=prod-1\x07",
            "\x1b]133;P;k=scope;here=id=p\x07",
            "\x1b]133;P;k=scope;exit=id=p&reason=exit&status=0\x07",
            "\x1b]133;P;k=guard;n=5;line=rm%20-rf%20x\x07",
            "\x1b]133;P;k=guard;n=5;line=rm%20-rf%20x\x07",
            "\x1b]133;P;k=guard;n=5;line=%1b%07ls\x07",
            "\x1b]133;P;k=guard;n=5;long\x07",
            "\x1b]133;P;k=guard;late=held\x07",
            "\x1b]133;P;k=guard;late=run\x07",
            "\x1b]133;P;k=scope;here=id=a&guard=1\x07",
            "\x1b]133;P;k=guard;n=x;line=ls\x07",
            "\x1b]133;C;cmdline_url=rm%20-rf%20x\x07",
            "\x1b]7;file://other/\x07",
            A,
            B,
            C,
            A,
            B,
            C,
            A,
            C,
            "\x1b]133;D\x07",
            "\x1b]133;D;1\x07",
            "\x1b]133;E;alias_url=ls\x07",
            "\x1b]133;P;k=r\x07",
            "\x1b]133;P;k=r;end\x07",
            "\r\n",
            "\r\n",
            "\r\n",
            "text",
            "some longer text that wraps",
            "日本語",
            "e\u{301}",
            "\u{301}",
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
            "\x1b[99;99H",
            "\x1b[5A",
            "\x1b[2B",
            "\x1b[3C",
            "\x1b[L",
            "\x1b[3L",
            "\x1b[M",
            "\x1b[4M",
            "\x1b[2S",
            "\x1b[99S",
            "\x1b[3T",
            "\x1b[99T",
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

        let mut state = 0x2545_f491_4f6c_dd1du64 ^ (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut random = |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 20) as usize % limit
        };

        let mut h = Harness::with_config(20, 6, config(history, 500));
        h.feed(&scope("here=id=r"));
        let mut captures = HashMap::new();
        let mut announced: HashMap<String, Scope> = HashMap::new();
        let mut deepest = 0;
        // Some of them only rarely leave scopes.
        let is_deep = seed % 4 == 3;
        for step in 0..steps {
            let sequence = sequences[random(sequences.len())];
            let leaves =
                ["here=id=r", "exit=", "parent="].iter().any(|mark| sequence.contains(mark));
            if is_deep && leaves && random(60) > 0 {
                continue;
            }
            match random(200) {
                0 => h.term.resize(TermSize::new(2 + random(40), 1 + random(12))),
                1 => h.feed(&numbers(random(400))),
                2 => h.term.scroll_display(crate::grid::Scroll::Delta(random(20) as i32 - 10)),
                3 => {
                    // Mostly around how much there is right now.
                    let current = h.term.primary_grid().history_size();
                    let limits = [0, history / 2, current, current + random(300), history];
                    let limit = min(limits[random(limits.len())], history);
                    h.term.set_options(config(limit, [0, 3, 500][random(3)]));
                },
                4 if !is_deep => {
                    let keys = [
                        GuardKey::Enter,
                        GuardKey::Text("reboot"),
                        GuardKey::Clear,
                        GuardKey::Other,
                    ];
                    h.term.guard_key(keys[random(keys.len())]);
                },
                5 if !is_deep => drop(h.term.guard_paste("rm -rf x\n")),
                4..30 if is_deep => {
                    let id = random(1000);
                    h.feed(&format!("{A}{C}"));
                    h.feed(&scope(&format!("enter=id=n{id}&kind=shell")));
                    h.feed(&scope(&format!("here=id=n{id}")));
                },
                _ => {
                    let is_alt = h.term.mode().contains(TermMode::ALT_SCREEN);
                    let frames = h.term.blocks.scopes.frames().iter();
                    let has_blocks: Vec<_> =
                        frames.clone().map(|frame| frame.suspended.is_some()).collect();
                    let before: Vec<_> =
                        frames.map(|frame| (frame.scope.id, frame.outside.clone())).collect();
                    let around = h.term.surroundings();
                    h.feed(sequence);

                    let open: Vec<_> = h.term.scopes().map(|scope| scope.id).collect();
                    let kept = open.iter().zip(&before).take_while(|(a, b)| **a == b.0).count();
                    if sequence.contains("here=id=r") {
                        assert_eq!(open, [ScopeId::ROOT]);
                        assert!(!h.term.current_scope().is_uncertain);
                    }
                    let is_alt = is_alt && h.term.mode().contains(TermMode::ALT_SCREEN);
                    if is_alt && sequence.starts_with("\x1b]133;P;k=scope;here=") {
                        assert_eq!(open.len(), kept);
                    }
                    // What comes next is output of the command that opened the scope.
                    if sequence.contains(";exit=")
                        && open.len() < before.len()
                        && has_blocks[kept]
                        && h.term.blocks.active_state() == Some(BlockState::Running)
                        && let Some(active) = &h.term.blocks.active
                        && !h.term.mode().contains(TermMode::ALT_SCREEN)
                    {
                        let grid = &h.term.grid;
                        let owner = grid.owner(grid.cursor.point.line).map(|mark| mark.block);
                        let block = owner.and_then(|id| h.term.block(id)).unwrap();
                        assert_eq!(block.id, active.printing());
                        assert!(active.id == block.id || block.continues == Some(active.id));
                        assert_eq!(block.depth, open.len() - 1);
                    }
                    // Everything around a scope is as it was, unless there was more to it than that.
                    if sequence.matches("\x1b]").count() == 1 {
                        let outside = before.get(kept).map_or(&around, |(_, outside)| outside);
                        match &h.term.blocks.scopes.frames()[kept..] {
                            [] if kept < before.len() => {
                                assert_eq!(h.term.surroundings(), *outside)
                            },
                            [] => (),
                            [opened] => assert_eq!(opened.outside, *outside),
                            _ => panic!("{sequence:?}"),
                        }
                    }
                },
            }
            h.term.prompt_input_is_empty();
            deepest = max(deepest, h.term.scopes().len());

            let now = h.suspended_captures();
            for (id, capture) in &now {
                assert!(captures.get(id).is_none_or(|earlier| earlier == capture));
            }
            captures = now;
            for scope in h.term.scopes() {
                let Some(name) = &scope.announced else { continue };
                if let Some(earlier) = announced.get(name)
                    && h.term.scope(earlier.id).is_some()
                {
                    assert_eq!(earlier.kind, scope.kind);
                    assert_eq!(earlier.target.host, scope.target.host);
                }
                announced.insert(name.clone(), scope.clone());
            }
            if step % check_every == 0 {
                h.check_invariants();
            }
        }

        // Nothing but answers, and those are about scopes the terminal knows.
        for answer in h.answers() {
            // About a command: the verdict, a rule, and whether it is production.
            if answer.len() == report(5, &[0; 3]).len() {
                let rules = 0..=claritty_core::production::RULES.len() as u8;
                let mut known = rules.flat_map(|rule| {
                    (0..3).flat_map(move |verdict| (0..2).map(move |prod| [verdict, rule, prod]))
                });
                assert!(known.any(|fields| report(5, &fields) == answer), "{answer:?}");
                continue;
            }
            let is_known = |nonce| {
                let ages =
                    (0..=u8::MAX).flat_map(|age| (0..3).map(move |progress| [progress, age]));
                ages.map(|fields| report(nonce, &fields)).any(|known| known == answer)
            };
            assert!([1, 515].into_iter().any(is_known), "{answer:?}");
        }

        let rows = h.term.primary_grid().total_lines();
        assert!(h.term.blocks().len() <= 2 * MIN_PRUNE_THRESHOLD + 4 * max(rows, history));
        let bytes = h.term.blocks().iter().map(Block::text_bytes).sum::<usize>();
        assert_eq!(h.term.blocks.text_bytes, bytes);
        deepest
    }

    #[test]
    fn random_input_keeps_invariants() {
        // Checks look at the whole history, so there are fewer of them when that is long.
        let runs =
            [(0, 8_000, 1), (7, 8_000, 1), (60, 8_000, 1), (300, 8_000, 4), (1000, 15_000, 16)];
        let deepest = std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for (i, (history, steps, check_every)) in runs.into_iter().enumerate() {
                for seed in 0..4 {
                    let seed = (i * 4 + seed) as u64;
                    let run = move || random_input(seed, history, steps, check_every);
                    threads.push(scope.spawn(run));
                }
            }
            threads.into_iter().map(|thread| thread.join().unwrap()).max()
        });
        assert_eq!(deepest, Some(MAX_OPEN_SCOPES));
    }

    fn scope(what: &str) -> String {
        format!("\x1b]133;P;k=scope;{what}\x07")
    }

    impl Harness {
        /// Draw a prompt of the shell `id`, as the integration does, and type a command.
        fn start(&mut self, id: &str, command: &str) {
            self.feed(&scope(&format!("here=id={id}&shell=zsh")));
            self.prompt();
            let encoded = percent_encode(command.as_bytes());
            self.feed(&format!("{command}\r\n\x1b]133;C;cmdline_url={encoded}\x07"));
        }

        fn run_in(&mut self, id: &str, command: &str, exit_code: i32) {
            self.start(id, command);
            self.feed(&format!("out of {command}\r\n\x1b]133;D;{exit_code}\x07"));
        }

        fn chain(&self) -> Vec<String> {
            self.term.current_scope().chain.iter().map(ToString::to_string).collect()
        }

        fn active_command(&self) -> Option<(&str, BlockState)> {
            let block = self.term.blocks().active()?;
            Some((block.command.as_deref().unwrap_or_default(), block.state))
        }
    }

    #[test]
    fn nested_scopes() {
        let mut h = Harness::new(40, 30);
        h.feed("\x1b]7;file://angar/home/me\x07");
        h.start("r", "ssh jump");
        h.feed(&scope("enter=id=a&parent=r&kind=ssh&user=deploy&host=jump&up=0"));
        assert_eq!(h.active_command(), Some(("ssh jump", BlockState::Scope)));
        assert_eq!(h.term.current_scope().is_connected, Some(false));
        h.feed(&scope("up=id=a"));
        assert_eq!(h.term.current_scope().is_connected, Some(true));
        h.feed("Welcome\r\n");
        h.check_invariants();

        // The shell over there has another name for itself.
        h.run_in("A", "ls", 0);
        assert_eq!(h.last_record().host.as_deref(), Some("jump"));
        assert_eq!(h.last_record().cwd, None);
        h.feed("\x1b]7;file://jump-1/srv\x07");
        h.run_in("A", "false", 1);
        assert_eq!(h.last_record().host.as_deref(), Some("jump-1"));
        assert_eq!(h.last_record().output.text, "out of false\n");
        h.check_invariants();

        h.start("A", "ssh worker");
        h.feed(&scope("enter=id=b&parent=A&kind=ssh&host=worker"));
        h.run_in("B", "uptime", 0);
        assert_eq!(h.chain(), ["deploy@jump", "worker"]);
        let levels = h.last_record().scopes.clone();
        assert_eq!(
            levels.iter().map(|l| l.host.as_deref()).collect::<Vec<_>>(),
            [Some("jump"), Some("worker")]
        );
        h.check_invariants();

        // Leaving the inner one.
        h.start("B", "exit");
        h.feed(&format!("logout\r\n{}", scope("exit=id=b&status=0&reason=exit")));
        assert_eq!(h.active_command(), Some(("ssh worker", BlockState::Running)));
        assert_eq!(h.term.working_directory().unwrap().path, PathBuf::from("/srv"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, "ssh worker");
        assert_eq!(h.last_record().scopes.len(), 1);
        let inner = h.term.scope(ScopeId(2)).unwrap();
        assert_eq!((inner.commands, inner.failures), (1, 0));
        assert_eq!(inner.end.unwrap().reason, ScopeReason::Exit);
        h.check_invariants();

        // The connection breaks while a command runs.
        h.start("A", "sleep 100");
        h.feed(&scope("exit=id=a&status=255&reason=lost"));
        assert_eq!(h.last_record().command, "sleep 100");
        assert_eq!(h.last_record().exit_code, None);
        h.feed("\x1b]133;D;255\x07");
        let record = h.last_record();
        assert_eq!((record.command.as_str(), record.exit_code), ("ssh jump", Some(255)));
        assert_eq!((record.host.as_deref(), record.scopes.len()), (Some("angar"), 0));
        assert_eq!(record.output.text, "Welcome\n");
        let outer = h.term.scope(ScopeId(1)).unwrap();
        assert_eq!((outer.commands, outer.failures), (4, 1));
        assert_eq!(outer.end.unwrap().reason, ScopeReason::Lost);
        assert_eq!(h.term.block(record.block).unwrap().launched, Some(outer.id));
        assert_eq!(h.chain(), [""; 0]);
        h.run_in("r", "ls", 0);
        assert_eq!(h.last_record().host.as_deref(), Some("angar"));
        h.check_invariants();

        // Rows belong to the innermost block.
        let lines = h.term.block_lines(record.block).unwrap();
        assert_eq!((lines.start, lines.end), (Line(0), Line(1)));
        let ls = h.term.block_at(Line(2)).unwrap();
        assert_eq!(h.term.block(ls).unwrap().command.as_deref(), Some("ls"));
        assert_eq!(h.term.block(ls).unwrap().scope, ScopeId(1));
    }

    #[test]
    fn depths_of_rows() {
        let mut h = Harness::new(40, 12);
        let depths = |h: &Harness, start: i32, end: i32| -> Vec<(usize, bool)> {
            let depths = h.term.row_depths(Line(start), Line(end));
            depths.into_iter().flatten().map(|row| (row.depth, row.is_current)).collect()
        };
        let numbers = |rows: &[(usize, bool)]| rows.iter().map(|row| row.0).collect::<Vec<_>>();

        h.run_in("r", "ls", 0);
        h.start("r", "ssh jump");
        h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=jump"));
        h.feed("Welcome\r\n");
        assert!(h.term.row_depths(Line(0), Line(11)).is_none());

        // The header stays where it is, and the context row goes with the prompt below.
        h.feed(&scope("here=id=A&shell=zsh"));
        h.context_prompt();
        h.feed("ls\r\n\x1b]133;C\x07out\r\n\x1b]133;D;0\x07");
        assert_eq!(h.context_rows(), [4]);
        let rows = depths(&h, 0, 11);
        assert_eq!(numbers(&rows), [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1]);
        assert!(rows.iter().all(|(depth, is_current)| *is_current == (*depth == 1)));

        // Two rows deeper, and out again.
        h.start("A", "bash");
        h.feed(&scope("enter=id=b&parent=A&kind=shell"));
        h.start("B", "exit");
        let rows = depths(&h, 7, 9);
        assert_eq!(rows, [(1, false), (2, true), (2, true)]);
        h.feed(&scope("exit=id=b&status=0&reason=exit"));
        h.feed("\x1b]133;D;0\x07");
        h.start("A", "exit");
        let rows = depths(&h, 0, 10);
        assert_eq!(numbers(&rows), [0, 0, 0, 0, 1, 1, 1, 1, 2, 1, 1]);
        // What is in scopes within belongs to it.
        assert!(rows[4..].iter().all(|(_, is_current)| *is_current));
        h.feed(&scope("exit=id=a&status=0&reason=exit"));
        h.feed("\x1b]133;D;0\x07");
        h.run_in("r", "ls", 0);
        let rows = depths(&h, -1, 11);
        assert!(rows.iter().all(|(_, is_current)| !is_current));

        // In the history, and in the block cut off at the top of the range.
        h.run_in("r", "seq 20", 0);
        h.feed(&"x\r\n".repeat(20));
        let top = h.term.topmost_line().0;
        assert_eq!(numbers(&depths(&h, top, top + 10)), [0, 0, 0, 0, 1, 1, 1, 1, 2, 1, 0]);
        assert_eq!(numbers(&depths(&h, top + 5, top + 6)), [1, 1]);
        // The alternate screen has none of its own.
        h.feed("\x1b[?1049h");
        assert_eq!(numbers(&depths(&h, top + 5, top + 6)), [1, 1]);
    }

    #[test]
    fn scope_without_integration() {
        let mut h = Harness::new(40, 20);
        h.start("r", "ssh box");
        h.feed(&scope("enter=id=a&kind=ssh&host=box"));
        h.feed("$ ls\r\na.txt\r\n\x1b]133;D\x07$ exit\r\n");
        assert_eq!(h.term.current_scope().integration, Integration::Unknown);
        assert!(h.records().is_empty());
        h.feed(&scope("exit=id=a&status=0&reason=exit"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().output.text, "$ ls\na.txt\n$ exit\n");
        assert_eq!(h.term.scope(ScopeId(1)).unwrap().integration, Integration::Absent);
        h.check_invariants();

        // One that is known to have none has to say otherwise.
        h.start("r", "sudo -i");
        h.feed(&scope("enter=id=b&kind=sudo&user=root&si=0"));
        h.prompt();
        assert_eq!(h.active_command(), Some(("sudo -i", BlockState::Scope)));
        h.feed(&scope("here=id=B"));
        h.prompt();
        assert_eq!(h.active_command(), Some(("", BlockState::Prompt)));
        h.check_invariants();
    }

    #[test]
    fn scope_of_a_failed_connection() {
        let mut h = Harness::new(40, 20);
        h.start("r", "ssh nowhere");
        h.feed(&scope("enter=id=a&kind=ssh&host=nowhere&up=0"));
        h.feed(&scope("exit=id=a&status=255&reason=lost"));
        assert_eq!(h.term.scope(ScopeId(1)).unwrap().end.unwrap().reason, ScopeReason::Failed);
    }

    #[test]
    fn questions_about_scopes() {
        let mut h = Harness::new(40, 20);
        let answer = |progress: ScopeProgress| vec![report(7, &[progress.code(), 0])];
        let ask = scope("ask=id=a&n=7");
        h.start("r", "ssh box");
        h.feed(&ask);
        assert!(h.answers().is_empty());
        h.feed(&scope("enter=id=a&kind=ssh&host=box&up=0"));
        h.feed(&ask);
        assert_eq!(h.answers(), answer(ScopeProgress::None));
        h.feed(&scope("up=id=a"));
        h.feed(&ask);
        assert_eq!(h.answers(), answer(ScopeProgress::Connected));
        h.feed(&scope("ready=id=a&si=0&shell=sh"));
        assert_eq!(h.term.current_scope().integration, Integration::Absent);
        h.feed(&format!("\x1b[?1049h{ask}\x1b[?1049l"));
        assert!(h.answers().is_empty());
        h.feed(&ask);
        assert_eq!(h.answers(), answer(ScopeProgress::Ready));

        // Not for the first shell, the name a shell gave itself, or what is closed.
        h.feed(&scope("here=id=other"));
        h.feed(&format!("{}{}", scope("ask=id=r&n=7"), scope("ask=id=other&n=7")));
        h.feed(&scope("exit=id=a&status=0&reason=exit"));
        h.feed(&ask);
        assert!(h.answers().is_empty());

        // There is an end to it.
        h.feed(&scope("enter=id=c&kind=ssh"));
        h.feed(&scope("ask=id=c&n=7").repeat(100));
        assert_eq!(h.answers().len(), 4);
        // Nor does opening it again help.
        h.feed(&scope("exit=id=c"));
        h.feed(&scope("enter=id=c&kind=ssh"));
        h.feed(&scope("ask=id=c&n=7"));
        assert!(h.answers().is_empty());
        for i in 0..100 {
            h.feed(&scope(&format!("enter=id=e{i}&kind=ssh")));
            h.feed(&scope(&format!("ask=id=e{i}&n=7")));
            h.feed(&scope(&format!("exit=id=e{i}")));
        }
        assert!(h.answers().len() <= 32);
        h.check_invariants();
    }

    /// Before 4.4, bash only reports prompts, and its wrapper for ssh does the rest.
    #[test]
    fn scope_within_an_old_shell() {
        let mut h = Harness::new(40, 20);
        h.start("r", "ssh old");
        h.feed(&scope("enter=id=a&kind=ssh&host=old"));
        h.feed(&scope("ready=id=a&si=1&shell=bash"));
        h.prompt();
        h.feed("ls\r\nfile\r\n");
        h.prompt();
        h.feed(&format!("ssh new\r\n{}", scope("here=id=a&shell=bash")));
        h.feed("\x1b]133;C;cmdline_url=ssh%20new\x07");
        h.feed(&scope("enter=id=b&kind=ssh&parent=a&host=new"));
        h.run_in("b", "uptime", 0);
        assert_eq!(h.chain(), ["old", "new"]);
        h.feed(&scope("exit=id=b&status=2&reason=exit"));
        h.feed(&format!("{}\x1b]133;D;2\x07", scope("here=id=a&shell=bash")));
        h.prompt();
        let records = h.records();
        let ended: Vec<_> = records.iter().map(|r| (r.command.as_str(), r.exit_code)).collect();
        assert_eq!(ended, [("uptime", Some(0)), ("ssh new", Some(2))]);
        assert_eq!(h.chain(), ["old"]);
        assert_eq!(h.active_command(), Some(("", BlockState::Prompt)));
        h.check_invariants();
    }

    #[test]
    fn integration_that_is_on_its_way() {
        let mut h = Harness::new(40, 20);
        h.start("r", "ssh box");
        h.feed(&scope("enter=id=a&kind=ssh&host=box&up=0"));
        h.feed(&scope("ready=id=a&si=1&shell=bash"));
        let state = h.term.current_scope();
        assert_eq!((state.integration, state.is_connected), (Integration::Present, Some(true)));
        h.prompt();
        assert_eq!(h.active_command(), Some(("", BlockState::Prompt)));
        h.check_invariants();
    }

    #[test]
    fn prompt_of_an_outer_shell_closes_scopes() {
        let mut h = Harness::new(40, 30);
        h.start("r", "nix-shell");
        h.feed(&scope("enter=id=a&kind=nix&name=ops"));
        h.start("a", "ssh box");
        h.feed(&scope("enter=id=b&kind=ssh&host=box"));
        h.start("B", "vim");
        assert_eq!(h.chain(), ["nix: ops", "box"]);
        // Also when the other screen is still showing.
        h.feed("\x1b[?1049h");
        h.feed(&format!("{}\x1b]133;D;7\x07", scope("here=id=r")));
        assert!(!h.term.mode().contains(TermMode::ALT_SCREEN));
        let records = h.records();
        let ended: Vec<_> = records.iter().map(|r| (r.command.as_str(), r.exit_code)).collect();
        assert_eq!(ended, [("vim", None), ("ssh box", None), ("nix-shell", Some(7))]);
        assert_eq!(h.term.scope(ScopeId(1)).unwrap().end.unwrap().reason, ScopeReason::Unknown);
        h.prompt();
        h.check_invariants();
    }

    #[test]
    fn abandoned_screens_are_left() {
        // What vim, htop and tmux do, and more.
        let program = "\x1b[?1049h\x1b[?1;25;1000;1002;1003;1004;1005;1006;2004h\x1b=\x1b[4h\x1b[20h\
                       \x1b[?6h\x1b[?7;25;1007l\x1b[>1u\x1b[4 q\x1b[2;5r\x1b(0screen";
        for (reason, is_left) in
            [("lost", true), ("failed", true), ("unknown", true), ("signal", true), ("exit", false)]
        {
            let mut h = Harness::new(40, 10);
            h.start("r", "ssh box");
            h.feed(&scope("enter=id=a&kind=ssh&host=box"));
            h.start("B", "vim");
            let before = *h.term.mode();
            h.feed("\x1b[>5u");
            h.feed(program);
            let during = *h.term.mode();
            h.feed(&scope(&format!("exit=id=a&status=255&reason={reason}")));
            if !is_left {
                assert_eq!(*h.term.mode(), during, "{reason}");
                continue;
            }
            assert_eq!(*h.term.mode(), before, "{reason}");
            assert_eq!(h.term.scroll_region, Line(0)..Line(10), "{reason}");
            assert_eq!(h.term.cursor_style, None, "{reason}");
            h.feed("\x1b]133;D;255\x07");
            h.run_in("r", "qx", 0);
            assert_eq!(h.last_record().output.text, "out of qx\n", "{reason}");
            let text = h.term.block_output_text(h.last_record().block);
            assert_eq!(text.as_deref(), Some("out of qx"), "{reason}");
            h.check_invariants();
        }

        // Nothing was left, so this is somebody else's.
        let mut h = Harness::new(40, 10);
        h.start("r", "tmux");
        h.feed("\x1b[?1049h\x1b[?1000h");
        let before = *h.term.mode();
        h.feed(&scope("here=id=r"));
        h.feed(&scope("exit=id=r&status=1&reason=lost"));
        h.feed(&scope("exit=id=x&status=1&reason=lost"));
        assert_eq!(*h.term.mode(), before);
    }

    #[test]
    fn context_rows_tell_about_scopes() {
        let mut h = Harness::new(40, 40);
        let row = |h: &mut Harness, id: &str| {
            h.feed(&scope(&format!("here=id={id}")));
            h.context_prompt();
            // Drawing the prompt again does not change that.
            h.feed("\r\x1b[A");
            h.context_prompt();
            h.term.blocks().active().unwrap().context_change
        };
        let entered = |id| Some(ContextChange::Scope(ScopeChange::Entered(ScopeId(id))));
        let left = |id| Some(ContextChange::Scope(ScopeChange::Left(ScopeId(id))));
        let launch = |h: &mut Harness, facts: &str| {
            h.feed(&format!("x\r\n{C}"));
            h.feed(&scope(&format!("enter={facts}")));
        };
        h.report("a", "/x", "branch=main");
        assert_eq!(row(&mut h, "r"), None);
        launch(&mut h, "id=a&kind=nix&name=ops");
        h.report("a", "/x", "branch=main&nix=impure");
        assert_eq!(row(&mut h, "a"), entered(1));
        launch(&mut h, "id=b&kind=ssh&host=box");
        assert_eq!(row(&mut h, "B"), entered(2));
        h.feed(&format!("x\r\n{C}\x1b]133;D;0\x07"));
        assert_eq!(row(&mut h, "B"), None);

        // Without a shell in it that says anything.
        launch(&mut h, "id=c&kind=sudo");
        h.feed(&scope("exit=id=c&status=0&reason=exit"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(row(&mut h, "B"), left(3));

        // Both at once.
        h.feed(&scope("exit=id=a&status=0&reason=exit"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(row(&mut h, "r"), left(1));

        // Nothing of it is left for a later row.
        launch(&mut h, "id=d&kind=sudo");
        h.feed(&scope("exit=id=d&status=0&reason=exit"));
        h.feed("\x1b]133;D;0\x07");
        h.run_in("r", "ls", 0);
        assert_eq!(row(&mut h, "r"), None);
        h.check_invariants();
    }

    #[test]
    fn unannounced_scopes_are_inferred() {
        let mut h = Harness::new(40, 30);
        h.start("r", "command ssh me@box");
        h.run_in("B", "ls", 0);
        let scope = h.term.current_scope();
        assert!(scope.is_inferred);
        assert_eq!(
            (scope.kind, scope.integration),
            (claritty_core::ScopeKind::Ssh, Integration::Present)
        );
        assert_eq!(h.chain(), ["me@box"]);
        h.run_in("r", "ls", 0);
        assert_eq!(h.chain(), [""; 0]);
        h.check_invariants();
    }

    #[test]
    fn command_with_several_scopes() {
        let mut h = Harness::new(40, 30);
        h.start("r", "ssh a; ssh b");
        for host in ["a", "b"] {
            h.feed(&scope(&format!("enter=id={host}&kind=ssh&host={host}")));
            h.run_in(&host.to_uppercase(), "ls", 0);
            h.feed(&scope(&format!("exit=id={host}&status=0&reason=exit")));
            h.feed("closed\r\n");
            h.check_invariants();
        }
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().output.text, "closed\nclosed\n");
        assert_eq!(h.term.block(BlockId(0)).unwrap().launched, Some(ScopeId(2)));
    }

    /// Records as the command, the scopes and whether they are uncertain.
    fn places(h: &Harness) -> Vec<(String, String, bool)> {
        let place = |record: &Arc<CommandRecord>| {
            let scopes: Vec<_> = record.scopes.iter().map(ToString::to_string).collect();
            (record.command.clone(), scopes.join(" > "), record.is_scope_uncertain)
        };
        h.records().iter().map(place).collect()
    }

    fn place(command: &str, scopes: &str, is_uncertain: bool) -> (String, String, bool) {
        (command.into(), scopes.into(), is_uncertain)
    }

    #[test]
    fn first_name_of_a_shell_stays() {
        let mut h = Harness::new(60, 30);
        h.run_in("r", "ls", 0);
        h.start("r", "cat evil");
        h.feed("\x1b]133;D\x07");
        h.feed(&scope("here=id=evil"));
        assert!(h.term.current_scope().is_uncertain);
        h.feed("\x1b]133;C;cmdline_url=ssh%20prod\x07");
        h.feed(&scope("here=id=r&shell=zsh"));
        assert!(!h.term.current_scope().is_uncertain);
        h.feed("\x1b]133;D;0\x07");
        h.run_in("r", "local", 0);
        assert_eq!(h.term.scopes().len(), 1);
        assert_eq!(h.records().len(), 4);
        assert_eq!(places(&h)[3], place("local", "", false));
        h.check_invariants();

        // The name has no use later on, and there may be many.
        h.start("r", "ssh prod");
        h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=prod"));
        h.start("a", "cat evil");
        h.feed(&scope("here=id=evil"));
        assert!(h.term.current_scope().is_uncertain);
        h.feed("\x1b]133;D\x07");
        for i in 0..100 {
            h.feed(&scope(&format!("here=id=evil{i}")));
        }
        h.check_invariants();
        assert!(h.term.current_scope().is_uncertain);
        h.feed(&scope("here=id=r"));
        assert_eq!((h.term.scopes().len(), h.term.current_scope().is_uncertain), (1, false));
    }

    #[test]
    fn forged_scopes_do_not_stick() {
        let mut h = Harness::new(60, 30);
        h.run_in("r", "ls", 0);
        h.start("r", "cat evil");
        h.feed("\x1b]133;D\x07");
        h.feed(&scope("here=id=evil"));
        for i in 0..MAX_OPEN_SCOPES {
            h.feed(C);
            h.feed(&scope(&format!("enter=id=e{i}&kind=shell")));
            h.feed(&scope(&format!("here=id=h{i}")));
        }
        assert_eq!(h.term.scopes().len(), MAX_OPEN_SCOPES);
        h.check_invariants();
        h.feed(&scope("here=id=r&shell=zsh"));
        assert_eq!(h.term.scopes().len(), 1);
        h.feed("\x1b]133;D;0\x07");
        h.start("r", "ssh prod");
        h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=prod"));
        h.run_in("a", "reboot", 0);
        assert_eq!(places(&h).last(), Some(&place("reboot", "prod", false)));
        h.check_invariants();
    }

    #[test]
    fn suspended_scopes_are_resumed() {
        let mut h = Harness::new(60, 30);
        h.start("r", "ssh prod");
        h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=prod&via=jump"));
        h.run_in("A", "ls", 0);
        let chain = h.last_record().scopes.clone();
        // With and without a wrapper that tells about it, which ends with ssh.
        for exit in ["", "exit=id=a&status=148&reason=exit"] {
            h.feed(&scope(exit));
            h.feed(&scope("here=id=r"));
            h.feed("\x1b]133;D;148\x07");
            h.run_in("r", "make", 0);
            h.start("r", "fg");
            h.run_in("A", "reboot", 0);
            assert_eq!(h.last_record().scopes, chain);
            assert_eq!(h.last_record().host.as_deref(), Some("prod"));
            let resumed = h.term.current_scope();
            assert_eq!((resumed.is_inferred, resumed.is_uncertain), (false, false));
            assert_eq!((resumed.kind, resumed.commands), (claritty_core::ScopeKind::Ssh, 1));
            h.check_invariants();
        }

        // `suspend` in a shell within that, and then all of it.
        h.start("A", "bash");
        h.feed(&scope("enter=id=b&parent=a&kind=shell&name=bash"));
        h.start("b", "suspend");
        h.feed(&scope("here=id=a"));
        h.feed("\x1b]133;D;147\x07");
        h.start("A", "fg");
        h.run_in("b", "one", 0);
        h.feed(&scope("here=id=r"));
        h.feed("\x1b]133;D;148\x07");
        h.start("r", "fg");
        h.run_in("b", "two", 0);
        h.check_invariants();
        h.start("b", "exit");
        h.feed(&scope("exit=id=b&status=0&reason=exit"));
        h.run_in("A", "three", 0);
        h.check_invariants();
        h.feed(&scope("here=id=r"));
        h.feed("\x1b]133;D;148\x07");
        h.start("r", "fg");
        h.run_in("b", "again", 0);
        h.start("b", "exit");
        h.run_in("A", "after", 0);
        h.check_invariants();
        h.start("A", "exit");
        h.run_in("r", "four", 0);
        let places = places(&h);
        for (command, scopes) in [
            ("one", "prod > bash"),
            ("two", "prod > bash"),
            ("three", "prod"),
            ("after", "prod"),
            ("four", ""),
        ] {
            assert!(places.contains(&place(command, scopes, false)), "{command}: {places:?}");
        }
        assert_eq!(h.term.scopes().len(), 1);
    }

    #[test]
    fn remote_shells_do_not_become_local() {
        let connect = || {
            let mut h = Harness::new(60, 30);
            h.start("r", "ssh prod");
            h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=prod"));
            h.run_in("a", "ls", 0);
            h.start("a", "cat evil");
            h
        };
        let exit = scope("exit=id=a&status=0&reason=exit");
        let here = scope("here=id=a");
        let end = "\x1b]133;D;0\x07";
        let new = scope("enter=id=x&kind=shell&name=mine");
        let again = scope("enter=id=a&kind=shell&name=mine");
        let stranger = scope("here=id=x");
        let flood: String = (0..MAX_CLOSED_SCOPES + 1)
            .map(|i| scope(&format!("enter=id=e{i}&kind=shell")) + &scope(&format!("exit=id=e{i}")))
            .collect();
        for forged in [
            exit.clone(),
            format!("{exit}{end}"),
            format!("{exit}{end}{here}"),
            format!("{exit}{end}{stranger}"),
            format!("{exit}{stranger}"),
            format!("{exit}{end}{C}{stranger}"),
            format!("{exit}{end}{A}{B}"),
            format!("{exit}{new}"),
            format!("{exit}{new}{stranger}"),
            format!("{exit}{end}{C}{new}{stranger}"),
            format!("{exit}{again}"),
            format!("{exit}{end}{C}{again}{here}"),
            format!("{exit}{flood}{end}"),
            format!("{exit}{flood}{end}{here}"),
        ] {
            let mut h = connect();
            let before = h.records().len();
            h.feed(&forged);
            h.feed(&format!("{here}{end}"));
            for _ in 0..3 {
                h.run_in("a", "reboot", 0);
            }
            h.check_invariants();
            let is_remote = |scope: &Scope| scope.chain.iter().any(|level| level.kind.is_remote());
            let scope = h.term.current_scope();
            assert!(is_remote(scope) || scope.is_uncertain, "{forged:?}");
            for record in &h.records()[before..] {
                let is_remote = record.scopes.iter().any(|level| level.kind.is_remote());
                let is_known = is_remote || record.is_scope_uncertain;
                assert!(record.command != "reboot" || is_known, "{forged:?} {record:?}");
            }

            // Home again.
            h.start("a", "exit");
            h.run_in("r", "local", 0);
            assert_eq!(places(&h).last(), Some(&place("local", "", false)), "{forged:?}");
            assert_eq!(h.term.scopes().len(), 1);
            h.check_invariants();
        }
    }

    #[test]
    fn prompts_after_a_scope_are_uncertain() {
        // Those of a shell that does not say which one it is.
        let mut h = Harness::new(60, 30);
        h.start("r", "ssh a; ssh b");
        h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=a"));
        h.feed(&scope("exit=id=a&status=0&reason=exit"));
        assert!(!h.term.current_scope().is_uncertain);
        h.run("reboot", "", 0);
        assert_eq!(places(&h).last(), Some(&place("reboot", "", true)));
        // What is opened there stays that way.
        h.feed(&format!("{A}{B}{C}"));
        h.feed(&scope("enter=id=b&kind=nix"));
        h.run_in("b", "ls", 0);
        assert_eq!(places(&h).last(), Some(&place("ls", "nix shell", true)));
        h.feed(&scope("here=id=r"));
        h.feed("\x1b]133;D;0\x07");
        h.run_in("r", "ls", 0);
        assert_eq!(places(&h).last(), Some(&place("ls", "", false)));

        // Not if the next one is announced by the shell itself.
        h.start("r", "ssh a; bash");
        h.feed(&scope("enter=id=c&parent=r&kind=ssh&host=a"));
        h.feed(&scope("exit=id=c&status=0&reason=exit"));
        h.feed(&scope("enter=id=d&parent=r&kind=shell&name=bash"));
        h.run_in("d", "ls", 0);
        assert_eq!(places(&h).last(), Some(&place("ls", "bash", false)));
        h.check_invariants();
    }

    #[test]
    fn no_scope_starts_on_the_alternate_screen() {
        let mut h = Harness::new(60, 30);
        h.start("r", "ssh a");
        h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=a"));
        h.start("a", "bash");
        h.feed(&scope("enter=id=b&parent=a&kind=shell"));
        h.start("b", "tool");
        h.feed("\x1b[?1049h");
        h.feed(&scope("here=id=x"));
        assert_eq!(h.term.scopes().len(), 3);
        assert!(!h.term.current_scope().is_uncertain);
        // Those of shells further out count.
        h.feed(&scope("here=id=a"));
        assert_eq!(h.term.scopes().len(), 2);
        h.feed("\x1b[?1049h");
        h.feed(&scope("here=id=b"));
        assert_eq!(h.term.scopes().len(), 2);
        h.feed("\x1b[?1049l");
        h.check_invariants();
    }

    #[test]
    fn screens_of_shells_that_exited_are_left() {
        let mut h = Harness::new(40, 10);
        h.start("r", "kubectl exec -it web-0 -- bash");
        let before = *h.term.mode();
        h.feed(&scope("enter=id=a&parent=r&kind=kube&pod=web-0&si=0"));
        h.feed("\x1b[?1049h\x1b[?1000h\x1b[?25l");
        h.feed(&scope("exit=id=a&status=1&reason=exit"));
        assert!(h.term.mode().contains(TermMode::ALT_SCREEN));
        h.feed(&scope("here=id=r"));
        assert_eq!(*h.term.mode(), before);
        h.feed("\x1b]133;D;1\x07");

        // One that the rest of the command opened is its own.
        h.start("r", "ssh a; tmux attach");
        h.feed(&scope("enter=id=b&parent=r&kind=ssh"));
        h.feed("\x1b[?1049h");
        h.feed(&scope("exit=id=b&status=0&reason=exit"));
        h.feed("\x1b[?1049l\x1b[?1049h");
        h.feed(&scope("here=id=r"));
        assert!(h.term.mode().contains(TermMode::ALT_SCREEN));
    }

    #[test]
    fn output_around_a_scope() {
        for columns in [60, 10] {
            let mut h = Harness::new(60, 30);
            h.start("r", "ssh a");
            h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=a"));
            h.feed("one\r\nlast line without end");
            h.run_in("a", "ls", 0);
            h.feed("in");
            h.term.resize(TermSize::new(columns, 30));
            h.feed(&scope("exit=id=a&status=0&reason=exit"));
            h.feed("side\r\nclosed\r\n\x1b]133;D;0\x07");
            let text = &h.last_record().output.text;
            assert_eq!(text, "one\nlast line without end\nside\nclosed\n");
            h.check_invariants();
        }

        // Neither blanks nor the mark of zsh are a line.
        let mut h = Harness::new(10, 30);
        h.start("r", "bash");
        h.feed(&scope("enter=id=a&parent=r&kind=shell"));
        h.feed(&format!("out\r\n\x1b[7m%\x1b[0m{:9}\r \r", ""));
        h.run_in("a", "ls", 0);
        h.feed(&scope("here=id=r"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.last_record().output.text, "out\n");
    }

    #[test]
    fn rows_after_a_scope_belong_to_its_header() {
        let mut h = Harness::new(40, 30);
        h.run_in("r", "ls", 0);
        h.start("r", "bash; seq 3");
        h.feed(&scope("enter=id=a&parent=r&kind=shell"));
        h.feed("before\r\n");
        h.run_in("a", "inner", 0);
        h.start("a", "exit");
        h.feed("exit\r\n");
        h.feed(&scope("exit=id=a&status=0&reason=exit"));
        h.feed("1\r\n2\r\n");
        h.check_invariants();

        let check = |h: &Harness| {
            let text: Vec<_> = (0..30).map(|line| h.row_text(line)).collect();
            let row = |text_: &str| Line(text.iter().position(|row| row == text_).unwrap() as i32);
            let block = |line| h.term.block(h.term.block_at(line).unwrap()).unwrap();
            let header = block(row("before"));
            let exit = block(row("exit"));
            assert_eq!((header.command.as_deref(), header.depth), (Some("bash; seq 3"), 0));
            assert_eq!((exit.command.as_deref(), exit.depth), (Some("exit"), 1));
            let more = block(row("1"));
            assert_eq!((more.continues, more.depth), (Some(header.id), 0));
            assert_eq!(more.command, header.command);
            assert_eq!((more.state, more.exit_code), (header.state, header.exit_code));
            assert_eq!(block(row("2")).id, more.id);

            let lines = h.term.block_lines(more.id).unwrap();
            assert_eq!((lines.start, lines.output, lines.prompt), (row("1"), Some(row("1")), None));
            assert_eq!(h.term.block_lines(exit.id).unwrap().end, row("exit"));
            let visible = h.term.visible_blocks(Line(0), Line(29));
            assert!(visible.iter().any(|block| (block.id, block.first) == (more.id, row("1"))));
            let mut extents = Vec::new();
            h.term.block_extents(&mut extents);
            assert!(
                extents.iter().any(|e| (e.id, e.first, e.state) == (more.id, row("1"), more.state))
            );
            let depths: Vec<_> = h.term.row_depths(row("exit"), row("2")).unwrap().collect();
            assert_eq!(depths.iter().map(|row| row.depth).collect::<Vec<_>>(), [1, 0, 0]);
            (header.id, row("1"), row("exit"))
        };
        check(&h);
        h.feed("3\r\n");
        h.feed(&scope("here=id=r"));
        h.feed("\x1b]133;D;4\x07");
        h.run_in("r", "last", 0);
        let (header, first, exit) = check(&h);
        assert_eq!(h.term.block(header).unwrap().exit_code, Some(4));
        assert_eq!(h.term.block_output_text(header).as_deref(), Some("before\n1\n2\n3"));
        let records = h.records();
        assert_eq!(records.iter().filter(|r| r.block >= header).count(), 4);
        assert_eq!(records[3].output.text, "before\n1\n2\n3\n");
        // It is no command to jump to.
        assert_eq!(h.term.next_prompt(exit), Some(first + 3));
        assert_eq!(h.term.prev_prompt(first + 3), Some(exit - 1));
        h.check_invariants();
        h.term.resize(TermSize::new(25, 30));
        check(&h);

        // Nothing is left if there was nothing.
        let count = h.term.blocks().len();
        h.start("r", "bash");
        h.feed(&scope("enter=id=b&parent=r&kind=shell"));
        h.start("b", "exit");
        h.feed(&scope("exit=id=b&status=0&reason=exit"));
        h.feed(&scope("here=id=r"));
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.term.blocks().len(), count + 2);
        h.check_invariants();

        // Clearing the screen is part of the command as well.
        h.start("r", "bash; clear");
        h.feed(&scope("enter=id=c&parent=r&kind=shell"));
        h.start("c", "exit");
        h.feed(&scope("exit=id=c&status=0&reason=exit"));
        h.feed("\x1b[2J\x1b[Hcleared\r\n");
        let block = h.term.block(h.term.block_at(Line(0)).unwrap()).unwrap();
        assert_eq!((block.command.as_deref(), block.depth), (Some("bash; clear"), 0));
        h.check_invariants();
    }

    #[test]
    fn resizing_with_output_around_a_scope() {
        for seed in 0..500usize {
            let mut h = Harness::new(5 + seed % 40, 5);
            h.start("r", "ssh a");
            h.feed(&scope("enter=id=a&parent=r&kind=ssh&host=a"));
            h.feed(&"x".repeat(seed % 97));
            h.run_in("a", "ls", 0);
            h.term.resize(TermSize::new(2 + seed * 7 % 60, 3 + seed % 5));
            h.feed(&scope("exit=id=a&status=0&reason=exit"));
            h.feed("cl\x1b[1Ko\x1b[2Ps\x1b[3@ed\x1b[K\tq\r\n\x1b]133;D;0\x07");
            let record = h.last_record();
            let first = record.output.text.lines().next();
            assert!(seed % 97 == 0 || first == Some(&"x".repeat(seed % 97)), "{record:?}");
            h.check_invariants();
        }
    }

    #[test]
    fn forged_scopes() {
        // Not without a shell that reports itself, a running command, or for unknown ids.
        let mut h = Harness::new(40, 30);
        h.prompt();
        h.feed(&format!("x\r\n{C}"));
        h.feed(&scope("here=id=evil"));
        h.feed(&scope("enter=id=a&kind=ssh"));
        assert_eq!(h.term.scopes().len(), 1);
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.records().len(), 1);
        h.feed(&scope("here=id=r"));
        h.feed(&scope("enter=id=a&kind=ssh"));
        assert_eq!(h.term.scopes().len(), 1);
        h.feed(&scope("exit=id=r"));

        // As deep as it goes, and all gone with the next prompt.
        h.start("r", "cat evil");
        for i in 0..100 {
            h.feed(&scope(&format!("enter=id=e{i}&kind=ssh")));
            h.feed(&format!("{}{A}{B}{C}", scope(&format!("here=id=h{i}"))));
        }
        assert_eq!(h.term.scopes().len(), MAX_OPEN_SCOPES);
        h.check_invariants();
        h.feed(&scope("here=id=r"));
        h.feed("\x1b]133;D;3\x07");
        assert_eq!(
            (h.last_record().command.as_str(), h.last_record().exit_code),
            ("cat evil", Some(3))
        );

        for i in 0..2 * MAX_CLOSED_SCOPES {
            h.start("r", "x");
            h.feed(&scope(&format!("enter=id=e{i}&kind=ssh")));
            h.feed(&scope(&format!("exit=id=e{i}")));
        }
        h.check_invariants();
        assert!(h.term.scope(ScopeId(1)).is_none());
    }

    #[test]
    fn headers_outlive_their_rows() {
        let mut h = Harness::with_config(20, 5, config(10, 1000));
        h.start("r", "nix-shell");
        h.feed(&scope("enter=id=a&kind=nix"));
        for i in 0..200 {
            h.run_in("a", &format!("echo {i}"), 0);
        }
        h.feed("\x1b[2J\x1b[3J");
        h.check_invariants();
        h.feed(&scope("exit=id=a&status=0&reason=exit"));
        h.feed("\x1b[2J\x1b[H\x1b]133;D;0\x07");
        assert_eq!(h.last_record().command, "nix-shell");
        h.run_in("r", "ls", 0);
        h.check_invariants();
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
            scopes: Arc::default(),
            is_scope_uncertain: false,
            exit_code: None,
            started_at: SystemTime::UNIX_EPOCH,
            duration: Duration::ZERO,
            output: CapturedOutput::default(),
            flags: CommandFlags::default(),
        };
        assert_eq!(format!("{:?}", Event::CommandFinished(Arc::new(record))), "CommandFinished(7)");
    }
}
