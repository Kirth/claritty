//! Reading captured output in tests.

use claritty_core::kube::Namespace;

use super::{
    BlockContext, Helper, Item, LineAbove, LinesAbove, Paragraph, ParsedCommand, RowsView,
};
use crate::claritty::overlay::links::entity::{Anchor, Entity, Expect};

/// Lines of output, seen from one of them.
struct Output<'a> {
    lines: &'a [Vec<char>],
    index: usize,
}

impl LinesAbove for Output<'_> {
    fn paragraph(&self) -> Option<Paragraph> {
        let is_blank = |line: &Vec<char>| line.iter().all(|c| matches!(c, ' ' | '\t'));
        let blank = self.lines[..self.index].iter().rposition(is_blank);
        let start = blank.map_or(0, |blank| blank + 1);
        let end = (self.index + 1).min(start + 8);
        let text = |line: &Vec<char>| line.iter().collect::<String>().trim_end().to_owned();
        Some(Paragraph {
            lines: self.lines[start..end].iter().map(text).collect(),
            current: (self.index < end).then(|| self.index - start),
        })
    }

    fn walk_up(&self, visit: &mut dyn FnMut(&LineAbove<'_>) -> bool) {
        for line in self.lines[..self.index].iter().rev() {
            if !visit(&LineAbove {
                cell: &|column| line.get(column).copied().unwrap_or(' '),
                text: &|| line.clone(),
            }) {
                break;
            }
        }
    }
}

/// Nothing above a line is known.
pub struct Nothing;

impl LinesAbove for Nothing {
    fn paragraph(&self) -> Option<Paragraph> {
        None
    }

    fn walk_up(&self, _: &mut dyn FnMut(&LineAbove<'_>) -> bool) {}
}

/// Output of a command in a file where each command is in front of what it printed.
pub fn fixture(fixtures: &'static str, command: &str) -> &'static str {
    let start = format!("$ {command}\n");
    let (_, output) = fixtures.split_once(&start).unwrap_or_else(|| panic!("no {command:?}"));
    if output.starts_with("$ ") { "" } else { output.split("\n$ ").next().unwrap() }
}

/// Text of a line as the terminal has it.
pub fn cells(line: &str) -> Vec<char> {
    let mut cells = Vec::new();
    for c in line.chars() {
        cells.push(c);
        while c == '\t' && !cells.len().is_multiple_of(8) {
            cells.push(' ');
        }
    }
    cells.resize(cells.len().max(80), ' ');
    cells
}

/// Items on every line and their text, `None` for lines that are left to the default helper.
pub fn read(
    helper: &dyn Helper,
    command: &str,
    alias: Option<&str>,
    output: &str,
) -> Vec<Option<Vec<(String, Item)>>> {
    let command = ParsedCommand::new(command, alias).expect("not a command");
    assert!(helper.matches(&command), "{command:?}");
    let lines: Vec<_> = output.lines().map(cells).collect();
    let read = |index: usize| {
        let (line, context) = (&lines[index], BlockContext { command: &command });
        if helper.is_foreign(&context, line) {
            return None;
        }
        let items = helper.parse(&context, &RowsView::new(line, &Output { lines: &lines, index }));
        let text = |item: &Item| line[item.range.clone()].iter().collect();
        Some(items.into_iter().map(|item| (text(&item), item)).collect())
    };
    (0..lines.len()).map(read).collect()
}

/// All items as `text=path`, with `:line:column` and the status in brackets.
///
/// Paths start with the anchor: `<repository>`, `<workspace>` or `<package>`, with where it is
/// looked for if that is not the directory of the command. `!` marks those that must not be
/// directories.
pub fn flat(helper: &dyn Helper, command: &str, output: &str) -> Vec<String> {
    let items = read(helper, command, None, output).into_iter().flatten().flatten();
    items.map(|(text, item)| format!("{text}={}", show(&item))).collect()
}

pub fn show(item: &Item) -> String {
    let (path, position, expect, anchor) = match &item.entity {
        Entity::Path { path, position, expect, anchor } => (path, position, expect, anchor),
        Entity::Resource { resource, .. } => {
            let namespace = match &resource.namespace {
                Namespace::Cluster => "*",
                Namespace::Named(namespace) => namespace,
                Namespace::Context => "",
            };
            return format!("{namespace}:{}", resource.reference());
        },
        Entity::Text(text) => return text.clone(),
    };
    let mut shown = match anchor {
        Anchor::Directory => path.clone(),
        Anchor::Above(root, start) => {
            let start = if start == "." { String::new() } else { format!(" {start}") };
            format!("<{}{start}>/{path}", format!("{root:?}").to_lowercase())
        },
    };
    if *expect == Expect::ListedFile {
        shown.insert(0, '!');
    }
    if let Some(position) = position {
        shown += &format!(":{}", position.line);
        shown += &position.column.map(|column| format!(":{column}")).unwrap_or_default();
    }
    if let Some(status) = item.status {
        shown += &format!(" [{status}]");
    }
    shown
}
