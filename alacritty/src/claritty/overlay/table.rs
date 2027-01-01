//! A panel with the table a command printed, to sort and filter it.
//!
//! It opens over the output with `ToggleTablePanel`, or the button on the row of the command. The
//! terminal does not change, and nothing runs: the panel shows what was printed, with its colors.
//! [`source`] reads that off the grid, a bit in every frame, and [`worker`] does what takes longer
//! in another thread: finding the tables with [`claritty_core::table`], and arranging their rows.
//! [`view`] draws what the worker answered last.
//!
//! What can be done with a row is up to the [links](super::links). The panel only tells them where in
//! the grid the row is, see [`RowRequest`], and they show the menu they have for the text there.

use std::sync::Arc;
use std::time::Duration;

use egui::{Id, Order, Rect, Sense};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::Term;
use claritty_core::BlockId;
use claritty_core::table::SortKey;

use crate::claritty::overlay::{FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker};
use crate::config::{Action, UiConfig};
use crate::display::color::List;
use crate::event::EventProxy;
use crate::input::ActionContext;

pub(super) mod source;
mod view;
mod worker;

#[cfg(test)]
mod tests;

use source::{Change, Palette, Reader};
use worker::{Answer, Choice, Request, Worker};

/// How much the terminal behind the panel is dimmed.
const DIM_OPACITY: f32 = 0.45;

/// A row of output that something should be done with, as if it was done in the terminal.
#[derive(Debug, Clone)]
pub struct RowRequest {
    pub block: BlockId,
    /// Row of the grid the line starts on, counted from the start of the output.
    pub row: usize,
    /// Text of the line, to tell whether it is still there.
    pub text: String,
    /// Rows, counted the same way, and columns of cells that could be something. The first one that is
    /// counts.
    pub cells: Vec<(usize, usize)>,
    /// Where the row is shown, for the menu.
    pub rect: Rect,
    /// Open the menu rather than doing what comes first in it.
    pub is_menu: bool,
}

pub struct TableLayer {
    is_enabled: bool,
    colors: Box<List>,
    bold_is_bright: bool,
    panel: Option<Panel>,
    waker: Option<OverlayWaker>,
    /// Started for the first panel.
    worker: Option<Worker>,
    /// Number of the last request.
    generation: u64,
}

/// The open panel.
struct Panel {
    block: BlockId,
    reader: Reader,
    /// First line of the viewport it may cover, set by the first frame.
    line: Option<usize>,

    /// What the worker answered last. Everything that is drawn is from here.
    answer: Option<Answer>,
    /// Requests up to this one were for other lines, another table, or the like.
    choice: Choice,
    sort: Vec<SortKey>,
    /// What is typed.
    query: String,
    /// Something changed since the last request.
    is_outdated: bool,

    /// Index among the rows that are shown.
    selected: usize,
    /// Line of that row. It stays the selected one when the order changes.
    selected_line: Option<u32>,
    /// Column chosen with the arrow keys or a click.
    column: Option<usize>,
    view: view::State,
}

impl Panel {
    fn new(block: BlockId, row: usize) -> Self {
        Self {
            block,
            reader: Reader::new(block),
            line: None,
            answer: None,
            choice: Choice::Row(row),
            sort: Vec::new(),
            query: String::new(),
            is_outdated: false,
            selected: 0,
            selected_line: None,
            column: None,
            view: view::State::default(),
        }
    }

    /// Read what is new. Returns whether the output is still there.
    fn update<T>(&mut self, terminal: &Term<T>, frame: &FrameInfo, palette: &Palette<'_>) -> bool {
        match self.reader.update(terminal, palette) {
            Change::None => (),
            Change::From(_) => self.is_outdated = true,
            Change::Gone => return false,
        }
        if self.line.is_none() {
            let output = terminal.block_lines(self.block).and_then(|lines| lines.output);
            let line = output.map_or(0, |line| line.0 + frame.display_offset as i32);
            self.line = Some(line.clamp(0, frame.screen_lines as i32 - 1) as usize);
        }
        true
    }

    /// What to ask the worker for, if anything changed.
    fn request(&mut self) -> Option<Request> {
        // The first rows are there right away, the others follow all at once.
        let is_waiting = self.reader.is_behind() && self.answer.is_some();
        if !std::mem::take(&mut self.is_outdated) {
            return None;
        }
        if is_waiting && self.answer.as_ref().is_some_and(|answer| answer.table().is_some()) {
            self.is_outdated = true;
            return None;
        }
        let known = self.answer.as_ref().map(|answer| &answer.lines);
        // The same lines are not searched again.
        let lines = known.filter(|lines| ***lines == self.reader.lines).cloned();
        Some(Request {
            lines: lines.unwrap_or_else(|| Arc::new(self.reader.lines.clone())),
            choice: self.choice,
            sort: self.sort.clone(),
            query: self.query.clone(),
        })
    }

    fn receive(&mut self, answer: Answer) {
        let is_first = self.answer.as_ref().is_none_or(|answer| answer.table().is_none());
        if let Some(table) = answer.table() {
            if is_first && let Choice::Row(row) = self.choice {
                // Start with what the pointer is on.
                let line = answer.lines.partition_point(|line| line.row <= row).saturating_sub(1);
                let is_in_table = table.rows.iter().any(|row| row.line as usize == line);
                self.selected_line = is_in_table.then_some(line as u32);
                self.view.reveal = true;
            }
            // More rows do not change which one it is.
            self.choice = Choice::Index(answer.index);
            let line_at = |index: usize| {
                let row = answer.order.get(index)?;
                Some(table.rows[*row as usize].line)
            };
            let selected = self.selected_line.and_then(|line| {
                answer.order.iter().position(|row| table.rows[*row as usize].line == line)
            });
            self.selected = selected.unwrap_or(0);
            // While nothing matches it is remembered.
            if let Some(line) = line_at(self.selected) {
                self.selected_line = Some(line);
            }
            self.column = self.column.filter(|column| *column < table.columns.len());
        }
        self.answer = Some(answer);
    }

    fn select(&mut self, index: usize) {
        let Some(answer) = &self.answer else { return };
        let Some(table) = answer.table() else { return };
        let Some(last) = answer.order.len().checked_sub(1) else { return };
        self.selected = index.min(last);
        self.selected_line = Some(table.rows[answer.order[self.selected] as usize].line);
    }

    /// Show another one of several tables.
    fn choose(&mut self, index: usize) {
        if self.choice == Choice::Index(index) {
            return;
        }
        self.choice = Choice::Index(index);
        self.sort.clear();
        (self.selected_line, self.column) = (None, None);
        self.view.reveal = true;
        self.is_outdated = true;
    }

    /// Sort by a column: ascending, descending, and then as printed. Otherwise the one it was sorted by
    /// so far decides, or comes second with `is_added`.
    fn sort_by(&mut self, column: usize, is_added: bool) {
        let index = self.sort.iter().position(|key| key.column == column);
        let next = match index.map(|index| self.sort[index].is_descending) {
            None => Some(false),
            Some(false) => Some(true),
            Some(true) => None,
        };
        if !is_added {
            self.sort.clear();
        }
        let key = next.map(|is_descending| SortKey { column, is_descending });
        match (index.filter(|_| is_added), key) {
            (Some(index), Some(key)) => self.sort[index] = key,
            (Some(index), None) => {
                self.sort.remove(index);
            },
            (None, key) => self.sort.extend(key),
        }
        self.view.reveal = true;
        self.is_outdated = true;
    }

    /// The selected row for the links.
    fn row_request(&self, rect: Rect, is_menu: bool) -> Option<RowRequest> {
        let answer = self.answer.as_ref()?;
        let table = answer.table()?;
        let row = &table.rows[*answer.order.get(self.selected)? as usize];
        let line = &answer.lines[row.line as usize];

        // The words of the chosen column, and then what each of the others starts with.
        let chosen = self.column.and_then(|column| row.cell(column)).map(|cell| cell.range());
        let words = chosen.into_iter().flat_map(|cells| {
            let words = line.line.words().into_iter();
            words.filter(move |word| cells.contains(&word.start)).map(|word| word.start).take(8)
        });
        let starts = (0..table.columns.len())
            .filter(|column| Some(*column) != self.column)
            .filter_map(|column| Some(row.cell(column)?.range().start));
        let stray = row.is_stray().then(|| line.line.words()).into_iter().flatten();
        let cells = words.chain(starts).chain(stray.map(|word| word.start));
        Some(RowRequest {
            block: self.block,
            row: line.row,
            text: line.line.text().to_owned(),
            cells: cells.map(|cell| line.place(cell)).collect(),
            rect,
            is_menu,
        })
    }

    /// Text of the chosen cell of the selected row, or all of it.
    fn selected_text(&self) -> Option<(String, &'static str)> {
        let answer = self.answer.as_ref()?;
        let table = answer.table()?;
        let row = &table.rows[*answer.order.get(self.selected)? as usize];
        let line = &answer.lines[row.line as usize].line;
        match self.column.filter(|_| !row.is_stray()) {
            Some(column) => {
                let cell = row.cell(column)?;
                Some((line.slice(cell.range()).to_owned(), "Cell copied"))
            },
            None => Some((line.text().trim_end().to_owned(), "Row copied")),
        }
    }

    /// All rows that are shown, with tabs between the cells.
    fn all_text(&self) -> Option<String> {
        let answer = self.answer.as_ref()?;
        let table = answer.table()?;
        let clean = |text: &str| text.replace(['\t', '\n'], " ");
        let names: Vec<_> = table.columns.iter().map(|column| clean(&column.name)).collect();
        let mut text = names.join("\t") + "\n";
        for row in &answer.order {
            let row = &table.rows[*row as usize];
            let line = &answer.lines[row.line as usize].line;
            if row.is_stray() {
                text += &clean(line.text().trim());
            }
            for column in (0..table.columns.len()).filter(|_| !row.is_stray()) {
                if column > 0 {
                    text.push('\t');
                }
                text +=
                    &row.cell(column).map_or(String::new(), |cell| clean(line.slice(cell.range())));
            }
            text.push('\n');
        }
        Some(text)
    }
}

impl TableLayer {
    pub fn new(config: &UiConfig) -> Self {
        Self {
            is_enabled: config.blocks.table,
            colors: Box::new(List::from(&config.colors)),
            bold_is_bright: config.colors.draw_bold_text_with_bright_colors,
            panel: None,
            waker: None,
            worker: None,
            generation: 0,
        }
    }

    /// Show a table of a block: the one with a row of the output, or the first one below that.
    pub fn open(&mut self, block: BlockId, row: usize) {
        if self.is_enabled {
            self.panel = Some(Panel::new(block, row));
        }
    }

    /// There is nothing in a row that the links know.
    pub fn nothing_in_row(&mut self, is_menu: bool) -> Option<String> {
        let panel = self.panel.as_mut()?;
        if is_menu {
            panel.view.notify("No actions for this row");
            return None;
        }
        let (text, notice) = panel.selected_text()?;
        panel.view.notify(notice);
        Some(text)
    }

    fn update<T>(&mut self, terminal: &Term<T>, frame: &FrameInfo) {
        let Some(panel) = &mut self.panel else { return };
        let palette = Palette { list: &self.colors, bold_is_bright: self.bold_is_bright };
        if !panel.update(terminal, frame, &palette) {
            self.panel = None;
            return;
        }
        let answer = self.worker.as_ref().and_then(Worker::try_recv);
        // Those before the last request are for an earlier panel, or soon replaced.
        if let Some((_, answer)) = answer.filter(|(generation, _)| *generation == self.generation) {
            panel.receive(answer);
        }
        self.flush();
    }

    /// Ask the worker for what changed.
    fn flush(&mut self) {
        let Some(panel) = &mut self.panel else { return };
        let Some(request) = panel.request() else { return };
        self.generation += 1;
        if self.worker.is_none() {
            self.worker = self.waker.clone().and_then(|waker| Worker::spawn(move || waker.wake()));
        }
        if let Some(worker) = &self.worker {
            worker.send(self.generation, request);
        }
    }
}

impl OverlayLayer for TableLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        self.update(terminal, frame);
    }

    fn visible(&self) -> bool {
        self.panel.is_some()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let Some(panel) = &mut self.panel else { return };

        // Keeps the pointer from the terminal.
        let screen = frame.screen_rect();
        egui::Area::new(Id::unique("table-backdrop"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                let response = ui.allocate_rect(screen, Sense::click_and_drag());
                let color = frame.theme.background.gamma_multiply(DIM_OPACITY);
                ui.painter().rect_filled(screen, 0., color);
                let is_pressed = ctx.input(|input| input.pointer.any_pressed());
                if is_pressed && response.contains_pointer() {
                    actions.push(OverlayAction::Close);
                }
            });
        panel.ui(ctx, frame, actions);
        self.flush();
    }

    fn close(&mut self) {
        self.panel = None;
    }

    fn on_escape(&mut self, _actions: &mut Vec<OverlayAction>) -> bool {
        let Some(panel) = &mut self.panel else { return false };
        if panel.query.is_empty() {
            self.panel = None;
        } else {
            panel.query.clear();
            panel.view.reveal = true;
            panel.is_outdated = true;
        }
        true
    }

    fn captures_keyboard(&self) -> bool {
        self.panel.is_some()
    }

    fn toggle_action(&self) -> Option<Action> {
        Some(Action::ToggleTablePanel)
    }

    fn on_grid_press(&mut self, _press: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        self.panel.take().is_some()
    }

    fn wake_after(&self) -> Option<Duration> {
        let panel = self.panel.as_ref()?;
        panel.reader.is_behind().then_some(Duration::ZERO)
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.is_enabled = config.blocks.table;
        *self.colors = List::from(&config.colors);
        self.bold_is_bright = config.colors.draw_bold_text_with_bright_colors;
        if !self.is_enabled {
            self.panel = None;
        }
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        self.waker = Some(waker.clone());
    }
}

/// Open the table below the pointer, or else the last one on the screen. Close it if one is open.
pub fn toggle_table_panel<T: EventListener, A: ActionContext<T>>(ctx: &mut A) {
    let overlay = &mut ctx.display().overlay;
    let pointer = overlay.pointer_state.cell;
    let Some(layer) = overlay.layer_mut::<TableLayer>() else { return };
    if layer.panel.take().is_some() {
        ctx.mark_dirty();
        return;
    }
    if !layer.is_enabled {
        return;
    }
    let Some((block, row)) = find_block(ctx.terminal(), pointer.map(|cell| cell.line)) else {
        return;
    };
    if let Some(layer) = ctx.display().overlay.layer_mut::<TableLayer>() {
        layer.open(block, row);
    }
    ctx.mark_dirty();
}

/// The block whose table to open, and a row of its output in or above that.
fn find_block<T>(terminal: &Term<T>, pointer: Option<usize>) -> Option<(BlockId, usize)> {
    let top = Line(-(terminal.grid().display_offset() as i32));
    let bottom = top + terminal.screen_lines() - 1;
    let below_pointer = pointer.and_then(|line| {
        let line = top + line;
        Some((terminal.block_at(line)?, line))
    });
    let mut visible: Vec<_> =
        terminal.visible_blocks(top, bottom).into_iter().map(|block| (block.id, top)).collect();
    visible.reverse();
    let mut blocks = below_pointer.into_iter().chain(visible);
    blocks
        .find(|(block, _)| !source::sample(terminal, *block).is_empty())
        .map(|(block, line)| (block, source::row_at(terminal, block, line).unwrap_or(0)))
}
