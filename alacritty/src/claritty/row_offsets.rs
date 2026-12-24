//! Rows of shells inside of shells are drawn further to the right.
//!
//! The grid knows nothing of that: a [scope](alacritty_terminal::term::scopes) is entered in the
//! middle of the screen, and what is above stays as it is. So columns are the same as always, and
//! only where they are in the window depends on the row. [`RowOffsets`] is the one place that says
//! by how many pixels, for everything that converts between cells and pixels: the renderer, the
//! mouse, the overlay and the damage.
//!
//! Room for that is [reserved](SizeInfo::reserve_columns) at the right of the grid all the time, so
//! entering a scope does not resize what runs in the terminal.

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::TermMode;

use crate::claritty::shell_integration::ScopesConfig;
use crate::display::SizeInfo;

/// How far the visible rows are moved to the right.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RowOffsets {
    /// For every visible row, or empty if none is moved.
    rows: Vec<RowOffset>,

    /// Pixels at each level that is told apart, starting with the first shell.
    levels: Vec<u16>,

    /// Number of lines down to the last one that belongs to a block.
    used: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RowOffset {
    pixels: u16,
    level: u8,
    is_current: bool,
    /// Which of the scopes around it are production, as bits, the outermost one first.
    production: u16,
}

/// Rows at the same level or deeper, for a line along them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guide {
    /// Offset of the level around them, in pixels.
    pub offset: u16,

    /// First and last line of the viewport.
    pub first: usize,
    pub last: usize,

    /// Whether this is the innermost scope that is open.
    pub is_current: bool,

    /// Whether commands along it run in production.
    pub is_production: bool,
}

impl RowOffsets {
    /// Nothing is moved.
    pub const NONE: Self = Self { rows: Vec::new(), levels: Vec::new(), used: 0 };

    /// Look up which rows are visible and what they belong to.
    ///
    /// Without any scopes this does nothing.
    pub fn update<T>(&mut self, term: &Term<T>, size: &SizeInfo, config: &ScopesConfig) {
        self.rows.clear();
        self.levels.clear();

        // Full-screen programs use the grid as a whole.
        let indent = config.indent();
        if indent == 0. || term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let top = Line(-(term.grid().display_offset() as i32));
        let bottom = top + term.screen_lines() - 1;
        let Some(depths) = term.row_depths(top, bottom) else { return };
        let last = term.visible_blocks(top, bottom).last().map(|block| block.last);
        self.used = last.map_or(0, |last| (last - top).0 as usize + 1);

        // Whole pixels, or glyphs would be blurred. There is less room in tiny windows.
        let pixels = |level: usize| {
            let pixels = (level as f32 * indent * size.cell_width()).round();
            pixels.min(size.reserved_width()) as u16
        };
        self.levels.extend((0..=config.indent_levels()).map(pixels));
        self.rows.extend(depths.map(|row| {
            let level = row.depth.min(config.indent_levels());
            let pixels = self.levels[level];
            RowOffset {
                pixels,
                level: level as u8,
                is_current: row.is_current,
                production: row.production,
            }
        }));
        if self.rows.iter().all(|row| row.pixels == 0) {
            self.rows.clear();
        }
    }

    /// Whether no row is moved.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Pixels by which a line of the viewport is moved. Lines below the grid never are.
    #[inline]
    pub fn get(&self, line: usize) -> u16 {
        self.rows.get(line).map_or(0, |row| row.pixels)
    }

    /// Where a position in the window would be if its row was not moved, in pixels.
    ///
    /// What is left of the row ends up in the padding, or left of the window. Above and below the
    /// grid the closest row counts.
    pub fn unshift(&self, size: &SizeInfo, x: f32, y: f32) -> f32 {
        if self.is_empty() {
            return x;
        }
        let line = ((y - size.padding_y()) / size.cell_height()).max(0.) as usize;
        x - f32::from(self.get(line.min(size.screen_lines() - 1)))
    }

    /// Runs of lines whose offset is not the same in both, as first and last line.
    pub fn changes(&self, other: &Self) -> Vec<(usize, usize)> {
        let mut changes: Vec<(usize, usize)> = Vec::new();
        for line in 0..self.rows.len().max(other.rows.len()) {
            if self.get(line) == other.get(line) {
                continue;
            }
            match changes.last_mut() {
                Some((_, last)) if *last + 1 == line => *last = line,
                _ => changes.push((line, line)),
            }
        }
        changes
    }

    /// Lines to draw along the scopes, the outer ones first.
    pub fn guides(&self) -> Vec<Guide> {
        let mut guides: Vec<Guide> = Vec::new();
        let rows = &self.rows[..self.used.min(self.rows.len())];

        // The innermost open scope, as far as it is visible. Those within that are closed belong
        // to it as well.
        let current = rows.iter().filter(|row| row.is_current).map(|row| row.level).min();
        for level in 1..self.levels.len() {
            // Without room for it.
            if self.levels[level] == self.levels[level - 1] {
                break;
            }
            let start = guides.len();
            for (line, row) in rows.iter().enumerate() {
                if usize::from(row.level) < level {
                    continue;
                }
                let is_current = row.is_current && current.map(usize::from) == Some(level);
                let is_production = row.production >> (level - 1) & 1 == 1;
                match guides[start..].last_mut() {
                    Some(guide)
                        if guide.last + 1 == line
                            && guide.is_current == is_current
                            && guide.is_production == is_production =>
                    {
                        guide.last = line;
                    },
                    _ => guides.push(Guide {
                        offset: self.levels[level - 1],
                        first: line,
                        last: line,
                        is_current,
                        is_production,
                    }),
                }
            }
        }
        guides
    }

    #[cfg(test)]
    pub fn with_levels(levels: Vec<u16>, rows: &[u8]) -> Self {
        let offset = |level: &u8| RowOffset {
            pixels: levels[usize::from(*level)],
            level: *level,
            is_current: false,
            production: 0,
        };
        Self { rows: rows.iter().map(offset).collect(), levels, used: rows.len() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Scroll;
    use alacritty_terminal::index::{Column, Point, Side};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    use crate::event::Mouse;

    /// 40x10 cells of 10x20 pixels, with 8/6 pixels of padding.
    fn size() -> SizeInfo {
        let mut size = SizeInfo::new(446., 212., 10., 20., 8., 6., false);
        size.reserve_columns(3);
        size
    }

    fn config(indent: f32, indent_levels: usize) -> ScopesConfig {
        let text = format!("indent = {indent:?}\nindent_levels = {indent_levels}");
        toml::from_str(&text).unwrap()
    }

    struct Harness {
        term: Term<VoidListener>,
        parser: Processor,
        config: ScopesConfig,
    }

    impl Harness {
        fn new() -> Self {
            let term = Term::new(Config::default(), &size(), VoidListener);
            Self { term, parser: Processor::new(), config: ScopesConfig::default() }
        }

        fn feed(&mut self, text: &str) {
            self.parser.advance(&mut self.term, text.as_bytes());
        }

        /// A prompt of the shell `id` and a command.
        fn start(&mut self, id: usize, command: &str) {
            self.feed(&format!(
                "\x1b]133;P;k=scope;here=id=s{id}\x07\x1b]133;A\x07$ \x1b]133;B\x07{command}\r\n\
                 \x1b]133;C;cmdline_url={command}\x07"
            ));
        }

        fn enter(&mut self, id: usize) {
            self.start(id - 1, "bash");
            let parent = id - 1;
            self.feed(&format!(
                "\x1b]133;P;k=scope;enter=id=s{id}&parent=s{parent}&kind=shell\x07"
            ));
        }

        fn leave(&mut self, id: usize) {
            self.start(id, "exit");
            self.feed(&format!("\x1b]133;P;k=scope;exit=id=s{id}&status=0&reason=exit\x07"));
            self.feed("\x1b]133;D;0\x07");
        }

        fn offsets(&self) -> RowOffsets {
            let mut offsets = RowOffsets::default();
            offsets.update(&self.term, &size(), &self.config);
            offsets
        }

        fn pixels(&self) -> Vec<u16> {
            let offsets = self.offsets();
            (0..10).map(|line| offsets.get(line)).collect()
        }
    }

    #[test]
    fn rows_have_the_depth_of_their_block() {
        let mut h = Harness::new();
        h.start(0, "ls");
        h.feed("out\r\n\x1b]133;D;0\x07");
        assert!(h.offsets().is_empty());
        assert_eq!(h.offsets().rows.capacity(), 0);

        // Headers stay with the shell around the scope.
        h.enter(1);
        assert!(h.offsets().is_empty());
        h.enter(2);
        // A context row, which goes with the prompt below.
        h.feed("\x1b]133;P;k=c\x07\r\n");
        h.start(2, "ls");
        h.feed("\x1b]133;D;0\x07");
        assert_eq!(h.pixels(), [0, 0, 0, 8, 15, 15, 15, 15, 15, 15]);
        h.leave(2);
        h.feed("\x1b]133;D;0\x07");
        h.leave(1);
        h.feed("\x1b]133;D;0\x07");
        h.start(0, "ls");
        assert_eq!(h.pixels(), [0, 0, 0, 8, 15, 15, 15, 8, 0, 0]);

        // Not on the alternate screen, and the same as before after that.
        h.feed("\x1b[?1049h");
        assert!(h.offsets().is_empty());
        h.feed("\x1b[?1049l");
        assert_eq!(h.pixels(), [0, 0, 0, 8, 15, 15, 15, 8, 0, 0]);

        // They stay on their rows.
        h.feed(&"x\r\n".repeat(20));
        assert_eq!(h.pixels(), [0; 10]);
        h.term.scroll_display(Scroll::Top);
        assert_eq!(h.pixels(), [0, 0, 0, 8, 15, 15, 15, 8, 0, 0]);
        h.term.scroll_display(Scroll::Delta(-4));
        assert_eq!(h.pixels(), [15, 15, 15, 8, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn depth_is_limited() {
        let mut h = Harness::new();
        for id in 1..=6 {
            h.enter(id);
        }
        h.start(6, "ls");
        assert_eq!(h.pixels(), [0, 8, 15, 23, 30, 30, 30, 30, 30, 30]);
        h.config = config(1., 2);
        assert_eq!(h.pixels(), [0, 10, 20, 20, 20, 20, 20, 20, 20, 20]);
        h.config = config(0., 2);
        assert!(h.offsets().is_empty());
        h.config = config(1., 0);
        assert!(h.offsets().is_empty());

        // Never more than there is room for.
        h.config = config(2., 4);
        assert_eq!(h.pixels(), [0, 20, 30, 30, 30, 30, 30, 30, 30, 30]);
    }

    #[test]
    fn room_is_reserved() {
        let cases = [(0.75, 4, 3), (1., 4, 4), (0.3, 1, 1), (0., 4, 0), (1., 0, 0)];
        for (indent, levels, columns) in cases.into_iter().chain([(99., 1, 4), (-1., 4, 0)]) {
            assert_eq!(config(indent, levels).indent_columns(), columns, "{indent} x {levels}");
        }
        assert_eq!(ScopesConfig::default().indent_columns(), 3);

        let size = size();
        assert_eq!((size.columns(), size.reserved_width()), (40, 30.));
        assert_eq!((size.padding_x(), size.width()), (8., 446.));
        let mut none = SizeInfo::new(446., 212., 10., 20., 8., 6., false);
        none.reserve_columns(0);
        assert_eq!((none.columns(), none.reserved_width()), (43, 0.));

        // Tiny windows keep their columns.
        let mut tiny = SizeInfo::new(40., 212., 10., 20., 0., 6., false);
        tiny.reserve_columns(3);
        assert_eq!((tiny.columns(), tiny.reserved_width()), (2, 20.));
    }

    #[test]
    fn mouse_positions() {
        let size = size();
        let offsets = RowOffsets::with_levels(vec![0, 8, 15], &[0, 1, 2, 2, 1, 0, 0, 0, 0, 0]);
        let point = |x: f32, y: f32| {
            let mouse = Mouse { x: x as usize, y: y as usize, ..Default::default() };
            mouse.point(&size, &offsets, 0)
        };
        for line in 0..10 {
            let row_x = 8. + f32::from(offsets.get(line));
            let y = 6. + line as f32 * 20.;
            for column in [0, 1, 17, 39] {
                let x = row_x + column as f32 * 10.;
                let expected = Point::new(Line(line as i32), Column(column));
                assert_eq!(point(x, y), expected);
                assert_eq!(point(x + 9., y + 19.), expected);
            }
            // In the strip at the left, and the room at the right.
            assert_eq!(point(8., y), Point::new(Line(line as i32), Column(0)));
            assert_eq!(point(445., y), Point::new(Line(line as i32), Column(39)));
        }
        // Outside of the grid the closest row counts.
        assert_eq!(point(20., 211.), Point::new(Line(9), Column(1)));
        assert_eq!(offsets.unshift(&size, 20., 0.), 20.);
        assert_eq!(offsets.unshift(&size, 20., 50.), 5.);
    }

    #[test]
    fn rows_move_under_the_mouse() {
        let size = size();
        let levels = || vec![0, 8, 15];
        let outer = RowOffsets::with_levels(levels(), &[0; 10]);
        let inner = RowOffsets::with_levels(levels(), &[1; 10]);
        let mut mouse = Mouse { x: 23, y: 50, inside_text_area: true, ..Default::default() };

        // In the left half of the second cell, or in the right half of the first.
        assert_eq!(mouse.point(&size, &outer, 0).column, 1);
        assert_eq!(mouse.cell_side(&size, &outer), Side::Left);
        assert_eq!(mouse.point(&size, &inner, 0).column, 0);
        assert_eq!(mouse.cell_side(&size, &inner), Side::Right);

        // Below the grid, like on the last row.
        mouse.y = 211;
        assert_eq!(mouse.cell_side(&size, &inner), Side::Right);
        mouse.y = 50;

        // In the strip left of the row, and in the room right of it.
        let cases = [(14, true, false), (412, false, true), (430, false, false)];
        for (x, is_outer, is_inner) in cases {
            mouse.x = x;
            assert_eq!(mouse.inside_text_area(&size, &outer), is_outer, "{x}");
            assert_eq!(mouse.inside_text_area(&size, &inner), is_inner, "{x}");
        }

        // Outside of the window, or on the overlay.
        mouse.x = 25;
        assert!(mouse.inside_text_area(&size, &inner));
        mouse.inside_text_area = false;
        assert!(!mouse.inside_text_area(&size, &inner));
    }

    #[test]
    fn changed_rows() {
        let levels = || vec![0, 8, 15];
        let a = RowOffsets::with_levels(levels(), &[0, 1, 1, 2, 0]);
        let b = RowOffsets::with_levels(levels(), &[0, 0, 0, 2, 1]);
        assert_eq!(a.changes(&b), [(1, 2), (4, 4)]);
        assert_eq!(a.changes(&RowOffsets::NONE), [(1, 3)]);
        assert_eq!(RowOffsets::NONE.changes(&a), [(1, 3)]);
        assert_eq!(a.changes(&a), []);
    }

    #[test]
    fn guides_follow_scopes() {
        let mut h = Harness::new();
        h.enter(1);
        h.enter(2);
        h.start(2, "ls");
        h.feed("\x1b]133;D;0\x07");
        let guide = |offset, first, last, is_current| Guide {
            offset,
            first,
            last,
            is_current,
            is_production: false,
        };
        h.start(2, "ls");
        // Not along the blank rows below the cursor, which is on row 4.
        assert_eq!(h.offsets().guides(), [guide(0, 1, 4, false), guide(8, 2, 4, true)]);

        h.feed("\x1b]133;D;0\x07");
        h.leave(2);
        h.feed("\x1b]133;D;0\x07");
        h.start(1, "ls");
        assert_eq!(h.offsets().guides(), [guide(0, 1, 6, true), guide(8, 2, 4, false)]);
        assert_eq!(RowOffsets::NONE.guides(), []);
    }
}
