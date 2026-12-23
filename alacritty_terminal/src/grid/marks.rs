//! Claritty: command block marks attached to grid rows.

use std::cmp::{max, min};
use std::num::NonZeroU64;

use claritty_core::{BlockId, RowKind};

use crate::grid::{Dimensions, Grid};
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
    prompt: Option<PackedMark>,
    output: Option<PackedMark>,
}

impl RowMarks {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.prompt.is_none() && self.output.is_none()
    }

    pub fn get(&self, kind: RowKind) -> Option<RowMark> {
        let slot = match kind {
            RowKind::Prompt => self.prompt,
            RowKind::Output => self.output,
        };
        slot.map(|mark| mark.unpack(kind))
    }

    fn slot(&mut self, kind: RowKind) -> &mut Option<PackedMark> {
        match kind {
            RowKind::Prompt => &mut self.prompt,
            RowKind::Output => &mut self.output,
        }
    }

    /// Set a mark, replacing the one of the same kind.
    pub fn set(&mut self, mark: RowMark) {
        *self.slot(mark.kind) = Some(PackedMark::new(mark));
    }

    pub fn remove(&mut self, kind: RowKind) {
        *self.slot(kind) = None;
    }

    /// Marks in the order their blocks were created, a block's prompt before its output.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = RowMark> + use<> {
        let prompt = self.get(RowKind::Prompt);
        let output = self.get(RowKind::Output);
        let output_first =
            matches!((prompt, output), (Some(prompt), Some(output)) if output.block < prompt.block);
        let marks = if output_first { [output, prompt] } else { [prompt, output] };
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
    }

    /// Account for `count` cells inserted at the start of the row.
    pub fn shift(&mut self, count: usize) {
        self.map_columns(|column| column + count);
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

/// Marks that left the grid along with their rows.
#[derive(Debug, Default, Clone)]
pub(super) struct LostMarks {
    /// Last mark evicted at the top. The rows at the top of the grid continue it.
    evicted: Option<RowMark>,

    /// Newest marks whose rows were cleared or removed since the last [`Grid::take_erased`].
    erased: RowMarks,

    /// Whether any row was ever marked.
    has_marks: bool,

    /// Rows moved into history since a mark was last repeated.
    unmarked_rows: usize,
}

impl<T> Grid<T> {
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

        let evicted = self.lost_marks.evicted.filter(|_| last == top && line >= top);
        let evicted =
            evicted.map(|mark| (top, RowMark { column: Column(0), continued: true, ..mark }));

        (last..=line.0)
            .rev()
            .map(Line)
            .flat_map(|line| self[line].marks().iter().rev().map(move |mark| (line, mark)))
            .chain(evicted)
    }

    /// Mark of the block `line` belongs to.
    ///
    /// The cost is bounded by the size of the screen, not that of the history.
    pub(crate) fn owner(&self, line: Line) -> Option<RowMark> {
        self.marks_up(line, self.owner_scan_limit()).next().map(|(_, mark)| mark)
    }

    /// Rows above a row that have to be searched to find its block.
    fn owner_scan_limit(&self) -> usize {
        CONTINUATION_INTERVAL + 2 * self.screen_lines()
    }

    /// Mark a line, replacing its mark of the same kind.
    pub(crate) fn set_mark(&mut self, line: Line, mark: RowMark) {
        self.lost_marks.has_marks = true;
        self.raw[line].marks_mut().set(mark);
    }

    /// Whether marks were lost since the last [`Self::take_erased`].
    #[inline]
    pub(crate) fn has_erased(&self) -> bool {
        !self.lost_marks.erased.is_empty()
    }

    /// Newest marks whose rows were cleared or removed, other than by eviction.
    pub(crate) fn take_erased(&mut self) -> RowMarks {
        std::mem::take(&mut self.lost_marks.erased)
    }

    /// Record that marks were removed along with their rows.
    #[inline]
    pub(super) fn erase_marks(&mut self, marks: RowMarks) {
        if !marks.is_empty() {
            self.lost_marks.erased.merge(marks);
        }
    }

    /// Record that a row left the grid at the top. Rows must be passed top to bottom.
    #[inline]
    pub(super) fn evict_marks(&mut self, marks: RowMarks) {
        if !marks.is_empty() {
            self.lost_marks.evicted = marks.iter().next_back();
        }
    }

    /// Record that the topmost `count` rows are about to leave the grid.
    ///
    /// Storage keeps such rows around for reuse, so this also keeps them from coming back with
    /// stale marks.
    #[inline]
    pub(super) fn evict_top(&mut self, count: usize) {
        // Without shell integration there is nothing to look for.
        if self.lost_marks.has_marks {
            self.evict_top_marks(count);
        }
    }

    #[inline(never)]
    fn evict_top_marks(&mut self, count: usize) {
        let top = self.topmost_line();
        for i in 0..min(count, self.total_lines()) {
            if !self.raw[top + i].marks().is_empty() {
                let marks = self.raw[top + i].take_marks();
                self.evict_marks(marks);
            }
        }
    }

    /// Forget which block the topmost rows continue.
    pub(super) fn forget_evicted(&mut self) {
        self.lost_marks.evicted = None;
    }

    /// Record that `count` rows moved into history, repeating the mark of their block if it has
    /// become distant.
    #[inline]
    pub(super) fn moved_into_history(&mut self, count: usize) {
        if !self.lost_marks.has_marks {
            return;
        }

        self.lost_marks.unmarked_rows += count;
        if self.lost_marks.unmarked_rows >= CONTINUATION_INTERVAL && self.history_size() > 0 {
            self.lost_marks.unmarked_rows = 0;
            self.repeat_mark(Line(-1));
        }
    }

    #[inline(never)]
    fn repeat_mark(&mut self, line: Line) {
        if self.raw[line].marks().is_empty() {
            if let Some(mark) = self.owner(line) {
                let mark = RowMark { column: Column(0), continued: true, ..mark };
                self.raw[line].marks_mut().set(mark);
            }
        }
    }

    /// Repeat marks at regular distances after the rows were rearranged.
    pub(super) fn rebuild_repeated_marks(&mut self) {
        let mut owner = self.lost_marks.evicted;
        let mut distance = 0;
        for line in (self.topmost_line().0..=self.bottommost_line().0).map(Line) {
            let marks = self.raw[line].marks_mut();
            for mark in marks.iter().filter(|mark| mark.continued) {
                marks.remove(mark.kind);
            }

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
        }
        self.lost_marks.unmarked_rows = distance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
