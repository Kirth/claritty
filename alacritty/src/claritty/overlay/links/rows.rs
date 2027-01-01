//! Links in rows of output that another layer shows, like the panel for tables.
//!
//! That layer knows nothing about entities. It tells which cells of the grid could be one, and they are
//! read as if the pointer was there. So whatever a helper finds in the terminal works there as well.

use std::time::{Duration, Instant};

use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::Term;

use crate::claritty::overlay::links::{Link, LinksLayer, menu};
use crate::claritty::overlay::table::RowRequest;
use crate::claritty::overlay::table::source::row_text;
use crate::claritty::overlay::{FrameInfo, OverlayAction};

/// How long to wait for an answer about a cell.
const PATIENCE: Duration = Duration::from_secs(1);

pub(super) struct Asked {
    request: RowRequest,
    /// The cell that is being looked up.
    next: usize,
    /// When to go on with the next one.
    deadline: Instant,
}

impl LinksLayer {
    /// Do something with the first link among some cells. Without one the answer is
    /// [`OverlayAction::NothingInRow`].
    pub fn use_row(&mut self, request: RowRequest) {
        self.menu = None;
        self.asked = Some(Asked { request, next: 0, deadline: Instant::now() + PATIENCE });
    }

    pub(super) fn row_deadline(&self) -> Option<Instant> {
        self.asked.as_ref().map(|asked| asked.deadline)
    }

    /// Give up on a row.
    pub(super) fn forget_row(&mut self) {
        if let Some(asked) = self.asked.take() {
            self.ready.push(OverlayAction::NothingInRow { is_menu: asked.request.is_menu });
        }
    }

    /// Look for a link in the row that was asked for.
    pub(super) fn look_at_row<T>(&mut self, terminal: &Term<T>, frame: &FrameInfo) {
        while let Some(asked) = &self.asked {
            let request = &asked.request;
            let found = row_text(terminal, request.block, request.row);
            let line = found.filter(|(_, text)| *text == request.text).map(|(line, _)| line);
            let cell = request.cells.get(asked.next).filter(|_| self.config.enabled);
            let Some((line, (row, column))) = line.zip(cell.copied()) else {
                self.forget_row();
                return;
            };
            let point = Point::new(line + (row - request.row), Column(column));
            let (is_late, is_menu) = (asked.deadline <= Instant::now(), request.is_menu);
            let rect = request.rect;

            let before = std::mem::take(&mut self.unresolved);
            let link = self.link_at_point(terminal, frame, point);
            let is_waiting = std::mem::replace(&mut self.unresolved, before);
            if let Some(link) = link {
                self.asked = None;
                let mut actions = Vec::new();
                if is_menu {
                    self.open_menu(link)
                } else {
                    self.activate(link, &mut actions)
                }
                self.ready.append(&mut actions);
                if let Some(menu) = &mut self.menu {
                    menu.anchor = Some(rect);
                }
                return;
            }
            if is_waiting && !is_late {
                return;
            }
            if let Some(asked) = &mut self.asked {
                asked.next += 1;
                asked.deadline = Instant::now() + PATIENCE;
            }
        }
    }

    /// The link at a point of the grid, which does not have to be on the screen.
    fn link_at_point<T>(
        &mut self,
        terminal: &Term<T>,
        frame: &FrameInfo,
        point: Point,
    ) -> Option<Link> {
        // As if the terminal was scrolled there.
        let mut there = frame.clone();
        there.display_offset = usize::try_from(-point.line.0).unwrap_or(0);
        there.pointer = there.grid_to_viewport(point);
        (there.pointer_covered, there.chip_directory, there.terminal_hint) = (false, None, false);
        let mut link = self.find_link_at(terminal, &there, there.pointer?)?;
        link.display_offset = frame.display_offset;
        Some(link)
    }

    /// Close the menu of a row after a press next to it, which the terminal does not get.
    pub(super) fn dismiss_outside(&mut self, ctx: &egui::Context) {
        if !self.menu.as_ref().is_some_and(|menu| menu.anchor.is_some()) {
            return;
        }
        let pressed = ctx.input(|input| {
            input.pointer.any_pressed().then(|| input.pointer.interact_pos()).flatten()
        });
        let is_outside = |pos| ctx.layer_id_at(pos).is_none_or(|layer| layer.id != menu::area_id());
        if pressed.is_some_and(is_outside) {
            self.menu = None;
        }
    }
}
