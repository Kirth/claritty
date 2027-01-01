//! Reading what commands print.
//!
//! Helpers turn text into [`Item`]s: the characters something is written in, and the
//! [`Entity`] it stands for. They are pure: text goes in, items come out. Whether an entity
//! exists and what can be done with it is not their business, see [`entity`](super::entity).
//!
//! A [`Helper`] knows the output of one command, so there is exactly one way to read each part of
//! it. Everything else, including text that no command printed, is left to the default helper,
//! [`generic`]. It has to guess, so it only looks at the text around the pointer and returns
//! alternatives.
//!
//! `docs/helpers.md` explains how to add one.

use std::ops::Range;
use std::sync::Arc;

use super::entity::Entity;

mod cargo;
mod find;
pub mod generic;
mod git;
mod grep;
pub mod kubectl;
mod ls;
mod options;
pub mod shell;
#[cfg(test)]
mod testing;
mod text;

pub use shell::ParsedCommand;

/// All helpers for specific commands. The first one that matches is used.
static HELPERS: &[&dyn Helper] =
    &[&ls::Ls, &git::Git, &grep::Grep, &cargo::Cargo, &find::Find, &find::Tree, &kubectl::Kubectl];

/// Knows how to read the output of a command.
pub trait Helper: Sync {
    /// Whether this is a command whose output the helper can read.
    ///
    /// Options that change the output in a way it does not know are a reason to say no.
    fn matches(&self, command: &ParsedCommand) -> bool;

    /// Find the items on one line of the output.
    ///
    /// Only asked for lines the pointer is on, in blocks of shells on this machine or, if it is configured, others. The result is
    /// kept while the pointer stays on the line. When in doubt return nothing: a reading that
    /// exists by accident is worse than none.
    ///
    /// Items may only share characters if they are alternatives for the same text, best first.
    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item>;

    /// Whether a line comes from another program that the command ran, like the tests of `cargo
    /// test`. These lines are left to the default helper.
    fn is_foreign(&self, _context: &BlockContext<'_>, _line: &[char]) -> bool {
        false
    }
}

/// What is known about the command that printed something.
///
/// Its working directory is not part of it: relative paths in entities start from there, also if
/// it was changed by a `cd` in front of the command.
pub struct BlockContext<'a> {
    /// The command, with its alias expanded.
    pub command: &'a ParsedCommand,
}

/// A line of output, and access to what is above it.
pub struct RowsView<'a> {
    /// Text of the line, joined if it is wrapped. Tabs are followed by the blanks they skip, so
    /// that the index of a character is its column, unless there are wide or combining ones.
    pub line: &'a [char],
    above: &'a dyn LinesAbove,
}

/// The output above a line.
pub trait LinesAbove {
    /// See [`RowsView::paragraph`].
    fn paragraph(&self) -> Option<Paragraph>;

    /// See [`RowsView::walk_up`].
    fn walk_up(&self, visit: &mut dyn FnMut(&LineAbove<'_>) -> bool);
}

/// A line on the way up.
///
/// There can be thousands of them. Putting the text of one together takes much longer than looking
/// at a few characters.
pub struct LineAbove<'a> {
    /// The character in a column of its first row, a blank if there is none.
    pub cell: &'a dyn Fn(usize) -> char,
    pub text: &'a dyn Fn() -> Vec<char>,
}

/// Start of the lines without a blank one in between that a line is part of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Paragraph {
    /// The first few lines, not going further than the line itself.
    pub lines: Vec<String>,
    /// Index of the line itself, if it is among them.
    pub current: Option<usize>,
}

/// Something a helper found on a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The characters of the line that become a link.
    pub range: Range<usize>,
    pub entity: Entity,
    /// What the command says about it, like `modified`.
    pub status: Option<&'static str>,
    /// What a listing in the long format says about it. Files on this machine are looked at
    /// instead.
    pub listing: Option<Arc<Listing>>,
}

/// A line of `ls -l`, as it is written there apart from the size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// Type and permissions, like `-rw-r--r--`.
    pub mode: String,
    /// Number of hard links.
    pub links: String,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub size: ListedSize,
    pub modified: String,
    /// Where a symbolic link leads.
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListedSize {
    Bytes(u64),
    /// With a unit, or in one that is not known.
    Text(String),
    /// Devices have numbers instead.
    None,
}

impl Item {
    pub fn new(range: Range<usize>, entity: Entity) -> Self {
        Self { range, entity, status: None, listing: None }
    }
}

impl<'a> RowsView<'a> {
    pub fn new(line: &'a [char], above: &'a dyn LinesAbove) -> Self {
        Self { line, above }
    }

    /// The start of the paragraph this line is in.
    ///
    /// Costs a walk up the output, so only ask if it is needed. `None` if it is too far away or
    /// not in the scrollback history anymore.
    pub fn paragraph(&self) -> Option<Paragraph> {
        self.above.paragraph()
    }

    /// Look at the lines above this one, the closest first, until `visit` returns `false`.
    ///
    /// Ends at the start of the output, or too far away. The items are kept until this line or the
    /// last one that was visited changes, so that has to be the one they depend on.
    pub fn walk_up(&self, visit: &mut dyn FnMut(&LineAbove<'_>) -> bool) {
        self.above.walk_up(visit);
    }
}

/// The helper for a command, `None` for the default one.
pub fn find(command: &ParsedCommand) -> Option<&'static dyn Helper> {
    HELPERS.iter().copied().find(|helper| helper.matches(command))
}
