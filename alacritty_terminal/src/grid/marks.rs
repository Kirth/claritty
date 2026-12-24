//! Claritty: command block marks attached to grid rows.

use std::cmp::{max, min};
use std::mem;
use std::num::NonZeroU64;

use claritty_core::{BlockId, RowKind};

use crate::grid::{Dimensions, Grid, Row};
use crate::index::{Column, Line};

/// History rows after which a block's mark is repeated.
///
/// Together with [`Grid::owner_scan_limit`] this bounds how far one has to look for the block a
/// row belongs to, however long the output of a command is.
const CONTINUATION_INTERVAL: usize = 256;

/// Command block mark on a grid row.
///
/// The mark sits at a cell of its row and follows that cell through scrolling and reflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowMark {
    /// Block that starts or continues here.
    pub block: BlockId,

    /// Part of the block that starts or continues here.
    pub kind: RowKind,

    /// Column of the first cell belonging to this part of the block.
    pub column: Column,

    /// Whether this only repeats a mark further up, which may be evicted already.
    pub continued: bool,
}

/// [`RowMark`] without its kind: block id + 1 (47 bits), continued (1 bit), column (16 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PackedMark(NonZeroU64);

impl PackedMark {
    fn new(mark: RowMark) -> Self {
        let column = min(mark.column.0, u16::MAX as usize) as u64;
        let bits = (mark.block.0 + 1) << 17 | u64::from(mark.continued) << 16 | column;
        Self(NonZeroU64::new(bits).unwrap_or(NonZeroU64::MIN))
    }

    fn unpack(self, kind: RowKind) -> RowMark {
        let bits = self.0.get();
        RowMark {
            block: BlockId((bits >> 17).saturating_sub(1)),
            kind,
            column: Column((bits & 0xffff) as usize),
            continued: bits & 1 << 16 != 0,
        }
    }
}

/// Marks of one row: the output of one block may end on the row the next prompt starts on.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowMarks {
    context: Option<PackedMark>,
    prompt: Option<PackedMark>,
    output: Option<PackedMark>,
}

impl RowMarks {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.context.is_none() && self.prompt.is_none() && self.output.is_none()
    }

    pub fn get(&self, kind: RowKind) -> Option<RowMark> {
        let slot = match kind {
            RowKind::Context => self.context,
            RowKind::Prompt => self.prompt,
            RowKind::Output => self.output,
        };
        slot.map(|mark| mark.unpack(kind))
    }

    fn slot(&mut self, kind: RowKind) -> &mut Option<PackedMark> {
        match kind {
            RowKind::Context => &mut self.context,
            RowKind::Prompt => &mut self.prompt,
            RowKind::Output => &mut self.output,
        }
    }

    /// Remove marks that only repeat another one.
    pub fn remove_continued(&mut self) {
        for mark in self.iter().filter(|mark| mark.continued) {
            self.remove(mark.kind);
        }
    }

    /// Set a mark, replacing the one of the same kind.
    pub fn set(&mut self, mark: RowMark) {
        *self.slot(mark.kind) = Some(PackedMark::new(mark));
    }

    pub fn remove(&mut self, kind: RowKind) {
        *self.slot(kind) = None;
    }

    /// Have the prompt of a block start where its context row was, which is no longer one.
    pub fn context_to_prompt(&mut self, block: BlockId) {
        if let Some(mark) = self.get(RowKind::Context).filter(|mark| mark.block == block) {
            self.remove(RowKind::Context);
            self.set(RowMark { kind: RowKind::Prompt, ..mark });
        }
    }

    /// Marks in the order their blocks were created, a block's context before its prompt before its
    /// output.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = RowMark> + use<> {
        let mut marks = [RowKind::Context, RowKind::Prompt, RowKind::Output].map(|k| self.get(k));
        marks.sort_by_key(|mark| mark.map_or(BlockId(u64::MAX), |mark| mark.block));
        marks.into_iter().flatten()
    }

    /// Add marks, the newer block winning on conflict and repeated marks always losing.
    fn merge(&mut self, other: RowMarks) {
        for mark in other.iter() {
            let rank = |mark: RowMark| (!mark.continued, mark.block);
            if self.get(mark.kind).is_none_or(|current| rank(mark) > rank(current)) {
                self.set(mark);
            }
        }
    }

    fn map_columns(&mut self, map: impl Fn(usize) -> usize) {
        for mark in self.iter() {
            self.set(RowMark { column: Column(map(mark.column.0)), ..mark });
        }
    }

    /// Add the marks of cells that were moved behind the first `offset` cells of this row.
    pub fn append(&mut self, mut other: RowMarks, offset: usize) {
        other.map_columns(|column| column + offset);
        self.merge(other);

        // Marks behind the last cell of this row end up behind the first ones of the other row.
        let mut column = Column(0);
        for mark in self.iter() {
            column = max(column, mark.column);
            self.set(RowMark { column, ..mark });
        }
    }

    /// Split off the marks at or behind column `at`.
    pub fn split_off(&mut self, at: usize) -> RowMarks {
        let mut split = RowMarks::default();
        for mark in self.iter().filter(|mark| mark.column.0 >= at) {
            self.remove(mark.kind);
            split.set(RowMark { column: mark.column - at, ..mark });
        }
        split
    }

    /// Move marks behind the end of the row to its end.
    pub fn clamp(&mut self, columns: usize) {
        self.map_columns(|column| min(column, columns));
    }
}

/// Index into [`GridMarks::rows`] plus one, 0 for a row without marks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct MarksId(u32);

/// Marks of the rows of a grid, and those that left it along with their rows.
#[derive(Debug, Clone)]
pub(super) struct GridMarks {
    /// Marks of the rows that have any, in no particular order. Few rows do, so they are not part
    /// of the row itself.
    rows: Vec<RowMarks>,

    /// Unused entries of `rows`.
    unused: Vec<MarksId>,

    /// Last mark evicted at the top. The rows at the top of the grid continue it.
    evicted: Option<RowMark>,

    /// Newest marks whose rows were cleared or removed since the last [`Grid::take_erased`].
    erased: RowMarks,

    /// Whether any row was ever marked.
    has_marks: bool,

    /// No row of the screen below this one is marked. `None` if that is not known.
    unmarked_below: Option<Line>,

    /// Rows that can move into history before marks need attention, because one is evicted or has
    /// to be repeated. Without marks this never runs out.
    quiet: usize,

    /// Value `quiet` started at.
    armed: usize,

    /// Rows that can move into history before a mark is repeated, as of when `quiet` started.
    repeat_in: usize,
}

impl Default for GridMarks {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            unused: Vec::new(),
            evicted: None,
            erased: RowMarks::default(),
            has_marks: false,
            unmarked_below: None,
            quiet: usize::MAX,
            armed: usize::MAX,
            repeat_in: CONTINUATION_INTERVAL,
        }
    }
}

impl GridMarks {
    /// Whether any row was ever marked.
    #[inline]
    pub fn has_marks(&self) -> bool {
        self.has_marks
    }

    /// Account for `count` rows about to move into history, returning whether that affects no
    /// marks. This is all it takes for almost every scrolled row.
    #[inline]
    pub fn scroll_quietly(&mut self, count: usize) -> bool {
        let quiet = count <= self.quiet;
        if quiet {
            self.quiet -= count;
        }
        quiet
    }

    /// Have the next row that moves into history look at the marks.
    pub fn disarm(&mut self) {
        if self.has_marks {
            self.repeat_in = self.repeat_in.saturating_sub(self.armed - self.quiet);
            self.armed = 0;
            self.quiet = 0;
        }
    }

    /// Account for rows, and their marks, moving down.
    #[inline]
    pub fn moved_down(&mut self) {
        self.unmarked_below = None;
    }

    /// Marks of a row.
    #[inline]
    pub fn get<T>(&self, row: &Row<T>) -> RowMarks {
        if row.has_marks() { self.rows[row.marks.0 as usize - 1] } else { RowMarks::default() }
    }

    /// Replace the marks of a row.
    pub fn set<T>(&mut self, row: &mut Row<T>, marks: RowMarks) {
        if !marks.is_empty() {
            self.unmarked_below = None;
        }
        match (row.has_marks(), marks.is_empty()) {
            (true, false) => self.rows[row.marks.0 as usize - 1] = marks,
            (true, true) => self.unused.push(mem::take(&mut row.marks)),
            (false, false) => {
                row.marks = self.unused.pop().unwrap_or_else(|| {
                    self.rows.push(marks);
                    MarksId(self.rows.len() as u32)
                });
                self.rows[row.marks.0 as usize - 1] = marks;
            },
            (false, true) => (),
        }
    }

    /// Remove the marks of a row, which has to be done before dropping or resetting it.
    #[inline]
    pub fn take<T>(&mut self, row: &mut Row<T>) -> RowMarks {
        let marks = self.get(row);
        if !marks.is_empty() {
            self.set(row, RowMarks::default());
        }
        marks
    }

    /// Change the marks of a row.
    pub fn update<T, R>(&mut self, row: &mut Row<T>, f: impl FnOnce(&mut RowMarks) -> R) -> R {
        let mut marks = self.get(row);
        let result = f(&mut marks);
        self.set(row, marks);
        result
    }

    /// Add the marks of cells that were moved behind the first `offset` cells of `row`.
    pub fn append<T>(&mut self, row: &mut Row<T>, marks: RowMarks, offset: usize) {
        if !marks.is_empty() {
            self.update(row, |row_marks| row_marks.append(marks, offset));
        }
    }

    /// Move marks behind the end of a row of `columns` cells to its end.
    pub fn clamp<T>(&mut self, row: &mut Row<T>, columns: usize) {
        if row.has_marks() {
            self.update(row, |marks| marks.clamp(columns));
        }
    }

    /// Number of rows with marks.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.rows.len() - self.unused.len()
    }

    /// Take the marks of a row that was recycled by scrolling and is about to be reset.
    ///
    /// `evicted` tells whether it came from the top of the history rather than a scroll region.
    /// The row is touched anyway, so this costs next to nothing.
    #[inline]
    pub fn take_recycled<T>(&mut self, row: &mut Row<T>, evicted: bool) {
        if row.has_marks() {
            self.recycle(row, evicted);
        }
    }

    #[cold]
    #[inline(never)]
    fn recycle<T>(&mut self, row: &mut Row<T>, evicted: bool) {
        let marks = self.take(row);
        if evicted {
            self.evicted = marks.iter().next_back();
        } else {
            self.erased.merge(marks);
        }
    }
}

impl<T> Grid<T> {
    /// Where command blocks start on `line`.
    #[inline]
    pub(crate) fn marks(&self, line: Line) -> RowMarks {
        self.marks.get(&self.raw[line])
    }

    /// Change where command blocks start on `line`.
    pub(crate) fn update_marks<R>(&mut self, line: Line, f: impl FnOnce(&mut RowMarks) -> R) -> R {
        self.marks.update(&mut self.raw[line], f)
    }

    #[inline]
    pub(crate) fn take_marks(&mut self, line: Line) -> RowMarks {
        self.marks.take(&mut self.raw[line])
    }

    /// Number of rows with marks, whether they are in use or not.
    #[cfg(test)]
    pub(crate) fn marked_rows(&self) -> usize {
        self.marks.len()
    }

    /// Marks at or above `line`, bottom to top, looking at `limit` rows.
    ///
    /// At the top of the grid the block that was cut off by eviction is reported as continued.
    pub(crate) fn marks_up(
        &self,
        line: Line,
        limit: usize,
    ) -> impl Iterator<Item = (Line, RowMark)> + '_ {
        let top = self.topmost_line();
        let line = min(line, self.bottommost_line());
        let limit = i32::try_from(limit).unwrap_or(i32::MAX);
        let last = max(top.0, line.0.saturating_sub(limit));

        let evicted = self.marks.evicted.filter(|_| last == top && line >= top);
        let evicted =
            evicted.map(|mark| (top, RowMark { column: Column(0), continued: true, ..mark }));

        (last..=line.0)
            .rev()
            .map(Line)
            .flat_map(|line| self.marks(line).iter().rev().map(move |mark| (line, mark)))
            .chain(evicted)
    }

    /// Mark of the block `line` belongs to.
    ///
    /// The cost is bounded by the size of the screen, not that of the history.
    pub(crate) fn owner(&self, line: Line) -> Option<RowMark> {
        self.owner_at(line).map(|(_, mark)| mark)
    }

    /// Like [`Self::owner`], including the line the mark is on.
    pub(crate) fn owner_at(&self, line: Line) -> Option<(Line, RowMark)> {
        let line = min(line, self.bottommost_line());
        let top = self.topmost_line();
        if line < top {
            return None;
        }

        let limit = self.owner_scan_limit();
        if let Some(distance) = self.raw.marked_row_above(line, limit + 1) {
            let line = line - distance;
            return self.marks(line).iter().next_back().map(|mark| (line, mark));
        }

        // Otherwise this may be the block that was cut off by eviction.
        let evicted = self.marks.evicted.filter(|_| (line - top).0 as usize <= limit)?;
        Some((top, RowMark { column: Column(0), continued: true, ..evicted }))
    }

    /// Last mark at or below `line` of the screen.
    ///
    /// The result is remembered: a command printing to a scroll region needs this for every line.
    pub(crate) fn last_mark_below(&mut self, line: Line) -> Option<(Line, RowMark)> {
        let bottom = self.bottommost_line();
        let search = |bottom: Line| {
            let count = (bottom - line).0 as usize + 1;
            self.raw.marked_row_above(bottom, count).map(|distance| bottom - distance)
        };

        let marked = match self.marks.unmarked_below {
            Some(unmarked) if unmarked < line => None,
            Some(unmarked) => search(min(unmarked, bottom)),
            None => search(bottom),
        };
        debug_assert_eq!(marked, search(bottom));

        let unmarked_below = marked.unwrap_or(line - 1);
        let known = self.marks.unmarked_below.unwrap_or(unmarked_below);
        self.marks.unmarked_below = Some(min(known, unmarked_below));
        let marked = marked?;
        self.marks(marked).iter().next_back().map(|mark| (marked, mark))
    }

    /// Rows above a row that have to be searched to find its block.
    fn owner_scan_limit(&self) -> usize {
        CONTINUATION_INTERVAL + 2 * self.screen_lines()
    }

    /// Mark a line, replacing its mark of the same kind.
    pub(crate) fn set_mark(&mut self, line: Line, mark: RowMark) {
        if !self.marks.has_marks {
            self.marks.has_marks = true;
            self.marks.armed = 0;
            self.marks.quiet = 0;
        }
        let unmarked_below = self.marks.unmarked_below;
        self.update_marks(line, |marks| marks.set(mark));
        self.marks.unmarked_below = unmarked_below.map(|unmarked| max(unmarked, line));
    }

    /// Whether marks were lost since the last [`Self::take_erased`].
    #[inline]
    pub(crate) fn has_erased(&self) -> bool {
        !self.marks.erased.is_empty()
    }

    /// Newest marks whose rows were cleared or removed, other than by eviction.
    pub(crate) fn take_erased(&mut self) -> RowMarks {
        std::mem::take(&mut self.marks.erased)
    }

    /// Record that marks were removed along with their rows.
    #[inline]
    pub(super) fn erase_marks(&mut self, marks: RowMarks) {
        if !marks.is_empty() {
            self.marks.erased.merge(marks);
        }
    }

    /// Remove repeated marks from the screen.
    ///
    /// Rows on the screen can be erased, which must not affect the rows further down that depend
    /// on a repeated mark, nor look like the start of the block was erased.
    fn clear_repeated_screen_marks(&mut self) {
        for line in (0..self.screen_lines() as i32).map(Line) {
            if self.raw[line].has_marks() {
                self.update_marks(line, RowMarks::remove_continued);
            }
        }
    }

    /// Record that a row left the grid at the top. Rows must be passed top to bottom.
    #[inline]
    pub(super) fn evict_marks(&mut self, marks: RowMarks) {
        if !marks.is_empty() {
            self.marks.evicted = marks.iter().next_back();
        }
    }

    /// Record that the topmost `count` rows are about to leave the grid.
    ///
    /// Storage keeps such rows around for reuse, so this also keeps them from coming back with
    /// stale marks.
    pub(super) fn evict_top(&mut self, count: usize) {
        // Without shell integration there is nothing to look for.
        if !self.marks.has_marks {
            return;
        }

        let top = self.topmost_line();
        for i in 0..min(count, self.total_lines()) {
            let marks = self.take_marks(top + i);
            self.evict_marks(marks);
        }

        // This changes how far the remaining marks are from being evicted.
        self.marks.disarm();
    }

    /// Forget which block the topmost rows continue.
    pub(super) fn forget_evicted(&mut self) {
        self.marks.evicted = None;
    }

    /// Account for `count` rows that moved into history without [`GridMarks::scroll_quietly`],
    /// repeating the mark of their block if it has become distant.
    pub(super) fn moved_into_history(&mut self, count: usize) {
        self.marks.disarm();
        self.marks.repeat_in = self.marks.repeat_in.saturating_sub(count);
        if self.marks.repeat_in == 0 {
            if self.history_size() > 0 {
                self.repeat_mark(Line(-1));
            }
            self.marks.repeat_in = CONTINUATION_INTERVAL;
        }

        // Rows are evicted once the history is full. Marks on the screen are at least a full
        // history away from that.
        let limit = min(self.marks.repeat_in - 1, self.max_scroll_limit);
        let free = self.max_scroll_limit.saturating_sub(self.history_size());
        let marked = self.raw.first_marked_row(limit.saturating_sub(free));
        self.marks.armed = marked.map_or(limit, |row| free + row);
        self.marks.quiet = self.marks.armed;
    }

    fn repeat_mark(&mut self, line: Line) {
        if !self.raw[line].has_marks()
            && let Some(mark) = self.owner(line)
        {
            let mark = RowMark { column: Column(0), continued: true, ..mark };
            self.update_marks(line, |marks| marks.set(mark));
        }
    }

    /// Repeat marks at regular distances after the rows were rearranged.
    pub(super) fn rebuild_repeated_marks(&mut self) {
        if !self.marks.has_marks {
            return;
        }

        self.clear_repeated_screen_marks();

        let mut owner = self.marks.evicted;
        let mut distance = 0;
        for line in (self.topmost_line().0..0).map(Line) {
            let mut marks = self.take_marks(line);
            marks.remove_continued();

            distance += 1;
            if let Some(mark) = marks.iter().next_back() {
                owner = Some(mark);
                distance = 0;
            } else if distance >= CONTINUATION_INTERVAL {
                if let Some(mark) = owner {
                    marks.set(RowMark { column: Column(0), continued: true, ..mark });
                }
                distance = 0;
            }
            self.marks.set(&mut self.raw[line], marks);
        }

        self.marks.disarm();
        self.marks.repeat_in = CONTINUATION_INTERVAL - distance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::term::cell::Cell;

    fn mark(block: u64, kind: RowKind, column: usize) -> RowMark {
        RowMark { block: BlockId(block), kind, column: Column(column), continued: false }
    }

    #[test]
    fn packing_round_trip() {
        for original in [
            mark(0, RowKind::Prompt, 0),
            mark(1 << 40, RowKind::Output, 65535),
            RowMark { continued: true, ..mark(7, RowKind::Output, 3) },
        ] {
            assert_eq!(PackedMark::new(original).unpack(original.kind), original);
        }
    }

    #[test]
    fn marks_of_a_row_are_in_order() {
        let mut marks = RowMarks::default();
        let kinds = |marks: &RowMarks| marks.iter().map(|mark| mark.kind).collect::<Vec<_>>();
        marks.set(mark(2, RowKind::Prompt, 3));
        marks.set(mark(1, RowKind::Output, 0));
        assert_eq!(kinds(&marks), [RowKind::Output, RowKind::Prompt]);
        marks.set(mark(2, RowKind::Context, 3));
        assert_eq!(kinds(&marks), [RowKind::Output, RowKind::Context, RowKind::Prompt]);
        marks.set(mark(2, RowKind::Output, 3));
        assert_eq!(kinds(&marks), [RowKind::Context, RowKind::Prompt, RowKind::Output]);

        marks.context_to_prompt(BlockId(1));
        assert!(marks.get(RowKind::Context).is_some());
        marks.context_to_prompt(BlockId(2));
        assert_eq!(kinds(&marks), [RowKind::Prompt, RowKind::Output]);
        assert_eq!(marks.get(RowKind::Prompt), Some(mark(2, RowKind::Prompt, 3)));
    }

    #[test]
    fn last_mark_is_remembered() {
        let mut grid = Grid::<Cell>::new(10, 5, 100);
        let last = |grid: &mut Grid<Cell>, line| {
            grid.last_mark_below(Line(line)).map(|(line, mark)| (line.0, mark.block.0))
        };
        assert_eq!(last(&mut grid, 0), None);
        grid.set_mark(Line(1), mark(1, RowKind::Prompt, 0));
        assert_eq!(last(&mut grid, 2), None);
        assert_eq!(last(&mut grid, 1), Some((1, 1)));

        // New marks, marks moving either way and those of other rows showing up.
        grid.set_mark(Line(7), mark(2, RowKind::Prompt, 0));
        assert_eq!(last(&mut grid, 1), Some((7, 2)));
        grid.scroll_up(&(Line(2)..Line(10)), 2);
        assert_eq!(last(&mut grid, 1), Some((5, 2)));
        grid.scroll_down(&(Line(0)..Line(10)), 3);
        assert_eq!(last(&mut grid, 6), Some((8, 2)));
        grid.take_marks(Line(8));
        assert_eq!(last(&mut grid, 0), Some((4, 1)));
        assert_eq!(last(&mut grid, 5), None);
        grid.scroll_up(&(Line(0)..Line(10)), 5);
        assert_eq!(last(&mut grid, 0), None);
        grid.resize(true, 15, 5);
        assert_eq!(last(&mut grid, 0), Some((4, 1)));
    }

    #[test]
    fn append_keeps_marks_in_order() {
        // The prompt ends behind a spacer that is dropped when the rows are joined.
        let mut marks = RowMarks::default();
        marks.set(mark(1, RowKind::Prompt, 8));
        let mut next = RowMarks::default();
        next.set(mark(1, RowKind::Output, 0));
        marks.append(next, 7);
        assert_eq!(marks.get(RowKind::Prompt), Some(mark(1, RowKind::Prompt, 8)));
        assert_eq!(marks.get(RowKind::Output), Some(mark(1, RowKind::Output, 8)));
    }

    /// Debug builds assert that this does not happen.
    #[cfg(not(debug_assertions))]
    #[test]
    fn reset_row_loses_its_marks() {
        let mut grid = Grid::<crate::term::cell::Cell>::new(2, 4, 0);
        grid.set_mark(Line(0), mark(1, RowKind::Prompt, 0));
        grid[Line(0)].reset(&crate::term::cell::Cell::default());
        assert!(grid.marks(Line(0)).is_empty());
    }

    #[test]
    fn merge_prefers_newer_and_real_marks() {
        let mut marks = RowMarks::default();
        marks.set(mark(3, RowKind::Prompt, 0));
        marks.set(RowMark { continued: true, ..mark(9, RowKind::Output, 0) });

        let mut other = RowMarks::default();
        other.set(mark(4, RowKind::Prompt, 2));
        other.set(mark(3, RowKind::Output, 1));
        marks.append(other, 5);

        assert_eq!(marks.get(RowKind::Prompt), Some(mark(4, RowKind::Prompt, 7)));
        assert_eq!(marks.get(RowKind::Output), Some(mark(3, RowKind::Output, 6)));
        let order: Vec<_> = marks.iter().map(|mark| mark.block.0).collect();
        assert_eq!(order, [3, 4]);
    }
}
