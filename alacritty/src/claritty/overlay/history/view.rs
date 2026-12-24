//! Drawing and keyboard handling of the history palette.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping};
use egui::text_edit::TextEditState;
use egui::{
    Color32, CornerRadius, CursorIcon, Event, FontId, Galley, Id, Key, Modifiers, Order, Pos2,
    Rect, ScrollArea, Sense, Shadow, Stroke, StrokeKind, TextBuffer, TextEdit, Ui, UiBuilder, Vec2,
    pos2, vec2,
};

use claritty_store::{CommandFlag, CommandSummary, Highlighter, Token, TokenState};

use crate::claritty::history_cli::format_duration;
use crate::claritty::overlay::history::model::{self, Filter, Search, Setting};
use crate::claritty::overlay::history::palette::{Command, Motion, Palette, Results, Scroll};
use crate::claritty::overlay::history::worker::Unavailable;
use crate::claritty::overlay::{FrameInfo, OverlayAction, Theme};

/// Size of the panel at most, in characters and rows.
const MAX_COLUMNS: f32 = 128.;
const MAX_ROWS: f32 = 34.;

/// Part of the window's height the panel uses when there is enough of it.
const HEIGHT_SHARE: f32 = 0.88;

/// Size of chips and hints relative to the terminal font.
const SMALL_FONT: f32 = 0.86;

/// Rows of the list and the preview below which something else has to go.
const MIN_LIST_ROWS: f32 = 4.;
const MIN_PREVIEW_ROWS: f32 = 3.;
const MAX_PREVIEW_ROWS: f32 = 9.;

/// How often the ages of commands are updated if nothing else happens.
const AGE_INTERVAL: Duration = Duration::from_secs(60);

/// Characters the command line gets before anything else is shown next to it.
const MIN_COMMAND_COLUMNS: f32 = 36.;

/// Matches highlighted in a command line at most, for every term.
const MAX_COMMAND_MATCHES: usize = 50;

/// The search syntax: examples and what they find. Headings have no explanation.
const HELP: &[(&str, &str)] = &[
    ("Words", ""),
    ("cargo test", "both words, in any order"),
    ("\"cargo test\"", "exactly this; also for characters with a meaning"),
    ("-word  !word", "not this, works for everything below too"),
    ("^git  push$", "at the start, at the end"),
    ("git*push  v?.txt", "* is any text, ? one character"),
    ("Cargo", "a capital letter makes case matter"),
    ("Filters", ""),
    ("exit:fail  exit:ok", "how it ended, also exit:101 exit:>0"),
    ("dir:.  dir:*", "here and below, anywhere"),
    ("dir:~/src  dir:../x", "this directory and below"),
    ("dir:foo*/", "a directory called foo… and below"),
    ("dir:foo*", "just the directory called foo…"),
    ("host:web-*  host:.", "on these hosts, on this one"),
    ("branch:feat/*", "on these branches; branch:. is the current one"),
    ("in:ssh  in:nix,kube", "in shells of this kind, also docker sudo su shell"),
    ("via:jump-*  as:root", "through this host, as this user"),
    ("since:2d  before:1h", "also yesterday, 2026-12-01, 2026-12-01T09:30"),
    ("took:>30s  took:<1s", "how long it ran, in ms s m h"),
    ("out:panicked", "in the output, also out:\"no such file\" out:err*42"),
    ("exit:1,2 exit:3", "one of these"),
];

/// Sizes that follow from the font.
struct Metrics {
    font: FontId,
    small: FontId,
    /// Width of a character.
    char: f32,
    small_char: f32,
    /// Height of a row in the list.
    row: f32,
    /// Height of a row of output.
    line: f32,
    small_line: f32,
    /// Horizontal padding of the panel.
    pad: f32,
}

impl Metrics {
    fn new(ctx: &egui::Context, theme: &Theme) -> Self {
        let font = theme.monospace.clone();
        let small = FontId::new(font.size * SMALL_FONT, font.family.clone());
        ctx.fonts_mut(|fonts| {
            let line = fonts.row_height(&font).ceil();
            Self {
                char: fonts.glyph_width(&font, 'M').max(1.),
                small_char: fonts.glyph_width(&small, 'M').max(1.),
                row: (line * 1.25).round(),
                line,
                small_line: fonts.row_height(&small).ceil(),
                pad: (line * 0.7).round(),
                font,
                small,
            }
        })
    }

    /// Height of a row in the explanation of the syntax.
    fn help_line(&self) -> f32 {
        (self.small_line * 1.25).round()
    }
}

/// Heights of the parts of the panel, 0 for the ones left out.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sections {
    hint: f32,
    chips: f32,
    preview: f32,
    footer: f32,
}

impl Sections {
    /// Distribute `height`, which is what the query field leaves. The list gets the rest.
    ///
    /// In a small window the preview goes first, then the footer, then the chips, then the hint.
    fn new(height: f32, hint: f32, chips: f32, footer: f32, row: f32, full_output: bool) -> Self {
        let min_list = MIN_LIST_ROWS * row;
        let mut sections = Self { hint, chips, preview: 0., footer };
        if height - hint - chips - footer < min_list {
            sections.footer = 0.;
        }
        if height - hint - chips - sections.footer < min_list {
            sections.chips = 0.;
        }
        if height - hint - sections.chips - sections.footer < row {
            sections.hint = 0.;
        }
        let rest = height - sections.hint - sections.chips - sections.footer;
        let preview = (rest * 0.45).min(MAX_PREVIEW_ROWS * row).floor();
        if !full_output && preview >= MIN_PREVIEW_ROWS * row && rest - preview >= min_list {
            sections.preview = preview;
        }
        sections
    }
}

/// A key combination and what it does, for the footer.
struct Hint {
    key: &'static str,
    label: &'static str,
    command: Command,
}

const fn hint(key: &'static str, label: &'static str, command: Command) -> Hint {
    Hint { key, label, command }
}

fn hints(palette: &Palette) -> Vec<Hint> {
    if palette.help {
        return vec![hint("Esc", "back", Command::ToggleHelp)];
    }
    let mut hints = Vec::new();
    if palette.selected_row().is_some() {
        hints.push(hint("Enter", "paste", Command::Paste));
        if palette.can_rerun() {
            hints.push(hint("Ctrl+Enter", "re-run", Command::Rerun));
        }
        let output = if palette.full_output { "back to list" } else { "full output" };
        hints.push(hint("Tab", output, Command::ToggleOutput));
        hints.push(hint("Ctrl+C", "copy", Command::Copy));
        hints.push(hint("Ctrl+O", "copy output", Command::CopyOutput));
        hints.push(hint("Del", "remove", Command::Delete));
    }
    for filter in Filter::ALL {
        let (key, label) = match filter {
            Filter::Directory if palette.search.setting(filter) == Setting::Any => {
                ("Alt+D", "this dir")
            },
            Filter::Directory => ("Alt+D", "all dirs"),
            Filter::Exit => ("Alt+E", "exit"),
            Filter::Host => ("Alt+H", "host"),
            Filter::Branch => ("Alt+B", "branch"),
            Filter::Time => ("Alt+T", "time"),
        };
        if palette.search.available(filter) {
            hints.push(hint(key, label, Command::Cycle(filter)));
        }
    }
    hints.push(hint("F1", "syntax", Command::ToggleHelp));
    hints.push(hint("Esc", "close", Command::Close));
    hints
}

/// Command of a key press that is not for the text field.
fn key_command(key: Key, modifiers: Modifiers) -> Option<Command> {
    let command = modifiers.command || modifiers.ctrl;
    if modifiers.alt && !command {
        return Some(Command::Cycle(match key {
            Key::D => Filter::Directory,
            Key::E => Filter::Exit,
            Key::H => Filter::Host,
            Key::B => Filter::Branch,
            Key::T => Filter::Time,
            _ => return None,
        }));
    }
    if command {
        return match key {
            Key::Enter => Some(Command::Rerun),
            Key::O => Some(Command::CopyOutput),
            Key::N => Some(Command::Move(Motion::Down)),
            Key::P => Some(Command::Move(Motion::Up)),
            _ => None,
        };
    }
    match key {
        Key::Tab => return Some(Command::ToggleOutput),
        Key::Enter => return Some(Command::Paste),
        Key::F1 => return Some(Command::ToggleHelp),
        _ if modifiers.shift => return None,
        _ => (),
    }
    let motion = match key {
        Key::ArrowUp => Motion::Up,
        Key::ArrowDown => Motion::Down,
        Key::PageUp => Motion::PageUp,
        Key::PageDown => Motion::PageDown,
        Key::Home => Motion::Start,
        Key::End => Motion::End,
        Key::Delete => return Some(Command::Delete),
        _ => return None,
    };
    Some(Command::Move(motion))
}

/// Whether holding the key down repeats the command.
fn repeats(command: Command) -> bool {
    matches!(command, Command::Move(_))
}

fn query_id() -> Id {
    Id::unique("history-query")
}

impl Palette {
    /// Handle input and draw the palette.
    pub fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let metrics = Metrics::new(ctx, &frame.theme);
        let theme = &frame.theme;

        if let Some(wait) = self.follow_indexing() {
            ctx.request_repaint_after(wait);
        }

        let row_height = self.row_height(&metrics);
        self.handle_keys(ctx, row_height, actions);

        let screen = frame.screen_rect();
        let margin = (screen.size().min_elem() * 0.03).clamp(2., 24.);
        let available = screen.size() - Vec2::splat(2. * margin);
        let size = vec2(
            available.x.min(MAX_COLUMNS * metrics.char),
            available.y.min((screen.height() * HEIGHT_SHARE).max(16. * metrics.row)),
        );
        let size = vec2(size.x, size.y.min(MAX_ROWS * metrics.row)).max(Vec2::splat(1.));
        let ppp = frame.pixels_per_point;
        let round = |value: f32| (value * ppp).round() / ppp;
        let min = screen.center() - size / 2.;
        let panel = Rect::from_min_size(
            pos2(round(min.x), round(min.y)),
            vec2(round(size.x), round(size.y)),
        );

        egui::Area::new(Id::unique("history-palette"))
            .order(Order::Foreground)
            .fixed_pos(panel.min)
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.allocate_rect(panel, Sense::click_and_drag());
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let corner = CornerRadius::same(8);
                let shadow = Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                };
                let screen_painter = ui.painter().with_clip_rect(screen);
                screen_painter.add(shadow.as_shape(panel, corner));
                screen_painter.rect_filled(panel, corner, theme.shade(0.06));
                self.sections(ui, &metrics, theme, panel, actions);
                screen_painter.rect_stroke(
                    panel,
                    corner,
                    Stroke::new(1., theme.accent),
                    StrokeKind::Inside,
                );
            });

        // A click on the backdrop.
        let outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input.pointer.interact_pos().is_some_and(|pos| !panel.contains(pos))
        });
        if outside {
            actions.push(OverlayAction::Close);
        }

        self.finish_paste(actions);
    }

    /// Height of the rows that keys scroll through.
    fn row_height(&self, metrics: &Metrics) -> f32 {
        if self.help {
            metrics.help_line()
        } else if self.full_output {
            metrics.line
        } else {
            metrics.row
        }
    }

    /// Take the keys that are not for the text field out of the input.
    fn handle_keys(
        &mut self,
        ctx: &egui::Context,
        row_height: f32,
        actions: &mut Vec<OverlayAction>,
    ) {
        let cursor =
            TextEditState::load(ctx, query_id()).and_then(|state| state.cursor.char_range());
        let has_selection = cursor.is_some_and(|range| !range.is_empty());
        let length = self.text.chars().count();
        let at_end = cursor.is_none_or(|range| range.primary.index.0 >= length);

        let events = ctx.input_mut(|input| std::mem::take(&mut input.events));
        let mut rest = Vec::with_capacity(events.len());
        let mut drop_text = false;
        for event in events {
            // The text of `Alt` and a letter follows its key press.
            let text_of_command = std::mem::take(&mut drop_text) && matches!(event, Event::Text(_));
            if text_of_command {
                continue;
            }
            let command = match event {
                Event::Copy if !has_selection => Some((Command::Copy, false)),
                Event::Text(ref text) if text == "?" && self.text.is_empty() => {
                    Some((Command::ToggleHelp, false))
                },
                Event::Key { key, pressed: true, modifiers, repeat, .. } => {
                    key_command(key, modifiers)
                        .filter(|command| {
                            // `Delete` edits the text if there is something to delete.
                            *command != Command::Delete || (at_end && !has_selection)
                        })
                        .map(|command| (command, repeat))
                },
                _ => None,
            };
            match command {
                Some((command, repeat)) => {
                    drop_text = matches!(event, Event::Key { modifiers, .. } if modifiers.alt);
                    if !repeat || repeats(command) {
                        self.execute(command, row_height, actions);
                    }
                },
                None => rest.push(event),
            }
        }
        ctx.input_mut(|input| input.events = rest);
    }

    fn sections(
        &mut self,
        ui: &mut Ui,
        metrics: &Metrics,
        theme: &Theme,
        panel: Rect,
        actions: &mut Vec<OverlayAction>,
    ) {
        let mut commands = Vec::new();

        let query_height = (metrics.line * 1.9).round();
        let chips = self.lay_out_chips(ui, metrics, theme, panel.width());
        let hint = self.hint(theme);
        let hint_height = if hint.is_some() { (metrics.small_line * 1.5).round() } else { 0. };
        let hints = hints(self);
        let footer = lay_out_hints(ui, metrics, theme, &hints, panel.width());
        let sections = Sections::new(
            panel.height() - query_height,
            hint_height,
            chips.height,
            footer.height,
            metrics.row,
            self.full_output,
        );

        let mut top = panel.top();
        let mut section = |height: f32| {
            let rect = Rect::from_min_size(pos2(panel.left(), top), vec2(panel.width(), height));
            top += height;
            rect
        };
        let query_rect = section(query_height);
        let hint_rect = section(sections.hint);
        let chips_rect = section(sections.chips);
        let used = sections.hint + sections.chips + sections.preview + sections.footer;
        let list_height = panel.height() - query_height - used;
        let list_rect = section(list_height.max(0.));
        let preview_rect = section(sections.preview);
        let footer_rect = section(sections.footer);

        let line = Stroke::new(1., theme.shade(0.2));
        let separator = |ui: &Ui, y: f32| {
            ui.painter().hline(panel.x_range(), y, line);
        };

        self.query_ui(ui, metrics, theme, query_rect);
        if sections.hint > 0.
            && let Some((text, color)) = hint
        {
            let width = panel.width() - 2. * metrics.pad;
            let galley = elided(ui, &text, &metrics.small, color, width);
            let pos = pos2(panel.left() + metrics.pad, hint_rect.top());
            ui.painter().galley(pos, galley, color);
        }
        separator(ui, hint_rect.bottom());

        if sections.chips > 0. {
            self.chips_ui(ui, metrics, theme, chips_rect, &chips, &mut commands);
            separator(ui, chips_rect.bottom());
        }

        if self.selected_row().is_some() && (sections.preview > 0. || self.full_output) {
            self.load_output();
        }

        if self.help {
            let rect = list_rect.union(preview_rect);
            ui.painter().rect_filled(rect, 0., theme.background);
            separator(ui, rect.top());
            self.help_ui(ui, metrics, theme, rect);
        } else if self.full_output && self.selected_row().is_some() {
            ui.painter().rect_filled(list_rect, 0., theme.background);
            separator(ui, list_rect.top());
            self.output_ui(ui, metrics, theme, list_rect);
        } else {
            self.list_ui(ui, metrics, theme, list_rect, &mut commands);
            if sections.preview > 0. {
                ui.painter().rect_filled(preview_rect, 0., theme.background);
                separator(ui, preview_rect.top());
                self.output_ui(ui, metrics, theme, preview_rect);
            }
        }

        if sections.footer > 0. && self.confirm_delete.is_none() {
            let corner = CornerRadius { sw: 8, se: 8, ..CornerRadius::ZERO };
            ui.painter().rect_filled(footer_rect, corner, theme.shade(0.06));
            separator(ui, footer_rect.top());
            hints_ui(ui, metrics, theme, footer_rect, &hints, &footer, &mut commands);
        }
        if self.confirm_delete.is_some() {
            // Without a footer the question covers the end of the list.
            let height = metrics.small_line * 2.;
            let rect = Rect::from_min_max(
                pos2(panel.left(), panel.bottom() - sections.footer.max(height)),
                panel.max,
            );
            self.confirm_ui(ui, metrics, theme, rect, &mut commands);
        }

        let row_height = self.row_height(metrics);
        for command in commands {
            self.execute(command, row_height, actions);
        }
        self.text_edited();
    }

    fn query_ui(&mut self, ui: &mut Ui, metrics: &Metrics, theme: &Theme, rect: Rect) {
        let painter = ui.painter().clone();
        let center = rect.center().y;

        // A magnifier; the terminal font may not have one.
        let radius = metrics.line * 0.24;
        let lens = pos2(rect.left() + metrics.pad + radius, center - radius * 0.3);
        let stroke = Stroke::new(1.6, theme.accent);
        painter.circle_stroke(lens, radius, stroke);
        let direction = Vec2::splat(std::f32::consts::FRAC_1_SQRT_2);
        painter.line_segment([lens + direction * radius, lens + direction * radius * 2.1], stroke);

        let (status, color) = match (&self.notice, self.total) {
            (Some(notice), _) if notice.error => (notice.text.clone(), theme.red()),
            (Some(notice), _) => (notice.text.clone(), theme.green()),
            (None, Some(1)) => ("1 command".into(), theme.dim()),
            (None, Some(total)) => {
                (format!("{} commands", model::group_digits(total)), theme.dim())
            },
            (None, None) => (String::new(), theme.dim()),
        };
        let status = elided(ui, &status, &metrics.small, color, rect.width() * 0.45);
        let status_left = rect.right() - metrics.pad - status.size().x;
        painter.galley(pos2(status_left, center - status.size().y / 2.), status, color);

        let left = lens.x + radius * 2. + metrics.pad * 0.5;
        let right = (status_left - metrics.pad).max(left + metrics.char);
        let field = Rect::from_min_max(
            pos2(left, center - metrics.line / 2.),
            pos2(right, center + metrics.line / 2.),
        );
        let hint = egui::RichText::new("Search commands")
            .font(metrics.font.clone())
            .color(theme.shade(0.4));
        if std::mem::take(&mut self.move_cursor) {
            let index = self.text[..self.cursor].chars().count();
            let mut state = TextEditState::load(ui.ctx(), query_id()).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(index))));
            state.store(ui.ctx(), query_id());
        }

        let search = &self.search;
        let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _: f32| {
            let text = text.as_str();
            let job = if text == search.text {
                query_job(metrics, theme, text, &search.parsed.tokens)
            } else {
                let changed = Search::new(text.into(), search.context.clone(), SystemTime::now());
                query_job(metrics, theme, text, &changed.parsed.tokens)
            };
            ui.painter().layout_job(job)
        };
        ui.scope_builder(UiBuilder::new().max_rect(field), |ui| {
            let response = ui.add(
                TextEdit::singleline(&mut self.text)
                    .id(query_id())
                    .font(metrics.font.clone())
                    .text_color(theme.foreground)
                    .hint_text(hint)
                    .layouter(&mut layouter)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    // Keeps Tab from moving the focus.
                    .lock_focus(true)
                    .desired_width(field.width()),
            );
            if !response.has_focus() {
                response.request_focus();
            }
        });

        let cursor = TextEditState::load(ui.ctx(), query_id())
            .and_then(|state| state.cursor.char_range())
            .map_or(usize::MAX, |range| range.primary.index.0);
        self.cursor =
            self.text.char_indices().nth(cursor).map_or(self.text.len(), |(index, _)| index);
    }

    /// The line below the text field: what is wrong with the search, or why results are missing.
    fn hint(&self, theme: &Theme) -> Option<(String, Color32)> {
        if let Some(diagnostic) = self.search.parsed.diagnostics.first() {
            let invalid = self.search.parsed.tokens.iter().any(|token| {
                token.state == TokenState::Invalid
                    && token.span.start <= diagnostic.span.start
                    && diagnostic.span.start < token.span.end
            });
            let color = if invalid { theme.red() } else { theme.dim() };
            return Some((diagnostic.message.clone(), color));
        }
        self.note.map(|note| (note.to_string(), theme.yellow()))
    }

    /// What can be typed into the text field.
    fn help_ui(&mut self, ui: &mut Ui, metrics: &Metrics, theme: &Theme, rect: Rect) {
        let rect = rect.shrink2(vec2(1., (metrics.line * 0.35).round()));
        let line = metrics.help_line();
        let left = rect.left() + metrics.pad;
        let width = rect.width() - 2. * metrics.pad;
        let widest = HELP.iter().map(|(example, _)| example.chars().count()).max().unwrap_or(0);
        let examples = ((widest + 3) as f32 * metrics.small_char).min(width * 0.45);
        let content = HELP.len() as f32 * line;
        let scroll = &mut self.help_scroll;
        scroll_rows(ui, "history-help", rect, scroll, line, content, HELP.len(), |ui, index| {
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), line));
            let (example, meaning) = HELP[index];
            let text = |x: f32, text: &str, color, width| {
                let galley = elided(ui, text, &metrics.small, color, width);
                let pos = pos2(x, rect.center().y - galley.size().y / 2.);
                ui.painter().galley(pos, galley, color);
            };
            if meaning.is_empty() {
                text(left, example, theme.dim(), width);
            } else {
                text(left, example, theme.accent, examples - metrics.small_char);
                text(left + examples, meaning, theme.foreground, width - examples);
            }
        });
    }

    fn lay_out_chips(&self, ui: &Ui, metrics: &Metrics, theme: &Theme, width: f32) -> Flow {
        let home = home::home_dir();
        let galleys = Filter::ALL.map(|filter| {
            let label = self.search.label(filter, home.as_deref());
            let (text, ..) = self.chip_colors(filter, theme);
            elided(ui, &label, &metrics.small, text, width - 4. * metrics.pad)
        });
        let padding = vec2(metrics.small_char, (metrics.small_line * 0.18).round());
        Flow::new(galleys.into_iter().collect(), padding, metrics, width, metrics.small_char * 0.8)
    }

    /// Text, border and fill of a chip.
    fn chip_colors(&self, filter: Filter, theme: &Theme) -> (Color32, Color32, Color32) {
        if !self.search.available(filter) {
            return (theme.shade(0.35), theme.shade(0.15), Color32::TRANSPARENT);
        }
        let setting = self.search.setting(filter);
        if setting == Setting::Any {
            return (theme.dim(), theme.shade(0.28), Color32::TRANSPARENT);
        }
        let color = match (filter, setting) {
            (Filter::Exit, Setting::Step(0)) => theme.ansi[9],
            (Filter::Exit, Setting::Step(_)) => theme.green(),
            _ => theme.accent,
        };
        (color, color, color.gamma_multiply(0.14))
    }

    fn chips_ui(
        &self,
        ui: &mut Ui,
        metrics: &Metrics,
        theme: &Theme,
        rect: Rect,
        chips: &Flow,
        commands: &mut Vec<Command>,
    ) {
        for (filter, (chip, galley)) in Filter::ALL.into_iter().zip(chips.items(rect)) {
            let (text, border, mut fill) = self.chip_colors(filter, theme);
            let id = Id::unique(("history-chip", filter));
            let mut response = ui.interact(chip, id, Sense::click());
            if self.search.available(filter) {
                response = response.on_hover_cursor(CursorIcon::PointingHand);
                if response.hovered() {
                    fill = theme.shade(0.2);
                }
            }
            let corner = CornerRadius::same(4);
            ui.painter().rect(chip, corner, fill, Stroke::new(1., border), StrokeKind::Inside);
            let pos = chip.min + vec2(metrics.small_char, (chip.height() - galley.size().y) / 2.);
            ui.painter().galley(pos, galley.clone(), text);
            if response.clicked() {
                commands.push(Command::Cycle(filter));
            }
        }
    }

    fn list_ui(
        &mut self,
        ui: &mut Ui,
        metrics: &Metrics,
        theme: &Theme,
        rect: Rect,
        commands: &mut Vec<Command>,
    ) {
        if self.rows.is_empty() {
            self.empty_ui(ui, metrics, theme, rect);
            return;
        }

        let rect = rect.shrink2(vec2(1., (metrics.row * 0.2).round()));
        let content = self.rows.len() as f32 * metrics.row;
        let resized = self.list_scroll.height != rect.height();
        let shift = std::mem::take(&mut self.shifted_rows);
        if shift != 0 {
            let scroll = &mut self.list_scroll;
            let offset = scroll.jump.unwrap_or(scroll.offset);
            let old_top = (self.selected as isize - shift) as f32 * metrics.row;
            if offset > 0. {
                // What is in view stays where it is.
                scroll.jump = Some((offset + shift as f32 * metrics.row).max(0.));
            } else if old_top < scroll.height {
                // New commands appear at the top, but do not push the selection out of view.
                self.reveal_selection = true;
            }
        }
        if std::mem::take(&mut self.reveal_selection) || resized {
            let top = self.selected as f32 * metrics.row;
            let offset = self.list_scroll.jump.unwrap_or(self.list_scroll.offset);
            let lowest = (top + metrics.row - rect.height()).max(0.);
            self.list_scroll.jump = Some(offset.clamp(lowest.min(top), top));
        }

        // Every frame has the current ages, so this is only about one without a reason.
        ui.ctx().request_repaint_after(AGE_INTERVAL);

        let now = SystemTime::now();
        let mut visible_end = 0;
        let mut clicked = None;
        let rows = &self.rows;
        let (selected, confirm) = (self.selected, self.confirm_delete);
        let search = &self.search.commands;
        let scroll = &mut self.list_scroll;
        scroll_rows(
            ui,
            "history-list",
            rect,
            scroll,
            metrics.row,
            content,
            rows.len(),
            |ui, index| {
                visible_end = visible_end.max(index);
                let row = &rows[index];
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), metrics.row));
                let response =
                    ui.interact(rect, Id::unique(("history-row", row.id)), Sense::click());
                let fill = if confirm == Some(row.id) {
                    Some(theme.red().gamma_multiply(0.3))
                } else if index == selected {
                    Some(theme.accent.gamma_multiply(0.24))
                } else if response.hovered() {
                    Some(theme.shade(0.11))
                } else {
                    None
                };
                if let Some(fill) = fill {
                    ui.painter().rect_filled(rect, 0., fill);
                }
                row_ui(ui, metrics, theme, rect, row, search, now);
                if response.double_clicked() {
                    clicked = Some((index, true));
                } else if response.clicked() {
                    clicked = Some((index, false));
                }
            },
        );

        if let Some((index, accept)) = clicked {
            self.select(index);
            if accept {
                commands.push(Command::Paste);
            }
        }
        self.load_up_to(visible_end.max(self.selected));
    }

    /// Explain why there is nothing to show.
    fn empty_ui(&self, ui: &Ui, metrics: &Metrics, theme: &Theme, rect: Rect) {
        let home = home::home_dir();
        let path = model::short_path(self.path(), home.as_deref());
        let (title, detail) = match &self.results {
            Results::Loading => return,
            Results::Disabled => (
                "Command history is turned off",
                "Set enabled = true in the [history] section of the configuration".into(),
            ),
            Results::Unavailable(Unavailable::Missing) => (
                "No history yet",
                format!("Commands appear here once they finished. Database: {path}"),
            ),
            Results::Unavailable(Unavailable::Failed(reason)) => {
                ("The history cannot be opened", format!("{path}: {reason}"))
            },
            Results::Ready if self.total == Some(0) => {
                ("No history yet", "Commands appear here once they finished".into())
            },
            Results::Ready if self.search.setting(Filter::Directory) == Setting::Step(0) => {
                ("No matching commands in this directory", "Alt+D searches all directories".into())
            },
            Results::Ready => ("No matching commands", String::new()),
        };

        let painter = ui.painter().with_clip_rect(rect);
        let width = (rect.width() - 2. * metrics.pad).max(1.);
        let title = elided(ui, title, &metrics.font, theme.foreground, width);
        let detail = {
            let mut job = LayoutJob::simple(detail, metrics.small.clone(), theme.dim(), width);
            job.wrap.max_rows = 3;
            job.halign = egui::Align::Center;
            ui.painter().layout_job(job)
        };
        let gap = metrics.line * 0.4;
        let height = title.size().y + gap + detail.size().y;
        let top = rect.center().y - height / 2.;
        let title_pos = pos2(rect.center().x - title.size().x / 2., top);
        let detail_pos = pos2(rect.center().x, top + title.size().y + gap);
        painter.galley(title_pos, title, theme.foreground);
        painter.galley(detail_pos, detail, theme.dim());
    }

    /// The recorded output of the selected command, with a line about it.
    fn output_ui(&mut self, ui: &mut Ui, metrics: &Metrics, theme: &Theme, rect: Rect) {
        let Some(row) = self.selected_row() else { return };
        let full = self.full_output;
        let rect = rect.shrink2(vec2(0., (metrics.line * 0.35).round()));
        let left = rect.left() + metrics.pad;
        let width = rect.width() - 2. * metrics.pad;
        let mut top = rect.top();

        if full {
            let command = command_galley(ui, metrics, theme, row, &self.search.commands, width);
            ui.painter().galley(pos2(left, top), command, theme.foreground);
            top += (metrics.line * 1.25).round();
        }

        let mut header = vec!["recorded output".to_owned()];
        header.push(match row.total_lines {
            1 => "1 line".into(),
            lines => format!("{} lines", model::group_digits(lines)),
        });
        if let Some(code) = row.exit_code {
            header.push(format!("exit {code}"));
        }
        if row.output_truncated_bytes > 0 {
            let kilobytes = row.output_truncated_bytes.div_ceil(1024);
            header.push(format!("{} KB left out", model::group_digits(kilobytes)));
        }
        let flags = CommandFlag::of(&row.flags).map(|flag| match flag {
            CommandFlag::Production => "in production",
            CommandFlag::Confirmed => "confirmed",
            CommandFlag::Unguarded => "not asked about",
            CommandFlag::Uncertain => "scope uncertain",
        });
        header.extend(flags.map(Into::into));
        if !row.scopes.is_empty() {
            header.push(model::scopes_text(&row.scopes));
        }
        let filtered = self.search.setting(Filter::Directory) == Setting::Step(0);
        if let Some(cwd) = &row.cwd
            && !(filtered && self.search.context.directory.as_ref() == Some(cwd))
        {
            let home = home::home_dir();
            header.push(format!("in {}", model::short_path(cwd, home.as_deref())));
        }
        let header = elided(ui, &header.join(" · "), &metrics.small, theme.dim(), width);
        ui.painter().galley(pos2(left, top), header, theme.dim());
        top += metrics.small_line + (metrics.line * 0.3).round();

        let recorded_lines = row.total_lines;
        let view = Rect::from_min_max(pos2(rect.left(), top), rect.max);
        let columns = (width / metrics.char) as usize;
        let id = row.id;
        let Some(output) = self.output.as_mut().filter(|output| output.id == id) else { return };

        let message = match &output.error {
            Some(error) => Some((error.clone(), theme.red())),
            None if !output.text.is_empty() => None,
            None if recorded_lines > 0 => Some(("the output was not kept".into(), theme.dim())),
            None => Some(("no output".into(), theme.dim())),
        };
        if let Some((message, color)) = message {
            let galley = elided(ui, &message, &metrics.font, color, width);
            ui.painter().galley(pos2(left, top), galley, color);
            return;
        }

        let rewrapped = output.wrap(columns);
        let content = output.rows.len() as f32 * metrics.line;
        let scroll = &mut self.output_scroll;
        let reveal = std::mem::take(&mut output.reveal);
        if rewrapped || reveal || (scroll.height - view.height()).abs() > 0.5 {
            // Start at what was searched for, or at the end, where errors are.
            scroll.jump = Some(match output.first_match() {
                Some(row) => row.saturating_sub(1) as f32 * metrics.line,
                None => f32::MAX,
            });
        }
        let salt = if full { "history-output" } else { "history-preview" };
        let count = output.rows.len();
        scroll_rows(ui, salt, view, scroll, metrics.line, content, count, |ui, index| {
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), metrics.line));
            let row = output.rows[index].clone();
            let format = TextFormat::simple(metrics.font.clone(), theme.shade(0.85));
            let found = TextFormat {
                color: theme.yellow(),
                background: theme.yellow().gamma_multiply(0.22),
                ..format.clone()
            };
            let job =
                highlighted(&output.text[row.clone()], output.matches_in(&row), format, found);
            let galley = ui.painter().layout_job(job);
            ui.painter().galley(pos2(left, rect.top()), galley, theme.foreground);
        });
    }

    /// Ask whether to delete the selected entry.
    fn confirm_ui(
        &self,
        ui: &mut Ui,
        metrics: &Metrics,
        theme: &Theme,
        rect: Rect,
        commands: &mut Vec<Command>,
    ) {
        let corner = CornerRadius { sw: 8, se: 8, ..CornerRadius::ZERO };
        ui.painter().rect_filled(rect, corner, theme.shade(0.06));
        ui.painter().rect_filled(rect, corner, theme.red().gamma_multiply(0.25));
        ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1., theme.red()));

        let hints = [hint("Del", "remove", Command::Delete), hint("Esc", "keep", Command::Keep)];
        let flow = lay_out_hints(ui, metrics, theme, &hints, f32::INFINITY);
        let hints_width = flow.width();

        let width = rect.width() - 2. * metrics.pad;
        let text = delete_question((width - hints_width - metrics.pad) / metrics.small_char);
        let galley = elided(ui, text, &metrics.small, theme.foreground, width);
        let left = rect.left() + metrics.pad;
        let pos = pos2(left, rect.center().y - galley.size().y / 2.);
        let text_width = galley.size().x;
        ui.painter().galley(pos, galley, theme.foreground);

        if text_width + hints_width <= width {
            let min = pos2(rect.right() - hints_width - metrics.pad, rect.center().y);
            let hints_rect = Rect::from_min_size(
                min - vec2(0., flow.height / 2.),
                vec2(hints_width, flow.height),
            );
            hints_ui(ui, metrics, theme, hints_rect, &hints, &flow, commands);
        }
    }
}

/// The question before deleting an entry, if possible in no more than `columns` characters.
fn delete_question(columns: f32) -> &'static str {
    let texts = [
        "Remove this entry and its output from the history?",
        "Remove this entry and its output?",
        "Remove this entry?",
        "Remove entry?",
        "Remove?",
    ];
    texts.into_iter().find(|text| text.len() as f32 <= columns).unwrap_or("Remove?")
}

/// Virtualised rows of equal height in `rect`, scrolled by `scroll`.
#[allow(clippy::too_many_arguments)]
fn scroll_rows(
    ui: &mut Ui,
    salt: &'static str,
    rect: Rect,
    scroll: &mut Scroll,
    row_height: f32,
    content: f32,
    count: usize,
    mut row: impl FnMut(&mut Ui, usize),
) {
    if !rect.is_positive() {
        return;
    }
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ui.shrink_clip_rect(rect);
        // Without this, jumping past the end of what was there in the last frame springs back.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        let mut area = ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink(false)
            .min_scrolled_height(0.)
            .animated(false);
        if let Some(offset) = scroll.jump.take() {
            let last = (content - rect.height()).max(0.);
            area = area.vertical_scroll_offset(offset.clamp(0., last));
        }
        let output = area.show_rows(ui, row_height, count, |ui, rows| {
            for index in rows {
                row(ui, index);
            }
        });
        scroll.offset = output.state.clamped_offset().y;
        scroll.height = rect.height();
    });
}

/// One command in the list.
fn row_ui(
    ui: &Ui,
    metrics: &Metrics,
    theme: &Theme,
    rect: Rect,
    row: &CommandSummary,
    search: &Highlighter,
    now: SystemTime,
) {
    let center = rect.center().y;
    let gap = metrics.char * 1.5;
    let radius = (metrics.line * 0.2).round();
    let dot = match row.exit_code {
        Some(0) => theme.green(),
        Some(_) => theme.ansi[9],
        None => theme.shade(0.4),
    };
    let left = rect.left() + metrics.pad;
    ui.painter().circle_filled(pos2(left + radius, center), radius, dot);

    // Columns from the right, as long as the command keeps enough space.
    let mut right = rect.right() - metrics.pad;
    let command_left = left + 2. * radius + metrics.char;
    let mut column = |text: String, chars: f32, align_right: bool| {
        let width = chars * metrics.char;
        if right - width - command_left < MIN_COMMAND_COLUMNS * metrics.char {
            return;
        }
        let galley = elided(ui, &text, &metrics.font, theme.dim(), width);
        let x = if align_right { right - galley.size().x } else { right - width };
        ui.painter().galley(pos2(x, center - galley.size().y / 2.), galley, theme.dim());
        right -= width + gap;
    };
    column(format_duration(row.duration), 6., true);
    column(model::relative_time(row.started_at, now), 10., true);
    let commit = row.git_commit.as_ref().map(|commit| commit.chars().take(8).collect::<String>());
    let git = match (&row.git_branch, commit) {
        (Some(branch), Some(commit)) => {
            format!("{} · {commit}", model::elide_end(branch, 13))
        },
        (Some(branch), None) => branch.clone(),
        (None, commit) => commit.unwrap_or_default(),
    };
    let place = match (model::short_scopes(&row.scopes, 24), git) {
        (scopes, git) if git.is_empty() => scopes,
        (scopes, git) if scopes.is_empty() => git,
        (_, git) => format!("{} · {git}", model::short_scopes(&row.scopes, 14)),
    };
    column(place, 24., false);

    let mut command_left = command_left;
    if row.flags.is_production {
        let color = theme.readable_ansi(1);
        let text = if row.flags.is_unguarded { "prod!" } else { "prod" };
        let galley = ui.painter().layout_no_wrap(text.into(), metrics.small.clone(), color);
        let size = galley.size();
        ui.painter().galley(pos2(command_left, center - size.y / 2.), galley, color);
        command_left += size.x + metrics.char;
    }
    let galley = command_galley(ui, metrics, theme, row, search, right - command_left);
    let pos = pos2(command_left, center - galley.size().y / 2.);
    ui.painter().galley(pos, galley, theme.foreground);
}

/// The command line with the matches of the search highlighted.
fn command_galley(
    ui: &Ui,
    metrics: &Metrics,
    theme: &Theme,
    row: &CommandSummary,
    search: &Highlighter,
    width: f32,
) -> Arc<Galley> {
    let command = model::single_line(&row.command);
    let format = |color| TextFormat::simple(metrics.font.clone(), color);
    let found = search.find(&command, MAX_COMMAND_MATCHES);
    let (normal, highlight) = (format(theme.foreground), format(theme.yellow()));
    let mut job = highlighted(&command, found.into_iter(), normal, highlight);
    job.wrap = TextWrapping::truncate_at_width(width.max(metrics.char));
    ui.painter().layout_job(job)
}

/// Text with some parts of it in another format.
fn highlighted(
    text: &str,
    parts: impl Iterator<Item = Range<usize>>,
    normal: TextFormat,
    highlight: TextFormat,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut end = 0;
    for part in parts {
        if part.start > end {
            job.append(&text[end..part.start], 0., normal.clone());
        }
        end = part.end;
        job.append(&text[part], 0., highlight.clone());
    }
    if end < text.len() || text.is_empty() {
        job.append(&text[end..], 0., normal);
    }
    job.break_on_newline = false;
    job
}

/// The text field with its tokens colored.
fn query_job(metrics: &Metrics, theme: &Theme, text: &str, tokens: &[Token]) -> LayoutJob {
    // Everything else is plain text.
    let mut job = LayoutJob {
        break_on_newline: false,
        keep_trailing_whitespace: true,
        ..LayoutJob::default()
    };
    let mut append = |range: Range<usize>, color, invalid: bool| {
        if range.is_empty() {
            return;
        }
        let mut format = TextFormat::simple(metrics.font.clone(), color);
        format.line_height = Some(metrics.line);
        if invalid {
            format.underline = Stroke::new(1.5, theme.red());
        }
        job.append(&text[range], 0., format);
    };

    let mut end = 0;
    for token in tokens {
        append(end..token.span.start, theme.foreground, false);
        let invalid = token.state == TokenState::Invalid;
        let (plain, syntax) = if token.negated {
            (theme.dim(), theme.accent.gamma_multiply(0.7))
        } else {
            (theme.foreground, theme.accent)
        };
        let mut at = token.span.start;
        // The sign and the key.
        append(at..token.value.start, syntax, false);
        at = at.max(token.value.start);
        for part in token.syntax.iter().filter(|part| part.start >= token.value.start) {
            append(at..part.start, plain, invalid);
            append(part.clone(), syntax, invalid);
            at = part.end;
        }
        append(at..token.span.end, plain, invalid);
        end = token.span.end;
    }
    append(end..text.len(), theme.foreground, false);
    job
}

/// Text on one line, cut to `width`.
fn elided(ui: &Ui, text: &str, font: &FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font.clone(), color);
    job.wrap = TextWrapping::truncate_at_width(width.max(1.));
    ui.painter().layout_job(job)
}

/// Boxes with text, side by side and wrapped into lines.
struct Flow {
    galleys: Vec<Arc<Galley>>,
    /// Boxes relative to the section.
    rects: Vec<Rect>,
    /// Height of the section.
    height: f32,
}

impl Flow {
    fn new(
        galleys: Vec<Arc<Galley>>,
        padding: Vec2,
        metrics: &Metrics,
        width: f32,
        gap: f32,
    ) -> Self {
        let margin = (metrics.small_line * 0.45).round();
        let line_gap = (metrics.small_line * 0.35).round();
        let line = metrics.small_line + 2. * padding.y;
        let (mut x, mut y) = (metrics.pad, margin);
        let mut rects = Vec::with_capacity(galleys.len());
        for galley in &galleys {
            let size = vec2(galley.size().x + 2. * padding.x, line);
            if x > metrics.pad && x + size.x > width - metrics.pad {
                x = metrics.pad;
                y += line + line_gap;
            }
            rects.push(Rect::from_min_size(pos2(x, y), size));
            x += size.x + gap;
        }
        let height = if galleys.is_empty() { 0. } else { y + line + margin };
        Self { galleys, rects, height }
    }

    fn width(&self) -> f32 {
        self.rects.iter().fold(0., |width: f32, rect| width.max(rect.right()))
    }

    fn items(&self, section: Rect) -> impl Iterator<Item = (Rect, &Arc<Galley>)> {
        let offset = section.min.to_vec2();
        self.rects.iter().map(move |rect| rect.translate(offset)).zip(&self.galleys)
    }
}

fn lay_out_hints(ui: &Ui, metrics: &Metrics, theme: &Theme, hints: &[Hint], width: f32) -> Flow {
    let galleys = hints
        .iter()
        .map(|hint| {
            let mut job = LayoutJob::default();
            let format = |color| TextFormat::simple(metrics.small.clone(), color);
            job.append(hint.key, 0., format(theme.shade(0.85)));
            job.append(hint.label, 1.6 * metrics.small_char, format(theme.dim()));
            ui.painter().layout_job(job)
        })
        .collect();
    Flow::new(galleys, vec2(0.6 * metrics.small_char, 1.), metrics, width, metrics.small_char)
}

fn hints_ui(
    ui: &Ui,
    metrics: &Metrics,
    theme: &Theme,
    rect: Rect,
    hints: &[Hint],
    flow: &Flow,
    commands: &mut Vec<Command>,
) {
    for (hint, (rect, galley)) in hints.iter().zip(flow.items(rect)) {
        let response = ui
            .interact(rect, Id::unique(("history-hint", hint.key)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter().rect_filled(rect, 3., theme.shade(0.16));
        }
        // A key cap around the key.
        let key_width = (hint.key.chars().count() as f32 + 1.2) * metrics.small_char;
        let key = Rect::from_min_size(rect.min, vec2(key_width, rect.height()));
        ui.painter().rect_stroke(key, 3., Stroke::new(1., theme.shade(0.28)), StrokeKind::Inside);
        let pos: Pos2 = rect.min + vec2(0.6 * metrics.small_char, 1.);
        ui.painter().galley(pos, galley.clone(), theme.dim());
        if response.clicked() {
            commands.push(hint.command);
        }
    }
}

#[cfg(test)]
mod tests {
    use claritty_core::BlockId;
    use claritty_store::{Found, SearchNote};

    use super::*;
    use crate::claritty::overlay::history::palette::TerminalContext;
    use crate::claritty::overlay::history::worker::{Request, Response};
    use crate::display::SizeInfo;

    #[test]
    fn sections_degrade() {
        let sections = |height| Sections::new(height, 0., 30., 40., 20., false);
        let full = sections(600.);
        assert_eq!((full.chips, full.preview, full.footer), (30., 180., 40.));

        // The preview goes first, then the footer, then the chips.
        assert_eq!(sections(170.), Sections { hint: 0., chips: 30., preview: 0., footer: 40. });
        assert_eq!(sections(130.), Sections { hint: 0., chips: 30., preview: 0., footer: 0. });
        assert_eq!(sections(100.), Sections { hint: 0., chips: 0., preview: 0., footer: 0. });
        assert_eq!(Sections::new(600., 0., 30., 40., 20., true).preview, 0.);
        // The hint stays longest.
        let small = Sections::new(100., 25., 30., 40., 20., false);
        assert_eq!(small, Sections { hint: 25., chips: 0., preview: 0., footer: 0. });
        assert_eq!(Sections::new(30., 25., 30., 40., 20., false).hint, 0.);

        // Everything fits, whatever the height.
        for height in 0..800 {
            let height = height as f32;
            let Sections { hint, chips, preview, footer } =
                Sections::new(height, 25., 30., 40., 20., false);
            assert!(hint + chips + preview + footer <= height);
        }
    }

    /// A palette with one command.
    fn palette() -> Palette {
        let mut palette = Palette::new(true, "/h.db".into(), 0);
        palette.update_terminal(TerminalContext::default());
        let search = palette.take_requests().into_iter().find_map(|request| match request {
            Request::Search { generation, query, .. } => Some((generation, query)),
            _ => None,
        });
        let (generation, query) = search.unwrap();
        let row = CommandSummary {
            id: 1,
            session_id: "s".into(),
            block: BlockId(1),
            command: "ls".into(),
            cwd: None,
            host: None,
            git_branch: None,
            git_commit: None,
            exit_code: Some(0),
            started_at: SystemTime::now(),
            duration: Duration::ZERO,
            output_truncated_bytes: 0,
            total_lines: 0,
            scopes: Default::default(),
            flags: Default::default(),
        };
        palette.receive(Response::Rows {
            generation,
            query,
            result: Ok(Found { rows: vec![row], note: None }),
        });
        palette
    }

    /// Draw some frames in a window of `columns` and `lines`. Returns the delay until the next one,
    /// and the texts in the last one.
    fn draw(palette: &mut Palette, columns: usize, lines: usize) -> (Duration, Vec<String>) {
        fn texts(shape: &egui::Shape, found: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, found)),
                egui::Shape::Text(text) if text.galley.elided => {
                    found.push(format!("{} (cut)", text.galley.text()));
                },
                egui::Shape::Text(text) => found.push(text.galley.text().into()),
                _ => (),
            }
        }

        let ctx = egui::Context::default();
        let theme = Theme::default();
        ctx.all_styles_mut(|style| theme.apply(style));
        let run = |palette: &mut Palette, frame: &FrameInfo| {
            let screen_rect = Some(frame.screen_rect());
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let mut output = ctx.run_pass(input, |ctx| palette.ui(ctx, frame, &mut Vec::new()));
            output.textures_delta.clear();
            output
        };
        let frame = |cell_width: f32, cell_height: f32| {
            let (width, height) = (columns as f32 * cell_width, lines as f32 * cell_height);
            let size = SizeInfo::new(width, height, cell_width, cell_height, 0., 0., false);
            FrameInfo::new(&size, 1., 0, theme.clone())
        };

        // The font is only known after the first frame.
        run(palette, &frame(10., 20.));
        let metrics = Metrics::new(&ctx, &theme);
        let frame = frame(metrics.char.floor(), metrics.line);
        for _ in 0..3 {
            run(palette, &frame);
        }
        let output = run(palette, &frame);
        let mut found = Vec::new();
        output.shapes.iter().for_each(|shape| texts(&shape.shape, &mut found));
        (output.viewport_output[&egui::ViewportId::ROOT].repaint_delay, found)
    }

    #[test]
    fn ages_are_updated_once_a_minute() {
        let (delay, texts) = draw(&mut palette(), 100, 30);
        assert!(texts.iter().any(|text| text == "just now"), "{texts:?}");
        assert!((59..=60).contains(&delay.as_secs()), "{delay:?}");
    }

    #[test]
    fn deleting_is_explained_in_small_windows() {
        for (columns, question) in
            [(100, "Remove this entry and its output from the history?"), (40, "Remove entry?")]
        {
            let mut palette = palette();
            palette.execute(Command::Delete, 10., &mut Vec::new());
            let (_, texts) = draw(&mut palette, columns, 10);
            for text in [question, "Delremove", "Esckeep"] {
                assert!(texts.iter().any(|found| found == text), "{columns}: {text} in {texts:?}");
            }
        }
        assert_eq!(delete_question(3.), "Remove?");
    }

    #[test]
    fn hints_below_the_text() {
        let mut palette = palette();
        let has = |palette: &mut Palette, text: &str| {
            draw(palette, 100, 30).1.iter().any(|found| found.contains(text))
        };
        palette.text = "ls exit:nope".into();
        // Results stay.
        assert!(has(&mut palette, "exit:nope is ignored") && has(&mut palette, "just now"));
        palette.text = "ls".into();
        assert!(!has(&mut palette, "ignored"));
        palette.note = Some(SearchNote::Indexing { percent: 12 });
        assert!(has(&mut palette, "12%"));
    }

    #[test]
    fn help_fits() {
        let mut palette = palette();
        palette.execute(Command::ToggleHelp, 10., &mut Vec::new());
        let (_, texts) = draw(&mut palette, 100, 40);
        for (example, meaning) in HELP {
            for text in [example, meaning].into_iter().filter(|text| !text.is_empty()) {
                assert!(texts.iter().any(|found| found == text), "{text} in {texts:?}");
            }
        }
        // Every example means something.
        for (example, _) in HELP.iter().filter(|(_, meaning)| !meaning.is_empty()) {
            let search = Search::new((*example).into(), Default::default(), SystemTime::now());
            let problems = &search.parsed.diagnostics;
            let unknown = |message: &str| message.contains("unknown") || message.contains("known");
            assert!(problems.iter().all(|problem| unknown(&problem.message)), "{problems:?}");
        }
        draw(&mut palette, 30, 8);
    }

    #[test]
    fn tokens_are_colored() {
        let ctx = egui::Context::default();
        let theme = Theme::default();
        let mut job = LayoutJob::default();
        let text = "ls -dir:foo*/ exit:x é";
        let search = Search::new(text.into(), Default::default(), SystemTime::now());
        let mut output = ctx.run_pass(egui::RawInput::default(), |ctx| {
            let metrics = Metrics::new(ctx, &theme);
            job = query_job(&metrics, &theme, text, &search.parsed.tokens);
        });
        output.textures_delta.clear();
        assert_eq!(job.text, text);
        let format = |part: &str| {
            let at = text.find(part).unwrap();
            let section = job
                .sections
                .iter()
                .find(|section| section.byte_range.start.0 <= at && at < section.byte_range.end.0);
            section.unwrap().format.clone()
        };
        assert_eq!(format("ls").color, theme.foreground);
        assert_eq!(format("foo").color, theme.dim());
        assert_eq!(format("exit").color, theme.accent);
        assert_eq!(format("exit").underline, Stroke::NONE);
        assert_eq!(format("x é").underline.color, theme.red());
        assert_eq!(format("é").underline, Stroke::NONE);
    }

    #[test]
    fn keys() {
        let none = Modifiers::NONE;
        let ctrl = Modifiers { ctrl: true, command: true, ..none };
        let alt = Modifiers::ALT;
        assert_eq!(key_command(Key::Enter, none), Some(Command::Paste));
        assert_eq!(key_command(Key::Enter, ctrl), Some(Command::Rerun));
        assert_eq!(key_command(Key::Tab, Modifiers::SHIFT), Some(Command::ToggleOutput));
        assert_eq!(key_command(Key::Home, none), Some(Command::Move(Motion::Start)));
        assert_eq!(key_command(Key::F1, none), Some(Command::ToggleHelp));
        assert_eq!(key_command(Key::D, alt), Some(Command::Cycle(Filter::Directory)));

        // Left to the text field: typing, selecting, word motions, and `AltGr` on Windows.
        assert_eq!(key_command(Key::D, none), None);
        assert_eq!(key_command(Key::Home, Modifiers::SHIFT), None);
        assert_eq!(key_command(Key::ArrowLeft, ctrl), None);
        assert_eq!(key_command(Key::E, Modifiers { alt: true, ..ctrl }), None);
    }
}
