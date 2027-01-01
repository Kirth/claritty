//! Finding tables and their cells.

use std::ops::Range;

use super::line::{Line, is_blank};
use super::value::Kind;

/// Lines at the start of a paragraph that can be something else before the header.
const MAX_PREAMBLE: usize = 3;

/// Share of the lines that do not have to fit.
const TOLERANCE: f32 = 0.1;

/// Lines at the end that are left out if the rest is a table without them.
const MAX_TRAILING: usize = 3;

/// Share of the values that has to be of the kind of a column for it to tell a header from a row.
const TYPED_SHARE: f32 = 0.8;

/// Values looked at to find out the kind of a column.
const MAX_SAMPLE: usize = 1000;

/// Fewest rows of a table.
const MIN_ROWS: usize = 2;

/// Widest header considered, in cells.
const MAX_HEADER: usize = 2000;

/// How the columns of a table are told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// They are at the same place on every line, with blanks in between.
    Aligned,
    /// Every word is one, and the last one is the rest of the line. That is how programs like `ps`
    /// continue once a value did not fit.
    Words,
    Tabs,
    /// Lines made of characters, like `|`.
    Ruled,
}

/// A table among the lines it was found in.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// Index of the line with the names of the columns.
    pub header: usize,
    /// The lines it takes, with the header.
    pub lines: Range<usize>,
    pub layout: Layout,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// Empty for the labels of `free`.
    pub name: String,
    pub kind: Kind,
    /// The values end at the same cell, rather than starting at one.
    pub is_right_aligned: bool,
    /// Cells the name and the widest value take.
    pub width: usize,
    /// Where values start that are not indented. Only set if they start at the same cell.
    pub start: Option<usize>,
}

/// A line of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Index of the line.
    pub line: u32,
    /// `None` if the line does not fit the table.
    cells: Option<Box<[Cell]>>,
    /// Something did not fit its column, so what is behind that is not below the header.
    is_shifted: bool,
}

/// Where the text of a cell is on its line, without the blanks around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    start: u32,
    end: u32,
}

impl Cell {
    const EMPTY: Self = Self { start: 0, end: 0 };

    fn new(range: Option<Range<usize>>) -> Self {
        let Range { start, end } = range.unwrap_or(0..0);
        Self { start: start as u32, end: end as u32 }
    }

    /// Cells of the terminal, counted from the start of the line.
    pub fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    fn is_empty(self) -> bool {
        self.start >= self.end
    }

    fn width(self) -> usize {
        self.range().len()
    }
}

impl Table {
    /// Whether the header has nothing in lower case.
    fn is_upper(&self) -> bool {
        !self.columns.iter().any(|column| column.name.chars().any(char::is_lowercase))
    }

    fn has_values(&self) -> bool {
        self.columns.iter().any(|column| column.kind != Kind::Text)
    }

    /// How far a value is moved to the right in its column, like the names in a tree.
    pub fn indent(&self, row: &Row, column: usize) -> usize {
        let start = self.columns.get(column).and_then(|column| column.start);
        match start.zip(row.cell(column)).filter(|_| !row.is_shifted) {
            Some((start, cell)) => cell.range().start.saturating_sub(start),
            None => 0,
        }
    }
}

impl Row {
    fn new(line: usize, cells: Option<Box<[Cell]>>) -> Self {
        Self { line: line as u32, cells, is_shifted: false }
    }

    /// What is in a column, `None` if that is nothing.
    pub fn cell(&self, column: usize) -> Option<Cell> {
        self.cells.as_ref()?.get(column).copied().filter(|cell| !cell.is_empty())
    }

    /// The same with whether it is where the others of its column are.
    fn placed(&self, column: usize) -> Option<(Cell, bool)> {
        self.cell(column).map(|cell| (cell, !self.is_shifted))
    }

    /// Whether the line is something else in the middle of the table, like a message.
    pub fn is_stray(&self) -> bool {
        self.cells.is_none()
    }
}

/// Find the tables in the output of a command, from top to bottom.
///
/// A blank line ends a table, and so does a line that repeats its header.
pub fn find(lines: &[impl AsRef<Line>]) -> Vec<Table> {
    let lines: Vec<&Line> = lines.iter().map(AsRef::as_ref).collect();
    let mut tables = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        if lines[start].is_blank() {
            start += 1;
            continue;
        }
        let end = (start..lines.len()).find(|i| lines[*i].is_blank()).unwrap_or(lines.len());
        find_in_paragraph(&lines, start..end, &mut tables);
        start = end;
    }
    tables
}

fn find_in_paragraph(lines: &[&Line], mut paragraph: Range<usize>, tables: &mut Vec<Table>) {
    while paragraph.len() > MIN_ROWS {
        let candidates = paragraph.start..paragraph.end.min(paragraph.start + MAX_PREAMBLE + 1);
        let found = candidates.filter(|header| is_header(lines[*header])).find_map(|header| {
            // The same header again starts another table.
            let text = lines[header].text().trim_end();
            let again = (header + 1..paragraph.end).find(|i| lines[*i].text().trim_end() == text);
            let end = again.unwrap_or(paragraph.end);
            Some((find_below(lines, header, end)?, end))
        });
        let Some((table, end)) = found else { return };
        tables.push(table);
        paragraph.start = end;
    }
}

/// Whether a line can be the header of a table at all.
fn is_header(line: &Line) -> bool {
    let text = line.text();
    line.width() <= MAX_HEADER
        && text.chars().any(char::is_alphabetic)
        // `Name:   web-1` is the description of a single thing.
        && !text.split(is_blank).any(|word| word.ends_with(':'))
}

/// The table with a header, whose rows are in front of `end`.
fn find_below(lines: &[&Line], header: usize, end: usize) -> Option<Table> {
    if let Some(table) = ruled(lines, header, end) {
        return Some(table);
    }
    for dropped in 0..=MAX_TRAILING {
        let end = end.checked_sub(dropped).filter(|end| *end > header + MIN_ROWS)?;
        let found = tabs(lines, header, end).or_else(|| {
            let aligned = aligned(lines, header, end);
            let words = words(lines, header, end);
            // Values that do not fit move what is behind them, until there are no columns left.
            let is_finer = words.as_ref().is_some_and(|words| {
                aligned.as_ref().is_none_or(|other| other.columns.len() < words.columns.len())
            });
            if is_finer { words } else { aligned }
        });
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Put a table together, if it has enough rows and its header is one. That is certain with `is_marked`.
fn build(
    lines: &[&Line],
    header: usize,
    is_marked: bool,
    layout: Layout,
    names: Vec<String>,
    mut rows: Vec<Row>,
) -> Option<Table> {
    // What is behind the last row does not belong to the table.
    while rows.last().is_some_and(Row::is_stray) {
        rows.pop();
    }
    let strays = rows.iter().filter(|row| row.is_stray()).count();
    if names.len() < 2
        || rows.len() < MIN_ROWS + strays
        || strays as f32 > TOLERANCE * rows.len() as f32
    {
        return None;
    }

    let mut has_values = false;
    let columns: Vec<_> = names
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let (kind, share) = kind_of(lines, &rows, index);
            has_values |= kind != Kind::Text && share >= TYPED_SHARE;
            let has_places = matches!(layout, Layout::Aligned | Layout::Ruled);
            column(name, kind, has_places, rows.iter().filter_map(|row| row.placed(index)))
        })
        .collect();

    // A row of names, like that of `ls`, is no header.
    let is_typed = columns.iter().any(|column| Kind::is_typed(&column.name));
    let end = rows.last()?.line as usize + 1;
    let table = Table { header, lines: header..end, layout, columns, rows };
    (is_marked || !is_typed && (has_values || table.is_upper())).then_some(table)
}

fn column(
    name: String,
    kind: Kind,
    has_places: bool,
    cells: impl Iterator<Item = (Cell, bool)>,
) -> Column {
    let (mut placed, mut widest) = (Vec::new(), 0);
    for (cell, is_placed) in cells {
        widest = cell.width().max(widest);
        if is_placed && has_places {
            placed.push(cell);
        }
    }
    let first = placed.iter().map(|cell| cell.start).min();
    let last = placed.iter().map(|cell| cell.end).max();
    let starts = placed.iter().filter(|cell| Some(cell.start) == first).count();
    let ends = placed.iter().filter(|cell| Some(cell.end) == last).count();
    let is_right_aligned = if has_places {
        ends > starts && ends as f32 >= (1. - TOLERANCE) * placed.len() as f32
    } else {
        kind.is_numeric()
    };
    // Most values of a column with a tree are indented.
    let start = first.filter(|_| !is_right_aligned).map(|start| start as usize);
    if let Some(start) = start {
        let indented = placed.iter().map(|cell| cell.range().end - start).max();
        widest = widest.max(indented.unwrap_or(0));
    }
    let width = widest.max(name.chars().count());
    Column { name, kind, is_right_aligned, width, start }
}

/// Where a header is cut into names.
#[derive(Debug, Clone)]
struct Gap {
    /// Blank cells between two words of the header.
    cells: Range<usize>,
    /// The cell in between that is blank on nearly all lines.
    cut: usize,
    /// The word behind it.
    next: Range<usize>,
}

/// A table whose columns are at the same place on every line.
fn aligned(lines: &[&Line], header: usize, end: usize) -> Option<Table> {
    let line = lines[header];
    let words = line.words();
    let (first, last) = (words.first()?.start, words.last()?.end);
    // `az` and others underline the names.
    let is_underlined = lines.get(header + 1).is_some_and(|line| is_underline(line));
    let body = header + 1 + usize::from(is_underlined)..end;
    if body.is_empty() {
        return None;
    }

    // How often something is in a cell of the header that is blank there.
    let mut occupied = vec![0usize; last];
    let blanks: Vec<_> = (0..last).filter(|cell| !line.is_occupied(*cell)).collect();
    for row in &lines[body.clone()] {
        for cell in blanks.iter().take_while(|cell| **cell < row.width()) {
            occupied[*cell] += usize::from(row.is_occupied(*cell));
        }
    }
    let limit = (TOLERANCE * body.len() as f32) as usize;

    let mut gaps = Vec::new();
    for pair in words.windows(2) {
        let cells = pair[0].end..pair[1].start;
        match best_cut(&occupied, cells.clone(), limit) {
            Some(cut) => gaps.push(Gap { cells, cut, next: pair[1].clone() }),
            // A name of two words.
            None if cells.len() == 1 => (),
            None => return None,
        }
    }
    // The name of the first column can be missing.
    let labels = (first >= 2)
        .then(|| {
            let cut = best_cut(&occupied, 0..first, limit)?;
            let has_labels = lines[body.clone()].iter().any(|row| row.trim(0..cut).is_some());
            has_labels.then(|| Gap { cells: 0..first, cut, next: words[0].clone() })
        })
        .flatten();
    gaps.splice(0..0, labels);

    // Names of two words may have short values.
    let is_column = |gap: &Gap| {
        // `Mounted on`.
        let continues = line.slice(gap.next.clone()).starts_with(char::is_lowercase)
            && line.text().trim_start().starts_with(char::is_uppercase);
        gap.cells.len() > 1 || !continues && starts_column(&lines[body.clone()], gap)
    };
    gaps.retain(is_column);
    let cuts: Vec<_> = gaps.iter().map(|gap| gap.cut).collect();
    let names: Vec<_> = parts(line, &cuts).map(|name| name_at(line, name)).collect();
    let count = names.len();
    // Every word of the header is a name.
    let has_names = count == words.len() && names.iter().all(|name| !name.is_empty());
    let rows = body.map(|index| {
        let line = lines[index];
        let fits = cuts.iter().all(|cut| !line.is_occupied(*cut));
        let cells = fits.then(|| parts(line, &cuts).map(Cell::new).collect::<Box<[_]>>());
        // A message that is shorter than the first column.
        let cells = cells.filter(|cells| count < 3 || cells[1..].iter().any(|c| !c.is_empty()));
        Row::new(index, cells)
    });
    let rows = mend(lines, rows.collect(), count, has_names);
    let table = build(lines, header, is_underlined, Layout::Aligned, names, rows)?;

    // With nothing but single blanks it could be a sentence.
    let has_wide_gap = gaps.iter().any(|gap| gap.cells.len() > 1);
    let is_certain = has_wide_gap || table.has_values() && table.is_upper();
    is_certain.then_some(table)
}

/// Find the cells of lines where something did not fit its column, going by the other lines.
fn mend(lines: &[&Line], mut rows: Vec<Row>, count: usize, has_names: bool) -> Vec<Row> {
    if !rows.iter().any(Row::is_stray) {
        return rows;
    }
    let kinds: Vec<_> = (0..count).map(|column| kind_of(lines, &rows, column).0).collect();
    // Of a message with enough words nothing else would tell that it is none.
    let can_be_words = has_names && kinds.iter().filter(|kind| **kind != Kind::Text).count() >= 2;
    for row in rows.iter_mut().filter(|row| row.is_stray()) {
        let line = lines[row.line as usize];
        row.cells = by_gaps(line, count)
            .or_else(|| by_words(line, count).filter(|_| can_be_words))
            .filter(|cells| fits_kinds(line, cells, &kinds));
        row.is_shifted = row.cells.is_some();
    }
    rows
}

/// What the values of a column are, and how many of them.
fn kind_of(lines: &[&Line], rows: &[Row], column: usize) -> (Kind, f32) {
    let step = rows.len().div_ceil(MAX_SAMPLE).max(1);
    let values = rows.iter().step_by(step).filter_map(|row| {
        let cell = row.cell(column)?;
        Some(lines[row.line as usize].slice(cell.range()))
    });
    Kind::of_values(values)
}

/// The cell between two columns: one that hardly any line has something in.
fn best_cut(occupied: &[usize], gap: Range<usize>, limit: usize) -> Option<usize> {
    let fewest = gap.clone().map(|cell| occupied[cell]).min().filter(|count| *count <= limit)?;
    let is_free = |cell: &usize| occupied[*cell] == fewest;
    // Right in front of the next name, or the widest place. Values can have blanks as well.
    if is_free(&(gap.end - 1)) {
        return Some(gap.end - 1);
    }
    let mut best = gap.start..gap.start;
    let mut cell = gap.start;
    while cell < gap.end {
        let end = (cell..gap.end).find(|cell| !is_free(cell)).unwrap_or(gap.end);
        if end - cell >= best.len() && end > cell {
            best = cell..end;
        }
        cell = end + 1;
    }
    (!best.is_empty()).then(|| best.end - 1)
}

/// Whether the word behind a single blank is the name of a column of its own, going by what is below
/// it: that starts or ends where the word does, or what is in front of it ends where that does.
fn starts_column(rows: &[&Line], gap: &Gap) -> bool {
    let (mut total, mut starting, mut ending, mut before) = (0, 0, 0, 0);
    for row in rows.iter().filter(|row| !row.is_occupied(gap.cut)) {
        // Further to the right it is a value of another column.
        let start = row.trim(gap.cut..row.width()).map(|cells| cells.start);
        let Some(start) = start.filter(|start| *start < gap.next.end) else { continue };
        let end = (start..row.width()).find(|cell| !row.is_occupied(*cell));
        total += 1;
        starting += usize::from(start == gap.next.start);
        ending += usize::from(end.unwrap_or(row.width()) == gap.next.end);
        before += usize::from(row.is_occupied(gap.cells.start - 1));
    }
    total > 0 && starting.max(ending).max(before) as f32 >= (1. - TOLERANCE) * total as f32
}

/// The parts of a line between cuts, without the blanks around them.
fn parts<'a>(line: &'a Line, cuts: &'a [usize]) -> impl Iterator<Item = Option<Range<usize>>> + 'a {
    let starts = std::iter::once(0).chain(cuts.iter().copied());
    let ends = cuts.iter().copied().chain([usize::MAX]);
    starts.zip(ends).map(|(start, end)| line.trim(start..end))
}

fn name_at(line: &Line, cells: Option<Range<usize>>) -> String {
    cells.map(|cells| line.slice(cells).to_owned()).unwrap_or_default()
}

/// Cells with at least two blanks between them.
fn by_gaps(line: &Line, count: usize) -> Option<Box<[Cell]>> {
    let mut cells: Vec<Range<usize>> = Vec::new();
    for word in line.words() {
        match cells.last_mut() {
            Some(last) if word.start == last.end + 1 => last.end = word.end,
            _ => cells.push(word),
        }
    }
    (cells.len() == count).then(|| cells.into_iter().map(|cell| Cell::new(Some(cell))).collect())
}

/// One word for each column but the last one, which gets the rest.
fn by_words(line: &Line, count: usize) -> Option<Box<[Cell]>> {
    let words = line.words();
    let mut cells: Vec<_> = words.get(..count)?.iter().cloned().map(Some).collect();
    let last = cells.last_mut()?.as_mut()?;
    last.end = words.last()?.end;
    Some(cells.into_iter().map(Cell::new).collect())
}

/// Whether values are what others of their columns are.
fn fits_kinds(line: &Line, cells: &[Cell], kinds: &[Kind]) -> bool {
    kinds.iter().zip(cells).filter(|(kind, _)| **kind != Kind::Text).all(|(kind, cell)| {
        let text = line.slice(cell.range());
        super::value::is_placeholder(text) || kind.parse(text, None).is_some()
    })
}

/// A table whose columns are words, like that of `ps` with values that do not fit.
fn words(lines: &[&Line], header: usize, end: usize) -> Option<Table> {
    let line = lines[header];
    let names: Vec<_> = line.words().into_iter().map(|word| line.slice(word).to_owned()).collect();
    let count = names.len();
    if count < 4 || names.iter().any(|name| name.chars().any(char::is_lowercase)) {
        return None;
    }
    let rows =
        (header + 1..end).map(|index| Row::new(index, by_words(lines[index], count))).collect();
    let table = build(lines, header, false, Layout::Words, names, rows)?;

    // It takes more than enough words on every line: the values have to make sense.
    let typed = table.columns.iter().enumerate().filter(|(_, column)| column.kind != Kind::Text);
    let typed: Vec<_> = typed.collect();
    let fitting = typed.iter().all(|(index, column)| {
        let values = table.rows.iter().filter_map(|row| {
            let cell = row.cell(*index)?;
            Some(lines[row.line as usize].slice(cell.range()))
        });
        let (mut total, mut fitting) = (0, 0);
        for value in values {
            total += 1;
            let fits = column.kind.parse(value, None).is_some();
            fitting += usize::from(fits || super::value::is_placeholder(value));
        }
        fitting as f32 >= (1. - TOLERANCE) * total as f32
    });
    (typed.len() >= 2 && fitting).then_some(table)
}

/// A table with tabs between the columns.
fn tabs(lines: &[&Line], header: usize, end: usize) -> Option<Table> {
    let fields = |line: &Line| -> Vec<Cell> {
        let mut fields = Vec::new();
        let mut start = 0;
        let tabs = line.runs(|c| c == '\t');
        for tab in &tabs {
            // Several in a row are seen as one run.
            let count = line.slice(tab.clone()).chars().count();
            fields.push(Cell::new(line.trim(start..tab.start)));
            fields.extend(std::iter::repeat_n(Cell::EMPTY, count - 1));
            start = tab.end;
        }
        fields.push(Cell::new(line.trim(start..usize::MAX)));
        fields
    };
    let line = lines[header];
    if !line.text().trim().contains('\t') {
        return None;
    }
    let names = fields(line).into_iter().map(|cell| line.slice(cell.range()).to_owned());
    let mut names: Vec<_> = names.collect();
    while names.last().is_some_and(String::is_empty) {
        names.pop();
    }
    if names.iter().any(String::is_empty) {
        return None;
    }
    let count = names.len();
    let rows = (header + 1..end).map(|index| {
        let mut cells = fields(lines[index]);
        while cells.len() > count && cells.last().is_some_and(|cell| cell.is_empty()) {
            cells.pop();
        }
        let fits = cells.len() == count;
        Row::new(index, fits.then(|| cells.into()))
    });
    build(lines, header, false, Layout::Tabs, names, rows.collect())
}

/// Whether a line only has dashes below each name.
fn is_underline(line: &Line) -> bool {
    let text = line.text();
    text.contains("--") && text.chars().all(|c| matches!(c, '-' | ' '))
        || text.contains("==") && text.chars().all(|c| matches!(c, '=' | ' '))
}

fn is_vertical(c: char) -> bool {
    matches!(c, '|' | '│' | '┃' | '║' | '┆' | '┊')
}

/// Whether a line only separates others, like `|---+---|`. It has to have a crossing.
fn is_rule(line: &Line) -> bool {
    let text = line.text().trim();
    let is_horizontal = |c: char| matches!(c, '-' | '=' | '─' | '━' | '═' | ':');
    let is_crossing = |c: char| c == '+' || is_vertical(c) || ('┌'..='╬').contains(&c);
    text.chars().any(is_horizontal)
        && text.chars().any(is_crossing)
        && text.chars().all(|c| is_horizontal(c) || is_crossing(c) || is_blank(c))
}

/// A table drawn with lines. Without one below the header it could be anything.
fn ruled(lines: &[&Line], header: usize, end: usize) -> Option<Table> {
    let line = lines[header];
    if is_rule(line) || !lines[..end].get(header + 1).is_some_and(|line| is_rule(line)) {
        return None;
    }
    let cuts: Vec<_> = line.runs(is_vertical).into_iter().map(|run| run.start).collect();
    // Those around the table.
    let text = line.text().trim();
    let has_left = text.starts_with(is_vertical);
    let has_right = text.ends_with(is_vertical);
    let fields = |line: &Line| -> Vec<Cell> {
        let starts = std::iter::once(0).chain(cuts.iter().map(|cut| cut + 1));
        let ends = cuts.iter().copied().chain([usize::MAX]);
        let fields = starts.zip(ends).map(|(start, end)| Cell::new(line.trim(start..end)));
        let mut fields: Vec<_> = fields.collect();
        if has_right {
            fields.pop();
        }
        if has_left {
            fields.remove(0);
        }
        fields
    };
    let names: Vec<_> =
        fields(line).into_iter().map(|cell| line.slice(cell.range()).to_owned()).collect();
    if names.len() < 2 {
        return None;
    }

    let has_cuts = |line: &Line| {
        cuts.iter().all(|cut| line.slice(*cut..*cut + 1).chars().next().is_some_and(is_vertical))
    };
    let body = (header + 2..end).filter(|index| !is_rule(lines[*index]));
    let rows = body.map(|index| {
        let line = lines[index];
        Row::new(index, has_cuts(line).then(|| fields(line).into()))
    });
    build(lines, header, true, Layout::Ruled, names, rows.collect())
}
