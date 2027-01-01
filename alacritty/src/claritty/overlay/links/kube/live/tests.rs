//! Tests with a program in place of `kubectl`, which writes down how it was called.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;

use claritty_core::kube::Resource;
use tempfile::TempDir;

use super::*;
use crate::claritty::overlay::links::kube::Session;

const SCRIPT: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$KUBECONFIG|$*" >> "$d/calls"
if read -r line; then echo "input" >> "$d/calls"; fi
case $* in
    *events*) echo '{"items": [{"type": "Warning", "reason": "BackOff", "message": "again"}]}'; exit ;;
esac
[ ! -e "$d/slow" ] || { sleep 30 & echo $! > "$d/child"; wait; }
[ ! -e "$d/broken" ] || { echo 'E0102 noise' >&2; echo 'Unable to connect' >&2; exit 1; }
[ ! -e "$d/gone" ] || { echo 'Error from server (NotFound): pods "web" not found' >&2; exit 1; }
[ ! -e "$d/huge" ] || { head -c 3000000 /dev/zero; exit; }
echo '{"kind": "Pod", "status": {"phase": "Pending"}}'
"#;

struct Fixture {
    dir: TempDir,
    live: Live,
}

impl Fixture {
    fn new() -> Self {
        Self::with(|_| ())
    }

    fn with(change: impl FnOnce(&mut Settings)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("kubectl");
        fs::write(&program, SCRIPT).unwrap();
        fs::set_permissions(&program, Permissions::from_mode(0o755)).unwrap();
        let mut path = dir.path().as_os_str().to_owned();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap());
        let mut settings = Settings {
            path: Some(path),
            home: Some("/home/me".into()),
            kubeconfig: None,
            ..Settings::default()
        };
        change(&mut settings);
        Self { dir, live: Live::with_settings(settings) }
    }

    fn set(&self, name: &str) {
        fs::write(self.dir.path().join(name), "").unwrap();
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        calls.lines().map(Into::into).collect()
    }

    /// Wait for an answer that stays the same.
    fn wait(&mut self, subject: &Subject, since: Instant) -> Answer {
        for _ in 0..1000 {
            let answer = self.live.look(subject, None, since);
            let is_done = match &answer {
                Answer::Loading => false,
                Answer::Found { events, .. } => events.is_some(),
                _ => true,
            };
            if is_done {
                return answer;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer: {:?}", self.calls());
    }
}

fn subject(kind: &str, name: &str) -> Subject {
    Subject {
        resource: Resource::new(kind, name, Namespace::Context).unwrap(),
        row: Arc::default(),
        session: Arc::new(Session {
            program: "kubectl".into(),
            sudo: false,
            is_inside: false,
            context: Some("dev".into()),
            namespace: Some("shop".into()),
            config: Config::Default,
            home: None,
        }),
        origin: None,
    }
}

fn with_session(change: impl FnOnce(&mut Session)) -> Subject {
    let mut subject = subject("pod", "web");
    change(Arc::make_mut(&mut subject.session));
    subject
}

#[test]
fn asks_once_for_a_while() {
    let mut fixture = Fixture::new();
    let web = subject("pod", "web");
    assert!(fixture.calls().is_empty());
    let Answer::Found { facts, events } = fixture.wait(&web, Instant::now()) else { panic!() };
    assert_eq!(facts.status.as_deref(), Some("Pending"));
    assert_eq!(events.unwrap(), [("event", "Warning BackOff: again".to_owned())]);
    let options = "--output=json --request-timeout=5s --namespace=shop --context=dev";
    let expected = [
        format!("|get pod web {options}"),
        format!(
            "|get events --field-selector=involvedObject.name=web,involvedObject.kind=Pod {options}"
        ),
    ];
    assert_eq!(fixture.calls(), expected);

    // The pointer comes back.
    fixture.wait(&web, Instant::now());
    assert_eq!(fixture.calls().len(), 2);
    // Another one is another question.
    fixture.wait(&subject("pod", "api"), Instant::now());
    assert_eq!(fixture.calls().len(), 4);
}

#[test]
fn asks_again_later() {
    let mut fixture = Fixture::with(|settings| settings.cache = Duration::from_millis(50));
    let (web, since) = (subject("pod", "web"), Instant::now());
    fixture.wait(&web, since);
    thread::sleep(Duration::from_millis(80));
    // Not while the same card is showing.
    fixture.wait(&web, since);
    assert_eq!(fixture.calls().len(), 2);
    fixture.wait(&web, Instant::now());
    assert!(fixture.calls().len() > 2);
}

#[test]
fn one_call_at_a_time() {
    let mut fixture = Fixture::new();
    fixture.set("slow");
    let since = Instant::now();
    for _ in 0..1000 {
        fixture.live.look(&subject("pod", "web"), None, since);
        if fixture.dir.path().join("child").exists() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fixture.calls().len(), 1);
    fs::remove_file(fixture.dir.path().join("slow")).unwrap();
    // The newer one does not wait for the other, which is ended with all it started.
    fixture.wait(&subject("pod", "api"), since);
    assert!(since.elapsed() < Duration::from_secs(8));
    assert_eq!(fixture.calls().iter().filter(|call| call.contains(" web ")).count(), 1);
    assert_ended(&fixture);
    // Being replaced is not a failure.
    assert!(matches!(fixture.wait(&subject("pod", "web"), since), Answer::Found { .. }));
}

fn assert_ended(fixture: &Fixture) {
    let child = fs::read_to_string(fixture.dir.path().join("child")).unwrap();
    let stat = format!("/proc/{}/stat", child.trim());
    for _ in 0..200 {
        if fs::read_to_string(&stat).map_or(true, |stat| stat.contains(") Z ")) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("still running");
}

#[test]
fn takes_too_long() {
    let mut fixture = Fixture::with(|settings| settings.timeout = Duration::from_millis(300));
    fixture.set("slow");
    let answer = fixture.wait(&subject("pod", "web"), Instant::now());
    assert_eq!(answer, Answer::Unavailable("kubectl took too long".into()));
    assert_ended(&fixture);
}

#[test]
fn leaves_a_broken_context_alone() {
    let mut fixture = Fixture::with(|settings| settings.back_off = Duration::from_millis(400));
    fixture.set("broken");
    let (web, api) = (subject("pod", "web"), subject("pod", "api"));
    let expected = Answer::Unavailable("Unable to connect".into());
    assert_eq!(fixture.wait(&web, Instant::now()), expected);
    // It is only said once, but stays where it was.
    assert_eq!(fixture.wait(&api, Instant::now()), Answer::Nothing);
    assert_eq!(fixture.wait(&web, Instant::now()), expected);
    assert_eq!(fixture.calls().len(), 1);
    // Other contexts are not affected.
    let other = with_session(|session| session.context = Some("other".into()));
    fixture.wait(&other, Instant::now());
    assert_eq!(fixture.calls().len(), 2);

    fs::remove_file(fixture.dir.path().join("broken")).unwrap();
    thread::sleep(Duration::from_millis(450));
    assert!(matches!(fixture.wait(&api, Instant::now()), Answer::Found { .. }));
}

#[test]
fn gone_and_huge() {
    let mut fixture = Fixture::new();
    fixture.set("gone");
    assert_eq!(fixture.wait(&subject("pod", "web"), Instant::now()), Answer::Gone);
    fs::remove_file(fixture.dir.path().join("gone")).unwrap();
    fixture.set("huge");
    let answer = fixture.wait(&subject("pod", "api"), Instant::now());
    assert_eq!(answer, Answer::Unavailable("the answer is too long".into()));
}

#[test]
fn never_asks() {
    let mut fixture = Fixture::new();
    let since = Instant::now();
    let refused = [
        subject("secret", "web"),
        subject("secrets", "web"),
        subject("secret.v1.x", "web"),
        with_session(|session| session.sudo = true),
        with_session(|session| session.is_inside = true),
        with_session(|session| session.context = None),
        with_session(|session| session.context = Some("-x".into())),
        with_session(|session| session.context = Some("a b".into())),
        with_session(|session| session.namespace = Some("--all".into())),
        with_session(|session| session.namespace = None),
        with_session(|session| session.config = Config::Unknown),
        // These could name a program to run.
        with_session(|session| session.config = Config::File("/tmp/config".into())),
        with_session(|session| session.config = Config::File("/home/me/.kube/../x".into())),
        with_session(|session| session.config = Config::Files("/home/me/.kube/a:/tmp/b".into())),
    ];
    for subject in &refused {
        let answer = fixture.live.look(subject, None, since);
        assert!(matches!(answer, Answer::Unavailable(_) | Answer::Nothing), "{subject:?}");
    }
    let mut hostile = subject("pod", "web");
    for name in ["-web", "--raw=/x", "a b", "a;b", "a\n", "$(x)", ""] {
        hostile.resource.name = name.into();
        let answer = fixture.live.look(&hostile, None, since);
        assert!(matches!(answer, Answer::Unavailable(_) | Answer::Nothing), "{name:?}");
    }
    thread::sleep(Duration::from_millis(100));
    assert!(fixture.calls().is_empty());

    // Nothing gets past that by asking in another way.
    let settings = Settings { home: Some("/home/me".into()), ..Settings::default() };
    let mut query = Query::new(&subject("pod", "web"), &settings).unwrap();
    query.kind = "secret".into();
    assert_eq!(query.arguments(), None);
}

#[test]
fn configuration() {
    let config = "/home/me/.kube/a:/home/me/.kube/b";
    let mut fixture = Fixture::new();
    let other = with_session(|session| session.config = Config::Files(config.into()));
    fixture.wait(&other, Instant::now());
    assert!(fixture.calls()[0].starts_with(&format!("{config}|get pod web ")));
    // What this process was given itself is fine as well.
    let mut fixture = Fixture::with(|settings| settings.kubeconfig = Some("/etc/k".into()));
    let other = with_session(|session| session.config = Config::File("/etc/k".into()));
    assert!(matches!(fixture.wait(&other, Instant::now()), Answer::Found { .. }));
}
