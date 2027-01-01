//! Drawing and keyboard handling of the table panel.

use std::ops::Range;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::text_edit::TextEditState;
use egui::{
    Color32, CornerRadius, CursorIcon, Event, Id, Key, Modifiers, Order, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, TextBuffer, Ui, UiBuilder, Vec2, pos2, vec2,
};

use claritty_core::table::{Row, Table};

use crate::claritty::overlay::icons::Icon;
use crate::claritty::overlay::parts::{
    Flow, Metrics, elided, hints_ui, lay_out_hints, paint_panel, paint_selected_row, text_field,
};
use crate::claritty::overlay::table::source::{MAX_LINES, Style, StyledLine};
use crate::claritty::overlay::table::worker::Answer;
use crate::claritty::overlay::table::{Panel, RowRequest};
use crate::claritty::overlay::{FrameInfo, OverlayAction, Theme};

/// Characters between two columns.
const GAP: usize = 2;

/// Most characters of a cell that are shown. All of them are copied.
const MAX_CELL: usize = 1000;

/// Rows below which the footer goes, and then the choice of a table.
const MIN_ROWS: f32 = 3.;

/// Height of the panel that it has if there is space, whatever the table is like, in rows.
const MIN_HEIGHT: f32 = 10.;

/// How long a notice shows instead of the number of rows.
const NOTICE: Duration = Duration::from_secs(2);

/// What only matters for drawing.
#[derive(Default)]
pub struct State {
    /// Cursor of the text field, and when it moved.
    cursor: usize,
    cursor_moved: f64,
    /// Scroll to the selected row, or also to the chosen column.
    pub reveal: bool,
    reveal_column: bool,
    scroll: Vec2,
    /// Space for the rows.
    size: Vec2,
    /// Where the selected row was drawn.
    pub selected_rect: Option<Rect>,
    notice: Option<(&'static str, Instant)>,
}

impl State {
    /// Say something for a moment.
    pub fn notify(&mut self, text: &'static str) {
        self.notice = Some((text, Instant::now()));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Rows(isize),
    Pages(isize),
    First,
    Last,
    Columns(isize),
    Activate,
    Menu,
    Copy,
    CopyAll,
    Sort,
    NextTable(isize),
    Close,
}

fn key_command(key: Key, modifiers: Modifiers) -> Option<Command> {
    if modifiers.alt {
        return None;
    }
    if modifiers.command || modifiers.ctrl {
        return match key {
            Key::T if !modifiers.shift => Some(Command::CopyAll),
            Key::S if !modifiers.shift => Some(Command::Sort),
            _ => None,
        };
    }
    Some(match key {
        Key::F10 | Key::Menu => Command::Menu,
        Key::Tab if modifiers.shift => Command::NextTable(-1),
        // Selecting text.
        _ if modifiers.shift => return None,
        Key::ArrowUp => Command::Rows(-1),
        Key::ArrowDown => Command::Rows(1),
        Key::PageUp => Command::Pages(-1),
        Key::PageDown => Command::Pages(1),
        Key::Home => Command::First,
        Key::End => Command::Last,
        Key::ArrowLeft => Command::Columns(-1),
        Key::ArrowRight => Command::Columns(1),
        Key::Enter => Command::Activate,
        Key::Tab => Command::NextTable(1),
        _ => return None,
    })
}

fn repeats(command: Command) -> bool {
    matches!(
        command,
        Command::Rows(_) | Command::Pages(_) | Command::Columns(_) | Command::NextTable(_)
    )
}

fn query_id() -> Id {
    Id::unique("table-query")
}

/// Left ends of the columns in characters, and the end of the last one.
struct Places {
    columns: Vec<Range<usize>>,
    end: usize,
}

impl Places {
    fn new(table: &Table) -> Self {
        let mut end = 0;
        let columns = table.columns.iter().map(|column| {
            // There is space for an arrow behind the name.
            let name = column.name.chars().count() + 2;
            let start = end;
            end += column.width.min(MAX_CELL).max(name) + GAP;
            start..end - GAP
        });
        let columns = columns.collect();
        Self { columns, end: end.saturating_sub(GAP) }
    }

    /// The column at a character. What is between two belongs to the one on the left.
    fn at(&self, x: f32) -> Option<usize> {
        self.columns.iter().rposition(|column| column.start as f32 <= x)
    }
}

/// How a table is called among several.
fn title(answer: &Answer, index: usize) -> String {
    let table = &answer.tables[index];
    // `kubectl get all` puts the type in front of every name.
    let names = table.rows.iter().filter_map(|row| {
        let text = answer.lines[row.line as usize].line.slice(row.cell(0)?.range());
        Some(text.split_once('/').map(|(kind, _)| kind))
    });
    let mut kinds = names.take(20);
    let first = kinds.next().flatten().filter(|kind| !kind.is_empty());
    match first.filter(|first| kinds.all(|kind| kind == Some(*first))) {
        Some(kind) => kind.split('.').next().unwrap_or(kind).to_owned(),
        None => format!("Table {}", index + 1),
    }
}

impl Panel {
    pub fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let theme = &frame.theme;
        let metrics = Metrics::new(ctx, theme);
        self.handle_keys(ctx, actions);

        let row = (metrics.line * 1.2).round();
        let total =
            self.answer.as_ref().and_then(Answer::table).map_or(0, |table| table.rows.len());
        let has_choice = self.answer.as_ref().is_some_and(|answer| answer.tables.len() > 1);

        // Below the command, or as far up as it needs to be.
        let grid = frame.grid_rect();
        let top = frame.span_rect(self.line.unwrap_or(0), 0, 0).top();
        let choice_rows = if has_choice { 2. } else { 0. };
        let wanted = (total as f32 + 1.5 + choice_rows) * row + 5. * metrics.line;
        let height = wanted.max(MIN_HEIGHT * row).min(grid.height());
        let top = top.min(grid.bottom() - height).max(grid.top());
        let ppp = frame.pixels_per_point;
        let round = |value: f32| (value * ppp).round() / ppp;
        let panel = Rect::from_min_max(
            pos2(round(grid.left()), round(top)),
            pos2(round(grid.right()), round(top + height)),
        );

        egui::Area::new(Id::unique("table-panel"))
            .order(Order::Foreground)
            .fixed_pos(panel.min)
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.allocate_rect(panel, Sense::click_and_drag());
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let painter = ui.painter().with_clip_rect(frame.screen_rect());
                paint_panel(&painter, panel, theme, theme.secondary);
                ui.set_clip_rect(panel.shrink(1.));
                self.sections(ui, &metrics, theme, panel, row, actions);
            });
    }

    /// Take the keys that are not for the text field out of the input.
    fn handle_keys(&mut self, ctx: &egui::Context, actions: &mut Vec<OverlayAction>) {
        let cursor =
            TextEditState::load(ctx, query_id()).and_then(|state| state.cursor.char_range());
        let has_selection = cursor.is_some_and(|range| !range.is_empty());
        let events = ctx.input_mut(|input| std::mem::take(&mut input.events));
        let mut rest = Vec::with_capacity(events.len());
        for event in events {
            let command = match event {
                Event::Copy if !has_selection => Some((Command::Copy, false)),
                Event::Key { key, pressed: true, modifiers, repeat, .. } => {
                    key_command(key, modifiers).map(|command| (command, repeat))
                },
                _ => None,
            };
            match command {
                Some((command, repeat)) => {
                    if !repeat || repeats(command) {
                        self.execute(command, actions);
                    }
                },
                None => rest.push(event),
            }
        }
        ctx.input_mut(|input| input.events = rest);
    }

    fn execute(&mut self, command: Command, actions: &mut Vec<OverlayAction>) {
        let Some(answer) = &self.answer else { return };
        let Some(table) = answer.table() else { return };
        let (rows, columns, tables) =
            (answer.order.len(), table.columns.len(), answer.tables.len() as isize);
        let move_by = |rows: isize| self.selected.saturating_add_signed(rows);
        let target = match command {
            Command::Rows(by) => Some(move_by(by)),
            Command::Pages(by) => {
                let row = self.view.selected_rect.map_or(1., |rect| rect.height()).max(1.);
                let page = ((self.view.size.y / row) as isize - 1).max(1);
                Some(move_by(by * page))
            },
            Command::First => Some(0),
            Command::Last => Some(rows.saturating_sub(1)),
            _ => None,
        };
        if let Some(target) = target {
            self.select(target);
            self.view.reveal = true;
            return;
        }
        match command {
            Command::Columns(by) => {
                // To the left of the first one is the whole row.
                let next = self.column.map_or(-1, |column| column as isize) + by;
                self.column = usize::try_from(next).ok().map(|column| column.min(columns - 1));
                (self.view.reveal, self.view.reveal_column) = (true, true);
            },
            Command::Activate | Command::Menu => {
                let rect = self.view.selected_rect.unwrap_or(Rect::ZERO);
                let request = self.row_request(rect, command == Command::Menu);
                actions.extend(request.map(|request: RowRequest| OverlayAction::UseRow(request)));
            },
            Command::Copy => {
                if let Some((text, notice)) = self.selected_text() {
                    self.view.notify(notice);
                    actions.push(OverlayAction::CopyToClipboard(text));
                }
            },
            Command::CopyAll => {
                if let Some(text) = self.all_text() {
                    self.view.notify("Table copied");
                    actions.push(OverlayAction::CopyToClipboard(text));
                }
            },
            Command::Sort => match self.column {
                Some(column) => self.sort_by(column, false),
                None => self.view.notify("Left and Right choose a column"),
            },
            Command::NextTable(by) => {
                let next = (answer.index as isize + by).rem_euclid(tables);
                self.choose(next as usize);
            },
            Command::Close => actions.push(OverlayAction::Close),
            Command::Rows(_) | Command::Pages(_) | Command::First | Command::Last => (),
        }
    }

    fn hints(&self) -> Vec<(&'static str, &'static str, Command)> {
        let has_rows = self.answer.as_ref().is_some_and(|answer| !answer.order.is_empty());
        let has_tables = self.answer.as_ref().is_some_and(|answer| answer.tables.len() > 1);
        let mut hints = Vec::new();
        if has_rows {
            let copy = if self.column.is_some() { "Copy cell" } else { "Copy row" };
            hints.push(("Enter", "Open", Command::Activate));
            hints.push(("F10", "Menu", Command::Menu));
            hints.push(("Ctrl+C", copy, Command::Copy));
            hints.push(("Ctrl+T", "Copy table", Command::CopyAll));
            if self.column.is_some() {
                hints.push(("Ctrl+S", "Sort", Command::Sort));
            } else {
                hints.push(("Right", "Column", Command::Columns(1)));
            }
        }
        if has_tables {
            hints.push(("Tab", "Next table", Command::NextTable(1)));
        }
        let escape = if self.query.is_empty() { "Close" } else { "Clear filter" };
        hints.push(("Esc", escape, Command::Close));
        hints
    }

    /// What is not as one would expect.
    fn note(&self) -> Option<String> {
        if self.reader.is_cut {
            return Some(format!("Only the first {} lines of the output", MAX_LINES - 1));
        }
        let frozen = "The start of the output is gone, so new rows are not added";
        self.reader.is_frozen.then(|| frozen.into())
    }

    fn sections(
        &mut self,
        ui: &mut Ui,
        metrics: &Metrics,
        theme: &Theme,
        panel: Rect,
        row: f32,
        actions: &mut Vec<OverlayAction>,
    ) {
        let hints = self.hints();
        let texts: Vec<_> = hints.iter().map(|(key, label, _)| (*key, *label)).collect();
        let footer = lay_out_hints(ui, metrics, theme, &texts, panel.width());
        let note = self.note();
        let choice = self.lay_out_choice(ui, metrics, panel.width());

        // In a small window the rows come first.
        let query_height = (metrics.line * 1.9).round();
        let note_height = if note.is_some() { (metrics.small_line * 1.4).round() } else { 0. };
        let header_height = (row * 1.15).round();
        let needed = query_height + note_height + header_height + MIN_ROWS * row;
        let mut spare = panel.height() - needed;
        let mut take = |height: f32| {
            let height = if height <= spare { height } else { 0. };
            spare -= height;
            height
        };
        let choice_height = take(choice.as_ref().map_or(0., |(flow, _)| flow.height));
        let footer_height = take(footer.height);

        let mut top = panel.top();
        let mut section = |height: f32| {
            let rect = Rect::from_min_size(pos2(panel.left(), top), vec2(panel.width(), height));
            top += height;
            rect
        };
        let query = section(query_height);
        let note_rect = section(note_height);
        let choice_rect = section(choice_height);
        let table = section(panel.bottom() - footer_height - choice_rect.bottom());
        let footer_rect = section(footer_height);

        self.query_ui(ui, metrics, theme, query);
        if let Some(note) = note {
            let color = theme.yellow();
            let width = panel.width() - 2. * metrics.pad;
            let galley = elided(ui, &note, &metrics.small, color, width);
            ui.painter().galley(note_rect.min + vec2(metrics.pad, 0.), galley, color);
        }
        let line = Stroke::new(1., theme.border());
        let separators = panel.x_range().shrink(1.5 * metrics.inset);
        ui.painter().hline(separators, note_rect.bottom(), line);
        if choice_height > 0.
            && let Some((flow, chips)) = &choice
        {
            self.choice_ui(ui, metrics, theme, choice_rect, flow, chips);
        }
        self.table_ui(ui, metrics, theme, table, header_height, row, actions);
        if footer_height > 0. {
            ui.painter().hline(separators, footer_rect.top(), line);
            let clicked = hints_ui(ui, metrics, theme, footer_rect, "table-hint", &texts, &footer);
            if let Some(index) = clicked {
                match hints[index].2 {
                    // The same as the key.
                    Command::Close if !self.query.is_empty() => {
                        self.query.clear();
                        (self.view.reveal, self.is_outdated) = (true, true);
                    },
                    command => self.execute(command, actions),
                }
                ui.ctx().request_repaint();
            }
        }
    }

    fn query_ui(&mut self, ui: &mut Ui, metrics: &Metrics, theme: &Theme, rect: Rect) {
        let center = rect.center().y;
        let size = Icon::Magnifier.size((metrics.line * 1.1).round());
        let corner = pos2(rect.left() + metrics.pad, center - size.y / 2.);
        let lens = Rect::from_min_size(corner, size);
        Icon::Magnifier.paint(ui.painter(), lens, theme.accent);

        let notice = self.view.notice.filter(|(_, at)| at.elapsed() < NOTICE);
        self.view.notice = notice;
        let (status, color) = match (notice, &self.answer) {
            (Some((text, at)), _) => {
                ui.ctx().request_repaint_after(NOTICE.saturating_sub(at.elapsed()));
                (text.to_owned(), theme.accent)
            },
            (None, Some(answer)) => {
                let total = answer.table().map_or(0, |table| table.rows.len());
                (format!("{} of {total}", answer.order.len()), theme.dim())
            },
            (None, None) => (String::new(), theme.dim()),
        };
        let status = elided(ui, &status, &metrics.font, color, rect.width() * 0.45);
        let status_left = rect.right() - metrics.pad - status.size().x;
        ui.painter().galley(pos2(status_left, center - status.size().y / 2.), status, color);

        let left = lens.right() + metrics.char * 1.2;
        let right = (status_left - metrics.pad).max(left + metrics.char);
        let half = metrics.query_line / 2.;
        let field = Rect::from_min_max(pos2(left, center - half), pos2(right, center + half));
        if self.query.is_empty() {
            let color = theme.shade(0.45);
            let hint = "Filter rows    status:run  -word";
            let hint = elided(ui, hint, &metrics.query, color, field.width() - metrics.query.size);
            let at = pos2(left + metrics.query.size, center - hint.size().y / 2.);
            ui.painter().galley(at, hint, color);
        }
        let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _: f32| {
            let mut job = LayoutJob::simple_singleline(
                text.as_str().to_owned(),
                metrics.query.clone(),
                theme.foreground,
            );
            job.keep_trailing_whitespace = true;
            ui.painter().layout_job(job)
        };
        let before = self.query.clone();
        let cursor = (&mut self.view.cursor, &mut self.view.cursor_moved);
        text_field(ui, metrics, theme, field, query_id(), &mut self.query, cursor, &mut layouter);
        if self.query != before {
            (self.view.reveal, self.is_outdated) = (true, true);
        }
    }

    /// The tables to choose from, if there are several: all of them if they fit, or else the one that is
    /// shown.
    fn lay_out_choice(&self, ui: &Ui, metrics: &Metrics, width: f32) -> Option<(Flow, Vec<usize>)> {
        let answer = self.answer.as_ref().filter(|answer| answer.tables.len() > 1)?;
        let count = answer.tables.len();
        let flow = |labels: Vec<String>| {
            let galleys = labels.iter().map(|label| {
                elided(ui, label, &metrics.small, Color32::PLACEHOLDER, width - 4. * metrics.pad)
            });
            let padding = vec2(metrics.small_char, (metrics.small_line * 0.16).round());
            Flow::new(galleys.collect(), padding, metrics, width, metrics.small_char)
        };
        if count <= 30 {
            let labels = (0..count).map(|index| {
                format!("{} · {}", title(answer, index), answer.tables[index].rows.len())
            });
            let all = flow(labels.collect());
            if all.rects.iter().all(|rect| rect.top() == all.rects[0].top()) {
                return Some((all, (0..count).collect()));
            }
        }
        let index = answer.index;
        let label = format!("{} · {} of {count}", title(answer, index), index + 1);
        Some((flow(vec![label]), vec![index]))
    }

    fn choice_ui(
        &mut self,
        ui: &Ui,
        metrics: &Metrics,
        theme: &Theme,
        rect: Rect,
        flow: &Flow,
        tables: &[usize],
    ) {
        let current = self.answer.as_ref().map(|answer| answer.index);
        for (index, (chip, galley)) in tables.iter().zip(flow.items(rect)) {
            let id = Id::unique(("table-choice", *index));
            let response =
                ui.interact(chip, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let (color, border, fill) = if current == Some(*index) {
                (theme.accent, theme.accent, theme.selection())
            } else {
                let amount = if response.hovered() { 0.2 } else { 0.08 };
                (theme.dim(), theme.border(), theme.surface(amount))
            };
            let corner = CornerRadius::same((metrics.line * 0.22).round() as u8);
            ui.painter().rect(chip, corner, fill, Stroke::new(1., border), StrokeKind::Inside);
            let pos = chip.min + vec2(metrics.small_char, (chip.height() - galley.size().y) / 2.);
            ui.painter().galley(pos, galley.clone(), color);
            if response.clicked() {
                self.choose(*index);
                ui.ctx().request_repaint();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn table_ui(
        &mut self,
        ui: &mut Ui,
        metrics: &Metrics,
        theme: &Theme,
        rect: Rect,
        header_height: f32,
        row_height: f32,
        actions: &mut Vec<OverlayAction>,
    ) {
        let Some(answer) = self.answer.take() else { return };
        let Some(table) = answer.table() else {
            if !self.reader.is_behind() {
                let text =
                    elided(ui, "No table here anymore", &metrics.font, theme.dim(), rect.width());
                ui.painter().galley(rect.center() - text.size() / 2., text, theme.dim());
            }
            self.answer = Some(answer);
            return;
        };
        let places = Places::new(table);
        let header = rect.with_max_y(rect.top() + header_height);
        let body = rect.with_min_y(header.bottom());
        ui.painter().rect_filled(header, 0., theme.surface(0.09));

        let margin = metrics.pad;
        let content = vec2(
            places.end as f32 * metrics.char + 2. * margin,
            answer.order.len() as f32 * row_height,
        );
        self.reveal(&places, metrics, body, content, row_height);

        let mut pressed = None;
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            ui.shrink_clip_rect(body);
            ui.spacing_mut().scroll.kinetic.rubber_band = false;
            let area = ScrollArea::both()
                .id_salt("table-rows")
                .auto_shrink(false)
                .min_scrolled_height(0.)
                .animated(false)
                .horizontal_scroll_offset(self.view.scroll.x)
                .vertical_scroll_offset(self.view.scroll.y);
            let output = area.show_viewport(ui, |ui, viewport| {
                let origin = ui.max_rect().min;
                ui.allocate_rect(Rect::from_min_size(origin, content), Sense::hover());
                let first = (viewport.top() / row_height).max(0.) as usize;
                let end =
                    ((viewport.bottom() / row_height).ceil() as usize).min(answer.order.len());
                for index in first..end {
                    let row = &table.rows[answer.order[index] as usize];
                    let top = origin.y + index as f32 * row_height;
                    let rect = Rect::from_x_y_ranges(
                        body.x_range().shrink(metrics.inset),
                        top..=top + row_height,
                    );
                    let id = Id::unique(("table-row", index));
                    let response = ui.interact(rect, id, Sense::click());
                    let is_selected = index == self.selected;
                    if is_selected {
                        paint_selected_row(ui.painter(), rect, theme.selection(), theme);
                        self.view.selected_rect = Some(rect.intersect(body));
                    } else if response.hovered() {
                        let corner = (metrics.line * 0.2).round();
                        ui.painter().rect_filled(rect, corner, theme.surface(0.12));
                    }
                    let left = origin.x + margin;
                    let column = self.column.filter(|_| is_selected);
                    row_ui(ui, metrics, theme, &answer, table, &places, row, left, rect, column);

                    if response.clicked() || response.secondary_clicked() {
                        let at = response.interact_pointer_pos().map_or(0., |pos| pos.x - left);
                        let column = places.at(at / metrics.char);
                        let is_menu = response.secondary_clicked();
                        pressed = Some((index, column, is_menu, response.double_clicked(), rect));
                    }
                }
            });
            self.view.scroll = output.state.clamped_offset();
            self.view.size = body.size();
        });
        if answer.order.is_empty() {
            let text = elided(ui, "No matching rows", &metrics.font, theme.dim(), body.width());
            ui.painter().galley(body.center() - text.size() / 2., text, theme.dim());
        }
        let left = header.left() + margin - self.view.scroll.x;
        let sort = header_ui(ui, metrics, theme, self, table, &places, header, left);
        self.answer = Some(answer);

        if let Some((column, is_added)) = sort {
            self.sort_by(column, is_added);
            ui.ctx().request_repaint();
        }
        if let Some((index, column, is_menu, is_double, rect)) = pressed {
            self.select(index);
            self.column = column;
            self.view.selected_rect = Some(rect.intersect(body));
            if is_menu || is_double {
                self.execute(if is_menu { Command::Menu } else { Command::Activate }, actions);
            }
            ui.ctx().request_repaint();
        }
    }

    /// Scroll to what was selected with a key.
    fn reveal(
        &mut self,
        places: &Places,
        metrics: &Metrics,
        body: Rect,
        content: Vec2,
        row_height: f32,
    ) {
        let view = &mut self.view;
        if std::mem::take(&mut view.reveal) {
            let top = self.selected as f32 * row_height;
            let lowest = (top + row_height - body.height()).max(0.);
            view.scroll.y = view.scroll.y.clamp(lowest.min(top), top);
        }
        if std::mem::take(&mut view.reveal_column) {
            let range = self.column.map_or(0..0, |column| places.columns[column].clone());
            let start = range.start as f32 * metrics.char;
            let end = range.end as f32 * metrics.char + 2. * metrics.pad;
            view.scroll.x = view.scroll.x.clamp((end - body.width()).clamp(0., start), start);
        }
        let most = (content - body.size()).max(Vec2::ZERO);
        view.scroll = view.scroll.clamp(Vec2::ZERO, most);
    }
}

/// The names of the columns. Returns the one that was clicked, and whether Shift was held.
#[allow(clippy::too_many_arguments)]
fn header_ui(
    ui: &Ui,
    metrics: &Metrics,
    theme: &Theme,
    panel: &Panel,
    table: &Table,
    places: &Places,
    rect: Rect,
    left: f32,
) -> Option<(usize, bool)> {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let names = rect.shrink2(vec2(metrics.pad - 1., 0.));
    let name_painter = painter.with_clip_rect(names);
    let mut clicked = None;
    for (index, (column, place)) in table.columns.iter().zip(&places.columns).enumerate() {
        let x = |cell: f32| left + cell * metrics.char;
        let half = GAP as f32 / 2.;
        let cell = Rect::from_x_y_ranges(
            x(place.start as f32 - half)..=x(place.end as f32 + half),
            rect.y_range(),
        );
        let visible = cell.intersect(rect);
        if !visible.is_positive() {
            continue;
        }
        let response = ui
            .interact(visible, Id::unique(("table-column", index)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() {
            painter.rect_filled(visible, 0., theme.surface(0.2));
        }
        if response.clicked() {
            clicked = Some((index, ui.input(|input| input.modifiers.shift)));
        }
        let key = panel.sort.iter().position(|key| key.column == index);
        let is_active = key.is_some() || panel.column == Some(index);
        let color = if is_active { theme.accent } else { theme.secondary };
        let name = painter.layout_no_wrap(column.name.clone(), metrics.bold.clone(), color);
        let name_width = column.name.chars().count() as f32;
        // Above the values, with the arrow on the other side.
        let (name_at, arrow_at) = if column.is_right_aligned {
            let start = place.end as f32 - name_width;
            (start, start - 2.)
        } else {
            (place.start as f32, place.start as f32 + name_width + 0.5)
        };
        name_painter.galley(pos2(x(name_at), rect.center().y - name.size().y / 2.), name, color);
        if let Some(key) = key {
            let icon = if panel.sort[key].is_descending { Icon::ArrowDown } else { Icon::ArrowUp };
            let size = vec2(metrics.char * 1.5, metrics.line * 0.85);
            let corner = pos2(x(arrow_at), rect.center().y - size.y / 2.);
            // Those that only decide between equals are less important.
            let color = if key == 0 { theme.accent } else { theme.dim() };
            icon.paint(&name_painter, Rect::from_min_size(corner, size), color);
        }
    }
    clicked
}

/// The cells of a row, with the one of the chosen column marked.
#[allow(clippy::too_many_arguments)]
fn row_ui(
    ui: &Ui,
    metrics: &Metrics,
    theme: &Theme,
    answer: &Answer,
    table: &Table,
    places: &Places,
    row: &Row,
    left: f32,
    rect: Rect,
    chosen: Option<usize>,
) {
    // Not over the bar of the selected row, and what is at the edge of the panel.
    let inner = rect.shrink2(vec2(metrics.pad - metrics.inset - 1., 0.));
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(inner));
    let line = &answer.lines[row.line as usize];
    let found = answer.filter.highlights(&line.line, row);
    let show = |cells: Range<usize>, at: usize, is_dim: bool| {
        let cells = cells.start..cells.end.min(cells.start + MAX_CELL);
        let bytes = line.line.bytes(cells);
        let job = cell_job(metrics, theme, line, bytes, &found, is_dim);
        let galley = painter.layout_job(job);
        let pos = pos2(left + at as f32 * metrics.char, rect.center().y - galley.size().y / 2.);
        painter.galley(pos, galley, theme.foreground);
    };
    if row.is_stray() {
        if let Some(cells) = line.line.trim(0..usize::MAX) {
            show(cells, 0, true);
        }
        return;
    }
    let visible = painter.clip_rect().x_range();
    for (index, (column, place)) in table.columns.iter().zip(&places.columns).enumerate() {
        let x = |cell: usize| left + cell as f32 * metrics.char;
        if x(place.end) < visible.min || x(place.start) > visible.max {
            continue;
        }
        if chosen == Some(index) {
            let cell = Rect::from_x_y_ranges(x(place.start)..=x(place.end), rect.y_range());
            let cell = cell.expand2(vec2(metrics.char * 0.5, -1.));
            let border = Stroke::new(1., theme.accent);
            ui.painter().rect_stroke(cell, metrics.line * 0.15, border, StrokeKind::Inside);
        }
        let Some(cell) = row.cell(index) else { continue };
        let cells = cell.range();
        let at = if column.is_right_aligned {
            place.end.saturating_sub(cells.len()).max(place.start)
        } else {
            place.start + table.indent(row, index)
        };
        show(cells, at, false);
    }
}

/// Part of a line in its colors, with what the filter found marked.
fn cell_job(
    metrics: &Metrics,
    theme: &Theme,
    line: &StyledLine,
    bytes: Range<usize>,
    found: &[Range<usize>],
    is_dim: bool,
) -> LayoutJob {
    let text = line.line.text();
    let mut job = LayoutJob { break_on_newline: false, ..LayoutJob::default() };
    let mut start = bytes.start;
    while start < bytes.end {
        let run = line.runs.iter().find(|(end, _)| *end as usize > start);
        let (run_end, style) =
            run.map_or((text.len(), Style::default()), |(end, style)| (*end as usize, *style));
        let is_found = found.iter().find(|found| found.contains(&start));
        let next = found.iter().map(|found| found.start).filter(|found| *found > start).min();
        let end = is_found.map_or(next, |found| Some(found.end));
        let end = end.unwrap_or(text.len()).min(run_end).min(bytes.end);

        let plain = if is_dim { theme.dim() } else { theme.foreground };
        let font = if style.is_bold { &metrics.bold } else { &metrics.font };
        let color = style.color.unwrap_or(plain);
        let line = |is_there: bool| {
            if is_there { Stroke::new(1., color) } else { Stroke::NONE }
        };
        let mut format = TextFormat {
            background: style.background.unwrap_or(Color32::TRANSPARENT),
            italics: style.is_italic,
            underline: line(style.is_underlined),
            strikethrough: line(style.is_struck),
            ..TextFormat::simple(font.clone(), color)
        };
        if is_found.is_some() {
            format.color = theme.readable(theme.yellow());
            format.background = theme.yellow().gamma_multiply(0.16);
        }
        // A tab has no width of its own here.
        job.append(&text[start..end].replace('\t', " "), 0., format);
        start = end;
    }
    job
}
