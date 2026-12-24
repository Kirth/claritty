//! Which host a remote shell is on, going by the command that started it.

use alacritty_terminal::term::Term;
use alacritty_terminal::term::blocks::Block;
use claritty_core::scope::infer_scope;
use claritty_store::same_host;

/// Blocks searched for the command that connected to a host.
const MAX_BLOCKS: usize = 256;

/// What a command says about where it runs a shell, like `user@host`.
///
/// `alias` is what its first word stands for.
pub fn destination(command: &str, alias: Option<&str>) -> Option<String> {
    let (kind, target) = infer_scope(command, alias).filter(|(kind, _)| kind.is_remote())?;
    Some(target.label(kind)).filter(|label| !label.is_empty())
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
