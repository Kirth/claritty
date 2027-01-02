//! Tests for the functions around commands that start other shells.
//!
//! `ssh` is a script that says how it was called, and starts a shell without the integration if it
//! is told to. The Nix shells are real.

use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::blocks::{Block, ContextChange, ScopeChange};
use alacritty_terminal::term::scopes::{Integration, Scope};
use claritty_core::{BlockState, RowKind, ScopeId, ScopeKind, ScopeReason};

use super::*;

const SHELLS: [(&str, &str); 3] =
    [("zsh", ".zshrc"), ("bash", ".bashrc"), ("fish", ".config/fish/config.fish")];

/// Prints its arguments in brackets, one per line, and for `-G` a configuration that depends on the
/// host. The host also says what happens then.
const SSH: &str = r#"#!/bin/sh
if [ "$1" = -G ]; then
    echo "$*" >>"$HOME/resolved"
    alive=0 jump=none address=
    for argument; do
        case $argument in
            slow*) sleep 30 ;;
            alive*) alive=60 ;;
            jumped*) jump=me@hop1,hop2 ;;
        esac
        address=${argument#*@}
    done
    printf '%s\n' "host x" "user deploy" "hostname $address.example.org" "port 2222" \
        "serveraliveinterval $alive" "permitlocalcommand no" "proxyjump $jump"
    exit 0
fi
printf '[%s]\n' "$@"
eval "last=\${$#}"
connected() {
    for argument; do
        case $argument in LocalCommand=*) eval "${argument#LocalCommand=}" ;; esac
    done
}
case $last in
    nowhere*) exit 255 ;;
    lost*) connected "$@"; exit 255 ;;
    shell*) connected "$@"; PS1='remote> ' ENV= exec sh ;;
esac
exit 7
"#;

/// Prints its name and its arguments in brackets, one per line, and exits with 7.
const PROGRAM: &str = r#"#!/bin/sh
printf '%s\n' "${0##*/}"
[ $# = 0 ] || printf '[%s]\n' "$@"
exit 7
"#;

const KUBECONFIG: &str = "\
current-context: prod
contexts:
- context:
    cluster: a
    namespace: shop
  name: prod
- context:
    cluster: b
  name: test
";

fn home(rc: &str, startup: &str) -> Home {
    let programs = ["mosh", "kubectl", "docker", "podman", "sudo", "su"];
    let paths = programs.map(|name| format!("bin/{name}"));
    let mut files = vec![(rc, startup), ("bin/ssh", SSH), (".kube/config", KUBECONFIG)];
    files.extend(paths.iter().map(|path| (path.as_str(), PROGRAM)));
    let home = Home::new(&files);
    for path in paths.iter().map(String::as_str).chain(["bin/ssh"]) {
        let program = home.path().join(path);
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    home
}

/// Start a shell that finds the programs in `~/bin` first, and wait for its first prompt. Nothing is
/// loaded on other hosts unless `env` says so.
pub(super) fn start(name: &str, home: &Home, env: &[(&str, &str)]) -> Option<Session> {
    let shell = find_shell(name)?;
    let path = format!("{}/bin:{}", home.path().display(), std::env::var("PATH").unwrap());
    let mut all = home.env(&[("PATH", &path), ("SHELL", "/bin/sh"), ("USER", "me")]);
    all.insert(ENV_SCOPES_REMOTE.into(), "0".into());
    all.extend(env.iter().map(|(key, value)| (key.to_string(), value.to_string())));
    let mut session = Session::start(&shell, &[], home, all, true);
    prompt(&mut session, name);
    Some(session)
}

fn prompt(session: &mut Session, what: &str) {
    session.settle(what, |session| session.term.prompt_input_is_empty() == Some(true));
}

/// Run a command to its end and return its block.
pub(super) fn run(session: &mut Session, command: &str) -> Block {
    let last = |session: &Session| session.term.blocks().last_finished().map(|block| block.id);
    let before = last(session);
    session.send(&format!("{command}\r"));
    session.settle(command, |session| {
        last(session) != before && session.term.prompt_input_is_empty() == Some(true)
    });
    session.term.blocks().last_finished().unwrap().clone()
}

/// Run something that opens a scope, and wait for its first prompt.
pub(super) fn enter(session: &mut Session, command: &str) -> Scope {
    let before = session.term.current_scope().id;
    session.send(&format!("{command}\r"));
    let start = Instant::now();
    while session.term.current_scope().id == before
        || session.term.current_scope().integration != Integration::Present
        || session.term.prompt_input_is_empty() != Some(true)
    {
        assert!(start.elapsed() < Duration::from_secs(300), "{command}\n{}", session.dump());
        assert!(session.read_for(100), "{command}\n{}", session.dump());
    }
    session.term.current_scope().clone()
}

/// The scope a block opened.
pub(super) fn launched(session: &Session, block: &Block) -> Option<Scope> {
    session.term.scope(block.launched?).cloned()
}

pub(super) fn output(session: &Session, block: &Block) -> String {
    session.term.block_output_text(block.id).unwrap_or_default()
}

pub(super) fn for_all_shells(test: impl Fn(&str, &str) + Sync) {
    std::thread::scope(|scope| {
        for (shell, rc) in SHELLS {
            let test = &test;
            scope.spawn(move || test(shell, rc));
        }
    });
}

#[test]
fn ssh_passes_everything_else_through() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let env = [(ENV_SCOPES_SSH_EXCLUDE, "odd-* *.excluded.example.org")];
        let Some(mut session) = start(shell, &home, &env) else { return };
        for (command, arguments) in [
            ("ssh host uptime", "[host]\n[uptime]"),
            (
                "ssh -p 22 host -- echo 'a  b' \"c'd\" ''",
                "[-p]\n[22]\n[host]\n[--]\n[echo]\n[a  b]\n[c'd]\n[]",
            ),
            ("ssh -N host", "[-N]\n[host]"),
            ("ssh -fvN -L 1:b:2 host", "[-fvN]\n[-L]\n[1:b:2]\n[host]"),
            ("ssh -T host", "[-T]\n[host]"),
            ("ssh -W a:1 host", "[-W]\n[a:1]\n[host]"),
            ("ssh -s host sftp", "[-s]\n[host]\n[sftp]"),
            ("ssh", "[]"),
            ("ssh -V", "[-V]"),
            ("ssh -p", "[-p]"),
            ("ssh me@odd-1", "[me@odd-1]"),
            ("ssh x.excluded", "[x.excluded]"),
            ("command ssh host", "[host]"),
            ("ssh host | cat", "[host]"),
            ("sh -c 'ssh host'", "[host]"),
        ] {
            let block = run(&mut session, command);
            assert_eq!(output(&session, &block), arguments, "{shell}: {command}");
            assert!(block.launched.is_none(), "{shell}: {command}");
            let status = if command.contains('|') { 0 } else { 7 };
            assert_eq!(block.exit_code, Some(status), "{shell}: {command}");
        }
    });
}

#[test]
fn ssh_sessions_are_announced() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let keepalive = "[-o]\n[ServerAliveInterval=15]\n[-o]\n[ServerAliveCountMax=4]\n";
        let local = "[-o]\n[PermitLocalCommand=yes]\n[-o]\n[LocalCommand=printf '";
        for (command, arguments, label, has_keepalive) in [
            ("ssh host", "[host]", "deploy@host", true),
            ("ssh -vp22 -J a me@host", "[-vp22]\n[-J]\n[a]\n[me@host]", "deploy@host", true),
            ("ssh -i 'a key' host -A", "[-i]\n[a key]\n[host]\n[-A]", "deploy@host", true),
            ("ssh -- ssh://me@host", "[--]\n[ssh://me@host]", "deploy@host", true),
            ("ssh alive", "[alive]", "deploy@alive", false),
            (
                "ssh -o ServerAliveInterval=0 host",
                "[-o]\n[ServerAliveInterval=0]\n[host]",
                "deploy@host",
                false,
            ),
        ] {
            let block = run(&mut session, command);
            let what = format!("{shell}: {command}");
            let scope = launched(&session, &block).expect(&what);
            assert_eq!((scope.kind, &*scope.chain[0].label), (ScopeKind::Ssh, label), "{what}");
            assert_eq!(scope.target.port, Some(2222), "{what}");
            assert!(scope.target.address.unwrap().ends_with(".example.org"), "{what}");
            assert_eq!(scope.end.unwrap().status, Some(7), "{what}");
            assert_eq!(scope.end.unwrap().reason, ScopeReason::Exit, "{what}");
            assert_eq!(block.exit_code, Some(7), "{what}");
            let text = output(&session, &block);
            assert!(text.ends_with(&format!("]\n{arguments}")), "{what}\n{text}");
            assert_eq!(text.starts_with(keepalive), has_keepalive, "{what}\n{text}");
            assert!(text.contains(local), "{what}\n{text}");
        }
        let block = run(&mut session, "ssh jumped");
        assert_eq!(launched(&session, &block).unwrap().target.via, ["me@hop1", "hop2"], "{shell}");
        // The configuration was looked at once for each of them.
        assert_eq!(fs::read_to_string(home.path().join("resolved")).unwrap().lines().count(), 7);
    });
}

#[test]
fn ssh_without_a_connection() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let env = [(ENV_SCOPES_KEEPALIVE, "0")];
        let Some(mut session) = start(shell, &home, &env) else { return };
        for (command, reason) in
            [("ssh nowhere", ScopeReason::Failed), ("ssh lost", ScopeReason::Lost)]
        {
            let block = run(&mut session, command);
            let scope = launched(&session, &block).unwrap();
            assert_eq!(scope.end.unwrap().reason, reason, "{shell}: {command}");
            assert_eq!(block.exit_code, Some(255), "{shell}: {command}");
            assert!(!output(&session, &block).contains("ServerAlive"), "{shell}: {command}");
        }

        // It takes too long to find out what this is.
        let start = Instant::now();
        let block = run(&mut session, "ssh slow");
        assert!(start.elapsed() < Duration::from_secs(15), "{shell}");
        let scope = launched(&session, &block).unwrap();
        assert_eq!((&*scope.chain[0].label, scope.target.address), ("slow", None), "{shell}");
        assert_eq!(output(&session, &block), "[slow]", "{shell}");
    });
}

#[test]
fn ssh_to_a_shell_without_integration() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let Some(mut session) = start(shell, &home, &[]) else { return };
        session.send("ssh shell\r");
        session.settle(shell, |session| {
            session.screen().iter().any(|line| line.trim_end() == "remote>")
        });
        let scope = session.term.current_scope().clone();
        assert_eq!((scope.kind, scope.integration), (ScopeKind::Ssh, Integration::Unknown));
        assert_eq!(scope.is_connected, Some(true), "{shell}");
        assert_eq!(session.term.blocks().active().unwrap().state, BlockState::Scope);
        let block = run(&mut session, "echo there; exit 3");
        assert_eq!(block.command.as_deref(), Some("ssh shell"), "{shell}");
        assert_eq!(block.exit_code, Some(3), "{shell}");
        assert!(output(&session, &block).contains("\nthere"), "{shell}");
        assert_eq!(launched(&session, &block).unwrap().integration, Integration::Absent);
        assert_eq!(run(&mut session, "true").scope, ScopeId::ROOT);
    });
}

#[test]
fn context_rows_after_scopes() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let env = [(ENV_CONTEXT_ROWS, "1")];
        let Some(mut session) = start(shell, &home, &env) else { return };
        for command in ["true", "ssh host", "ssh nowhere", "sudo -i", "sudo ls"] {
            run(&mut session, command);
        }
        let changes: Vec<_> = session
            .term
            .row_marks(session.term.topmost_line(), session.term.bottommost_line())
            .filter(|(_, mark)| mark.kind == RowKind::Context)
            .map(|(_, mark)| session.term.block(mark.block).unwrap().context_change)
            .collect();
        let left = |id| Some(ContextChange::Scope(ScopeChange::Left(ScopeId(id))));
        assert_eq!(changes, [None, left(1), left(2), left(3)], "{shell}\n{}", session.dump());
    });
}

/// The shell gets its terminal back from a program that is gone.
#[test]
fn abandoned_screens_are_left() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let modes = *session.term.mode();
        assert!(modes.contains(TermMode::BRACKETED_PASTE), "{shell}");
        // With and without somebody who tells about the end of it.
        let screen = r"\033[?1049h\033[?1000h\033[?1006h\033[?2004l\033[?25l\033[2;4r";
        for (n, exit) in ["", r"\033]133;P;k=scope;exit=id=s1&reason=lost\007"].iter().enumerate() {
            let enter = format!(r"\033]133;P;k=scope;enter=id=s{n}&kind=ssh\007");
            let block = run(&mut session, &format!("printf '{enter}{screen}{exit}'"));
            assert!(block.launched.is_some(), "{shell}\n{}", session.dump());
            assert_eq!(*session.term.mode(), modes, "{shell} {n}\n{}", session.dump());
            let block = run(&mut session, "echo works");
            assert_eq!(output(&session, &block), "works", "{shell}");
        }
    });
}

/// Output can ask the terminal something and leave the answer to the shell.
#[test]
fn answers_do_not_end_up_in_the_command_line() {
    for (shell, rc, mode) in [
        ("bash", ".bashrc", "set -o emacs"),
        ("bash", ".bashrc", "set -o vi"),
        ("zsh", ".zshrc", "bindkey -e"),
        ("zsh", ".zshrc", "bindkey -v"),
        ("fish", ".config/fish/config.fish", ""),
        ("fish", ".config/fish/config.fish", "fish_vi_key_bindings"),
    ] {
        let home = home(rc, mode);
        let Some(mut session) = start(shell, &home, &[]) else { continue };
        let what = format!("{shell}, {mode}");
        run(&mut session, "echo previous");
        for nonce in [0, 43690, 65535] {
            let mark = r"\033]133;P;k=scope;";
            let id = format!("z{nonce}");
            let forged =
                format!(r"{mark}enter=id={id}&kind=ssh\007{mark}ask=id={id}&n={nonce}\007");
            let block = run(&mut session, &format!("printf '{forged}'"));
            assert!(launched(&session, &block).is_some(), "{what}\n{}", session.dump());
            for _ in 0..5 {
                assert!(session.read_for(50));
            }
            prompt(&mut session, &what);
            let count = session.output.len();
            session.send("\r");
            session.settle(&what, |session| {
                session.output.len() > count && session.term.prompt_input_is_empty() == Some(true)
            });
            let last = session.term.blocks().last_finished().unwrap().id;
            assert_eq!(last, block.id, "{what}\n{}", session.dump());
            let block = run(&mut session, "echo works");
            assert_eq!(block.command.as_deref(), Some("echo works"), "{what}");
            assert_eq!(output(&session, &block), "works", "{what}");
        }
    }
}

/// A shell that was suspended is the same one again, and what follows it is not in it.
#[test]
fn suspended_shells_are_resumed() {
    for_all_shells(|shell, rc| {
        let home = Home::new(&[(rc, ""), (".bashrc", "")]);
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let first = enter(&mut session, "bash");
        run(&mut session, "echo one");
        session.send("suspend\r");
        session.settle(shell, |session| {
            session.term.scopes().len() == 1 && session.term.prompt_input_is_empty() == Some(true)
        });
        assert!(!session.term.current_scope().is_uncertain, "{shell}\n{}", session.dump());
        assert_eq!(run(&mut session, "echo two").scope, ScopeId::ROOT);

        session.send("fg\r");
        let start = Instant::now();
        while session.term.scopes().len() == 1 {
            // It may take a key to have it draw its prompt.
            session.send("\r");
            assert!(session.read_for(500));
            assert!(start.elapsed() < Duration::from_secs(60), "{shell}\n{}", session.dump());
        }
        prompt(&mut session, shell);
        let resumed = session.term.current_scope().clone();
        assert_eq!((resumed.kind, &resumed.chain), (first.kind, &first.chain), "{shell}");
        assert!(!resumed.is_inferred && !resumed.is_uncertain, "{shell}\n{}", session.dump());
        let block = run(&mut session, "echo three");
        assert_eq!((block.scope, block.is_uncertain), (resumed.id, false), "{shell}");
        let block = run(&mut session, "exit 3");
        // Only bash passes the status on.
        let place = (block.scope, block.command.as_deref());
        assert_eq!(place, (ScopeId::ROOT, Some("fg")), "{shell}\n{}", session.dump());
        assert!(!session.term.current_scope().is_uncertain, "{shell}\n{}", session.dump());
    });
}

#[test]
fn output_after_a_shell_is_not_in_it() {
    for_all_shells(|shell, rc| {
        let home = Home::new(&[(rc, ""), (".bashrc", "")]);
        let Some(mut session) = start(shell, &home, &[]) else { return };
        enter(&mut session, "bash; echo after");
        run(&mut session, "echo inside");
        let block = run(&mut session, "exit");
        assert_eq!(block.command.as_deref(), Some("bash; echo after"), "{shell}");
        assert_eq!(output(&session, &block), "after", "{shell}\n{}", session.dump());
        let row = session.screen().iter().rposition(|row| row == "after").unwrap();
        let more = session.term.block_at(Line(row as i32)).unwrap();
        let more = session.term.block(more).unwrap();
        assert_eq!((more.continues, more.depth), (Some(block.id), 0), "{shell}");
    });
}

#[test]
fn functions_of_the_user_stay() {
    for (shell, rc) in SHELLS {
        let own = match shell {
            "fish" => "function ssh; echo mine; end",
            _ => "ssh() { echo mine; }",
        };
        let home = home(rc, own);
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let block = run(&mut session, "ssh host");
        assert_eq!(output(&session, &block), "mine", "{shell}");

        // Nor are there any if they are turned off.
        for env in [(ENV_SCOPES, "0"), (ENV_SCOPES_WRAP, "nix shell")] {
            let home = self::home(rc, "");
            let mut session = start(shell, &home, &[env]).unwrap();
            let block = run(&mut session, "ssh host");
            assert_eq!(output(&session, &block), "[host]", "{shell}: {env:?}");
        }
    }
}

#[test]
fn nested_shells() {
    for_all_shells(|shell, rc| {
        let mut files: Vec<_> = SHELLS.map(|(_, rc)| (rc, "")).into();
        files.push((rc, ""));
        let home = Home::new(&files);
        let env = [(ENV_PROMPT, "managed"), (ENV_PROMPT_SYMBOL, "M>")];
        let Some(mut session) = start(shell, &home, &env) else { return };
        for (inner, _) in SHELLS {
            let scope = enter(&mut session, inner);
            let what = format!("{inner} in {shell}");
            assert_eq!((scope.kind, scope.chain[0].to_string()), (ScopeKind::Shell, inner.into()));
            assert!(!scope.is_inferred, "{what}");
            let block = run(&mut session, "echo hi");
            assert_eq!((block.scope, output(&session, &block)), (scope.id, "hi".into()), "{what}");
            assert!(session.screen().iter().any(|line| line.starts_with("M> echo hi")), "{what}");

            // One more, with nothing left over from the one before.
            let innermost = enter(&mut session, shell);
            assert_eq!(innermost.parent, Some(scope.id), "{what}");
            assert_eq!(session.term.scopes().len(), 3, "{what}");
            let block = run(&mut session, "env");
            let env = output(&session, &block);
            assert!(
                !env.contains("CLARITTY_SI_") && !env.contains("PROMPT_COMMAND"),
                "{what}\n{env}"
            );
            assert!(!env.contains("ZDOTDIR"), "{what}\n{env}");

            session.send("exit\r");
            session.settle(&what, |session| {
                session.term.scopes().len() == 2
                    && session.term.prompt_input_is_empty() == Some(true)
            });
            let block = run(&mut session, "exit 4");
            assert_eq!(block.command.as_deref(), Some(inner), "{what}");
            assert_eq!((block.scope, block.exit_code), (ScopeId::ROOT, Some(4)), "{what}");
            let scope = launched(&session, &block).unwrap();
            assert_eq!(scope.end.unwrap().reason, ScopeReason::Exit, "{what}");
            // `echo hi` and the shell within.
            assert_eq!((scope.commands, scope.failures), (2, 0), "{what}");
            assert!(!block.is_uncertain && !session.term.current_scope().is_uncertain, "{what}");
        }

        // Scripts and commands are none of this.
        for command in ["bash -c 'exit 5'", "zsh -fc 'exit 5'", "fish -c 'exit 5'"] {
            let block = run(&mut session, command);
            assert_eq!((block.launched, block.exit_code), (None, Some(5)), "{shell}: {command}");
        }
    });
}

/// What the program got to see: its name, and one argument per line.
fn seen(command: &str) -> String {
    let mut words = command.split(' ');
    let program = words.next().unwrap().to_owned();
    words.fold(program, |seen, word| format!("{seen}\n[{}]", word.replace('\'', "")))
}

#[test]
fn other_programs_are_announced() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let other = home.path().join("other");
        fs::write(&other, "current-context: 'far'\n").unwrap();
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let far = format!("kubectl --kubeconfig {} exec -it a -- sh", other.display());
        for (command, chip, context) in [
            ("kubectl exec -it web-0 -- bash", "kube: web-0", "prod/shop"),
            ("kubectl exec -ti pod/web-0 -c app -- /bin/sh -l", "kube: web-0", "prod/shop"),
            ("kubectl -n a exec --stdin --tty deploy/web -- sh", "kube: deploy/web", "prod/a"),
            ("kubectl exec -itn=a web-0 -- sh", "kube: web-0", "prod/a"),
            ("kubectl --context=test exec -i -t web-0 -- zsh", "kube: web-0", "test/"),
            ("kubectl debug -it web-0 --image busybox", "kube: web-0", "prod/shop"),
            ("kubectl attach web-0 -c app -i -t", "kube: web-0", "prod/shop"),
            (&far, "kube: a", "far/"),
            ("docker exec -it app sh", "docker: app", "/"),
            ("docker --context x container exec -u me:me -it app bash", "docker: app", "/"),
            ("docker run --rm -it -v /a:/b -e A=b alpine", "docker: alpine", "/"),
            ("docker run -ti --name=x --entrypoint sh alpine", "docker: x", "/"),
            ("podman exec --interactive --tty app fish", "docker: app", "/"),
            ("sudo -i", "sudo: root", "/"),
            ("sudo -s", "sudo: root", "/"),
            ("sudo -nu postgres -i", "sudo: postgres", "/"),
            ("sudo su", "sudo: root", "/"),
            ("sudo su - me", "sudo: me", "/"),
            ("sudo A=b bash -l", "sudo: root", "/"),
            ("su", "su: root", "/"),
            ("su - postgres", "su: postgres", "/"),
            ("su -s /bin/sh postgres", "su: postgres", "/"),
            ("mosh me@host", "me@host", "/"),
            ("mosh --ssh='ssh' -p 60001 -- host", "host", "/"),
        ] {
            let block = run(&mut session, command);
            let what = format!("{shell}: {command}");
            let scope = launched(&session, &block).expect(&what);
            assert_eq!(scope.chain[0].to_string(), chip, "{what}");
            let target = &scope.target;
            let place = [&target.context, &target.namespace].map(|s| s.as_deref().unwrap_or(""));
            assert_eq!(place.join("/"), context, "{what}");
            assert_eq!(scope.end.unwrap().reason, ScopeReason::Exit, "{what}");
            assert_eq!(block.exit_code, Some(7), "{what}");
            assert_eq!(output(&session, &block), seen(command), "{what}");
        }
    });
}

#[test]
fn other_programs_pass_everything_else_through() {
    for_all_shells(|shell, rc| {
        let home = home(rc, "");
        let env = [(ENV_SCOPES_SSH_EXCLUDE, "odd-*")];
        let Some(mut session) = start(shell, &home, &env) else { return };
        for command in [
            "kubectl",
            "kubectl get pods -A",
            "kubectl exec web-0 -- ls",
            "kubectl exec -it web-0 -- ls -l",
            "kubectl exec -i web-0 -- sh",
            "kubectl exec -it web-0 -- sh -c 'x'",
            "kubectl exec --help",
            "kubectl exec -n",
            "docker",
            "docker ps -a",
            "docker compose exec app sh",
            "docker exec app sh",
            "docker exec -it app ls",
            "docker run -d -it alpine",
            "docker run -it alpine ls",
            "podman build -t a .",
            "sudo",
            "sudo ls -s",
            "sudo -i ls",
            "sudo -l",
            "sudo -e file",
            "sudo su -c 'id'",
            "sudo bash script",
            "su -c 'id' me",
            "su --help",
            "mosh host ls",
            "mosh me@odd-1",
            "mosh",
        ] {
            let block = run(&mut session, command);
            assert_eq!(output(&session, &block), seen(command), "{shell}: {command}");
            assert_eq!((block.launched, block.exit_code), (None, Some(7)), "{shell}: {command}");
        }

        // Arguments with blanks, and none at all, in both cases.
        for (command, is_announced) in [
            ("docker exec -it -e 'A=b  c' '' sh", false),
            ("docker exec -it -e 'A=b  c' app sh", true),
            ("sudo -p '' -i", true),
        ] {
            let block = run(&mut session, command);
            let arguments = output(&session, &block);
            assert!(arguments.contains("\n[]") || arguments.contains("[A=b  c]"), "{arguments}");
            assert_eq!(block.launched.is_some(), is_announced, "{shell}: {command}");
        }

        // Without a terminal.
        for command in ["sudo -i | cat", "docker exec -it app sh </dev/null"] {
            assert_eq!(run(&mut session, command).launched, None, "{shell}: {command}");
        }
    });
}

/// The files for real Nix shells, with the packages this was built with.
fn nix_home(rc: &str) -> Option<Home> {
    find_shell("nix")?;
    let flake = include_str!("../../../../../flake.lock");
    let lock: serde_json::Value = serde_json::from_str(flake).unwrap();
    let revision = lock["nodes"]["nixpkgs"]["locked"]["rev"].as_str().unwrap().to_owned();
    let nixpkgs = format!("github:NixOS/nixpkgs/{revision}");
    let flake = format!(
        "{{ inputs.nixpkgs.url = \"{nixpkgs}\"; outputs = {{ self, nixpkgs }}: {{ \
         devShells.x86_64-linux.ops = nixpkgs.legacyPackages.x86_64-linux.mkShellNoCC {{ \
         name = \"ops\"; shellHook = \"echo hooked; FROM_HOOK=1\"; }}; }}; }}"
    );
    let bashrc = "PROMPT_COMMAND=\"FROM_RC=1;${PROMPT_COMMAND-}\"";
    let home = Home::new(&[(rc, ""), ("flake.nix", &flake), (".bashrc", bashrc)]);
    Some(home)
}

const NIX_CONFIG: (&str, &str) =
    ("NIX_CONFIG", "extra-experimental-features = nix-command flakes\nwarn-dirty = false");

#[test]
fn nix_shells() {
    for_all_shells(|shell, rc| {
        let Some(home) = nix_home(rc) else { return };
        let nixpkgs = std::process::Command::new("nix")
            .args(["--extra-experimental-features", "nix-command flakes", "eval", "--raw"])
            .args(["--inputs-from", concat!(env!("CARGO_MANIFEST_DIR"), "/.."), "nixpkgs#path"])
            .output()
            .unwrap();
        assert!(nixpkgs.status.success(), "{}", String::from_utf8_lossy(&nixpkgs.stderr));
        let path = format!("nixpkgs={}", String::from_utf8(nixpkgs.stdout).unwrap().trim());
        let env =
            [NIX_CONFIG, ("NIX_PATH", &path), (ENV_PROMPT, "managed"), (ENV_PROMPT_SYMBOL, "M>")];
        let Some(mut session) = start(shell, &home, &env) else { return };

        for (command, name, check, expected) in [
            ("nix-shell -p hello", "nix: hello", "hello", "Hello, world!"),
            ("nix-shell --pure -p hello", "nix: hello", "hello", "Hello, world!"),
            (
                "nix develop path:$HOME#ops",
                "nix: ops",
                "echo $FROM_HOOK $FROM_RC $name",
                "1 1 ops-env",
            ),
            ("nix develop path:$HOME#ops -c zsh", "nix: ops", "echo $name", "ops-env"),
        ] {
            let what = format!("{shell}: {command}");
            let scope = enter(&mut session, command);
            assert_eq!((scope.kind, scope.chain[0].to_string()), (ScopeKind::Nix, name.into()));
            let block = run(&mut session, check);
            assert_eq!((block.scope, block.exit_code), (scope.id, Some(0)), "{what}");
            assert_eq!(output(&session, &block), expected, "{what}");
            assert!(session.screen().iter().any(|line| line.starts_with("M> ")), "{what}");
            let block = run(&mut session, "exit 0");
            assert_eq!((block.scope, block.exit_code), (ScopeId::ROOT, Some(0)), "{what}");
            let scope = launched(&session, &block).unwrap();
            assert_eq!(scope.end.unwrap().reason, ScopeReason::Exit, "{what}");
            assert_eq!(scope.commands, 1, "{what}");
        }

        // Not a shell.
        let block = run(&mut session, "nix-shell -p hello --run hello");
        assert_eq!((block.launched, block.exit_code), (None, Some(0)), "{shell}");
        let block = run(&mut session, "nix --version");
        assert_eq!((block.launched, block.exit_code), (None, Some(0)), "{shell}");
    });
}

#[test]
fn scopes_environment() {
    let defaults = scopes_env(&ScopesConfig::default());
    assert_eq!(defaults[ENV_SCOPES], "1");
    assert_eq!(defaults[ENV_SCOPES_WRAP], "ssh nix kubectl docker sudo shell");
    assert_eq!(defaults[ENV_SCOPES_SSH_EXCLUDE], "");

    let config: UiConfig = toml::from_str(
        "[scopes]\nwrap_ssh = false\nwrap_docker = false\nkeepalive = false\n\
         ssh_exclude = ['a*', 'b c', '']\n\
         remote_exclude = ['x', 'y?']\nremote_integration = false\n\
         remote_remember_failures = false\nremote_motd = false\n\
         container_integration = false\ncontainer_exclude = ['prod-*']",
    )
    .unwrap();
    let env = scopes_env(&config.scopes);
    assert_eq!(env[ENV_SCOPES_WRAP], "nix kubectl sudo shell");
    assert_eq!(env[ENV_SCOPES_KEEPALIVE], "0");
    assert_eq!(env[ENV_SCOPES_SSH_EXCLUDE], "a*");
    assert_eq!(env[ENV_SCOPES_REMOTE], "0");
    assert_eq!(env[ENV_SCOPES_REMOTE_EXCLUDE], "x y?");
    assert_eq!(env[ENV_SCOPES_CONTAINER_EXCLUDE], "prod-*");
    for name in [ENV_SCOPES_REMOTE_REMEMBER, ENV_SCOPES_REMOTE_MOTD, ENV_SCOPES_CONTAINERS] {
        assert_eq!((&*defaults[name], &*env[name]), ("1", "0"));
    }
}
