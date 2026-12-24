//! How to get to a machine the way a shell got there.
//!
//! What is known about [scopes](alacritty_terminal::term::scopes) comes from escape sequences, which any
//! output can forge. So that a file somebody prints cannot make this connect anywhere:
//!
//! - The first machine is that of the `ssh` process that is running in the terminal, with the options it
//!   was started with. If there is none, or it goes elsewhere than the scope says, there is no route.
//! - From there on it is what shells on these machines reported, checked to be nothing but names. The
//!   agent of ssh is never forwarded to those.
//! - Once connected, the machine has to have the name that the shell reported.
//!
//! Nothing is ever asked: `BatchMode` makes ssh give up if it would.

use alacritty_terminal::term::Term;
use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::scopes::Scope;
use claritty_core::ScopeKind;

use super::agent;
use super::transport::Program;

/// Most machines on the way.
const MAX_HOPS: usize = 4;

/// The first one of these wins in ssh, so nothing in a command line changes them.
const OPTIONS: [&str; 17] = [
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=8",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "ControlMaster=no",
    "-o",
    "ControlPath=none",
    "-o",
    "LogLevel=ERROR",
    "-o",
    "ClearAllForwardings=yes",
];

/// Options of ssh that take a value.
const WITH_VALUE: &str = "BbcDEeFIiJLlmOopPQRSWw";

/// Those that say how to connect, without and with a value.
const KEPT_FLAGS: &str = "46AaKk";
const KEPT_OPTIONS: &str = "bcFIiJlmop";

/// Settings for `-o` that are about the session, or forward something.
const DROPPED: [&str; 24] = [
    "batchmode",
    "clearallforwardings",
    "connecttimeout",
    "controlmaster",
    "controlpath",
    "controlpersist",
    "dynamicforward",
    "escapechar",
    "exitonforwardfailure",
    "forkafterauthentication",
    "forwardx11",
    "localcommand",
    "localforward",
    "loglevel",
    "permitlocalcommand",
    "remotecommand",
    "remoteforward",
    "requesttty",
    "sendenv",
    "serveralivecountmax",
    "serveraliveinterval",
    "sessiontype",
    "setenv",
    "tunnel",
];

/// A machine on the way, as its shell reported it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Hop {
    host: String,
    user: Option<String>,
    port: Option<u16>,
}

/// Machines to go through, the last one being the destination.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Route {
    hops: Vec<Hop>,
    /// What the destination calls itself.
    pub host: String,
}

impl Route {
    /// The way to the shell a block is from, or why there is none.
    pub fn of<T>(terminal: &Term<T>, block: &Block) -> Result<Self, String> {
        let host = block.host.clone().filter(|host| !host.is_empty());
        let host = host.ok_or("the host did not say its name")?;
        let scope = terminal.scope(block.scope).ok_or("it is not known where the shell is")?;
        Ok(Self { hops: Self::hops(terminal, scope)?, host })
    }

    /// Whether the shell this leads to is still running in the terminal.
    pub fn is_open<T>(&self, terminal: &Term<T>) -> bool {
        let mut scope = Some(terminal.current_scope());
        while let Some(current) = scope {
            let is_it = current.kind == ScopeKind::Ssh
                && Self::hops(terminal, current).is_ok_and(|hops| hops == self.hops);
            if is_it {
                return true;
            }
            scope = current.parent.and_then(|parent| terminal.scope(parent));
        }
        false
    }

    /// Machines on the way to a shell.
    fn hops<T>(terminal: &Term<T>, scope: &Scope) -> Result<Vec<Hop>, String> {
        let mut scopes = Vec::new();
        let mut scope = Some(scope);
        while let Some(current) = scope {
            scopes.push(current);
            scope = current.parent.and_then(|parent| terminal.scope(parent));
            if scopes.len() > 32 {
                return Err("too many shells within each other".into());
            }
        }
        let is_ssh = |scope: &&Scope| scope.kind == ScopeKind::Ssh;
        let last = scopes.iter().position(is_ssh).ok_or("not reached with ssh")?;
        if scopes[..last].iter().any(|scope| scope.is_remote()) {
            return Err("only possible with ssh".into());
        }

        let mut hops = Vec::new();
        for scope in scopes[last..].iter().rev() {
            match scope.kind {
                ScopeKind::Ssh if scope.is_inferred || scope.is_uncertain => {
                    return Err("it is not known where the shell is".into());
                },
                ScopeKind::Ssh => hops.push(Hop::of(scope)?),
                ScopeKind::Shell | ScopeKind::Nix => (),
                // That has keys of somebody else.
                kind => return Err(format!("the connection was made within {}", kind.name())),
            }
        }
        if hops.len() > MAX_HOPS {
            return Err("too many hosts on the way".into());
        }
        Ok(hops)
    }

    /// The program that starts an agent there. `ssh` is the command line of the running process.
    pub fn program(&self, ssh: &[String]) -> Result<Program, String> {
        self.program_for(ssh, agent::command_line())
    }

    fn program_for(&self, ssh: &[String], agent: &str) -> Result<Program, String> {
        let first = Ssh::parse(ssh).ok_or("there is no ssh running in the terminal")?;
        let (hop, others) = self.hops.split_first().ok_or("not reached with ssh")?;
        if first.host() != hop.host {
            return Err("the ssh that is running goes somewhere else".into());
        }

        let mut command = agent.to_owned();
        for hop in others.iter().rev() {
            let mut words: Vec<String> = OPTIONS.iter().map(|word| quote(word)).collect();
            words.extend(hop.user.iter().map(|user| format!("-l {}", quote(user))));
            words.extend(hop.port.iter().map(|port| format!("-p {port}")));
            command =
                format!("exec ssh {} -- {} {}", words.join(" "), quote(&hop.host), quote(&command));
        }
        let mut words = vec![first.program];
        words.extend(OPTIONS.map(Into::into));
        words.extend(first.options);
        words.extend(["--".into(), first.destination, command]);
        Ok(Program { command: words })
    }
}

#[cfg(test)]
impl Route {
    /// One that leads to a machine with some name, for transports that do not use it.
    pub fn to(host: &str) -> Self {
        Self { hops: vec![Hop { host: host.into(), user: None, port: None }], host: host.into() }
    }

    /// Runs something else there.
    pub fn command(&self, ssh: &[String], command: &str) -> Program {
        self.program_for(ssh, command).unwrap()
    }

    /// Through `USER@HOST` each, as if they had been typed one after the other.
    pub fn through(hops: &[&str]) -> Self {
        let hop = |hop: &&str| {
            let (user, host) = hop.split_once('@').unwrap();
            Hop { host: host.into(), user: Some(user.into()), port: None }
        };
        let hops: Vec<_> = hops.iter().map(hop).collect();
        let host = hops.last().unwrap().host.clone();
        Self { hops, host }
    }
}

impl Hop {
    fn of(scope: &Scope) -> Result<Self, String> {
        let target = &scope.target;
        let host = target.host.clone().filter(|host| is_name(host, "._-:%"));
        let user = target.user.clone().filter(|user| !user.is_empty());
        if user.as_ref().is_some_and(|user| !is_name(user, "._-@+")) {
            return Err("the name of the user is unusual".into());
        }
        let host = host.ok_or("the name of the host is unusual")?;
        Ok(Self { host, user, port: target.port })
    }
}

/// Names that are no options, and nothing else but names.
fn is_name(name: &str, special: &str) -> bool {
    (1..=255).contains(&name.len())
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || special.contains(c))
}

/// Quote a word for any shell. Unlike for a prompt, it is always the same.
fn quote(word: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_=./:".contains(c);
    if !word.is_empty() && word.chars().all(is_plain) {
        return word.into();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The command line of an `ssh` process.
#[derive(Debug, PartialEq, Eq)]
struct Ssh {
    program: String,
    /// Those which matter for another connection to the same place.
    options: Vec<String>,
    destination: String,
}

impl Ssh {
    fn parse(words: &[String]) -> Option<Self> {
        // It can be a script, then the shell that runs it comes first.
        let is_ssh = |word: &String| word.rsplit('/').next() == Some("ssh");
        let program = words.iter().take(2).position(is_ssh)?;
        let mut words_left = words[program + 1..].iter();
        let mut options = Vec::new();
        let mut destination = None;
        while let Some(word) = words_left.next() {
            let flags = word.strip_prefix('-').filter(|flags| !flags.is_empty());
            let Some(flags) = flags.filter(|flags| *flags != "-") else {
                if word == "--" {
                    destination = destination.or_else(|| words_left.next().cloned());
                    break;
                }
                // The next one is a command. Options can still follow the destination.
                if destination.is_some() {
                    break;
                }
                destination = Some(word.clone());
                continue;
            };
            for (index, flag) in flags.char_indices() {
                if !WITH_VALUE.contains(flag) {
                    options.extend(KEPT_FLAGS.contains(flag).then(|| format!("-{flag}")));
                    continue;
                }
                let value = &flags[index + flag.len_utf8()..];
                let value =
                    if value.is_empty() { words_left.next()?.clone() } else { value.to_owned() };
                let name = value.split(['=', ' ']).next().unwrap_or_default().to_ascii_lowercase();
                let is_dropped = flag == 'o' && DROPPED.contains(&name.as_str());
                if KEPT_OPTIONS.contains(flag) && !is_dropped {
                    options.extend([format!("-{flag}"), value]);
                }
                break;
            }
        }
        Some(Self { program: words[program].clone(), options, destination: destination? })
    }

    /// The host as it was typed.
    fn host(&self) -> &str {
        let (host, is_uri) = match self.destination.strip_prefix("ssh://") {
            Some(uri) => (uri.trim_end_matches('/'), true),
            None => (self.destination.as_str(), false),
        };
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        match host.rsplit_once(':') {
            Some((name, port)) if is_uri && port.bytes().all(|byte| byte.is_ascii_digit()) => name,
            _ => host,
        }
    }
}

/// Command line of the process in the foreground of the terminal that a shell runs in.
#[cfg(target_os = "linux")]
pub fn foreground_command(shell: u32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{shell}/stat")).ok()?;
    // The name of the program can have anything in it.
    let group: i32 = stat.rsplit_once(')')?.1.split_whitespace().nth(5)?.parse().ok()?;
    let command = std::fs::read(format!("/proc/{group}/cmdline")).ok()?;
    let words = command.split(|byte| *byte == 0).map(|word| String::from_utf8_lossy(word).into());
    let mut words: Vec<String> = words.collect();
    // Each of them ends with a zero.
    words.pop();
    Some(words)
}

/// Without a way to look at other processes there are no connections.
#[cfg(not(target_os = "linux"))]
pub fn foreground_command(_: u32) -> Option<Vec<String>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(Into::into).collect()
    }

    fn hop(host: &str, user: Option<&str>, port: Option<u16>) -> Hop {
        Hop { host: host.into(), user: user.map(Into::into), port }
    }

    #[test]
    fn running_ssh() {
        let parse = |line: &str| {
            let ssh = Ssh::parse(&words(line))?;
            Some((ssh.host().to_owned(), ssh.program, ssh.options.join(" "), ssh.destination))
        };
        let expect = |host: &str, program: &str, options: &str, destination: &str| {
            Some((host.into(), program.into(), options.into(), destination.into()))
        };
        assert_eq!(parse("ssh jump-1"), expect("jump-1", "ssh", "", "jump-1"));
        assert_eq!(
            parse(
                "/usr/bin/ssh -vAp 22 -L 1:a:2 -oUser=me -o LocalCommand=x -t me@jump-1 -4 exec x"
            ),
            expect("jump-1", "/usr/bin/ssh", "-A -p 22 -o User=me -4", "me@jump-1")
        );
        assert_eq!(parse("bash /x/ssh -- h rm -rf"), expect("h", "/x/ssh", "", "h"));
        let uri = "ssh://me@h:22";
        assert_eq!(parse(&format!("ssh -J a,b {uri}")), expect("h", "ssh", "-J a,b", uri));
        for line in ["vim jump-1", "ssh", "ssh -p", "bash -c ssh"] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    #[test]
    fn programs() {
        let mut route = Route { hops: vec![hop("jump-1", Some("me"), Some(22))], host: "a".into() };
        let ssh = words("ssh -A jump-1 exec sh");
        let Program { command } = route.program_for(&ssh, "it's $x").unwrap();
        assert_eq!(command[0], "ssh");
        assert_eq!(command[1..=OPTIONS.len()], OPTIONS);
        assert_eq!(command[OPTIONS.len() + 1..], ["-A", "--", "jump-1", "it's $x"]);
        assert!(route.program_for(&words("ssh other"), "x").is_err());
        assert!(route.program_for(&words("cat file"), "x").is_err());

        route.hops.push(hop("host2", Some("you"), Some(2222)));
        let Program { command } = route.program_for(&ssh, "it's $x").unwrap();
        let last = command.last().unwrap();
        let expected =
            format!(r"exec ssh {} -l you -p 2222 -- host2 'it'\''s $x'", OPTIONS.join(" "));
        assert_eq!(*last, expected);
        // Two hops still fit into what servers take.
        let Program { command } = route.program(&ssh).unwrap();
        println!("{} bytes", command.last().unwrap().len());
        assert!(command.last().unwrap().len() < 8000);
    }

    #[test]
    fn names() {
        for name in ["jump-1", "10.0.0.1", "fe80::1%eth0", "a_b"] {
            assert!(is_name(name, "._-:%"), "{name}");
        }
        for name in ["", "-oProxyCommand=x", "a b", "$(x)", "a;b", "a\nb", "ü"] {
            assert!(!is_name(name, "._-:%"), "{name}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn foreground() {
        // Without a terminal there is none, and that must not be taken for something.
        assert_eq!(foreground_command(u32::MAX), None);
    }
}
