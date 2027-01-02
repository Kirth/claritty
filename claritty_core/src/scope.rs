//! Scopes: shells running inside of other shells.
//!
//! `nix-shell`, `ssh host` or `sudo -i` start a shell which runs until it is left. What runs in it
//! are commands of their own, in a *scope*. The scopes that are open form a stack, with the first
//! shell of the terminal at the bottom.
//!
//! They are announced with `OSC 133 ; P ; k=scope ; WHAT=FACTS ST`, `FACTS` being pairs like those
//! of [`ShellEnvironment`](crate::ShellEnvironment), with the same limits. `WHAT` is one of:
//!
//! - `enter`: the running command starts a shell. Sent by whoever starts it, before it runs. Facts
//!   are `id`, `kind` (a [`ScopeKind`]), optionally `parent` (the `id` of the scope the sender is
//!   in), the fields of [`ScopeTarget`] (`via` is a list separated by commas), `si=0` if the shell
//!   does not have the integration, and `up=0` if a connection is made first, which `up` tells
//!   about.
//! - `up`: the connection of the scope `id` was made.
//! - `exit`: the shell of the scope `id` is gone, with `status` and a `reason` (a [`ScopeReason`]).
//! - `here`: the shell of the scope `id` is about to show a prompt. Scopes started from it are left
//!   at that point, no matter what. `shell` is its name, and `guard=1` says that it asks before it
//!   runs anything, see [`production`](crate::production).
//!   With `starts=0` it does not say when a command starts (`C`), which is then up to the terminal.
//! - `ready`: the integration that was sent along with a connection arrived on the other side, for the
//!   scope `id`. `si` is `0` if the shell there does not load it, `shell` is its name.
//! - `ask`: how far did the scope `id` get? The only mark with an answer, which goes to the program
//!   that asked: a [`report`] for the number `n` that it chose, from 0 to 65535, with the
//!   [`ScopeProgress::code`] and the seconds since `up`, 255 at most. There is none if the scope is
//!   not open.
//!
//! An `id` is anything of up to [`MAX_SCOPE_ID_BYTES`] letters, digits, `-` and `_`. It should be
//! random.

use std::fmt::{self, Display, Formatter};

use crate::facts;

/// Longest identifier of a scope in the wire format.
pub const MAX_SCOPE_ID_BYTES: usize = 64;

/// Most jump hosts of a scope that are kept.
const MAX_VIA: usize = 8;

/// Most characters of a destination read from a command line.
const MAX_INFERRED: usize = 80;

/// Options of `ssh` that are followed by a value.
const SSH_OPTIONS: &str = "BbcDEeFIiJLlmOoPpQRSWw";

/// Identifier of a scope, unique within one terminal for its lifetime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeId(pub u64);

impl ScopeId {
    /// The first shell of the terminal.
    pub const ROOT: Self = Self(0);
}

/// What started the shell of a scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    /// Just another shell, like `bash`.
    Shell,
    /// `nix-shell`, `nix develop` or `nix shell`.
    Nix,
    /// `ssh` or something like it.
    Ssh,
    Sudo,
    Su,
    /// `kubectl exec` and the like.
    Kube,
    /// `docker exec` and the like, also for `podman`.
    Docker,
}

impl ScopeKind {
    pub const ALL: [Self; 7] =
        [Self::Shell, Self::Nix, Self::Ssh, Self::Sudo, Self::Su, Self::Kube, Self::Docker];

    /// Name in the wire format.
    pub fn name(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Nix => "nix",
            Self::Ssh => "ssh",
            Self::Sudo => "sudo",
            Self::Su => "su",
            Self::Kube => "kube",
            Self::Docker => "docker",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Whether the shell has other files than the one it was started from.
    pub fn is_remote(self) -> bool {
        matches!(self, Self::Ssh | Self::Kube | Self::Docker)
    }
}

/// Why a scope was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeReason {
    /// The shell exited.
    Exit,
    /// The connection to it broke.
    Lost,
    /// There never was a connection.
    Failed,
    /// It was killed by a signal.
    Signal,
    /// Nobody told.
    Unknown,
}

impl ScopeReason {
    pub const ALL: [Self; 5] = [Self::Exit, Self::Lost, Self::Failed, Self::Signal, Self::Unknown];

    /// Name in the wire format.
    pub fn name(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Lost => "lost",
            Self::Failed => "failed",
            Self::Signal => "signal",
            Self::Unknown => "unknown",
        }
    }
}

/// How far the shell of a scope got, the answer to [`ScopeMark::Ask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeProgress {
    /// Nothing was heard of it.
    None,
    /// The connection was made.
    Connected,
    /// The shell, or what starts it, reported.
    Ready,
}

impl ScopeProgress {
    /// Number in the wire format.
    pub fn code(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Connected => 1,
            Self::Ready => 2,
        }
    }
}

/// An answer of the terminal to a program that asked with the number `nonce`.
///
/// Anything can ask and then leave the answer to whatever reads the terminal next, which is most
/// likely the line editor of a shell. None of those ignore reports they do not know: they beep, and
/// insert or even execute what is behind the first characters. All of them know the cursor keys
/// though, and those neither change a line nor run anything.
///
/// So the answer is typed with them, a key per bit: right (`CSI C`) is 1 and left (`CSI D`) is 0. It
/// has 16 bits of `nonce`, 8 for each of the fields, all of these with the highest bit first, and a
/// 1 at the end, so that a shell can read up to the next `C` and never has to wait for more.
pub fn report(nonce: u16, fields: &[u8]) -> String {
    let nonce = nonce.to_be_bytes();
    let bytes = nonce.iter().chain(fields);
    let bits = bytes.flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1));
    bits.chain([true]).map(|bit| if bit { "\x1b[C" } else { "\x1b[D" }).collect()
}

/// Where the shell of a scope is. Any program can send this, so it is nothing but text to show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeTarget {
    /// How to call it, if whoever started it had an opinion on that.
    pub label: Option<String>,
    /// User the shell runs as.
    pub user: Option<String>,
    /// Host as the user calls it.
    pub host: Option<String>,
    /// Name or address the host has according to the configuration of ssh.
    pub address: Option<String>,
    pub port: Option<u16>,
    /// Hosts the connection goes through, `ProxyJump`.
    pub via: Vec<String>,
    /// Name of a Nix shell, or of the program for a plain shell.
    pub name: Option<String>,
    /// Kubernetes context and what is in it.
    pub context: Option<String>,
    pub namespace: Option<String>,
    pub pod: Option<String>,
    pub container: Option<String>,
}

impl ScopeTarget {
    /// How to call it, without its kind. Empty if nothing is known.
    pub fn label(&self, kind: ScopeKind) -> String {
        let either = |a: &Option<String>, b: &Option<String>| a.clone().or_else(|| b.clone());
        let label = self.label.clone().or_else(|| match kind {
            ScopeKind::Shell | ScopeKind::Nix => self.name.clone(),
            ScopeKind::Ssh => match (&self.user, &self.host) {
                (Some(user), Some(host)) => Some(format!("{user}@{host}")),
                (_, host) => host.clone(),
            },
            ScopeKind::Sudo | ScopeKind::Su => self.user.clone(),
            ScopeKind::Kube => either(&self.pod, &self.name),
            ScopeKind::Docker => either(&self.container, &self.name),
        });
        label.unwrap_or_default()
    }
}

/// A scope around a command, in short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeLevel {
    pub kind: ScopeKind,
    /// See [`ScopeTarget::label`].
    pub label: String,
    pub user: Option<String>,
    pub host: Option<String>,
    pub address: Option<String>,
    pub via: Vec<String>,
    pub context: Option<String>,
    pub namespace: Option<String>,
}

impl ScopeLevel {
    pub fn new(kind: ScopeKind, target: &ScopeTarget) -> Self {
        Self {
            kind,
            label: target.label(kind),
            user: target.user.clone(),
            host: target.host.clone(),
            address: target.address.clone(),
            via: target.via.clone(),
            context: target.context.clone(),
            namespace: target.namespace.clone(),
        }
    }
}

/// `nix: ops`, or only the label where that says enough.
impl Display for ScopeLevel {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match (self.kind, self.label.as_str()) {
            (ScopeKind::Nix, "") => f.write_str("nix shell"),
            (kind, "") => f.write_str(kind.name()),
            (ScopeKind::Ssh | ScopeKind::Shell, label) => f.write_str(label),
            (kind, label) => write!(f, "{}: {label}", kind.name()),
        }
    }
}

/// The running command starts a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeEnter {
    pub id: String,
    pub parent: Option<String>,
    pub kind: ScopeKind,
    pub target: ScopeTarget,
    /// The shell might have the integration.
    pub may_report: bool,
    /// [`ScopeMark::Up`] follows once there is a connection.
    pub is_pending: bool,
}

/// `OSC 133 ; P ; k=scope`, see the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeMark {
    Enter(Box<ScopeEnter>),
    Up { id: String },
    Exit { id: String, status: Option<i32>, reason: ScopeReason },
    /// `starts` is whether the shell says when a command starts.
    Here { id: String, shell: Option<String>, guards: bool, starts: bool },
    Ready { id: String, will_report: bool, shell: Option<String> },
    Ask { id: String, nonce: u16 },
}

impl ScopeMark {
    /// Parse the options behind `k=scope`.
    pub(crate) fn parse(options: &[&[u8]]) -> Option<Self> {
        let (what, encoded) = options.iter().find_map(|option| {
            let separator = option.iter().position(|byte| *byte == b'=')?;
            let what = &option[..separator];
            let is_known = matches!(what, b"enter" | b"up" | b"exit" | b"here" | b"ready" | b"ask");
            is_known.then_some((what, &option[separator + 1..]))
        })?;

        let mut target = ScopeTarget::default();
        let (mut id, mut parent, mut kind, mut shell) = (None, None, None, None);
        let mut nonce = None;
        let (mut status, mut reason) = (None, ScopeReason::Unknown);
        let (mut may_report, mut is_pending, mut guards) = (true, false, false);
        let mut starts = true;
        for (key, value) in facts(encoded) {
            match key {
                b"id" => id = Some(value).filter(|id| is_id(id)),
                b"parent" => parent = Some(value).filter(|id| is_id(id)),
                b"kind" => kind = ScopeKind::from_name(&value),
                b"si" => may_report = value != "0",
                b"up" => is_pending = value == "0",
                b"status" => status = value.parse().ok(),
                b"reason" => {
                    let known = ScopeReason::ALL.into_iter().find(|known| known.name() == value);
                    reason = known.unwrap_or(reason);
                },
                b"n" => nonce = value.parse().ok(),
                b"shell" => shell = Some(value),
                b"guard" => guards = value == "1",
                b"starts" => starts = value != "0",
                b"label" => target.label = Some(value),
                b"user" => target.user = Some(value),
                b"host" => target.host = Some(value),
                b"addr" => target.address = Some(value),
                b"port" => target.port = value.parse().ok(),
                b"via" => target.via = split_hosts(&value),
                b"name" => target.name = Some(value),
                b"context" => target.context = Some(value),
                b"ns" => target.namespace = Some(value),
                b"pod" => target.pod = Some(value),
                b"container" => target.container = Some(value),
                _ => (),
            }
        }

        let id = id?;
        Some(match what {
            b"enter" => {
                let kind = kind?;
                Self::Enter(Box::new(ScopeEnter {
                    id,
                    parent,
                    kind,
                    target,
                    may_report,
                    is_pending,
                }))
            },
            b"up" => Self::Up { id },
            b"exit" => Self::Exit { id, status, reason },
            b"ready" => Self::Ready { id, will_report: may_report, shell },
            b"ask" => Self::Ask { id, nonce: nonce? },
            _ => Self::Here { id, shell, guards, starts },
        })
    }
}

fn split_hosts(hosts: &str) -> Vec<String> {
    let hosts = hosts.split(',').map(str::trim).filter(|host| !host.is_empty());
    hosts.take(MAX_VIA).map(Into::into).collect()
}

fn is_id(id: &str) -> bool {
    (1..=MAX_SCOPE_ID_BYTES).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// What separates commands, as far as [`infer_scope`] is concerned.
const SEPARATORS: [char; 8] = ['\n', ';', '&', '|', '(', ')', '`', '\r'];

/// Words of a command from its program on, without what may be in front of that.
fn command_words(command: &str) -> impl Iterator<Item = &str> {
    command.split_whitespace().skip_while(|word| {
        let is_wrapper = ["sudo", "doas", "env", "exec", "command", "nohup", "time"];
        word.starts_with('-') || word.contains('=') || is_wrapper.contains(word)
    })
}

fn program_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or_default()
}

/// Kind of scope if a single command runs a shell or program somewhere else.
fn remote_kind(command: &str) -> Option<ScopeKind> {
    let mut words = command_words(command);
    match program_name(words.next()?) {
        "ssh" | "mosh" | "telnet" => Some(ScopeKind::Ssh),
        // Options may come first, and `docker compose` has it as well.
        "kubectl" => words.any(|word| word == "exec").then_some(ScopeKind::Kube),
        "docker" | "podman" => words.any(|word| word == "exec").then_some(ScopeKind::Docker),
        _ => None,
    }
}

/// Whether a command runs a shell or program somewhere else, going by its words.
///
/// This is no shell parser: a single remote command makes the whole line remote, and quotes are
/// ignored.
pub fn is_remote_command(command: &str) -> bool {
    command.split(SEPARATORS).any(|command| remote_kind(command).is_some())
}

/// The scope a command would open, going by its words. For shells nobody announced.
///
/// `alias` is what the first word stands for. Commands that connect somewhere win over others.
pub fn infer_scope(command: &str, alias: Option<&str>) -> Option<(ScopeKind, ScopeTarget)> {
    let expanded = alias.map(|alias| {
        let command = command.trim_start();
        let arguments = command.find(char::is_whitespace).map_or("", |start| &command[start..]);
        format!("{alias}{arguments}")
    });
    let line = expanded.as_deref().unwrap_or(command);

    let remote = line.split(SEPARATORS).find_map(|part| Some((part, remote_kind(part)?)));
    if let Some((command, kind)) = remote {
        let mut words = command_words(command);
        let program = program_name(words.next()?);
        let mut target = ScopeTarget::default();
        if kind == ScopeKind::Ssh {
            (target.user, target.host) = ssh_destination(words).unwrap_or_default();
        } else {
            target.label = Some(format!("{program} exec"));
        }
        return Some((kind, target));
    }

    line.split(SEPARATORS).find_map(|command| {
        let mut words = command.split_whitespace();
        let first = words
            .by_ref()
            .find(|word| !(word.contains('=') || ["env", "exec", "command"].contains(word)))?;
        let mut target = ScopeTarget::default();
        let kind = match program_name(first) {
            "nix-shell" => ScopeKind::Nix,
            "nix" => {
                words.find(|word| ["develop", "shell"].contains(word))?;
                ScopeKind::Nix
            },
            "sudo" => {
                let is_shell =
                    |word: &str| ["-i", "-s", "--login", "--shell", "su"].contains(&word);
                words.find(|word| is_shell(word))?;
                target.user = Some("root".into());
                ScopeKind::Sudo
            },
            "su" => {
                let user = words.find(|word| !word.starts_with('-')).unwrap_or("root");
                target.user = Some(user.chars().take(MAX_INFERRED).collect());
                ScopeKind::Su
            },
            shell @ ("sh" | "dash" | "ksh" | "bash" | "zsh" | "fish") => {
                target.name = Some(shell.into());
                ScopeKind::Shell
            },
            _ => return None,
        };
        Some((kind, target))
    })
}

/// User and host from the arguments of `ssh`.
fn ssh_destination<'a>(
    mut words: impl Iterator<Item = &'a str>,
) -> Option<(Option<String>, Option<String>)> {
    let mut user = None;
    let host = loop {
        let word = words.next()?;
        let Some(option) = word.strip_prefix('-').filter(|option| !option.is_empty()) else {
            break word;
        };
        if option.starts_with('-') {
            continue;
        }
        // Flags can be combined, the last one may have its value in the same word.
        let Some(at) = option.find(|c| SSH_OPTIONS.contains(c)) else { continue };
        let value = &option[at + 1..];
        let value = if value.is_empty() { words.next()? } else { value };
        if option[at..].starts_with('l') {
            user = Some(value);
        }
    };

    let host = host.trim_matches(['"', '\'']);
    let host = match host.strip_prefix("ssh://") {
        Some(uri) => {
            let uri = uri.trim_end_matches('/');
            uri.rsplit_once(':').map_or(uri, |(host, _)| host)
        },
        None => host,
    };
    let (user, host) = match host.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (user, host),
    };
    let is_plain = |text: &str| !text.chars().any(|c| c.is_control() || "$<>".contains(c));
    let shorten = |text: &str| -> String { text.chars().take(MAX_INFERRED).collect() };
    (!host.is_empty() && is_plain(host) && user.is_none_or(is_plain))
        .then(|| (user.map(shorten), Some(shorten(host))))
}

/// User, host and command from the arguments of `ssh`.
pub(crate) fn ssh_words<'a>(words: &[&'a str]) -> Option<(Option<String>, String, Vec<&'a str>)> {
    let mut words = words.iter().copied();
    let (user, host) = ssh_destination(&mut words)?;
    Some((user, host?, words.skip_while(|word| *word == "--").collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{MAX_ENVIRONMENT_VALUE_BYTES, ShellMark, parse_shell_mark};

    fn parse(options: &str) -> Option<ScopeMark> {
        let params = [&b"133"[..], b"P", b"k=scope", b"x=1", options.as_bytes()];
        match parse_shell_mark(&params)? {
            ShellMark::Scope(mark) => Some(mark),
            mark => panic!("{mark:?}"),
        }
    }

    #[test]
    fn enter() {
        let mark = parse(
            "enter=id=a1&parent=b-2&kind=ssh&user=deploy&host=jump%2D1&addr=10.0.0.1&port=2222\
             &via=a,,me%40b&up=0&future=1",
        );
        let Some(ScopeMark::Enter(enter)) = mark else { panic!("{mark:?}") };
        assert_eq!((enter.id.as_str(), enter.parent.as_deref()), ("a1", Some("b-2")));
        assert_eq!(enter.kind, ScopeKind::Ssh);
        assert!(enter.may_report && enter.is_pending);
        assert_eq!(enter.target.address.as_deref(), Some("10.0.0.1"));
        assert_eq!(enter.target.port, Some(2222));
        assert_eq!(enter.target.via, ["a", "me@b"]);
        assert_eq!(enter.target.label(enter.kind), "deploy@jump-1");

        let mark = parse("enter=id=a&kind=kube&pod=web-0&container=app&context=prod&ns=shop&si=0");
        let Some(ScopeMark::Enter(enter)) = mark else { panic!("{mark:?}") };
        assert!(!enter.may_report && !enter.is_pending);
        assert_eq!(ScopeLevel::new(enter.kind, &enter.target).to_string(), "kube: web-0");

        for kind in ScopeKind::ALL {
            let mark = parse(&format!("enter=id=a&kind={}", kind.name()));
            assert!(matches!(mark, Some(ScopeMark::Enter(enter)) if enter.kind == kind));
        }
    }

    #[test]
    fn other_marks() {
        let id = || "a".to_owned();
        assert_eq!(parse("up=id=a"), Some(ScopeMark::Up { id: id() }));
        let here = ScopeMark::Here { id: id(), shell: Some("zsh".into()), guards: false, starts: true };
        assert_eq!(parse("here=id=a&shell=zsh"), Some(here));
        let here = ScopeMark::Here { id: id(), shell: None, guards: true, starts: true };
        assert_eq!(parse("here=id=a&guard=1"), Some(here));
        let here = ScopeMark::Here { id: id(), shell: None, guards: false, starts: false };
        assert_eq!(parse("here=id=a&starts=0"), Some(here));
        for (si, will_report) in [("0", false), ("1", true)] {
            let ready = ScopeMark::Ready { id: id(), will_report, shell: Some("bash".into()) };
            assert_eq!(parse(&format!("ready=id=a&si={si}&shell=bash")), Some(ready));
        }
        let ask = Some(ScopeMark::Ask { id: id(), nonce: 65535 });
        assert_eq!(parse("ask=id=a&n=65535"), ask);
        for reason in ScopeReason::ALL {
            let mark = parse(&format!("exit=id=a&status=255&reason={}", reason.name()));
            assert_eq!(mark, Some(ScopeMark::Exit { id: id(), status: Some(255), reason }));
        }
        let reason = ScopeReason::Unknown;
        let exit = Some(ScopeMark::Exit { id: id(), status: None, reason });
        assert_eq!(parse("exit=id=a&status=x&reason=y"), exit);
    }

    #[test]
    fn reports() {
        let text = |keys: &str| -> String { keys.chars().map(|c| format!("\x1b[{c}")).collect() };
        assert_eq!(report(0, &[]), text("DDDDDDDDDDDDDDDDC"));
        assert_eq!(report(0x8001, &[2, 255]), text("CDDDDDDDDDDDDDDCDDDDDDCDCCCCCCCCC"));
    }

    #[test]
    fn malformed_marks() {
        for mark in [
            "",
            "enter=",
            "enter=kind=ssh",
            "enter=id=a",
            "enter=id=a&kind=x",
            "here=id=",
            "here=id=a%20b",
            "here=id=%C3%A4",
            "leave=id=a",
            "exit=status=1",
            "ready=si=1",
            "ask=id=a%20b&n=1",
            "ask=id=a",
            "ask=id=a&n=65536",
            "ask=id=a&n=-1",
        ] {
            assert_eq!(parse(mark), None, "{mark}");
        }
        assert_eq!(parse(&format!("up=id={}", "x".repeat(MAX_SCOPE_ID_BYTES + 1))), None);

        // Too long, and control characters.
        let long = "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES + 1);
        let mark = parse(&format!("enter=id=a&kind=ssh&host={long}&user=a%1b%0ab"));
        let Some(ScopeMark::Enter(enter)) = mark else { panic!("{mark:?}") };
        assert_eq!((enter.target.host, enter.target.user.as_deref()), (None, Some("ab")));
    }

    #[test]
    fn inferred_scopes() {
        let infer = |command, alias| {
            let (kind, target) = infer_scope(command, alias)?;
            Some((kind, target.label(kind)))
        };
        for (command, kind, label) in [
            ("ssh web", ScopeKind::Ssh, "web"),
            ("command ssh -l root -p22 api", ScopeKind::Ssh, "root@api"),
            ("ssh ssh://me@api:2222/", ScopeKind::Ssh, "me@api"),
            ("nix-shell; ssh $HOST", ScopeKind::Ssh, ""),
            ("docker compose exec app sh", ScopeKind::Docker, "docker exec"),
            ("kubectl -n prod exec -it pod -- sh", ScopeKind::Kube, "kubectl exec"),
            ("nix-shell -p hello", ScopeKind::Nix, ""),
            ("nix --offline develop .#x", ScopeKind::Nix, ""),
            ("sudo -i", ScopeKind::Sudo, "root"),
            ("su - postgres", ScopeKind::Su, "postgres"),
            ("env A=b /bin/bash -l", ScopeKind::Shell, "bash"),
        ] {
            assert_eq!(infer(command, None), Some((kind, label.into())), "{command}");
        }
        for command in ["", "ls", "nix build", "sudo ls", "echo ssh web", "docker ps"] {
            assert_eq!(infer(command, None), None, "{command}");
        }
        assert_eq!(infer("s web", Some("ssh")), Some((ScopeKind::Ssh, "web".into())));
        assert_eq!(infer("web ls", Some("ssh me@web")), Some((ScopeKind::Ssh, "me@web".into())));
    }
}
