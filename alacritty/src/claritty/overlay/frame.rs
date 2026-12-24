//! Per-frame geometry handed to overlay layers, and grid <-> egui coordinate conversion.

use egui::{Pos2, Rect, pos2, vec2};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term;

use crate::claritty::overlay::ChipDirectory;
use crate::claritty::overlay::theme::Theme;
use crate::claritty::row_offsets::RowOffsets;
use crate::display::SizeInfo;

/// Geometry of the window and terminal grid for the frame being drawn.
///
/// All sizes are stored in physical pixels, exactly as Alacritty's renderer uses them. egui works
/// in logical *points*; use the helpers to convert, they take care of the scale factor.
///
/// Grid positions come in two flavours, matching `alacritty_terminal`:
///  - a *viewport point* (`Point<usize>`): line `0` is the topmost visible line,
///  - a *grid point* (`Point`, signed line): line `0` is the top of the active screen, negative
///    lines are in the scrollback. These stay attached to the same text while the user scrolls.
#[derive(Debug, Clone)]
pub struct FrameInfo {
    /// Window width in physical pixels.
    pub width: f32,
    /// Window height in physical pixels.
    pub height: f32,
    /// Cell width in physical pixels.
    pub cell_width: f32,
    /// Cell height in physical pixels.
    pub cell_height: f32,
    /// Horizontal padding between the window edge and the grid, physical pixels.
    pub padding_x: f32,
    /// Vertical padding between the window edge and the grid, physical pixels.
    pub padding_y: f32,
    /// How far rows are moved to the right. [`Self::span_rect`] and the like take care of that.
    pub row_offsets: RowOffsets,
    /// Space for that at the right of the grid, physical pixels.
    pub reserved_width: f32,
    /// Number of visible grid lines.
    pub screen_lines: usize,
    /// Number of grid columns.
    pub columns: usize,
    /// Physical pixels per egui point (the window's scale factor).
    pub pixels_per_point: f32,
    /// How many lines the viewport is scrolled up into the scrollback.
    pub display_offset: usize,
    /// Visible terminal cell under the pointer, `None` while the pointer is over the overlay or
    /// outside of the grid. Moving it causes a frame only if a layer
    /// [asks for one](super::OverlayLayer::on_pointer_change).
    pub pointer: Option<Point<usize>>,
    /// The cell under the pointer is [covered](super::OverlayLayer::covers) by a layer registered
    /// before this one.
    pub pointer_covered: bool,
    /// What covers the cell under the pointer stands for this directory.
    pub chip_directory: Option<ChipDirectory>,
    /// Alacritty's search is open. Matches can be on any row, and the topmost row shows an
    /// indicator on the right.
    pub search_active: bool,
    /// One of Alacritty's own hints (URLs, `OSC 8` links) is highlighted under the pointer.
    pub terminal_hint: bool,
    /// The [status bar](super::StatusBarLayer), in points. It is outside of the grid, at the top
    /// or bottom edge of the window.
    pub status_bar: Option<Rect>,
    /// Columns at the right edge covered by layers registered before this one, to keep clear of.
    /// See [`OverlayLayer::reserved_columns`](super::OverlayLayer::reserved_columns).
    pub reserved_columns: usize,
    /// Colors and fonts derived from the terminal configuration.
    pub theme: Theme,
}

/// Viewport cell at a window position in physical pixels, if it is on the grid.
pub(super) fn cell_at_physical(
    size: &SizeInfo,
    offsets: &RowOffsets,
    x: f32,
    y: f32,
) -> Option<Point<usize>> {
    let x = offsets.unshift(size, x, y);
    let column = ((x - size.padding_x()) / size.cell_width()).floor();
    let line = ((y - size.padding_y()) / size.cell_height()).floor();
    let on_grid = (0. ..size.columns() as f32).contains(&column)
        && (0. ..size.screen_lines() as f32).contains(&line);
    on_grid.then(|| Point::new(line as usize, Column(column as usize)))
}

impl FrameInfo {
    pub fn new(
        size: &SizeInfo,
        pixels_per_point: f32,
        display_offset: usize,
        theme: Theme,
    ) -> Self {
        let pixels_per_point = pixels_per_point.max(f32::EPSILON);
        let status_bar = size.status_bar().map(|(y, height)| {
            let size = vec2(size.width(), height) / pixels_per_point;
            Rect::from_min_size(pos2(0., y / pixels_per_point), size)
        });
        Self {
            width: size.width(),
            height: size.height(),
            cell_width: size.cell_width(),
            cell_height: size.cell_height(),
            padding_x: size.padding_x(),
            padding_y: size.padding_y(),
            row_offsets: RowOffsets::NONE,
            reserved_width: size.reserved_width(),
            screen_lines: size.screen_lines(),
            columns: size.columns(),
            pixels_per_point,
            display_offset,
            pointer: None,
            pointer_covered: false,
            chip_directory: None,
            search_active: false,
            terminal_hint: false,
            status_bar,
            reserved_columns: 0,
            theme,
        }
    }

    /// The whole window, in points.
    pub fn screen_rect(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(self.width, self.height) / self.pixels_per_point)
    }

    /// The area covered by the terminal grid (without padding) as far as rows are not moved, in
    /// points.
    pub fn grid_rect(&self) -> Rect {
        self.px_rect(
            self.padding_x,
            self.padding_y,
            self.columns as f32 * self.cell_width,
            self.screen_lines as f32 * self.cell_height,
        )
    }

    /// Size of one cell, in points.
    pub fn cell_size(&self) -> egui::Vec2 {
        vec2(self.cell_width, self.cell_height) / self.pixels_per_point
    }

    /// Rectangle of the cell at a viewport point, in points.
    ///
    /// The point is not clamped: a column or line past the grid yields a rectangle outside of it.
    pub fn cell_rect(&self, point: Point<usize>) -> Rect {
        self.span_rect(point.line, point.column.0, point.column.0 + 1)
    }

    /// Rectangle covering columns `start..end` of one viewport line, in points.
    ///
    /// Use it to anchor something to a word: `span_rect(line, start, end).left_bottom()` is where
    /// a menu below the word goes.
    pub fn span_rect(&self, line: usize, start: usize, end: usize) -> Rect {
        let end = end.max(start);
        self.px_rect(
            self.row_x(line) + start as f32 * self.cell_width,
            self.padding_y + line as f32 * self.cell_height,
            (end - start) as f32 * self.cell_width,
            self.cell_height,
        )
    }

    /// Left edge of the first cell of a viewport line, in physical pixels.
    pub fn row_x(&self, line: usize) -> f32 {
        self.padding_x + f32::from(self.row_offsets.get(line))
    }

    /// Viewport cell under a position in points, `None` outside of the grid.
    #[allow(dead_code, reason = "API for feature layers, not used by the demo")]
    pub fn cell_at(&self, pos: Pos2) -> Option<Point<usize>> {
        let y = (pos.y * self.pixels_per_point - self.padding_y) / self.cell_height;
        let x = (pos.x * self.pixels_per_point - self.row_x(y as usize)) / self.cell_width;
        if !(x >= 0. && y >= 0.) {
            return None;
        }

        let (column, line) = (x as usize, y as usize);
        (column < self.columns && line < self.screen_lines)
            .then(|| Point::new(line, Column(column)))
    }

    /// Viewport point of a grid point, `None` when it is scrolled out of view.
    pub fn grid_to_viewport(&self, point: Point) -> Option<Point<usize>> {
        term::point_to_viewport(self.display_offset, point)
            .filter(|point| point.line < self.screen_lines)
    }

    /// Grid point of a viewport point.
    pub fn viewport_to_grid(&self, point: Point<usize>) -> Point {
        term::viewport_to_point(self.display_offset, point)
    }

    /// Convert a rectangle in physical pixels to points.
    pub fn px_rect(&self, x: f32, y: f32, width: f32, height: f32) -> Rect {
        let ppp = self.pixels_per_point;
        Rect::from_min_size(pos2(x / ppp, y / ppp), vec2(width / ppp, height / ppp))
    }

    /// Convert a rectangle in points to whole physical pixels `(x, y, width, height)`, rounded
    /// outwards and clamped to the window. `None` if nothing of it is inside the window.
    pub fn rect_to_px(&self, rect: Rect) -> Option<(i32, i32, i32, i32)> {
        let ppp = self.pixels_per_point;
        let x0 = (rect.min.x * ppp).floor().max(0.);
        let y0 = (rect.min.y * ppp).floor().max(0.);
        let x1 = (rect.max.x * ppp).ceil().min(self.width);
        let y1 = (rect.max.y * ppp).ceil().min(self.height);
        let rect = (x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32);
        (x1 > x0 && y1 > y0).then_some(rect)
    }
}

impl Dimensions for FrameInfo {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::index::Line;

    /// 80x24 grid of 10x20 px cells with 5/7 px padding at scale factor 2.
    fn frame() -> FrameInfo {
        let size = SizeInfo::new(810., 494., 10., 20., 5., 7., false);
        assert_eq!((size.columns(), size.screen_lines()), (80, 24));
        FrameInfo::new(&size, 2., 3, Theme::default())
    }

    #[test]
    fn cell_rect_is_in_points() {
        let frame = frame();
        let rect = frame.cell_rect(Point::new(0, Column(0)));
        assert_eq!(rect, Rect::from_min_size(pos2(2.5, 3.5), vec2(5., 10.)));

        let rect = frame.cell_rect(Point::new(2, Column(4)));
        assert_eq!(rect.min, pos2((5. + 40.) / 2., (7. + 40.) / 2.));
        assert_eq!(frame.cell_size(), vec2(5., 10.));
    }

    #[test]
    fn span_rect_covers_columns() {
        let frame = frame();
        let rect = frame.span_rect(1, 3, 7);
        assert_eq!(rect.width(), 4. * 5.);
        assert_eq!(rect.left_top(), frame.cell_rect(Point::new(1, Column(3))).left_top());
        assert_eq!(rect.right_bottom(), frame.cell_rect(Point::new(1, Column(6))).right_bottom());

        // Reversed spans are empty, not negative.
        assert_eq!(frame.span_rect(1, 7, 3).width(), 0.);
    }

    #[test]
    fn cell_at_round_trips() {
        let frame = frame();
        for point in
            [Point::new(0, Column(0)), Point::new(5, Column(17)), Point::new(23, Column(79))]
        {
            let rect = frame.cell_rect(point);
            assert_eq!(frame.cell_at(rect.center()), Some(point));
            assert_eq!(frame.cell_at(rect.min), Some(point));
            // Just inside the bottom-right edge still belongs to this cell.
            assert_eq!(frame.cell_at(rect.max - vec2(0.01, 0.01)), Some(point));
        }
    }

    #[test]
    fn indented_rows() {
        let size = SizeInfo::new(810., 494., 10., 20., 5., 7., false);
        let mut frame = frame();
        frame.row_offsets = RowOffsets::with_levels(vec![0, 8, 15], &[0, 1, 2]);
        for (line, x) in [(0, 5.), (1, 13.), (2, 20.), (3, 5.)] {
            let rect = frame.span_rect(line, 0, 4);
            assert_eq!((rect.min.x * 2., rect.width() * 2.), (x, 40.));
            for column in [0, 7, 70] {
                let point = Point::new(line, Column(column));
                let pos = frame.cell_rect(point).center();
                assert_eq!(frame.cell_at(pos), Some(point));
                let at = cell_at_physical(&size, &frame.row_offsets, 2. * pos.x, 2. * pos.y);
                assert_eq!(at, Some(point));
            }
            // Left of the text there are no cells.
            let y = rect.center().y;
            assert_eq!(frame.cell_at(pos2((x - 1.) / 2., y)), None);
            assert_eq!(cell_at_physical(&size, &frame.row_offsets, x - 1., 2. * y), None);
        }
    }

    #[test]
    fn cell_at_outside_grid() {
        let frame = frame();
        // Padding.
        assert_eq!(frame.cell_at(pos2(1., 1.)), None);
        assert_eq!(frame.cell_at(pos2(-10., 20.)), None);
        // Right of the last column and below the last line.
        let last = frame.cell_rect(Point::new(23, Column(79)));
        assert_eq!(frame.cell_at(pos2(last.max.x + 0.1, last.center().y)), None);
        assert_eq!(frame.cell_at(pos2(last.center().x, last.max.y + 0.1)), None);
    }

    #[test]
    fn grid_viewport_conversion_follows_display_offset() {
        let frame = frame();
        // Display offset 3: grid line -3 is the top of the viewport.
        assert_eq!(
            frame.grid_to_viewport(Point::new(Line(-3), Column(2))),
            Some(Point::new(0, Column(2)))
        );
        assert_eq!(frame.grid_to_viewport(Point::new(Line(-4), Column(2))), None);
        assert_eq!(
            frame.grid_to_viewport(Point::new(Line(20), Column(0))),
            Some(Point::new(23, Column(0)))
        );
        assert_eq!(frame.grid_to_viewport(Point::new(Line(21), Column(0))), None);

        let point = Point::new(7, Column(9));
        assert_eq!(frame.grid_to_viewport(frame.viewport_to_grid(point)), Some(point));
    }

    #[test]
    fn rect_to_px_rounds_out_and_clamps() {
        let frame = frame();
        assert_eq!(
            frame.rect_to_px(Rect::from_min_max(pos2(1.2, 1.2), pos2(2.2, 3.))),
            Some((2, 2, 3, 4))
        );
        assert_eq!(
            frame.rect_to_px(Rect::from_min_max(pos2(-5., -5.), pos2(1000., 1000.))),
            Some((0, 0, 810, 494))
        );
        assert_eq!(frame.rect_to_px(Rect::from_min_max(pos2(500., 0.), pos2(600., 10.))), None);
        assert_eq!(frame.rect_to_px(Rect::NOTHING), None);
    }

    #[test]
    fn physical_cell_lookup() {
        let size = SizeInfo::new(210., 110., 10., 20., 5., 5., false);
        let cell_at = |x, y| cell_at_physical(&size, &RowOffsets::NONE, x, y);
        assert_eq!(cell_at(5., 5.), Some(Point::new(0, Column(0))));
        assert_eq!(cell_at(24.9, 44.9), Some(Point::new(1, Column(1))));
        assert_eq!(cell_at(4.9, 5.), None);
        assert_eq!(cell_at(5., 105.), None);
        assert_eq!(cell_at(205., 5.), None);
    }
}
