//! Decorations of command blocks: status stripes, chips, the pinned header and hover actions.
//!
//! The shell integration tells the terminal where every command starts and ends. This layer shows
//! it:
//!
//! - a stripe along the left edge of a block, colored by exit status, see [`StripeMode`],
//! - chips with the exit status and duration, right-aligned on the row of the command,
//! - a header at the top of the window naming the command when its row is scrolled out of view,
//! - buttons to copy and re-run a command while the pointer is on its row.
//!
//! Everything but the buttons is painted in egui's background order, which takes no pointer
//! input, so the terminal below behaves as if nothing was there. Nothing covers text, with one
//! exception: the pinned header hides the topmost row. It makes way whenever that row matters
//! (search, vi mode, a selection reaching it, full-screen programs). Clicks on the header and the
//! chips do nothing, so text hidden below them is not opened by accident.
//!
//! Prompts that never ran a command are not decorated, and neither is the alternate screen.
//!
//! The key bindings for blocks are here as well, see [`jump_to_prompt`] and [`copy_last_output`].

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, FontId, Galley, Id, LayerId, Order, Painter, Rect, Sense, Stroke, pos2, vec2};
use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Row, RowMark, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point};
use alacritty_terminal::term::blocks::{Block, VisibleBlock};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{ClipboardType, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use claritty_core::kube::Level;
use claritty_core::{BlockId, BlockState, RowKind, ScopeKind, ScopeReason};

use crate::claritty::overlay::links::kube::marks::{Count, Counts};
use crate::claritty::overlay::icons::Icon;
use crate::claritty::overlay::table::source::{sample, sample_key};
use crate::claritty::overlay::theme::mix;
use crate::claritty::overlay::{
    FrameInfo, GridPress, MapMode, OverlayAction, OverlayLayer, PointerState, Theme,
};
use crate::config::UiConfig;
use crate::event::EventProxy;
use crate::input::ActionContext;

/// Most rows between the start of the prompt and the output searched for the command.
const MAX_COMMAND_ROWS: usize = 8;

/// Commands running for less than this show no timer, so quick ones do not flash.
const MIN_ELAPSED: Duration = Duration::from_secs(1);

/// Added to the delay until the timer changes, so the repaint is never a bit too early.
const TICK_MARGIN: Duration = Duration::from_millis(10);

/// How long to confirm that something was copied.
const COPIED_DURATION: Duration = Duration::from_millis(1500);

/// How long the stripe of a command that just finished well takes to go quiet again.
const GLOW_DURATION: Duration = Duration::from_millis(900);

/// Width of the stripe in points, inside the window padding and on top of the first column.
const STRIPE_WIDTH: f32 = 3.;
const NARROW_STRIPE_WIDTH: f32 = 2.;

/// Space between chips, in points.
pub(super) const CHIP_GAP: f32 = 5.;

/// Space between chips and the edge of the window, in points.
const CHIP_MARGIN: f32 = 4.;

/// What the stripes at the left edge look like, `blocks.stripe` in the configuration.
#[derive(ConfigDeserialize, Serialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripeMode {
    /// Thin and dim for successful commands.
    #[default]
    Quiet,
    /// Green and as wide as the others for successful commands.
    Full,
    /// Not there for successful commands.
    Failures,
    /// Like `Quiet`, but only next to the command and not its output.
    Command,
    None,
}

/// `[blocks]` config section.
#[derive(ConfigDeserialize, Serialize, Copy, Clone, Debug, PartialEq, Eq)]
pub struct BlocksConfig {
    /// Decorate command blocks.
    pub enabled: bool,

    /// Stripes at the left edge, colored by exit status.
    pub stripe: StripeMode,

    /// Show exit status and duration on the row of a command.
    pub chips: bool,

    /// Show the command at the top of the window while its row is scrolled out of view.
    pub pinned_header: bool,

    /// Show buttons while the pointer is on the row of a command.
    pub hover_actions: bool,

    /// Show tables in a panel that sorts and filters them.
    pub table: bool,

    /// Have the shell leave a row for the directory, branch and environment when they change.
    pub context_rows: bool,

    /// When to show the map of all commands in the scrollback at the right edge.
    pub map: MapMode,

    /// Columns the map covers, one or two.
    pub map_width: usize,
}

impl Default for BlocksConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            stripe: StripeMode::default(),
            chips: true,
            pinned_header: true,
            hover_actions: true,
            table: true,
            context_rows: true,
            map: MapMode::default(),
            map_width: 1,
        }
    }
}

/// How a command is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Running {
        started_at: Option<SystemTime>,
    },
    /// It started a shell that is still there.
    Scope {
        kind: ScopeKind,
        is_connecting: bool,
        is_production: bool,
        entered_at: SystemTime,
    },
    Finished {
        exit_code: Option<i32>,
        duration: Option<Duration>,
        scope: Option<ScopeSummary>,
    },
}

/// What happened in the shell a command started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScopeSummary {
    reason: ScopeReason,
    commands: u32,
    failures: u32,
}

impl Status {
    /// Status of a block to decorate, `None` when there is nothing to say about it.
    fn of<T>(term: &Term<T>, block: &Block) -> Option<Self> {
        block.command.as_ref()?;
        let scope = block.launched.and_then(|id| term.scope(id));
        match block.state {
            BlockState::Prompt | BlockState::Abandoned => None,
            BlockState::Running => Some(Self::Running { started_at: block.started_at }),
            BlockState::Scope => scope.map(|scope| Self::Scope {
                kind: scope.kind,
                is_connecting: scope.is_connected == Some(false),
                is_production: term.scope_production(scope).is_some(),
                entered_at: scope.entered_at,
            }),
            BlockState::Finished => {
                let summary = scope.and_then(|scope| {
                    let (commands, failures) = (scope.commands, scope.failures);
                    Some(ScopeSummary { reason: scope.end?.reason, commands, failures })
                });
                // A shell exits with the status of its last command, which has its own block.
                let is_ordinary =
                    summary.is_some_and(|scope| scope.commands > 0 && scope.error().is_none());
                let exit_code = block.exit_code.filter(|_| !is_ordinary);
                Some(Self::Finished { exit_code, duration: block.duration, scope: summary })
            },
        }
    }

    fn is_failure(self) -> bool {
        matches!(self, Self::Finished { exit_code: Some(code), .. } if code != 0)
    }

    fn is_finished(self) -> bool {
        matches!(self, Self::Finished { .. })
    }

    fn is_success(self) -> bool {
        matches!(self, Self::Finished { exit_code: Some(0), .. })
    }

    /// Color of the stripe and whether it is a thin one, `None` if there is none.
    fn stripe(self, mode: StripeMode, theme: &Theme) -> Option<(Color32, bool)> {
        match mode {
            StripeMode::None => None,
            StripeMode::Failures if self.is_success() => None,
            StripeMode::Quiet | StripeMode::Command if self.is_success() => {
                Some((theme.quiet_good(), true))
            },
            // Not the scopes of production, which are red.
            StripeMode::Quiet | StripeMode::Command
                if matches!(
                    self,
                    Self::Running { .. } | Self::Scope { is_production: false, .. }
                ) =>
            {
                Some((theme.quiet_running(), true))
            },
            _ => Some((self.color(theme), false)),
        }
    }

    fn color(self, theme: &Theme) -> Color32 {
        match self {
            Self::Running { .. } | Self::Scope { .. } => theme.running,
            Self::Finished { exit_code: Some(0), .. } => theme.green(),
            Self::Finished { exit_code: Some(_), .. } => theme.red(),
            Self::Finished { exit_code: None, .. } => theme.shade(0.3),
        }
    }
}

impl ScopeSummary {
    /// What went wrong with the connection, if something did.
    fn error(self) -> Option<&'static str> {
        match self.reason {
            ScopeReason::Lost => Some("connection lost"),
            ScopeReason::Failed => Some("connection failed"),
            _ => None,
        }
    }

    /// Like ` · 14 commands · 2 failed`.
    fn counts(self) -> String {
        let mut text = match self.commands {
            0 => return String::new(),
            1 => " · 1 command".to_owned(),
            commands => format!(" · {commands} commands"),
        };
        if self.failures > 0 {
            text += &format!(" · {} failed", self.failures);
        }
        text
    }
}

/// Where someone is that is in a scope, and for how long in minutes.
fn scope_text(kind: ScopeKind, is_connecting: bool, elapsed: Duration) -> String {
    let place = match kind {
        _ if is_connecting => "connecting",
        ScopeKind::Shell => "in shell",
        ScopeKind::Nix => "in nix shell",
        ScopeKind::Ssh => "in ssh",
        ScopeKind::Sudo => "in sudo shell",
        ScopeKind::Su => "in su shell",
        ScopeKind::Kube => "in pod",
        ScopeKind::Docker => "in container",
    };
    match elapsed.as_secs() / 60 {
        0 => place.into(),
        minutes @ 1..60 => format!("{place} · {minutes}m"),
        _ => format!("{place} · {}", format_duration(elapsed)),
    }
}

/// A block in the viewport.
#[derive(Debug, Clone, PartialEq)]
struct Decoration {
    id: BlockId,
    status: Status,

    /// First and last viewport line.
    first: usize,
    last: usize,

    /// The block starts on `first`, rather than above the viewport.
    starts: bool,

    command_row: Option<CommandRow>,

    /// What its output adds up to.
    count: Option<Arc<Count>>,
}

impl Decoration {
    /// First and last viewport line with a stripe.
    fn stripe_lines(&self, mode: StripeMode) -> Option<(usize, usize)> {
        match mode {
            StripeMode::Command => self.command_row.as_ref().map(|row| (row.start, row.line)),
            _ => Some((self.first, self.last)),
        }
    }
}

/// The viewport lines showing a command.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CommandRow {
    /// First line of the command, up to `line`.
    start: usize,

    /// Line for the chips, the last one if the command did not fit on a line.
    line: usize,

    /// Columns without text, in order of preference.
    free: [Range<usize>; 2],
}

/// The command whose output is at the top of the viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Header {
    id: BlockId,
    status: Status,
    command: String,
}

/// What there is to show, copied from the terminal.
#[derive(Debug, Default)]
struct View {
    blocks: Vec<Decoration>,
    header: Option<Header>,

    /// A prompt is showing, so there is a place to paste a command.
    at_prompt: bool,

    /// The application wants mouse events.
    mouse_mode: bool,
}

/// Buttons shown while hovering a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Button {
    Table,
    CopyOutput,
    CopyCommand,
    Rerun,
}

impl CommandRow {
    fn contains(&self, line: usize) -> bool {
        (self.start..=self.line).contains(&line)
    }
}

impl Button {
    /// Most important first, which is also the order they are shown in.
    const ALL: [Self; 4] = [Self::Table, Self::CopyOutput, Self::CopyCommand, Self::Rerun];

    fn label(self) -> &'static str {
        match self {
            // It has an icon.
            Self::Table => "",
            Self::CopyOutput => "Copy output",
            Self::CopyCommand => "Copy command",
            Self::Rerun => "Re-run",
        }
    }
}

/// See [`sample_key`].
type TableKey = Option<(usize, usize, bool)>;

#[derive(Debug, Default)]
pub struct BlocksLayer {
    config: BlocksConfig,
    view: View,
    counts: Counts,

    /// Block whose command row the pointer was moved to.
    hovered: Option<BlockId>,

    /// Whether there is a table in the output of a block, and what that depends on.
    table: Option<(BlockId, TableKey, bool)>,

    /// Where the buttons were drawn in the last frame.
    buttons_rect: Option<Rect>,

    /// Button that was clicked, carried out in the next `prepare`, which can read the terminal.
    clicked: Option<(BlockId, Button)>,

    /// Actions `prepare` came up with, emitted by the next `ui`.
    ready: Vec<OverlayAction>,

    /// Block something was copied from, and when.
    copied: Option<(BlockId, Instant)>,

    /// Commands that were running in the last frame.
    running: Vec<BlockId>,
    /// Command that finished well while it was watched, and when.
    finished: Option<(BlockId, Instant)>,

    /// Lines scrolled over the buttons that did not add up to a whole one yet.
    scroll_rest: f32,
    scroll_multiplier: f32,

    /// Pointer in the last frame.
    pointer: Option<egui::Pos2>,
}

impl BlocksLayer {
    pub fn new(config: &UiConfig) -> Self {
        let mut layer = Self::default();
        layer.config_changed(config);
        layer
    }

    /// Confirm that something of a block is on the clipboard now.
    pub fn show_copied(&mut self, id: BlockId) {
        self.copied = Some((id, Instant::now()));
    }

    /// Carry out a click on a button.
    fn run_button<T>(&mut self, term: &Term<T>, id: BlockId, button: Button) {
        let command = || term.block(id)?.command.clone();
        let action = match button {
            Button::Table => Some(OverlayAction::OpenTable(id)),
            Button::CopyOutput => {
                term.block_output_text(id).filter(|text| !text.is_empty()).map(|text| {
                    self.copied = Some((id, Instant::now()));
                    OverlayAction::CopyToClipboard(text)
                })
            },
            Button::CopyCommand => command().map(|command| {
                self.copied = Some((id, Instant::now()));
                OverlayAction::CopyToClipboard(command)
            }),
            Button::Rerun => command().filter(|_| self.view.at_prompt).map(OverlayAction::Paste),
        };
        self.ready.extend(action);
    }

    /// Whether a position is on the buttons of the last frame, and not on something above them.
    fn on_buttons(&self, ctx: &egui::Context, pos: egui::Pos2) -> bool {
        self.buttons_rect.is_some_and(|rect| rect.contains(pos))
            && ctx.layer_id_at(pos).is_none_or(|layer| {
                layer.id == buttons_id() || layer.order == egui::Order::Background
            })
    }

    /// Whether to show the buttons on the hovered command row in this frame.
    fn show_buttons(&self, ctx: &egui::Context, frame: &FrameInfo) -> bool {
        if self.hovered.is_none() || self.view.mouse_mode {
            return false;
        }

        let on_buttons = |pos: Option<egui::Pos2>| pos.is_some_and(|pos| self.on_buttons(ctx, pos));
        let (hover, down, origin) = ctx.input(|input| {
            let pointer = &input.pointer;
            (pointer.hover_pos(), pointer.any_down(), pointer.press_origin())
        });

        // Stay out of the way while the terminal has a button held, to select text.
        if down && !on_buttons(origin) {
            return false;
        }

        // The pointer is not on the grid when it is on the buttons, or outside of the window.
        frame.pointer.is_some() || on_buttons(hover)
    }

    /// Chips of a block, from left to right, which is also from most to least important.
    fn chips(&self, painter: &Painter, look: &Look, status: Status) -> Vec<Chip> {
        let mut chips = Vec::new();
        if !self.config.chips {
            return chips;
        }
        match status {
            Status::Running { started_at } => {
                let elapsed = elapsed(started_at);
                if elapsed >= MIN_ELAPSED {
                    let text = format_elapsed(elapsed);
                    chips.push(look.chip(painter, &text, look.running, look.running_border));
                }
            },
            Status::Scope { kind, is_connecting, is_production, entered_at } => {
                let text = scope_text(kind, is_connecting, elapsed(Some(entered_at)));
                let (color, border) = if is_production {
                    (look.bad, look.bad_border)
                } else {
                    (look.running, look.running_border)
                };
                chips.push(look.chip(painter, &text, color, border));
            },
            Status::Finished { exit_code, duration, scope } => {
                let error = scope.and_then(ScopeSummary::error);
                if let Some(error) = error {
                    chips.push(look.chip(painter, error, look.bad, look.bad_border));
                }
                match exit_code.filter(|_| error.is_none()) {
                    Some(0) => chips.push(look.chip(painter, "ok", look.good, look.border)),
                    Some(code) => {
                        let text = format!("exit {code}");
                        chips.push(look.chip(painter, &text, look.bad, look.bad_border));
                    },
                    None => (),
                }
                if let Some(duration) = duration {
                    let counts = scope.map(ScopeSummary::counts).unwrap_or_default();
                    let text = format_duration(duration) + &counts;
                    chips.push(look.chip(painter, &text, look.dim, look.border));
                }
            },
        }
        chips
    }

    /// Repaint when the timer of a running command changes, if it is one of the `shown` chips.
    fn schedule_tick(&self, ctx: &egui::Context, status: Status, shown: usize) {
        let started_at = match status {
            Status::Running { started_at } => started_at,
            Status::Scope { entered_at, .. } if self.config.chips && shown > 0 => {
                let seconds = elapsed(Some(entered_at)).as_secs() % 60;
                let next_minute = Duration::from_secs(60 - seconds) + TICK_MARGIN;
                ctx.request_repaint_after(next_minute);
                return;
            },
            _ => return,
        };
        let elapsed = elapsed(started_at);
        if self.config.chips && (shown > 0 || elapsed < MIN_ELAPSED) {
            ctx.request_repaint_after(until_next_second(elapsed));
        }
    }

    /// Draw the chips of a command row, and return the space left of them.
    fn draw_row_chips(
        &self,
        painter: &Painter,
        look: &Look,
        frame: &FrameInfo,
        block: &Decoration,
        row: &CommandRow,
    ) -> Rect {
        let mut chips = self.chips(painter, look, block.status);
        if let Some(count) = &block.count {
            let theme = &frame.theme;
            let (color, border) = match count.level {
                Some(Level::Bad) => (look.bad, look.bad_border),
                Some(Level::Warning) => (theme.readable(theme.yellow()), look.border),
                None => (look.dim, look.border),
            };
            chips.insert(0, look.chip(painter, &count.text, color, border));
        }
        let spaces = row.free.clone().map(|columns| {
            let mut rect = frame.span_rect(row.line, columns.start, columns.end);
            rect.max.x = rect.max.x.min(look.right);
            rect
        });
        let place = |chips: &[Chip]| {
            let widths: Vec<_> = chips.iter().map(Chip::width).collect();
            place_chips(&widths, spaces.map(|space| space.width()))
        };
        let (mut space, mut count) = place(&chips);
        // The others are more important, but shorter.
        if block.count.is_some() && count < chips.len() {
            chips.remove(0);
            (space, count) = place(&chips);
        }
        let space = spaces[space];
        let left = draw_chips(painter, look, &chips[..count], space);
        self.schedule_tick(painter.ctx(), block.status, count);
        space.with_max_x(left)
    }

    /// Draw the stripe of a command in the space there is for it.
    fn draw_stripe(
        &self,
        painter: &Painter,
        frame: &FrameInfo,
        id: BlockId,
        status: Status,
        space: Rect,
    ) {
        let Some((color, is_thin)) = status.stripe(self.config.stripe, &frame.theme) else {
            return;
        };
        let rect = if is_thin { thin_stripe(space, frame.pixels_per_point) } else { space };
        // Green for a moment, to tell that it is done.
        let color = match self.glow(id).filter(|_| is_thin) {
            Some(glow) => mix(color, frame.theme.green(), glow),
            None => color,
        };
        painter.rect_filled(rect, 0., color);
    }

    /// How much the stripe of a block glows, from 1 right after its command finished well to 0.
    fn glow(&self, id: BlockId) -> Option<f32> {
        let (_, at) = self.finished.filter(|(finished, _)| *finished == id)?;
        glow_at(at.elapsed())
    }

    /// Notice commands that finished well since the last frame.
    fn watch_running(&mut self) {
        let header = self.view.header.as_ref().map(|header| (header.id, header.status));
        let blocks = || self.view.blocks.iter().map(|block| (block.id, block.status)).chain(header);
        let done = blocks().find(|(id, status)| status.is_success() && self.running.contains(id));
        if let Some((id, _)) = done {
            self.finished = Some((id, Instant::now()));
        }
        let running = blocks()
            .filter(|(_, status)| matches!(status, Status::Running { .. }))
            .map(|(id, _)| id)
            .collect();
        self.running = running;
    }

    fn draw_header(&self, painter: &Painter, look: &Look, frame: &FrameInfo, header: &Header) {
        let theme = &frame.theme;
        let row = frame.span_rect(0, 0, frame.columns);
        // Not behind the status bar, which has no background.
        let status_bar = frame.status_bar.filter(|status_bar| status_bar.max.y <= row.min.y);
        let top = status_bar.map_or(0., |status_bar| status_bar.max.y);
        let bar = frame.screen_rect().with_min_y(top).with_max_y(row.max.y);
        painter.rect_filled(bar, 0., look.raised);
        painter.hline(bar.x_range(), bar.max.y - 0.5, Stroke::new(1., look.border));
        let stripe = look.stripe(frame, 0).with_min_y(top).with_max_y(bar.max.y);
        self.draw_stripe(painter, frame, header.id, header.status, stripe);

        // At least half of the header is for the command.
        let mut space = row.with_max_x(look.right);
        space.min.x = space.min.x.max(look.stripe(frame, 0).max.x + 2.);
        let chips = self.chips(painter, look, header.status);
        let widths: Vec<_> = chips.iter().map(Chip::width).collect();
        let count = fit(&widths, space.width() / 2.);
        space.max.x = draw_chips(painter, look, &chips[..count], space) - CHIP_GAP;
        self.schedule_tick(painter.ctx(), header.status, count);

        let label = TextFormat::simple(look.font.clone(), theme.shade(0.45));
        let command = TextFormat::simple(theme.monospace.clone(), theme.foreground);
        let mut job = LayoutJob::default();
        if frame.columns >= 60 {
            job.append("pinned", 0., label);
        }
        let leading = if job.is_empty() { 0. } else { frame.cell_size().x };
        job.append(&header.command, leading, command);
        job.wrap = TextWrapping {
            max_width: space.width(),
            max_rows: 1,
            break_anywhere: true,
            ..Default::default()
        };
        let galley = painter.layout_job(job);
        let y = row.center().y - galley.size().y / 2.;
        painter.galley(pos2(space.min.x, y), galley, theme.foreground);
    }

    /// Look for a table in the output of the block whose buttons show.
    fn find_table<T>(&mut self, term: &Term<T>) {
        let Some(id) = self.hovered.filter(|_| self.config.table) else {
            self.table = None;
            return;
        };
        // While it prints more, one that was found stays one.
        let known = self.table.take().filter(|(known, ..)| *known == id);
        let key = sample_key(term, id);
        self.table = match known {
            Some((_, old, has_table)) if old == key || has_table && key.is_some() => {
                Some((id, key, has_table))
            },
            _ => Some((id, key, !sample(term, id).is_empty())),
        };
    }

    /// Draw the buttons at the right end of `space`.
    fn draw_buttons(
        &mut self,
        ctx: &egui::Context,
        look: &Look,
        space: Rect,
        id: BlockId,
        status: Status,
    ) {
        let has_table = self.table.is_some_and(|(block, _, has_table)| block == id && has_table);
        let painter = background_painter(ctx);
        let buttons: Vec<_> = Button::ALL
            .into_iter()
            .filter(|button| match button {
                Button::Table => has_table,
                Button::Rerun => status.is_finished() && self.view.at_prompt,
                Button::CopyOutput | Button::CopyCommand => status.is_finished(),
            })
            .map(|button| {
                let mut chip = look.chip(&painter, button.label(), look.text, look.border);
                chip.icon = (button == Button::Table).then_some(Icon::Table);
                (button, chip)
            })
            .collect();
        let widths: Vec<_> = buttons.iter().map(|(_, chip)| chip.width()).collect();
        let count = fit(&widths, space.width());
        if count == 0 {
            return;
        }

        let total = total_width(&widths[..count]);
        let area = Rect::from_min_max(
            pos2(space.max.x - total, space.center().y - look.chip_height / 2.),
            pos2(space.max.x, space.center().y + look.chip_height / 2.),
        );
        self.buttons_rect = Some(area);

        egui::Area::new(buttons_id()).fixed_pos(area.min).constrain(false).fade_in(false).show(
            ctx,
            |ui| {
                ui.allocate_rect(area, Sense::empty());
                let mut x = area.min.x;
                for (button, mut chip) in buttons.into_iter().take(count) {
                    let rect =
                        Rect::from_min_size(pos2(x, area.min.y), vec2(chip.width(), area.height()));
                    x = rect.max.x + CHIP_GAP;

                    // Not focusable, the keyboard stays with the terminal.
                    let widget = Id::unique(("claritty-blocks-button", button.label()));
                    let response = ui
                        .interact(rect, widget, Sense::CLICK)
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.hovered() {
                        chip.color = look.running;
                        chip.border = Some(look.running_border);
                    }
                    chip.draw(ui.painter(), look, rect);
                    if response.clicked() {
                        self.clicked = Some((id, button));
                        ctx.request_repaint();
                    }
                }
            },
        );
    }

    /// Scroll the terminal for wheel events on the buttons, which it does not get.
    fn forward_scrolling(
        &mut self,
        ctx: &egui::Context,
        frame: &FrameInfo,
        actions: &mut Vec<OverlayAction>,
    ) {
        let (events, pointer) =
            ctx.input(|input| (input.events.clone(), input.pointer.latest_pos()));
        let before = std::mem::replace(&mut self.pointer, pointer);

        // The pointer may have left again since the wheel was turned.
        let turned = wheel_over(&events, before, |pos| self.on_buttons(ctx, pos));
        let rest = &mut self.scroll_rest;
        actions.extend(wheel_scroll(&turned, frame, self.scroll_multiplier, rest));
        if !pointer.is_some_and(|pos| self.on_buttons(ctx, pos)) {
            self.scroll_rest = 0.;
        }
    }
}

/// How much a stripe glows some time after its command finished well: all the way for a while,
/// then less and less.
fn glow_at(elapsed: Duration) -> Option<f32> {
    let left = 1. - elapsed.as_secs_f32() / GLOW_DURATION.as_secs_f32();
    (left > 0.).then(|| (left * 1.6).min(1.))
}

/// Wheel events that happened while the pointer was `over` something, starting the frame with it
/// at `pointer`.
pub(super) fn wheel_over(
    events: &[egui::Event],
    mut pointer: Option<egui::Pos2>,
    over: impl Fn(egui::Pos2) -> bool,
) -> Vec<egui::Event> {
    let mut turned = Vec::new();
    for event in events {
        match event {
            egui::Event::PointerMoved(pos) => pointer = Some(*pos),
            egui::Event::PointerGone => pointer = None,
            egui::Event::MouseWheel { .. } if pointer.is_some_and(&over) => {
                turned.push(event.clone());
            },
            _ => (),
        }
    }
    turned
}

/// Scroll the terminal for the wheel events among `events`, which it did not get.
///
/// `rest` keeps what does not add up to a whole line yet.
pub(super) fn wheel_scroll(
    events: &[egui::Event],
    frame: &FrameInfo,
    multiplier: f32,
    rest: &mut f32,
) -> Option<OverlayAction> {
    let lines = events.iter().map(|event| match event {
        egui::Event::MouseWheel { unit, delta, .. } => match unit {
            egui::MouseWheelUnit::Line => delta.y * multiplier,
            egui::MouseWheelUnit::Point => delta.y / frame.cell_size().y,
            egui::MouseWheelUnit::Page => delta.y * frame.screen_lines as f32,
        },
        _ => 0.,
    });
    *rest += lines.sum::<f32>();
    let lines = rest.trunc();
    *rest -= lines;
    (lines != 0.).then_some(OverlayAction::Scroll(Scroll::Delta(lines as i32)))
}

impl OverlayLayer for BlocksLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        self.view.update(terminal, &self.config, frame.search_active);
        if self.config.chips {
            for decoration in self.view.blocks.iter_mut().filter(|row| row.command_row.is_some()) {
                let block = terminal.block(decoration.id);
                decoration.count = block.and_then(|block| self.counts.get(terminal, block));
            }
        }
        self.watch_running();

        if let Some((id, button)) = self.clicked.take() {
            self.run_button(terminal, id, button);
        }

        // Content moving below a resting pointer does not hover anything.
        if let Some(id) = self.hovered {
            let row = self.view.blocks.iter().find(|block| block.id == id);
            let row = row.and_then(|block| block.command_row.as_ref());
            let pointer = frame.pointer;
            if !row.is_some_and(|row| pointer.is_none_or(|point| row.contains(point.line))) {
                self.hovered = None;
            }
        }
        self.find_table(terminal);
    }

    fn visible(&self) -> bool {
        !self.view.blocks.is_empty() || self.view.header.is_some() || !self.ready.is_empty()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        actions.append(&mut self.ready);
        self.forward_scrolling(ctx, frame, actions);

        let look = Look::new(frame);
        let painter = background_painter(ctx);

        let copied = self.copied.filter(|(_, at)| at.elapsed() < COPIED_DURATION);
        if let Some((_, at)) = copied {
            ctx.request_repaint_after(COPIED_DURATION.saturating_sub(at.elapsed()) + TICK_MARGIN);
        }
        self.copied = copied;

        self.finished = self.finished.filter(|(_, at)| at.elapsed() < GLOW_DURATION);
        if self.finished.is_some() {
            ctx.request_repaint();
        }

        let hovered = self.hovered.filter(|_| self.show_buttons(ctx, frame));
        self.buttons_rect = None;

        let blocks = std::mem::take(&mut self.view.blocks);
        for block in &blocks {
            let rows = frame.span_rect(block.first, 0, frame.columns).union(frame.span_rect(
                block.last,
                0,
                frame.columns,
            ));

            let stripe = look.stripe(frame, block.first);
            if block.status.is_failure() {
                let tint = rows.with_min_x(stripe.min.x).with_max_x(frame.screen_rect().max.x);
                painter.rect_filled(tint, 0., look.tint);
            }

            if let Some((first, last)) = block.stripe_lines(self.config.stripe) {
                // Keep stripes of successive blocks apart.
                let gap = if block.starts || first > block.first { 1. } else { 0. };
                let top = frame.span_rect(first, 0, 0).min.y + gap;
                let bottom = frame.span_rect(last, 0, 0).max.y - 1.;
                let stripe = stripe.with_min_y(top).with_max_y(bottom);
                self.draw_stripe(&painter, frame, block.id, block.status, stripe);
            }

            let Some(row) = &block.command_row else { continue };
            let mut space = self.draw_row_chips(&painter, &look, frame, block, row);
            if hovered == Some(block.id) {
                space.max.x -= CHIP_GAP;
                self.draw_buttons(ctx, &look, space, block.id, block.status);
                if let Some(buttons) = self.buttons_rect {
                    space.max.x = buttons.min.x;
                }
            }
            if copied.is_some_and(|(id, _)| id == block.id) {
                space.max.x -= CHIP_GAP;
                let chip = [look.chip(&painter, "copied", look.running, look.border)];
                let count = fit(&[chip[0].width()], space.width());
                draw_chips(&painter, &look, &chip[..count], space);
            }
        }
        self.view.blocks = blocks;

        if let Some(header) = &self.view.header {
            self.draw_header(&painter, &look, frame, header);
        }
    }

    fn on_pointer_change(&mut self, pointer: &PointerState, moved: bool) -> bool {
        // Without a cell the pointer may be on the buttons, `show_buttons` sorts that out.
        let cell = pointer.cell.filter(|_| moved && self.config.hover_actions);
        let Some(cell) = cell else { return false };

        let on_row = |block: &&Decoration| {
            let is_running = matches!(block.status, Status::Running { .. });
            (block.status.is_finished() || is_running && self.config.table)
                && block.command_row.as_ref().is_some_and(|row| row.contains(cell.line))
        };
        let hovered = self.view.blocks.iter().find(on_row).map(|block| block.id);
        std::mem::replace(&mut self.hovered, hovered) != hovered
    }

    fn covers(&self, cell: Point<usize>) -> bool {
        self.view.covers(cell)
    }

    fn on_grid_click(&mut self, click: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        self.view.covers(click.cell)
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.config = config.blocks;
        self.counts.configure(&config.links);
        self.scroll_multiplier = f32::from(config.scrolling.multiplier);
        if !self.config.hover_actions {
            self.hovered = None;
        }
    }
}

impl View {
    /// Whether a cell is below the header, or in the space for chips and buttons.
    ///
    /// That space has no text of its own, but may be part of a name with many blanks in it.
    fn covers(&self, cell: Point<usize>) -> bool {
        let header = self.header.is_some() && cell.line == 0;
        header
            || self
                .blocks
                .iter()
                .filter_map(|block| block.command_row.as_ref())
                .filter(|row| row.line == cell.line)
                .any(|row| row.free.iter().any(|columns| columns.contains(&cell.column.0)))
    }

    /// Copy what is in the viewport out of the terminal.
    fn update<T>(&mut self, term: &Term<T>, config: &BlocksConfig, search_active: bool) {
        self.blocks.clear();
        self.header = None;

        let mode = *term.mode();
        if !config.enabled || mode.contains(TermMode::ALT_SCREEN) {
            return;
        }
        let known = term.blocks();
        self.at_prompt = known.active().is_some_and(|block| block.state == BlockState::Prompt);
        self.mouse_mode = mode.intersects(TermMode::MOUSE_MODE);

        // The terminal shows a position indicator in the top right corner.
        let indicator = search_active || mode.contains(TermMode::VI);

        let top = Line(-(term.grid().display_offset() as i32));
        let bottom = top + term.screen_lines() - 1;
        for visible in term.visible_blocks(top, bottom) {
            // The row with the context is not part of the command, see `ContextLayer`.
            let start = visible.context.map_or(visible.first, |context| {
                if visible.first == context { context + 1 } else { visible.first }
            });
            let first = start.max(top);
            let last = visible.last.min(bottom);
            let Some(block) = term.block(visible.id) else { continue };
            let Some(status) = Status::of(term, block).filter(|_| first <= last) else { continue };
            let command = block.command.as_deref().unwrap_or_default();

            // A row shared with the previous block belongs to this one.
            let first_line = (first - top).0 as usize;
            if let Some(previous) = self.blocks.last_mut()
                && previous.last >= first_line
            {
                if previous.first >= first_line {
                    self.blocks.pop();
                } else {
                    previous.last = first_line - 1;
                }
            }

            let command_row = command_row(term, command, &visible).map(|(start, line, free)| {
                let (start, line) = ((start - top).0 as usize, (line - top).0 as usize);
                let free = if indicator && line == 0 { [0..0, 0..0] } else { free };
                CommandRow { start, line, free }
            });

            if first == top
                && config.pinned_header
                && !indicator
                && shows_header(term, &visible, status)
            {
                let command = header_text(command, term.columns());
                self.header = Some(Header { id: visible.id, status, command });
            }

            let starts = [visible.prompt, visible.output].contains(&Some(first));
            self.blocks.push(Decoration {
                id: visible.id,
                status,
                first: first_line,
                last: (last - top).0 as usize,
                starts,
                command_row,
                count: None,
            });
        }
    }
}

/// Whether the block at the top of the viewport needs a header.
fn shows_header<T>(term: &Term<T>, visible: &VisibleBlock, status: Status) -> bool {
    let top = visible.first;

    // The command is in view, or no output is once the header covers the first row.
    if visible.prompt.is_some() || visible.last <= top {
        return false;
    }

    // The output is in view from its start, wherever the command went. This is how it looks after
    // a program cleared the screen. Also, there must be a way to scroll the first row into view.
    //
    // The marks also tell where the output of a command that printed nothing would start.
    let starts_output =
        |(_, mark): (Line, RowMark)| mark.block == visible.id && mark.kind == RowKind::Output;
    if top <= term.topmost_line() || term.row_marks(top, visible.last + 1).any(starts_output) {
        return false;
    }

    // Programs like `less -X` use the whole screen without switching to the alternate one.
    let interactive = TermMode::APP_CURSOR | TermMode::MOUSE_MODE;
    if !status.is_finished() && term.mode().intersects(interactive) {
        return false;
    }

    // Do not hide what is being selected.
    let selection = term.selection.as_ref().and_then(|selection| selection.to_range(term));
    !selection.is_some_and(|range| range.start.line <= top && range.end.line >= top)
}

/// The part of a command to show in the header, at most `columns` characters.
pub(super) fn header_text(command: &str, columns: usize) -> String {
    let mut lines = command.lines();
    let mut text: String = lines
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(columns)
        .collect();
    if lines.next().is_some() {
        text.push('…');
    }
    text
}

/// Find the first and last row a command was typed on, and the columns without text on the last.
///
/// The last row is the end of the first line, for commands with several.
///
/// Prompts can take several rows, and only the first one is marked.
fn command_row<T>(
    term: &Term<T>,
    command: &str,
    visible: &VisibleBlock,
) -> Option<(Line, Line, [Range<usize>; 2])> {
    let first = visible.prompt.filter(|line| (visible.first..=visible.last).contains(line))?;
    let last = visible.output.map_or(visible.last, |output| (output - 1i32).min(visible.last));
    let last = last.clamp(first, first + (MAX_COMMAND_ROWS - 1));

    let grid = term.grid();
    let lines = || (first.0..=last.0).map(Line);
    let needle = command.lines().next().unwrap_or_default().trim_end();
    let found = lines().rev().find_map(|line| Some((line, find_text(&grid[line], needle)?)));
    let (start_line, mut command_end) = match found {
        Some((line, end)) => (line, Some(end)),
        None => (lines().find(|line| text_end(&grid[*line]) > 0).unwrap_or(first), None),
    };

    // Follow lines the terminal wrapped.
    let mut line = start_line;
    while line < last && grid[line][grid.last_column()].flags.contains(Flags::WRAPLINE) {
        line += 1i32;
        command_end = None;
    }

    // Behind all text, or else between the command and a prompt on the right.
    let row = &grid[line];
    let columns = row.len();
    let end = text_end(row);
    let tail = (end + 1).min(columns)..columns;
    let gap = command_end.filter(|command_end| *command_end < end).map_or(0..0, |start| {
        let next = (start..end).find(|column| is_text(&row[Column(*column)])).unwrap_or(end);
        (start + 1).min(next)..next.saturating_sub(1).max((start + 1).min(next))
    });
    Some((start_line, line, [tail, gap]))
}

/// Column behind `text` on a row, when it is there and followed by a blank or the end of the row.
///
/// The end of the text may be on the next row if the terminal wrapped it.
fn find_text(row: &Row<Cell>, text: &str) -> Option<usize> {
    let columns = row.len();
    if text.is_empty() {
        return None;
    }

    (0..columns).find_map(|start| {
        let mut column = start;
        for c in text.chars() {
            // Skip the second half of wide characters.
            while column < columns && row[Column(column)].flags.contains(Flags::WIDE_CHAR_SPACER) {
                column += 1;
            }
            if column >= columns {
                return row[Column(columns - 1)].flags.contains(Flags::WRAPLINE).then_some(columns);
            }
            if row[Column(column)].c != c {
                return None;
            }
            column += 1;
        }
        if column < columns && row[Column(column)].flags.contains(Flags::WIDE_CHAR_SPACER) {
            column += 1;
        }
        (column >= columns || !is_text(&row[Column(column)])).then_some(column)
    })
}

/// Column behind the last thing visible on a row.
pub(super) fn text_end(row: &Row<Cell>) -> usize {
    (0..row.len()).rev().find(|column| is_text(&row[Column(*column)])).map_or(0, |last| last + 1)
}

/// Whether anything can be seen in a cell.
fn is_text(cell: &Cell) -> bool {
    let visible = Flags::INVERSE
        | Flags::ALL_UNDERLINES
        | Flags::STRIKEOUT
        | Flags::WRAPLINE
        | Flags::WIDE_CHAR_SPACER;
    !matches!(cell.c, ' ' | '\t')
        || cell.bg != Color::Named(NamedColor::Background)
        || cell.flags.intersects(visible)
}

/// Colors and sizes derived from the frame.
pub(super) struct Look {
    /// Right end of the chips.
    pub(super) right: f32,

    pub(super) chip_height: f32,
    pub(super) chip_padding: f32,
    pub(super) font: FontId,

    pub(super) text: Color32,
    pub(super) dim: Color32,
    good: Color32,
    bad: Color32,
    pub(super) running: Color32,

    raised: Color32,
    pub(super) border: Color32,
    bad_border: Color32,
    pub(super) running_border: Color32,
    tint: Color32,
}

impl Look {
    pub(super) fn new(frame: &FrameInfo) -> Self {
        let theme = &frame.theme;
        let screen = frame.screen_rect();
        let grid = frame.grid_rect();
        let cell = frame.cell_size();

        let mut font = theme.monospace.clone();
        font.size *= 0.85;

        Self {
            right: match frame.reserved_columns {
                0 => grid.max.x.min(screen.max.x - CHIP_MARGIN),
                columns => grid.max.x - columns as f32 * cell.x - CHIP_MARGIN,
            },
            chip_height: (cell.y - 2.).max(1.),
            chip_padding: font.size * 0.45,
            font,
            text: theme.shade(0.85),
            dim: theme.dim(),
            good: theme.readable(theme.green()),
            bad: theme.failure,
            running: theme.running,
            raised: theme.surface(0.09),
            border: theme.surface(0.35),
            bad_border: theme.red(),
            running_border: theme.running,
            tint: theme.red().gamma_multiply(0.07),
        }
    }

    /// Horizontal extent of the stripe next to a row, as a rectangle over the whole window.
    pub(super) fn stripe(&self, frame: &FrameInfo, line: usize) -> Rect {
        let (x, width) = stripe_position(frame.span_rect(line, 0, 0).min.x);
        frame.screen_rect().with_min_x(x).with_max_x(x + width)
    }

    pub(super) fn chip(
        &self,
        painter: &Painter,
        text: &str,
        color: Color32,
        border: Color32,
    ) -> Chip {
        let galley =
            painter.layout_no_wrap(text.to_owned(), self.font.clone(), Color32::PLACEHOLDER);
        Chip { galley, icon: None, padding: self.chip_padding, color, border: Some(border) }
    }

    /// Text like the one of the terminal, where a chip could be.
    pub(super) fn plain(&self, painter: &Painter, text: &str, theme: &Theme) -> Chip {
        let font = theme.monospace.clone();
        let galley = painter.layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER);
        let (padding, color) = (self.chip_padding, theme.secondary);
        Chip { galley, icon: None, padding, color, border: None }
    }
}

/// Text in a small box.
pub(super) struct Chip {
    galley: Arc<Galley>,
    /// Shown instead of the text.
    icon: Option<Icon>,
    padding: f32,
    color: Color32,
    /// `None` for text without a box.
    border: Option<Color32>,
}

impl Chip {
    pub(super) fn width(&self) -> f32 {
        let content = match self.icon {
            Some(icon) => icon.size(self.galley.size().y).x,
            None => self.galley.size().x,
        };
        (content + 2. * self.padding).ceil()
    }

    pub(super) fn draw(&self, painter: &Painter, look: &Look, rect: Rect) {
        if let Some(border) = self.border {
            let stroke = Stroke::new(1., border);
            painter.rect(rect, 3., look.raised, stroke, egui::StrokeKind::Inside);
        }
        if let Some(icon) = self.icon {
            let size = icon.size(self.galley.size().y);
            icon.paint(painter, Rect::from_center_size(rect.center(), size), self.color);
            return;
        }
        let pos = rect.center() - self.galley.size() / 2.;
        painter.galley(pos, self.galley.clone(), self.color);
    }
}

fn buttons_id() -> Id {
    Id::unique("claritty-blocks-buttons")
}

/// Painter below all other egui areas, whose shapes do not take pointer input.
pub(super) fn background_painter(ctx: &egui::Context) -> Painter {
    ctx.layer_painter(LayerId::new(Order::Background, Id::unique("claritty-blocks")))
}

/// Draw chips at the right end of `space`, returning the left edge of the first one.
fn draw_chips(painter: &Painter, look: &Look, chips: &[Chip], space: Rect) -> f32 {
    let mut right = space.max.x;
    let mut left = right;
    for chip in chips.iter().rev() {
        left = right - chip.width();
        let y = space.center().y - look.chip_height / 2.;
        let rect = Rect::from_min_size(pos2(left, y), vec2(chip.width(), look.chip_height));
        chip.draw(painter, look, rect);
        right = left - CHIP_GAP;
    }
    left
}

/// Left edge and width of the stripe for a window padding, in points.
pub(super) fn stripe_position(padding: f32) -> (f32, f32) {
    if padding >= STRIPE_WIDTH + 2. {
        // Next to the text.
        (padding - STRIPE_WIDTH - 2., STRIPE_WIDTH)
    } else {
        // Uses the little padding there is and the left edge of the first column.
        (0., NARROW_STRIPE_WIDTH)
    }
}

/// About half as wide as a stripe and in the middle of it, in whole physical pixels.
fn thin_stripe(stripe: Rect, scale: f32) -> Rect {
    let width = (stripe.width() * scale / 2.).round().max(1.);
    let x = (stripe.center().x * scale - width / 2.).floor().max(0.);
    stripe.with_min_x(x / scale).with_max_x((x + width) / scale)
}

/// Width of chips next to each other.
fn total_width(widths: &[f32]) -> f32 {
    widths.iter().sum::<f32>() + CHIP_GAP * widths.len().saturating_sub(1) as f32
}

/// How many chips, most important first, fit next to each other.
fn fit(widths: &[f32], available: f32) -> usize {
    (0..=widths.len()).rev().find(|count| total_width(&widths[..*count]) <= available).unwrap_or(0)
}

/// Choose the space to draw chips in, and how many of them.
///
/// The first space is preferred, unless more chips fit in the second one.
fn place_chips(widths: &[f32], spaces: [f32; 2]) -> (usize, usize) {
    let [first, second] = spaces.map(|space| fit(widths, space));
    if second > first { (1, second) } else { (0, first) }
}

/// Duration of a finished command, in at most six characters or so.
pub(super) fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    let seconds = duration.as_secs();
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / 86400);
    // Cut off rather than rounded, so there is no "60.0s".
    match seconds {
        0 if millis == 0 => "<1ms".into(),
        0 => format!("{millis}ms"),
        1..60 => format!("{seconds}.{}s", millis % 1000 / 100),
        60..3600 => format!("{minutes}m{:02}s", seconds % 60),
        3600..86400 => format!("{hours}h{:02}m", minutes % 60),
        _ => format!("{days}d{:02}h", hours % 24),
    }
}

pub(super) fn elapsed(started_at: Option<SystemTime>) -> Duration {
    started_at.and_then(|start| start.elapsed().ok()).unwrap_or_default()
}

/// Time a command is running for, in whole seconds.
fn format_elapsed(elapsed: Duration) -> String {
    match elapsed.as_secs() {
        seconds @ 0..60 => format!("{seconds}s"),
        _ => format_duration(elapsed),
    }
}

/// Time until the timer of a running command changes.
pub(super) fn until_next_second(elapsed: Duration) -> Duration {
    Duration::from_secs(1) - Duration::from_nanos(elapsed.subsec_nanos().into()) + TICK_MARGIN
}

/// Scroll to the previous or next prompt, seen from the top of the viewport.
pub fn jump_to_prompt<T: EventListener, A: ActionContext<T>>(ctx: &mut A, direction: Direction) {
    let term = ctx.terminal();
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }

    let Some((target, delta)) = prompt_jump(term, direction) else { return };
    scroll_to_prompt(ctx, target, delta);
}

/// Scroll up by `delta` to have the prompt on line `target` at the top, taking the cursor of vi
/// mode there.
pub(super) fn scroll_to_prompt<T: EventListener, A: ActionContext<T>>(
    ctx: &mut A,
    target: Line,
    delta: i32,
) {
    let vi_mode = ctx.terminal().mode().contains(TermMode::VI);
    ctx.scroll(Scroll::Delta(delta));
    if vi_mode {
        ctx.terminal_mut().vi_goto_point(Point::new(target, Column(0)));
        ctx.mark_dirty();
    }
}

/// Line of the prompt to jump to, and how far to scroll up to have it at the top.
fn prompt_jump<T>(term: &Term<T>, direction: Direction) -> Option<(Line, i32)> {
    let offset = term.grid().display_offset() as i32;
    let top = Line(-offset);
    let target = match direction {
        Direction::Left => term.prev_prompt(top)?,
        // Below the last prompt there is only the end of its output.
        Direction::Right => term.next_prompt(top).unwrap_or(term.bottommost_line()),
    };

    Some((target, scroll_delta(target, term.history_size(), offset)))
}

/// How far to scroll up to have a line at the top. Those on the last screen cannot get there.
pub(super) fn scroll_delta(target: Line, history: usize, offset: i32) -> i32 {
    (-target.0).clamp(0, history as i32) - offset
}

/// Copy the output of the last finished command to the clipboard.
///
/// Without any output the clipboard is left alone.
pub fn copy_last_output<T: EventListener, A: ActionContext<T>>(ctx: &mut A) {
    let term = ctx.terminal();
    let Some(id) = term.last_finished_block() else { return };
    let Some(text) = term.block_output_text(id).filter(|text| !text.is_empty()) else { return };

    ctx.clipboard_mut().store(ClipboardType::Clipboard, text);
    if let Some(layer) = ctx.display().overlay.layer_mut::<BlocksLayer>() {
        layer.show_copied(id);
    }
    ctx.mark_dirty();
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    use crate::display::SizeInfo;

    const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";

    fn write(term: &mut Term<VoidListener>, text: &str) {
        Processor::<StdSyncHandler>::new().advance(term, text.as_bytes());
    }

    fn term(columns: usize, lines: usize, text: &str) -> Term<VoidListener> {
        let size = TermSize::new(columns, lines);
        let mut term = Term::new(Config::default(), &size, VoidListener);
        write(&mut term, text);
        term
    }

    /// What a shell sends for a prompt, a command, its output and its exit status.
    fn command(line: &str, output: &str, exit_code: i32) -> String {
        format!(
            "{PROMPT}{line}\r\n\x1b]133;C;cmdline_url={}\x07{output}\x1b]133;D;{exit_code}\x07",
            claritty_core::percent_encode(line.as_bytes()),
        )
    }

    fn view(term: &Term<VoidListener>) -> View {
        let mut view = View::default();
        view.update(term, &BlocksConfig::default(), false);
        view
    }

    fn header(term: &Term<VoidListener>) -> Option<String> {
        view(term).header.map(|header| header.command)
    }

    #[test]
    fn durations() {
        let format = |millis| format_duration(Duration::from_millis(millis));
        assert_eq!(format_duration(Duration::from_micros(900)), "<1ms");
        assert_eq!(format(4), "4ms");
        assert_eq!(format(999), "999ms");
        assert_eq!(format(1000), "1.0s");
        assert_eq!(format(1290), "1.2s");
        assert_eq!(format(48_300), "48.3s");
        assert_eq!(format(59_999), "59.9s");
        assert_eq!(format(60_000), "1m00s");
        assert_eq!(format(123_456), "2m03s");
        assert_eq!(format(3_599_999), "59m59s");
        assert_eq!(format(3_840_000), "1h04m");
        assert_eq!(format(86_400_000 + 7_200_000), "1d02h");
    }

    #[test]
    fn scopes_on_the_command_that_opened_them() {
        let scope = |what: &str| format!("\x1b]133;P;k=scope;{what}\x07");
        let open = "\x1b]133;C;cmdline_url=nix-shell\x07";
        let start = format!("{}{PROMPT}nix-shell\r\n{open}", scope("here=id=r"));
        let enter = scope("enter=id=a&kind=nix&name=ops");
        let inner = scope("here=id=a") + &command("false", "", 1) + &command("true", "", 0);
        let mut term = term(40, 20, &(start + &enter));
        let status = view(&term).blocks[0].status;
        let Status::Scope { kind, is_connecting: false, .. } = status else {
            panic!("{status:?}");
        };
        assert_eq!(scope_text(kind, false, Duration::from_secs(59)), "in nix shell");
        assert_eq!(scope_text(kind, false, Duration::from_secs(750)), "in nix shell · 12m");
        assert_eq!(scope_text(ScopeKind::Ssh, true, Duration::ZERO), "connecting");

        write(&mut term, &inner);
        write(&mut term, &scope("exit=id=a&status=1&reason=exit"));
        write(&mut term, "\x1b]133;D;1\x07");
        let view = view(&term);
        assert_eq!(view.blocks.len(), 3);
        let Status::Finished { exit_code: None, scope: Some(summary), .. } = view.blocks[0].status
        else {
            panic!("{:?}", view.blocks[0]);
        };
        assert_eq!(
            (summary.error(), summary.counts().as_str()),
            (None, " · 2 commands · 1 failed")
        );
        let lost = ScopeSummary { reason: ScopeReason::Lost, commands: 1, failures: 0 };
        assert_eq!(
            (lost.error(), lost.counts().as_str()),
            (Some("connection lost"), " · 1 command")
        );
    }

    #[test]
    fn elapsed_time_ticks_once_per_second() {
        assert_eq!(format_elapsed(Duration::from_millis(1999)), "1s");
        assert_eq!(format_elapsed(Duration::from_secs(59)), "59s");
        assert_eq!(format_elapsed(Duration::from_secs(61)), "1m01s");

        let elapsed = Duration::from_millis(12_300);
        let next = elapsed + until_next_second(elapsed);
        assert_eq!(next, Duration::from_secs(13) + TICK_MARGIN);
        assert_eq!(until_next_second(Duration::ZERO), Duration::from_secs(1) + TICK_MARGIN);
    }

    #[test]
    fn wheel_counts_where_it_was_turned() {
        let moved = |x: f32| egui::Event::PointerMoved(egui::pos2(x, 0.));
        let wheel = |y: f32| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0., y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        let over = |pos: egui::Pos2| pos.x >= 10.;
        let at = |x: f32| Some(egui::pos2(x, 0.));

        // Gone again before the frame.
        let events = [wheel(1.), moved(10.), wheel(2.), wheel(3.), moved(0.), wheel(4.)];
        assert_eq!(wheel_over(&events, at(0.), over), [wheel(2.), wheel(3.)]);
        assert_eq!(wheel_over(&events, at(10.), over), [wheel(1.), wheel(2.), wheel(3.)]);
        assert_eq!(wheel_over(&[wheel(1.)], None, over), []);
        assert_eq!(wheel_over(&[egui::Event::PointerGone, wheel(1.)], at(10.), over), []);
    }

    #[test]
    fn wheel_on_the_buttons_counts_after_leaving_them() {
        let size = SizeInfo::new(416., 212., 10., 20., 8., 6., false);
        let frame = FrameInfo::new(&size, 1., 0, Theme::default());
        let mut layer = BlocksLayer::new(&UiConfig::default());
        layer.scroll_multiplier = 3.;
        layer.buttons_rect = Some(Rect::from_min_max(pos2(100., 0.), pos2(200., 20.)));

        let ctx = egui::Context::default();
        let mut run = |events: Vec<egui::Event>| {
            let mut actions = Vec::new();
            let input = egui::RawInput { events, ..Default::default() };
            let mut output = ctx.run_pass(input, |ctx| {
                layer.forward_scrolling(ctx, &frame, &mut actions);
            });
            output.textures_delta.clear();
            actions
        };
        let moved = |x: f32| egui::Event::PointerMoved(pos2(x, 10.));
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0., 1.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };

        // All within one frame, then with the pointer there from the frame before.
        let actions = run(vec![moved(150.), wheel.clone(), wheel.clone(), moved(300.)]);
        assert!(matches!(actions[..], [OverlayAction::Scroll(Scroll::Delta(6))]));
        assert!(run(vec![wheel.clone()]).is_empty());
        assert!(run(vec![moved(150.)]).is_empty());
        let actions = run(vec![wheel, moved(300.)]);
        assert!(matches!(actions[..], [OverlayAction::Scroll(Scroll::Delta(3))]));
    }

    #[test]
    fn chips_are_dropped_from_the_end() {
        let widths = [40., 30., 50.];
        let all = 120. + 2. * CHIP_GAP;
        assert_eq!(fit(&widths, all), 3);
        assert_eq!(fit(&widths, all - 1.), 2);
        assert_eq!(fit(&widths, 41.), 1);
        assert_eq!(fit(&widths, 39.), 0);
        assert_eq!(fit(&widths, -5.), 0);
        assert_eq!(fit(&[], 0.), 0);
    }

    #[test]
    fn chips_prefer_the_right_edge() {
        let widths = [40., 30.];
        assert_eq!(place_chips(&widths, [100., 100.]), (0, 2));
        assert_eq!(place_chips(&widths, [50., 100.]), (1, 2));
        assert_eq!(place_chips(&widths, [50., 50.]), (0, 1));
        assert_eq!(place_chips(&widths, [0., 0.]), (0, 0));
    }

    #[test]
    fn stripe_fits_the_padding() {
        for padding in [0., 2., 4., 5., 8., 20.] {
            let (x, width) = stripe_position(padding);
            assert!(x >= 0.);
            if padding >= 5. {
                assert!(x + width < padding);
            } else {
                assert_eq!((x, width), (0., 2.));
            }
        }
    }

    #[test]
    fn thin_stripes_are_whole_pixels() {
        for (scale, padding, expected) in [
            (1., 8., (3., 5.)),
            (1., 0., (0., 1.)),
            (2., 8., (7., 10.)),
            (2., 0., (1., 3.)),
            (0.5, 0., (0., 1.)),
        ] {
            let (x, width) = stripe_position(padding);
            let full = Rect::from_min_max(pos2(x, 1.), pos2(x + width, 9.));
            let thin = thin_stripe(full, scale);
            assert_eq!((thin.min.x * scale, thin.max.x * scale), expected, "{scale} {padding}");
            assert_eq!(thin.y_range(), full.y_range());
        }
    }

    #[test]
    fn stripes_glow_once() {
        assert_eq!(glow_at(Duration::ZERO), Some(1.));
        assert_eq!(glow_at(GLOW_DURATION / 4), Some(1.));
        let late = glow_at(GLOW_DURATION * 9 / 10).unwrap();
        assert!((0.1..0.2).contains(&late), "{late}");
        assert_eq!(glow_at(GLOW_DURATION), None);

        let mut layer = BlocksLayer::default();
        let block = |id, status| Decoration {
            id: BlockId(id),
            status,
            first: 0,
            last: 0,
            starts: true,
            command_row: None,
            count: None,
        };
        let finished = |exit_code| Status::Finished { exit_code, duration: None, scope: None };
        let running = Status::Running { started_at: None };

        // Finished before anyone looked.
        layer.view.blocks = vec![block(1, finished(Some(0)))];
        layer.watch_running();
        assert_eq!(layer.glow(BlockId(1)), None);

        layer.view.blocks.push(block(2, running));
        layer.watch_running();
        assert_eq!(layer.glow(BlockId(2)), None);
        layer.view.blocks[1].status = finished(Some(0));
        layer.watch_running();
        assert_eq!(layer.glow(BlockId(2)), Some(1.));
        assert_eq!(layer.glow(BlockId(1)), None);

        // Not for failures.
        layer.view.blocks.push(block(3, running));
        layer.watch_running();
        layer.view.blocks[2].status = finished(Some(1));
        layer.watch_running();
        assert_eq!(layer.glow(BlockId(3)), None);
    }

    #[test]
    fn stripes_by_mode() {
        let finished = |exit_code| Status::Finished { exit_code, duration: None, scope: None };
        let theme = Theme::default();
        let full = |color| Some((color, false));
        let quiet = Some((theme.quiet_good(), true));
        for (mode, success) in [
            (StripeMode::Quiet, quiet),
            (StripeMode::Full, full(theme.green())),
            (StripeMode::Failures, None),
            (StripeMode::Command, quiet),
        ] {
            let stripe = |status: Status| status.stripe(mode, &theme);
            assert_eq!(stripe(finished(Some(0))), success, "{mode:?}");
            assert_eq!(stripe(finished(Some(2))), full(theme.red()), "{mode:?}");
            assert_eq!(stripe(finished(None)), full(theme.shade(0.3)), "{mode:?}");
            let running = match mode {
                StripeMode::Quiet | StripeMode::Command => Some((theme.quiet_running(), true)),
                _ => full(theme.running),
            };
            assert_eq!(stripe(Status::Running { started_at: None }), running, "{mode:?}");
        }
        assert_eq!(finished(Some(2)).stripe(StripeMode::None, &theme), None);

        let view = view(&term(40, 10, &command("ls", "a\r\nb\r\n", 0)));
        assert_eq!(view.blocks[0].stripe_lines(StripeMode::Quiet), Some((0, 2)));
        assert_eq!(view.blocks[0].stripe_lines(StripeMode::Command), Some((0, 0)));
        let output = Decoration { command_row: None, ..view.blocks[0].clone() };
        assert_eq!(output.stripe_lines(StripeMode::Command), None);
    }

    #[test]
    fn stripes_follow_the_configuration() {
        let mut layer = BlocksLayer::new(&UiConfig::default());
        assert_eq!(layer.config.stripe, StripeMode::Quiet);
        layer.config_changed(&toml::from_str("blocks.stripe = 'Failures'").unwrap());
        assert_eq!(layer.config.stripe, StripeMode::Failures);
    }

    #[test]
    fn blocks_by_status() {
        let text = command("true", "", 0)
            + &command("false", "", 3)
            + PROMPT
            + "\r\n\x1b]133;D\x07"
            + PROMPT
            + "sleep 9\r\n\x1b]133;C\x07working";
        let view = view(&term(40, 10, &text));

        let lines: Vec<_> = view.blocks.iter().map(|block| (block.first, block.last)).collect();
        // The empty command line on row 2 is not decorated.
        assert_eq!(lines, [(0, 0), (1, 1), (3, 4)]);
        assert!(!view.blocks[0].status.is_failure());
        assert!(view.blocks[1].status.is_failure());
        assert!(matches!(view.blocks[2].status, Status::Running { started_at: Some(_) }));
        assert!(view.blocks.iter().all(|block| block.starts));
        assert_eq!(view.header, None);
        assert!(!view.at_prompt);
    }

    #[test]
    fn nothing_on_the_alternate_screen_or_when_disabled() {
        let mut term = term(40, 10, &command("ls", "a\r\n", 0));
        assert_eq!(view(&term).blocks.len(), 1);

        let mut disabled = View::default();
        let config = BlocksConfig { enabled: false, ..Default::default() };
        disabled.update(&term, &config, false);
        assert!(disabled.blocks.is_empty());

        write(&mut term, "\x1b[?1049h");
        assert!(view(&term).blocks.is_empty());
    }

    #[test]
    fn row_shared_by_two_blocks_is_decorated_once() {
        let text = command("printf a", "a\r\nb", 0) + &command("ls", "", 0) + PROMPT;
        let view = view(&term(40, 10, &text));
        let lines: Vec<_> = view.blocks.iter().map(|block| (block.first, block.last)).collect();
        assert_eq!(lines, [(0, 1), (2, 2)]);
    }

    #[test]
    fn free_columns_are_behind_the_text() {
        let view = view(&term(20, 5, &command("echo hi", "hi\r\n", 0)));
        let row = view.blocks[0].command_row.as_ref().unwrap();
        // "$ echo hi" is 9 columns, plus one of space.
        assert_eq!((row.line, row.free[0].clone()), (0, 10..20));
        assert!(row.free[1].is_empty());
    }

    #[test]
    fn free_columns_in_front_of_a_right_prompt() {
        let text = format!(
            "{PROMPT}\x1b[17G12:0\x1b[3Gls\r\n\x1b]133;C;cmdline_url=ls\x07\x1b]133;D;0\x07"
        );
        let view = view(&term(20, 5, &text));
        let row = view.blocks[0].command_row.as_ref().unwrap();
        assert!(row.free[0].is_empty());
        assert_eq!(row.free[1], 5..15);
    }

    #[test]
    fn chips_go_to_the_end_of_a_wrapped_command() {
        let view = view(&term(10, 5, &command("echo 1234567890", "", 0)));
        let row = view.blocks[0].command_row.as_ref().unwrap();
        assert_eq!((row.start, row.line, row.free[0].clone()), (0, 1, 8..10));
        assert!(row.contains(0) && row.contains(1) && !row.contains(2));
    }

    #[test]
    fn command_is_found_below_a_tall_prompt() {
        let text = "\x1b]133;A\x07\r\n~/tools main\r\n> \x1b]133;B\x07ls\r\n\
                    \x1b]133;C;cmdline_url=ls\x07a\r\n\x1b]133;D;0\x07";
        let row = view(&term(20, 8, text)).blocks[0].command_row.clone().unwrap();
        assert_eq!((row.line, row.free[0].clone()), (2, 5..20));

        // When the command cannot be found, use the first row with something on it.
        let text = text.replace("cmdline_url=ls", "cmdline_url=other");
        let row = view(&term(20, 8, &text)).blocks[0].command_row.clone().unwrap();
        assert_eq!(row.line, 1);
    }

    #[test]
    fn wide_characters_are_matched() {
        let view = view(&term(20, 5, &command("echo 日本", "", 0)));
        let row = view.blocks[0].command_row.as_ref().unwrap();
        assert_eq!(row.free[0], 12..20);
    }

    #[test]
    fn header_while_only_output_is_in_view() {
        let output = "x\r\n".repeat(20);
        let mut term = term(20, 10, &command("make all", &output, 0));
        assert_eq!(header(&term).as_deref(), Some("make all"));

        // The row of the command itself.
        term.scroll_display(Scroll::Top);
        assert_eq!(header(&term), None);
        // All of the output is in view.
        term.scroll_display(Scroll::Delta(-1));
        assert_eq!(header(&term), None);
        term.scroll_display(Scroll::Delta(-1));
        assert_eq!(header(&term).as_deref(), Some("make all"));
    }

    #[test]
    fn header_needs_output_below_it() {
        let text = command("a", "1\r\n2\r\n3\r\n", 0) + &command("b", "4\r\n", 0) + PROMPT;
        let mut term = term(20, 4, &text);
        // Rows: "$ a", "1", "2" in the history, then "3", "$ b", "4", "$ ".
        assert_eq!(term.history_size(), 3);
        term.scroll_display(Scroll::Delta(1));
        assert_eq!(header(&term).as_deref(), Some("a"));
        // Only "3" is left, which the header would cover.
        term.scroll_display(Scroll::Bottom);
        assert_eq!(header(&term), None);
    }

    #[test]
    fn header_does_not_cover_the_command_of_a_silent_block() {
        // Rows: "$ : 456789", "0123456789", "0123", then the next prompt.
        let text = command(": 45678901234567890123", "", 0) + PROMPT + "\r\n1\r\n2";
        let term = term(10, 5, &text);
        assert_eq!(term.history_size(), 1);
        assert_eq!((view(&term).blocks[0].first, view(&term).blocks[0].last), (0, 1));
        assert_eq!(header(&term), None);
    }

    #[test]
    fn header_does_not_cover_a_cleared_screen() {
        // Like `clear` in xterm: the history is gone as well.
        let mut term = term(20, 10, &command("clear; ls", "\x1b[H\x1b[2J\x1b[3Ja\r\nb\r\n", 0));
        write(&mut term, PROMPT);
        assert_eq!(view(&term).blocks.len(), 1);
        assert_eq!(header(&term), None);
    }

    #[test]
    fn header_does_not_cover_the_top_of_the_history() {
        let output = "x\r\n".repeat(10_050);
        let mut term = term(20, 10, &command("yes", &output, 0));
        assert!(header(&term).is_some());
        term.scroll_display(Scroll::Top);
        assert_eq!(header(&term), None);
    }

    #[test]
    fn header_makes_way() {
        let output = "x\r\n".repeat(20);
        let mut term = term(20, 10, &command("make", &output, 0));
        assert!(header(&term).is_some());

        let mut searching = View::default();
        searching.update(&term, &BlocksConfig::default(), true);
        assert_eq!(searching.header, None);

        let mut selection =
            Selection::new(SelectionType::Lines, Point::new(Line(3), Column(0)), Direction::Left);
        term.selection = Some(selection.clone());
        assert!(header(&term).is_some());
        selection.update(Point::new(Line(0), Column(0)), Direction::Left);
        term.selection = Some(selection);
        assert_eq!(header(&term), None);
        term.selection = None;

        term.toggle_vi_mode();
        assert_eq!(header(&term), None);
    }

    #[test]
    fn no_header_on_top_of_interactive_programs() {
        let text = format!("{PROMPT}less x\r\n\x1b]133;C;cmdline_url=less\x07");
        let mut term = term(20, 5, &(text + &"x\r\n".repeat(9)));
        assert!(header(&term).is_some());
        write(&mut term, "\x1b[?1h");
        assert_eq!(header(&term), None);
    }

    #[test]
    fn header_shows_the_first_line() {
        assert_eq!(header_text("for i in 1 2\ndo\ndone", 80), "for i in 1 2…");
        assert_eq!(header_text("a\tb", 80), "a b");
        assert_eq!(header_text("abcdef", 3), "abc");
        assert_eq!(header_text("", 3), "");
    }

    #[test]
    fn jumping_between_prompts() {
        let output = "x\r\n".repeat(6);
        let text = command("a", &output, 0)
            + &command("b", &output, 0)
            + PROMPT
            + "\r\n\x1b]133;D\x07"
            + &command("c", &output, 0)
            + PROMPT;
        let mut term = term(20, 5, &text);
        // 7 rows for each command, one abandoned prompt, and the prompt.
        assert_eq!(term.history_size(), 23 - 5);

        let mut visited = Vec::new();
        for direction in [Direction::Left; 4].into_iter().chain([Direction::Right; 4]) {
            if let Some((_, delta)) = prompt_jump(&term, direction) {
                term.scroll_display(Scroll::Delta(delta));
            }
            visited.push(18 - term.grid().display_offset());
        }
        // Rows from the start of the history: "a" at 0, "b" at 7 and "c" at 15.
        assert_eq!(visited, [15, 7, 0, 0, 7, 15, 18, 18]);
    }

    #[test]
    fn jumping_to_context_rows() {
        let output = "x\r\n".repeat(6);
        let context = "\x1b]133;P;k=c\x07\r\n";
        let text = command("a", &output, 0) + context + &command("b", &output, 0) + PROMPT;
        let mut term = term(20, 5, &text);
        // The context row is row 7, above the prompt of "b".
        let history = term.history_size() as i32;
        let target = Line(7 - history);
        assert_eq!(prompt_jump(&term, Direction::Left), Some((target, history - 7)));
        term.scroll_display(Scroll::Top);
        assert_eq!(prompt_jump(&term, Direction::Right), Some((target, -7)));
    }

    #[test]
    fn layer_follows_the_pointer() {
        let term = term(40, 10, &(command("a", "x\r\n", 0) + PROMPT));
        let mut layer = BlocksLayer::new(&UiConfig::default());
        layer.view.update(&term, &layer.config, false);

        let state = |cell| PointerState { cell, ..Default::default() };
        let on = |line| state(Some(Point::new(line, Column(0))));
        assert!(!layer.on_pointer_change(&on(1), true));
        assert!(layer.on_pointer_change(&on(0), true));
        assert!(!layer.on_pointer_change(&on(0), true));
        // On the buttons.
        assert!(!layer.on_pointer_change(&state(None), true));
        assert_eq!(layer.hovered, Some(layer.view.blocks[0].id));
        assert!(layer.on_pointer_change(&on(5), true));
        assert_eq!(layer.hovered, None);
        // Pressing a modifier key is not a reason to show buttons.
        assert!(!layer.on_pointer_change(&on(0), false));
        assert_eq!(layer.hovered, None);
    }

    #[test]
    fn covered_cells() {
        let covers = |view: &View, line, column| view.covers(Point::new(line, Column(column)));

        // "$ a b" is 5 columns, the chips start one after that.
        let shown = view(&term(20, 10, &(command("a b", "x\r\n", 0) + PROMPT)));
        assert!(!covers(&shown, 0, 0) && !covers(&shown, 0, 4));
        assert!(covers(&shown, 0, 6) && covers(&shown, 0, 19));
        assert!(!covers(&shown, 1, 6) && !covers(&shown, 2, 6));

        let output = "x\r\n".repeat(20);
        let mut term = term(20, 10, &command("make", &output, 0));
        let pinned = view(&term);
        assert!(pinned.header.is_some());
        assert!(covers(&pinned, 0, 0) && covers(&pinned, 0, 19) && !covers(&pinned, 1, 0));

        // The header made way.
        term.toggle_vi_mode();
        assert!(!covers(&view(&term), 0, 0));
    }

    #[test]
    fn buttons_act_on_their_block() {
        let mut term = term(40, 10, &(command("a b", "x\r\ny\r\n", 0) + PROMPT));
        let mut layer = BlocksLayer::new(&UiConfig::default());
        layer.view.update(&term, &layer.config, false);
        let id = layer.view.blocks[0].id;

        for button in Button::ALL {
            layer.run_button(&term, id, button);
        }
        assert!(matches!(&layer.ready[..], [
            OverlayAction::OpenTable(_),
                OverlayAction::CopyToClipboard(output),
            OverlayAction::CopyToClipboard(command),
            OverlayAction::Paste(paste),
        ] if output == "x\ny" && command == "a b" && paste == "a b"));

        // Nothing is typed into a running program.
        layer.ready.clear();
        write(&mut term, "cat\r\n\x1b]133;C\x07");
        layer.view.update(&term, &layer.config, false);
        layer.run_button(&term, id, Button::Rerun);
        assert!(layer.ready.is_empty());
    }

    #[test]
    fn tables_have_a_button() {
        let has_table = |layer: &BlocksLayer| layer.table.is_some_and(|(.., has_table)| has_table);
        let mut term = term(40, 20, PROMPT);
        write(&mut term, "x\r\n\x1b]133;C;cmdline_url=x\x07NAME   AGE\r\nweb    5d\r\n");
        let id = term.blocks().active().unwrap().id;
        let mut layer = BlocksLayer { hovered: Some(id), ..BlocksLayer::default() };
        layer.find_table(&term);
        assert!(!has_table(&layer));

        // It is one from the second row on, and nothing that follows changes that.
        write(&mut term, "db     2h\r\n");
        layer.find_table(&term);
        assert!(has_table(&layer));
        write(&mut term, "and\r\nthat\r\nwas\r\nall\r\n\x1b]133;D;0\x07");
        layer.find_table(&term);
        assert!(has_table(&layer));

        layer.run_button(&term, id, Button::Table);
        assert!(matches!(layer.ready[..], [OverlayAction::OpenTable(block)] if block == id));

        layer.config.table = false;
        layer.find_table(&term);
        assert!(!has_table(&layer));
        layer.config.table = true;
        layer.hovered = None;
        layer.find_table(&term);
        assert!(layer.table.is_none());
    }
}
