//! Editing files, with a real agent: nothing is ever overwritten that the user did not see.

use std::collections::HashSet;
use std::fs::{self, FileTimes, Permissions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use super::super::agent::{Agent, Error};
use super::super::session::{News, Phase, Session, is_unsaved, local_name};
use super::{HASHES, Host, bytes, shells};

const MAX: u64 = 1 << 20;

/// A file that is open, and what brings changes back.
struct Edit {
    host: Host,
    agent: Option<Agent>,
    session: Session,
    /// The user has to agree to every upload.
    asks: bool,
    news: Vec<News>,
    /// Files a connection that broke may have left.
    leftovers: Vec<(String, Vec<u8>)>,
    is_offline: bool,
}

impl Edit {
    fn new(host: Host, contents: impl AsRef<[u8]>) -> Self {
        let path = host.write("a.txt", contents);
        Self::open(host, &path)
    }

    fn open(host: Host, path: &[u8]) -> Self {
        let mut agent = host.connect();
        let session = open(&host, &mut agent, path).unwrap();
        let (news, leftovers) = (Vec::new(), Vec::new());
        Self { host, agent: Some(agent), session, asks: false, news, leftovers, is_offline: false }
    }

    /// The user saves the copy.
    fn save(&mut self, contents: impl AsRef<[u8]>) {
        self.session.saved(Arc::new(contents.as_ref().to_vec()));
    }

    /// Do one thing over there. Returns whether there was any.
    fn step(&mut self) -> bool {
        let Some(work) = self.session.work() else { return false };
        if self.agent.is_none() && !self.is_offline {
            self.agent = Some(self.host.connect());
        }
        let agent = self.agent.as_mut().filter(|_| !self.is_offline);
        let (outcome, is_good) = work.run(agent.ok_or("no route".into()));
        if !is_good {
            self.agent = None;
            self.leftovers.push((work.token.clone(), work.target()));
        }
        self.news.extend(self.session.finish(work, outcome, self.asks));
        true
    }

    fn run(&mut self) {
        for _ in 0..20 {
            if !self.step() {
                return;
            }
        }
        panic!("no end: {:?}", self.session.phase);
    }

    /// Save, and do everything that is possible without the user.
    fn upload(&mut self, contents: impl AsRef<[u8]>) {
        self.save(contents);
        self.run();
    }

    fn remote(&self) -> Option<Vec<u8>> {
        fs::read(self.host.path("a.txt")).ok()
    }

    fn reason(&self) -> &str {
        match &self.session.phase {
            Phase::Conflict(theirs) => &theirs.reason,
            Phase::InPlace(_, reason) | Phase::Failed(_, reason) | Phase::Pending(_, reason) => {
                reason
            },
            _ => "",
        }
    }

    #[track_caller]
    fn is_clean(&mut self, contents: impl AsRef<[u8]>) {
        assert_eq!(self.session.phase, Phase::Clean);
        assert!(self.remote().as_deref() == Some(contents.as_ref()));
        assert!(self.session.base().unwrap() == contents.as_ref());
        self.has_no_leftovers();
    }

    /// A conflict where the file over there is what somebody else made of it.
    #[track_caller]
    fn is_conflict(&mut self, reason: &str, contents: Option<&[u8]>) {
        assert!(matches!(self.session.phase, Phase::Conflict(_)), "{:?}", self.session.phase);
        assert_eq!(self.reason(), reason);
        assert_eq!(self.remote().as_deref(), contents);
        self.has_no_leftovers();
    }

    #[track_caller]
    fn has_no_leftovers(&mut self) {
        for (token, path) in std::mem::take(&mut self.leftovers) {
            let agent = self.agent.get_or_insert_with(|| self.host.connect());
            agent.discard(&token, &path).unwrap();
        }
        assert!(self.host.leftovers().is_empty(), "{:?}", self.host.leftovers());
    }

    /// Files there are, except for that which is open.
    fn others(&self) -> Vec<(String, Vec<u8>)> {
        let entries = fs::read_dir(self.host.path("")).unwrap().flatten();
        let names = entries.map(|entry| entry.file_name().into_string().unwrap());
        let mut names: Vec<_> = names.filter(|name| name != "a.txt").collect();
        names.sort();
        names
            .into_iter()
            .map(|name| (name.clone(), fs::read(self.host.path(&name)).unwrap()))
            .collect()
    }
}

fn open(host: &Host, agent: &mut Agent, path: &[u8]) -> Result<Session, Error> {
    let directory = host.dir.path().join(format!("local-{}", super::super::agent::random_token()));
    Session::open(agent, path, "me@host", directory, MAX, &mut |_, _| ())
}

/// A host whose agent is killed at some place each time a file is there.
fn fragile(place: &str) -> Host {
    let mut host = Host::new();
    host.hook(place, "if [ -e \"$TMPDIR/break\" ]; then rm \"$TMPDIR/break\"; kill -9 $$; fi");
    host
}

fn break_soon(edit: &Edit) {
    fs::write(edit.host.dir.path().join("tmp/break"), "").unwrap();
}

#[test]
fn unchanged() {
    let mut edit = Edit::new(Host::new(), "old");
    assert_eq!(fs::read(&edit.session.file).unwrap(), b"old");
    assert_eq!(fs::metadata(&edit.session.file).unwrap().mode() & 0o777, 0o600);
    let directory = edit.session.directory();
    assert_eq!(fs::metadata(directory).unwrap().mode() & 0o777, 0o700);
    edit.upload("first");
    edit.is_clean("first");
    edit.upload("second");
    edit.is_clean("second");
    assert!(matches!(&edit.news[..], [News::Uploaded(_), News::Uploaded(_)]));
    // Nothing to do.
    edit.save("second");
    assert!(!edit.step());
}

#[test]
fn changed() {
    let mut edit = Edit::new(Host::new(), "old");
    for theirs in ["THE", "other size"] {
        edit.host.write("a.txt", theirs);
        edit.upload(format!("mine for {theirs}"));
        edit.is_conflict("it was changed", Some(theirs.as_bytes()));
        // Saving again changes nothing about it.
        let mine = format!("mine over {theirs}");
        edit.upload(&mine);
        edit.is_conflict("it was changed", Some(theirs.as_bytes()));
        assert!(edit.session.overwrite());
        edit.run();
        edit.is_clean(&mine);
    }
    edit.upload("mine");
    // Back to how it was here: there is nothing to upload anymore.
    edit.host.write("a.txt", "THEIRS");
    edit.upload("more");
    edit.upload("mine");
    assert_eq!((&edit.session.phase, edit.remote()), (&Phase::Clean, Some(b"THEIRS".to_vec())));
    edit.upload("again");
    edit.is_conflict("it was changed", Some(b"THEIRS"));
}

/// The same size, and the time was put back. All that is left is the contents.
#[test]
fn changed_with_the_old_time() {
    for missing in 0..=HASHES.len() {
        let host = Host::new();
        host.remove_tools(&HASHES[..missing]);
        let mut edit = Edit::new(host, "old");
        let path = edit.host.path("a.txt");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "OLD").unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_times(FileTimes::new().set_modified(modified)).unwrap();
        edit.upload("new");
        // Without any hash `ctime` tells, which nobody can put back.
        edit.is_conflict("it was changed", Some(b"OLD"));
    }
}

/// Only the time or the permissions changed.
#[test]
fn touched() {
    for missing in 0..=HASHES.len() {
        let host = Host::new();
        host.remove_tools(&HASHES[..missing]);
        let mut edit = Edit::new(host, "old");
        fs::set_permissions(edit.host.path("a.txt"), Permissions::from_mode(0o604)).unwrap();
        fs::write(edit.host.path("a.txt"), "old").unwrap();
        edit.upload("new");
        edit.is_clean("new");
        let mode = fs::metadata(edit.host.path("a.txt")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o604);
    }
}

#[test]
fn nothing_to_tell_changes() {
    let host = Host::new();
    host.remove_tools(&HASHES);
    host.remove_tools(&["stat"]);
    let mut edit = Edit::new(host, "old");
    edit.upload("new");
    assert_eq!(edit.reason(), "nothing over there can tell whether the file changed");
    assert_eq!(edit.remote().unwrap(), b"old");
    edit.has_no_leftovers();
}

/// Changes that come after the check, in the last moment before the file is replaced.
#[test]
fn changed_after_the_check() {
    for place in ["commit", "checked", "linked", "window"] {
        for swaps in [true, false] {
            let mut host = Host::new();
            if !swaps {
                host = host.without_swap();
            }
            // Written into the file. See `agent::changed_meanwhile` for one that is replaced.
            host.hook(place, "printf THEIRS > \"$FILES/a.txt\"");
            if swaps && ["linked", "window"].contains(&place) {
                continue;
            }
            let mut edit = Edit::new(host, "old");
            edit.upload("new");
            edit.is_conflict("it was changed", Some(b"THEIRS"));
        }
    }
}

#[test]
fn deleted() {
    let mut edit = Edit::new(Host::new(), "old");
    fs::remove_file(edit.host.path("a.txt")).unwrap();
    edit.upload("new");
    edit.is_conflict("it was deleted", None);
    // Somebody creates it, after the user decided about a file that is not there.
    assert!(edit.session.overwrite());
    edit.host.write("a.txt", "THEIRS");
    edit.run();
    edit.is_conflict("there is a new one", Some(b"THEIRS"));
    fs::remove_file(edit.host.path("a.txt")).unwrap();
    assert!(edit.session.overwrite());
    edit.run();
    edit.is_conflict("it was deleted", None);
    assert!(edit.session.overwrite());
    edit.run();
    edit.is_clean("new");
}

#[test]
fn replaced_by_something_else() {
    let mut edit = Edit::new(Host::new(), "old");
    let path = edit.host.path("a.txt");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    edit.upload("new");
    edit.is_conflict("it is a directory now", None);
    assert!(!edit.session.overwrite());
    assert!(edit.session.save_beside("1"));
    edit.run();
    assert_eq!(fs::read(edit.host.path("a.txt.claritty-1")).unwrap(), b"new");
    assert!(path.is_dir());

    for target in ["b.txt", "gone"] {
        let mut edit = Edit::new(Host::new(), "old");
        let path = edit.host.path("a.txt");
        edit.host.write("b.txt", "old");
        fs::remove_file(&path).unwrap();
        symlink(target, &path).unwrap();
        edit.upload("new");
        assert!(matches!(edit.session.phase, Phase::Conflict(_)), "{target}");
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(fs::read(edit.host.path("b.txt")).unwrap(), b"old");
        edit.has_no_leftovers();
    }
}

#[test]
fn symbolic_links() {
    let host = Host::new();
    host.write("b.txt", "old");
    host.write("c.txt", "old");
    symlink("b.txt", host.path("a.txt")).unwrap();
    let path = bytes(&host.path("a.txt"));
    let mut edit = Edit::open(host, &path);
    edit.upload("new");
    edit.is_clean("new");
    assert!(fs::symlink_metadata(edit.host.path("a.txt")).unwrap().is_symlink());
    assert_eq!(fs::read(edit.host.path("b.txt")).unwrap(), b"new");

    // It leads somewhere else now, to a file with the same contents even.
    edit.host.write("c.txt", "new");
    fs::remove_file(edit.host.path("a.txt")).unwrap();
    symlink("c.txt", edit.host.path("a.txt")).unwrap();
    edit.upload("newer");
    assert!(matches!(edit.session.phase, Phase::Conflict(_)));
    assert_eq!(fs::read(edit.host.path("b.txt")).unwrap(), b"new");
    assert_eq!(fs::read(edit.host.path("c.txt")).unwrap(), b"new");
    assert!(edit.reason().starts_with("it leads to "), "{}", edit.reason());

    // A directory on the way is a link.
    let host = Host::new();
    fs::create_dir(host.path("real")).unwrap();
    symlink("real", host.path("dir")).unwrap();
    let path = host.write("dir/x", "old");
    let mut edit = Edit::open(host, &path);
    edit.upload("new");
    assert_eq!(fs::read(edit.host.path("real/x")).unwrap(), b"new");
    assert!(fs::symlink_metadata(edit.host.path("dir")).unwrap().is_symlink());
    edit.has_no_leftovers();

    let host = Host::new();
    symlink("gone", host.path("a.txt")).unwrap();
    let mut agent = host.connect();
    assert!(open(&host, &mut agent, &bytes(&host.path("a.txt"))).is_err());
}

#[test]
fn hard_links() {
    let host = Host::new();
    host.write("a.txt", "old");
    fs::hard_link(host.path("a.txt"), host.path("b.txt")).unwrap();
    let path = bytes(&host.path("a.txt"));
    let mut edit = Edit::open(host, &path);
    edit.upload("new");
    assert!(matches!(edit.session.phase, Phase::InPlace(..)), "{:?}", edit.session.phase);
    assert_eq!(edit.remote().unwrap(), b"old");
    // It changed while the user was thinking.
    edit.host.write("a.txt", "THEIRS");
    assert!(edit.session.write_in_place());
    edit.run();
    edit.is_conflict("it was changed", Some(b"THEIRS"));
    assert!(edit.session.overwrite());
    edit.run();
    edit.is_clean("new");
    assert_eq!(fs::read(edit.host.path("b.txt")).unwrap(), b"new");
    // The user agreed to that once.
    edit.upload("newer");
    edit.is_clean("newer");
}

#[test]
fn permissions() {
    if fs::metadata("/proc/self").is_ok_and(|metadata| metadata.uid() == 0) {
        println!("skipped, root may do everything");
        return;
    }
    let mode = |edit: &Edit, name: &str, mode| {
        fs::set_permissions(edit.host.path(name), Permissions::from_mode(mode)).unwrap();
    };
    let mut edit = Edit::new(Host::new(), "old");
    mode(&edit, "a.txt", 0o444);
    edit.upload("new");
    assert_eq!(edit.reason(), "the file is not writable");
    assert_eq!(edit.remote().unwrap(), b"old");
    mode(&edit, "a.txt", 0o000);
    edit.upload("newer");
    assert_eq!(edit.reason(), "it cannot be read anymore");
    mode(&edit, "a.txt", 0o644);
    assert_eq!(edit.remote().unwrap(), b"old");
    edit.has_no_leftovers();

    // One that is not writable from the start is not here either.
    mode(&edit, "a.txt", 0o444);
    let path = bytes(&edit.host.path("a.txt"));
    let session = open(&edit.host, edit.agent.as_mut().unwrap(), &path).unwrap();
    assert!(!session.is_writable() && fs::write(&session.file, "x").is_err());

    // The directory is not writable.
    let mut edit = Edit::new(Host::new(), "old");
    mode(&edit, "", 0o555);
    edit.upload("new");
    assert!(matches!(edit.session.phase, Phase::InPlace(..)), "{:?}", edit.session.phase);
    assert_eq!(edit.remote().unwrap(), b"old");
    assert!(edit.session.write_in_place());
    edit.run();
    edit.is_clean("new");
    // Next to it is not possible either.
    edit.host.write("a.txt", "THEIRS");
    edit.upload("newer");
    assert!(edit.session.save_beside("1"));
    edit.run();
    assert_eq!(edit.reason(), "the directory is not writable");
    mode(&edit, "", 0o755);
    assert_eq!(edit.remote().unwrap(), b"THEIRS");
}

#[test]
fn full_disk() {
    let mut host = Host::new();
    host.hook("staging", "ulimit -f 32");
    let mut edit = Edit::new(host, "old");
    edit.upload(super::agent::noise(200_000));
    assert!(edit.reason().starts_with("it could not be written in full"), "{}", edit.reason());
    assert_eq!(edit.remote().unwrap(), b"old");
    edit.has_no_leftovers();
    // Nothing is lost, and it works with what fits.
    assert!(edit.session.mine.is_some());
    edit.upload("small");
    edit.is_clean("small");
}

#[test]
fn too_large() {
    let host = Host::new();
    let path = host.write("a.txt", vec![b'x'; MAX as usize + 1]);
    let mut agent = host.connect();
    let error = open(&host, &mut agent, &path).unwrap_err();
    assert_eq!(error.to_string(), "the file is too large");
    // The connection is fine, and nothing is left here.
    agent.ping().unwrap();
    let left = fs::read_dir(host.dir.path()).unwrap().flatten();
    assert!(
        !left.into_iter().any(|entry| entry.file_name().to_string_lossy().starts_with("local"))
    );
    fs::write(host.path("a.txt"), vec![b'x'; MAX as usize]).unwrap();
    open(&host, &mut agent, &path).unwrap();
}

/// Saved again while an upload is running: they do not mix, and the last one wins.
#[test]
fn saved_twice() {
    let mut edit = Edit::new(Host::new(), "old");
    edit.save("first");
    let work = edit.session.work().unwrap();
    edit.save("second");
    let (outcome, _) = work.run(Ok(edit.agent.as_mut().unwrap()));
    edit.session.finish(work, outcome, false);
    edit.run();
    edit.is_clean("second");

    // While it is being written.
    edit.save("third");
    edit.step();
    let work = edit.session.work().unwrap();
    assert!(work.is_commit());
    edit.save("fourth");
    let (outcome, _) = work.run(Ok(edit.agent.as_mut().unwrap()));
    assert_eq!(edit.remote().unwrap(), b"third");
    edit.session.finish(work, outcome, false);
    edit.run();
    edit.is_clean("fourth");
}

/// Two windows, or two people with Claritty.
#[test]
fn two_sessions() {
    let mut edit = Edit::new(Host::new(), "old");
    let path = bytes(&edit.host.path("a.txt"));
    let mut other = open(&edit.host, edit.agent.as_mut().unwrap(), &path).unwrap();
    edit.upload("first");
    edit.is_clean("first");
    std::mem::swap(&mut edit.session, &mut other);
    edit.upload("second");
    edit.is_conflict("it was changed", Some(b"first"));
}

#[test]
fn saving_beside() {
    let mut edit = Edit::new(Host::new(), "old");
    fs::set_permissions(edit.host.path("a.txt"), Permissions::from_mode(0o640)).unwrap();
    edit.host.write("a.txt.claritty-1", "taken");
    edit.host.write("a.txt.claritty-1-2", "taken as well");
    edit.host.write("a.txt", "THEIRS");
    edit.upload("mine");
    assert!(edit.session.save_beside("1"));
    edit.run();
    assert_eq!(edit.remote().unwrap(), b"THEIRS");
    let expected = [
        ("a.txt.claritty-1", "taken"),
        ("a.txt.claritty-1-2", "taken as well"),
        ("a.txt.claritty-1-3", "mine"),
    ];
    assert_eq!(edit.others(), expected.map(|(name, text)| (name.into(), text.into())));
    let mode = fs::metadata(edit.host.path("a.txt.claritty-1-3")).unwrap().mode();
    assert_eq!(mode & 0o777, 0o640);
    // From now on it is that file.
    edit.upload("more");
    assert_eq!(fs::read(edit.host.path("a.txt.claritty-1-3")).unwrap(), b"more");
    assert_eq!(edit.remote().unwrap(), b"THEIRS");
    edit.has_no_leftovers();
}

#[test]
fn confirmation() {
    let mut edit = Edit::new(Host::new(), "old");
    edit.asks = true;
    edit.upload("new");
    assert!(matches!(edit.session.phase, Phase::Confirm(_)));
    let shown = edit.session.revision;
    // The user agrees to something else than what is there by now.
    edit.upload("newer");
    assert!(!edit.session.confirm(shown));
    assert_eq!(edit.remote().unwrap(), b"old");
    assert!(edit.session.confirm(edit.session.revision));
    // Saved after that: this has to be confirmed as well.
    edit.save("newest");
    edit.run();
    assert_eq!(edit.remote().unwrap(), b"newer");
    assert!(matches!(edit.session.phase, Phase::Confirm(_)));
    edit.session.decline();
    edit.run();
    assert_eq!(edit.remote().unwrap(), b"newer");
    assert!(edit.session.retry());
    edit.run();
    assert!(edit.session.confirm(edit.session.revision));
    // Changed since the question.
    edit.host.write("a.txt", "THEIRS");
    edit.run();
    edit.is_conflict("it was changed", Some(b"THEIRS"));
    // Overwriting is asked about like everything else.
    assert!(edit.session.overwrite());
    edit.run();
    assert_eq!(edit.remote().unwrap(), b"THEIRS");
    assert!(edit.session.confirm(edit.session.revision));
    edit.run();
    edit.is_clean("newest");
}

#[test]
fn connection_lost() {
    // While reading: nothing is opened.
    let mut host = Host::new();
    host.hook("reading", "kill -9 $$");
    let path = host.write("a.txt", "old");
    let mut agent = host.connect();
    assert!(open(&host, &mut agent, &path).unwrap_err().is_broken());

    // While writing, before the file is replaced.
    for place in ["staging", "commit", "checked"] {
        let mut edit = Edit::new(fragile(place), "old");
        break_soon(&edit);
        edit.upload("new");
        assert!(matches!(edit.session.phase, Phase::Pending(..)), "{place}");
        assert_eq!(edit.remote().unwrap(), b"old", "{place}");
        assert!(edit.session.retry_at.is_some());
        assert!(edit.session.retry());
        edit.run();
        edit.is_clean("new");

        // Changed until the connection is back.
        break_soon(&edit);
        edit.upload("newer");
        edit.host.write("a.txt", "THEIRS");
        assert!(edit.session.retry());
        edit.run();
        edit.is_conflict("it was changed", Some(b"THEIRS"));
    }

    // It was replaced, but nobody said so.
    let mut edit = Edit::new(fragile("finished"), "old");
    break_soon(&edit);
    edit.upload("new");
    assert!(matches!(edit.session.phase, Phase::Pending(..)));
    assert_eq!(edit.remote().unwrap(), b"new");
    assert!(edit.session.retry());
    edit.run();
    edit.is_clean("new");
    // The same, and it is saved again before the connection is back.
    break_soon(&edit);
    edit.upload("newer");
    edit.upload("newest");
    edit.is_clean("newest");
    // Or somebody changes it.
    break_soon(&edit);
    edit.upload("last");
    edit.host.write("a.txt", "THEIRS");
    assert!(edit.session.retry());
    edit.run();
    edit.is_conflict("it was changed", Some(b"THEIRS"));
}

/// The connection ends in the middle of the contents, without anything being killed.
#[test]
fn connection_ends_while_sending() {
    use super::super::transport::Transport;
    let host = Host::new();
    let path = host.write("a.txt", "old");
    let mut pipe = host.transport().open("n").unwrap();
    let hello = pipe.read_line(1000).unwrap();
    assert!(hello.starts_with(b"hello"));
    pipe.write(b"stage t same 1000 /x ").unwrap();
    pipe.write(&path).unwrap();
    pipe.write(b"\nonly this").unwrap();
    // Until the answer that it is ready.
    while pipe.read_line(1000).unwrap() != b"ok 0" {}
    assert_eq!(host.leftovers().len(), 1);
    pipe.close_input();
    while pipe.read_line(1000).is_ok() {}
    assert!(host.leftovers().is_empty());
    assert_eq!(fs::read(host.path("a.txt")).unwrap(), b"old");
}

#[test]
fn offline() {
    let mut edit = Edit::new(Host::new(), "old");
    edit.is_offline = true;
    edit.upload("new");
    edit.session.retry();
    edit.run();
    edit.upload("newer");
    // Told once.
    assert_eq!(edit.news, [News::Pending("no route".into())]);
    edit.is_offline = false;
    edit.session.retry();
    edit.run();
    edit.is_clean("newer");
}

#[test]
fn contents() {
    let mut edit = Edit::new(Host::new(), "old");
    for contents in [
        (0..=255).collect(),
        Vec::new(),
        b"no end".to_vec(),
        b"a\r\nb\r\n".to_vec(),
        super::agent::noise(MAX as usize),
    ] {
        edit.upload(&contents);
        edit.is_clean(&contents);
        let path = bytes(&edit.host.path("a.txt"));
        let session = open(&edit.host, edit.agent.as_mut().unwrap(), &path).unwrap();
        assert!(fs::read(&session.file).unwrap() == contents);
    }
}

#[test]
fn names() {
    let name = |path: &[u8]| local_name(path);
    assert_eq!(name(b"/a/b c.txt"), "b c.txt");
    assert_eq!(name(b"/a/.."), "_..");
    assert_eq!(name(b"/a/-x.md"), "_-x.md");
    assert_eq!(name(b"/a/\xff\n.rs"), "__.rs");
    let long = format!("/{}.tar.gz", "x".repeat(250));
    assert!(name(long.as_bytes()).ends_with("xx.tar.gz") && name(long.as_bytes()).len() == 120);

    for name in ["it's $(x)\n.txt", "-rf", "a b"] {
        let host = Host::new();
        let path = host.write(name, "old");
        let mut edit = Edit::open(host, &path);
        edit.upload("new");
        assert_eq!(fs::read(edit.host.path(name)).unwrap(), b"new");
        edit.has_no_leftovers();
    }
}

/// How programs write files, and that each time is a single upload.
#[test]
fn ways_to_save() {
    type Save = fn(&Path);
    let ways: [(&str, Save); 5] = [
        ("into the file", |file| fs::write(file, "saved").unwrap()),
        ("by a rename", |file| {
            let new = file.with_extension("tmp");
            fs::write(&new, "saved").unwrap();
            fs::rename(new, file).unwrap();
        }),
        // Like vim with `backupcopy=no`.
        ("with a backup", |file| {
            let backup = PathBuf::from(format!("{}~", file.display()));
            fs::write(file.with_extension("swp"), "swap").unwrap();
            fs::rename(file, backup).unwrap();
            thread::sleep(std::time::Duration::from_millis(50));
            fs::write(file, "saved").unwrap();
        }),
        ("emptied first", |file| {
            fs::write(file, "").unwrap();
            thread::sleep(std::time::Duration::from_millis(500));
            fs::write(file, "saved").unwrap();
        }),
        ("in pieces", |file| {
            let mut file = fs::File::create(file).unwrap();
            for piece in ["s", "a", "v", "e", "d"] {
                file.write_all(piece.as_bytes()).unwrap();
                thread::sleep(std::time::Duration::from_millis(60));
            }
        }),
    ];
    for (what, save) in ways {
        let mut edit = Edit::new(Host::new(), "old");
        let file = edit.session.file.clone();
        let saving = thread::spawn(move || save(&file));
        let end = std::time::Instant::now() + std::time::Duration::from_millis(1800);
        let mut states = Vec::new();
        while std::time::Instant::now() < end {
            edit.session.poll();
            edit.run();
            let remote = edit.remote().unwrap();
            if states.last() != Some(&remote) {
                states.push(remote);
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        saving.join().unwrap();
        assert_eq!(states, [b"old".to_vec(), b"saved".to_vec()], "{what}");
        assert_eq!(edit.news.len(), 1, "{what}: {:?}", edit.news);
        assert!(!is_unsaved(edit.session.directory()), "{what}");
    }
}

/// Everything that can happen, in any order.
///
/// After each step, what somebody else wrote last is still there, unless the user saw it: it was what
/// was opened, or a conflict was shown and the user chose to overwrite it.
#[test]
fn random_histories() {
    let count: u64 = std::env::var("CLARITTY_TEST_HISTORIES").map_or(24, |n| n.parse().unwrap());
    let shells = shells();
    for seed in 1..=count {
        let (name, path) = &shells[seed as usize % shells.len()];
        let mut host = Host::with_shell(name, path);
        // Somebody writes while the agent is at work.
        let theirs = "if [ -e \"$TMPDIR/PLACE\" ]; then mv \"$TMPDIR/PLACE\" \"$FILES/x\"; cat < \"$FILES/x\" > \"$FILES/a.txt\"; cat < \"$FILES/x\" >> \"$TMPDIR/log\"; rm \"$FILES/x\"; fi";
        let kill =
            "if [ -e \"$TMPDIR/kill-PLACE\" ]; then rm \"$TMPDIR/kill-PLACE\"; kill -9 $$; fi";
        let places = ["commit", "checked", "linked", "window", "finished", "staging"];
        for place in places {
            host.hook(place, &kill.replace("PLACE", place));
            if !matches!(place, "finished" | "staging") {
                host.hook(place, &theirs.replace("PLACE", place));
            }
        }
        if seed % 3 == 0 {
            host = host.without_swap();
        }
        host.remove_tools(&HASHES[..(seed as usize / 2) % (HASHES.len() + 1)]);
        random_history(seed, name, host);
    }
}

fn random_history(seed: u64, name: &str, host: Host) {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut random = |count: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % count
    };
    let tmp = host.dir.path().join("tmp");
    let mut edit = Edit::new(host, "R0");
    edit.asks = seed.is_multiple_of(4);
    // What others wrote last, `None` for a deleted file, and what of it the user knows.
    let mut last: Option<String> = Some("R0".into());
    let mut known: HashSet<Option<String>> = HashSet::from([last.clone()]);
    let mut log = Vec::new();
    let mut logged = 0;
    for step in 0..60 {
        let what = match random(13) {
            0 | 1 => {
                edit.save(format!("M{step}"));
                "save"
            },
            2 => {
                last = Some(format!("R{step}"));
                edit.host.write("a.txt", format!("R{step}"));
                "theirs"
            },
            3 => {
                // By a rename.
                last = Some(format!("R{step}"));
                edit.host.write("y", format!("R{step}"));
                fs::rename(edit.host.path("y"), edit.host.path("a.txt")).unwrap();
                "theirs, replaced"
            },
            4 if random(3) == 0 => {
                last = None;
                let _ = fs::remove_file(edit.host.path("a.txt"));
                "deleted"
            },
            5 => {
                let place = ["commit", "checked", "linked", "window"][random(4)];
                fs::write(tmp.join(place), format!("R{step}")).unwrap();
                "theirs soon"
            },
            6 => {
                let place = ["staging", "commit", "checked", "finished"][random(4)];
                fs::write(tmp.join(format!("kill-{place}")), "").unwrap();
                "break soon"
            },
            7 => {
                edit.is_offline = !edit.is_offline;
                "offline or online"
            },
            8 => {
                let theirs = match &edit.session.phase {
                    Phase::Conflict(theirs) => theirs.contents.clone(),
                    _ => None,
                };
                let is_conflict = matches!(edit.session.phase, Phase::Conflict(_));
                if edit.session.overwrite() {
                    assert!(is_conflict);
                    let theirs = theirs.map(|text| String::from_utf8(text.to_vec()).unwrap());
                    known.insert(theirs);
                }
                "overwrite"
            },
            9 => {
                edit.session.save_beside(&step.to_string());
                "beside"
            },
            10 => {
                if random(4) == 0 {
                    edit.session.decline();
                } else {
                    edit.session.confirm(edit.session.revision);
                }
                "confirm"
            },
            11 => {
                edit.session.retry();
                "retry"
            },
            _ => "",
        };
        // Sometimes only a part of what there is to do.
        for _ in 0..random(4) {
            edit.step();
        }
        // What the agent made of `theirs soon`, in the order it happened.
        let wrote = fs::read_to_string(tmp.join("log")).unwrap_or_default();
        if wrote.len() > logged {
            let latest = &wrote[wrote.rfind('R').unwrap()..];
            log.push(format!("wrote {}", &wrote[logged..]));
            last = Some(latest.into());
            logged = wrote.len();
        }
        let remote = edit.remote().map(|contents| String::from_utf8(contents).unwrap());
        let phase = format!("{:?}", edit.session.phase);
        log.push(format!("{step} {what}: {remote:?} {}", phase.split('(').next().unwrap()));
        let is_mine = remote.as_ref().is_some_and(|contents| contents.starts_with('M'));
        let is_fine = remote == last || is_mine && known.contains(&last);
        assert!(is_fine, "{name}, seed {seed}: {last:?} is lost\n{}", log.join("\n"));
    }
    for place in ["staging", "commit", "checked", "linked", "window", "finished"] {
        let _ = fs::remove_file(tmp.join(format!("kill-{place}")));
        let _ = fs::remove_file(tmp.join(place));
    }
    edit.is_offline = false;
    edit.session.retry();
    edit.run();
    edit.has_no_leftovers();
    // Files next to it only have what was saved here.
    for (name, contents) in edit.others() {
        assert!(contents.starts_with(b"M"), "{name}: {contents:?}");
    }
}
