//! Clickable output: names of files and directories printed by commands are links.
//!
//! The text under the pointer is read as a path relative to the directory of the command that
//! printed it. If that exists it is shown as a link; clicking it opens a menu, and `Ctrl` with a
//! click does the first thing in that menu right away.
//!
//! There are three parts to it:
//!
//! - **[Helpers](helpers)** read text: they propose what the text under the pointer may stand for.
//! - **[Entities](entity)** are what they find. [`resolve`] checks them against the file system in
//!   other threads, [`command`] writes the command lines put at the prompt. All safety rules are
//!   here.
//! - **Presentation** is this layer, and [`menu`] which draws the menu.
//!
//! Only paths on this machine can be checked, so output of shells on other hosts has no links.
//! Those are recognised by the host they report, if they have the shell integration. If not, all
//! there is to go by is the [command](is_remote_shell) which started them here. A remote shell
//! hidden in an alias, function or script is not recognised: names in its output are links if
//! they happen to exist in the local directory it was started in.

use std::ops::RangeInclusive;

use log::debug;
use winit::event::MouseButton;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::cell::Hyperlink;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{BlockState, OSC_WORKING_DIRECTORY, parse_working_directory};
use claritty_store::local_hostname;

use crate::claritty::overlay::{
    CellRange, FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker, PointerState,
};
use crate::config::UiConfig;
use crate::event::EventProxy;

mod command;
mod config;
mod entity;
mod helpers;
mod menu;
mod resolve;
mod row;

pub use config::Links;

use command::Editor;
use entity::{Entity, Expect, Position};
use helpers::{Item, generic};
use menu::{Header, Item as MenuItem};
use resolve::{Kind, Query, Resolver, Target};
use row::Row;

pub struct LinksLayer {
    config: Links,
    editor: Editor,
    local_host: Option<String>,
    home: Option<String>,
    resolver: Resolver,

    /// The pointer as of its last event.
    pointer: PointerState,
    /// Text is selected, as of the last frame.
    selecting: bool,
    /// The shell on this machine is waiting for a command, as of the last frame.
    at_prompt: bool,

    /// Link under the pointer.
    hover: Option<Link>,
    menu: Option<Menu>,
}

/// Text in the terminal that is an existing path.
#[derive(Debug, Clone, PartialEq)]
struct Link {
    target: Target,
    position: Option<Position>,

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
            resolver: Resolver::default(),
            pointer: PointerState::default(),
            selecting: false,
            at_prompt: false,
            hover: None,
            menu: None,
        }
    }

    /// Whether there can be a link under the pointer.
    fn is_tracking(&self) -> bool {
        self.config.enabled
            && !self.selecting
            && self.pointer.modifiers.contains(self.config.mods.0)
            && (!self.pointer.mouse_mode || self.pointer.modifiers.shift_key())
    }

    /// Find the link under the pointer. Bounded by the size of a few rows.
    fn find_link<T>(&self, terminal: &Term<T>, frame: &FrameInfo) -> Option<Link> {
        let pointer = frame.pointer.filter(|_| self.is_tracking() && !frame.pointer_covered)?;
        let point = frame.viewport_to_grid(pointer);
        let row = Row::read(terminal, point);
        let index = row.index(point)?;

        let blocks = terminal.blocks();
        // Blocks are on the primary screen. The other one belongs to what is running.
        let block = if terminal.mode().contains(TermMode::ALT_SCREEN) {
            blocks.active()
        } else {
            // What is left below the cursor may come from the running program as well.
            let below_cursor = point.line >= terminal.grid().cursor.point.line;
            let running = || blocks.active().filter(|_| below_cursor);
            terminal.block_at(point.line).and_then(|id| terminal.block(id)).or_else(running)
        };
        if block.and_then(|block| block.command.as_deref()).is_some_and(is_remote_shell) {
            return None;
        }

        let mut base = None;
        let readings = match terminal.grid()[point].hyperlink() {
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
                generic::candidates(&row.text, index)
            },
        };
        if readings.is_empty() {
            return None;
        }

        let paths = readings
            .iter()
            .map(|Item { entity: Entity::Path { path, expect, .. }, .. }| (path.clone(), *expect));
        let query = Query { base, paths: paths.collect() };
        let (found, target) = self.resolver.find(&query)??;
        let Item { range, entity: Entity::Path { position, .. } } =
            readings.into_iter().nth(found)?;
        // A directory has no lines.
        let position = position.filter(|_| matches!(target.kind, Kind::File { .. }));

        let cells = row.cells(range);
        let visible = visible_cells(frame, &cells)?;
        Some(Link {
            target,
            position,
            text: row.text_in(&cells),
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
            self.hover = None;
            self.menu = None;
            return;
        }

        let mode = terminal.mode();
        self.pointer.mouse_mode =
            mode.intersects(TermMode::MOUSE_MODE) && !mode.contains(TermMode::VI);
        self.selecting = terminal.selection.as_ref().is_some_and(|selection| !selection.is_empty());
        self.at_prompt = !mode.contains(TermMode::ALT_SCREEN)
            && terminal.blocks().active().is_none_or(|block| {
                block.state == BlockState::Prompt
                    && is_local(block.host.as_deref(), self.local_host.as_deref())
            });

        if self.menu.as_ref().is_some_and(|menu| !menu.link.is_current(terminal, frame)) {
            self.menu = None;
        }

        self.hover = self.find_link(terminal, frame);
        if frame.pointer.is_none() {
            self.resolver.cancel();
        }
    }

    fn open_menu(&mut self, link: Link) {
        debug!("Link menu for {:?}", link.target);
        if link.target.kind == Kind::Directory {
            self.resolver.count_entries(link.target.path.as_ref());
        }
        self.menu = Some(Menu { link, selected: 0 });
    }
}

impl OverlayLayer for LinksLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        self.update(terminal, frame);
    }

    fn visible(&self) -> bool {
        self.menu.is_some()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let Some(Menu { link, selected }) = &mut self.menu else { return };
        let Link { target, position, .. } = &*link;

        let entries = self.resolver.entries(target.path.as_ref());
        let header = Header::new(target, *position, entries, self.home.as_deref());
        let items: Vec<_> = MenuItem::for_target(target, *position, self.at_prompt)
            .into_iter()
            .map(|item| (item, item.label(target, *position)))
            .collect();

        let (start, end) = (link.visible.start(), link.visible.end());
        let (first, last) = if start.line == end.line {
            let rect = frame.span_rect(start.line, start.column.0, end.column.0 + 1);
            (rect, rect)
        } else {
            (
                frame.span_rect(start.line, start.column.0, frame.columns),
                frame.span_rect(end.line, 0, end.column.0 + 1),
            )
        };

        if let Some(item) = menu::show(ctx, frame, (first, last), header, &items, selected) {
            actions.push(item.action(target, *position, &self.editor));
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
            return false;
        }

        // Look again on every row of a link: the pinned header may cover one of them.
        let on_link = self.hover.as_ref().zip(pointer.cell).is_some_and(|(link, cell)| {
            link.visible.contains(&cell) && old.cell.is_some_and(|old| old.line == cell.line)
        });
        let is_tracking = self.is_tracking();
        was_tracking != is_tracking || is_tracking && (pointer.cursor_hidden || (moved && !on_link))
    }

    fn on_grid_press(&mut self, _press: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        self.menu = None;
        false
    }

    fn on_grid_click(&mut self, click: &GridPress, actions: &mut Vec<OverlayAction>) -> bool {
        let link = self.hover.as_ref().filter(|link| link.visible.contains(&click.cell));
        let Some(link) = link.filter(|_| click.button == MouseButton::Left).cloned() else {
            return false;
        };

        // The default action, if it is possible now. If `Ctrl` is needed to see links at all it
        // cannot mean that as well.
        let direct = click.modifiers.control_key() && !self.config.mods.0.control_key();
        let default = MenuItem::for_target(&link.target, link.position, true)[0];
        let possible = MenuItem::for_target(&link.target, link.position, self.at_prompt);
        if direct && possible.contains(&default) {
            actions.push(default.action(&link.target, link.position, &self.editor));
        } else {
            self.open_menu(link);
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
            self.hover = None;
            self.menu = None;
        }
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        self.resolver.attach(waker);
    }
}

impl Link {
    /// Whether it is still at the same place on the screen.
    fn is_current<T>(&self, terminal: &Term<T>, frame: &FrameInfo) -> bool {
        self.display_offset == frame.display_offset
            && self.columns == frame.columns
            && self.cells.start().line >= terminal.topmost_line()
            && Row::read(terminal, *self.cells.start()).text_in(&self.cells) == self.text
    }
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
    let entity = Entity::Path { path, position: None, expect: Expect::Existing };
    if !is_local(target.host.as_deref(), local_host) || !entity.is_plausible() {
        return None;
    }

    let linked = |i: &usize| {
        let cell = *row.cells(*i..*i + 1).start();
        terminal.grid()[cell].hyperlink().as_ref() == Some(hyperlink)
    };
    let start = (0..index).rev().take_while(linked).last().unwrap_or(index);
    let end = (index..row.text.len()).take_while(linked).last().unwrap_or(index);
    Some(Item { range: start..end + 1, entity })
}

/// Whether a host reported by a shell is this machine. Shells differ in reporting the domain.
fn is_local(host: Option<&str>, local_host: Option<&str>) -> bool {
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
fn is_remote_shell(command: &str) -> bool {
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

fn editor(config: &UiConfig) -> Editor {
    let shell = config.shell().map(|shell| shell.program().to_owned());
    let shell = shell.or_else(|| std::env::var("SHELL").ok());
    Editor::new(config.links.editor.as_deref(), Editor::from_environment(), shell.as_deref())
}

#[cfg(test)]
mod tests;
