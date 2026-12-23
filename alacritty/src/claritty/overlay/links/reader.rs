//! Asking the right helper about the line under the pointer.
//!
//! Nothing is read ahead: output is only parsed once the pointer is on it, one line at a time.
//! How much was printed does not matter. The one thing that can need a look at other lines is a
//! helper asking for the [paragraph](RowsView::paragraph) of its line, which walks up at most
//! [`MAX_PARAGRAPH_ROWS`].
//!
//! The items on the line are kept while the pointer stays on it, so that frames caused by
//! something else (output further down, a blinking cursor) do not parse again. There is no counter
//! that tells whether the grid changed. Instead the text the items came from is compared, along
//! with the first line of the paragraph if that mattered. This covers scrolling, resizing, and
//! programs changing the line.

use std::cell::RefCell;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::cell::Cell;
use claritty_core::{BlockId, RowKind};

use super::helpers::shell::first_word;
use super::helpers::{self, BlockContext, Helper, Item, Paragraph, ParsedCommand, RowsView};
use super::is_remote_shell;
use super::row::Row;

/// Most rows searched for the start of a paragraph.
const MAX_PARAGRAPH_ROWS: usize = 4096;

/// Lines a helper gets from the start of a paragraph.
const PARAGRAPH_LINES: usize = 8;

/// Blocks searched for one whose shell reported what an alias stands for.
const MAX_ALIAS_BLOCKS: usize = 256;

/// Reads lines of output with helpers.
#[derive(Default)]
pub struct Reader {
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
    head: Head,
    items: Vec<Item>,
}

/// Where the paragraph of a line starts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Head {
    /// The helper did not ask.
    Unused,
    /// Too far away, or gone. With the place of the line, as there is no text to compare.
    Unknown(usize, Line),
    /// Rows above the line, and the text there.
    Found(i32, Vec<char>),
}

impl Reader {
    /// Whether the command of a block runs a shell or program somewhere else.
    pub fn is_remote<T>(&mut self, terminal: &Term<T>, block: &Block) -> bool {
        self.command(terminal, block).is_some_and(|command| command.is_remote)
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
            let head = RefCell::new(Head::Unused);
            let paragraph = || {
                let found = find_paragraph(terminal, block.id, line);
                let (new_head, paragraph) = match found {
                    Some((rows, text, paragraph)) => (Head::Found(rows, text), Some(paragraph)),
                    None => (Head::Unknown(terminal.history_size(), line), None),
                };
                *head.borrow_mut() = new_head;
                paragraph
            };
            let rows = RowsView::new(&row.text, &paragraph);
            let items = helper.parse(&BlockContext { command }, &rows);
            self.line = Some(ReadLine {
                block: block.id,
                columns: terminal.columns(),
                text: row.text.clone(),
                head: head.into_inner(),
                items,
            });
        }

        let items = self.line.as_ref()?.items.iter();
        Some(items.filter(|item| item.range.contains(&index)).cloned().collect())
    }

    fn command<T>(&mut self, terminal: &Term<T>, block: &Block) -> Option<&Command> {
        // It does not change once the command is running, and is not known before.
        let line = block.command.as_deref()?;
        if self.command.as_ref().is_none_or(|command| command.block != block.id) {
            let alias = block.alias.as_deref().or_else(|| known_alias(terminal, block));
            let parsed = ParsedCommand::new(line, alias);
            self.command = Some(Command {
                block: block.id,
                is_remote: is_remote_shell(line) || alias.is_some_and(is_remote_shell),
                helper: parsed.and_then(|parsed| Some((helpers::find(&parsed)?, parsed))),
            });
        }
        self.command.as_ref()
    }
}

impl ReadLine {
    fn is_current<T>(&self, terminal: &Term<T>, block: BlockId, row: &Row) -> bool {
        if (self.block, self.columns) != (block, terminal.columns()) || self.text != row.text {
            return false;
        }
        match &self.head {
            Head::Unused => true,
            Head::Unknown(history, line) => {
                (*history, *line) == (terminal.history_size(), row.rows().0)
            },
            Head::Found(rows, text) => {
                // Lines with the same text can be in several paragraphs, but each starts with
                // another one.
                let head = row.rows().0 - *rows;
                head >= terminal.topmost_line()
                    && starts_paragraph(terminal, block, head) == Some(true)
                    && Row::read(terminal, Point::new(head, Column(0))).text == *text
            },
        }
    }
}

/// What the shell said about the first word of this command before.
///
/// bash only reports commands that enter its history. That often leaves out repeated ones, which
/// are then read from the screen.
fn known_alias<'a, T>(terminal: &'a Term<T>, block: &Block) -> Option<&'a str> {
    let word = first_word(block.command.as_deref()?);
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

/// Whether a paragraph starts at a line, `None` if what is above it is gone.
fn starts_paragraph<T>(terminal: &Term<T>, block: BlockId, line: Line) -> Option<bool> {
    let is_start = |mark: alacritty_terminal::grid::RowMark| {
        mark.block == block && mark.kind == RowKind::Output
    };
    if terminal.row_marks(line, line).any(|(_, mark)| is_start(mark)) {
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
    let rows = 0..MAX_PARAGRAPH_ROWS as i32;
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
