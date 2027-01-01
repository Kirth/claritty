//! The order of rows.

use std::cmp::Ordering;

use super::detect::Table;
use super::filter::Filter;
use super::line::Line;
use super::value::{Date, Value, natural_cmp};

/// A column to sort by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortKey {
    pub column: usize,
    pub is_descending: bool,
}

/// What a cell is compared by. Those of the later kinds are last whatever the direction is.
enum Key<'a> {
    Value(Value),
    Text(&'a str),
    Empty,
    /// The line did not fit the table.
    Stray,
}

impl Key<'_> {
    fn rank(&self) -> u8 {
        match self {
            Self::Value(_) => 0,
            Self::Text(_) => 1,
            Self::Empty => 2,
            Self::Stray => 3,
        }
    }

    fn compare(&self, other: &Self, is_descending: bool) -> Ordering {
        let ordering = match (self, other) {
            (Self::Value(a), Self::Value(b)) => a.compare(b),
            (Self::Text(a), Self::Text(b)) => natural_cmp(a, b),
            _ => return self.rank().cmp(&other.rank()),
        };
        if is_descending { ordering.reverse() } else { ordering }
    }
}

/// Indices of the rows that the filter lets through, in order.
///
/// Rows that are equal stay in the order they were printed in. `lines` are the ones the table was
/// found in. `today` is for dates without a year.
pub fn arrange(
    lines: &[impl AsRef<Line>],
    table: &Table,
    sort: &[SortKey],
    filter: &Filter,
    today: Option<Date>,
) -> Vec<u32> {
    let line = |row: usize| lines[table.rows[row].line as usize].as_ref();
    let shown = (0..table.rows.len())
        .filter(|row| filter.is_empty() || filter.matches(line(*row), &table.rows[*row]));
    let order: Vec<u32> = shown.map(|row| row as u32).collect();

    let sort: Vec<_> = sort.iter().filter(|key| key.column < table.columns.len()).collect();
    if sort.is_empty() {
        return order;
    }
    let keys: Vec<Vec<Key<'_>>> = sort
        .iter()
        .map(|key| {
            let kind = table.columns[key.column].kind;
            // Those that are left out cost nothing.
            let of = |row: &u32| {
                let (line, row) = (line(*row as usize), &table.rows[*row as usize]);
                if row.is_stray() {
                    return Key::Stray;
                }
                let Some(cell) = row.cell(key.column) else { return Key::Empty };
                let text = line.slice(cell.range());
                match kind.parse(text, today) {
                    Some(value) => Key::Value(value),
                    None if super::value::is_placeholder(text) => Key::Empty,
                    None => Key::Text(text),
                }
            };
            order.iter().map(of).collect()
        })
        .collect();

    let mut places: Vec<u32> = (0..order.len() as u32).collect();
    places.sort_by(|a, b| {
        let (a, b) = (*a as usize, *b as usize);
        sort.iter()
            .zip(&keys)
            .map(|(key, keys)| keys[a].compare(&keys[b], key.is_descending))
            .find(|ordering| ordering.is_ne())
            .unwrap_or(Ordering::Equal)
    });
    places.iter().map(|place| order[*place as usize]).collect()
}
