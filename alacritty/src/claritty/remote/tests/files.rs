//! Connections and open files together, without a window.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use claritty_core::production::Rules;
use claritty_core::{ScopeKind, ScopeLevel};

use super::super::agent::{DIRECTORY, TYPE};
use super::super::channel::{Channel, Status};
use super::super::files::{
    Choice, Directories, Files, Notice, NoticeKind, Place, Purpose, Settings,
    save_needs_confirmation, split_words, sweep,
};
use super::super::look::{Candidate, Query};
use super::super::route::Route;
use super::super::transport::{Pipe, Program, Transport};
use super::Host;

fn name() -> String {
    claritty_store::local_hostname().unwrap()
}

fn level(host: &str) -> ScopeLevel {
    let target = claritty_core::ScopeTarget {
        user: Some("me".into()),
        host: Some(host.into()),
        ..Default::default()
    };
    ScopeLevel::new(ScopeKind::Ssh, &target)
}

/// A window with a connection to a host.
struct Window {
    files: Files,
    channel: Channel,
    dirs: Directories,
    base: PathBuf,
}

impl Window {
    fn new(host: &Host, rules: Rules) -> Self {
        // The program that opens files notes which.
        let base = host.dir.path().join(format!("window-{}", super::super::agent::random_token()));
        fs::create_dir(&base).unwrap();
        let program = base.join("open");
        fs::write(&program, "#!/bin/sh\necho \"$1\" >> \"${0%/*}/opened\"\n").unwrap();
        fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let dirs = Directories { copies: base.join("copies"), unsaved: base.join("unsaved") };
        let files = Files::new(Some(dirs.clone()));
        files.configure(Settings {
            is_enabled: true,
            idle: Duration::from_secs(60),
            max_size: 1 << 20,
            open: Some(vec![program.to_str().unwrap().into(), "{file}".into()]),
            download_dir: Some(base.join("downloads")),
            rules: Arc::new(rules),
        });
        let channel = files.add_channel(
            Route::to(&name()),
            Box::new(host.transport()),
            Duration::from_secs(60),
        );
        Self { files, channel, dirs, base }
    }

    fn place() -> Place {
        Place {
            label: "me@prod-1".into(),
            user: Some("me".into()),
            host: Some("prod-1".into()),
            own_name: Some(name()),
            chain: vec![level("prod-1")],
            is_uncertain: false,
        }
    }

    /// Open a file, and return the copy.
    fn open(&self, path: &Path) -> PathBuf {
        let before = self.opened().len();
        self.files.get(&self.channel, Self::place(), path.into(), Purpose::Open(None));
        wait_for("the program", || self.opened().get(before).cloned())
    }

    fn opened(&self) -> Vec<PathBuf> {
        let opened = fs::read_to_string(self.base.join("opened")).unwrap_or_default();
        opened.lines().map(Into::into).collect()
    }

    fn notice(&self, is_it: impl Fn(&NoticeKind) -> bool) -> Notice {
        let find = || self.files.notices().into_iter().find(|notice| is_it(&notice.kind));
        wait_for(&format!("a notice, not {:?}", self.files.notices()), find)
    }
}

#[track_caller]
fn wait_for<T>(what: &str, mut find: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if let Some(found) = find() {
            return found;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("waited for {what}");
}

fn wait_for_contents(path: &Path, contents: &str) {
    wait_for(contents, || (fs::read(path).ok()? == contents.as_bytes()).then_some(()));
}

fn is_question(kind: &NoticeKind) -> bool {
    kind.is_question()
}

#[test]
fn editing() {
    let host = Host::new();
    host.write("a.txt", "old\n");
    let path = host.path("a.txt");
    let window = Window::new(&host, Rules::default());
    let copy = window.open(&path);
    assert_eq!(copy.file_name().unwrap(), "a.txt");
    fs::write(&copy, "new\n").unwrap();
    wait_for_contents(&path, "new\n");
    window.notice(|kind| matches!(kind, NoticeKind::Done { .. }));

    // Opened again: it is the same copy, as nothing changed.
    assert_eq!(window.open(&path), copy);

    // A conflict, with each way out.
    fs::write(&path, "theirs\n").unwrap();
    fs::write(&copy, "mine\n").unwrap();
    let notice = window.notice(is_question);
    let NoticeKind::Conflict { reason, can_overwrite: true } = &notice.kind else {
        panic!("{notice:?}")
    };
    assert_eq!((reason.as_str(), notice.name.as_str()), ("it was changed", "a.txt"));
    window.files.choose(&notice, Choice::Diff);
    let notice = wait_for("the diff", || {
        window.files.notices().into_iter().find(|notice| notice.diff.is_some())
    });
    let lines: Vec<_> = notice.diff.as_ref().unwrap().iter().map(|(_, line)| &line[..]).collect();
    assert_eq!(lines[1..], ["-theirs", "+mine"]);
    // Saving again makes it another question, so an answer to the old one does nothing.
    fs::write(&copy, "mine again\n").unwrap();
    let newer = wait_for("a new question", || {
        let notices = window.files.notices().into_iter();
        notices.filter(|other| other.revision != notice.revision).find(|n| n.kind.is_question())
    });
    window.files.choose(&notice, Choice::Overwrite);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(fs::read(&path).unwrap(), b"theirs\n");
    window.files.choose(&newer, Choice::Overwrite);
    wait_for_contents(&path, "mine again\n");

    fs::write(&path, "theirs\n").unwrap();
    // A new copy, as the other is not what is there.
    let other = window.open(&path);
    assert!(other != copy && fs::read(&other).unwrap() == b"theirs\n");
    fs::write(&copy, "beside\n").unwrap();
    window.files.choose(&window.notice(is_question), Choice::Beside);
    let beside = wait_for("the other file", || {
        let entries = fs::read_dir(host.path("")).unwrap().flatten().map(|entry| entry.path());
        let mut entries =
            entries.filter(|path| !path.file_name().unwrap().to_str().unwrap().starts_with('.'));
        entries.find(|path| fs::read(path).unwrap() == b"beside\n")
    });
    assert!(beside.to_str().unwrap().contains("a.txt.claritty-20"), "{beside:?}");
    assert_eq!(fs::read(&path).unwrap(), b"theirs\n");

    // Everything was uploaded, so nothing is kept. Before that the new file has a second name.
    window
        .notice(|kind| matches!(kind, NoticeKind::Done { text } if text.contains(".claritty-20")));
    assert!(host.leftovers().is_empty());
    let Window { files, dirs, .. } = window;
    drop(files);
    assert_eq!(fs::read_dir(&dirs.copies).unwrap().count(), 0);
    assert!(!dirs.unsaved.exists());
}

#[test]
fn production() {
    let host = Host::new();
    host.write("a.txt", "old\n");
    let path = host.path("a.txt");
    let rules = Rules { hosts: vec!["prod-*".into()], ..Default::default() };
    let window = Window::new(&host, rules);
    let copy = window.open(&path);
    fs::write(&copy, "new\nlines\n").unwrap();
    let notice = window.notice(is_question);
    let expected =
        NoticeKind::Confirm { production: "prod-1".into(), changes: "+2 −1 lines".into() };
    assert_eq!(notice.kind, expected);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fs::read(&path).unwrap(), b"old\n");
    window.files.choose(&notice, Choice::Confirm);
    wait_for_contents(&path, "new\nlines\n");
}

#[test]
fn what_is_production() {
    let rules = Rules { hosts: vec!["prod-*".into()], ..Default::default() };
    let ask = |chain: &[ScopeLevel], host, is_uncertain| {
        save_needs_confirmation(&rules, chain, host, is_uncertain)
    };
    let chain = [level("jump-1"), level("prod-1")];
    assert_eq!(ask(&chain, None, false).as_deref(), Some("prod-1"));
    // The file is on the last one.
    assert_eq!(ask(&[level("prod-1"), level("host2")], None, false), None);
    assert_eq!(ask(&chain[..1], Some("host2"), false), None);
    // The address was typed, but the machine calls itself that.
    assert_eq!(ask(&[level("10.0.0.1")], Some("prod-2"), false).as_deref(), Some("prod-2"));
    assert!(ask(&chain[..1], None, true).is_some());
    // Nothing is production.
    assert_eq!(save_needs_confirmation(&Rules::default(), &chain, None, true), None);
}

#[test]
fn what_is_not_uploaded_is_kept() {
    let host = Host::new();
    host.write("a.txt", "old");
    let path = host.path("a.txt");
    let window = Window::new(&host, Rules::default());
    let copy = window.open(&path);
    fs::write(&path, "theirs").unwrap();
    fs::write(&copy, "mine").unwrap();
    window.notice(is_question);
    let dirs = window.dirs.clone();
    drop(window);
    let kept = |dirs: &Directories| {
        let directory = fs::read_dir(&dirs.unsaved).unwrap().next().unwrap().unwrap().path();
        let from = fs::read_to_string(directory.join("from")).unwrap();
        (fs::read(directory.join("a.txt")).unwrap(), from)
    };
    assert_eq!(kept(&dirs), (b"mine".to_vec(), format!("me@prod-1:{}", path.display())));
    assert_eq!(fs::read_dir(&dirs.copies).unwrap().count(), 0);
    assert_eq!(fs::read(&path).unwrap(), b"theirs");

    // Saved right before the end.
    fs::remove_dir_all(&dirs.unsaved).unwrap();
    let window = Window::new(&host, Rules::default());
    let copy = window.open(&path);
    let dirs = window.dirs.clone();
    window.channel.cut();
    fs::write(&copy, "last words").unwrap();
    drop(window);
    let is_there = fs::read(&path).unwrap() == b"last words";
    assert!(is_there || kept(&dirs).0 == b"last words");

    // Of a process that crashed. This one does not exist, and the other is running.
    let copies = |pid: u32, text: &str| {
        let directory = dirs.copies.join(format!("{pid}-x"));
        fs::create_dir_all(directory.join("file")).unwrap();
        fs::write(directory.join("base"), "old").unwrap();
        fs::write(directory.join("origin"), "me@prod-1:/etc/a.txt").unwrap();
        fs::write(directory.join("file/a.txt"), text).unwrap();
    };
    let _ = fs::remove_dir_all(&dirs.unsaved);
    copies(i32::MAX as u32, "crashed");
    copies(i32::MAX as u32 - 1, "old");
    copies(std::process::id(), "running");
    sweep(&dirs);
    assert_eq!(kept(&dirs).0, b"crashed");
    assert_eq!(fs::read_dir(&dirs.unsaved).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&dirs.copies).unwrap().count(), 1);
}

/// The connection breaks, and comes back when it is needed.
#[test]
fn reconnecting() {
    let host = Host::new();
    host.write("a.txt", "old");
    let path = host.path("a.txt");
    let window = Window::new(&host, Rules::default());
    let copy = window.open(&path);
    window.channel.cut();
    fs::write(&copy, "new").unwrap();
    wait_for_contents(&path, "new");
}

#[test]
fn downloads() {
    let host = Host::new();
    host.write("a.txt", "one");
    let window = Window::new(&host, Rules::default());
    let get = |directory: Option<PathBuf>, expected: &Path, name: &str| {
        let purpose = Purpose::Copy(directory);
        window.files.get(&window.channel, Window::place(), host.path(name), purpose);
        window.channel.wait();
        assert_eq!(fs::read(expected).unwrap(), b"one", "{expected:?}");
    };
    let downloads = window.base.join("downloads");
    get(None, &downloads.join("a.txt"), "a.txt");
    fs::write(downloads.join("a.txt"), "changed").unwrap();
    get(None, &downloads.join("a (2).txt"), "a.txt");
    assert_eq!(fs::read(downloads.join("a.txt")).unwrap(), b"changed");
    get(Some(window.base.join("x")), &window.base.join("x/a.txt"), "a.txt");
    // Not a file: it says so, and leaves nothing.
    window.files.get(&window.channel, Window::place(), host.path(""), Purpose::Copy(None));
    window.channel.wait();
    let failed = window.notice(|kind| matches!(kind, NoticeKind::Error { .. }));
    assert_eq!(failed.kind, NoticeKind::Error { text: "not a regular file".into() });
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 2);
}

fn candidate(path: PathBuf) -> Candidate {
    Candidate { path, above: None, broken_links: false, directories: true }
}

#[test]
fn looking() {
    let host = Host::new();
    host.write("a.txt", "12345");
    fs::create_dir_all(host.path("repo/.git")).unwrap();
    fs::create_dir_all(host.path("repo/src/deep")).unwrap();
    host.write("repo/src/x.rs", "x");
    std::os::unix::fs::symlink("gone", host.path("broken")).unwrap();
    let window = Window::new(&host, Rules::default());
    let channel = &window.channel;
    let look = |query: &Query| wait_for("an answer", || channel.look(query, true));

    // Nothing connects without a reason.
    let query = Query(vec![candidate(host.path("none")), candidate(host.path("a.txt"))]);
    assert!(channel.look(&query, false).is_none());
    channel.wait();
    let found = look(&query).unwrap();
    assert_eq!((found.index, found.stat.own.size), (1, 5));
    assert!(matches!(channel.status(), Status::Ready(_)));

    let directory = look(&Query(vec![candidate(host.path("repo"))])).unwrap();
    assert_eq!((directory.stat.own.mode & TYPE, directory.entries), (DIRECTORY, Some(2)));
    let file = Candidate { directories: false, ..candidate(host.path("repo")) };
    assert!(look(&Query(vec![file])).is_none());
    let broken = candidate(host.path("broken"));
    assert!(look(&Query(vec![broken.clone()])).is_none());
    assert!(look(&Query(vec![Candidate { broken_links: true, ..broken }])).is_some());
    let above = Some((host.path("repo/src/deep"), ".git"));
    let in_repository = Candidate { above, ..candidate("src/x.rs".into()) };
    let found = look(&Query(vec![in_repository])).unwrap();
    assert_eq!(found.path, host.path("repo/src/x.rs"));

    // Answers stay until a command ran.
    fs::remove_file(host.path("a.txt")).unwrap();
    assert!(look(&query).is_some());
    channel.refresh(7);
    assert!(look(&query).is_none());
}

#[test]
fn connections_that_fail() {
    /// Counts how often it was tried.
    #[derive(Debug)]
    struct Failing(Arc<AtomicUsize>, &'static str);

    impl Transport for Failing {
        fn open(&self, nonce: &str) -> io::Result<Pipe> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let command = ["sh", "-c", self.1].map(Into::into).into();
            Program { command, ..Default::default() }.open(nonce)
        }
    }

    let host = Host::new();
    let window = Window::new(&host, Rules::default());
    let query = Query(vec![candidate("/".into())]);
    for (script, reason, attempts) in [
        (
            "echo 'me@h: Permission denied (publickey).' >&2; exit 255",
            "permission denied (publickey)",
            1,
        ),
        (
            "echo 'ssh: connect to host h port 22: Connection refused' >&2; exit 255",
            "ssh: connect to host h port 22: Connection refused",
            2,
        ),
        ("echo hello", "the connection was closed", 2),
        // More than startup files print.
        ("yes", "the shell there prints too much", 2),
        ("head -c 1000000 /dev/zero; sleep 9", "invalid data", 2),
        ("echo claritty-agent 1 0 sha256 stat 0 x; sleep 0.1", "the connection was closed", 2),
    ] {
        let count = Arc::new(AtomicUsize::new(0));
        let transport = Box::new(Failing(count.clone(), script));
        let channel = window.files.add_channel(Route::to("x"), transport, Duration::from_secs(9));
        assert_eq!(channel.look(&query, true), None);
        channel.wait();
        assert_eq!(channel.status(), Status::Failed(reason.into()), "{script}");
        // Looking does not try again, but opening a file does.
        assert_eq!(channel.look(&query, true), None);
        channel.wait();
        assert_eq!(count.load(Ordering::Relaxed), attempts, "{script}");
        window.files.get(&channel, Window::place(), "/x".into(), Purpose::Open(None));
        channel.wait();
        assert_eq!(count.load(Ordering::Relaxed), 2 * attempts, "{script}");
    }

    // It works, but is another machine.
    let transport = Box::new(host.transport());
    let channel = window.files.add_channel(Route::to("other"), transport, Duration::from_secs(9));
    assert_eq!(channel.look(&query, true), None);
    channel.wait();
    let Status::Failed(reason) = channel.status() else { panic!() };
    assert!(reason.ends_with("which is another host"), "{reason}");
}

/// The other side can send what it wants: it is an error, and takes neither much memory nor time.
#[test]
fn hostile_answers() {
    let answers = [
        "ok 99999999999999999999",
        "ok 1000000000",
        "ok -1",
        "what",
        "no \\033]0;x\\007",
        "ok 3\\nabc",
    ];
    let window = Window::new(&Host::new(), Rules::default());
    for answer in answers {
        let script = format!(
            "printf 'claritty-agent 1 @NONCE@ sha256 stat 0 x\\n'; while read -r l; do printf '{answer}\\n'; done"
        );
        let command = ["sh", "-c", &script].map(Into::into).into();
        let transport = Box::new(Program { command, ..Default::default() });
        let channel = window.files.add_channel(Route::to("x"), transport, Duration::from_secs(9));
        window.files.get(&channel, Window::place(), "/x".into(), Purpose::Open(None));
        channel.wait();
        let notice = window.notice(|kind| matches!(kind, NoticeKind::Error { .. }));
        let NoticeKind::Error { text } = &notice.kind else { unreachable!() };
        assert!(!text.chars().any(char::is_control), "{answer}: {text:?}");
        window.files.choose(&notice, Choice::Dismiss);
        channel.look(&Query(vec![candidate("/x".into())]), true);
        channel.wait();
    }
    assert!(window.opened().is_empty());
}

#[test]
fn unused_connections_end() {
    let host = Host::new();
    let window = Window::new(&host, Rules::default());
    let idle = Duration::from_millis(300);
    let channel = window.files.add_channel(Route::to(&name()), Box::new(host.transport()), idle);
    let query = Query(vec![candidate(host.path(""))]);
    for _ in 0..2 {
        channel.refresh(super::super::agent::random_token().len() as u64);
        wait_for("an answer", || channel.look(&query, true));
        assert!(matches!(channel.status(), Status::Ready(_)));
        wait_for("the end", || (channel.status() == Status::Idle).then_some(()));
        channel.refresh(0);
    }

    // Those without a shell end as well, except if there is a file open.
    host.write("a.txt", "");
    window.open(&host.path("a.txt"));
    let other = window.files.add_channel(Route::to("x"), Box::new(host.transport()), idle);
    window.files.retain(|_| false);
    other.wait();
    fs::write(&window.opened()[0], "new").unwrap();
    wait_for_contents(&host.path("a.txt"), "new");
    assert!(window.files.has_channels());
}

#[test]
fn commands() {
    let split = |text| split_words(text).map(|words| words.join("|"));
    assert_eq!(split("a 'b c'  \"d\\\" e\" f\\ g ''").as_deref(), Some("a|b c|d\" e|f g|"));
    assert_eq!(split("a 'b"), None);
    assert_eq!(split("  "), None);
}
