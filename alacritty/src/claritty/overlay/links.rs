//! Clickable output: names of files and directories printed by commands are links.
//!
//! The text under the pointer is read as a path relative to the directory of the command that
//! printed it. If that exists it is shown as a link. The right mouse button opens its menu, a
//! double click or `Ctrl` with a click does the first thing in that menu right away. A single
//! click is left to the terminal, unless the [configuration](config::MenuButton) says that it is
//! the one to open the menu.
//!
//! What the menu does with a shell is put at the prompt. Only `cd` to a directory and `ls -l` of it
//! also run, and only if nothing else is at the prompt.
//!
//! Only text that is known to be a link reacts. The lookup starts when the pointer gets there. If a
//! double or right click comes before the answer it is held back for a moment, see
//! [`OverlayLayer::is_undecided`]: usually the answer takes less than a millisecond, and the frame
//! that picks it up a few more. If it takes longer, the terminal does with the click what it does
//! with any other text. The event loop never waits.
//!
//! There are three parts to it:
//!
//! - **[Helpers](helpers)** read text: they propose what the text under the pointer may stand for.
//!   The [`reader`] picks the one for the command, and gives it no more text than necessary.
//! - **[Entities](entity)** are what they find. [`resolve`] checks them against the file system in
//!   other threads, relative to the [`root`] of a project if the output is, [`command`] writes the command lines put at the prompt. All safety rules are
//!   here.
//! - **Presentation** is this layer: the link under the pointer, its [`menu`], and the [`card`]
//!   with its [`details`] which shows when the pointer rests on it.
//!
//! The card takes one frame to show and one to hide, and none in between. It waits for the
//! pointer to stay on the same link for a while, and goes away with anything the user does. After
//! that, or if something else scrolled below the pointer, the pointer has to move first.
//!
//! Only paths on this machine can be checked, so output of shells on other hosts has no links.
//! Those are recognised by the host they report, if they have the shell integration. If not, all
//! there is to go by is the [command](is_remote_shell) which started them here, with its alias
//! expanded. A remote shell hidden in a function or script is not recognised: names in its output
//! are links if they happen to exist in the local directory it was started in.

use std::ops::RangeInclusive;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use egui::Rect;
use log::debug;
use winit::event::MouseButton;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::cell::Hyperlink;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{BlockState, OSC_WORKING_DIRECTORY, parse_working_directory};
use claritty_store::local_hostname;

use crate::claritty::overlay::{
    CellRange, ChipDirectory, FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker,
    PointerState,
};
use crate::config::UiConfig;
use crate::event::EventProxy;

mod card;
pub(super) mod command;
mod config;
mod details;
mod entity;
mod helpers;
pub(super) mod menu;
pub(super) mod reader;
pub(super) mod resolve;
mod root;
mod row;

pub(super) use card::format_age;
pub use config::{Links, MenuButton};
pub(super) use menu::abbreviate_home;
pub(super) use menu::{MARGIN, SMALL, paint_frame};

use card::Card;
use command::{Editor, Place};
use details::Details;
use entity::{Anchor, Entity, Expect, Position};
use helpers::{Item, generic};
use menu::{Header, Item as MenuItem};
use reader::Reader;
use resolve::{Kind, Query, Resolver, Target};
use row::Row;

/// An answer that takes longer than this after the pointer stopped is no reason to show a card:
/// more likely the text just appeared below the pointer.
const MAX_CARD_DELAY: Duration = Duration::from_secs(1);

pub struct LinksLayer {
    config: Links,
    editor: Editor,
    local_host: Option<String>,
    home: Option<String>,
    reader: Reader,
    resolver: Resolver,

    /// The pointer as of its last event.
    pointer: PointerState,
    /// Text is selected, as of the last frame.
    selecting: bool,
    /// The shell on this machine is waiting for a command, as of the last frame.
    at_prompt: bool,
    /// And nothing was typed yet, as far as can be told.
    prompt_empty: bool,
    /// Where that shell is, as of the last frame with a link.
    place: Place,

    /// Link under the pointer.
    hover: Option<Link>,
    /// As of the last frame it was not known yet whether there is one.
    unresolved: bool,
    /// The pointer is on the name of a directory drawn by another layer, as of the last frame.
    on_chip: bool,
    menu: Option<Menu>,

    /// When the pointer moved to where it is now, link or not. `None` once the user did
    /// something else.
    arrived: Option<Instant>,
    /// Pointer and scroll position as of the last frame.
    looked_at: Option<(Point<usize>, usize)>,
    /// Shown for the link under the pointer.
    card: Option<Details>,
    /// When to look again whether to show it.
    card_wait: Option<Instant>,
}

/// Text in the terminal that is an existing path.
#[derive(Debug, Clone, PartialEq)]
struct Link {
    target: Target,
    position: Option<Position>,
    /// What the command that printed it says about it.
    status: Option<&'static str>,

    /// Where it is, and what it says there.
    cells: RangeInclusive<Point>,
    text: String,

    /// The same place on the screen, valid as long as nothing scrolls.
    visible: CellRange,
    display_offset: usize,
    columns: usize,
}

struct Menu {
    link: Link,
    selected: usize,
}

impl LinksLayer {
    pub fn new(config: &UiConfig) -> Self {
        Self {
            config: config.links.clone(),
            editor: editor(config),
            local_host: local_hostname(),
            home: home::home_dir().and_then(|home| home.into_os_string().into_string().ok()),
            reader: Reader::default(),
            resolver: Resolver::default(),
            pointer: PointerState::default(),
            selecting: false,
            at_prompt: false,
            prompt_empty: false,
            place: Place::default(),
            hover: None,
            unresolved: false,
            on_chip: false,
            menu: None,
            arrived: None,
            looked_at: None,
            card: None,
            card_wait: None,
        }
    }

    /// Whether there can be a link under the pointer.
    fn is_tracking(&self) -> bool {
        self.config.enabled
            && !(self.selecting && self.pointer.dragging)
            && self.pointer.modifiers.contains(self.config.mods.0)
            && (!self.pointer.mouse_mode || self.pointer.modifiers.shift_key())
    }

    /// Find the link under the pointer. Bounded by the size of a few rows.
    fn find_link<T>(&mut self, terminal: &Term<T>, frame: &FrameInfo) -> Option<Link> {
        let pointer = frame.pointer.filter(|_| self.is_tracking())?;
        if let Some(directory) = &frame.chip_directory {
            return self.find_directory(terminal, frame, pointer.line, directory);
        }
        if frame.pointer_covered {
            return None;
        }
        let point = frame.viewport_to_grid(pointer);
        let row = Row::read(terminal, point);
        let index = row.index(point)?;

        let blocks = terminal.blocks();
        // Blocks are on the primary screen. The other one belongs to what is running.
        let is_alt_screen = terminal.mode().contains(TermMode::ALT_SCREEN);
        let block = if is_alt_screen {
            blocks.active()
        } else {
            // What is left below the cursor may come from the running program as well.
            let below_cursor = point.line >= terminal.grid().cursor.point.line;
            let running = || blocks.active().filter(|_| below_cursor);
            terminal.block_at(point.line).and_then(|id| terminal.block(id)).or_else(running)
        };
        if block.is_some_and(|block| self.reader.is_remote(terminal, block)) {
            return None;
        }

        let mut base = None;
        let mut readings = match terminal.grid()[point].hyperlink() {
            // Of the links an application made, only those to files here are ours.
            Some(hyperlink) => {
                vec![hyperlink_item(terminal, &row, index, &hyperlink, self.local_host.as_deref())?]
            },
            None if frame.terminal_hint => return None,
            None => {
                let working_directory = terminal.working_directory();
                let (host, directory) = match block {
                    Some(block) => (block.host.as_deref(), block.cwd.as_ref()),
                    None => (
                        working_directory.and_then(|directory| directory.host.as_deref()),
                        working_directory.map(|directory| &directory.path),
                    ),
                };
                if !is_local(host, self.local_host.as_deref()) {
                    return None;
                }
                base = directory.cloned();
                let block = block.filter(|_| self.config.helpers && !is_alt_screen);
                if let Some(block) = block {
                    base = self.reader.directory(terminal, block, base, self.home.as_deref());
                }
                let items = block.and_then(|block| self.reader.items(terminal, block, &row, index));
                items.unwrap_or_else(|| generic::candidates(&row.text, index))
            },
        };
        readings.retain(|item| item.entity.is_plausible());
        if readings.is_empty() {
            return None;
        }

        let paths = readings.iter().map(|item| {
            let Entity::Path { path, expect, anchor, .. } = &item.entity;
            (path.clone(), *expect, anchor.clone())
        });
        let query = Query { base, paths: paths.collect() };
        let answer = self.resolver.find(&query);
        self.unresolved = answer.is_none();
        let (found, target) = answer??;
        let Item { range, entity: Entity::Path { position, .. }, status } =
            readings.into_iter().nth(found)?;
        // A directory has no lines.
        let position = position.filter(|_| matches!(target.kind, Kind::File { .. }));

        let cells = row.cells(range);
        let visible = visible_cells(frame, &cells)?;
        Some(Link {
            target,
            position,
            status,
            text: row.text_in(&cells),
            cells,
            visible,
            display_offset: frame.display_offset,
            columns: frame.columns,
        })
    }

    /// The link for the name of a directory drawn on top of the terminal.
    fn find_directory<T>(
        &mut self,
        terminal: &Term<T>,
        frame: &FrameInfo,
        line: usize,
        directory: &ChipDirectory,
    ) -> Option<Link> {
        let ChipDirectory { path, columns } = directory;
        let paths = vec![(path.clone(), Expect::Existing, Anchor::Directory)];
        let answer = self.resolver.find(&Query { base: None, paths });
        self.unresolved = answer.is_none();
        let (_, target) = answer??;

        let cell = |column| Point::new(line, Column(column));
        let visible = cell(columns.start)..=cell(columns.end - 1);
        let cells =
            frame.viewport_to_grid(*visible.start())..=frame.viewport_to_grid(*visible.end());
        Some(Link {
            target,
            position: None,
            status: None,
            text: Row::read(terminal, *cells.start()).text_in(&cells),
            cells,
            visible,
            display_offset: frame.display_offset,
            columns: frame.columns,
        })
    }

    /// Look at the terminal before a frame is drawn.
    fn update<T>(&mut self, terminal: &Term<T>, frame: &FrameInfo) {
        let resizing =
            (terminal.columns(), terminal.screen_lines()) != (frame.columns, frame.screen_lines);
        if !self.config.enabled || resizing {
            self.hide();
            return;
        }

        let mode = terminal.mode();
        self.pointer.mouse_mode =
            mode.intersects(TermMode::MOUSE_MODE) && !mode.contains(TermMode::VI);
        self.selecting = terminal.selection.as_ref().is_some_and(|selection| !selection.is_empty());
        let prompt = Prompt::of(terminal, self.local_host.as_deref());
        (self.at_prompt, self.prompt_empty) = (prompt.is_showing, prompt.is_empty);

        if self.menu.as_ref().is_some_and(|menu| !menu.link.is_current(terminal, frame)) {
            self.menu = None;
        }

        self.unresolved = false;
        self.on_chip = frame.chip_directory.is_some();
        let link = self.find_link(terminal, frame);
        let looked_at = frame.pointer.map(|pointer| (pointer, frame.display_offset));
        let previous = std::mem::replace(&mut self.looked_at, looked_at);
        self.check_arrival(previous, link.as_ref());
        self.hover = link;
        if self.hover.is_some() || self.menu.is_some() {
            let home = self.home.as_deref().map(Path::new);
            self.place = Place::of(terminal, self.local_host.as_deref(), home);
        }
        self.update_card();

        if frame.pointer.is_none() {
            self.resolver.cancel();
        }
    }

    /// Forget when the pointer arrived if it was not the pointer that moved.
    fn check_arrival(&mut self, previous: Option<(Point<usize>, usize)>, link: Option<&Link>) {
        let Some((pointer, offset)) = self.looked_at else {
            self.arrived = None;
            return;
        };
        let Some((old_pointer, old_offset)) = previous else { return };

        let scrolled = offset != old_offset;
        let replaced = pointer == old_pointer
            && match (&self.hover, link) {
                (Some(old), Some(new)) => (&old.cells, &old.text) != (&new.cells, &new.text),
                (Some(_), None) => true,
                (None, Some(_)) => {
                    let limit = self.config.hover_delay().max(MAX_CARD_DELAY);
                    self.arrived.is_some_and(|arrived| arrived.elapsed() > limit)
                },
                (None, None) => false,
            };
        if scrolled || replaced {
            self.arrived = None;
        }
    }

    /// When the card of the link under the pointer has to show.
    fn card_due(&self) -> Option<Instant> {
        let possible = self.config.hover_card
            && self.menu.is_none()
            && !self.selecting
            && !self.pointer.dragging;
        self.hover.as_ref().filter(|_| possible)?;
        Some(self.arrived? + self.config.hover_delay())
    }

    /// Show the card if it is time.
    fn update_card(&mut self) {
        (self.card, self.card_wait) = (None, None);
        let Some((due, link)) = self.card_due().zip(self.hover.as_ref()) else { return };

        // Compare the time first: details arriving from now on wake up the overlay if it is due.
        let waiting = Instant::now() < due;
        // Ask right away, so they are there in time.
        let details = self.resolver.details(link.target.path.as_ref(), due);
        if waiting {
            self.card_wait = Some(due);
        } else {
            self.card = details;
        }
    }

    /// The user turned to something else. Returns whether there was a card.
    fn dismiss_card(&mut self) -> bool {
        (self.arrived, self.card_wait) = (None, None);
        self.card.take().is_some()
    }

    fn hide(&mut self) {
        self.hover = None;
        self.unresolved = false;
        self.on_chip = false;
        self.menu = None;
        self.dismiss_card();
    }

    /// Do what comes first in the menu of a link. Show the menu if that is not possible now.
    fn activate(&mut self, link: Link, actions: &mut Vec<OverlayAction>) {
        let default = MenuItem::for_target(&link.target, link.position, true)[0];
        let possible = MenuItem::for_target(&link.target, link.position, self.at_prompt);
        if possible.contains(&default) {
            self.dismiss_card();
            self.carry_out(default, &link, actions);
        } else {
            self.open_menu(link);
        }
    }

    /// Whether commands for directories run right away.
    ///
    /// Behind something that was typed they would become a part of another command.
    fn runs_commands(&self) -> bool {
        self.config.execute && self.prompt_empty
    }

    /// Do what an item of the menu says.
    fn carry_out(&mut self, item: MenuItem, link: &Link, actions: &mut Vec<OverlayAction>) {
        let runs = self.runs_commands();
        let place = &self.place;
        if carry_out(item, &link.target, link.position, &self.editor, place, runs, actions) {
            // Another click could come before the shell reacts.
            self.prompt_empty = false;
            self.place = Place::default();
        }
    }

    /// Whether something other than a link is drawn on top of a cell.
    fn is_covered(&self, press: &GridPress) -> bool {
        press.covered && !self.on_chip
    }

    /// The link a mouse press or click is on, if it is not for the application in the terminal.
    fn link_at(&self, press: &GridPress) -> Option<Link> {
        let reported = press.mouse_mode && !press.modifiers.shift_key();
        let link = self.hover.as_ref().filter(|_| !reported && !self.is_covered(press))?;
        link.visible.contains(&press.cell).then(|| link.clone())
    }

    /// Whether a click does something right away instead of being the first of two, or opening the
    /// menu.
    fn is_direct(&self, press: &GridPress) -> bool {
        // If `Ctrl` is needed to see links at all it does not say which one is meant.
        let ambiguous =
            self.config.menu_button == MenuButton::Left && self.config.mods.0.control_key();
        press.modifiers.control_key() && !ambiguous
    }

    fn open_menu(&mut self, link: Link) {
        debug!("Link menu for {:?}", link.target);
        if link.target.kind == Kind::Directory {
            self.resolver.count_entries(link.target.path.as_ref());
        }
        self.dismiss_card();
        self.menu = Some(Menu { link, selected: 0 });
    }
}

impl OverlayLayer for LinksLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        self.update(terminal, frame);
    }

    fn visible(&self) -> bool {
        self.menu.is_some() || self.card.is_some()
    }

    fn wake_after(&self) -> Option<Duration> {
        self.card_wait.map(|due| due.saturating_duration_since(Instant::now()))
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let runs = self.runs_commands();
        let Some(Menu { link, selected }) = &mut self.menu else {
            if let Some((link, details)) = self.hover.as_ref().zip(self.card.as_ref()) {
                let path = &link.target.path;
                let card = Card::new(path, details, self.home.as_deref(), SystemTime::now());
                let card = card.with_context(link.position, link.status);
                card.show(ctx, frame, link.rects(frame));
            }
            return;
        };
        let Link { target, position, .. } = &*link;

        let entries = self.resolver.entries(target.path.as_ref());
        let header = Header::new(target, *position, entries, self.home.as_deref());
        let items: Vec<_> = MenuItem::for_target(target, *position, self.at_prompt)
            .into_iter()
            .map(|item| (item, item.label(target, *position, runs)))
            .collect();

        if let Some(item) = menu::show(ctx, frame, link.rects(frame), header, &items, selected) {
            let link = link.clone();
            self.carry_out(item, &link, actions);
            actions.push(OverlayAction::Close);
        }
    }

    fn close(&mut self) {
        self.menu = None;
    }

    fn on_escape(&mut self, _actions: &mut Vec<OverlayAction>) -> bool {
        self.menu.take().is_some()
    }

    fn captures_keyboard(&self) -> bool {
        self.menu.is_some()
    }

    fn on_pointer_change(&mut self, pointer: &PointerState, moved: bool) -> bool {
        let was_tracking = self.is_tracking();
        let old = std::mem::replace(&mut self.pointer, *pointer);
        if pointer.dragging {
            // If this selects text, that causes frames.
            return self.dismiss_card();
        }

        // Look again on every row of a link: the pinned header may cover one of them.
        let within_link = self.hover.as_ref().zip(pointer.cell).is_some_and(|(link, cell)| {
            link.visible.contains(&cell) && old.cell.is_some_and(|old| old.line == cell.line)
        });
        let arrives = moved && !(within_link && self.arrived.is_some());
        if arrives {
            self.arrived = pointer.cell.map(|_| Instant::now());
        }
        let on_link = within_link && !(arrives && self.config.hover_card);
        let is_tracking = self.is_tracking();
        was_tracking != is_tracking || is_tracking && (pointer.cursor_hidden || (moved && !on_link))
    }

    fn on_grid_press(&mut self, press: &GridPress, actions: &mut Vec<OverlayAction>) -> bool {
        self.menu = None;
        self.dismiss_card();
        if self.config.menu_button != MenuButton::Right {
            return false;
        }

        let Some(link) = self.link_at(press) else { return false };
        match (press.button, press.clicks) {
            (MouseButton::Right, _) => self.open_menu(link),
            // With `Ctrl` the first click did it already.
            (MouseButton::Left, 2) if !self.is_direct(press) => self.activate(link, actions),
            _ => return false,
        }
        true
    }

    fn is_undecided(&self, press: &GridPress) -> bool {
        let wanted = match (press.button, press.clicks) {
            (MouseButton::Right, _) => true,
            (MouseButton::Left, 2) => !self.is_direct(press),
            _ => false,
        };
        let reported = press.mouse_mode && !press.modifiers.shift_key();
        if !wanted
            || reported
            || self.is_covered(press)
            || self.config.menu_button != MenuButton::Right
            || !self.is_tracking()
        {
            return false;
        }

        // Without a frame since the pointer moved or something scrolled nothing was looked up.
        let offset = usize::try_from(press.cell.line as i32 - press.point.line.0).ok();
        let looked_at = self.looked_at.is_some_and(|(cell, looked_at_offset)| {
            cell == press.cell && Some(looked_at_offset) == offset
        });
        !looked_at || self.unresolved
    }

    fn on_terminal_input(&mut self) -> bool {
        // The next frame knows whether something was typed.
        let was_empty = std::mem::take(&mut self.prompt_empty);
        self.dismiss_card() || was_empty
    }

    fn on_grid_click(&mut self, click: &GridPress, actions: &mut Vec<OverlayAction>) -> bool {
        let Some(link) = self.link_at(click) else { return false };
        if self.is_direct(click) {
            self.activate(link, actions);
        } else if self.config.menu_button == MenuButton::Left {
            self.open_menu(link);
        } else {
            return false;
        }
        true
    }

    fn link(&self) -> Option<&CellRange> {
        let link = self.menu.as_ref().map(|menu| &menu.link).or(self.hover.as_ref());
        link.map(|link| &link.visible)
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.config = config.links.clone();
        self.editor = editor(config);
        if !self.config.enabled {
            self.hide();
        } else if !self.config.hover_card {
            self.dismiss_card();
        }
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        self.resolver.attach(waker);
    }
}

impl Link {
    /// Where its first and its last row are on the screen.
    fn rects(&self, frame: &FrameInfo) -> (Rect, Rect) {
        let (start, end) = (self.visible.start(), self.visible.end());
        if start.line == end.line {
            let rect = frame.span_rect(start.line, start.column.0, end.column.0 + 1);
            return (rect, rect);
        }
        (
            frame.span_rect(start.line, start.column.0, frame.columns),
            frame.span_rect(end.line, 0, end.column.0 + 1),
        )
    }

    /// Whether it is still at the same place on the screen.
    fn is_current<T>(&self, terminal: &Term<T>, frame: &FrameInfo) -> bool {
        self.display_offset == frame.display_offset
            && self.columns == frame.columns
            && self.cells.start().line >= terminal.topmost_line()
            && Row::read(terminal, *self.cells.start()).text_in(&self.cells) == self.text
    }
}

/// The prompt of the shell on this machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Prompt {
    /// It is waiting for a command.
    pub is_showing: bool,
    /// And nothing was typed yet, as far as can be told.
    pub is_empty: bool,
}

impl Prompt {
    pub fn of<T>(terminal: &Term<T>, local_host: Option<&str>) -> Self {
        let is_showing = !terminal.mode().contains(TermMode::ALT_SCREEN)
            && terminal.blocks().active().is_none_or(|block| {
                block.state == BlockState::Prompt && is_local(block.host.as_deref(), local_host)
            });
        Self { is_showing, is_empty: is_showing && terminal.prompt_input_is_empty() == Some(true) }
    }
}

/// Do what an item of the menu says, and run it if it is one that may and `runs` is set.
///
/// Returns whether it runs.
pub(super) fn carry_out(
    item: MenuItem,
    target: &Target,
    position: Option<Position>,
    editor: &Editor,
    place: &Place,
    runs: bool,
    actions: &mut Vec<OverlayAction>,
) -> bool {
    actions.push(item.action(target, position, editor, place));
    let runs = runs && item.is_runnable();
    if runs {
        actions.push(OverlayAction::WriteToPty(b"\r".to_vec()));
    }
    runs
}

/// The part of a range of cells that is on the screen.
fn visible_cells(frame: &FrameInfo, cells: &RangeInclusive<Point>) -> Option<CellRange> {
    let top = frame.viewport_to_grid(Point::default());
    let bottom = Point::new(frame.screen_lines - 1, Column(frame.columns - 1));
    let start = (*cells.start()).max(top);
    let end = (*cells.end()).min(frame.viewport_to_grid(bottom));
    (start <= end).then_some(())?;
    Some(frame.grid_to_viewport(start)?..=frame.grid_to_viewport(end)?)
}

/// An `OSC 8` hyperlink to a file on this machine.
fn hyperlink_item<T>(
    terminal: &Term<T>,
    row: &Row,
    index: usize,
    hyperlink: &Hyperlink,
    local_host: Option<&str>,
) -> Option<Item> {
    let target = parse_working_directory(&[OSC_WORKING_DIRECTORY, hyperlink.uri().as_bytes()])?;
    let path = target.path.into_os_string().into_string().ok()?;
    let (expect, anchor) = (Expect::Existing, Anchor::Directory);
    let entity = Entity::Path { path, position: None, expect, anchor };
    if !is_local(target.host.as_deref(), local_host) || !entity.is_plausible() {
        return None;
    }

    let linked = |i: &usize| {
        let cell = *row.cells(*i..*i + 1).start();
        terminal.grid()[cell].hyperlink().as_ref() == Some(hyperlink)
    };
    let start = (0..index).rev().take_while(linked).last().unwrap_or(index);
    let end = (index..row.text.len()).take_while(linked).last().unwrap_or(index);
    Some(Item::new(start..end + 1, entity))
}

/// Whether a host reported by a shell is this machine. Shells differ in reporting the domain.
pub(super) fn is_local(host: Option<&str>, local_host: Option<&str>) -> bool {
    let short = |host: &str| host.split('.').next().unwrap_or(host).to_ascii_lowercase();
    match host {
        None | Some("" | "localhost") => true,
        Some(host) => local_host.is_some_and(|local| short(local) == short(host)),
    }
}

/// Whether a command runs a shell or program somewhere else, going by its words.
///
/// This is no shell parser: a single remote command makes the whole line remote, and quotes are
/// ignored. Mistakes that way only cost links.
pub(super) fn is_remote_shell(command: &str) -> bool {
    command.split(['\n', ';', '&', '|', '(', ')', '`']).any(|command| {
        let mut words = command.split_whitespace().skip_while(|word| {
            let is_wrapper = ["sudo", "doas", "env", "exec", "command", "nohup", "time"];
            word.starts_with('-') || word.contains('=') || is_wrapper.contains(word)
        });
        let program = words.next().unwrap_or_default();
        match program.rsplit('/').next().unwrap_or_default() {
            "ssh" | "mosh" | "telnet" => true,
            // Options may come first, and `docker compose` has it as well.
            "kubectl" | "docker" | "podman" => words.any(|word| word == "exec"),
            _ => false,
        }
    })
}

pub(super) fn editor(config: &UiConfig) -> Editor {
    let shell = config.shell().map(|shell| shell.program().to_owned());
    let shell = shell.or_else(|| std::env::var("SHELL").ok());
    Editor::new(config.links.editor.as_deref(), Editor::from_environment(), shell.as_deref())
}

#[cfg(test)]
mod tests;
