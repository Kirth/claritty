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
use std::time::{Duration, UNIX_EPOCH};

use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::scopes::{Integration, Scope};
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{BlockState, ScopeKind, ScopeLevel};
use claritty_store::same_host;

use crate::claritty::remote::agent::{DIRECTORY, Facts, LINK, REGULAR, Stat, TYPE};
use crate::claritty::remote::channel::{Channel, Status};
use crate::claritty::remote::files::{Files, Place};
use crate::claritty::remote::look::{Candidate, Found, Query};
use crate::claritty::remote::route::Route;

use super::details::{Details, FileKind};
use super::entity::{Anchor, Entity, Expect, is_deceptive};
use super::helpers::Item;
use super::is_local;
use super::resolve::{EntryCount, Kind};
use super::root::Root;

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
    /// Where the shell on this machine was when it connected.
    pub local_directory: Option<PathBuf>,
}

/// Access to the files of the machine a path is on.
#[derive(Debug, Clone, PartialEq)]
pub struct Access {
    pub channel: Channel,
    pub query: Query,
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
        let local_directory = local_directory(terminal, scope);
        Some(Self {
            chain: chain.to_vec(),
            host: block.host.clone(),
            home,
            prompt,
            local_directory,
        })
    }

    /// The same for a file that is opened.
    pub fn place(&self) -> Place {
        let level = self.level();
        Place {
            label: self.label(),
            user: level.and_then(|level| level.user.clone()),
            host: level.and_then(|level| level.host.clone()),
            own_name: self.host.clone(),
            chain: self.chain.clone(),
            is_uncertain: false,
        }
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

/// Directory of the command on this machine that a scope is within.
fn local_directory<T>(terminal: &Term<T>, scope: &Scope) -> Option<PathBuf> {
    let mut first = None;
    let mut scope = Some(scope);
    while let Some(current) = scope {
        if current.is_remote() {
            first = Some(current);
        }
        scope = current.parent.and_then(|parent| terminal.scope(parent));
    }
    let header = terminal.block(first?.header?)?;
    let local_host = claritty_store::local_hostname();
    header.cwd.clone().filter(|_| is_local(header.host.as_deref(), local_host.as_deref()))
}

/// The connection to the machine of a block, or why there is none.
pub fn channel<T>(files: &Files, terminal: &Term<T>, block: &Block) -> Result<Channel, String> {
    let route = Route::of(terminal, block)?;
    files.channel(&route)
}

/// What the card says about access to files, if there is none.
pub fn describe(channel: &Result<Channel, String>) -> Option<String> {
    match channel {
        Err(reason) if reason.is_empty() => None,
        Err(reason) => Some(format!("no access: {reason}")),
        Ok(channel) => match channel.status() {
            Status::Failed(reason) => Some(format!("no access: {reason}")),
            Status::Connecting => Some("connecting…".into()),
            Status::Idle | Status::Ready(_) => None,
        },
    }
}

/// What to ask the machine about paths that a helper found. Has as many candidates as there are items.
pub fn query(items: &[Item], base: Option<&Path>, home: Option<&str>) -> Option<Query> {
    let candidates = items.iter().map(|item| {
        let Entity::Path { path, expect, anchor, .. } = &item.entity else { return None };
        let (path, above) = match anchor {
            Anchor::Above(root, start) if !path.starts_with('/') => {
                let entry = match root {
                    Root::Repository => ".git",
                    // Reading manifests there would take too long. The lock file is only here.
                    Root::Workspace => "Cargo.lock",
                    Root::Package => "Cargo.toml",
                };
                (path.into(), Some((absolute(start, base, home)?, entry)))
            },
            _ => (absolute(path, base, home)?, None),
        };
        let plain = |path: PathBuf| -> PathBuf {
            path.components().filter(|component| *component != Component::CurDir).collect()
        };
        Some(Candidate {
            path: plain(path),
            above: above.map(|(start, entry)| (plain(start), entry)),
            broken_links: *expect != Expect::Existing,
            directories: *expect != Expect::ListedFile,
        })
    });
    candidates.collect::<Option<Vec<_>>>().map(Query).filter(|query| !query.0.is_empty())
}

/// Whether text that no helper read could be a path, so that it is worth a connection to find out.
pub fn looks_like_path(item: &Item) -> bool {
    let Entity::Path { path, .. } = &item.entity else { return false };
    path.contains('/') || is_place_in_source(item)
}

fn followed(stat: &Stat) -> Option<&Facts> {
    stat.followed.as_ref().or(stat.target.is_none().then_some(&stat.own))
}

/// What there is, for the menu.
pub fn kind(found: &Found) -> Kind {
    match followed(&found.stat) {
        None => Kind::BrokenLink,
        Some(facts) => match facts.mode & TYPE {
            DIRECTORY => Kind::Directory,
            REGULAR => Kind::File { size: facts.size, executable: facts.mode & 0o111 != 0 },
            _ => Kind::Special,
        },
    }
}

/// What there is, for the card.
pub fn details(found: &Found) -> Details {
    let followed = followed(&found.stat);
    let facts = followed.unwrap_or(&found.stat.own);
    let kind = match facts.mode & TYPE {
        _ if followed.is_none() => FileKind::BrokenLink,
        DIRECTORY => FileKind::Directory,
        REGULAR if facts.mode & 0o111 != 0 => FileKind::Executable,
        REGULAR => FileKind::File,
        0o140000 => FileKind::Socket,
        0o010000 => FileKind::Pipe,
        0o060000 => FileKind::BlockDevice,
        0o020000 => FileKind::CharacterDevice,
        LINK => FileKind::BrokenLink,
        _ => FileKind::Unknown,
    };
    let is_file = matches!(kind, FileKind::File | FileKind::Executable);
    let modified = facts.modified.and_then(|seconds| {
        let age = Duration::from_secs(seconds.unsigned_abs());
        if seconds < 0 { UNIX_EPOCH.checked_sub(age) } else { UNIX_EPOCH.checked_add(age) }
    });
    Details {
        kind,
        size: is_file.then_some(facts.size),
        entries: found
            .entries
            .map(|count| EntryCount { count: count.min(1000), more: count > 1000 }),
        modified,
        mode: followed.map(|facts| facts.mode & 0o7777),
        owner: Some((facts.user.clone(), facts.group.clone())),
        link: found
            .stat
            .target
            .as_ref()
            .map(|target| PathBuf::from(String::from_utf8_lossy(target).into_owned())),
    }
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
    let Entity::Path { path, anchor, .. } = &item.entity else { return None };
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
    let Entity::Path { path, position, .. } = &item.entity else { return false };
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
            local_directory: None,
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
