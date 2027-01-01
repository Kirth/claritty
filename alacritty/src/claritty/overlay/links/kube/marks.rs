//! Colors behind states in tables of `kubectl` that need attention, and how many there are.
//!
//! This only says what the output does. What the cluster says [by now](super::live) is for the card.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Id, LayerId, Order};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::kube::{self, Command, Header, Level, Row as TableRow, Summary, Verb, describe};
use claritty_core::{BlockId, BlockState};

use crate::claritty::overlay::links::config::Links;
use crate::claritty::overlay::links::reader;
use crate::claritty::overlay::links::row::Row;
use crate::claritty::overlay::{FrameInfo, OverlayAction, OverlayLayer};
use crate::config::UiConfig;
use crate::event::EventProxy;

/// Most commands remembered.
const MAX_COMMANDS: usize = 512;

/// Longest output that is counted.
const MAX_LINES: i32 = 5000;

/// What blocks asked `kubectl` for.
#[derive(Debug, Default)]
struct Commands {
    names: Vec<String>,
    is_enabled: bool,
    /// The alias can be reported after the command.
    known: HashMap<(BlockId, bool), Option<Arc<Command>>>,
}

impl Commands {
    fn configure(&mut self, config: &Links) {
        self.names.clone_from(&config.kubectl_names);
        self.is_enabled = config.enabled && config.helpers && config.kubectl_marks;
        self.known.clear();
    }

    fn get<T>(&mut self, terminal: &Term<T>, block: &Block) -> Option<Arc<Command>> {
        if !self.is_enabled || block.command.is_none() {
            return None;
        }
        if self.known.len() > MAX_COMMANDS {
            self.known.clear();
        }
        let names = &self.names;
        let command = self.known.entry((block.id, block.alias.is_some())).or_insert_with(|| {
            reader::kubectl(terminal, block, names).map(|(_, command)| Arc::new(command))
        });
        command.clone()
    }
}

/// Text for a chip next to a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Count {
    pub text: String,
    /// How bad the worst is.
    pub level: Option<Level>,
}

/// Counts what finished commands printed, once for each.
#[derive(Debug, Default)]
pub struct Counts {
    commands: Commands,
    known: HashMap<BlockId, Option<Arc<Count>>>,
}

impl Counts {
    pub fn configure(&mut self, config: &Links) {
        self.commands.configure(config);
        self.known.clear();
    }

    pub fn get<T>(&mut self, terminal: &Term<T>, block: &Block) -> Option<Arc<Count>> {
        if block.state != BlockState::Finished {
            return None;
        }
        if let Some(known) = self.known.get(&block.id) {
            return known.clone();
        }
        let command = self.commands.get(terminal, block);
        let count = command.and_then(|command| count(terminal, block, &command)).map(Arc::new);
        if self.known.len() > MAX_COMMANDS {
            self.known.clear();
        }
        self.known.insert(block.id, count.clone());
        count
    }
}

fn count<T>(terminal: &Term<T>, block: &Block, command: &Command) -> Option<Count> {
    if !command.prints_rows() {
        return None;
    }
    let lines = terminal.block_lines(block.id)?;
    // Without its start the numbers would be wrong.
    if lines.truncated || lines.end - lines.output? > MAX_LINES {
        return None;
    }
    let output = terminal.block_output_text(block.id)?;
    let (mut summary, mut seen) = (Summary::default(), HashMap::new());
    let mut header = None;
    let mut rows = 0;
    for line in output.lines() {
        let line: Vec<char> = line.chars().collect();
        if let Some(found) = Header::parse(&line) {
            header = Some(found);
        } else if let Some(row) = TableRow::read(command, header.as_ref(), &line) {
            summary.add(&row, &mut seen);
            rows += 1;
        }
    }
    let concerns = summary.concerns();
    // That much can be seen.
    if rows == 0 || rows == 1 && concerns.is_empty() {
        return None;
    }
    let mut text = summary.total();
    for (concern, count) in &concerns {
        text += &format!(" · {}", concern.text(*count));
    }
    Some(Count { text, level: concerns.first().map(|(concern, _)| concern.level) })
}

/// A part of a row in the viewport.
#[derive(Debug, Clone, PartialEq)]
struct Mark {
    line: usize,
    /// First column, and the one behind the last.
    columns: (usize, usize),
    level: Level,
}

#[derive(Debug, Default)]
pub struct MarksLayer {
    commands: Commands,
    max_restarts: u32,
    marks: Vec<Mark>,
}

impl MarksLayer {
    pub fn new(config: &UiConfig) -> Self {
        let mut layer = Self::default();
        layer.config_changed(config);
        layer
    }

    fn update<T>(&mut self, terminal: &Term<T>, frame: &FrameInfo) {
        self.marks.clear();
        let is_resizing =
            (terminal.columns(), terminal.screen_lines()) != (frame.columns, frame.screen_lines);
        if !self.commands.is_enabled
            || terminal.mode().contains(TermMode::ALT_SCREEN)
            || is_resizing
        {
            return;
        }
        let top = frame.viewport_to_grid(Point::default()).line;
        let bottom = top + frame.screen_lines - 1;
        for visible in terminal.visible_blocks(top, bottom) {
            let Some(block) = terminal.block(visible.id) else { continue };
            let Some(command) = self.commands.get(terminal, block) else { continue };
            let first = visible.output.unwrap_or(top).max(top);
            self.mark(terminal, frame, block, &command, first, visible.last.min(bottom));
        }
    }

    /// Mark the lines of one block.
    fn mark<T>(
        &mut self,
        terminal: &Term<T>,
        frame: &FrameInfo,
        block: &Block,
        command: &kube::Command,
        first: Line,
        last: Line,
    ) {
        let mut line = first;
        let mut context: Option<reader::KubectlContext> = None;
        while line <= last {
            let row = Row::read(terminal, Point::new(line, Column(0)));
            line = row.rows().1 + 1;
            let context = context
                .get_or_insert_with(|| reader::kubectl_context(terminal, block, command, &row));
            let marks = if command.verb == Verb::Describe {
                if let Some((0, name, _)) = describe::field(&row.text) {
                    context.section = name;
                }
                describe::mark(&context.section, &row.text).into_iter().collect()
            } else if let Some(header) = Header::parse(&row.text) {
                context.header = Some(header);
                continue;
            } else {
                let read = TableRow::read(command, context.header.as_ref(), &row.text);
                read.map(|read| read.marks(self.max_restarts)).unwrap_or_default()
            };
            for (range, level) in marks {
                self.add(frame, row.cells(range), level);
            }
        }
    }

    /// Mark cells, which can go over several rows.
    fn add(&mut self, frame: &FrameInfo, cells: std::ops::RangeInclusive<Point>, level: Level) {
        let (start, end) = (*cells.start(), *cells.end());
        for line in (start.line.0..=end.line.0).map(Line) {
            let from = if line == start.line { start.column.0 } else { 0 };
            let to = if line == end.line { end.column.0 + 1 } else { frame.columns };
            if let Some(cell) = frame.grid_to_viewport(Point::new(line, Column(from))) {
                self.marks.push(Mark { line: cell.line, columns: (from, to), level });
            }
        }
    }
}

impl OverlayLayer for MarksLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        self.update(terminal, frame);
    }

    fn visible(&self) -> bool {
        !self.marks.is_empty()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, _: &mut Vec<OverlayAction>) {
        let theme = &frame.theme;
        let layer = LayerId::new(Order::Background, Id::unique("kubectl-marks"));
        let painter = ctx.layer_painter(layer);
        for mark in &self.marks {
            let color = match mark.level {
                Level::Bad => theme.red(),
                Level::Warning => theme.yellow(),
            };
            let rect = frame.span_rect(mark.line, mark.columns.0, mark.columns.1);
            let rect = rect.expand2(egui::vec2(2., 0.)).shrink2(egui::vec2(0., 1.));
            painter.rect_filled(rect, 3., color.gamma_multiply(0.24));
        }
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.commands.configure(&config.links);
        self.max_restarts = config.links.kubectl_restarts;
    }
}
