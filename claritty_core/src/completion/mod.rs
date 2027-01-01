//! Completing paths while a command line is typed: what is being typed, what fits, and what to type.
//!
//! [`Word::parse`] takes a command line up to the cursor, and finds the path that is typed there. It
//! errs on the side of finding none. The entries of [`Word::directory`] are then put in order by
//! [`rank`], and [`Word::insert`] says how to get from what was typed to one of them.
//!
//! What counts are the rules sh, bash, zsh and fish have in common. Where they differ there is no
//! path, or an entry cannot be inserted.

use std::cmp::Reverse;
use std::collections::HashMap;

mod commands;
mod line;

#[cfg(test)]
mod tests;

pub use commands::command_word;
pub use line::{Base, Quote, Word};

/// Longest command line looked at, in bytes.
pub const MAX_LINE_BYTES: usize = 2048;

/// Something in a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// Links count as what they lead to.
    pub is_directory: bool,
    /// It is a link, as far as that is known.
    pub is_link: bool,
    /// Size in bytes, if it is known and means something.
    pub size: Option<u64>,
    /// Seconds since 1970, if known.
    pub modified: Option<u64>,
}

/// What to type to get an entry on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Insertion {
    /// What is in front of the cursor and has to be deleted.
    pub delete: String,
    /// What to type then. There are no control characters in it.
    pub text: String,
}

/// Whether a name can be shown and typed at all.
pub fn is_typeable(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.chars().any(char::is_control)
}

/// Find the entries for what was typed, best first, as indices of `entries`.
///
/// Those which start with it come first, then those used last. `recent` has a larger number for names
/// that were used later.
pub fn rank(word: &Word, entries: &[Entry], recent: &HashMap<String, u64>) -> Vec<usize> {
    let typed = word.name();
    let match_case = typed.chars().any(char::is_uppercase);
    let fold = |text: &str| if match_case { text.to_owned() } else { text.to_lowercase() };
    let wanted = fold(typed);

    let mut found: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is_directory || !word.directories_only)
        .filter(|(_, entry)| typed.starts_with('.') || !entry.name.starts_with('.'))
        .filter_map(|(index, entry)| {
            let name = fold(&entry.name);
            let position = name.find(&wanted)?;
            word.insert(entry)?;
            let used = recent.get(&entry.name).copied().unwrap_or_default();
            Some(((position != 0, Reverse(used), entry.name.to_lowercase(), &entry.name), index))
        })
        .collect();
    found.sort();

    // Nothing is left to do for a file that is there already.
    if let [(_, index)] = found[..]
        && entries[index].name == typed
        && !entries[index].is_directory
    {
        return Vec::new();
    }
    found.into_iter().map(|(_, index)| index).collect()
}
