//! Claritty: where all command blocks of the scrollback are, for drawing a map of them.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ptr;

use claritty_core::{BlockId, BlockState, RowKind};

use crate::grid::Dimensions;
use crate::index::{Line, Point};
use crate::term::Term;

/// A block and its lines in the primary grid, see [`Term::block_extents`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockExtent {
    pub id: BlockId,
    pub state: BlockState,

    /// Exit status, once finished and when the shell reported one.
    pub exit_code: Option<i32>,

    /// First line of the block that is left in the grid.
    pub first: Line,

    /// The empty line in front of the prompt that shows the context, if there is one.
    pub context: Option<Line>,

    /// First line of the prompt as it was last drawn, `None` if there is none left.
    pub prompt: Option<Line>,

    /// Last line of the block. The next one may start on the same line.
    pub last: Line,
}

impl BlockExtent {
    /// The line to have at the top for reading the block from its start.
    pub fn top(&self) -> Line {
        self.context.or(self.prompt).unwrap_or(self.first)
    }
}

/// Stands for the positions and states of all blocks at some time, see [`Term::block_layout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockLayout {
    /// Address of the bottommost row. Rows are kept in a ring buffer, so it changes when rows move
    /// into the history, even once that is full.
    row: usize,
    lines: usize,
    screen_lines: usize,
    columns: usize,

    /// Marks on the screen, which can move without anything entering the history.
    screen: u64,

    /// Last line of the last block.
    end: Line,

    known: usize,
    newest: Option<BlockId>,
    active: Option<(BlockId, BlockState)>,
    finished: Option<BlockId>,
}

impl<T> Term<T> {
    /// Collect all blocks that have lines in the primary grid, top to bottom.
    ///
    /// This looks at the header of every row for marks, but not at any cells: a sequential read
    /// of 32 bytes per row. Do it only when [`Self::block_layout`] changed.
    pub fn block_extents(&self, extents: &mut Vec<BlockExtent>) {
        extents.clear();
        let grid = self.primary_grid();
        let mut end = self.last_block_line();

        // First cell of the block being read, the last one in the list.
        let mut start = Point::default();
        // Collecting the marks first, and with `for_each`, gives a tight loop over the rows. Anything
        // more in it takes twice as long.
        let mut marks = Vec::with_capacity(2 * self.blocks().len());
        grid.marks_up(grid.bottommost_line(), usize::MAX).for_each(|mark| marks.push(mark));
        for (line, mark) in marks {
            let point = Point::new(line, mark.column);
            if extents.last().is_none_or(|extent| extent.id != mark.block) {
                if !extents.is_empty() {
                    end = if start.column > 0 { start.line } else { start.line - 1 };
                }
                start = point;
                extents.push(BlockExtent {
                    id: mark.block,
                    state: BlockState::Abandoned,
                    exit_code: None,
                    first: line,
                    context: None,
                    prompt: None,
                    last: end,
                });
            }

            let Some(extent) = extents.last_mut() else { continue };
            start = start.min(point);
            // Whatever is marked here belongs to the block, so it starts here at the latest. Only
            // the prompt and its context row matter otherwise, output says nothing about where they
            // are.
            extent.first = line;
            match mark.kind {
                RowKind::Context if !mark.continued => {
                    extent.context.get_or_insert(line);
                },
                // Prompts above the context row are earlier drawings.
                RowKind::Prompt
                    if !mark.continued && extent.context.is_none() && line <= extent.last =>
                {
                    extent.prompt.get_or_insert(line);
                },
                _ => (),
            }
        }
        extents.reverse();

        // The blocks are in the same order, so there is no need to search for them.
        let mut known = self.blocks().iter().peekable();
        extents.retain_mut(|extent| {
            while known.next_if(|block| block.id < extent.id).is_some() {}
            let block = known
                .next_if(|block| block.id == extent.id)
                .or_else(|| self.blocks().get(extent.id));
            let Some(block) = block.filter(|_| extent.first <= extent.last) else { return false };
            (extent.state, extent.exit_code) = (block.state, block.exit_code);
            extent.context = extent.context.filter(|context| *context <= extent.last);
            true
        });
    }

    /// Something that differs whenever [`Self::block_extents`] may have changed.
    ///
    /// The cost is bounded by the size of the screen, so this can be used for every frame. The one
    /// change it misses is exactly as many rows entering the history as the grid has allocated,
    /// between two calls and without any command starting or finishing.
    pub fn block_layout(&self) -> BlockLayout {
        let grid = self.primary_grid();
        let blocks = self.blocks();

        let mut screen = DefaultHasher::new();
        for (line, mark) in self.row_marks(Line(0), grid.bottommost_line()) {
            (line.0, mark.block, mark.kind, mark.column.0).hash(&mut screen);
        }

        BlockLayout {
            row: ptr::from_ref(&grid[grid.bottommost_line()]) as usize,
            lines: grid.total_lines(),
            screen_lines: grid.screen_lines(),
            columns: grid.columns(),
            screen: screen.finish(),
            end: self.last_block_line(),
            known: blocks.len(),
            newest: blocks.iter().next_back().map(|block| block.id),
            active: blocks.active().map(|block| (block.id, block.state)),
            finished: blocks.last_finished().map(|block| block.id),
        }
    }

    /// Last line that belongs to any block.
    fn last_block_line(&self) -> Line {
        let bottom = self.primary_grid().bottommost_line();
        self.visible_blocks(Line(0), bottom).last().map_or(Line(-1), |block| block.last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Instant;

    use crate::event::VoidListener;
    use crate::grid::RowMark;
    use crate::index::Column;
    use crate::term::Config;
    use crate::term::test::TermSize;
    use crate::vte::ansi::Processor;

    const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";
    const CONTEXT: &str = "\x1b]133;P;k=c\x07\r\n";

    struct Harness {
        term: Term<VoidListener>,
        parser: Processor,
    }

    impl Harness {
        fn new(columns: usize, lines: usize, history: usize) -> Self {
            let config = Config { scrolling_history: history, ..Default::default() };
            let term = Term::new(config, &TermSize::new(columns, lines), VoidListener);
            Self { term, parser: Processor::new() }
        }

        fn feed(&mut self, text: &str) {
            self.parser.advance(&mut self.term, text.as_bytes());
        }

        fn run(&mut self, output: &str, exit_code: i32) {
            self.feed(&format!(
                "{PROMPT}x\r\n\x1b]133;C;cmdline_url=x\x07{output}\x1b]133;D;{exit_code}\x07"
            ));
        }

        fn extents(&self) -> Vec<BlockExtent> {
            let mut extents = Vec::new();
            self.term.block_extents(&mut extents);
            extents
        }

        /// Compare with the query for single blocks.
        fn check(&self) {
            let extents = self.extents();
            let mut expected = Vec::new();
            for block in self.term.blocks().iter() {
                if let Some(lines) = self.term.block_lines(block.id) {
                    expected.push(BlockExtent {
                        id: block.id,
                        state: block.state,
                        exit_code: block.exit_code,
                        first: lines.start,
                        context: lines.context,
                        prompt: lines.prompt,
                        last: lines.end,
                    });
                }
            }
            assert_eq!(extents, expected);
        }
    }

    #[test]
    fn positions_and_states() {
        let mut harness = Harness::new(20, 5, 100);
        assert_eq!(harness.extents(), []);

        harness.run("a\r\nb\r\n", 0);
        harness.run("c", 3);
        harness.feed(PROMPT);
        harness.feed("sleep\r\n\x1b]133;C\x07");
        harness.check();

        let extents = harness.extents();
        let lines: Vec<_> = extents.iter().map(|e| (e.first.0, e.last.0)).collect();
        // The output "c" shares its row with the prompt of the next command.
        assert_eq!(lines, [(-1, 1), (2, 3), (3, 4)]);
        assert_eq!(extents[1].exit_code, Some(3));
        assert_eq!(extents[1].prompt, Some(Line(2)));
        assert_eq!(extents[2].state, BlockState::Running);
    }

    #[test]
    fn other_marks_are_not_prompts() {
        let mut harness = Harness::new(20, 10, 100);
        harness.run("a\r\n", 0);
        harness.feed(&format!("\r\n{PROMPT}"));
        let extents = harness.extents();
        let (id, prompt) = (extents[1].id, extents[1].prompt.unwrap());
        assert_eq!(extents[1].first, prompt);

        // A row in front of the prompt that belongs to the same block.
        let mark =
            RowMark { block: id, kind: RowKind::Output, column: Column(0), continued: false };
        harness.term.grid_mut().update_marks(prompt - 1, |marks| marks.set(mark));
        let layout = harness.term.block_layout();
        let extents = harness.extents();
        assert_eq!((extents[1].first, extents[1].prompt), (prompt - 1, Some(prompt)));
        assert_eq!(extents[1].top(), prompt);
        assert_eq!(extents[0].last, prompt - 2);

        // It is part of the layout.
        harness.term.grid_mut().update_marks(prompt - 1, |marks| marks.remove(RowKind::Output));
        assert_ne!(harness.term.block_layout(), layout);
    }

    #[test]
    fn context_rows_are_the_top() {
        let mut harness = Harness::new(20, 10, 100);
        harness.run("a\r\n", 0);
        harness.feed(CONTEXT);
        harness.run("b\r\n", 1);
        harness.run("", 0);
        harness.check();
        let extents = harness.extents();
        assert_eq!(extents.len(), 3);
        assert_eq!((extents[0].top(), extents[0].last), (Line(0), Line(1)));
        assert_eq!((extents[1].context, extents[1].prompt), (Some(Line(2)), Some(Line(3))));
        assert_eq!((extents[1].first, extents[1].top()), (Line(2), Line(2)));
        assert_eq!((extents[2].context, extents[2].top()), (None, Line(5)));

        // The prompt is drawn again further down, with its context row.
        harness.feed(&format!("{CONTEXT}{PROMPT}\r\n{CONTEXT}{PROMPT}"));
        harness.check();
        let extents = harness.extents();
        assert_eq!(extents.len(), 4);
        assert_eq!((extents[3].context, extents[3].prompt), (Some(Line(8)), Some(Line(9))));
        assert_eq!((extents[3].first, extents[3].top()), (Line(6), Line(8)));
    }

    #[test]
    fn evicted_and_cleared() {
        let mut harness = Harness::new(20, 5, 10);
        harness.run(&"x\r\n".repeat(30), 0);
        harness.run("", 1);
        harness.feed(PROMPT);
        harness.check();
        let extents = harness.extents();
        assert_eq!((extents[0].first, extents[0].prompt), (Line(-10), None));

        harness.feed("\x1b[H\x1b[2J\x1b[3J");
        harness.check();
        harness.feed(PROMPT);
        harness.check();
        assert_eq!(harness.extents().len(), 1);
    }

    #[test]
    fn same_as_single_queries() {
        let mut seed = 7_u32;
        let mut random = |limit: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % limit
        };
        let mut harness = Harness::new(20, 8, 300);
        for _ in 0..600 {
            match random(14) {
                0 => harness.feed("\x1b[H\x1b[2J"),
                1 => harness.feed(&format!("{PROMPT}\r\n\x1b]133;D\x07")),
                2 => {
                    let size = TermSize::new(10 + random(30) as usize, 4 + random(8) as usize);
                    harness.term.resize(size);
                },
                3 => harness.run("no line feed", 1),
                4 => harness.run(&"y\r\n".repeat(280), 0),
                5 => harness.feed(&format!("{CONTEXT}{PROMPT}")),
                6 => {
                    harness.feed(CONTEXT);
                    harness.run("x\r\n", 0);
                },
                _ => harness.run(&"x\r\n".repeat(random(20) as usize), random(2) as i32),
            }
            harness.check();
        }
    }

    #[test]
    fn layout_changes_with_extents() {
        let mut harness = Harness::new(20, 6, 50);
        let steps: Vec<String> = [
            format!("{PROMPT}make\r\n"),
            "\x1b]133;C\x07".into(),
            "output\r\n".into(),
            "output\r\n".repeat(4),
            // Fill the history, then scroll with it being full.
            "output\r\n".repeat(60),
            "\x1b]133;D;1\x07".into(),
            PROMPT.into(),
            // Within the screen.
            "\x1b[H\x1b[L".into(),
            "\x1b[2J".into(),
            "\x1b[3J".into(),
        ]
        .into();
        for step in steps {
            let (layout, extents) = (harness.term.block_layout(), harness.extents());
            assert_eq!(layout, harness.term.block_layout());
            harness.feed(&step);
            if harness.extents() != extents {
                assert_ne!(harness.term.block_layout(), layout, "after {step:?}");
            }
        }

        // Every single row counts.
        harness.run(&"x\r\n".repeat(100), 0);
        harness.run("", 1);
        for _ in 0..40 {
            let layout = harness.term.block_layout();
            harness.feed("\r\n");
            assert_ne!(harness.term.block_layout(), layout);
        }

        // Typing and scrolling do not.
        harness.feed(PROMPT);
        let layout = harness.term.block_layout();
        harness.feed("abc");
        harness.term.scroll_display(crate::grid::Scroll::Top);
        assert_eq!(harness.term.block_layout(), layout);
    }

    /// Prints timings: `cargo test --release -p alacritty_terminal cost_of -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn cost_of_large_scrollback() {
        let mut harness = Harness::new(100, 50, 100_000);
        for i in 0..11_000 {
            harness.run(&"output\r\n".repeat(9), i32::from(i % 20 == 0));
        }
        harness.feed(PROMPT);

        let time = |f: &mut dyn FnMut()| {
            let mut times: Vec<_> = (0..200)
                .map(|_| {
                    let start = Instant::now();
                    f();
                    start.elapsed()
                })
                .collect();
            times.sort_unstable();
            (times[100], times[199])
        };
        let mut extents = Vec::new();
        let (median, max) = time(&mut || harness.term.block_extents(&mut extents));
        println!("extents of {} blocks: median {median:?}, max {max:?}", extents.len());
        let (median, max) = time(&mut || {
            std::hint::black_box(harness.term.block_layout());
        });
        println!("layout: median {median:?}, max {max:?}");
    }
}
