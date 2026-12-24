//! Production: where a mistake is expensive, and which commands could be one.
//!
//! The user says with patterns which hosts and Kubernetes contexts are production. A command that
//! runs there and is risky has to be confirmed. What is risky is decided by reading the command
//! line, see [`Rules::check`]. That catches accidents. It is no security boundary: there are any
//! number of ways to write a command that are not recognized, like `$cmd` or a script.

use crate::glob;
use crate::scope::ssh_words;

mod commands;
mod flags;
#[cfg(test)]
mod tests;
mod words;

use commands::{KUBE_OPTIONS, is_read_only, risk, uses_kube_context};
use flags::Arguments;
use words::{Command, MAX_DEPTH, Script, Word};

/// Longest command line that is looked at. Longer ones have to be confirmed.
pub const MAX_CHECKED_BYTES: usize = 4096;

/// Programs whose arguments and input are SQL.
const SQL_PROGRAMS: [&str; 6] =
    ["psql", "mysql", "mariadb", "sqlite3", "clickhouse-client", "clickhouse"];

const SHELLS: [&str; 7] = ["sh", "bash", "zsh", "dash", "ksh", "ash", "fish"];

/// Names of the rules and what they are for. The position is their number in the protocol, so new
/// ones go to the end.
pub const RULES: [(&str, &str); 30] = [
    ("rm", "`rm` with `-r` or `-f`, or on everything in `/`"),
    ("dd", "`dd of=…`"),
    ("mkfs", "`mkfs`, `mkswap`, `wipefs -a`, `blkdiscard`"),
    ("partition", "`fdisk`, `parted` and the like, unless they only list"),
    ("shutdown", "`shutdown`, `reboot`, `poweroff`, `halt`, `init 0`"),
    ("systemctl", "`systemctl` `stop`, `restart`, `disable`, `mask`, `kill`, `isolate`, `reboot`"),
    ("service", "`service NAME` `stop` or `restart`, and `/etc/init.d`"),
    ("kill", "`kill -9`, `pkill`, `killall`"),
    (
        "kubectl",
        "`kubectl` `delete`, `drain`, `scale`, `apply`, `patch`, `edit`, `rollout restart`",
    ),
    ("helm", "`helm` `uninstall`, `upgrade`, `rollback`"),
    ("terraform", "`terraform` or `tofu` `apply`, `destroy`, `import`, `taint`, `state rm`"),
    ("docker", "`docker` and the like with `rm`, `rmi`, `stop`, `kill`, `prune`"),
    ("git", "`git push --force`, `git reset --hard`, `git clean -f`"),
    ("chmod", "`chmod`, `chown` or `chgrp` with `-R`"),
    ("redirect", "`>` or `tee` to a file in `/etc`, `/var/lib`, `/boot` or `/usr`"),
    (
        "sql",
        "`DROP`, `TRUNCATE`, `ALTER`, and `DELETE` without `WHERE`, given to a database client",
    ),
    ("firewall", "`iptables` or `nft` removing rules"),
    ("network", "`ip link set … down`, `ifdown`"),
    ("crontab", "`crontab -r`"),
    ("user", "`userdel`, `passwd`"),
    ("packages", "`apt`, `dnf`, `yum`, `zypper` or `apk` removing or upgrading packages"),
    ("nixos-rebuild", "`nixos-rebuild` `switch` or `boot`"),
    ("find", "`find` with `-delete` or `-exec rm`"),
    ("truncate", "`truncate`, `shred`"),
    ("overwrite", "`mv` or `cp` to `/etc` or `/boot`"),
    ("confirm", "a pattern of `production.confirm`"),
    ("confirm-all", "everything that is not known to only read, with `production.confirm_all`"),
    ("unknown", "what cannot be read: very long lines, and `!!` and the like"),
    // Decided without looking at the command.
    ("unanswered", "the terminal did not answer the shell in time"),
    ("untracked", "what was typed is not known, in a shell without the integration"),
];

/// Position of a rule in [`RULES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuleId(u8);

impl RuleId {
    pub fn from_name(name: &str) -> Option<Self> {
        RULES.iter().position(|rule| rule.0 == name).map(|index| Self(index as u8))
    }

    /// Number in the protocol, from 1 on.
    pub fn number(self) -> u8 {
        self.0 + 1
    }

    pub fn name(self) -> &'static str {
        RULES[usize::from(self.0)].0
    }
}

/// A rule, and what the command does.
type Reason = (RuleId, &'static str);

/// Why a command has to be confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: RuleId,
    /// What the command does, like "deletes files recursively".
    pub reason: &'static str,
    /// Name of the host or Kubernetes context that is production.
    pub name: String,
}

/// Where commands run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    /// All names of the host. Several hosts if it could be any of them.
    pub hosts: Vec<String>,
    /// Kubernetes contexts of the container the shell runs in.
    pub contexts: Vec<String>,
    /// Kubernetes context that `kubectl` uses.
    pub active_context: Option<String>,
}

impl Place {
    /// Add what another one has.
    pub fn extend(&mut self, other: Self) {
        self.hosts.extend(other.hosts);
        self.contexts.extend(other.contexts);
        self.active_context = self.active_context.take().or(other.active_context);
    }
}

/// What is production, and what has to be confirmed there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub enabled: bool,
    /// Patterns for hosts.
    pub hosts: Vec<String>,
    /// Patterns for Kubernetes contexts.
    pub kube_contexts: Vec<String>,
    /// Patterns for more command lines to confirm.
    pub confirm: Vec<String>,
    /// Patterns for commands that need no confirmation.
    pub allow: Vec<String>,
    /// Names of built-in rules that are off.
    pub disable: Vec<String>,
    /// Confirm everything that is not known to only read.
    pub confirm_all: bool,
    /// Whether the terminal holds back Enter for shells that do not ask.
    pub hold_without_integration: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            enabled: true,
            hosts: Vec::new(),
            kube_contexts: Vec::new(),
            confirm: Vec::new(),
            allow: Vec::new(),
            disable: Vec::new(),
            confirm_all: false,
            hold_without_integration: true,
        }
    }
}

impl Rules {
    /// Whether anything can be production.
    pub fn is_active(&self) -> bool {
        self.enabled && !(self.hosts.is_empty() && self.kube_contexts.is_empty())
    }

    /// Name of the production host or container that commands run in.
    pub fn production_inside<'a>(&self, place: &'a Place) -> Option<&'a str> {
        let find = |patterns: &[String], names: &'a [String]| {
            names.iter().find(|name| matches_any(patterns, name)).map(String::as_str)
        };
        self.enabled.then_some(())?;
        find(&self.hosts, &place.hosts).or_else(|| find(&self.kube_contexts, &place.contexts))
    }

    /// The Kubernetes context that is active, if it is production.
    pub fn production_context<'a>(&self, place: &'a Place) -> Option<&'a str> {
        let context = place.active_context.as_deref().filter(|_| self.enabled)?;
        matches_any(&self.kube_contexts, context).then_some(context)
    }

    /// Name of what makes a place production.
    pub fn production<'a>(&self, place: &'a Place) -> Option<&'a str> {
        self.production_inside(place).or_else(|| self.production_context(place))
    }

    /// Why a command line has to be confirmed before it runs in a place.
    ///
    /// `alias` is what the first word stands for. Commands sent to another place, as with `ssh host
    /// 'command'`, are judged by that place. With nothing but the active Kubernetes context being
    /// production, only commands that use it are risky.
    pub fn check(&self, line: &str, alias: Option<&str>, place: &Place) -> Option<Finding> {
        if !self.is_active() {
            return None;
        }

        let expanded = alias.map(|alias| {
            let line = line.trim_start();
            let arguments = line.find(char::is_whitespace).map_or("", |start| &line[start..]);
            format!("{alias}{arguments}")
        });
        let line = expanded.as_deref().unwrap_or(line);

        let mut checker = Checker { rules: self, finding: None };
        if line.len() > MAX_CHECKED_BYTES {
            checker.report_unknown("is too long to be checked", place);
        } else {
            let scripts = [Script::parse(line, true), Script::parse(line, false)];
            for script in &scripts {
                checker.script(script, &[], place, 0);
            }
            if let Some(name) = self.production(place) {
                let is_allowed =
                    || scripts[0].commands.iter().all(|command| self.is_allowed(command));
                if matches_any(&self.confirm, line.trim()) && !is_allowed() {
                    checker.report("confirm", "matches a pattern in the configuration", name);
                }
            }
        }
        checker.finding
    }

    /// A finding that does not depend on the command.
    pub fn finding(&self, rule: &str, reason: &'static str, place: &Place) -> Option<Finding> {
        let name = self.production(place)?.to_owned();
        Some(Finding { rule: RuleId::from_name(rule)?, reason, name })
    }

    fn is_allowed(&self, command: &Command) -> bool {
        command.source.is_empty() || matches_any(&self.allow, &command.source)
    }
}

/// All places that a command line goes to with `ssh` or `kubectl exec`, or only those where it
/// starts a shell.
pub fn places_of(
    line: &str,
    alias: Option<&str>,
    active_context: Option<&str>,
    shells_only: bool,
) -> Place {
    let mut place = Place::default();
    let line = alias.map_or_else(|| line.to_owned(), |alias| format!("{alias}\n{line}"));
    let line: String = line.chars().take(MAX_CHECKED_BYTES).collect();
    let here = Place { active_context: active_context.map(Into::into), ..Default::default() };
    for command in &Script::parse(&line, true).commands {
        let mut words = &command.words[..];
        while let Some(rest) = without_prefix(words) {
            words = rest;
        }
        let Some(remote) = remote_of(words, &here) else { continue };
        let is_shell = match &remote.command {
            RemoteCommand::Line(line) => line.is_empty(),
            RemoteCommand::Words(words) => {
                words.first().is_some_and(|word| SHELLS.contains(&program_of(word)))
            },
        };
        if is_shell || !shells_only {
            place.extend(remote.place);
        }
    }
    place
}

fn matches_any(patterns: &[String], text: &str) -> bool {
    patterns.iter().any(|pattern| glob(pattern, text))
}

/// Name of the program without its directory.
fn program_of(word: &Word) -> &str {
    word.text.rsplit('/').next().unwrap_or_default()
}

/// What is left of a command without one thing in front of the actual command.
fn without_prefix(words: &[Word]) -> Option<&[Word]> {
    let first = words.first()?;
    let text = first.text.as_str();
    let is_assignment = text.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || "_+[]".contains(c))
    });
    if is_assignment {
        return Some(&words[1..]);
    }

    // Options with a value, and the number of arguments in front of the command.
    let (options, skipped): (&[&str], usize) = match program_of(first) {
        "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "}" | "coproc"
        | "and" | "or" | "not" | "begin" | "nohup" | "builtin" | "noglob" | "nocorrect"
        | "setsid" | "busybox" | "unbuffer" | "-" => (&[], 0),
        "function" => (&[], 1),
        "sudo" => (
            &[
                "-u", "-g", "-h", "-p", "-C", "-T", "-r", "-t", "-U", "-D", "-R", "--user",
                "--group",
            ],
            0,
        ),
        "doas" => (&["-u", "-C"], 0),
        "env" => (&["-u", "--unset", "-C", "--chdir"], 0),
        "command" if words.get(1).is_some_and(|word| ["-v", "-V"].contains(&&*word.text)) => {
            return None;
        },
        "command" => (&[], 0),
        "exec" => (&["-a"], 0),
        "time" => (&["-f", "-o"], 0),
        "nice" => (&["-n"], 0),
        "ionice" => (&["-c", "-n"], 0),
        "chrt" | "taskset" => (&[], 1),
        "stdbuf" => (&["-i", "-o", "-e"], 0),
        "strace" | "ltrace" => (&["-e", "-o", "-s", "-p", "-u"], 0),
        "systemd-run" => (&["-u", "--unit", "-p", "--property", "-M", "-H"], 0),
        "xargs" => (&["-n", "-P", "-I", "-L", "-d", "-s", "-a", "-E"], 0),
        "parallel" => (&["-j", "-n", "-N", "-a", "--jobs"], 0),
        "timeout" => (&["-s", "-k", "--signal", "--kill-after"], 1),
        "chroot" => (&[], 1),
        "flock" => (&["-w", "-E"], 1),
        "nsenter" => (&["-t", "--target", "-S", "-G"], 0),
        _ => return None,
    };
    let rest = Arguments::new(&words[1..], options).command();
    Some(&rest[skipped.min(rest.len())..])
}

/// A command that is run somewhere else.
struct Remote {
    place: Place,
    command: RemoteCommand,
}

enum RemoteCommand {
    /// The shell there reads this.
    Line(String),
    /// Started without a shell.
    Words(Vec<Word>),
}

/// Where a command runs another one, for `ssh` and `kubectl exec`.
fn remote_of(words: &[Word], place: &Place) -> Option<Remote> {
    let (first, arguments) = words.split_first()?;
    match program_of(first) {
        "ssh" | "mosh" => {
            let arguments: Vec<_> = arguments.iter().map(|word| word.text.as_str()).collect();
            let (user, host, command) = ssh_words(&arguments)?;
            let full = user.map(|user| format!("{user}@{host}"));
            Some(Remote {
                place: Place {
                    hosts: [host].into_iter().chain(full).collect(),
                    ..Default::default()
                },
                command: RemoteCommand::Line(command.join(" ")),
            })
        },
        "kubectl" | "oc" | "kubecolor" => {
            let context = kube_context(arguments).or(place.active_context.as_deref());
            let arguments = Arguments::new(arguments, KUBE_OPTIONS).command();
            let (verb, arguments) = arguments.split_first()?;
            if verb.text != "exec" {
                return None;
            }
            let command = match arguments.iter().position(|word| word.text == "--") {
                Some(index) => &arguments[index + 1..],
                None => {
                    // The pod comes first.
                    let rest = Arguments::new(arguments, KUBE_OPTIONS).command();
                    rest.get(1..).unwrap_or_default()
                },
            };
            Some(Remote {
                place: Place {
                    // Taken for a part of a production host it was started on.
                    hosts: place.hosts.clone(),
                    contexts: context.map(Into::into).into_iter().collect(),
                    active_context: None,
                },
                command: RemoteCommand::Words(command.to_vec()),
            })
        },
        _ => None,
    }
}

fn kube_context(arguments: &[Word]) -> Option<&str> {
    Arguments::new(arguments, KUBE_OPTIONS).value(&["--context", "--kube-context"])
}

struct Checker<'a> {
    rules: &'a Rules,
    /// The first one.
    finding: Option<Finding>,
}

impl Checker<'_> {
    fn report(&mut self, rule: &str, reason: &'static str, name: &str) {
        let is_on = !self.rules.disable.iter().any(|disabled| disabled == rule);
        if let Some(rule) = RuleId::from_name(rule).filter(|_| is_on && self.finding.is_none()) {
            self.finding = Some(Finding { rule, reason, name: name.into() });
        }
    }

    fn report_unknown(&mut self, reason: &'static str, place: &Place) {
        if let Some(name) = self.rules.production(place) {
            self.report("unknown", reason, name);
        }
    }

    /// Look at the commands of a script. `input` is what its standard input is known to contain.
    fn script(&mut self, script: &Script, input: &[String], place: &Place, depth: usize) {
        if script.is_unknown || depth > MAX_DEPTH {
            self.report_unknown("cannot be checked", place);
        }
        if depth > MAX_DEPTH {
            return;
        }

        let mut output = Vec::new();
        for command in &script.commands {
            let mut read = if command.is_piped { output } else { input.to_vec() };
            read.extend(command.input.iter().cloned());
            output = output_of(command);
            if !self.rules.is_allowed(command) {
                self.command(&command.words, command, &read, place, depth);
            }
        }
    }

    fn line(&mut self, line: &str, input: &[String], place: &Place, depth: usize) {
        self.script(&Script::parse(line, true), input, place, depth + 1);
    }

    /// Look at a command, or at a part of it.
    fn command(
        &mut self,
        words: &[Word],
        command: &Command,
        input: &[String],
        place: &Place,
        depth: usize,
    ) {
        if self.finding.is_some() {
            return;
        }
        let first = words.first().map(program_of).unwrap_or_default();
        let arguments = words.get(1..).unwrap_or_default();
        let join = |words: &[Word]| {
            words.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ")
        };

        // Commands that are given as text.
        let value = |names| Arguments::new(arguments, &[]).value(names);
        let text = match first {
            "eval" => Some(join(arguments)),
            "watch" => {
                let options = ["-n", "--interval"];
                Some(join(Arguments::new(arguments, &options).command()))
            },
            "env" => value(&["-S", "--split-string"]).map(Into::into),
            "su" | "script" | "flock" | "runuser" => value(&["-c", "--command"]).map(Into::into),
            "nix-shell" => value(&["--run", "--command"]).map(Into::into),
            "nix" => {
                let index =
                    arguments.iter().position(|word| ["-c", "--command"].contains(&&*word.text));
                if let Some(index) = index {
                    self.command(&arguments[index + 1..], command, input, place, depth);
                }
                None
            },
            shell if SHELLS.contains(&shell) => {
                let options = ["-o", "-O", "--rcfile", "--init-file"];
                let rest = Arguments::new(arguments, &options).command();
                let is_text = arguments[..arguments.len() - rest.len()].iter().any(|word| {
                    word.text == "--command"
                        || (word.text.starts_with('-')
                            && !word.text.starts_with("--")
                            && word.text.contains('c'))
                });
                let is_reading = rest.is_empty()
                    || arguments.iter().any(|word| word.text == "-s" || word.text == "-");
                if is_text {
                    rest.first().map(|word| word.text.clone())
                } else {
                    is_reading.then(|| input.join("\n"))
                }
            },
            _ => None,
        };
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            self.line(&text, input, place, depth);
        }

        if let Some(Remote { place, command: remote }) = remote_of(words, place) {
            match remote {
                RemoteCommand::Line(line) if line.is_empty() => {
                    self.line(&input.join("\n"), &[], &place, depth);
                },
                RemoteCommand::Line(line) => self.line(&line, input, &place, depth),
                RemoteCommand::Words(words) => {
                    // Files are written to on this side.
                    let inner = Command { words, ..Default::default() };
                    if depth < MAX_DEPTH {
                        self.command(&inner.words, &inner, input, &place, depth + 1);
                    }
                },
            }
        }

        if first == "docker" || first == "podman" {
            let words = Arguments::new(arguments, &["-H", "--host", "-c", "--context"]).command();
            if words.first().is_some_and(|word| word.text == "exec") {
                let options = ["-u", "--user", "-e", "--env", "-w", "--workdir"];
                let words = Arguments::new(&words[1..], &options).command();
                self.command(words.get(1..).unwrap_or_default(), command, input, place, depth);
            }
        }

        if first == "find" {
            let mut rest = arguments;
            let is_exec =
                |word: &Word| ["-exec", "-execdir", "-ok", "-okdir"].contains(&&*word.text);
            while let Some(index) = rest.iter().position(is_exec) {
                rest = &rest[index + 1..];
                let end = rest.iter().position(|word| [";", "+"].contains(&&*word.text));
                let inner = &rest[..end.unwrap_or(rest.len())];
                match (self.rules.production_inside(place), inner.first().map(program_of)) {
                    (Some(name), Some("rm")) => {
                        self.report("find", "deletes the files it finds", name);
                    },
                    _ => self.command(inner, command, input, place, depth),
                }
            }
        }

        // Rules look at redirections as well, so a prefix is not the end of it.
        if let Some(rest) = without_prefix(words) {
            return self.command(rest, command, input, place, depth);
        }

        let inside = self.rules.production_inside(place);
        let name = inside.or_else(|| {
            let context = kube_context(arguments).or(place.active_context.as_deref())?;
            let is_production =
                uses_kube_context(first) && matches_any(&self.rules.kube_contexts, context);
            is_production.then_some(context)
        });
        let Some(name) = name else { return };
        if let Some((rule, reason)) = risk(words, command, input) {
            self.report(rule.name(), reason, name);
        }
        let is_confirmed =
            !command.source.is_empty() && matches_any(&self.rules.confirm, &command.source);
        if is_confirmed {
            self.report("confirm", "matches a pattern in the configuration", name);
        }
        let is_delegating = remote_of(words, place).is_some() || SHELLS.contains(&first);
        if self.rules.confirm_all && !is_delegating && !is_read_only(words, command) {
            self.report("confirm-all", "is not known to only read", name);
        }
    }
}

/// What a command prints, for those that print their arguments or a here-document.
fn output_of(command: &Command) -> Vec<String> {
    let Some((first, arguments)) = command.words.split_first() else { return Vec::new() };
    match program_of(first) {
        "echo" | "printf" => {
            arguments.iter().map(|word| word.text.replace("\\n", "\n")).collect::<Vec<_>>()
        },
        "cat" => command.input.clone(),
        _ => Vec::new(),
    }
}
