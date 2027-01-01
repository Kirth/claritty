//! Clickable output: names of files and directories printed by commands are links.
//!
//! The text under the pointer is read as a path relative to the directory of the command that
//! printed it. If that exists it is shown as a link. The right mouse button opens its menu, a
//! double click or `Ctrl` with a click does the first thing in that menu right away. A single
//! click is left to the terminal, unless the [configuration](config::MenuButton) says that it is
//! the one to open the menu.
//!
//! What the menu does with a shell is put at the prompt. Only `cd` to a directory and `ls -l` of it
//! also run, and commands that only read a resource of Kubernetes, see [`kube`]. They do so only if
//! nothing else is at the prompt.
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
//! Output of `kubectl` names no files but resources in a cluster, which are a matter of [`kube`].
//!
//! Paths in [scopes](alacritty_terminal::term::scopes) on other machines are a matter of [`remote`].
//! Apart from that only paths on this machine can be checked. Shells on other hosts are recognised by
//! the host they report, if they have the shell integration. If not, their output has no links, and
//! all there is to go by is the
//! [command](claritty_core::scope::is_remote_command) which started them here, with its alias
//! expanded. A remote shell hidden in a function or script is not recognised: names in its output
//! are links if they happen to exist in the local directory it was started in.

use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use egui::Rect;
use log::debug;
use winit::event::MouseButton;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::cell::Hyperlink;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{BlockState, OSC_WORKING_DIRECTORY, parse_working_directory};
use claritty_store::local_hostname;

use crate::claritty::overlay::{
    CellRange, ChipDirectory, FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker,
    PointerState,
};
use crate::claritty::remote::files::{Files, Purpose};
use crate::claritty::remote::look::Found;
use crate::config::UiConfig;
use crate::event::EventProxy;

mod card;
pub(super) mod command;
mod config;
mod details;
mod entity;
mod helpers;
pub(super) mod kube;
pub(super) mod menu;
pub(super) mod reader;
mod remote;
pub(super) mod resolve;
mod root;
mod row;
mod rows;

pub(super) use card::format_age;
pub use config::{Links, MenuButton};
pub(super) use entity::is_deceptive;
pub(super) use menu::{MARGIN, SMALL, paint_frame};
pub(super) use menu::{abbreviate_home, format_size, place as place_below};
pub(super) use remote::remote_part;

use crate::claritty::remote::channel::Status;
use card::Card;
use command::{Editor, Place};
use details::Details;
use entity::{Anchor, Entity, Expect, Position};
use helpers::{Item, ListedSize, Listing, generic};
use kube::live::{self, Live};
use kube::{Action, Now, Session, Subject};
use menu::{Header, Item as MenuItem};
use reader::Reader;
use remote::{Access, Origin, RemotePrompt};
use resolve::{Kind, Query, Resolver, Target};
use row::Row;
use rows::Asked;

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
    /// Those on other machines.
    files: Files,
    /// Asks clusters.
    live: Live,
    /// What `kubectl` at the prompt uses, as of the last frame with a link to a resource. `None`
    /// once something was put there.
    now: Option<Now>,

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
    /// Where the shell at the prompt is if that is on another machine, for links from there.
    remote_place: Place,
    /// Something was typed or run since the last frame.
    typed: bool,

    /// Link under the pointer.
    hover: Option<Link>,
    /// As of the last frame it was not known yet whether there is one.
    unresolved: bool,
    /// The pointer is on the name of a directory drawn by another layer, as of the last frame.
    on_chip: bool,
    menu: Option<Menu>,
    /// A row another layer shows that something should be done with.
    asked: Option<Asked>,
    /// For the next `ui`.
    ready: Vec<OverlayAction>,

    /// When the pointer moved to where it is now, link or not. `None` once the user did
    /// something else.
    arrived: Option<Instant>,
    /// Pointer and scroll position as of the last frame.
    looked_at: Option<(Point<usize>, usize)>,
    /// Shown for the link under the pointer.
    card: Option<Details>,
    /// The same for a link to another machine, whose card needs no details.
    show_card: bool,
    /// And for a resource in a cluster.
    resource_card: Option<Card>,
    /// When to look again whether to show it.
    card_wait: Option<Instant>,
    /// When the pointer has been long enough on something that could be a path on another machine.
    rest_wait: Option<Instant>,
}

/// Text in the terminal that is an existing path.
#[derive(Debug, Clone, PartialEq)]
struct Link {
    target: Target,
    position: Option<Position>,
    /// What the command that printed it says about it.
    status: Option<&'static str>,
    /// Set if the path is on another machine.
    remote: Option<Remote>,
    /// Set if it is no path at all. Then there is only the name of the target.
    other: Option<Other>,

    /// Where it is, and what it says there.
    cells: RangeInclusive<Point>,
    text: String,

    /// The same place on the screen, valid as long as nothing scrolls.
    visible: CellRange,
    display_offset: usize,
    columns: usize,
}

/// Something in the output that is not a path.
#[derive(Debug, Clone, PartialEq)]
enum Other {
    Resource(Box<Subject>),
    /// Something to copy.
    Text,
}

/// What is special about a link to something on another machine.
#[derive(Debug, Clone, PartialEq)]
struct Remote {
    origin: Origin,
    /// What the output says about it.
    listing: Option<Arc<Listing>>,
    /// Where the path starts is a guess.
    is_assumed: bool,
    /// Set if there can be access to the files there.
    access: Option<Access>,
    /// What is there. `None` if nobody looked.
    found: Option<Found>,
    /// What is in the way of that.
    problem: Option<String>,
}

struct Menu {
    link: Link,
    selected: usize,
    /// Where another layer shows the link.
    anchor: Option<Rect>,
}

impl LinksLayer {
    pub fn new(config: &UiConfig, files: Files) -> Self {
        let mut layer = Self {
            files,
            live: Live::default(),
            now: None,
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
            remote_place: Place::default(),
            typed: false,
            hover: None,
            unresolved: false,
            on_chip: false,
            menu: None,
            asked: None,
            ready: Vec::new(),
            arrived: None,
            looked_at: None,
            card: None,
            show_card: false,
            resource_card: None,
            card_wait: None,
            rest_wait: None,
        };
        layer.configure_kubectl();
        layer
    }

    fn configure_kubectl(&mut self) {
        self.reader = Reader::default();
        self.reader.kubectl_names.clone_from(&self.config.kubectl_names);
        self.live.set_cache(Duration::from_secs(self.config.kubectl_cache));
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
        self.find_link_at(terminal, frame, pointer)
    }

    /// The same for any cell.
    fn find_link_at<T>(
        &mut self,
        terminal: &Term<T>,
        frame: &FrameInfo,
        pointer: Point<usize>,
    ) -> Option<Link> {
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
        if let Some(block) = block.filter(|block| reader::runs_remotely(terminal, block)) {
            let is_plain = !is_alt_screen && terminal.grid()[point].hyperlink().is_none();
            let possible = self.config.remote && is_plain && !frame.terminal_hint;
            return possible.then(|| self.find_remote(terminal, frame, block, &row, index))?;
        }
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
                if let Some((block, items)) = block.zip(items.as_ref())
                    && let Some(item) = items.iter().find(|item| is_other(item))
                {
                    return self.other_link(terminal, frame, block, &row, item.clone(), None);
                }
                items.unwrap_or_else(|| generic::candidates(&row.text, index))
            },
        };
        readings.retain(|item| item.entity.is_plausible());
        if readings.is_empty() {
            return None;
        }

        let paths = readings.iter().map(|item| {
            let Entity::Path { path, expect, anchor, .. } = &item.entity else { return None };
            Some((path.clone(), *expect, anchor.clone()))
        });
        let query = Query { base, paths: paths.collect::<Option<_>>()? };
        let answer = self.resolver.find(&query);
        self.unresolved = answer.is_none();
        let (found, target) = answer??;
        let Item { range, entity: Entity::Path { position, .. }, status, .. } =
            readings.into_iter().nth(found)?
        else {
            return None;
        };
        // A directory has no lines.
        let position = position.filter(|_| matches!(target.kind, Kind::File { .. }));

        let cells = row.cells(range);
        let visible = visible_cells(frame, &cells)?;
        Some(Link {
            target,
            position,
            status,
            remote: None,
            other: None,
            text: row.text_in(&cells),
            cells,
            visible,
            display_offset: frame.display_offset,
            columns: frame.columns,
        })
    }

    /// Find the link at a character of a line that a shell on another machine printed.
    fn find_remote<T>(
        &mut self,
        terminal: &Term<T>,
        frame: &FrameInfo,
        block: &Block,
        row: &Row,
        index: usize,
    ) -> Option<Link> {
        if self.reader.goes_elsewhere(terminal, block) {
            return None;
        }
        let origin = Origin::of(terminal, block)?;
        let home = origin.home.as_deref();
        let mut base = block.cwd.clone();
        let items = if self.config.helpers {
            base = self.reader.directory(terminal, block, base, home);
            self.reader.items(terminal, block, row, index)
        } else {
            None
        };
        if let Some(item) = items.iter().flatten().find(|item| is_other(item)) {
            return self.other_link(terminal, frame, block, row, item.clone(), Some(origin));
        }

        let is_certain = items.is_some();
        let mut readings = items.unwrap_or_else(|| generic::candidates(&row.text, index));
        readings.retain(|item| item.entity.is_plausible());
        if readings.is_empty() {
            return None;
        }

        // Ask the machine, if that is possible.
        let is_likely = is_certain || readings.iter().any(remote::looks_like_path);
        let channel = remote::channel(&self.files, terminal, block);
        let query = remote::query(&readings, base.as_deref(), home);
        let access = channel.as_ref().ok().cloned().zip(query);
        let access = access.map(|(channel, query)| Access { channel, query });
        if let Some(access) = &access {
            let epoch =
                terminal.blocks().active().map_or(0, |block| block.id.0 << 3 | block.state as u64);
            access.channel.refresh(epoch);
            // Passing over it is no reason to connect.
            let due = self.arrived.map(|arrived| arrived + self.config.hover_delay());
            let is_resting = self.asked.is_some() || due.is_some_and(|due| due <= Instant::now());
            self.rest_wait = due.filter(|_| is_likely && !is_resting);
            match access.channel.look(&access.query, is_likely && is_resting) {
                Some(Some(found)) => {
                    let item = readings.into_iter().nth(found.index)?;
                    return self.found_link(frame, row, item, origin, access.clone(), found);
                },
                Some(None) => return None,
                None => self.unresolved = matches!(access.channel.status(), Status::Ready(_)),
            }
        }
        let problem = remote::describe(&channel);

        // With several readings it takes a look at the files to tell which one is right.
        let item = match &readings[..] {
            [item] if is_certain => item,
            items if !is_certain => items.iter().find(|item| remote::is_place_in_source(item))?,
            _ => return None,
        };

        let (path, is_assumed) = remote::resolve(item, base.as_deref(), home)?;
        let kind = item.listing.as_ref().map_or(Kind::Unverified, |listing| listing.kind());
        let Entity::Path { position, .. } = item.entity else { return None };
        let cells = row.cells(item.range.clone());
        let visible = visible_cells(frame, &cells)?;
        Some(Link {
            target: Target { path, kind },
            position,
            status: item.status,
            remote: Some(Remote {
                listing: item.listing.clone(),
                is_assumed,
                origin,
                access,
                found: None,
                problem,
            }),
            other: None,
            text: row.text_in(&cells),
            cells,
            visible,
            display_offset: frame.display_offset,
            columns: frame.columns,
        })
    }

    /// A link to something that is on another machine for certain.
    fn found_link(
        &self,
        frame: &FrameInfo,
        row: &Row,
        item: Item,
        origin: Origin,
        access: Access,
        found: Found,
    ) -> Option<Link> {
        let kind = remote::kind(&found);
        let path = found.path.to_str()?.to_owned();
        let Entity::Path { position, .. } = item.entity else { return None };
        let cells = row.cells(item.range);
        let visible = visible_cells(frame, &cells)?;
        Some(Link {
            target: Target { path, kind },
            position: position.filter(|_| matches!(kind, Kind::File { .. })),
            status: item.status,
            remote: Some(Remote {
                listing: item.listing,
                is_assumed: false,
                origin,
                access: Some(access),
                found: Some(found),
                problem: None,
            }),
            other: None,
            text: row.text_in(&cells),
            cells,
            visible,
            display_offset: frame.display_offset,
            columns: frame.columns,
        })
    }

    /// A link to something that is not a path, which the output of a block names.
    fn other_link<T>(
        &mut self,
        terminal: &Term<T>,
        frame: &FrameInfo,
        block: &Block,
        row: &Row,
        item: Item,
        origin: Option<Origin>,
    ) -> Option<Link> {
        if !item.entity.is_plausible() {
            return None;
        }
        let (name, other) = match item.entity {
            Entity::Path { .. } => return None,
            Entity::Text(text) => (text, Other::Text),
            Entity::Resource { resource, row } => {
                let parsed = self.reader.parsed(terminal, block)?;
                let command = helpers::kubectl::parse(parsed)?;
                let session = Arc::new(Session::of(terminal, block, parsed, &command)?);
                let name = resource.reference();
                let subject = Subject { resource, row, session, origin };
                (name, Other::Resource(Box::new(subject)))
            },
        };
        let cells = row.cells(item.range);
        let visible = visible_cells(frame, &cells)?;
        Some(Link {
            target: Target { path: name, kind: Kind::Unverified },
            position: None,
            status: None,
            remote: None,
            other: Some(other),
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
            remote: None,
            other: None,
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
        self.typed = false;

        if self.menu.as_ref().is_some_and(|menu| !menu.link.is_current(terminal, frame)) {
            self.menu = None;
        }

        if self.files.has_channels() {
            self.files.retain(|route| route.is_open(terminal));
        }

        self.unresolved = false;
        self.rest_wait = None;
        self.on_chip = frame.chip_directory.is_some();
        let link = self.find_link(terminal, frame);
        let looked_at = frame.pointer.map(|pointer| (pointer, frame.display_offset));
        let previous = std::mem::replace(&mut self.looked_at, looked_at);
        self.check_arrival(previous, link.as_ref());
        self.hover = link;
        if self.hover.is_some() || self.menu.is_some() || self.asked.is_some() {
            let home = self.home.as_deref().map(Path::new);
            self.place = Place::of(terminal, self.local_host.as_deref(), home);
            self.remote_place = Place::of_remote(terminal);
            self.now = Some(Now::of(terminal));
        }
        if let Some(menu) = &mut self.menu
            && let Some(block) = terminal.block_at(menu.link.cells.start().line)
            && let Some(old) = menu.link.origin_mut()
            && let Some(origin) = terminal.block(block).and_then(|b| Origin::of(terminal, b))
        {
            // The shell may have moved on while the menu is open.
            *old = origin;
        }
        self.look_at_row(terminal, frame);
        if let Some(menu) = &mut self.menu {
            menu.look();
        }
        self.update_card();
        self.update_resource_card(terminal);

        if frame.pointer.is_none() && self.asked.is_none() {
            self.resolver.cancel();
            self.live.cancel();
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
        (self.card, self.card_wait, self.show_card) = (None, None, false);
        let Some((due, link)) = self.card_due().zip(self.hover.as_ref()) else { return };
        if link.other.is_some() {
            return;
        }

        if link.remote.is_some() {
            self.show_card = Instant::now() >= due;
            self.card_wait = (!self.show_card).then_some(due);
            return;
        }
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

    /// Show the card of a resource if it is time, and ask the cluster a bit later.
    fn update_resource_card<T>(&mut self, terminal: &Term<T>) {
        self.resource_card = None;
        let Some(arrived) = self.arrived else { return };
        let Some((due, link)) = self.card_due().zip(self.hover.as_ref()) else { return };
        let Some(Other::Resource(subject)) = &link.other else { return };
        let now = Instant::now();
        if now < due {
            self.card_wait = Some(due);
            return;
        }
        let ask = due.max(arrived + live::DWELL);
        let answer = if !self.config.kubectl_live {
            live::Answer::Nothing
        } else if now < ask {
            self.card_wait = Some(ask);
            live::Answer::Loading
        } else {
            let block = terminal.block_at(link.cells.start().line);
            let block = block.and_then(|id| terminal.block(id));
            let channel = subject.origin.as_ref().zip(block);
            let channel = channel.map(|(_, block)| remote::channel(&self.files, terminal, block));
            self.live.look(subject, channel, arrived)
        };
        self.resource_card = Some(subject.card(&answer));
    }

    /// The user turned to something else. Returns whether there was a card.
    fn dismiss_card(&mut self) -> bool {
        (self.arrived, self.card_wait) = (None, None);
        self.card.take().is_some()
            | self.resource_card.take().is_some()
            | std::mem::take(&mut self.show_card)
    }

    fn hide(&mut self) {
        self.hover = None;
        self.unresolved = false;
        self.on_chip = false;
        self.menu = None;
        self.forget_row();
        self.dismiss_card();
    }

    /// Do what comes first in the menu of a link. Show the menu if that is not possible now.
    fn activate(&mut self, link: Link, actions: &mut Vec<OverlayAction>) {
        match &link.other {
            Some(Other::Text) => return self.open_menu(link),
            Some(Other::Resource(subject)) => {
                let at_prompt = self.is_at_prompt_of(subject);
                if at_prompt && subject.problem(self.now.as_ref()).is_none() {
                    self.dismiss_card();
                    self.carry_out_for(subject, Action::Describe, actions);
                } else {
                    self.open_menu(link);
                }
                return;
            },
            None => (),
        }
        if let Some(remote) = &link.remote {
            let items = remote.items(&link.target, link.position);
            // Only what it does with a prompt says what it is.
            let is_known = link.target.kind != Kind::Unverified || link.position.is_some();
            let is_possible = remote.found.is_some() || remote.origin.at_prompt();
            match items.first() {
                Some(item) if is_known && is_possible => {
                    self.dismiss_card();
                    self.carry_out(*item, &link, actions);
                },
                _ => self.open_menu(link),
            }
            return;
        }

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

    /// The same for the prompt of the shell on the machine a path is on.
    fn runs_there(&self, origin: &Origin) -> bool {
        let is_empty = matches!(origin.prompt, RemotePrompt::Showing { is_empty: true });
        self.config.execute && is_empty && !self.typed
    }

    /// Whether the prompt that is showing is where a command for a resource can go.
    fn is_at_prompt_of(&self, subject: &Subject) -> bool {
        subject.origin.as_ref().map_or(self.at_prompt, Origin::at_prompt)
    }

    /// Whether commands for it that only look at something run right away.
    fn runs_for(&self, subject: &Subject) -> bool {
        subject.origin.as_ref().map_or(self.runs_commands(), |origin| self.runs_there(origin))
    }

    /// Do something with a resource.
    fn carry_out_for(
        &mut self,
        subject: &Subject,
        action: Action,
        actions: &mut Vec<OverlayAction>,
    ) {
        let runs = self.runs_for(subject);
        // The shell may have changed since the last frame.
        let now = self.now.as_ref().filter(|_| !self.typed);
        if subject.carry_out(action, now, runs, actions) {
            self.typed = true;
            self.prompt_empty = false;
            self.now = None;
        }
    }

    /// Do what an item of the menu says.
    fn carry_out(&mut self, item: MenuItem, link: &Link, actions: &mut Vec<OverlayAction>) {
        if let Some(remote) = &link.remote {
            if item == MenuItem::CopyAddress {
                let address = remote.origin.address().unwrap_or_default();
                let path = format!("{address}:{}", link.target.path);
                actions.push(OverlayAction::CopyToClipboard(path));
                return;
            }
            let purpose = match item {
                MenuItem::Open => Some(Purpose::Open(link.position.map(|position| position.line))),
                MenuItem::Download => Some(Purpose::Copy(None)),
                MenuItem::CopyHere => Some(Purpose::Copy(remote.origin.local_directory.clone())),
                _ => None,
            };
            if let Some(purpose) = purpose {
                if let Some((access, found)) = remote.access.as_ref().zip(remote.found.as_ref()) {
                    let (place, path) = (remote.origin.place(), found.path.clone());
                    self.files.get(&access.channel, place, path, purpose);
                }
                return;
            }
            // The shell may have been left since the last frame.
            if item.needs_prompt() && self.typed {
                actions.push(item.action(
                    &link.target,
                    link.position,
                    &self.editor,
                    &Place::default(),
                ));
                return;
            }
            let runs = self.runs_there(&remote.origin);
            let place = &self.remote_place;
            if carry_out(item, &link.target, link.position, &self.editor, place, runs, actions) {
                self.typed = true;
                self.remote_place = Place::default();
            }
            return;
        }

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
        if link.remote.is_none() && link.target.kind == Kind::Directory {
            self.resolver.count_entries(link.target.path.as_ref());
        }
        self.dismiss_card();
        // A click is a reason to connect.
        if let Some(remote) = &link.remote
            && let Some(access) = remote.access.as_ref().filter(|_| remote.found.is_none())
        {
            let _ = access.channel.look(&access.query, true);
        }
        self.menu = Some(Menu { link, selected: 0, anchor: None });
    }
}

impl OverlayLayer for LinksLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        self.update(terminal, frame);
    }

    fn visible(&self) -> bool {
        self.menu.is_some()
            || self.card.is_some()
            || self.resource_card.is_some()
            || self.show_card
            || !self.ready.is_empty()
    }

    fn wake_after(&self) -> Option<Duration> {
        let due = [self.card_wait, self.rest_wait, self.row_deadline()].into_iter().flatten().min();
        due.map(|due| due.saturating_duration_since(Instant::now()))
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        actions.append(&mut self.ready);
        self.dismiss_outside(ctx);
        if self.menu.is_none()
            && let Some((card, link)) = self.resource_card.as_ref().zip(self.hover.as_ref())
        {
            card.clone().show(ctx, frame, link.rects(frame));
            return;
        }
        if let Some(Menu { link, .. }) = &self.menu
            && let Some(Other::Resource(subject)) = &link.other
        {
            let (subject, rects) = (subject.clone(), link.rects(frame));
            let runs = self.runs_for(&subject);
            let now = self.now.as_ref();
            let at_prompt = self.is_at_prompt_of(&subject) && subject.problem(now).is_none();
            let items: Vec<_> = subject
                .actions(at_prompt)
                .into_iter()
                .map(|action| (action, action.label(runs)))
                .collect();
            let header = subject.header(now);
            let Some(Menu { selected, .. }) = &mut self.menu else { return };
            if let Some(action) = menu::show(ctx, frame, rects, header, &items, selected) {
                self.carry_out_for(&subject, action, actions);
                actions.push(OverlayAction::Close);
            }
            return;
        }
        if self.menu.is_none()
            && self.show_card
            && let Some(link) = &self.hover
            && let Some(remote) = &link.remote
        {
            let card = remote.card(link).with_context(link.position, link.status);
            card.show(ctx, frame, link.rects(frame));
            return;
        }
        let remote = self.menu.as_ref().and_then(|menu| menu.link.remote.clone());
        let runs = match &remote {
            Some(remote) => self.runs_there(&remote.origin),
            None => self.runs_commands(),
        };
        let Some(Menu { link, selected, anchor }) = &mut self.menu else {
            if let Some((link, details)) = self.hover.as_ref().zip(self.card.as_ref()) {
                let path = &link.target.path;
                let card = Card::new(path, details, self.home.as_deref(), SystemTime::now());
                let card = card.with_context(link.position, link.status);
                card.show(ctx, frame, link.rects(frame));
            }
            return;
        };
        let Link { target, position, .. } = &*link;

        let (header, items) = match &remote {
            Some(remote) => {
                let origin = &remote.origin;
                let entries =
                    remote.found.as_ref().and_then(|found| remote::details(found).entries);
                let header = Header::new(target, *position, entries, origin.home.as_deref());
                (header.on_other_host(origin), remote.items(target, *position))
            },
            None => {
                let entries = self.resolver.entries(target.path.as_ref());
                let mut header = Header::new(target, *position, entries, self.home.as_deref());
                let mut items = MenuItem::for_target(target, *position, self.at_prompt);
                if link.other.is_some() {
                    header.facts = "text".into();
                    items = vec![MenuItem::CopyText];
                }
                (header, items)
            },
        };
        let items: Vec<_> =
            items.into_iter().map(|item| (item, item.label(target, *position, runs))).collect();

        let rects = anchor.map_or_else(|| link.rects(frame), |anchor| (anchor, anchor));
        if let Some(item) = menu::show(ctx, frame, rects, header, &items, selected) {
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
            // That selects it.
            (MouseButton::Left, 2) if matches!(link.other, Some(Other::Text)) => return false,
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
        self.typed = true;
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
        // Another layer covers the text.
        if self.menu.as_ref().is_some_and(|menu| menu.anchor.is_some()) {
            return None;
        }
        let link = self.menu.as_ref().map(|menu| &menu.link).or(self.hover.as_ref());
        link.map(|link| &link.visible)
    }

    fn link_is_tentative(&self) -> bool {
        let link = self.menu.as_ref().map(|menu| &menu.link).or(self.hover.as_ref());
        let remote = link.and_then(|link| link.remote.as_ref());
        remote.is_some_and(|remote| remote.found.is_none())
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.config = config.links.clone();
        self.configure_kubectl();
        self.editor = editor(config);
        if !self.config.enabled {
            self.hide();
        } else if !self.config.hover_card {
            self.dismiss_card();
        }
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        self.resolver.attach(waker);
        self.live.attach(waker);
    }
}

impl Menu {
    /// Learn what is there in the meantime.
    fn look(&mut self) {
        let Some(remote) = &mut self.link.remote else { return };
        let Some(access) = remote.access.as_ref().filter(|_| remote.found.is_none()) else {
            return;
        };
        let found = access.channel.look(&access.query, false).flatten();
        let path = found.as_ref().and_then(|found| found.path.to_str()).map(str::to_owned);
        // With several readings it may be another one than that which the menu is for.
        let Some((found, path)) =
            found.zip(path).filter(|(_, path)| *path == self.link.target.path)
        else {
            return;
        };
        let before = remote.items(&self.link.target, self.link.position);
        self.link.target = Target { path, kind: remote::kind(&found) };
        remote.found = Some(found);
        // What is selected stays so, as Enter may be about to be pressed.
        let after = remote.items(&self.link.target, self.link.position);
        let selected = before.get(self.selected);
        let selected = after.iter().position(|item| Some(item) == selected);
        self.selected = selected.unwrap_or(after.len().saturating_sub(1));
    }
}

impl Link {
    /// Where the shell on another machine is that printed it.
    fn origin_mut(&mut self) -> Option<&mut Origin> {
        match (&mut self.remote, &mut self.other) {
            (Some(remote), _) => Some(&mut remote.origin),
            (None, Some(Other::Resource(subject))) => subject.origin.as_mut(),
            _ => None,
        }
    }
}

/// Whether an item is not a path.
fn is_other(item: &Item) -> bool {
    !matches!(item.entity, Entity::Path { .. })
}

impl Remote {
    fn items(&self, target: &Target, position: Option<Position>) -> Vec<MenuItem> {
        let mut items = MenuItem::for_remote(target, position, &self.origin, self.found.is_some());
        if self.origin.local_directory.is_none() {
            items.retain(|item| *item != MenuItem::CopyHere);
        }
        items
    }

    fn card(&self, link: &Link) -> Card {
        let home = self.origin.home.as_deref();
        if let Some(found) = &self.found {
            let details = remote::details(found);
            let card = Card::new(&link.target.path, &details, home, SystemTime::now());
            return card.on_host(self.origin.label(), None);
        }
        let mut card = Card::listed(&link.target.path, self.listing.as_deref(), home);
        if self.is_assumed {
            card.facts += ", taken to be below the working directory";
        }
        card.on_host(self.origin.label(), self.problem.clone())
    }
}

impl Listing {
    /// What the output says a name is. Nothing says what a symbolic link leads to.
    fn kind(&self) -> Kind {
        let executable = self.mode.chars().skip(1).any(|c| "xst".contains(c));
        match self.mode.chars().next() {
            Some('d') => Kind::Directory,
            Some('-') => {
                let size = match self.size {
                    ListedSize::Bytes(size) => size,
                    _ => 0,
                };
                Kind::File { size, executable }
            },
            Some('l') | None => Kind::Unverified,
            Some(_) => Kind::Special,
        }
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
                block.state == BlockState::Prompt
                    && is_local(block.host.as_deref(), local_host)
                    && !terminal.current_scope().chain.iter().any(|level| level.kind.is_remote())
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

pub(super) fn editor(config: &UiConfig) -> Editor {
    let shell = config.shell().map(|shell| shell.program().to_owned());
    let shell = shell.or_else(|| std::env::var("SHELL").ok());
    Editor::new(config.links.editor.as_deref(), Editor::from_environment(), shell.as_deref())
}

#[cfg(test)]
mod tests;
