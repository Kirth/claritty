//! Tests for asking before a risky command runs in production.
//!
//! Keys go through the terminal, like those of a user. The shells are real, so nothing in here may do
//! any harm when it does run: `wipe-it` does not exist, `kubectl` is a script that writes to a log, and
//! `rm` only gets files in the temporary directory of the test.

use alacritty_terminal::term::blocks::Block;
use alacritty_terminal::term::guard::{BannerKind, GuardKey};
use claritty_core::production::Rules;
use claritty_core::{BlockId, BlockState};

use super::remote::{self, ON};
use super::scopes::{self, enter, for_all_shells};
use super::*;

fn rules() -> Arc<Rules> {
    Arc::new(Rules {
        hosts: vec!["*1.example.org".into()],
        kube_contexts: vec!["prod".into()],
        confirm: vec!["wipe-it*".into()],
        ..Default::default()
    })
}

/// Start a shell on this machine, with the hosts of the remote tests.
fn start(shell: &str, home: &Home, env: &[(&str, &str)]) -> Option<Session> {
    let rules = rules();
    let variables = production_env(&rules);
    let mut all: Vec<_> = variables.iter().map(|(key, value)| (&**key, &**value)).collect();
    all.extend([ON, (ENV_PROMPT, "managed"), (ENV_PROMPT_SYMBOL, ">")]);
    all.extend(env);
    let mut session = scopes::start(shell, home, &all)?;
    session.term.set_options(Config { production: rules, ..Default::default() });
    Some(session)
}

/// Press keys. Escape sequences are one key.
fn press(session: &mut Session, keys: &str) {
    for key in keys.split_inclusive(['\r', '\x03']) {
        let (text, last) = match key.char_indices().next_back() {
            Some((at, '\r')) => (&key[..at], Some(GuardKey::Enter)),
            Some((at, '\x03')) => (&key[..at], Some(GuardKey::Clear)),
            _ => (key, None),
        };
        if !text.is_empty() {
            let is_text = !text.contains(|c: char| c.is_control());
            session.term.guard_key(if is_text { GuardKey::Text(text) } else { GuardKey::Other });
            session.send(text);
        }
        if let Some(last) = last
            && !session.term.guard_key(last)
        {
            session.send(&key[text.len()..]);
        }
    }
}

fn banner(session: &Session) -> Option<(BannerKind, &'static str)> {
    session.term.guard_banner().map(|banner| (banner.kind, banner.finding.rule.name()))
}

fn is_running(session: &Session) -> bool {
    session.term.blocks().active().is_none_or(|block| block.state != BlockState::Prompt)
}

fn last(session: &Session) -> Option<BlockId> {
    session.term.blocks().last_finished().map(|block| block.id)
}

/// Press keys that end with Enter, which has to be held because of `rule`.
fn hold(session: &mut Session, keys: &str, rule: &str) {
    let before = last(session);
    press(session, keys);
    session.settle(keys, |session| banner(session).is_some());
    assert_eq!(banner(session), Some((BannerKind::Held, rule)), "{keys:?}");
    assert!(!is_running(session), "{keys:?}\n{}", session.dump());
    assert_eq!(last(session), before, "{keys:?}");
}

fn run(session: &mut Session, command: &str) -> Block {
    runs(session, &format!("{command}\r"));
    session.term.blocks().last_finished().unwrap().clone()
}

/// Press keys that run a command, and return whether it was confirmed and whether nobody asked.
fn runs(session: &mut Session, keys: &str) -> (bool, bool) {
    let before = last(session);
    press(session, keys);
    session.settle(keys, |session| {
        last(session) != before && session.term.prompt_input_is_empty() == Some(true)
    });
    let flags = session.term.blocks().last_finished().unwrap().flags;
    (flags.is_confirmed, flags.is_unguarded)
}

/// Clear the line.
fn cancel(session: &mut Session) {
    press(session, "\x03");
    session.settle("Ctrl+C", |session| {
        banner(session).is_none() && session.term.prompt_input_is_empty() == Some(true)
    });
}

/// Questions since the last time.
fn questions(session: &Session, since: &mut usize) -> usize {
    let count = session.dump().matches("k=guard;n=").count();
    count - mem::replace(since, count)
}

const CONFIRMED: (bool, bool) = (true, false);
const PLAIN: (bool, bool) = (false, false);

/// Everything about a line, in a `shell` that is in production.
fn check_lines(session: &mut Session, dir: &Path, shell: &str, what: &str) {
    let (first, second) = (dir.join("first"), dir.join("second"));
    let (a, b) = (first.display(), second.display());
    let create = |path: &Path| fs::write(path, "").unwrap();
    create(&first);
    create(&second);

    let mut count = 0;
    questions(session, &mut count);
    assert_eq!(runs(session, "true\r"), PLAIN, "{what}");
    assert_eq!(questions(session, &mut count), 1, "{what}");

    // Enter again.
    hold(session, &format!("rm -rf {a}\r"), "rm");
    assert!(first.exists(), "{what}");
    assert_eq!(runs(session, "\r"), CONFIRMED, "{what}");
    assert!(!first.exists(), "{what}");

    // Another key first.
    create(&first);
    hold(session, &format!("rm -rf {a}\r"), "rm");
    press(session, &format!(" {b}"));
    session.settle(what, |session| banner(session).is_none());
    hold(session, "\r", "rm");
    cancel(session);
    assert!(first.exists() && second.exists(), "{what}");
    assert_eq!(runs(session, "true\r"), PLAIN, "{what}");

    // Pasted, with an end of line that does not run it.
    hold(session, &format!("\x1b[200~echo x\nrm -rf {a}\n\x1b[201~\r"), "rm");
    assert!(first.exists(), "{what}");
    assert_eq!(runs(session, "\r"), CONFIRMED, "{what}");
    assert!(!first.exists(), "{what}");

    // Several lines, one after the other.
    create(&first);
    if shell == "fish" {
        // It gets all of them at once.
        press(session, "for x in 1\r");
        session.settle(what, |_| true);
        press(session, &format!("rm -rf {a}\r"));
        session.settle(what, |_| true);
        hold(session, "end\r", "rm");
        assert!(first.exists(), "{what}");
        assert_eq!(runs(session, "\r"), CONFIRMED, "{what}");
    } else {
        press(session, "for x in 1; do\r");
        session.settle(what, |_| true);
        hold(session, &format!("rm -rf {a}\r"), "rm");
        press(session, "\r");
        session.settle(what, |session| banner(session).is_none());
        assert!(first.exists(), "{what}");
        assert_eq!(runs(session, "done\r"), CONFIRMED, "{what}");
    }
    assert!(!first.exists(), "{what}");

    // What reads lines itself is left alone.
    if shell == "bash" {
        questions(session, &mut count);
        press(session, "read -e line\r");
        session.settle(what, is_running);
        assert_eq!(runs(session, "wipe-it\r"), PLAIN, "{what}");
        assert_eq!(questions(session, &mut count), 1, "{what}");
    }
}

#[test]
fn lines_on_other_hosts() {
    for_all_shells(|shell, _| {
        let home = remote::home();
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let mut count = 0;
        for remote in ["bash", "zsh"] {
            let what = format!("{shell}, {remote}");
            assert_eq!(runs(&mut session, "wipe-it\r"), PLAIN, "{what}");
            assert_eq!(questions(&session, &mut count), 0, "{what}");

            // Not in production.
            enter(&mut session, &format!("ssh {remote}2"));
            questions(&session, &mut count);
            assert_eq!(session.term.production(), None, "{what}");
            assert_eq!(runs(&mut session, "wipe-it\r"), PLAIN, "{what}");
            assert_eq!(questions(&session, &mut count), 0, "{what}");

            // From there nobody knows, until the terminal says it.
            enter(&mut session, &format!("ssh {remote}1"));
            assert!(session.term.production().is_some(), "{what}");
            hold(&mut session, "wipe-it\r", "confirm");
            cancel(&mut session);
            run(&mut session, "exit");
            run(&mut session, "exit");

            enter(&mut session, &format!("ssh {remote}1"));
            assert!(session.dump().contains("[1;31m>"), "{what}");
            check_lines(&mut session, &home.path(), remote, &what);
            // Neither the patterns nor anything else gets there.
            let block = run(&mut session, "env | grep PRODUCTION");
            assert_eq!(scopes::output(&session, &block), "CLARITTY_PRODUCTION=1", "{what}");
            run(&mut session, "exit");
            assert_eq!(session.term.production(), None, "{what}");
            questions(&session, &mut count);
        }
    });
}

/// `~/.kube/config` names a context that is production. `kubectl` only writes to a log.
fn kube_home() -> Home {
    let home = remote::home();
    let base = home.path();
    fs::create_dir(base.join(".kube")).unwrap();
    fs::write(base.join(".kube/config"), "current-context: prod\n").unwrap();
    let kubectl = base.join("bin/kubectl");
    let script = format!(
        "#!/bin/sh\ncase $1 in get|delete) echo ran >>'{}' ;; esac\n",
        base.join("log").display()
    );
    fs::write(&kubectl, script).unwrap();
    fs::set_permissions(kubectl, fs::Permissions::from_mode(0o755)).unwrap();
    home
}

#[test]
fn local_context() {
    for_all_shells(|shell, _| {
        let home = kube_home();
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let log = home.path().join("log");
        assert_eq!(session.term.production().as_deref(), Some("prod"), "{shell}");
        assert!(session.dump().contains("[1;31m>"), "{shell}");
        assert_eq!(runs(&mut session, "kubectl get pods\r"), PLAIN, "{shell}");
        fs::remove_file(&log).unwrap();
        hold(&mut session, "kubectl delete pod x\r", "kubectl");
        assert!(!log.exists(), "{shell}");
        assert_eq!(runs(&mut session, "\r"), CONFIRMED, "{shell}");
        assert!(log.exists(), "{shell}");
        // On this machine.
        let file = home.path().join("file");
        assert_eq!(runs(&mut session, &format!("rm -f {}\r", file.display())), PLAIN, "{shell}");
        // What it stands for counts.
        press(&mut session, "alias kd='kubectl delete'\r");
        session.settle(shell, |session| session.term.prompt_input_is_empty() == Some(true));
        hold(&mut session, "kd pod x\r", "kubectl");
    });
}

#[test]
fn editing_modes() {
    let modes: [(&str, &str, &[&str]); 5] = [
        ("bash", "set -o emacs", &["", "\x01"]),
        ("bash", "set -o vi", &["", "\x1b"]),
        ("zsh", "bindkey -e", &["", "\x01"]),
        ("zsh", "bindkey -v", &["", "\x1b"]),
        ("fish", "fish_vi_key_bindings", &["", "\x1b"]),
    ];
    std::thread::scope(|scope| {
        for (shell, mode, keys) in modes {
            scope.spawn(move || {
                let home = kube_home();
                let Some(mut session) = start(shell, &home, &[]) else { return };
                run(&mut session, mode);
                for key in keys {
                    let what = format!("{shell}, {mode}, {key:?}");
                    press(&mut session, "kubectl delete pod x");
                    session.settle(&what, |_| true);
                    if !key.is_empty() {
                        press(&mut session, key);
                        session.settle(&what, |_| true);
                    }
                    hold(&mut session, "\r", "kubectl");
                    assert_eq!(runs(&mut session, "\r"), CONFIRMED, "{what}");
                }
                if mode == "set -o emacs" {
                    press(&mut session, "\x12delete");
                    session.settle("search", |_| true);
                    hold(&mut session, "\r", "kubectl");
                    cancel(&mut session);
                }
                for key in keys {
                    check_forged(&mut session, key, &format!("{shell}, {mode}, {key:?}"));
                }
            });
        }
    });
}

/// Send a question as any program could. There is no answer, as nobody pressed Enter.
fn forge(session: &mut Session, line: &str) {
    let question = format!("\x1b]133;P;k=guard;n=12345;line={line}\x07");
    session.parser.advance(&mut session.term, question.as_bytes());
    assert_eq!(*session.answers.0.lock().unwrap(), "");
}

/// A question from something else gets nothing into a line, and confirms nothing.
fn check_forged(session: &mut Session, key: &str, what: &str) {
    press(session, "kubectl delete pod y");
    session.settle(what, |_| true);
    if !key.is_empty() {
        press(session, key);
        session.settle(what, |_| true);
    }
    let before = session.screen();
    for _ in 0..2 {
        forge(session, "ls");
        forge(session, "kubectl%20delete%20pod%20y");
    }
    session.settle(what, |_| true);
    assert_eq!(session.screen(), before, "{what}");
    assert_eq!(banner(session), None, "{what}");
    hold(session, "\r", "kubectl");
    cancel(session);
}

#[test]
fn without_answers() {
    for_all_shells(|shell, _| {
        let home = kube_home();
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let log = home.path().join("log");
        // The terminal does not answer at all.
        session.term.set_options(Config::default());
        assert_eq!(runs(&mut session, "echo a\r"), PLAIN, "{shell}");
        press(&mut session, "kubectl delete pod x\r");
        session.settle(shell, |session| session.dump().contains("late=held"));
        assert!(!log.exists(), "{shell}");
        runs(&mut session, "\r");
        assert!(log.exists(), "{shell}");
        fs::remove_file(&log).unwrap();

        // The answer gets lost.
        session.term.set_options(Config { production: rules(), ..Default::default() });
        run(&mut session, "echo b");
        session.is_mute = true;
        let late = session.dump().matches("late=held").count();
        hold(&mut session, "kubectl delete pod x\r", "kubectl");
        if shell == "fish" {
            // It drops keys while it waits.
            session.settle(shell, |s| s.dump().matches("late=held").count() > late);
        }
        assert!(!log.exists(), "{shell}");
        assert_eq!(runs(&mut session, "\r"), CONFIRMED, "{shell}");
        // The shell cannot tell that this is to be confirmed.
        assert_eq!(runs(&mut session, "wipe-it\r"), (false, true), "{shell}");
        assert_eq!(banner(&session), Some((BannerKind::Unguarded, "confirm")), "{shell}");
    });
}

#[test]
fn time_to_ask() {
    for_all_shells(|shell, _| {
        let median = |production: &str| {
            let home = remote::home();
            let mut session = start(shell, &home, &[(ENV_PRODUCTION, production)])?;
            let mut times: Vec<_> = (0..20)
                .map(|_| {
                    press(&mut session, "true");
                    session.settle("true", |_| true);
                    let before = last(&session);
                    let started = Instant::now();
                    press(&mut session, "\r");
                    while !is_running(&session) && last(&session) == before {
                        assert!(session.read_for(1000));
                        assert!(started.elapsed() < SETTLE_TIMEOUT, "{shell}");
                    }
                    let elapsed = started.elapsed();
                    session.settle("true", |session| {
                        session.term.prompt_input_is_empty() == Some(true)
                    });
                    elapsed
                })
                .collect();
            times.sort();
            Some(times[times.len() / 2])
        };
        let (Some(without), Some(with)) = (median("0"), median("1")) else { return };
        println!("{shell}: Enter takes {without:?}, and {with:?} with asking");
        assert!(with < Duration::from_millis(100), "{shell}: {with:?}");
    });
}

#[test]
fn production_environment() {
    let env = production_env(&rules());
    assert_eq!(env[ENV_PRODUCTION], "2");
    assert_eq!(env[ENV_PRODUCTION_HOSTS], "*1.example.org");
    let env = production_env(&Rules { hosts: vec!["DB [x]".into()], ..Default::default() });
    assert_eq!((&*env[ENV_PRODUCTION_HOSTS], &*env[ENV_PRODUCTION_CONTEXTS]), ("db??x?", "-"));
    assert_eq!(production_env(&Rules::default())[ENV_PRODUCTION], "0");
}
