//! Asking the right helper about the line under the pointer.
//!
//! Nothing is read ahead: output is only parsed once the pointer is on it, one line at a time.
//! How much was printed does not matter. The one thing that can need a look at other lines is a
//! helper asking for the [paragraph](RowsView::paragraph) of its line, or walking
//! [up](RowsView::walk_up) itself. Both have a limit.
//!
//! The items on the line are kept while the pointer stays on it, so that frames caused by
//! something else (output further down, a blinking cursor) do not parse again. There is no counter
//! that tells whether the grid changed. Instead the text the items came from is compared, along
//! with the lines further up that mattered. This covers scrolling, resizing, and
//! programs changing the line.

use std::cell::RefCell;
use std::path::PathBuf;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::scopes::Scope;
use claritty_core::scope::is_remote_command;
use claritty_core::{BlockId, RowKind, kube};

use super::helpers::shell::first_word;
use super::helpers::{
    self, BlockContext, Helper, Item, LineAbove, LinesAbove, Paragraph, ParsedCommand, RowsView,
};
use super::row::Row;

/// Most rows looked at above a line to find where its paragraph starts.
const MAX_ROWS: usize = 4096;

/// Most rows a helper can walk up. It looks at more of each.
const MAX_WALK: usize = 2048;

/// Lines a helper gets from the start of a paragraph.
const PARAGRAPH_LINES: usize = 8;

/// Blocks searched for one whose shell reported what an alias stands for.
const MAX_ALIAS_BLOCKS: usize = 256;

/// Reads lines of output with helpers.
#[derive(Default)]
pub struct Reader {
    /// More names for `kubectl`, for aliases the shell says nothing about.
    pub kubectl_names: Vec<String>,
    command: Option<Command>,
    line: Option<ReadLine>,
}

/// What is known about the command of the block that was looked at last.
struct Command {
    block: BlockId,
    is_remote: bool,
    helper: Option<(&'static dyn Helper, ParsedCommand)>,
}

/// The line that was looked at last.
struct ReadLine {
    block: BlockId,
    columns: usize,
    text: Vec<char>,
    /// What the helper looked at above the line.
    heads: Vec<Head>,
    /// `None` if the default helper is asked for them.
    items: Option<Vec<Item>>,
}

/// A line above the one that was read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Head {
    /// Too far away, or gone. With the place of the line, as there is no text to compare.
    Unknown(usize, Line),
    /// Start of the paragraph: rows above the line, and the text there.
    Paragraph(i32, Vec<char>),
    /// Another line, given in the same way.
    Line(i32, Vec<char>),
}

/// Gives helpers access to the lines above one, and remembers what they looked at.
struct Above<'a, T> {
    terminal: &'a Term<T>,
    block: BlockId,
    line: Line,
    heads: RefCell<Vec<Head>>,
}

impl<T> Above<'_, T> {
    fn unknown(&self) -> Head {
        Head::Unknown(self.terminal.history_size(), self.line)
    }
}

impl<T> LinesAbove for Above<'_, T> {
    fn paragraph(&self) -> Option<Paragraph> {
        let found = find_paragraph(self.terminal, self.block, self.line);
        let (head, paragraph) = match found {
            Some((rows, text, paragraph)) => (Head::Paragraph(rows, text), Some(paragraph)),
            None => (self.unknown(), None),
        };
        self.heads.borrow_mut().push(head);
        paragraph
    }

    fn walk_up(&self, visit: &mut dyn FnMut(&LineAbove<'_>) -> bool) {
        let grid = self.terminal.grid();
        let last_column = grid.last_column();
        let wraps = |line: Line| grid[line][last_column].flags.contains(Flags::WRAPLINE);
        let top = (self.line - MAX_WALK).max(grid.topmost_line());

        let mut start = self.line;
        while start > top && !starts_output(self.terminal, self.block, start) {
            start -= 1;
            while start > top && wraps(start - 1) {
                start -= 1;
            }
            let text = || Row::read(self.terminal, Point::new(start, Column(0))).text;
            let cells = &grid[start];
            let cell = |column| if column > last_column.0 { ' ' } else { cells[Column(column)].c };
            if !visit(&LineAbove { cell: &cell, text: &text }) {
                self.heads.borrow_mut().push(Head::Line((self.line - start).0, text()));
                return;
            }
        }
        self.heads.borrow_mut().push(self.unknown());
    }
}

impl Reader {
    /// Whether the command of a block ran somewhere else, or runs a shell or program there.
    pub fn is_remote<T>(&mut self, terminal: &Term<T>, block: &Block) -> bool {
        is_in_remote_scope(terminal, block)
            || self.command(terminal, block).is_some_and(|command| command.is_remote)
    }

    /// Whether the command of a block, wherever it ran, runs a shell or program somewhere else.
    pub fn goes_elsewhere<T>(&mut self, terminal: &Term<T>, block: &Block) -> bool {
        opened_remote_scope(terminal, block)
            || self.command(terminal, block).is_some_and(|command| command.is_remote)
    }

    /// Items at a character of a line, best first. `None` if this is for the default helper.
    pub fn items<T>(
        &mut self,
        terminal: &Term<T>,
        block: &Block,
        row: &Row,
        index: usize,
    ) -> Option<Vec<Item>> {
        self.command(terminal, block)?.helper.as_ref()?;
        let (line, _) = row.rows();
        if !is_output(terminal, block.id, line) {
            return None;
        }

        if !self.line.as_ref().is_some_and(|read| read.is_current(terminal, block.id, row)) {
            let (helper, command) = self.command.as_ref()?.helper.as_ref()?;
            let above = Above { terminal, block: block.id, line, heads: RefCell::default() };
            let context = BlockContext { command };
            let is_foreign = helper.is_foreign(&context, &row.text);
            let items =
                (!is_foreign).then(|| helper.parse(&context, &RowsView::new(&row.text, &above)));
            self.line = Some(ReadLine {
                block: block.id,
                columns: terminal.columns(),
                text: row.text.clone(),
                heads: above.heads.into_inner(),
                items,
            });
        }

        let items = self.line.as_ref()?.items.as_ref()?.iter();
        Some(items.filter(|item| item.range.contains(&index)).cloned().collect())
    }

    /// Where the command of a block ran, for a shell in `directory`.
    pub fn directory<T>(
        &mut self,
        terminal: &Term<T>,
        block: &Block,
        directory: Option<PathBuf>,
        home: Option<&str>,
    ) -> Option<PathBuf> {
        let command = self.command(terminal, block).and_then(|command| command.helper.as_ref());
        match command {
            Some((_, command)) => command.directory(directory, home),
            None => directory,
        }
    }

    /// The command of a block, if a helper reads its output.
    pub fn parsed<T>(&mut self, terminal: &Term<T>, block: &Block) -> Option<&ParsedCommand> {
        let (_, parsed) = self.command(terminal, block)?.helper.as_ref()?;
        Some(parsed)
    }

    fn command<T>(&mut self, terminal: &Term<T>, block: &Block) -> Option<&Command> {
        // It does not change once the command is running, and is not known before.
        let line = block.command.as_deref()?;
        if self.command.as_ref().is_none_or(|command| command.block != block.id) {
            let (parsed, is_remote) = parse(terminal, block, line, &self.kubectl_names);
            self.command = Some(Command {
                block: block.id,
                is_remote,
                helper: parsed.and_then(|parsed| Some((helpers::find(&parsed)?, parsed))),
            });
        }
        self.command.as_ref()
    }
}

/// Understand the command of a block, and tell whether it runs something on another machine.
fn parse<T>(
    terminal: &Term<T>,
    block: &Block,
    line: &str,
    kubectl_names: &[String],
) -> (Option<ParsedCommand>, bool) {
    let known = |word| known_alias(terminal, block, word);
    let alias = block.alias.as_deref().or_else(|| known(first_word(line)));
    let parsed = ParsedCommand::new(line, alias);
    // The alias is the one of `cd` if that comes first.
    let own_alias = parsed
        .as_ref()
        .filter(|parsed| !parsed.directories.is_empty())
        .and_then(|parsed| known(&parsed.program));
    let mut parsed = match own_alias {
        Some(alias) => parsed.and_then(|parsed| parsed.with_alias(alias)),
        None => parsed,
    };
    if let Some(parsed) = &mut parsed {
        parsed.is_kubectl |= kubectl_names.iter().any(|name| name == parsed.name());
    }
    let is_remote = is_remote_command(line)
        || alias.is_some_and(is_remote_command)
        || own_alias.is_some_and(is_remote_command);
    (parsed, is_remote)
}

/// The command of a block if it is `kubectl`, with what it was asked for.
pub fn kubectl<T>(
    terminal: &Term<T>,
    block: &Block,
    names: &[String],
) -> Option<(ParsedCommand, kube::Command)> {
    let (parsed, is_remote) = parse(terminal, block, block.command.as_deref()?, names);
    let parsed = parsed.filter(|_| !is_remote && !opened_remote_scope(terminal, block))?;
    let command = helpers::kubectl::parse(&parsed)?;
    Some((parsed, command))
}

/// What is above a line printed by `kubectl` that says how to read it.
#[derive(Debug, Default)]
pub struct KubectlContext {
    pub header: Option<kube::Header>,
    /// Name of the last field that is not indented, in the output of `describe`.
    pub section: String,
}

pub fn kubectl_context<T>(
    terminal: &Term<T>,
    block: &Block,
    command: &kube::Command,
    row: &Row,
) -> KubectlContext {
    let (line, _) = row.rows();
    let above = Above { terminal, block: block.id, line, heads: RefCell::default() };
    let rows = RowsView::new(&row.text, &above);
    let mut context = KubectlContext::default();
    if command.verb == kube::Verb::Get {
        context.header = helpers::kubectl::header(&rows);
        return context;
    }
    rows.walk_up(&mut |above| {
        let is_field = (above.cell)(0) != ' ';
        if is_field && let Some((_, name, _)) = kube::describe::field(&(above.text)()) {
            context.section = name;
            return false;
        }
        true
    });
    context
}

/// What a line of a block printed by `kubectl` is about.
pub fn kubectl_row<T>(
    terminal: &Term<T>,
    block: &Block,
    command: &kube::Command,
    row: &Row,
) -> Option<kube::Row> {
    let (line, _) = row.rows();
    if !is_output(terminal, block.id, line) {
        return None;
    }
    let above = Above { terminal, block: block.id, line, heads: RefCell::default() };
    helpers::kubectl::row(command, &RowsView::new(&row.text, &above))
}

/// Whether a block is in a shell on another machine, or opened one.
fn is_in_remote_scope<T>(terminal: &Term<T>, block: &Block) -> bool {
    runs_remotely(terminal, block) || opened_remote_scope(terminal, block)
}

/// Whether a block is in a shell on another machine.
pub fn runs_remotely<T>(terminal: &Term<T>, block: &Block) -> bool {
    terminal.scope(block.scope).is_some_and(is_remote)
}

fn opened_remote_scope<T>(terminal: &Term<T>, block: &Block) -> bool {
    let launched = block.launched.and_then(|id| terminal.scope(id));
    // Those within a remote one are remote as well, whatever they are.
    launched.is_some_and(|scope| scope.kind.is_remote())
        || launched.is_some_and(is_remote) && !runs_remotely(terminal, block)
}

fn is_remote(scope: &Scope) -> bool {
    scope.chain.iter().any(|level| level.kind.is_remote())
}

impl ReadLine {
    fn is_current<T>(&self, terminal: &Term<T>, block: BlockId, row: &Row) -> bool {
        if (self.block, self.columns) != (block, terminal.columns()) || self.text != row.text {
            return false;
        }
        self.heads.iter().all(|head| match head {
            Head::Unknown(history, line) => {
                (*history, *line) == (terminal.history_size(), row.rows().0)
            },
            Head::Paragraph(rows, text) => {
                // Lines with the same text can be in several paragraphs, but each starts with
                // another one.
                let head = row.rows().0 - *rows;
                head >= terminal.topmost_line()
                    && starts_paragraph(terminal, block, head) == Some(true)
                    && Row::read(terminal, Point::new(head, Column(0))).text == *text
            },
            Head::Line(rows, text) => {
                let head = row.rows().0 - *rows;
                head >= terminal.topmost_line()
                    && Row::read(terminal, Point::new(head, Column(0))).text == *text
            },
        })
    }
}

/// What the shell said before about a word that starts a command.
///
/// bash only reports commands that enter its history. That often leaves out repeated ones, which
/// are then read from the screen.
fn known_alias<'a, T>(terminal: &'a Term<T>, block: &Block, word: &str) -> Option<&'a str> {
    let blocks = terminal.blocks().iter().rev().skip_while(|other| other.id >= block.id);
    blocks
        .take(MAX_ALIAS_BLOCKS)
        .filter(|other| other.host == block.host)
        .filter(|other| other.command.as_deref().is_some_and(|other| first_word(other) == word))
        .find_map(|other| other.alias.as_deref())
}

/// Whether a line of a block is part of the output, and not of the prompt.
fn is_output<T>(terminal: &Term<T>, block: BlockId, line: Line) -> bool {
    // A prompt with the command is not longer than the screen.
    let start = line - terminal.screen_lines();
    let mark = terminal.row_marks(start, line).filter(|(_, mark)| mark.block == block).last();
    mark.is_none_or(|(_, mark)| mark.kind == RowKind::Output)
}

/// Whether the output of a block starts at a line.
fn starts_output<T>(terminal: &Term<T>, block: BlockId, line: Line) -> bool {
    let mut marks = terminal.row_marks(line, line);
    marks.any(|(_, mark)| mark.block == block && mark.kind == RowKind::Output)
}

/// Whether a paragraph starts at a line, `None` if what is above it is gone.
fn starts_paragraph<T>(terminal: &Term<T>, block: BlockId, line: Line) -> Option<bool> {
    if starts_output(terminal, block, line) {
        return Some(true);
    }
    if line <= terminal.topmost_line() {
        return None;
    }
    // Usually the first cell settles it.
    let above: &[Cell] = &terminal.grid()[Line(line.0 - 1)][..];
    Some(above.iter().all(|cell| matches!(cell.c, ' ' | '\t')))
}

/// Find the start of the paragraph a line is in: how many rows it is above, its text, and what a
/// helper gets to see of it.
fn find_paragraph<T>(
    terminal: &Term<T>,
    block: BlockId,
    line: Line,
) -> Option<(i32, Vec<char>, Paragraph)> {
    let rows = 0..MAX_ROWS as i32;
    let above = rows.into_iter().map(|rows| (rows, starts_paragraph(terminal, block, line - rows)));
    let (rows, _) =
        above.take_while(|(_, start)| start.is_some()).find(|(_, start)| *start == Some(true))?;

    let mut paragraph = Paragraph::default();
    let mut text = Vec::new();
    let mut next = line - rows;
    while next <= line && paragraph.lines.len() < PARAGRAPH_LINES {
        let row = Row::read(terminal, Point::new(next, Column(0)));
        if next == line {
            paragraph.current = Some(paragraph.lines.len());
        }
        paragraph.lines.push(row.text.iter().collect::<String>().trim_end().to_owned());
        next = row.rows().1 + 1;
        if text.is_empty() {
            text = row.text;
        }
    }
    Some((rows, text, paragraph))
}
