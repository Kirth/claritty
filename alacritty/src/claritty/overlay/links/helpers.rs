//! Reading what commands print.
//!
//! Helpers turn text into [`Item`]s: the characters something is written in, and the
//! [`Entity`] it stands for. They are pure. Whether an entity exists and what can be done with it
//! is not their business.
//!
//! [`generic`] knows nothing about the command and is used for all of them.

use std::ops::Range;

use super::entity::Entity;

pub mod generic;

/// Something a helper found on a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The characters of the line that become a link.
    pub range: Range<usize>,
    pub entity: Entity,
}
