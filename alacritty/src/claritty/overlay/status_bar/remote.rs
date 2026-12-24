//! Which host a remote shell is on, going by the command that started it.

use alacritty_terminal::term::Term;
use alacritty_terminal::term::blocks::Block;
use claritty_store::same_host;

use crate::claritty::overlay::links::is_remote_shell;

/// Blocks searched for the command that connected to a host.
const MAX_BLOCKS: usize = 256;

/// Longest name to show.
const MAX_LENGTH: usize = 80;

/// Options of `ssh` that are followed by a value.
const SSH_OPTIONS: &str = "BbcDEeFIiJLlmOoPpQRSWw";

/// What a command says about where it runs a shell, like `user@host`.
///
/// `alias` is what its first word stands for.
pub fn destination(command: &str, alias: Option<&str>) -> Option<String> {
    let expanded = alias.map(|alias| {
        let command = command.trim_start();
        let arguments = command.find(char::is_whitespace).map_or("", |start| &command[start..]);
        format!("{alias}{arguments}")
    });
    let command = expanded.as_deref().unwrap_or(command);

    // The same way `is_remote_shell` reads it.
    let command = command
        .split(['\n', ';', '&', '|', '(', ')', '`'])
        .find(|command| is_remote_shell(command))?;
    let mut words = command.split_whitespace().skip_while(|word| program(word).is_none());
    match words.next().and_then(program)? {
        "ssh" | "mosh" | "telnet" => ssh_destination(words),
        name => Some(format!("{name} exec")),
    }
}

/// Name of a program that starts remote shells.
fn program(word: &str) -> Option<&str> {
    let name = word.rsplit('/').next()?;
    ["ssh", "mosh", "telnet", "kubectl", "docker", "podman"].contains(&name).then_some(name)
}

fn ssh_destination<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<String> {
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
    let name = match user {
        Some(user) if !host.contains('@') => format!("{user}@{host}"),
        _ => host.to_owned(),
    };
    let plain = !host.is_empty() && !name.chars().any(|c| c.is_control() || "$<>".contains(c));
    plain.then(|| name.chars().take(MAX_LENGTH).collect())
}

/// Name of a host without the user.
pub fn host_of(destination: &str) -> &str {
    destination.rsplit_once('@').map_or(destination, |(_, host)| host)
}

/// How the shell which reports `host` was reached, if the command for it is still known.
pub fn find_destination<T>(terminal: &Term<T>, host: &str) -> Option<String> {
    let blocks = terminal.blocks().iter().rev().take(MAX_BLOCKS);
    blocks.filter_map(block_destination).find(|destination| same_host(host_of(destination), host))
}

pub fn block_destination(block: &Block) -> Option<String> {
    destination(block.command.as_deref()?, block.alias.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations() {
        for (command, expected) in [
            ("ssh web", "web"),
            ("ssh deploy@api-eu-1", "deploy@api-eu-1"),
            ("sudo /usr/bin/ssh -p 22 -vA -i key deploy@api uptime", "deploy@api"),
            ("ssh -l root -p22 api", "root@api"),
            ("ssh -vp 22 api", "api"),
            ("ssh ssh://me@api:2222/", "me@api"),
            ("cd /tmp; ssh 'web' ls | cat", "web"),
            ("mosh --ssh=x me@web", "me@web"),
            ("docker compose exec app sh", "docker exec"),
            ("kubectl -n prod exec -it pod -- sh", "kubectl exec"),
        ] {
            assert_eq!(destination(command, None).as_deref(), Some(expected), "{command}");
        }
        for command in ["ls", "ssh", "ssh -p", "ssh $HOST", "echo ssh web", "docker ps"] {
            assert_eq!(destination(command, None), None, "{command}");
        }
        assert_eq!(destination("web ls", Some("ssh me@web")).as_deref(), Some("me@web"));
        assert_eq!(destination("s web", Some("ssh")).as_deref(), Some("web"));
        assert_eq!(host_of("me@web"), "web");
        assert_eq!(host_of("web"), "web");
    }
}
