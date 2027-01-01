//! Tables printed by `get`.
//!
//! Columns are padded with at least three blanks, and start below their header. A watched table can
//! get wider while it is printed, then the cells of a line are told apart by the blanks between
//! them.

use std::ops::Range;

use super::{Command, Level, Output, Resource, known, status};

/// Blanks between two columns, at the least. The text in a cell has single ones.
const GAP: usize = 2;

/// The first line of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// Names of the columns, and where they start.
    columns: Vec<(String, usize)>,
}

/// A part of a line that is in one column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub column: String,
    /// Without the blanks around it. Empty if there is nothing in it.
    pub range: Range<usize>,
    pub text: String,
}

/// A line about a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Only the one with the name if the others cannot be told apart.
    pub cells: Vec<Cell>,
    pub resource: Resource,
    /// Index of the cell that names it.
    pub name: usize,
}

/// Parts of a line with a gap between them, `limit` at most.
fn split(line: &[char], limit: usize) -> Vec<Range<usize>> {
    let end = line.iter().rposition(|c| *c != ' ').map_or(0, |last| last + 1);
    let mut parts: Vec<Range<usize>> = Vec::new();
    for index in (0..end).filter(|index| line[*index] != ' ') {
        let is_last = parts.len() == limit;
        match parts.last_mut() {
            Some(part) if index < part.end + GAP || is_last => part.end = index + 1,
            _ => parts.push(index..index + 1),
        }
    }
    parts
}

fn text(line: &[char]) -> String {
    line.iter().collect()
}

impl Header {
    /// Whether a line with these characters in front is worth a closer look.
    pub fn is_likely(cell: &dyn Fn(usize) -> char) -> bool {
        matches!((cell(0), cell(1)), ('N' | 'L' | 'E', 'A' | 'V'))
    }

    pub fn parse(line: &[char]) -> Option<Self> {
        let columns: Vec<_> = split(line, usize::MAX)
            .into_iter()
            .map(|range| (text(&line[range.clone()]), range.start))
            .collect();
        let (first, start) = columns.first()?;
        let is_first = matches!(first.as_str(), "NAME" | "NAMESPACE" | "LAST SEEN" | "EVENT");
        let is_header = |(name, _): &(String, usize)| !name.chars().any(|c| c.is_lowercase());
        (*start == 0 && is_first && columns.iter().all(is_header)).then_some(Self { columns })
    }

    /// The header that `--no-headers` left out. Where its columns start is not known.
    pub fn omitted(command: &Command) -> Option<Self> {
        let kind = known(command.only_kind()?)?;
        let (columns, wide) = kind.columns;
        let is_wide = command.output == Output::Wide;
        if columns.is_empty() || is_wide && wide.is_empty() {
            return None;
        }
        let namespace = (command.all_namespaces && kind.namespaced).then_some(&"NAMESPACE");
        let wide = wide.iter().filter(|_| is_wide);
        let labels = command.show_labels.then_some(&"LABELS");
        let names = namespace.into_iter().chain(columns).chain(wide).chain(labels);
        Some(Self { columns: names.map(|name| (name.to_string(), usize::MAX)).collect() })
    }

    pub fn has(&self, column: &str) -> bool {
        self.index(column).is_some()
    }

    fn index(&self, column: &str) -> Option<usize> {
        self.columns.iter().position(|(name, _)| name == column)
    }

    /// Cells of a line below it, `None` if they cannot be told apart.
    pub fn cells(&self, line: &[char]) -> Option<Vec<Cell>> {
        let ranges = self.aligned(line).or_else(|| {
            let parts = split(line, self.columns.len());
            (parts.len() == self.columns.len()).then_some(parts)
        })?;
        let cells = self.columns.iter().zip(ranges).map(|((column, _), range)| Cell {
            column: column.clone(),
            text: text(&line[range.clone()]),
            range,
        });
        Some(cells.collect())
    }

    /// Ranges of the cells if all of them start below their header.
    fn aligned(&self, line: &[char]) -> Option<Vec<Range<usize>>> {
        let blank = |index: usize| line.get(index).is_none_or(|c| *c == ' ');
        let mut ranges = Vec::with_capacity(self.columns.len());
        for (index, (_, start)) in self.columns.iter().enumerate() {
            let next = self.columns.get(index + 1).map(|(_, start)| *start);
            if *start == usize::MAX || *start > 0 && !(blank(start - 1) && blank(start - 2)) {
                return None;
            }
            let end = next.unwrap_or(line.len()).min(line.len());
            let start = (*start).min(end);
            let cell = &line[start..end];
            let Some(last) = cell.iter().rposition(|c| *c != ' ') else {
                ranges.push(start..start);
                continue;
            };
            // Only the last one can have gaps in it.
            if cell[0] == ' ' || next.is_some() && split(cell, usize::MAX).len() > 1 {
                return None;
            }
            ranges.push(start..start + last + 1);
        }
        Some(ranges)
    }
}

impl Row {
    /// Read a line of a table below its header.
    pub fn read(command: &Command, header: Option<&Header>, line: &[char]) -> Option<Self> {
        if !command.prints_rows() {
            return None;
        }
        if command.output == Output::Name {
            return Self::only_name(command, split(line, usize::MAX).first()?.clone(), None, line)
                .filter(|row| row.cells[0].text.contains('/'));
        }

        let omitted = if command.no_headers { Header::omitted(command) } else { None };
        let header = header.or(omitted.as_ref());
        let Some(header) = header else {
            // Names come first, unless there are namespaces as well.
            let has_name = command.no_headers && !command.all_namespaces;
            let first = split(line, usize::MAX).first().filter(|_| has_name)?.clone();
            return Self::only_name(command, first, None, line);
        };
        if command.output == Output::CustomColumns {
            let first = split(line, usize::MAX).first()?.clone();
            let is_first = header.columns[0].0 == "NAME";
            return Self::only_name(command, first, None, line).filter(|_| is_first);
        }

        let namespace = header.index("NAMESPACE");
        let is_event = command.only_kind() == Some("event");
        let name = header.index(if is_event { "OBJECT" } else { "NAME" })?;
        let Some(cells) = header.cells(line) else {
            // The first ones are never empty.
            let parts = split(line, usize::MAX);
            if is_event || parts.len() < 2 || namespace.map_or(0, |index| index + 1) != name {
                return None;
            }
            let namespace = namespace.map(|index| text(&line[parts[index].clone()]));
            return Self::only_name(command, parts[name].clone(), namespace.as_deref(), line);
        };
        let namespace = namespace.map(|index| cells[index].text.as_str());
        let resource = if is_event {
            let namespace = match namespace {
                Some(namespace) => super::Namespace::Named(namespace.into()),
                None => command.default_namespace(),
            };
            Resource::from_reference(&cells[name].text, namespace)
        } else {
            Resource::of(command, &cells[name].text, namespace)
        }?;
        Some(Self { cells, resource, name })
    }

    fn only_name(
        command: &Command,
        range: Range<usize>,
        namespace: Option<&str>,
        line: &[char],
    ) -> Option<Self> {
        let text = text(&line[range.clone()]);
        let resource = Resource::of(command, &text, namespace)?;
        let cell = Cell { column: "NAME".into(), range, text };
        Some(Self { cells: vec![cell], resource, name: 0 })
    }

    pub fn cell(&self, column: &str) -> Option<&Cell> {
        self.cells.iter().find(|cell| cell.column == column && !cell.text.is_empty())
    }

    /// Whether the line is about an event. Then the resource is what it happened to.
    pub fn is_event(&self) -> bool {
        self.cells[self.name].column == "OBJECT"
    }

    /// Cells that are worth a look, and how much.
    pub fn marks(&self, max_restarts: u32) -> Vec<(Range<usize>, Level)> {
        let marks = self.cells.iter().filter(|cell| !cell.text.is_empty());
        marks
            .filter_map(|cell| {
                let level = status::level(self, cell, max_restarts)?;
                Some((cell.range.clone(), level))
            })
            .collect()
    }
}
