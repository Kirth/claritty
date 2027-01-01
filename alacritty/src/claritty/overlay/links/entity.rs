//! What helpers recognise in the output, and the rules that make it safe to act on.
//!
//! Output is untrusted: anything can print anything, and files can have any name. So whatever a
//! helper claims to have found goes through the same steps, and helpers cannot skip them:
//!
//! 1. Text that could show as something other than what it is, or that cannot be a sensible
//!    path, is [rejected](Entity::is_plausible).
//! 2. On this machine nothing is underlined or offered before [`resolve`](super::resolve) found that
//!    it exists. On others that takes a [connection](crate::claritty::remote), and without one the
//!    link says that it is not verified.
//! 3. Actions only put text at the prompt, as a fixed template with the path
//!    [quoted](super::command::quote). A few of them also run, like `cd` and `ls -l` for a directory,
//!    and only at a prompt where nothing was typed.
//! 4. Output of shells on other machines has no entities on this one. They belong to the machine
//!    that the shell reported, see [`remote`](super::remote).

use std::sync::Arc;

use claritty_core::kube::Resource;

use crate::claritty::overlay::links::root::Root;

/// Longest path considered, in bytes.
const MAX_PATH_BYTES: usize = 4096;

/// Something in the output that can be acted on, as a helper read it. It may not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entity {
    /// A file or directory.
    Path {
        /// Absolute, or relative to the anchor. With the directory of the command as anchor it can
        /// also start with `~/`.
        path: String,
        /// Place in the file, if the output names one.
        position: Option<Position>,
        /// What has to be there for this to be the right reading.
        expect: Expect,
        /// Where it starts if it is relative.
        anchor: Anchor,
    },
    /// Something in a cluster, see [`kube`](super::kube). Nothing on this machine can tell whether it
    /// exists, so it is taken for that.
    Resource {
        resource: Resource,
        /// What the output says about it, as names of columns and what is in them.
        row: Arc<[(String, String)]>,
    },
    /// Something to copy, like an address.
    Text(String),
}

/// Where relative paths start.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// The directory the command ran in.
    Directory,
    /// A directory found by walking up from another one, which is given like a path in
    /// [`Entity::Path`]. Paths without it lead nowhere.
    Above(Root, String),
}

/// A place in a file, counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: Option<u32>,
}

/// What a path has to lead to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Expect {
    /// Anything that exists.
    Existing,
    /// An entry in a directory. A symbolic link does not have to lead anywhere.
    Listed,
    /// The same, but not a directory.
    ListedFile,
}

impl Entity {
    /// Whether it is worth looking up.
    pub fn is_plausible(&self) -> bool {
        match self {
            Self::Path { path, .. } => is_plausible_path(path),
            // The names were checked when it was made.
            Self::Resource { .. } => true,
            Self::Text(text) => !text.is_empty() && !text.chars().any(is_deceptive),
        }
    }
}

fn is_plausible_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.chars().any(is_deceptive)
        // These exist, but in output they are nearly always punctuation.
        && !matches!(path, "." | "/" | "~")
        // Comments, URLs without their scheme, and network shares on Windows.
        && !path.starts_with("//")
        && !path.starts_with("\\\\")
}

/// Characters that do not show as what they are: controls and bidirectional formatting.
pub fn is_deceptive(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_implausible() {
        for path in ["", ".", "/", "~", "//host/x", "\\\\host\\x", "a\nb", "a\x1b[0m", "a\u{202e}b"]
        {
            assert!(!is_plausible_path(path), "{path:?}");
        }
        for path in ["..", "a", "/a", "-rf", "$(reboot)", "a b"] {
            assert!(is_plausible_path(path), "{path:?}");
        }
    }
}
