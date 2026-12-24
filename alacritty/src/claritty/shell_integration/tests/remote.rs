//! Tests for loading the integration on other hosts.
//!
//! `ssh` is a script that does what sshd would with the command it gets, on the same machine but with a
//! home directory and an environment of its own. Everything that is sent is real.

use alacritty_terminal::term::scopes::Integration;
use claritty_core::{RowKind, ScopeId};

use super::scopes::{enter, for_all_shells, launched, output, run, start};
use super::*;

/// What the host does is in its name. Each connection is written to `log` with the size of the command.
const SSH: &str = r#"#!/bin/sh
base=$(cd "${0%/*}/.." && pwd)
if [ "$1" = -G ]; then
    for argument; do :; done
    host=${argument#*@} user=me
    case $argument in *@*) user=${argument%%@*} ;; esac
    case $host in
        broken*) exit 255 ;;
        forced*) printf '%s\n' "remotecommand tmux" "requesttty yes" ;;
        shared*) printf '%s\n' "controlpath /x" ;;
    esac
    printf '%s\n' "user $user" "hostname $host.example.org" "port 22" "serveraliveinterval 60" \
        "permitlocalcommand no"
    exit 0
fi
if [ "$1" = -O ]; then
    case $3 in shared*) exit 0 ;; esac
    exit 255
fi
local=
while [ $# -gt 0 ]; do
    case $1 in
        -t) shift ;;
        -o) case $2 in LocalCommand=*) local=${2#LocalCommand=} ;; esac; shift 2 ;;
        *) break ;;
    esac
done
host=${1#*@} command=${2-}
echo "$host ${#command}" >>"$base/log"
case $host in
    down*) exit 255 ;;
    shared*) ;;
    *) [ -z "$local" ] || eval "$local" ;;
esac
path=$PATH
case $host in
    refuse*|shared*)
        [ -z "$command" ] || { echo "% Invalid input: $(printf %.40s "$command")"; exit 1; }
        echo "router> bye"
        exit 3
        ;;
    slow*) sleep 6; exit 0 ;;
    old-*) path=$base/old:$path host=${host#old-} ;;
esac
shell=$(command -v "${host%%[0-9]*}")
set -- env -i HOME="$base/remote" USER=me SHELL="$shell" PATH="$path" TERM="$TERM" LC_ALL=C.UTF-8 \
    XDG_RUNTIME_DIR="$base/run"
if [ -n "$command" ]; then
    exec "$@" "$shell" -c "$command"
fi
exec "$@" "$shell" -l
"#;

pub(super) const ON: (&str, &str) = (ENV_SCOPES_REMOTE, "1");

pub(super) fn home() -> Home {
    let home = Home::new(&[("bin/ssh", SSH), ("run/x", ""), ("old/x", "")]);
    let base = home.path();
    fs::set_permissions(base.join("bin/ssh"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(base.join("run/x")).unwrap();
    // The files of the system may change it.
    let path = format!("export PATH='{}/bin:{}'\n", base.display(), std::env::var("PATH").unwrap());
    fs::create_dir(base.join("remote")).unwrap();
    for (name, contents) in [
        (".bash_profile", "FROM=profile; . ~/.bashrc\n"),
        (".bashrc", "FROM=$FROM,bashrc; PS1='mine> '\n"),
        (".zshenv", "FROM=zshenv\n"),
        (".zshrc", "FROM=$FROM,zshrc; PS1='mine> '\n"),
        (".profile", "PS1='plain> '\n"),
    ] {
        fs::write(base.join("remote").join(name), format!("{path}{contents}")).unwrap();
    }
    home
}

/// Connections since the last time, as the host and whether there was a command.
fn connections(home: &Home) -> Vec<(String, bool)> {
    let log = home.path().join("log");
    let text = fs::read_to_string(&log).unwrap_or_default();
    let _ = fs::remove_file(log);
    let line = |line: &str| {
        let (host, size) = line.split_once(' ').unwrap();
        let size: usize = size.parse().unwrap();
        assert!(size < 32_000, "{line}");
        (host.to_owned(), size > 0)
    };
    text.lines().map(line).collect()
}

fn connection(host: &str, has_command: bool) -> (String, bool) {
    (host.to_owned(), has_command)
}

fn is_clean(home: &Home) -> bool {
    fs::read_dir(home.path().join("run")).unwrap().next().is_none()
}

#[test]
fn integration_on_other_hosts() {
    for_all_shells(|shell, _| {
        let home = home();
        let env = [ON, (ENV_PROMPT, "managed"), (ENV_PROMPT_SYMBOL, "ä>")];
        let Some(mut session) = start(shell, &home, &env) else { return };
        for (first, second) in [("bash", "zsh"), ("zsh", "bash"), ("bash", "bash")] {
            let what = format!("{shell}, {first}, {second}");
            let outer = enter(&mut session, &format!("ssh {first}1"));
            assert_eq!(outer.is_connected, Some(true), "{what}");
            assert!(is_clean(&home), "{what}");
            let from = |shell| if shell == "bash" { "profile,bashrc" } else { "zshenv,zshrc" };
            let block = run(&mut session, "echo $0 $FROM; false");
            assert_eq!(output(&session, &block), format!("-{first} {}", from(first)), "{what}");
            assert_eq!((block.scope, block.exit_code), (outer.id, Some(1)), "{what}");
            assert!(session.screen().iter().any(|line| line.starts_with("ä> echo")), "{what}");
            let block = run(&mut session, "env");
            let env = output(&session, &block);
            for name in ["CLARITTY_SI_", "ZDOTDIR", "HISTFILE", "ENV=", "H4sI"] {
                assert!(!env.lines().any(|line| line.contains(name)), "{what}: {name}\n{env}");
            }

            // It goes on from there.
            let inner = enter(&mut session, &format!("ssh me@{second}2"));
            assert_eq!(inner.parent, Some(outer.id), "{what}");
            assert!(is_clean(&home), "{what}");
            let block = run(&mut session, "echo $0 $FROM");
            assert_eq!(output(&session, &block), format!("-{second} {}", from(second)), "{what}");
            assert_eq!(block.scope, inner.id, "{what}");

            let block = run(&mut session, "exit 5");
            assert_eq!((block.scope, block.exit_code), (outer.id, Some(5)), "{what}");
            let block = run(&mut session, "exit 4");
            assert_eq!((block.scope, block.exit_code), (ScopeId::ROOT, Some(4)), "{what}");
            let hosts =
                [connection(&format!("{first}1"), true), connection(&format!("{second}2"), true)];
            assert_eq!(connections(&home), hosts, "{what}");
        }
    });
}

/// The bash in `PATH` and that of the system, which is often another version. They differ in what they
/// make of control characters.
fn bashes() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for path in find_shell("bash").map(PathBuf::from).into_iter().chain(["/bin/bash".into()]) {
        let Ok(path) = path.canonicalize() else { continue };
        let is_recent = std::process::Command::new(&path)
            .args(["-c", "(( BASH_VERSINFO[0] >= 5 ))"])
            .status()
            .is_ok_and(|status| status.success());
        if is_recent && !found.contains(&path) {
            found.push(path);
        }
    }
    found
}

/// Go through what does and does not change the context, and check that only the former gives a row.
/// There are `expected` of them already.
fn check_context_rows(session: &mut Session, expected: &mut usize, what: &str) {
    let check = |session: &Session, expected: usize, after: &str| {
        let term = &session.term;
        let marks = term.row_marks(term.topmost_line(), term.bottommost_line());
        let rows = marks.filter(|(_, mark)| mark.kind == RowKind::Context).count();
        assert_eq!(rows, expected, "{what}: {after}\n{}", session.dump());
    };
    // Every prompt comes with a report of the environment.
    let prompts = |session: &Session| session.dump().matches("133;P;k=e;env=").count();
    let send = |session: &mut Session, input: &str| {
        let before = prompts(session);
        session.send(input);
        session.settle(what, |session| {
            prompts(session) > before && session.term.prompt_input_is_empty() == Some(true)
        });
    };

    check(session, *expected, "first prompt");
    for (command, more) in [("ls", 0), ("cd run", 1), ("ls", 0), ("cd ..", 1)] {
        run(session, command);
        *expected += more;
        check(session, *expected, command);
        for _ in 0..4 {
            send(session, "\r");
            check(session, *expected, "empty line");
        }
        session.send("cd h");
        session.settle(what, |session| session.term.prompt_input_is_empty() == Some(false));
        // Fish stays at the same prompt.
        session.send("\x03");
        session.settle(what, |session| session.term.prompt_input_is_empty() == Some(true));
        check(session, *expected, "Ctrl+C");
        send(session, "\r");
        check(session, *expected, "empty line after Ctrl+C");
        run(session, "no-such-command-here");
        check(session, *expected, "failure");
        send(session, "\r");
        check(session, *expected, "empty line after a failure");
    }
}

#[test]
fn context_rows_for_changes_only() {
    let start = |shell: &str, home: &Home, prompt| {
        start(shell, home, &[ON, (ENV_CONTEXT_ROWS, "1"), (ENV_PROMPT, prompt)])
    };
    let local = |shell: &str, prompt| {
        let home = home();
        let Some(mut session) = start(shell, &home, prompt) else { return };
        check_context_rows(&mut session, &mut 1, &format!("{shell}, {prompt}"));
    };
    let remote = |host: &str, path: Option<&Path>, prompt| {
        let home = home();
        fs::create_dir(home.path().join("remote/run")).unwrap();
        if let Some(path) = path {
            symlink(path, home.path().join("bin/bash")).unwrap();
        }
        let Some(mut session) = start("zsh", &home, prompt) else { return };
        let mut expected = 1;
        for hop in 1..=2 {
            enter(&mut session, &format!("ssh {host}{hop}"));
            expected += 1;
            let what = format!("{host} {path:?}, {prompt}, hop {hop}");
            check_context_rows(&mut session, &mut expected, &what);
        }
    };

    let bashes = bashes();
    std::thread::scope(|scope| {
        let (local, remote) = (&local, &remote);
        for prompt in ["managed", "user"] {
            for path in &bashes {
                scope.spawn(move || local(path.to_str().unwrap(), prompt));
                scope.spawn(move || remote("bash", Some(path), prompt));
            }
            scope.spawn(move || local("zsh", prompt));
            scope.spawn(move || local("fish", prompt));
            scope.spawn(move || remote("zsh", None, prompt));
        }
    });
}

/// Bash marks quoted characters with \1 itself, and some versions trip over one in a comparison. This
/// does not depend on which one is installed.
#[test]
fn bash_script_has_no_internal_characters() {
    let script = include_str!("../../../../../extra/shell-integration/claritty.bash");
    for text in [r"$'\1'", r"$'\01'", r"$'\001'", r"$'\x01'", r"$'\177'", r"$'\x7f'"] {
        assert!(!script.contains(text), "{text}");
    }
}

#[test]
fn hosts_where_sh_is_something_else() {
    let home = home();
    let dash = ["dash", "busybox"].iter().find_map(|name| {
        let path = std::env::var_os("PATH").unwrap();
        std::env::split_paths(&path).map(|dir| dir.join(name)).find(|path| path.is_file())
    });
    let Some(dash) = dash else {
        eprintln!("No dash or busybox, skipping");
        return;
    };
    symlink(dash, home.path().join("old/sh")).unwrap();
    let Some(mut session) = start("bash", &home, &[ON]) else { return };
    for shell in ["bash", "zsh"] {
        let scope = enter(&mut session, &format!("ssh old-{shell}1"));
        let block = run(&mut session, "echo $0");
        assert_eq!((block.scope, output(&session, &block)), (scope.id, format!("-{shell}")));
        assert!(is_clean(&home));
        assert_eq!(run(&mut session, "exit 6").exit_code, Some(6));
    }
}

#[test]
fn hosts_with_another_shell() {
    for_all_shells(|shell, _| {
        let home = home();
        let Some(mut session) = start(shell, &home, &[ON]) else { return };
        session.send("ssh sh1\r");
        session.settle(shell, |session| session.screen().iter().any(|line| line == "plain>"));
        assert_eq!(session.term.current_scope().integration, Integration::Absent, "{shell}");
        let block = run(&mut session, "echo there; exit 3");
        assert_eq!(block.exit_code, Some(3), "{shell}");
        assert!(output(&session, &block).contains("\nthere"), "{shell}");
        assert_eq!(connections(&home), [connection("sh1", true)], "{shell}");
        assert!(is_clean(&home), "{shell}");
    });
}

#[test]
fn hosts_that_refuse() {
    for_all_shells(|shell, _| {
        let home = home();
        let file = home.path().join(".local/state/claritty/remote-refused");
        let message = |host: &str| {
            format!(
                "claritty: {host} did not accept the shell integration, connecting plainly (add it \
                 to scopes.remote_exclude to skip this)\nrouter> bye"
            )
        };
        let twice = |host: &str| [connection(host, true), connection(host, false)];

        let Some(mut session) = start(shell, &home, &[ON]) else { return };
        for host in ["refuse1", "shared1"] {
            let block = run(&mut session, &format!("ssh {host}"));
            let text = output(&session, &block);
            assert!(text.starts_with("% Invalid input: exec sh -c"), "{shell}\n{text}");
            assert!(text.ends_with(&message(host)), "{shell}\n{text}");
            assert_eq!(block.exit_code, Some(3), "{shell}");
            assert!(launched(&session, &block).is_some(), "{shell}");
            assert_eq!(connections(&home), twice(host), "{shell}");

            // Once is enough.
            let block = run(&mut session, &format!("ssh {host}"));
            assert_eq!(output(&session, &block), "router> bye", "{shell}");
            assert_eq!(connections(&home), [connection(host, false)], "{shell}");
        }

        // It worked in some way.
        let block = run(&mut session, "ssh slow1");
        assert_eq!((output(&session, &block), block.exit_code), ("".into(), Some(0)), "{shell}");
        assert_eq!(connections(&home), [connection("slow1", true)], "{shell}");
        // There was no connection.
        let block = run(&mut session, "ssh down1");
        assert_eq!((output(&session, &block), block.exit_code), ("".into(), Some(255)), "{shell}");
        assert_eq!(connections(&home), [connection("down1", true)], "{shell}");

        let hosts = || -> Vec<_> {
            let text = fs::read_to_string(&file).unwrap_or_default();
            text.lines().map(|line| line.split_once(' ').unwrap().1.to_owned()).collect()
        };
        let remembered = ["refuse1", "shared1", "slow1"];
        assert_eq!(hosts(), remembered.map(|host| format!("me@{host}.example.org:22")), "{shell}");
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);

        // On another host this is kept in memory.
        enter(&mut session, "ssh bash1");
        connections(&home);
        run(&mut session, "ssh refuse2");
        assert_eq!(connections(&home), twice("refuse2"), "{shell}");
        run(&mut session, "ssh refuse2");
        assert_eq!(connections(&home), [connection("refuse2", false)], "{shell}");
        run(&mut session, "exit");
        assert_eq!(hosts().len(), 3, "{shell}");
        assert!(!home.path().join("remote/.local").exists(), "{shell}");

        // Other shells know as well, for a while.
        let old = "1000000000 me@refuse3.example.org:22\nx\n";
        let contents = fs::read_to_string(&file).unwrap() + old;
        fs::write(&file, contents).unwrap();
        connections(&home);
        let mut session = start(shell, &home, &[ON]).unwrap();
        run(&mut session, "ssh refuse1");
        assert_eq!(connections(&home), [connection("refuse1", false)], "{shell}");
        run(&mut session, "ssh refuse3");
        assert_eq!(connections(&home), twice("refuse3"), "{shell}");
        assert_eq!(hosts().len(), 4, "{shell}");

        // Unless they are not to.
        fs::remove_file(&file).unwrap();
        let env = [ON, (ENV_SCOPES_REMOTE_REMEMBER, "0")];
        let mut session = start(shell, &home, &env).unwrap();
        run(&mut session, "ssh refuse1");
        assert_eq!(connections(&home), twice("refuse1"), "{shell}");
        assert!(!file.exists(), "{shell}");
    });
}

#[test]
fn hosts_that_are_left_alone() {
    for_all_shells(|shell, _| {
        let home = home();
        let exclude = (ENV_SCOPES_REMOTE_EXCLUDE, "refuse? *.lab.example.org root@refuse-a");
        let Some(mut session) = start(shell, &home, &[ON, exclude]) else { return };
        for (command, reason) in [
            ("ssh refuse1", None),
            ("ssh refuse.lab", None),
            ("ssh root@refuse-a", Some("excluded")),
            ("ssh git@refuse-forge", Some("excluded")),
            ("ssh broken-refuse", Some("config")),
            ("ssh forced-refuse", None),
        ] {
            run(&mut session, command);
            let host = command.rsplit([' ', '@']).next().unwrap();
            assert_eq!(connections(&home), [connection(host, false)], "{shell}: {command}");
            if let Some(reason) = reason {
                let name = if shell == "fish" { "__claritty" } else { "_claritty" };
                let block = run(&mut session, &format!("echo ${name}_remote_reason"));
                assert_eq!(output(&session, &block), reason, "{shell}: {command}");
            }
        }
        run(&mut session, "ssh me@refuse-a");
        assert_eq!(connections(&home).len(), 2, "{shell}");
        // Something else than a plain session.
        run(&mut session, "ssh refuse-b uptime");
        assert_eq!(connections(&home).len(), 1, "{shell}");

        let mut session = start(shell, &home, &[(ENV_SCOPES_REMOTE, "0")]).unwrap();
        run(&mut session, "ssh refuse-c");
        assert_eq!(connections(&home), [connection("refuse-c", false)], "{shell}");
    });
}
