//! Shells in containers, which only have their prompt to report with.
//!
//! `kubectl` and `docker` are scripts that run what they are told to on this machine, without the
//! environment of the shell around it.

use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::guard::GuardKey;
use claritty_core::BlockState;

use super::scopes::{enter, for_all_shells, output, run, start};
use super::*;
use crate::claritty::remote::route::{Route, foreground_command};
use crate::claritty::remote::tests::ssh::{There, edit};

/// Notes its arguments, and runs what follows `--` or the name of the container.
const EXEC: &str = r#"#!/bin/sh
printf '[%s]\n' "$@" > "$HOME/arguments"
while [ $# -gt 0 ]; do
    case $1 in --) shift; break ;; app) shift; break ;; esac
    shift
done
mkdir -p "$HOME/inside"
cd "$HOME/inside"
exec env -i HOME="$HOME/inside" PATH="$HOME/inside/bin:$PATH" TERM=xterm "$@"
"#;

/// The shells on this machine that can be in a container, as the name to call them by and the program.
fn inner_shells() -> Vec<(&'static str, String, Vec<&'static str>)> {
    let mut shells =
        vec![("bash", find_shell("bash"), vec![]), ("dash", find_shell("dash"), vec![])];
    shells.push(("sh", find_shell("busybox"), vec!["sh"]));
    // It is another shell if it is called like that.
    shells.push(("sh", find_shell("bash"), vec![]));
    shells.into_iter().filter_map(|(name, path, args)| Some((name, path?, args))).collect()
}

fn home(rc: &str, inner: Option<(&str, &str)>) -> Home {
    let home = Home::new(&[(rc, ""), ("bin/kubectl", EXEC), ("bin/docker", EXEC)]);
    for program in ["kubectl", "docker"] {
        let path = home.path().join("bin").join(program);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    if let Some((name, path)) = inner {
        let bin = home.path().join("inside/bin");
        fs::create_dir_all(&bin).unwrap();
        // busybox goes by its name.
        std::os::unix::fs::symlink(path, bin.join(name)).unwrap();
    }
    home
}

/// Type a line at the prompt of the inner shell, with Enter as a key.
fn type_in(session: &mut Session, line: &str) -> Block {
    let last = |session: &Session| session.term.blocks().last_finished().map(|block| block.id);
    let before = last(session);
    session.send(line);
    session.settle(line, |_| true);
    session.term.guard_key(GuardKey::Enter);
    session.send("\r");
    session.settle(line, |session| {
        last(session) != before && session.term.prompt_input_is_empty() == Some(true)
    });
    session.term.blocks().last_finished().unwrap().clone()
}

const ON: [(&str, &str); 1] = [(ENV_SCOPES_CONTAINERS, "1")];

#[test]
fn commands_in_containers() {
    for (name, path, _) in inner_shells() {
        for_all_shells(|shell, rc| {
            let what = format!("{name} ({path}) from {shell}");
            let home = home(rc, Some((name, &path)));
            let Some(mut session) = start(shell, &home, &ON) else { return };
            let scope = enter(&mut session, &format!("kubectl exec -it web-0 -c app2 -- {name}"));
            assert_eq!(scope.target.pod.as_deref(), Some("web-0"), "{what}");
            let host = claritty_store::local_hostname().unwrap();
            let screen = session.screen().join("\n");
            assert!(screen.contains(&format!("{host}/app2:")), "{what}\n{screen}");

            let inside = fs::canonicalize(home.path().join("inside")).unwrap();
            let odd = "a %41;b";
            fs::create_dir(inside.join(odd)).unwrap();
            let block = type_in(&mut session, "echo one; echo two; (exit 3)");
            assert_eq!(block.command.as_deref(), Some("echo one; echo two; (exit 3)"), "{what}");
            assert_eq!(block.exit_code, Some(3), "{what}");
            assert_eq!(output(&session, &block), "one\ntwo", "{what}");
            assert_eq!((block.scope, block.host.as_deref()), (scope.id, Some(&*host)), "{what}");
            assert_eq!(block.cwd.as_deref(), Some(&*inside), "{what}");

            type_in(&mut session, &format!("cd '{odd}'"));
            let block = type_in(&mut session, "true");
            assert_eq!(block.cwd.as_deref(), Some(&*inside.join(odd)), "{what}");
            assert_eq!(block.exit_code, Some(0), "{what}");

            // Longer than a row.
            type_in(&mut session, "cd /");
            let long = format!("echo {}", "0123456789".repeat(12));
            let block = type_in(&mut session, &long);
            assert_eq!(block.command.as_deref(), Some(&*long), "{what}");

            // Several lines, of which there is no telling what they are.
            session.send("for i in 1 2");
            session.term.guard_key(GuardKey::Enter);
            session.send("\r");
            session.settle(&what, |session| {
                session.term.blocks().active().is_some_and(|b| b.state == BlockState::Prompt)
                    && session.screen().iter().any(|line| line.trim_end() == ">")
            });
            let block = type_in(&mut session, "do echo $i; done");
            assert_eq!(block.command, None, "{what}");
            assert_eq!(output(&session, &block), "1\n2", "{what}");

            let block = run(&mut session, "exit 4");
            assert!(block.command.unwrap().starts_with("kubectl exec"), "{what}");
            assert_eq!(block.exit_code, Some(4), "{what}");
            // The shell around is as it was.
            let block = run(&mut session, "echo back");
            assert_eq!(output(&session, &block), "back", "{what}");
        });
    }
}

#[test]
fn login_shells_in_containers() {
    for (name, path, _) in inner_shells() {
        let home = home(".bashrc", Some((name, &path)));
        let Some(mut session) = start("bash", &home, &ON) else { return };
        // It changes the prompt, and has to be read nevertheless.
        fs::write(home.path().join("inside/.profile"), "PS1='mine> '; export FROM=profile\n")
            .unwrap();
        enter(&mut session, &format!("docker exec -it app {name} -l"));
        let block = type_in(&mut session, "echo $FROM");
        assert_eq!(output(&session, &block), "profile", "{name}");
        // It has a name that is better than that of the host.
        assert!(session.screen().iter().any(|line| line.starts_with("app:")), "{name}");
    }
}

#[test]
fn containers_that_are_left_alone() {
    for_all_shells(|shell, rc| {
        let home = home(rc, None);
        let env = [(ENV_SCOPES_CONTAINERS, "1"), (ENV_SCOPES_CONTAINER_EXCLUDE, "prod-* app")];
        let Some(mut session) = start(shell, &home, &env) else { return };
        let arguments = |session: &mut Session, command: &str| {
            // There is nothing to run, so it ends at once.
            run(session, command);
            fs::read_to_string(home.path().join("arguments")).unwrap()
        };
        for (command, expected) in [
            (
                "kubectl --context prod-a exec -it x -- none/sh",
                "[--context]\n[prod-a]\n[exec]\n[-it]\n[x]\n[--]\n[none/sh]\n",
            ),
            ("docker exec -it app none/sh", "[exec]\n[-it]\n[app]\n[none/sh]\n"),
            // The command stays with the container.
            ("docker run -it other none/sh", "[run]\n[-it]\n[other]\n[none/sh]\n"),
            ("kubectl exec -it x -- none/zsh -l", "[exec]\n[-it]\n[x]\n[--]\n[none/zsh]\n[-l]\n"),
            (
                "kubectl exec -it x -- none/sh -c 'a  b'",
                "[exec]\n[-it]\n[x]\n[--]\n[none/sh]\n[-c]\n[a  b]\n",
            ),
        ] {
            assert_eq!(arguments(&mut session, command), expected, "{shell}: {command}");
        }
        let changed = arguments(&mut session, "kubectl exec -it x -- none/sh -l");
        assert!(
            changed.starts_with("[exec]\n[-it]\n[x]\n[--]\n[none/sh]\n[-c]\n[i=$1"),
            "{changed}"
        );
        assert!(changed.contains("PS1=$p; export PS1 PS2; exec \"$0\" \"$@\"]\n[none/sh]\n["));
        assert!(changed.ends_with("]\n[]\n[-l]\n"), "{shell}: {changed}");
    });
}

/// Every line of the variable is a command that opens a shell, `|`, and what runs a program there.
#[test]
#[ignore = "needs containers, see scripts/test-containers.sh"]
fn real_containers() {
    let containers = std::env::var("CLARITTY_TEST_CONTAINERS").unwrap();
    for line in containers.lines() {
        let (command, outside) = line.split_once('|').unwrap();
        for_all_shells(|shell, rc| {
            let config = "current-context: default\ncontexts:\n- context:\n  name: default\n";
            let home = Home::new(&[(rc, ""), (".kube/config", config)]);
            // The startup files of NixOS would set another PATH, with another `kubectl`.
            let env = [(ENV_SCOPES_CONTAINERS, "1"), ("__NIXOS_SET_ENVIRONMENT_DONE", "1")];
            let Some(mut session) = start(shell, &home, &env) else { return };
            let scope = enter(&mut session, command);
            let what = format!("{command} from {shell}");
            type_in(&mut session, "cd /etc");
            let block = type_in(&mut session, "ls /");
            assert_eq!(block.command.as_deref(), Some("ls /"), "{what}");
            assert_eq!(block.exit_code, Some(0), "{what}");
            assert_eq!(block.cwd.as_deref(), Some(std::path::Path::new("/etc")), "{what}");
            let listed = output(&session, &block);
            assert!(listed.split_whitespace().any(|name| name == "etc"), "{what}: {listed}");
            assert_eq!(block.scope, scope.id, "{what}");
            let block = type_in(&mut session, "(exit 3)");
            assert_eq!(block.exit_code, Some(3), "{what}");

            let route = Route::of(&session.term, &block).unwrap();
            assert!(route.is_open(&session.term), "{what}");
            let running = foreground_command(session.pty.child().id()).unwrap();
            let outside = outside.split_whitespace().map(Into::into).collect();
            edit(&There { route, running, outside: Some(outside) });
            println!("ok    {what}: {}", block.host.unwrap_or_default());
            run(&mut session, "exit");
        });
    }
}
