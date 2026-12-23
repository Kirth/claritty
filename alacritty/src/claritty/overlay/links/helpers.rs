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

use super::entity::Entity;

pub mod generic;
mod ls;
pub mod shell;

pub use shell::ParsedCommand;

/// All helpers for specific commands. The first one that matches is used.
static HELPERS: &[&dyn Helper] = &[&ls::Ls];

/// Knows how to read the output of a command.
pub trait Helper: Sync {
    /// Whether this is a command whose output the helper can read.
    ///
    /// Options that change the output in a way it does not know are a reason to say no.
    fn matches(&self, command: &ParsedCommand) -> bool;

    /// Find the items on one line of the output.
    ///
    /// Only asked for lines the pointer is on, in blocks of shells on this machine. The result is
    /// kept while the pointer stays on the line. When in doubt return nothing: a reading that
    /// exists by accident is worse than none.
    ///
    /// Items may only share characters if they are alternatives for the same text, best first.
    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item>;
}

/// What is known about the command that printed something.
///
/// Its working directory is not part of it: relative paths in entities start from there.
pub struct BlockContext<'a> {
    /// The command, with its alias expanded.
    pub command: &'a ParsedCommand,
}

/// A line of output, and access to what is above it.
pub struct RowsView<'a> {
    /// Text of the line, joined if it is wrapped. Tabs are followed by the blanks they skip, so
    /// that the index of a character is its column, unless there are wide or combining ones.
    pub line: &'a [char],
    paragraph: &'a dyn Fn() -> Option<Paragraph>,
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
}

impl<'a> RowsView<'a> {
    pub fn new(line: &'a [char], paragraph: &'a dyn Fn() -> Option<Paragraph>) -> Self {
        Self { line, paragraph }
    }

    /// The start of the paragraph this line is in.
    ///
    /// Costs a walk up the output, so only ask if it is needed. `None` if it is too far away or
    /// not in the scrollback history anymore.
    pub fn paragraph(&self) -> Option<Paragraph> {
        (self.paragraph)()
    }
}

/// The helper for a command, `None` for the default one.
pub fn find(command: &ParsedCommand) -> Option<&'static dyn Helper> {
    HELPERS.iter().copied().find(|helper| helper.matches(command))
}
