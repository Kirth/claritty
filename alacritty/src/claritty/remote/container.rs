//! Another program in a container that has a shell open, started with `exec` like the shell was.
//!
//! The same rules apply as for [machines](super::route). On this machine the process that is running in
//! the terminal tells where to go, and the other one gets its environment and its options. What was
//! reported only has to agree. On another machine there are only reports, so nothing but plain names is
//! used, and no configuration that somebody else could have written.

use alacritty_terminal::term::Term;
use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::scopes::Scope;
use claritty_core::kube::names;
use claritty_core::{EnvironmentKey, ScopeKind};

use super::agent::{self, NONCE};
use super::route::{Running, quote};
use super::transport::Program;

/// Options of `kubectl` that say where to go, all with a value but the last one.
const KUBECTL_KEPT: [&str; 14] = [
    "as",
    "as-group",
    "as-uid",
    "certificate-authority",
    "client-certificate",
    "client-key",
    "cluster",
    "container",
    "context",
    "kubeconfig",
    "namespace",
    "server",
    "tls-server-name",
    "user",
];

/// Those that do not matter here, or are about the terminal.
const KUBECTL_DROPPED: [&str; 4] = ["cache-dir", "pod-running-timeout", "request-timeout", "v"];

/// Options of `docker` and `podman` in front of `exec`, without and with a value.
const DOCKER_FLAGS: [&str; 5] = ["debug", "remote", "tls", "tlsverify", "log-level"];
const DOCKER_KEPT: [&str; 11] = [
    "H",
    "c",
    "config",
    "connection",
    "context",
    "host",
    "identity",
    "tlscacert",
    "tlscert",
    "tlskey",
    "url",
];

/// Those of `exec` with a value that are not about who runs it.
const DOCKER_DROPPED: [&str; 6] = ["detach-keys", "e", "env", "env-file", "w", "workdir"];

/// A container on the last machine of a route, as the shell around it reported it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Container {
    kind: Kind,
    name: String,
    /// The command line that opened it if it was on another machine, with what an alias stands for.
    command: Option<String>,
    kubeconfig: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    Pod { container: Option<String>, namespace: Option<String>, context: String },
    Docker { program: String, user: Option<String> },
}

impl Container {
    /// `is_here` is whether that runs on this machine.
    pub fn of<T>(terminal: &Term<T>, scope: &Scope, is_here: bool) -> Result<Self, String> {
        if scope.is_inferred || scope.is_uncertain {
            return Err("it is not known where the shell is".into());
        }
        // Nothing but what the user types runs there.
        if terminal.scope_production(scope).is_some() {
            return Err("this is production".into());
        }
        let target = &scope.target;
        let header = scope.header.and_then(|id| terminal.block(id));
        let unusual = || "the name of the container is unusual".to_owned();
        let plain = |name: &Option<String>| name.clone().filter(|name| !name.is_empty());
        let (kind, name) = match scope.kind {
            ScopeKind::Kube => {
                let context = plain(&target.context).ok_or("the context is not known")?;
                let (container, namespace) = (plain(&target.container), plain(&target.namespace));
                let is_plain = names::is_context(&context)
                    && container.as_deref().is_none_or(|name| names::is_name("pod", name))
                    && namespace.as_deref().is_none_or(names::is_namespace);
                let is_pod = |name: &String| match name.split_once('/') {
                    Some((kind, name)) => names::is_kind(kind) && names::is_name("pod", name),
                    None => names::is_name("pod", name),
                };
                let name = plain(&target.pod).filter(|name| is_plain && is_pod(name));
                let name = name.ok_or_else(unusual)?;
                (Kind::Pod { container, namespace, context }, name)
            },
            ScopeKind::Docker => {
                let program = plain(&target.name).unwrap_or_default();
                let user = plain(&target.user);
                let is_plain = matches!(&*program, "docker" | "podman")
                    && user.as_deref().is_none_or(is_docker_name);
                let name = plain(&target.container);
                let name = name.filter(|name| is_plain && is_docker_name(name));
                (Kind::Docker { program, user }, name.ok_or_else(unusual)?)
            },
            kind => return Err(format!("not possible in {}", kind.name())),
        };
        let (mut command, mut kubeconfig) = (None, None);
        if !is_here {
            let header = header.ok_or("it is not known how the shell was started")?;
            command = Some(expanded(header).ok_or("it is not known how the shell was started")?);
            kubeconfig = header.environment.get(EnvironmentKey::Kubeconfig).map(Into::into);
        }
        Ok(Self { kind, name, command, kubeconfig })
    }

    /// The pod to go to. `host` is what the shell in there says its name is.
    fn pod(&self, host: &str) -> Result<String, String> {
        let name = match self.name.split_once('/') {
            None => &self.name,
            // Any of several, and only the shell knows which one.
            Some((_, owner)) if host.starts_with(&format!("{owner}-")) => host,
            Some(_) => return Err("it is not known which pod this is".into()),
        };
        let is_usable = names::is_name("pod", name);
        is_usable.then(|| name.to_owned()).ok_or("the name of the pod is unusual".into())
    }

    /// The program that starts an agent there, from this machine.
    pub fn program(&self, running: &Running, host: &str) -> Result<Program, String> {
        let gone = "the shell was started in another way";
        let words = Exec::parse(&running.words, &self.kind).ok_or(gone)?;
        let mut command = vec![words.program];
        let mut options = words.options;
        let target = match &self.kind {
            Kind::Pod { container, namespace, context } => {
                let typed = words.target.trim_start_matches("pods/").trim_start_matches("pod/");
                if typed != self.name {
                    return Err(gone.into());
                }
                // Somebody may have changed the configuration since.
                for (name, value) in [
                    ("context", Some(context)),
                    ("namespace", namespace.as_ref()),
                    ("container", container.as_ref()),
                ] {
                    let typed = words.values.iter().rev().find(|(typed, _)| typed == name);
                    match (typed, value) {
                        (Some((_, typed)), Some(value)) if typed != value => {
                            return Err(gone.into());
                        },
                        (None, Some(value)) => options.push(format!("--{name}={value}")),
                        _ => (),
                    }
                }
                self.pod(host)?
            },
            Kind::Docker { .. } if words.target != self.name => return Err(gone.into()),
            Kind::Docker { .. } => self.name.clone(),
        };
        command.extend(words.global);
        command.extend(["exec".into(), "-i".into()]);
        command.extend(options);
        command.push(target);
        command.extend(matches!(self.kind, Kind::Pod { .. }).then(|| "--".into()));
        command.extend(loader());
        Ok(Program {
            command,
            input: agent::source().as_bytes().to_vec(),
            environment: Some(running.environment.clone()),
            directory: running.directory.clone(),
        })
    }

    /// The same as a command line for a shell on another machine.
    pub fn command_line(&self, host: &str) -> Result<String, String> {
        let command = self.command.as_deref().unwrap_or_default();
        let mut words: Vec<String> = Vec::new();
        let mut start = "exec".to_owned();
        match &self.kind {
            Kind::Pod { container, namespace, context } => {
                // These cannot be told from the report, and could name programs to run.
                let others = ["--kubeconfig", "--server", "--cluster", "--user", "--as", "--token"];
                if others.iter().any(|option| command.contains(option)) || command.contains(" -s") {
                    return Err("kubectl was started with other options".into());
                }
                if let Some(config) = &self.kubeconfig {
                    let config = in_home(config).ok_or("KUBECONFIG is not in ~/.kube there")?;
                    start = format!("exec env KUBECONFIG=\"{config}\"");
                }
                words.extend(["kubectl".into(), "exec".into(), "-i".into()]);
                words.push(format!("--context={context}"));
                words.extend(namespace.iter().map(|name| format!("--namespace={name}")));
                words.extend(container.iter().map(|name| format!("--container={name}")));
                words.extend([self.pod(host)?, "--".into()]);
            },
            Kind::Docker { program, user } => {
                let mut typed = command.split_whitespace();
                let name = typed.next().unwrap_or_default().rsplit('/').next();
                let is_plain = name == Some(program)
                    && typed.find(|word| *word != "container") == Some("exec");
                if !is_plain {
                    return Err(format!("{program} was started with other options"));
                }
                words.extend([program.clone(), "exec".into(), "-i".into()]);
                words.extend(user.iter().map(|user| format!("--user={user}")));
                words.push(self.name.clone());
            },
        }
        words.extend(loader());
        let words: Vec<String> = words.iter().map(|word| quote(word)).collect();
        Ok(format!("{start} {}", words.join(" ")))
    }

    /// What to send to the program of [`Self::command_line`] first.
    pub fn input() -> Vec<u8> {
        agent::source().as_bytes().to_vec()
    }
}

/// Starts the agent, which comes over the connection: the command is in the address of a request to
/// the cluster, and what is in between may not take long ones.
fn loader() -> [String; 5] {
    let length = agent::source().len();
    // Runtimes of Kubernetes close the input once nobody has the errors open, which the agent does not.
    let script =
        format!(": claritty-files; exec 3>&2; eval \"$(dd bs=1 count={length} 2>/dev/null)\"");
    ["sh".into(), "-c".into(), script, "sh".into(), NONCE.into()]
}

fn is_docker_name(name: &str) -> bool {
    name.len() <= 255
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// The command line of a block, with what the alias in it stands for.
fn expanded(block: &Block) -> Option<String> {
    let command = block.command.as_deref()?.trim_start();
    Some(match &block.alias {
        Some(alias) => {
            let rest = command.split_once(char::is_whitespace).map_or("", |(_, rest)| rest);
            format!("{alias} {rest}")
        },
        None => command.into(),
    })
}

/// A value of `KUBECONFIG` with all files in the directory of whoever runs this, going by what their
/// own `$HOME` is over there. These files can name programs to run.
fn in_home(config: &str) -> Option<String> {
    let paths = config.split(':').map(|path| {
        let (_, file) = path.split_once("/.kube/")?;
        let is_plain = path.starts_with('/')
            && file.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
            && !file.split('/').any(|part| matches!(part, "" | "." | ".."));
        is_plain.then(|| format!("$HOME/.kube/{file}"))
    });
    Some(paths.collect::<Option<Vec<_>>>()?.join(":"))
}

/// The command line of a running `kubectl exec` or `docker exec`.
#[derive(Debug, PartialEq, Eq)]
struct Exec {
    program: String,
    /// In front of `exec`.
    global: Vec<String>,
    /// Behind it, as far as they matter.
    options: Vec<String>,
    /// Values of long options.
    values: Vec<(String, String)>,
    target: String,
}

impl Exec {
    /// `None` if there is anything that is not known, which might matter.
    fn parse(words: &[String], kind: &Kind) -> Option<Self> {
        let is_kube = matches!(kind, Kind::Pod { .. });
        let name = match kind {
            Kind::Pod { .. } => "kubectl",
            Kind::Docker { program, .. } => program,
        };
        // It can be a script, then the shell that runs it comes first.
        let is_program = |word: &String| word.rsplit('/').next() == Some(name);
        let program = words.iter().take(2).position(is_program)?;
        let mut exec = Self {
            program: words[program].clone(),
            global: Vec::new(),
            options: Vec::new(),
            values: Vec::new(),
            target: String::new(),
        };
        let mut is_exec = false;
        let mut left = words[program + 1..].iter();
        while let Some(word) = left.next() {
            if let Some(option) = word.strip_prefix("--") {
                if option.is_empty() {
                    return None;
                }
                let (name, value) = match option.split_once('=') {
                    Some((name, value)) => (name, Some(value.to_owned())),
                    None => (option, None),
                };
                exec.option(name, value, &mut left, is_kube, is_exec)?;
            } else if let Some(flags) = word.strip_prefix('-') {
                for (index, flag) in flags.char_indices() {
                    if matches!(flag, 'i' | 't' | 'q') && is_exec || flag == 'i' || flag == 't' {
                        continue;
                    }
                    let value = flags[index + flag.len_utf8()..].trim_start_matches('=');
                    let value = (!value.is_empty()).then(|| value.to_owned());
                    let name = match flag {
                        'n' if is_kube => "namespace",
                        'c' if is_kube => "container",
                        's' if is_kube => "server",
                        'v' if is_kube => "v",
                        'u' if !is_kube && is_exec => "user",
                        'H' | 'c' if !is_kube && !is_exec => &flags[index..][..1],
                        'e' | 'w' if !is_kube && is_exec => &flags[index..][..1],
                        _ => return None,
                    };
                    exec.option(name, value, &mut left, is_kube, is_exec)?;
                    break;
                }
            } else if !is_exec {
                match &**word {
                    "exec" => is_exec = true,
                    "container" if !is_kube => (),
                    _ => return None,
                }
            } else {
                exec.target = word.clone();
                // Options of kubectl can follow. Nothing was known of them by the shell either, so they
                // are looked at as well.
                if !is_kube {
                    break;
                }
                let rest: Vec<_> =
                    left.by_ref().take_while(|word| *word != "--").cloned().collect();
                if !rest.is_empty() {
                    let mut all = words[program..].to_vec();
                    let end = all.iter().position(|word| word == "--")?;
                    let at = all[..end].iter().position(|word| *word == exec.target)?;
                    all.remove(at);
                    all.insert(end - 1, exec.target);
                    return Self::parse(&all, kind);
                }
                break;
            }
        }
        (!exec.target.is_empty()).then_some(exec)
    }

    fn option<'a>(
        &mut self,
        name: &str,
        value: Option<String>,
        left: &mut impl Iterator<Item = &'a String>,
        is_kube: bool,
        is_exec: bool,
    ) -> Option<()> {
        let is_flag = match name {
            "stdin" | "tty" | "quiet" if is_kube => return Some(()),
            "interactive" | "tty" if is_exec => return Some(()),
            "insecure-skip-tls-verify" => is_kube,
            "privileged" => is_exec && !is_kube,
            name => !is_kube && !is_exec && name != "log-level" && DOCKER_FLAGS.contains(&name),
        };
        let value = match value {
            value if is_flag => value,
            Some(value) => Some(value),
            None => Some(left.next()?.clone()),
        };
        let (kept, dropped): (&[&str], &[&str]) = match (is_kube, is_exec) {
            (true, _) => (&KUBECTL_KEPT, &KUBECTL_DROPPED),
            (false, false) => (&DOCKER_KEPT, &["log-level"]),
            (false, true) => (&["user"], &DOCKER_DROPPED),
        };
        if dropped.contains(&name) {
            return Some(());
        }
        if !is_flag && !kept.contains(&name) {
            return None;
        }
        let words = match (name.len(), &value) {
            (1, Some(value)) => vec![format!("-{name}"), value.clone()],
            (_, Some(value)) => vec![format!("--{name}={value}")],
            (_, None) => vec![format!("--{name}")],
        };
        if is_exec || is_kube {
            self.options.extend(words)
        } else {
            self.global.extend(words)
        }
        self.values.extend(value.map(|value| (name.to_owned(), value)));
        Some(())
    }
}

#[cfg(test)]
impl Container {
    pub fn pod_named(
        name: &str,
        context: &str,
        namespace: Option<&str>,
        command: Option<String>,
    ) -> Self {
        let (container, namespace) = (None, namespace.map(Into::into));
        let kind = Kind::Pod { container, namespace, context: context.into() };
        Self { kind, name: name.into(), command, kubeconfig: None }
    }

    pub fn docker_named(name: &str) -> Self {
        let kind = Kind::Docker { program: "docker".into(), user: None };
        let command = Some(format!("docker exec -it {name} sh"));
        Self { kind, name: name.into(), command, kubeconfig: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed() -> Option<String> {
        Some("kubectl exec -it web-0 -- sh".into())
    }

    fn running(line: &str) -> Running {
        Running { words: line.split(' ').map(Into::into).collect(), ..Default::default() }
    }

    fn program(container: &Container, line: &str, host: &str) -> Result<String, String> {
        let program = container.program(&running(line), host)?;
        let end = program.command.iter().position(|word| word == "sh").unwrap();
        assert_eq!(program.command[end..], loader());
        Ok(program.command[..end].join(" "))
    }

    #[test]
    fn pods() {
        let pod = Container::pod_named("web-0", "dev", Some("shop"), typed());
        let run = |line: &str| program(&pod, line, "web-0");
        let all = "--context=dev --namespace=shop web-0 --";
        assert_eq!(
            run("kubectl exec -it web-0 -- sh -c x").unwrap(),
            format!("kubectl exec -i {all}")
        );
        assert_eq!(
            run("sh /x/kubectl exec -it pod/web-0 -- sh").unwrap(),
            format!("/x/kubectl exec -i {all}")
        );
        for (line, expected) in [
            (
                "kubectl --kubeconfig /k --context=dev exec -itn shop web-0 -- sh",
                "kubectl exec -i --kubeconfig=/k --context=dev --namespace=shop web-0 --",
            ),
            (
                "kubectl exec web-0 -it -c app --quiet -- sh",
                "kubectl exec -i --container=app --context=dev --namespace=shop web-0 --",
            ),
        ] {
            assert_eq!(run(line).unwrap(), expected, "{line}");
        }
        for line in [
            "ssh jump-1",
            "kubectl get pods",
            "kubectl exec -it web-1 -- sh",
            "kubectl --context prod exec -it web-0 -- sh",
            "kubectl exec -n other -it web-0 -- sh",
            "kubectl exec --new-option -it web-0 -- sh",
            "docker exec -it web-0 sh",
        ] {
            assert!(run(line).is_err(), "{line}");
        }

        // One of several.
        let some = Container::pod_named("deploy/web", "dev", None, None);
        let line = "kubectl exec -it deploy/web -- sh";
        let expected = "kubectl exec -i --context=dev web-7d9f --";
        assert_eq!(program(&some, line, "web-7d9f").unwrap(), expected);
        for host in ["node-a", "web-", "web-$(x)", "-web-1"] {
            assert!(program(&some, line, host).is_err(), "{host}");
        }
    }

    #[test]
    fn docker() {
        let app = Container::docker_named("app");
        let run = |line: &str| program(&app, line, "abc");
        assert_eq!(run("docker exec -it app sh -c x").unwrap(), "docker exec -i app");
        let line = "docker -H tcp://h --debug container exec -u me:me -e A=b -w /x --privileged -it app sh";
        let expected = "docker -H tcp://h --debug exec -i --user=me:me --privileged app";
        assert_eq!(run(line).unwrap(), expected);
        for line in ["docker exec -it other sh", "docker run -it app sh", "podman exec -it app sh"]
        {
            assert!(run(line).is_err(), "{line}");
        }
    }

    #[test]
    fn on_other_machines() {
        let mut pod = Container::pod_named("web-0", "dev", Some("shop"), typed());
        let start = |container: &Container| {
            let line = container.command_line("web-0")?;
            Ok::<_, String>(line.split(" sh -c ").next().unwrap().to_owned())
        };
        let plain = "exec kubectl exec -i --context=dev --namespace=shop web-0 --";
        assert_eq!(start(&pod).unwrap(), plain);
        pod.kubeconfig = Some("/home/me/.kube/a:/home/me/.kube/b".into());
        let expected = plain
            .replace("exec kubectl", "exec env KUBECONFIG=\"$HOME/.kube/a:$HOME/.kube/b\" kubectl");
        assert_eq!(start(&pod).unwrap(), expected);
        for config in
            ["1", "/tmp/x", "/x/.kube/$(y)", "/home/me/.kube/../x", "/home/me/.kube/a:/tmp/b"]
        {
            pod.kubeconfig = Some(config.into());
            assert!(start(&pod).is_err(), "{config}");
        }
        pod.kubeconfig = None;
        pod.command = Some("kubectl --kubeconfig /tmp/x exec -it web-0 -- sh".into());
        assert!(start(&pod).is_err());

        let mut app = Container::docker_named("app");
        assert_eq!(start(&app).unwrap(), "exec docker exec -i app");
        app.command = Some("docker -H tcp://x exec -it app sh".into());
        assert!(start(&app).is_err());
    }

    /// It is in the address of a request.
    #[test]
    fn commands_are_short() {
        assert!(loader().iter().map(String::len).sum::<usize>() < 120);
    }
}
