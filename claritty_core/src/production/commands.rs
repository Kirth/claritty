//! Which commands are risky, and which only read.

use std::mem;

use super::flags::{Arguments, has_flag, has_long, has_short};
use super::words::{Command, Word};
use super::{Reason, RuleId, SQL_PROGRAMS, program_of};

/// Directories in which a truncated file is likely missed.
const SYSTEM_DIRECTORIES: [&str; 4] = ["/etc", "/var/lib", "/boot", "/usr"];

/// Same for files that are copied or moved to.
const CONFIG_DIRECTORIES: [&str; 2] = ["/etc", "/boot"];

/// Options of `kubectl` and `helm` that are followed by a value and may come before the verb.
pub(super) const KUBE_OPTIONS: &[&str] = &[
    "-n",
    "--namespace",
    "--context",
    "--kube-context",
    "--kubeconfig",
    "--cluster",
    "--user",
    "-s",
    "--server",
    "--token",
    "--as",
    "--as-group",
    "--request-timeout",
    "-v",
    "--v",
    "-c",
    "--container",
    "-l",
    "--selector",
    "-f",
    "--filename",
    "--cache-dir",
];

const GIT_OPTIONS: &[&str] = &["-C", "-c", "--git-dir", "--work-tree", "--namespace"];

const DOCKER_OPTIONS: &[&str] = &[
    "-H",
    "--host",
    "-c",
    "--context",
    "--config",
    "-l",
    "--log-level",
    "-n",
    "--namespace",
    "--address",
];

fn found(id: &str, reason: &'static str) -> Option<Reason> {
    Some((RuleId::from_name(id)?, reason))
}

fn is_below(path: &str, directories: &[&str]) -> bool {
    directories.iter().any(|directory| {
        path.strip_prefix(directory).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// The built-in rule for a command, without what may be in front of it.
///
/// `piped` is the text that is known to be read by the command.
pub(super) fn risk(words: &[Word], command: &Command, piped: &[String]) -> Option<Reason> {
    if command.truncated.iter().any(|path| is_below(path, &SYSTEM_DIRECTORIES)) {
        return found("redirect", "overwrites a system file");
    }

    let first = words.first()?;
    let program = program_of(first);
    let arguments = &words[1..];
    if has_long(arguments, "--help") {
        return None;
    }
    let verbs = |options: &'static [&'static str]| Arguments::new(arguments, options).positional();
    let is_dry = || {
        arguments.iter().any(|word| {
            word.text == "--dry-run"
                || word.text.strip_prefix("--dry-run=").is_some_and(|mode| mode != "none")
        })
    };

    match program {
        "rm" => {
            let at_root = |word: &Word| {
                let first = word.text.strip_prefix('/').and_then(|path| path.split('/').next());
                word.is_pattern && first.is_some_and(|name| name.contains(['*', '?', '[']))
            };
            if has_flag(arguments, "rR", &["--recursive"]) {
                found("rm", "deletes files recursively")
            } else if arguments.iter().any(at_root) {
                found("rm", "deletes files of the root directory")
            } else if has_flag(arguments, "f", &["--force"]) {
                found("rm", "deletes files without asking")
            } else {
                None
            }
        },
        "dd" => {
            let output = arguments.iter().find_map(|word| word.text.strip_prefix("of="))?;
            (output != "/dev/null").then(|| found("dd", "writes to a device or file"))?
        },
        "wipefs" => has_flag(arguments, "ao", &["--all", "--offset"])
            .then(|| found("mkfs", "erases a filesystem"))?,
        "mke2fs" | "mkswap" | "blkdiscard" => found("mkfs", "erases a filesystem"),
        name if name.starts_with("mkfs") => found("mkfs", "erases a filesystem"),
        "fdisk" | "cfdisk" | "sfdisk" | "gdisk" | "sgdisk" | "parted" => {
            let is_reading = has_flag(arguments, "lpv", &["--list", "--dump", "--version"])
                || arguments.iter().any(|word| word.text == "print");
            let writes = ["mklabel", "mktable", "mkpart", "rm", "resizepart", "set", "rescue"];
            let is_writing = arguments.iter().any(|word| writes.contains(&word.text.as_str()));
            (is_writing || (!is_reading && !arguments.is_empty()))
                .then(|| found("partition", "changes partitions"))?
        },
        "shutdown" => (!has_flag(arguments, "ck", &["--show"]))
            .then(|| found("shutdown", "shuts the machine down"))?,
        "reboot" => found("shutdown", "restarts the machine"),
        "poweroff" | "halt" => found("shutdown", "shuts the machine down"),
        "init" | "telinit" => arguments
            .first()
            .is_some_and(|level| ["0", "6"].contains(&level.text.as_str()))
            .then(|| found("shutdown", "shuts the machine down"))?,
        "systemctl" => {
            let options = &["-H", "--host", "-M", "--machine", "-t", "--type", "-s", "--signal"];
            match *verbs(options).first()? {
                "stop" | "kill" => found("systemctl", "stops a service"),
                "restart" | "try-restart" | "reload-or-restart" => {
                    found("systemctl", "restarts a service")
                },
                "disable" | "mask" => found("systemctl", "disables a service"),
                "isolate" | "rescue" | "emergency" => found("systemctl", "stops most services"),
                "reboot" | "kexec" | "soft-reboot" => found("systemctl", "restarts the machine"),
                "poweroff" | "halt" => found("systemctl", "shuts the machine down"),
                _ => None,
            }
        },
        "service" | "rc-service" => match *verbs(&[]).get(1)? {
            "stop" => found("service", "stops a service"),
            "restart" => found("service", "restarts a service"),
            _ => None,
        },
        _ if first.text.starts_with("/etc/init.d/") => match *verbs(&[]).first()? {
            "stop" => found("service", "stops a service"),
            "restart" => found("service", "restarts a service"),
            _ => None,
        },
        "kill" => {
            let is_kill = |signal: &str| {
                let signal = signal.to_ascii_uppercase();
                ["9", "KILL", "SIGKILL"].contains(&signal.as_str())
            };
            let mut is_named = false;
            let is_killing = arguments.iter().any(|word| {
                let text = word.text.as_str();
                let after = mem::replace(&mut is_named, ["-s", "-n", "--signal"].contains(&text));
                let option = text.strip_prefix("--signal=").or_else(|| text.strip_prefix("-s"));
                is_kill(option.or_else(|| text.strip_prefix('-')).unwrap_or_default())
                    || (after && is_kill(text))
            });
            is_killing.then(|| found("kill", "kills processes"))?
        },
        "pkill" => found("kill", "kills processes by name"),
        "killall" => (!has_flag(arguments, "lV", &["--list", "--version"]))
            .then(|| found("kill", "kills processes by name"))?,
        "kubectl" | "oc" | "kubecolor" => {
            if is_dry() {
                return None;
            }
            let verbs = verbs(KUBE_OPTIONS);
            match (*verbs.first()?, verbs.get(1).copied()) {
                ("delete", _) => found("kubectl", "deletes Kubernetes resources"),
                ("drain" | "cordon", _) => found("kubectl", "takes a node out of service"),
                ("scale", _) => found("kubectl", "changes the number of replicas"),
                ("apply" | "replace" | "patch" | "edit", _) => {
                    found("kubectl", "changes Kubernetes resources")
                },
                ("rollout", Some("restart" | "undo")) => found("kubectl", "restarts a workload"),
                _ => None,
            }
        },
        "helm" => {
            if is_dry() {
                return None;
            }
            match *verbs(KUBE_OPTIONS).first()? {
                "uninstall" | "delete" | "del" | "un" => found("helm", "removes a Helm release"),
                "upgrade" | "rollback" => found("helm", "changes a Helm release"),
                _ => None,
            }
        },
        "terraform" | "tofu" => {
            let verbs = verbs(&[]);
            match (*verbs.first()?, verbs.get(1).copied()) {
                ("destroy", _) => found("terraform", "destroys infrastructure"),
                ("apply", _) => found("terraform", "changes infrastructure"),
                ("import" | "taint", _) | ("state", Some("rm")) => {
                    found("terraform", "changes the state of the infrastructure")
                },
                _ => None,
            }
        },
        "docker" | "podman" | "nerdctl" | "crictl" | "ctr" => {
            let verbs = verbs(DOCKER_OPTIONS);
            let groups = [
                "container",
                "containers",
                "image",
                "images",
                "volume",
                "network",
                "system",
                "builder",
                "pod",
                "task",
                "tasks",
                "compose",
            ];
            let is_group = groups.contains(verbs.first()?);
            match *verbs.get(usize::from(is_group))? {
                "rm" | "rmi" | "rmp" | "remove" | "delete" | "del" | "down" => {
                    found("docker", "removes containers, images or volumes")
                },
                "prune" => found("docker", "removes everything that is not used"),
                "stop" | "stopp" | "kill" => found("docker", "stops containers"),
                _ => None,
            }
        },
        "git" => {
            let arguments = Arguments::new(arguments, GIT_OPTIONS).command();
            let (verb, arguments) = arguments.split_first()?;
            let is_forced =
                |word: &Word| word.text.starts_with("--force") || (word.text.starts_with('+'));
            match verb.text.as_str() {
                "push" if has_short(arguments, "f") || arguments.iter().any(is_forced) => {
                    found("git", "overwrites a remote branch")
                },
                "reset" if has_long(arguments, "--hard") => found("git", "discards changes"),
                "clean" if has_flag(arguments, "f", &["--force"]) => {
                    (!has_flag(arguments, "n", &["--dry-run"]))
                        .then(|| found("git", "deletes untracked files"))?
                },
                _ => None,
            }
        },
        "chmod" | "chown" | "chgrp" => has_flag(arguments, "R", &["--recursive"])
            .then(|| found("chmod", "changes permissions recursively"))?,
        "tee" => {
            let is_system = |word: &Word| is_below(&word.text, &SYSTEM_DIRECTORIES);
            (!has_flag(arguments, "a", &["--append"]) && arguments.iter().any(is_system))
                .then(|| found("redirect", "overwrites a system file"))?
        },
        "iptables" | "ip6tables" => has_flag(arguments, "FDX", &["--flush", "--delete"])
            .then(|| found("firewall", "removes firewall rules"))?,
        "nft" => ["flush", "delete", "destroy", "reset"]
            .contains(verbs(&["-f", "-I", "-D"]).first()?)
            .then(|| found("firewall", "removes firewall rules"))?,
        "ip" => {
            let verbs = verbs(&["-n", "-netns", "-f", "-family"]);
            let is_link = verbs.first().is_some_and(|object| "link".starts_with(object));
            (is_link && verbs.contains(&"down"))
                .then(|| found("network", "takes a network interface down"))?
        },
        "ifdown" => found("network", "takes a network interface down"),
        "ifconfig" => verbs(&[])
            .contains(&"down")
            .then(|| found("network", "takes a network interface down"))?,
        "crontab" => has_short(arguments, "r").then(|| found("crontab", "deletes the crontab"))?,
        "userdel" | "deluser" => found("user", "deletes a user"),
        "passwd" => (!has_flag(arguments, "S", &["--status"]))
            .then(|| found("user", "changes a password"))?,
        "apt" | "apt-get" | "aptitude" | "dnf" | "yum" | "zypper" | "apk" => {
            if has_flag(arguments, "s", &["--simulate", "--dry-run", "--assumeno"]) {
                return None;
            }
            let verb = *verbs(&["-o", "-c", "-t", "-X", "-p"]).first()?;
            match (program, verb) {
                (_, "remove" | "purge" | "autoremove" | "erase" | "rm" | "del") => {
                    found("packages", "removes packages")
                },
                (_, "upgrade" | "dist-upgrade" | "full-upgrade" | "distro-sync" | "dup" | "up")
                | ("dnf" | "yum" | "zypper", "update") => found("packages", "upgrades packages"),
                _ => None,
            }
        },
        "nixos-rebuild" => ["switch", "boot"]
            .contains(verbs(&["-p", "-I"]).first()?)
            .then(|| found("nixos-rebuild", "changes the system configuration"))?,
        "find" => {
            has_long(arguments, "-delete").then(|| found("find", "deletes the files it finds"))?
        },
        "truncate" | "shred" => found("truncate", "destroys the contents of files"),
        "mv" | "cp" => {
            let arguments = Arguments::new(arguments, &["-t", "--target-directory", "-S"]);
            let target = arguments.value(&["-t", "--target-directory"]);
            let target = target.or_else(|| arguments.positional().last().copied())?;
            is_below(target, &CONFIG_DIRECTORIES)
                .then(|| found("overwrite", "overwrites system configuration"))?
        },
        program if SQL_PROGRAMS.contains(&program) => arguments
            .iter()
            .map(|word| word.text.as_str())
            .chain(command.input.iter().chain(piped).map(String::as_str))
            .find_map(sql_risk)
            .and_then(|reason| found("sql", reason)),
        _ => None,
    }
}

/// Why SQL is risky. Works for the arguments of the programs too, options included.
fn sql_risk(text: &str) -> Option<&'static str> {
    text.split(';').find_map(|statement| {
        // What is in quotes are values. An option may be right in front of the first word.
        let mut quote = None;
        let plain: String = statement
            .chars()
            .map(|c| match (quote, c) {
                (Some(open), c) => {
                    if open == c {
                        quote = None;
                    }
                    ' '
                },
                (None, '\'') => {
                    quote = Some(c);
                    ' '
                },
                (None, c) => c.to_ascii_uppercase(),
            })
            .collect();
        let plain = plain.trim_start();
        let options = ["--COMMAND=", "--EXECUTE=", "--QUERY=", "-C", "-E", "-Q"];
        let plain = options.iter().find_map(|option| plain.strip_prefix(option)).unwrap_or(plain);
        let words: Vec<_> = plain
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
            .collect();
        let has = |word: &str| words.contains(&word);
        if words.len() < 2 {
            None
        } else if has("DROP") || has("TRUNCATE") {
            Some("deletes tables or their contents")
        } else if has("DELETE") && !has("WHERE") {
            Some("deletes all rows of a table")
        } else if has("ALTER") {
            Some("changes the schema of a database")
        } else {
            None
        }
    })
}

/// Programs that change nothing, whatever their arguments are.
#[rustfmt::skip]
const READ_ONLY: &[&str] = &[
    "[", "alias", "arch", "awk", "basename", "bat", "bg", "cal", "cat", "cd", "clear", "cmp",
    "column", "comm", "cut", "date", "df", "diff", "dig", "dirname", "dirs", "dmesg", "du", "echo",
    "env", "exit", "export", "false", "fg", "file", "free", "getent", "grep", "head", "help",
    "history", "host", "hostname", "htop", "id", "iostat", "jobs", "journalctl", "jq", "last",
    "less", "ll", "ls", "lsblk", "lscpu", "lsof", "man", "more", "netstat", "nl", "nslookup", "ping",
    "popd", "printenv", "printf", "ps", "pushd", "pwd", "readlink", "realpath", "rg", "sleep", "ss",
    "stat", "tail", "test", "top", "tree", "true", "type", "uname", "uptime", "vmstat", "w", "wc",
    "which",
];

/// Whether a command is known to change nothing.
pub(super) fn is_read_only(words: &[Word], command: &Command) -> bool {
    let is_kept = |path: &String| path != "/dev/null" && path != "1" && path != "2" && path != "-";
    if command.appends || command.truncated.iter().any(is_kept) {
        return false;
    }
    let Some((first, arguments)) = words.split_first() else { return true };
    let program = program_of(first);
    let verb = |options: &'static [&'static str]| {
        Arguments::new(arguments, options).positional().first().copied()
    };
    match program {
        "kubectl" | "oc" | "kubecolor" => matches!(
            verb(KUBE_OPTIONS),
            None | Some(
                "get" | "describe" | "logs" | "top" | "explain" | "version" | "api-resources"
            )
        ),
        "helm" => matches!(
            verb(KUBE_OPTIONS),
            None | Some("list" | "ls" | "status" | "get" | "history" | "show" | "search")
        ),
        "git" => matches!(
            verb(GIT_OPTIONS),
            None | Some("status" | "log" | "diff" | "show" | "blame" | "grep" | "describe")
        ),
        "systemctl" => matches!(
            verb(&["-t", "-n"]),
            None | Some("status" | "show" | "cat" | "is-active" | "is-enabled" | "is-failed")
                | Some("list-units" | "list-timers" | "list-unit-files")
        ),
        "docker" | "podman" => {
            matches!(verb(DOCKER_OPTIONS), None | Some("ps" | "logs" | "images" | "inspect"))
        },
        // `awk` writes files by itself, and `env` alone only prints.
        "awk" => !arguments
            .iter()
            .any(|word| word.text.contains(['>', '|']) || word.text.contains("system")),
        "find" => !arguments.iter().any(|word| {
            ["-exec", "-ok", "-delete", "-fprint", "-fls"].iter().any(|o| word.text.starts_with(o))
        }),
        // Setting the time or the name of the host.
        "date" => !has_flag(arguments, "s", &["--set"]),
        "hostname" => verb(&[]).is_none(),
        program => READ_ONLY.contains(&program),
    }
}

/// Whether a command works on the active Kubernetes context.
pub(super) fn uses_kube_context(program: &str) -> bool {
    let programs =
        ["kubectl", "oc", "kubecolor", "helm", "helmfile", "flux", "kustomize", "velero"];
    programs.contains(&program)
}
