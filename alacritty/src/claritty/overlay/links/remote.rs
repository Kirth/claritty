//! Paths on other machines, in the output of shells there.
//!
//! What a shell in a [scope](alacritty_terminal::term::scopes) on another machine printed names files
//! over there. The shell reports its directory and home directory, so it is known where a path leads.
//! Whether there is something is not, unless a [channel](crate::claritty::remote) can ask.
//! Without one only those paths are links that a helper read from output it knows, or that are
//! followed by a line and column like compilers do. They are *unverified*, and shown like that.
//!
//! Command lines go to the prompt of the shell the path came from, or of another one on the same
//! machine and by the same way there. At any other prompt the path would mean something else, so
//! there is nothing to do with it but copying.

use std::path::{Component, Path, PathBuf};

use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::scopes::{Integration, Scope};
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{BlockState, ScopeKind, ScopeLevel};
use claritty_store::same_host;

use super::entity::{Anchor, Entity, is_deceptive};
use super::helpers::Item;

/// The shell on another machine that a path came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// Scopes up to the innermost one that is on another machine.
    pub chain: Vec<ScopeLevel>,
    /// Name the machine has for itself.
    pub host: Option<String>,
    /// Home directory of the shell, if it is a plain path.
    pub home: Option<String>,
    pub prompt: RemotePrompt,
}

/// Whether the prompt that is showing is that of the machine a path is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemotePrompt {
    Showing {
        /// Nothing was typed yet, as far as can be told.
        is_empty: bool,
    },
    /// Why nothing can be put there.
    Elsewhere(String),
}

impl Origin {
    /// `None` if the block is not from a shell on another machine that reports where it is.
    pub fn of<T>(terminal: &Term<T>, block: &Block) -> Option<Self> {
        if block.is_uncertain {
            return None;
        }
        let scope = terminal.scope(block.scope)?;
        let chain = remote_part(&scope.chain)?;
        if scope.integration != Integration::Present || block.cwd.is_none() {
            return None;
        }
        let home = block.environment.home.clone().filter(|home| {
            Path::new(home).is_absolute() && home != "/" && !home.chars().any(is_deceptive)
        });
        let prompt = RemotePrompt::of(terminal, block, chain);
        Some(Self { chain: chain.to_vec(), host: block.host.clone(), home, prompt })
    }

    /// The scope that is the machine.
    fn level(&self) -> Option<&ScopeLevel> {
        self.chain.last()
    }

    /// What to call the machine.
    pub fn label(&self) -> String {
        self.level().map(|level| printable(&level.to_string())).unwrap_or_default()
    }

    /// What is in front of a path for programs like `scp`, only for ssh.
    pub fn address(&self) -> Option<String> {
        let level = self.level().filter(|level| level.kind == ScopeKind::Ssh)?;
        let host = level.host.as_deref().filter(|host| !host.is_empty())?;
        let host = if host.contains(':') { format!("[{host}]") } else { host.to_owned() };
        let address = match &level.user {
            Some(user) => format!("{user}@{host}"),
            None => host,
        };
        (!address.chars().any(|c| is_deceptive(c) || c.is_whitespace())).then_some(address)
    }

    pub fn at_prompt(&self) -> bool {
        matches!(self.prompt, RemotePrompt::Showing { .. })
    }
}

impl RemotePrompt {
    fn of<T>(terminal: &Term<T>, block: &Block, chain: &[ScopeLevel]) -> Self {
        let current = terminal.current_scope();
        if let Some(reason) = elsewhere(terminal, current, block, chain) {
            return Self::Elsewhere(reason);
        }
        let is_running = terminal.mode().contains(TermMode::ALT_SCREEN)
            || terminal.blocks().active().is_none_or(|block| block.state != BlockState::Prompt);
        if is_running {
            return Self::Elsewhere("a command is running".into());
        }
        Self::Showing { is_empty: terminal.prompt_input_is_empty() == Some(true) }
    }
}

/// Why the shell that is running is not one on the machine of a block, if it is not.
fn elsewhere<T>(
    terminal: &Term<T>,
    current: &Scope,
    block: &Block,
    chain: &[ScopeLevel],
) -> Option<String> {
    let here = remote_part(&current.chain);
    if here != Some(chain) {
        let level = here.and_then(|here| here.last());
        let place = level.map_or("this machine".into(), |level| printable(&level.to_string()));
        return Some(format!("the prompt is on {place}"));
    }
    if current.is_uncertain || current.integration != Integration::Present {
        return Some("it is not known where the prompt is".into());
    }
    // One name can stand for several machines.
    let host = terminal.working_directory().and_then(|directory| directory.host.as_deref());
    let is_same = match (block.host.as_deref(), host) {
        (Some(a), Some(b)) => same_host(a, b),
        (a, b) => a == b,
    };
    (!is_same).then(|| "the prompt is on another host".into())
}

/// The scopes up to the innermost one on another machine, `None` if there is none.
pub fn remote_part(chain: &[ScopeLevel]) -> Option<&[ScopeLevel]> {
    let last = chain.iter().rposition(|level| level.kind.is_remote())?;
    Some(&chain[..=last])
}

/// Text that shows as what it is: any program can name a scope.
fn printable(text: &str) -> String {
    text.chars().take(80).map(|c| if is_deceptive(c) { '\u{fffd}' } else { c }).collect()
}

/// Absolute path for one that a helper found, without asking the machine it is on.
///
/// For paths that start at the top of a repository or workspace this takes the directory of the
/// command for that, which the second value tells.
pub fn resolve(item: &Item, base: Option<&Path>, home: Option<&str>) -> Option<(String, bool)> {
    let Entity::Path { path, anchor, .. } = &item.entity;
    let (absolute, is_assumed) = match anchor {
        Anchor::Directory => (absolute(path, base, home)?, false),
        Anchor::Above(..) if path.starts_with('/') => (path.into(), false),
        Anchor::Above(_, start) => (absolute(start, base, home)?.join(path), true),
    };
    // Where `..` leads depends on symbolic links, so it stays.
    let plain: PathBuf =
        absolute.components().filter(|component| *component != Component::CurDir).collect();
    Some((plain.into_os_string().into_string().ok()?, is_assumed))
}

/// Absolute path for one found in output.
pub fn absolute(path: &str, base: Option<&Path>, home: Option<&str>) -> Option<PathBuf> {
    super::resolve::absolute(path, base, home.map(Path::new))
}

/// Whether text that no helper read is a path for certain: a place in a file with a line and
/// column, as compilers print it.
pub fn is_place_in_source(item: &Item) -> bool {
    let Entity::Path { path, position, .. } = &item.entity;
    let name = path.rsplit('/').next().unwrap_or_default();
    // Times are written the same way.
    let extension = name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty());
    let has_extension = extension.is_some_and(|(_, extension)| {
        extension.starts_with(|c: char| c.is_ascii_alphabetic())
            && extension.chars().all(|c| c.is_ascii_alphanumeric() || c == '+')
    });
    position.is_some_and(|position| position.column.is_some()) && has_extension
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::claritty::overlay::links::entity::Expect;
    use crate::claritty::overlay::links::helpers::generic;
    use crate::claritty::overlay::links::root::Root;

    fn item(path: &str, anchor: Anchor) -> Item {
        let (path, expect) = (path.to_owned(), Expect::Existing);
        Item::new(0..1, Entity::Path { path, position: None, expect, anchor })
    }

    #[test]
    fn paths() {
        let base = Some(Path::new("/srv/app"));
        let resolve = |path: &str, base| {
            resolve(&item(path, Anchor::Directory), base, Some("/home/me")).map(|(path, _)| path)
        };
        assert_eq!(resolve("./a b", base).as_deref(), Some("/srv/app/a b"));
        assert_eq!(resolve("/etc//x/", base).as_deref(), Some("/etc/x"));
        assert_eq!(resolve("~/x", base).as_deref(), Some("/home/me/x"));
        assert_eq!(resolve("../x", base).as_deref(), Some("/srv/app/../x"));
        assert_eq!(resolve("x", None), None);

        let above = |path: &str| {
            let anchor = Anchor::Above(Root::Repository, ".".into());
            super::resolve(&item(path, anchor), base, None).unwrap()
        };
        assert_eq!(above("src/x"), ("/srv/app/src/x".into(), true));
        assert_eq!(above("/src/x"), ("/src/x".into(), false));
    }

    #[test]
    fn places_in_sources() {
        let is_place = |text: &str| {
            let text: Vec<char> = text.chars().collect();
            generic::candidates(&text, 0).iter().any(is_place_in_source)
        };
        for text in ["src/main.c:12:3: error", "a.h++:1:1", "/usr/include/x.h:7:1:"] {
            assert!(is_place(text), "{text}");
        }
        for text in ["src/main.c:12", "12:30:45", "10.0.0.1:22:1", "main.c", "Makefile:3:4"] {
            assert!(!is_place(text), "{text}");
        }
    }

    #[test]
    fn addresses() {
        let level = |kind, user: Option<&str>, host: &str| ScopeLevel {
            kind,
            label: "label".into(),
            user: user.map(Into::into),
            host: Some(host.into()),
            address: None,
            via: Vec::new(),
            context: None,
            namespace: None,
        };
        let origin = |level| Origin {
            chain: vec![level],
            host: None,
            home: None,
            prompt: RemotePrompt::Showing { is_empty: true },
        };
        let address = |level| origin(level).address();
        let ssh = ScopeKind::Ssh;
        assert_eq!(address(level(ssh, Some("me"), "jump-1")).as_deref(), Some("me@jump-1"));
        assert_eq!(address(level(ssh, None, "jump-1")).as_deref(), Some("jump-1"));
        assert_eq!(address(level(ssh, Some("me"), "::1")).as_deref(), Some("me@[::1]"));
        assert_eq!(address(level(ssh, None, "a b")), None);
        assert_eq!(address(level(ScopeKind::Docker, None, "web")), None);

        let chain = [
            level(ScopeKind::Nix, None, "x"),
            level(ssh, None, "a"),
            level(ScopeKind::Sudo, None, "b"),
        ];
        assert_eq!(remote_part(&chain), Some(&chain[..2]));
        assert_eq!(remote_part(&chain[..1]), None);
    }
}
