//! Map of all commands in the scrollback, in a narrow gutter at the right edge.
//!
//! Every command is a mark, placed and sized like its rows in the scrollback and colored by how it
//! ended. A frame shows which part is on the screen. Clicking a mark scrolls to its command,
//! dragging scrolls like a scroll bar does, and a card names the command under the pointer.
//!
//! The gutter is in the space for [indented rows](crate::claritty::row_offsets), or on top of the
//! last column without that, so the terminal is not resized when it shows. Unlike the decorations of
//! blocks it takes the pointer: nothing done there reaches the terminal. Layers registered later
//! keep clear of it, see [`OverlayLayer::reserved_columns`].
//!
//! # When it shows
//!
//! Only on the primary screen, with something in the history and at least one command. With
//! [`MapMode::Auto`] also only
//!
//! - while scrolled up,
//! - for [`LINGER`] after scrolling, after a jump between failed commands, or after a command
//!   failed whose row is not in view,
//! - while the pointer is used on it. A pointer that just rests where the map appears does not
//!   count, nor does one left there while typing.
//!
//! One frame scheduled for the end of that time hides it, there is no animation.
//!
//! # Cost
//!
//! While hidden the layer compares a few numbers per frame. While visible it checks whether the
//! blocks changed ([`Term::block_layout`], a few microseconds), and only then collects them again
//! ([`Term::block_extents`]) and works out the marks. With thousands of blocks that takes a
//! millisecond or two, so it does not happen for every frame while something is printed, see
//! [`PAUSE_FACTOR`]. The time each takes is logged at the trace level.

use std::ops::Range;
use std::time::{Duration, Instant, SystemTime};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, Id, LayerId, Order, PointerButton, Rect, Sense, Shape, pos2, vec2};
use log::{Level, log_enabled, trace};
use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Direction, Line, Point};
use alacritty_terminal::term::block_extents::{BlockExtent, BlockLayout};
use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{BlockId, BlockState};

use crate::claritty::overlay::blocks::{
    format_duration, header_text, scroll_delta, scroll_to_prompt, wheel_over, wheel_scroll,
};
use crate::claritty::overlay::links::{self, format_age};
use crate::claritty::overlay::{
    BlocksConfig, FrameInfo, GridPress, OverlayAction, OverlayLayer, Theme,
};
use crate::claritty::row_offsets::RowOffsets;
use crate::config::UiConfig;
use crate::event::EventProxy;
use crate::input::ActionContext;

/// How long the map stays after what made it show.
const LINGER: Duration = Duration::from_millis(1500);

/// Smallest height of a mark, and of the frame around what is on the screen, in points.
const MIN_MARK: f32 = 3.;
const MIN_FRAME: f32 = 8.;

/// Smallest height of a mark with rounded corners, in points.
const MIN_ROUNDED: f32 = 6.;

/// Marks are made again only after this many times as long as making them took, to stay below two
/// percent of the time while a lot is printed.
const PAUSE_FACTOR: u32 = 50;

/// Narrowest terminal with a map, in columns.
const MIN_COLUMNS: usize = 8;

/// Longest command shown in the card, in characters and in rows.
const MAX_COMMAND: usize = 160;
const MAX_COMMAND_ROWS: usize = 2;

/// Widest text of the card, in cells of its font.
const MAX_CARD_WIDTH: f32 = 64.;

/// Space between the border of the card and its text, and between the card and the map.
const CARD_PADDING: egui::Vec2 = vec2(14., 7.);
const CARD_DISTANCE: f32 = 5.;

/// When the map shows, `blocks.map` in the configuration.
#[derive(ConfigDeserialize, Serialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapMode {
    /// While scrolled up, and shortly after something happened that it is useful for.
    #[default]
    Auto,
    /// Whenever there is a history to scroll through.
    Always,
    Never,
}

/// How a command ended. Where there is no room for all marks the greatest of them wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Unknown,
    Good,
    Running,
    Failed,
}

impl Kind {
    /// `None` for the prompt that is showing, where nothing happened yet.
    fn of(extent: &BlockExtent) -> Option<Self> {
        match (extent.state, extent.exit_code) {
            (BlockState::Prompt, _) => None,
            (BlockState::Running | BlockState::Scope, _) => Some(Self::Running),
            (BlockState::Finished, Some(0)) => Some(Self::Good),
            (BlockState::Finished, Some(_)) => Some(Self::Failed),
            (BlockState::Finished, None) | (BlockState::Abandoned, _) => Some(Self::Unknown),
        }
    }

    fn color(self, theme: &Theme) -> Color32 {
        match self {
            Self::Unknown => theme.shade(0.45).gamma_multiply(0.6),
            Self::Good => theme.green().gamma_multiply(0.65),
            Self::Running => theme.running.gamma_multiply(0.95),
            Self::Failed => theme.red().gamma_multiply(0.95),
        }
    }
}

/// Mapping between rows of the scrollback and the height of the map. All in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Track {
    height: usize,
    /// Smallest height of a mark.
    min_mark: usize,
    /// Rows in the history and on the screen.
    rows: usize,
}

impl Track {
    /// Where the mark for some rows goes.
    fn span(&self, first: usize, last: usize) -> Range<usize> {
        let position = |row: usize| row.min(self.rows) * self.height / self.rows.max(1);
        let (top, mut bottom) = (position(first), position(last + 1));
        // Leave a gap to the next mark if there is enough left.
        if bottom - top > self.min_mark {
            bottom -= 1;
        }
        let bottom = bottom.max(top + self.min_mark).min(self.height);
        top.min(bottom.saturating_sub(self.min_mark))..bottom
    }
}

/// The part of the scrollback on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Viewport {
    history: usize,
    screen: usize,
    offset: usize,
}

impl Viewport {
    /// Where the frame around what is on the screen goes, on a map of some height.
    ///
    /// With a frame larger than the screen would be, its position still covers all of the map.
    fn frame(&self, height: f32, min: f32) -> Range<f32> {
        let size = self.size(height, min);
        let above = self.history.saturating_sub(self.offset) as f32;
        let top = above / self.history.max(1) as f32 * (height - size);
        top..top + size
    }

    fn size(&self, height: f32, min: f32) -> f32 {
        let rows = (self.history + self.screen).max(1) as f32;
        (self.screen as f32 / rows * height).max(min).min(height)
    }

    /// How far to scroll up to have the top of the frame at some height.
    fn scroll_to(&self, top: f32, height: f32, min: f32) -> i32 {
        let space = height - self.size(height, min);
        let above = if space > 0. { (top / space).clamp(0., 1.) } else { 1. };
        let above = (above * self.history as f32).round() as i32;
        self.history as i32 - above - self.offset as i32
    }
}

/// Marks of all commands.
#[derive(Debug, Default)]
struct Map {
    extents: Vec<BlockExtent>,

    /// What is at each pixel from top to bottom: the kind, and the index of the block.
    pixels: Vec<Option<(Kind, usize)>>,

    /// Successive pixels of the same kind.
    marks: Vec<(Range<usize>, Kind)>,
}

impl Map {
    /// Work out the marks of `self.extents`.
    fn layout(&mut self, track: Track, top: Line) {
        self.pixels.clear();
        self.pixels.resize(track.height, None);
        for (index, extent) in self.extents.iter().enumerate() {
            let Some(kind) = Kind::of(extent) else { continue };
            for pixel in &mut self.pixels[Self::span(track, top, extent)] {
                if pixel.is_none_or(|(other, _)| other <= kind) {
                    *pixel = Some((kind, index));
                }
            }
        }

        self.marks.clear();
        let mut start = 0;
        for pixels in self.pixels.chunk_by(|a, b| a.map(|a| a.0) == b.map(|b| b.0)) {
            let end = start + pixels.len();
            if let Some((kind, _)) = pixels[0] {
                self.marks.push((start..end, kind));
            }
            start = end;
        }
    }

    fn span(track: Track, top: Line, extent: &BlockExtent) -> Range<usize> {
        let row = |line: Line| (line - top).0.max(0) as usize;
        track.span(row(extent.first), row(extent.last))
    }

    /// The block whose mark is at some height, or next to it if there is none.
    fn hit(&self, y: f32, reach: usize) -> Option<usize> {
        if y < 0. || y >= self.pixels.len() as f32 {
            return None;
        }
        let y = y as usize;
        let at = |y: usize| self.pixels.get(y).copied().flatten().map(|(_, index)| index);
        at(y).or_else(|| {
            (1..=reach).find_map(|distance| {
                y.checked_sub(distance).and_then(at).or_else(|| at(y + distance))
            })
        })
    }

    /// Number of other commands whose marks start at the same pixel, and how many of them failed.
    fn neighbors(&self, index: usize, track: Track, top: Line) -> (usize, usize) {
        let start = |extent| Self::span(track, top, extent).start;
        let place = start(&self.extents[index]);
        let others = self.extents.iter().enumerate().filter(|(other, _)| *other != index);
        others
            .filter(|(_, extent)| start(extent) == place)
            .filter_map(|(_, extent)| Kind::of(extent))
            .filter(|kind| *kind != Kind::Unknown)
            .fold((0, 0), |(all, failed), kind| {
                (all + 1, failed + usize::from(kind == Kind::Failed))
            })
    }
}

/// Where the map is in the window, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Gutter {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Gutter {
    /// The last columns before the padding, and some of that. `skip` rows at the top are left free.
    fn new(frame: &FrameInfo, columns: usize, skip: usize) -> Self {
        let grid = frame.padding_x + frame.columns as f32 * frame.cell_width;
        let right = grid + frame.reserved_width;
        let x = (right - columns as f32 * frame.cell_width).round();
        // Much padding would only make it wide.
        let padding = (frame.width - right).clamp(0., frame.cell_width);
        let y = (frame.padding_y + skip as f32 * frame.cell_height).round();
        let rows = frame.screen_lines.saturating_sub(skip);
        let height = (rows as f32 * frame.cell_height).floor();
        Self { x, y, width: (right + padding).floor() - x, height }
    }
}

/// What the card says about a command.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Details {
    id: BlockId,
    command: Option<String>,
    state: BlockState,
    exit_code: Option<i32>,
    started_at: Option<SystemTime>,
    duration: Option<Duration>,
}

impl Details {
    fn new(block: &Block) -> Self {
        Self {
            id: block.id,
            command: block.command.as_deref().map(|command| header_text(command, MAX_COMMAND)),
            state: block.state,
            exit_code: block.exit_code,
            started_at: block.started_at,
            duration: block.duration,
        }
    }

    fn command(&self) -> &str {
        self.command.as_deref().filter(|command| !command.is_empty()).unwrap_or("no command")
    }

    fn status(&self) -> String {
        match (self.state, self.exit_code) {
            (BlockState::Running, _) => "running".into(),
            (BlockState::Scope, _) => "open".into(),
            (_, Some(0)) => "ok".into(),
            (_, Some(code)) => format!("exit {code}"),
            (BlockState::Finished, None) => "finished".into(),
            _ => "not run".into(),
        }
    }

    /// What follows the status.
    fn facts(&self, now: SystemTime, (more, failed): (usize, usize)) -> String {
        let mut facts = String::new();
        if let Some(duration) = self.duration {
            facts += &format!(" · {}", format_duration(duration));
        }
        if let Some(started_at) = self.started_at {
            let since = now.duration_since(started_at).unwrap_or_default();
            let ago = since.saturating_sub(self.duration.unwrap_or_default());
            facts += &format!(" · {}", format_age(ago));
        }
        if more != 0 {
            facts += &format!(" · {more} more here");
            if failed != 0 {
                facts += &format!(", {failed} failed");
            }
        }
        facts
    }
}

#[derive(Default)]
pub struct MapLayer {
    config: BlocksConfig,
    multiplier: f32,

    /// Shown in this frame, and in the last one that was drawn.
    shown: bool,
    drawn: bool,

    viewport: Viewport,
    /// Rows at the top that are left free.
    skip: usize,
    /// Which cells are below the map: those that reach further to the right than `free`, in pixels
    /// from the start of the grid.
    row_offsets: RowOffsets,
    free: f32,
    cell_width: f32,
    /// How many of them are in a row that is not indented.
    covered_columns: usize,

    map: Map,
    /// What `map` was made from.
    source: Option<(BlockLayout, Track)>,
    /// When to look at the blocks again.
    next_update: Option<Instant>,
    /// The map is not up to date, because it is too early for that.
    outdated: bool,

    /// Scroll position of the primary screen in the last frame.
    offset: Option<usize>,
    /// Last command that finished, as of the last frame.
    finished: Option<BlockId>,
    /// Shown at least until then.
    until: Option<Instant>,
    /// The pointer was moved to the map and is still there.
    engaged: bool,
    /// Pointer in the last frame that was drawn.
    pointer: Option<egui::Pos2>,
    /// Distance from the pointer to the top of the frame while dragging it.
    grab: Option<f32>,

    /// Block under the pointer, looked up in the next `prepare`.
    hovered: Option<BlockId>,
    details: Option<Details>,

    /// Lines scrolled that did not add up to a whole one yet.
    scroll_rest: f32,
}

impl MapLayer {
    pub fn new(config: &UiConfig) -> Self {
        let mut layer = Self::default();
        layer.config_changed(config);
        layer
    }

    /// Show the map for a moment.
    pub fn flash(&mut self) {
        self.until = Some(Instant::now() + LINGER);
    }

    fn columns(&self) -> usize {
        self.config.map_width.clamp(1, 2)
    }

    /// Look at the terminal before a frame is drawn.
    fn update<T>(&mut self, term: &Term<T>, frame: &FrameInfo) {
        self.shown = false;
        self.details = None;
        if !self.config.enabled || self.config.map == MapMode::Never {
            return;
        }

        let failed = self.failed_out_of_view(term);
        if term.mode().contains(TermMode::ALT_SCREEN) {
            // Coming back is not scrolling.
            (self.offset, self.until, self.engaged) = (None, None, false);
            return;
        }

        let offset = term.grid().display_offset();
        if failed || self.offset.is_some_and(|old| old != offset) {
            self.flash();
        }
        self.offset = Some(offset);

        let wanted = match self.config.map {
            MapMode::Always => true,
            _ => {
                offset != 0
                    || self.engaged
                    || self.until.is_some_and(|until| Instant::now() < until)
            },
        };
        let history = term.history_size();
        if !wanted || history == 0 || frame.columns < MIN_COLUMNS || term.blocks().is_empty() {
            return;
        }

        self.viewport = Viewport { history, screen: term.screen_lines(), offset };
        // The terminal shows a position indicator in the top right corner.
        let indicator = frame.search_active || term.mode().contains(TermMode::VI);
        self.skip = usize::from(indicator);

        let gutter = Gutter::new(frame, self.columns(), self.skip);
        self.row_offsets.clone_from(&frame.row_offsets);
        self.free = gutter.x - frame.padding_x;
        self.cell_width = frame.cell_width;
        let free_columns = (self.free / self.cell_width).floor() as usize;
        self.covered_columns = frame.columns.saturating_sub(free_columns);
        let min_mark = ((MIN_MARK * frame.pixels_per_point).round() as usize).max(1);
        let track =
            Track { height: gutter.height as usize, min_mark, rows: history + term.screen_lines() };
        if track.height <= min_mark {
            return;
        }
        self.update_map(term, track);

        self.shown = !self.map.marks.is_empty();
        self.details = self.hovered.and_then(|id| term.block(id)).map(Details::new);
    }

    fn update_map<T>(&mut self, term: &Term<T>, track: Track) {
        let layout = term.block_layout();
        self.outdated = false;
        if let Some((old, on)) = &self.source {
            if *old == layout && *on == track {
                return;
            }
            // Clicks need the exact rows, and so does a map of another size.
            let same_size = on.height == track.height && on.min_mark == track.min_mark;
            let early = self.next_update.is_some_and(|next| Instant::now() < next);
            if same_size && early && !self.engaged {
                self.outdated = true;
                return;
            }
        }

        let start = Instant::now();
        term.block_extents(&mut self.map.extents);
        let collected = start.elapsed();
        self.map.layout(track, term.topmost_line());
        self.source = Some((layout, track));
        let total = start.elapsed();
        self.next_update = Some(start + total * PAUSE_FACTOR);
        if log_enabled!(Level::Trace) {
            let (blocks, rows, marks) = (self.map.extents.len(), track.rows, self.map.marks.len());
            trace!(
                "Block map: {blocks} blocks in {rows} rows as {marks} marks, collected in {} us, \
                 {} us in total",
                collected.as_micros(),
                total.as_micros()
            );
        }
    }

    /// Whether the last command to finish since the last frame failed out of view.
    ///
    /// That is if its row is, which has the chip saying so.
    fn failed_out_of_view<T>(&mut self, term: &Term<T>) -> bool {
        let finished = term.last_finished_block();
        let old = std::mem::replace(&mut self.finished, finished);
        if finished == old {
            return false;
        }
        let new = term.blocks().iter().rev().take_while(|block| Some(block.id) > old);
        let failed = new.into_iter().find(|block| block.exit_code.is_some_and(|code| code != 0));
        let failed = failed.map(|block| block.continues.unwrap_or(block.id));
        let lines = failed.and_then(|id| term.block_lines(id));
        lines.is_some_and(|lines| {
            let line = lines.prompt.unwrap_or(lines.start);
            let top = Line(-(term.grid().display_offset() as i32));
            line < top || line >= top + term.screen_lines()
        })
    }

    /// The pointer or the keyboard is used for something else now.
    fn disengage(&mut self) {
        if std::mem::take(&mut self.engaged) {
            self.flash();
        }
        self.hovered = None;
    }

    /// Scroll to the command of a mark, or to a place without any.
    fn click(&self, y: f32, height: f32, reach: usize, min_frame: f32) -> i32 {
        let Viewport { history, offset, .. } = self.viewport;
        match self.map.hit(y, reach) {
            Some(index) => {
                let extent = &self.map.extents[index];
                scroll_delta(extent.top(), history, offset as i32)
            },
            None => {
                let size = self.viewport.size(height, min_frame);
                self.viewport.scroll_to(y - size / 2., height, min_frame)
            },
        }
    }

    /// Everything that does not depend on the pointer, as one shape. Usually all of it changes or
    /// nothing, so there is just one rectangle for the compositor.
    fn shape(&self, frame: &FrameInfo, gutter: Gutter) -> Shape {
        let theme = &frame.theme;
        let ppp = frame.pixels_per_point;
        let Gutter { x, y, width, height } = gutter;
        let line = ppp.round().max(1.);
        let fill = |x: f32, y: f32, width: f32, height: f32, color: Color32| {
            Shape::rect_filled(frame.px_rect(x, y, width, height), 0., color)
        };

        let mut shapes = vec![
            fill(x, y, width, height, theme.surface(0.1).gamma_multiply(0.6)),
            fill(x, y, line, height, theme.surface(0.35).gamma_multiply(0.8)),
        ];

        // Towards the edge of the window, to leave most of the text free.
        let mark_width = (width * 0.42).round();
        let mark_x = x + width - mark_width - (2. * ppp).round().min(width * 0.15).round();
        for (pixels, kind) in &self.map.marks {
            let rect =
                frame.px_rect(mark_x, y + pixels.start as f32, mark_width, pixels.len() as f32);
            let radius = if rect.height() >= MIN_ROUNDED { 1.5 } else { 0. };
            shapes.push(Shape::rect_filled(rect, radius, kind.color(theme)));
        }
        let view = self.viewport.frame(height, MIN_FRAME * ppp);
        let (top, bottom) = (y + view.start.round(), y + view.end.round());
        shapes.push(fill(x, top, width, bottom - top, theme.foreground.gamma_multiply(0.16)));
        for edge in [top, bottom - line] {
            shapes.push(fill(x, edge, width, line, theme.dim()));
        }
        Shape::Vec(shapes)
    }

    /// Draw the card beside the mark at `center`. It does not take the pointer.
    fn draw_card(ctx: &egui::Context, frame: &FrameInfo, details: &Details, facts: &str, at: Rect) {
        let theme = &frame.theme;
        let mut font = theme.monospace.clone();
        font.size *= links::SMALL;
        let mut screen = frame.screen_rect();
        // The status bar has its own row, above or below the grid.
        match frame.status_bar {
            Some(bar) if bar.min.y <= screen.min.y => screen.min.y = bar.max.y,
            Some(bar) => screen.max.y = bar.min.y,
            None => (),
        }
        let space = at.left() - CARD_DISTANCE - links::MARGIN - 2. * CARD_PADDING.x;
        let max_width = (MAX_CARD_WIDTH * frame.cell_size().x * links::SMALL).min(space);
        if max_width <= frame.cell_size().x {
            return;
        }

        let format = |color| TextFormat { font_id: font.clone(), color, ..Default::default() };
        let layout = |mut job: LayoutJob, max_rows| {
            job.wrap =
                TextWrapping { max_width, max_rows, break_anywhere: true, ..Default::default() };
            ctx.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let command = details.command().to_owned();
        let known = details.command.is_some();
        let color = if known { theme.foreground } else { theme.dim() };
        let command = layout(LayoutJob::single_section(command, format(color)), MAX_COMMAND_ROWS);
        let status_color = match (details.state, details.exit_code) {
            (BlockState::Running | BlockState::Scope, _) => theme.running,
            (_, Some(0)) => theme.readable(theme.green()),
            (_, Some(_)) => theme.failure,
            _ => theme.dim(),
        };
        let mut job = LayoutJob::default();
        job.append(&details.status(), 0., format(status_color));
        job.append(facts, 0., format(theme.dim()));
        let facts = layout(job, 2);

        let width = command.size().x.max(facts.size().x);
        let height = command.size().y + facts.size().y;
        let size = (vec2(width, height) + 2. * CARD_PADDING).ceil();
        let y = (at.center().y - size.y / 2.)
            .min(screen.bottom() - links::MARGIN - size.y)
            .max(screen.top() + links::MARGIN);
        let rect = Rect::from_min_size(
            pos2((at.left() - CARD_DISTANCE - size.x).round(), y.round()),
            size,
        );

        let layer = LayerId::new(Order::Tooltip, Id::unique("claritty-map-card"));
        let painter = ctx.layer_painter(layer).with_clip_rect(screen);
        links::paint_frame(&painter, rect, theme);
        let text = rect.min + CARD_PADDING;
        let below = text + vec2(0., command.size().y);
        painter.galley(text, command, theme.foreground);
        painter.galley(below, facts, theme.foreground);
    }
}

impl OverlayLayer for MapLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        let start = log_enabled!(Level::Trace).then(Instant::now);
        self.update(terminal, frame);
        if let Some(start) = start.filter(|_| self.shown) {
            trace!("Block map: prepared in {} us", start.elapsed().as_micros());
        }
        if !self.shown {
            (self.drawn, self.grab, self.hovered) = (false, None, None);
            self.engaged = false;
        }
    }

    fn visible(&self) -> bool {
        self.shown
    }

    fn wake_after(&self) -> Option<Duration> {
        if !self.shown {
            return None;
        }
        let hides = self.config.map == MapMode::Auto && !self.engaged && self.viewport.offset == 0;
        let hide = self.until.filter(|_| hides);
        let update = self.next_update.filter(|_| self.outdated);
        let next = hide.into_iter().chain(update).min()?;
        Some(next.saturating_duration_since(Instant::now()))
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let ppp = frame.pixels_per_point;
        let gutter = Gutter::new(frame, self.columns(), self.skip);
        let rect = frame.px_rect(gutter.x, gutter.y, gutter.width, gutter.height);
        let min_frame = MIN_FRAME * ppp;
        let reach = (2. * ppp).round() as usize;
        let to_map = |pos: egui::Pos2| pos.y * ppp - gutter.y;

        let area = Id::unique("claritty-map");
        let response = egui::Area::new(area)
            .fixed_pos(rect.min)
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.allocate_rect(rect, Sense::empty());
                // Not focusable, the keyboard stays with the terminal.
                ui.interact(rect, Id::unique("claritty-map-gutter"), Sense::CLICK | Sense::DRAG)
            })
            .inner;

        let held = response.is_pointer_button_down_on();
        let over = held || response.hovered();
        // Not `delta`, which is zero for a pointer coming from outside of the window.
        let pointer = ctx.input(|input| input.pointer.latest_pos());
        let before = std::mem::replace(&mut self.pointer, pointer);
        let used = held || before != pointer;
        let was_drawn = self.drawn;
        if !over {
            self.disengage();
        } else if used && self.drawn {
            self.engaged = true;
        }
        self.drawn = true;

        // Scroll. The next frame shows the result.
        let mut delta = 0;
        if response.dragged_by(PointerButton::Primary) {
            let (origin, pos) =
                ctx.input(|input| (input.pointer.press_origin(), input.pointer.interact_pos()));
            if let Some((origin, pos)) = origin.zip(pos) {
                let view = self.viewport.frame(gutter.height, min_frame);
                let grab = *self.grab.get_or_insert_with(|| {
                    let origin = to_map(origin);
                    // What was not pressed on the frame has the frame jump there.
                    if view.contains(&origin) {
                        origin - view.start
                    } else {
                        (view.end - view.start) / 2.
                    }
                });
                delta = self.viewport.scroll_to(to_map(pos) - grab, gutter.height, min_frame);
            }
        } else {
            self.grab = None;
            if let Some(pos) = response.interact_pointer_pos().filter(|_| response.clicked()) {
                delta = self.click(to_map(pos), gutter.height, reach, min_frame);
            }
        }
        if delta != 0 {
            actions.push(OverlayAction::Scroll(Scroll::Delta(delta)));
        }
        // The pointer may have left again since the wheel was turned, and the terminal did not get
        // those events.
        let events = ctx.input(|input| input.events.clone());
        let turned = wheel_over(&events, before.filter(|_| was_drawn), |pos| {
            rect.contains(pos) && ctx.layer_id_at(pos) == Some(response.layer_id)
        });
        let rest = &mut self.scroll_rest;
        actions.extend(wheel_scroll(&turned, frame, self.multiplier, rest));
        if !response.hovered() {
            *rest = 0.;
        }

        // The mark under the pointer.
        let hover = response.hover_pos().filter(|_| self.engaged && self.grab.is_none());
        let hit = hover.and_then(|pos| self.map.hit(to_map(pos), reach));
        let id = hit.map(|index| self.map.extents[index].id);
        if self.hovered != id {
            self.hovered = id;
            if id.is_some() {
                // To look it up.
                ctx.request_repaint();
            }
        }
        let source = self.source.as_ref().map(|(_, track)| *track);
        let top = Line(-(self.viewport.history as i32));
        let span = hit.zip(source).map(|(index, track)| {
            (Map::span(track, top, &self.map.extents[index]), self.map.neighbors(index, track, top))
        });
        if hit.is_some() {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let painter = ctx.layer_painter(response.layer_id);
        painter.add(self.shape(frame, gutter));
        if let Some((pixels, _)) = &span {
            let y = gutter.y + pixels.start as f32;
            let mark = frame.px_rect(gutter.x, y, gutter.width, pixels.len() as f32);
            painter.rect_filled(mark, 0., frame.theme.foreground.gamma_multiply(0.3));
        }

        let details = self.details.as_ref().filter(|details| Some(details.id) == id);
        if let Some((details, (pixels, others))) = details.zip(span) {
            let y = gutter.y + pixels.start as f32;
            let at = frame.px_rect(gutter.x, y, gutter.width, pixels.len() as f32);
            let facts = details.facts(SystemTime::now(), others);
            Self::draw_card(ctx, frame, details, &facts, at);
        }
    }

    fn covers(&self, cell: Point<usize>) -> bool {
        self.shown
            && cell.line >= self.skip
            && f32::from(self.row_offsets.get(cell.line))
                + (cell.column.0 + 1) as f32 * self.cell_width
                > self.free
    }

    fn reserved_columns(&self) -> usize {
        if self.shown { self.covered_columns } else { 0 }
    }

    /// Before the first frame with the map egui does not know that it is there.
    fn on_grid_press(&mut self, press: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        self.covers(press.cell)
    }

    fn on_terminal_input(&mut self) -> bool {
        let engaged = self.engaged;
        self.disengage();
        engaged
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.config = config.blocks;
        self.multiplier = f32::from(config.scrolling.multiplier);
    }
}

/// Scroll to the previous or next command that failed, seen from the top of the viewport.
pub fn jump_to_failed<T: EventListener, A: ActionContext<T>>(ctx: &mut A, direction: Direction) {
    let term = ctx.terminal();
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }

    let jump = failed_jump(term, direction);
    if let Some(map) = ctx.display().overlay.layer_mut::<MapLayer>() {
        map.flash();
    }
    if let Some((target, delta)) = jump {
        scroll_to_prompt(ctx, target, delta);
    }
    ctx.mark_dirty();
}

/// Line of the failed command to jump to, and how far to scroll up to have it at the top.
fn failed_jump<T>(term: &Term<T>, direction: Direction) -> Option<(Line, i32)> {
    let mut extents = Vec::new();
    term.block_extents(&mut extents);
    let offset = term.grid().display_offset() as i32;
    let top = Line(-offset);
    let mut failed = extents
        .iter()
        .filter(|extent| Kind::of(extent) == Some(Kind::Failed))
        // What it printed after a scope was left is no other command.
        .filter(|extent| term.block(extent.id).is_none_or(|block| block.continues.is_none()))
        .map(BlockExtent::top);
    let target = match direction {
        Direction::Left => failed.rfind(|line| *line < top)?,
        Direction::Right => failed.find(|line| *line > top)?,
    };
    Some((target, scroll_delta(target, term.history_size(), offset)))
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Column;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    use crate::claritty::overlay::BarPosition;
    use crate::display::SizeInfo;

    const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";

    fn extent(id: u64, first: i32, last: i32, exit_code: i32) -> BlockExtent {
        BlockExtent {
            id: BlockId(id),
            state: BlockState::Finished,
            exit_code: Some(exit_code),
            first: Line(first),
            context: None,
            prompt: Some(Line(first)),
            last: Line(last),
        }
    }

    fn map(extents: Vec<BlockExtent>, track: Track) -> Map {
        let mut map = Map { extents, ..Default::default() };
        map.layout(track, Line(0));
        map
    }

    fn track(height: usize, rows: usize) -> Track {
        Track { height, min_mark: 3, rows }
    }

    fn write(term: &mut Term<VoidListener>, text: &str) {
        Processor::<StdSyncHandler>::new().advance(term, text.as_bytes());
    }

    fn command(rows: usize, exit_code: i32) -> String {
        let output = "x\r\n".repeat(rows);
        format!("{PROMPT}x\r\n\x1b]133;C;cmdline_url=x\x07{output}\x1b]133;D;{exit_code}\x07")
    }

    fn term(text: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(40, 10), VoidListener);
        write(&mut term, text);
        term
    }

    fn frame(term: &Term<VoidListener>) -> FrameInfo {
        let size = SizeInfo::new(416., 212., 10., 20., 8., 6., false);
        FrameInfo::new(&size, 1., term.grid().display_offset(), Theme::default())
    }

    fn layer(map: MapMode) -> MapLayer {
        let mut layer = MapLayer::new(&UiConfig::default());
        layer.config.map = map;
        layer
    }

    #[test]
    fn marks_are_proportional() {
        let track = track(100, 200);
        assert_eq!(track.span(0, 199), 0..99);
        assert_eq!(track.span(20, 59), 10..29);
        // The smallest height, also at the end.
        assert_eq!(track.span(20, 20), 10..13);
        assert_eq!(track.span(199, 199), 97..100);
        // Rows that are gone by now.
        assert_eq!(track.span(500, 600), 97..100);
        // Every row has a place, also in large scrollbacks.
        let large = Track { height: 4000, min_mark: 6, rows: 10_000_000 };
        assert_eq!(large.span(9_999_999, 9_999_999), 3994..4000);
    }

    #[test]
    fn marks_do_not_exceed_a_tiny_map() {
        for height in 4..10 {
            let track = track(height, 1000);
            for row in 0..1000 {
                let span = track.span(row, row + 5);
                assert!(span.end <= height && span.len() == 3, "{span:?}");
            }
        }
    }

    #[test]
    fn marks_are_kept_apart() {
        let map = map(vec![extent(0, 0, 49, 0), extent(1, 50, 99, 0)], track(100, 100));
        assert_eq!(map.marks, [(0..49, Kind::Good), (50..99, Kind::Good)]);
    }

    #[test]
    fn failures_win() {
        // All of them share a pixel or two. The order does not matter.
        for failed in 0..5 {
            let code = |id| i32::from(id == failed);
            let extents = (0..5).map(|id| extent(id, id as i32, id as i32, code(id))).collect();
            let map = map(extents, track(100, 1000));
            assert_eq!(map.marks, [(0..3, Kind::Failed)]);
            assert_eq!(map.hit(0., 0), Some(failed as usize));
            assert_eq!(map.neighbors(failed as usize, track(100, 1000), Line(0)), (4, 0));
        }
    }

    #[test]
    fn single_failure_among_thousands() {
        let code = |id| i32::from(id == 5000);
        let extents = (0..10_000).map(|id| extent(id, id as i32, id as i32, code(id))).collect();
        let map = map(extents, track(500, 10_000));
        assert_eq!(
            map.marks,
            [(0..250, Kind::Good), (250..253, Kind::Failed), (253..500, Kind::Good)]
        );
    }

    #[test]
    fn kinds() {
        let with =
            |state, exit_code| Kind::of(&BlockExtent { state, exit_code, ..extent(0, 0, 0, 0) });
        assert_eq!(with(BlockState::Prompt, None), None);
        assert_eq!(with(BlockState::Running, None), Some(Kind::Running));
        assert_eq!(with(BlockState::Abandoned, None), Some(Kind::Unknown));
        assert_eq!(with(BlockState::Finished, None), Some(Kind::Unknown));
        assert_eq!(with(BlockState::Finished, Some(130)), Some(Kind::Failed));
        assert!(Kind::Failed > Kind::Running && Kind::Running > Kind::Good);
        assert!(Kind::Good > Kind::Unknown);
    }

    #[test]
    fn hits() {
        let map = map(vec![extent(0, 10, 19, 0), extent(1, 30, 39, 1)], track(100, 100));
        assert_eq!(map.hit(10., 0), Some(0));
        assert_eq!(map.hit(18.9, 0), Some(0));
        assert_eq!(map.hit(25., 2), None);
        assert_eq!(map.hit(28., 2), Some(1));
        assert_eq!(map.hit(20., 2), Some(0));
        assert_eq!(map.hit(-1., 2), None);
        assert_eq!(map.hit(100., 2), None);
    }

    #[test]
    fn frame_around_the_screen() {
        let view = |offset| Viewport { history: 80, screen: 20, offset };
        assert_eq!(view(0).frame(200., 8.), 160. ..200.);
        assert_eq!(view(80).frame(200., 8.), 0. ..40.);
        assert_eq!(view(40).frame(200., 8.), 80. ..120.);

        // Enlarged it still reaches both ends.
        let view = |offset| Viewport { history: 99_970, screen: 30, offset };
        assert_eq!(view(0).frame(500., 8.), 492. ..500.);
        assert_eq!(view(99_970).frame(500., 8.), 0. ..8.);
    }

    #[test]
    fn dragging_the_frame() {
        for (history, height) in [(80, 200.), (9000, 200.), (30, 2000.)] {
            for offset in [0, 1, 17, history / 2, history] {
                let view = Viewport { history, screen: 20, offset };
                // Holding it still does nothing.
                let top = view.frame(height, 8.).start;
                assert_eq!(view.scroll_to(top, height, 8.), 0);
                // Both ends can be reached, and nothing behind them.
                assert_eq!(view.scroll_to(-50., height, 8.), (history - offset) as i32);
                assert_eq!(view.scroll_to(1e6, height, 8.), -(offset as i32));
            }
        }
    }

    #[test]
    fn covers_the_last_columns_and_the_padding() {
        let term = term("");
        let mut frame = frame(&term);
        let gutter = Gutter::new(&frame, 1, 0);
        assert_eq!(gutter, Gutter { x: 398., y: 6., width: 18., height: 200. });
        assert_eq!(Gutter::new(&frame, 2, 1), Gutter { x: 388., y: 26., width: 28., height: 180. });
        // In the space for indented rows.
        frame.reserved_width = 30.;
        frame.width = 446.;
        assert_eq!(Gutter::new(&frame, 1, 0), Gutter { x: 428., y: 6., width: 18., height: 200. });
        frame.reserved_width = 0.;
        // At most a column of padding.
        frame.width = 500.;
        assert_eq!(Gutter::new(&frame, 1, 0).width, 20.);
    }

    #[test]
    fn keeps_clear_of_the_status_bar() {
        for position in [BarPosition::Top, BarPosition::Bottom] {
            let mut size = SizeInfo::new(416., 212., 10., 20., 8., 6., false);
            size.reserve_status_bar(position);
            let frame = FrameInfo::new(&size, 1., 0, Theme::default());
            let gutter = Gutter::new(&frame, 1, 0);
            let rect = frame.px_rect(gutter.x, gutter.y, gutter.width, gutter.height);
            assert_eq!(gutter.height, 180.);
            assert_eq!(rect.y_range(), frame.grid_rect().y_range());
            assert!(!frame.status_bar.unwrap().shrink(0.5).intersects(rect));
        }
    }

    #[test]
    fn automatic_visibility() {
        let mut term = term(&(command(3, 0).repeat(9) + PROMPT));
        let mut layer = layer(MapMode::Auto);
        let shown = |layer: &mut MapLayer, term: &Term<VoidListener>| {
            layer.update(term, &frame(term));
            layer.shown
        };
        assert!(!shown(&mut layer, &term));
        assert_eq!(layer.wake_after(), None);

        // While scrolled up, without having to look again.
        term.scroll_display(Scroll::Delta(5));
        assert!(shown(&mut layer, &term));
        assert_eq!(layer.wake_after(), None);
        layer.until = None;
        assert!(shown(&mut layer, &term));

        // For a moment after that.
        term.scroll_display(Scroll::Bottom);
        assert!(shown(&mut layer, &term));
        assert!(layer.wake_after().is_some_and(|wake| wake <= LINGER));
        // With the pointer on it for as long as that takes.
        layer.engaged = true;
        layer.until = Some(Instant::now());
        assert!(shown(&mut layer, &term));
        assert_eq!(layer.wake_after(), None);
        assert!(layer.on_terminal_input());
        assert!(!layer.on_terminal_input());
        assert!(shown(&mut layer, &term) && layer.wake_after().is_some());
        layer.until = Some(Instant::now());
        assert!(!shown(&mut layer, &term));
        assert_eq!(layer.wake_after(), None);

        // The alternate screen, and coming back from it.
        term.scroll_display(Scroll::Delta(5));
        write(&mut term, "\x1b[?1049h");
        assert!(!shown(&mut layer, &term));
        term.scroll_display(Scroll::Bottom);
        write(&mut term, "\x1b[?1049l");
        term.scroll_display(Scroll::Bottom);
        assert!(!shown(&mut layer, &term));
    }

    #[test]
    fn failing_out_of_view_shows_the_map() {
        let mut term = term(&command(3, 0).repeat(9));
        let mut layer = layer(MapMode::Auto);
        let shown = |layer: &mut MapLayer, term: &Term<VoidListener>| {
            layer.until = None;
            layer.update(term, &frame(term));
            layer.shown
        };
        assert!(!shown(&mut layer, &term));
        write(&mut term, &command(3, 1));
        assert!(!shown(&mut layer, &term));
        write(&mut term, &command(30, 0));
        assert!(!shown(&mut layer, &term));
        write(&mut term, &command(30, 1));
        assert!(shown(&mut layer, &term));
        assert!(!shown(&mut layer, &term));
        // Several since the last frame.
        write(&mut term, &(command(30, 1) + &command(0, 0)));
        assert!(shown(&mut layer, &term));
    }

    #[test]
    fn other_modes() {
        let mut term = term(&(command(3, 0) + PROMPT));
        let shown = |mode, term: &Term<VoidListener>| {
            let mut layer = layer(mode);
            layer.update(term, &frame(term));
            assert_eq!(layer.reserved_columns(), usize::from(layer.shown));
            let covers = |column| layer.covers(Point::new(3, Column(column)));
            assert_eq!((covers(39), covers(38)), (layer.shown, false));
            assert_eq!(layer.wake_after(), None);
            layer.shown
        };
        // There is no history yet.
        assert!(!shown(MapMode::Always, &term));
        write(&mut term, &command(9, 0));
        assert!(shown(MapMode::Always, &term));
        term.scroll_display(Scroll::Top);
        assert!(!shown(MapMode::Never, &term));

        // Without shell integration there are no commands.
        let mut term = Term::new(Config::default(), &TermSize::new(40, 10), VoidListener);
        write(&mut term, &"x\r\n".repeat(99));
        assert!(!shown(MapMode::Always, &term));
    }

    #[test]
    fn map_is_only_made_again_when_something_changed() {
        let mut term = term(&command(3, 0).repeat(9));
        let mut layer = layer(MapMode::Always);
        layer.update(&term, &frame(&term));
        layer.map.marks[0].0 = 0..1;
        term.scroll_display(Scroll::Top);
        layer.update(&term, &frame(&term));
        assert_eq!(layer.map.marks[0].0, 0..1);
        write(&mut term, &command(1, 0));
        // Not right away, unless the pointer is on it.
        layer.next_update = Some(Instant::now() + Duration::from_secs(60));
        layer.update(&term, &frame(&term));
        assert_eq!(layer.map.marks[0].0, 0..1);
        assert!(layer.wake_after().is_some());
        layer.engaged = true;
        layer.update(&term, &frame(&term));
        assert_ne!(layer.map.marks[0].0, 0..1);
        assert_eq!(layer.wake_after(), None);
    }

    #[test]
    fn clicks_scroll_to_the_command() {
        // Ten blocks of four rows, and the cursor below: 31 rows of history.
        let mut term = term(&command(3, 0).repeat(10));
        let mut layer = layer(MapMode::Always);
        layer.update(&term, &frame(&term));
        assert_eq!(layer.viewport, Viewport { history: 31, screen: 10, offset: 0 });
        let click = |layer: &MapLayer, row: f32| layer.click(row / 41. * 200., 200., 2, 8.);
        assert_eq!(click(&layer, 1.), 31);
        assert_eq!(click(&layer, 9.5), 23);
        // Commands on the last screen do not get to the top.
        assert_eq!(click(&layer, 38.), 0);

        term.scroll_display(Scroll::Delta(20));
        layer.update(&term, &frame(&term));
        assert_eq!(click(&layer, 9.5), 3);
        assert_eq!(click(&layer, 38.), -20);
    }

    #[test]
    fn jumping_between_failures() {
        // Failures start on rows 4, 12 and 36 of 41.
        let codes = [0, 1, 0, 2, 0, 0, 0, 0, 0, 1];
        let mut term = term(&codes.map(|code| command(3, code)).concat());
        let mut jump = |direction| {
            let (_, delta) = failed_jump(&term, direction)?;
            term.scroll_display(Scroll::Delta(delta));
            Some(31 - term.grid().display_offset())
        };
        assert_eq!(jump(Direction::Left), Some(12));
        assert_eq!(jump(Direction::Left), Some(4));
        assert_eq!(jump(Direction::Left), None);
        assert_eq!(jump(Direction::Right), Some(12));
        // The bottom, as the last one is on the last screen.
        assert_eq!(jump(Direction::Right), Some(31));
    }

    #[test]
    fn context_rows_are_scrolled_to_the_top() {
        // The block that starts on row 4 has a context row there, its prompt is on row 5.
        let context = "\x1b]133;P;k=c\x07\r\n";
        let text = [command(3, 0), context.into(), command(3, 1), command(3, 0).repeat(7)];
        let mut term = term(&text.concat());
        let history = term.history_size() as i32;
        let mut layer = layer(MapMode::Always);
        layer.update(&term, &frame(&term));
        let extent = layer.map.extents[1];
        assert_eq!(extent.first, Line(4 - history));
        assert_eq!(extent.prompt, Some(Line(5 - history)));
        let rows = (history + 10) as f32;
        assert_eq!(layer.click(6. / rows * 200., 200., 2, 8.), history - 4);

        assert_eq!(failed_jump(&term, Direction::Left), Some((Line(4 - history), history - 4)));
        term.scroll_display(Scroll::Top);
        let (target, delta) = failed_jump(&term, Direction::Right).unwrap();
        assert_eq!((target, delta), (Line(4 - history), -4));
        term.scroll_display(Scroll::Delta(delta));
        // It is not found again from there.
        assert_eq!(failed_jump(&term, Direction::Right), None);
        assert_eq!(failed_jump(&term, Direction::Left), None);
    }

    #[test]
    fn card() {
        let now = SystemTime::now();
        let mut details = Details {
            id: BlockId(1),
            command: Some("make test".into()),
            state: BlockState::Finished,
            exit_code: Some(2),
            started_at: Some(now - Duration::from_secs(331)),
            duration: Some(Duration::from_secs(31)),
        };
        assert_eq!((details.command(), details.status().as_str()), ("make test", "exit 2"));
        assert_eq!(details.facts(now, (0, 0)), " · 31.0s · 5 minutes ago");
        assert_eq!(details.facts(now, (3, 1)), " · 31.0s · 5 minutes ago · 3 more here, 1 failed");
        details.exit_code = Some(0);
        assert_eq!(details.status(), "ok");
        details.state = BlockState::Running;
        assert_eq!(details.status(), "running");

        let block = term(&format!("{PROMPT}\r\n\x1b]133;D\x07{PROMPT}"));
        let details = Details::new(block.blocks().iter().next().unwrap());
        assert_eq!((details.command(), details.status().as_str()), ("no command", "not run"));
        assert_eq!(details.facts(now, (0, 0)), "");
    }

    #[test]
    fn configuration() {
        let config: UiConfig =
            toml::from_str("blocks.map = 'always'\nblocks.map_width = 9").unwrap();
        assert_eq!(config.blocks.map, MapMode::Always);
        assert_eq!(MapLayer::new(&config).columns(), 2);
        assert_eq!(BlocksConfig::default().map, MapMode::Auto);
        assert_eq!(MapLayer::new(&UiConfig::default()).columns(), 1);
    }
}
