//! Resources in a cluster, in the output of `kubectl`.
//!
//! The [helper](super::helpers::kubectl) says which ones a line names. This knows the rest: in which
//! cluster that was [when it was printed](Session), what can be [done](Action) with one, and what the
//! [card](facts) says about it. [`live`] asks the cluster, and [`marks`] is the layer that colors the
//! states in tables.
//!
//! Commands repeat the context and namespace if those of the prompt are not the same anymore. What
//! changes something in the cluster is only ever put at the prompt.

use std::sync::Arc;

use egui::Key;

use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::blocks::Block;
use claritty_core::kube::{Command, Namespace, Resource, names};
use claritty_core::{EnvironmentKey, ScopeKind, ShellEnvironment};

use super::card::Card;
use super::command::quote;
use super::helpers::ParsedCommand;
use super::menu::{Choice, Header};
use super::reader;
use super::remote::{Origin, RemotePrompt};
use super::row::Row;
use crate::claritty::overlay::OverlayAction;

mod facts;
pub mod live;
pub mod marks;

use live::Answer;

/// A resource in the output, and everything needed to do something with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Subject {
    pub resource: Resource,
    /// What the output says about it, as names of columns and what is in them.
    pub row: Arc<[(String, String)]>,
    pub session: Arc<Session>,
    /// Set if the shell is on another machine.
    pub origin: Option<Origin>,
}

/// Where `kubectl` went when it printed something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// As it was typed, or the alias says.
    program: String,
    sudo: bool,
    /// In a shell of another user, or in a container.
    is_inside: bool,
    context: Option<String>,
    /// Namespace for commands that name none.
    namespace: Option<String>,
    config: Config,
    home: Option<String>,
}

/// The files with the configuration of `kubectl`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Config {
    /// `~/.kube/config`.
    Default,
    /// Another one.
    File(String),
    /// What `KUBECONFIG` is set to, which names several.
    Files(String),
    /// There is another one, but not which.
    Unknown,
}

/// What `kubectl` at the prompt would use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Now {
    context: Option<String>,
    namespace: Option<String>,
    config: Config,
}

impl Config {
    fn of(environment: &ShellEnvironment) -> Self {
        match environment.get(EnvironmentKey::Kubeconfig) {
            None => Self::Default,
            Some(path) if names::is_kubeconfig(path) => Self::File(path.into()),
            Some(paths) if paths.contains(':') && paths.split(':').all(names::is_kubeconfig) => {
                Self::Files(paths.into())
            },
            Some(_) => Self::Unknown,
        }
    }
}

/// The context and the namespace it uses, which is `default` if it does not say.
fn context_of(environment: &ShellEnvironment) -> (Option<String>, Option<String>) {
    let context = environment.get(EnvironmentKey::KubeContext).map(str::to_owned);
    let namespace = environment.get(EnvironmentKey::KubeNamespace).unwrap_or("default");
    let namespace = context.is_some().then(|| namespace.to_owned());
    (context, namespace)
}

impl Now {
    pub fn of<T>(terminal: &Term<T>) -> Self {
        let environment = terminal.shell_environment();
        let (context, namespace) = context_of(environment);
        Self { context, namespace, config: Config::of(environment) }
    }
}

impl Session {
    /// `None` if the command cannot be repeated for something else.
    pub fn of<T>(
        terminal: &Term<T>,
        block: &Block,
        parsed: &ParsedCommand,
        command: &Command,
    ) -> Option<Self> {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || "-._/+".contains(c);
        let program = parsed.program.clone();
        if program.starts_with('-') || !program.chars().all(is_plain) {
            return None;
        }
        // What other variables change is not known.
        if parsed.variables.iter().any(|(name, _)| name != "KUBECONFIG") {
            return None;
        }
        // Only as root. Others need their own options.
        if parsed.sudo.as_ref().is_some_and(|words| *words != ["sudo"]) {
            return None;
        }
        let sudo = parsed.sudo.is_some();

        let environment = &block.environment;
        // Blocks do not have that of their shell. If this is another one its prompt is not showing,
        // and nothing is put there.
        let home = terminal.shell_home().filter(|home| names::is_kubeconfig(home));
        let home = home.map(str::to_owned);
        let path = command.kubeconfig.as_deref().or(parsed.variable("KUBECONFIG"));
        let config = match path {
            Some(path) => {
                let path = match path.strip_prefix("~/") {
                    Some(rest) => format!("{}/{rest}", home.as_deref()?),
                    None => {
                        let directory = parsed.directory(block.cwd.clone(), home.as_deref());
                        directory?.join(path).to_str()?.to_owned()
                    },
                };
                if !names::is_kubeconfig(&path) {
                    return None;
                }
                Config::File(path)
            },
            // That of root, whatever it is.
            None if sudo => Config::Default,
            None => Config::of(environment),
        };
        let is_usual = path.is_none() && !sudo;
        let (context, namespace) =
            if is_usual { context_of(environment) } else { Default::default() };
        let is_inside = terminal.scope(block.scope).is_some_and(|scope| {
            scope.chain.iter().any(|level| {
                !matches!(level.kind, ScopeKind::Ssh | ScopeKind::Nix | ScopeKind::Shell)
            })
        });
        let is_same = command.context.is_none() || command.context == context;
        Some(Self {
            program,
            sudo,
            is_inside,
            namespace: namespace.filter(|_| is_same),
            context: command.context.clone().or(context),
            config,
            home,
        })
    }

    /// Options that lead to the same cluster and namespace, each with a blank in front.
    ///
    /// Without `now` nothing is known about the prompt.
    fn options(&self, namespace: Option<&str>, now: Option<&Now>) -> Result<String, &'static str> {
        const CHANGED: &str = "KUBECONFIG is another one now";
        // Root has its own configuration, which nobody reports.
        let now = now.filter(|_| !self.sudo);
        let mut options = String::new();
        let mut is_same = now.is_some();
        if now.is_none_or(|now| now.config != self.config) {
            is_same = false;
            match (&self.config, now) {
                (Config::File(path), _) => {
                    options += &format!(" --kubeconfig {}", quote(path));
                },
                (_, None) => (),
                (Config::Default, Some(_)) => {
                    let home = self.home.as_ref().ok_or(CHANGED)?;
                    options += &format!(" --kubeconfig {}", quote(&format!("{home}/.kube/config")));
                },
                _ => return Err(CHANGED),
            }
        }

        let is_current = is_same && now.is_some_and(|now| now.context == self.context);
        if let Some(context) = self.context.as_ref().filter(|_| !is_current) {
            if !names::is_context(context) {
                return Err("the name of the context is unusual");
            }
            options += &format!(" --context {}", quote(context));
        }
        let is_default = is_current
            && self.context.is_some()
            && now.is_some_and(|now| now.namespace.as_deref() == namespace);
        if let Some(namespace) = namespace.filter(|_| !is_default) {
            if !names::is_namespace(namespace) {
                return Err("the name of the namespace is unusual");
            }
            options += &format!(" -n {}", quote(namespace));
        }
        Ok(options)
    }
}

impl Subject {
    /// Namespace, as far as it is known.
    pub fn namespace(&self) -> Option<&str> {
        match &self.resource.namespace {
            Namespace::Cluster => None,
            Namespace::Named(namespace) => Some(namespace),
            Namespace::Context => self.session.namespace.as_deref(),
        }
    }

    /// Where it is, in a few words.
    pub fn place(&self) -> String {
        let mut place = self.resource.info().map_or("resource", |kind| kind.name).to_owned();
        if let Some(namespace) = self.namespace() {
            place += &format!(" in {}", printable(namespace));
        }
        if let Some(context) = &self.session.context {
            place += &format!(" · {}", printable(context));
        }
        if self.session.sudo {
            place += " · with sudo";
        }
        place
    }

    /// What can be done with it, the default first.
    pub fn actions(&self, at_prompt: bool) -> Vec<Action> {
        let info = self.resource.info();
        let kind = self.resource.kind.as_str();
        let (is_pod, is_node) = (kind == "pod", kind == "node");
        let is_running = is_pod || info.is_some_and(|info| info.is_workload());
        let all = [
            (Action::Describe, true),
            (Action::Logs, is_running),
            (Action::PreviousLogs, is_running),
            (Action::FollowLogs, is_running),
            (Action::Shell, is_running),
            (Action::Yaml, kind != "secret"),
            (Action::SecretYaml, kind == "secret"),
            (Action::Events, kind != "event"),
            (Action::CopyName, true),
            (Action::CopyReference, true),
            (Action::Edit, true),
            (Action::Delete, true),
            (Action::Restart, info.is_some_and(|info| info.can_restart())),
            (Action::Scale, info.is_some_and(|info| info.can_scale())),
            (Action::Cordon, is_node),
            (Action::Drain, is_node),
            (Action::PortForward, is_running || kind == "service"),
        ];
        let possible = all.into_iter().filter(|(_, is_possible)| *is_possible);
        let actions = possible.map(|(action, _)| action);
        actions.filter(|action| at_prompt || !action.needs_prompt()).collect()
    }

    /// Command line for an action, `Err` with the reason if there is none.
    pub fn command(&self, action: Action, now: Option<&Now>) -> Result<String, &'static str> {
        let Resource { kind, name, .. } = &self.resource;
        let options = self.session.options(self.namespace(), now)?;
        let quoted = quote(name);
        // `logs` and the like take a pod, or anything else with its kind.
        let target = if kind == "pod" { quoted.clone() } else { format!("{kind}/{quoted}") };
        let arguments = match action {
            Action::Describe => format!("describe {kind} {quoted}{options}"),
            Action::Logs => format!("logs {target}{options}"),
            Action::PreviousLogs => format!("logs --previous {target}{options}"),
            Action::FollowLogs => format!("logs -f {target}{options}"),
            Action::Shell => format!("exec -it {target}{options} -- sh"),
            Action::Yaml | Action::SecretYaml => format!("get {kind} {quoted}{options} -o yaml"),
            Action::Events => {
                let info = self.resource.info();
                let api = info.map(|info| format!(",involvedObject.kind={}", info.api));
                let selector =
                    quote(&format!("involvedObject.name={name}{}", api.unwrap_or_default()));
                // Those of a node can be in any namespace.
                let all = if self.resource.namespace == Namespace::Cluster { " -A" } else { "" };
                format!("get events{all}{options} --field-selector {selector}")
            },
            Action::Edit => format!("edit {kind} {quoted}{options}"),
            Action::Delete => format!("delete {kind} {quoted}{options}"),
            Action::Restart => format!("rollout restart {target}{options}"),
            Action::Scale => format!("scale {target}{options} --replicas="),
            Action::Cordon => format!("cordon {quoted}{options}"),
            Action::Drain => format!("drain {quoted}{options}"),
            Action::PortForward => format!("port-forward{options} {kind}/{quoted} "),
            Action::CopyName | Action::CopyReference => return Err("nothing to run"),
        };
        let sudo = if self.session.sudo { "sudo " } else { "" };
        Ok(format!("{sudo}{} {arguments}", self.session.program))
    }

    /// Carry out an action. `runs` tells whether those that only look at something run now.
    ///
    /// Returns whether something was put at the prompt.
    pub fn carry_out(
        &self,
        action: Action,
        now: Option<&Now>,
        runs: bool,
        actions: &mut Vec<OverlayAction>,
    ) -> bool {
        let copied = match action {
            Action::CopyName => self.resource.name.clone(),
            Action::CopyReference => self.resource.reference(),
            _ => {
                let Ok(command) = self.command(action, now) else { return false };
                actions.push(OverlayAction::Paste(command));
                if runs && action.is_runnable() {
                    actions.push(OverlayAction::WriteToPty(b"\r".to_vec()));
                }
                return true;
            },
        };
        actions.push(OverlayAction::CopyToClipboard(copied));
        false
    }

    /// What to show while the pointer rests on it.
    pub fn card(&self, answer: &Answer) -> Card {
        let mut card = Card {
            path: self.resource.reference(),
            facts: self.place(),
            rows: facts::printed(&self.row),
            notice: None,
        };
        match answer {
            Answer::Nothing => (),
            Answer::Loading => card.rows.push(("live", "loading…".into())),
            Answer::Unavailable(reason) => card.rows.push(("live", printable(reason))),
            Answer::Gone => card.notice = Some("now: it does not exist anymore".into()),
            Answer::Found { facts, events } => {
                card.notice = facts::difference(&self.row, facts);
                card.rows.clone_from(&facts.rows);
                card.rows.extend(events.iter().flatten().cloned());
            },
        }
        if let Some(origin) = &self.origin {
            card = card.on_host(origin.label(), None);
        }
        card
    }

    /// Why no command can be put at the prompt although there is one.
    pub fn problem(&self, now: Option<&Now>) -> Option<&'static str> {
        self.session.options(self.namespace(), now).err()
    }

    /// Heading of the menu.
    pub fn header(&self, now: Option<&Now>) -> Header {
        let mut facts = self.place();
        let mut path = self.resource.reference();
        if let Some(origin) = &self.origin {
            path = format!("{}: {path}", origin.label());
            if let RemotePrompt::Elsewhere(reason) = &origin.prompt {
                facts += &format!(" · {reason}");
            }
        }
        if let Some(reason) = self.problem(now) {
            facts += &format!(" · {reason}");
        }
        Header { path, facts, footer: Some("… only put at the prompt, not run".into()) }
    }
}

/// What can be done with a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Describe,
    Logs,
    PreviousLogs,
    FollowLogs,
    Shell,
    Yaml,
    /// Shows what nobody else should see, so it does not run right away.
    SecretYaml,
    Events,
    CopyName,
    CopyReference,
    Edit,
    Delete,
    Restart,
    Scale,
    Cordon,
    Drain,
    PortForward,
}

impl Action {
    pub fn needs_prompt(self) -> bool {
        !matches!(self, Self::CopyName | Self::CopyReference)
    }

    /// Whether it may run right away. Those only look at something.
    pub fn is_runnable(self) -> bool {
        matches!(
            self,
            Self::Describe
                | Self::Logs
                | Self::PreviousLogs
                | Self::FollowLogs
                | Self::Yaml
                | Self::Events
        )
    }

    /// Text in the menu. Those that do not run have dots behind them.
    pub fn label(self, runs: bool) -> String {
        let label = match self {
            Self::Describe => "Describe",
            Self::Logs => "Logs",
            Self::PreviousLogs => "Logs (previous)",
            Self::FollowLogs => "Follow logs",
            Self::Shell => "Shell into it",
            Self::Yaml | Self::SecretYaml => "Show YAML",
            Self::Events => "Events for it",
            Self::CopyName => "Copy name",
            Self::CopyReference => "Copy kind/name",
            Self::Edit => "Edit",
            Self::Delete => "Delete",
            Self::Restart => "Rollout restart",
            Self::Scale => "Scale",
            Self::Cordon => "Cordon",
            Self::Drain => "Drain",
            Self::PortForward => "Port-forward",
        };
        let is_put = self.needs_prompt() && !(runs && self.is_runnable());
        format!("{label}{}", if is_put { "…" } else { "" })
    }
}

impl Choice for Action {
    fn key(self) -> Key {
        match self {
            Self::Describe => Key::D,
            Self::Logs => Key::L,
            Self::PreviousLogs => Key::P,
            Self::FollowLogs => Key::F,
            Self::Shell => Key::S,
            Self::Yaml | Self::SecretYaml => Key::Y,
            Self::Events => Key::V,
            Self::CopyName => Key::C,
            Self::CopyReference => Key::K,
            Self::Edit => Key::E,
            Self::Delete => Key::X,
            Self::Restart => Key::R,
            Self::Scale => Key::N,
            Self::Cordon => Key::O,
            Self::Drain => Key::I,
            Self::PortForward => Key::W,
        }
    }

    fn starts_group(self) -> bool {
        self == Self::Edit
    }
}

/// The resource that a line of the output of a block is about, with what can be done with it.
///
/// `row` counts the lines of the output from 0, including headers. Lines that are wrapped count
/// once. `None` for lines that are not about one, and for other commands than `kubectl get`.
/// `names` are those that stand for `kubectl`, see `links.kubectl_names`.
// For a table that shows the output in another way.
#[allow(dead_code)]
pub fn resource_of_row<T>(
    terminal: &Term<T>,
    block: &Block,
    names: &[String],
    row: usize,
) -> Option<Subject> {
    let (parsed, command) = reader::kubectl(terminal, block, names)?;
    let origin = match reader::runs_remotely(terminal, block) {
        true => Some(Origin::of(terminal, block)?),
        false => None,
    };
    let lines = terminal.block_lines(block.id)?;
    let mut line = lines.output?;
    for _ in 0..row {
        line = Row::read(terminal, Point::new(line, Column(0))).rows().1 + 1;
        if line > lines.end {
            return None;
        }
    }
    let text = Row::read(terminal, Point::new(line, Column(0)));
    let found = reader::kubectl_row(terminal, block, &command, &text)?;
    let cells = found.cells.iter().filter(|cell| !cell.text.is_empty());
    Some(Subject {
        row: cells.map(|cell| (cell.column.clone(), cell.text.clone())).collect(),
        resource: found.resource,
        session: Arc::new(Session::of(terminal, block, &parsed, &command)?),
        origin,
    })
}

/// Text that shows as what it is.
fn printable(text: &str) -> String {
    text.chars().map(|c| if super::is_deceptive(c) { '\u{fffd}' } else { c }).collect()
}
