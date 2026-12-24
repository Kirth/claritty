//! Checking which paths exist, away from the event loop.
//!
//! A file system can take forever to answer (NFS, automounts, FUSE), so it is only accessed from
//! worker threads. There is one slot for the next lookup: a newer one replaces a waiting older
//! one, whose answer nobody is interested in anymore. Workers start on demand, a few more when
//! others are stuck, and end when they have been idle for a while.

use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::hash::Hash;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::warn;
use parking_lot::{Condvar, Mutex};

use crate::claritty::overlay::OverlayWaker;
use crate::claritty::overlay::links::details::Details;
use crate::claritty::overlay::links::entity::{Anchor, Expect};
use crate::claritty::overlay::links::root::Root;

/// How long an answer is used before it is checked again.
const LIFETIME: Duration = Duration::from_secs(3);

/// Most answers kept.
const MAX_ANSWERS: usize = 256;

/// Most threads, stuck ones included.
const MAX_WORKERS: usize = 4;

/// Threads end after waiting this long for work.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Directory entries counted at most.
const MAX_ENTRIES: usize = 1000;

/// Paths of which the first existing one is wanted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Query {
    /// Directory relative paths start from, without one they are skipped.
    pub base: Option<PathBuf>,
    pub paths: Vec<(String, Expect, Anchor)>,
}

/// An existing path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Absolute path.
    pub path: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File {
        size: u64,
        /// Opening it could run it.
        executable: bool,
    },
    /// Devices, sockets and pipes.
    Special,
    /// A symbolic link that leads nowhere.
    BrokenLink,
    /// On another machine, and nobody asked there.
    Unverified,
}

/// The first path of a query that exists, and its index.
pub type Answer = Option<(usize, Target)>;

/// Number of entries in a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryCount {
    pub count: usize,
    /// There are more than were counted.
    pub more: bool,
}

/// Hands lookups to worker threads and keeps their answers.
#[derive(Default)]
pub struct Resolver {
    shared: Arc<Shared>,
    waker: Option<OverlayWaker>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    work: Condvar,
}

#[derive(Default)]
struct State {
    answers: HashMap<Query, (Instant, Answer)>,
    next_query: Option<Query>,
    running: Vec<Query>,

    /// Directories found by walking up from others.
    roots: HashMap<(Root, PathBuf), (Instant, Option<PathBuf>)>,

    /// Directory whose entries were counted last, or are about to be.
    counted: Option<(PathBuf, Option<EntryCount>)>,
    next_count: Option<PathBuf>,

    /// Details for hover cards, `None` for a path that is gone.
    details: HashMap<PathBuf, (Instant, Option<Details>)>,
    next_details: Option<(PathBuf, Instant)>,
    running_details: Vec<PathBuf>,

    workers: usize,
    idle: usize,
    closed: bool,
}

enum Job {
    Find(Query),
    Count(PathBuf),
    Details(PathBuf, Instant),
}

impl Resolver {
    pub fn attach(&mut self, waker: &OverlayWaker) {
        self.waker = Some(waker.clone());
    }

    /// The answer to a query, `None` while it is not known.
    ///
    /// The overlay is woken up when it is. Old answers are returned while they are checked again.
    pub fn find(&self, query: &Query) -> Option<Answer> {
        let mut state = self.shared.state.lock();
        let known = state.answers.get(query);
        let fresh = known.is_some_and(|(since, _)| since.elapsed() < LIFETIME);
        let answer = known.map(|(_, answer)| answer.clone());

        if !fresh && !state.running.contains(query) && state.next_query.as_ref() != Some(query) {
            state.next_query = Some(query.clone());
            self.start_work(&mut state);
        }
        answer
    }

    /// Forget about a lookup that no worker started yet.
    pub fn cancel(&self) {
        let mut state = self.shared.state.lock();
        state.next_query = None;
        state.next_details = None;
    }

    /// Details of an existing path, `None` while they are not known.
    ///
    /// They are needed from `due` on. Arriving before that, they do not wake up the overlay. Old
    /// ones are returned while they are read again.
    pub fn details(&self, path: &Path, due: Instant) -> Option<Details> {
        let mut state = self.shared.state.lock();
        let known = state.details.get(path);
        let fresh = known.is_some_and(|(since, _)| since.elapsed() < LIFETIME);
        let details = known.and_then(|(_, details)| details.clone());

        let waiting = state.next_details.as_ref().is_some_and(|(next, _)| next == path);
        if !fresh && !waiting && !state.running_details.iter().any(|running| running == path) {
            state.next_details = Some((path.into(), due));
            self.start_work(&mut state);
        }
        details
    }

    /// Start counting the entries of a directory.
    pub fn count_entries(&self, directory: &Path) {
        let mut state = self.shared.state.lock();
        state.counted = Some((directory.into(), None));
        state.next_count = Some(directory.into());
        self.start_work(&mut state);
    }

    /// Number of entries, once counted.
    pub fn entries(&self, directory: &Path) -> Option<EntryCount> {
        let state = self.shared.state.lock();
        state.counted.as_ref().filter(|(path, _)| path == directory)?.1
    }

    fn start_work(&self, state: &mut State) {
        if state.idle > 0 || state.workers >= MAX_WORKERS {
            self.shared.work.notify_one();
            return;
        }

        let (shared, waker) = (self.shared.clone(), self.waker.clone());
        let worker = thread::Builder::new().name("claritty links".into());
        match worker.spawn(move || shared.work(waker)) {
            Ok(_) => state.workers += 1,
            Err(err) => warn!("Unable to start a thread to look up paths: {err}"),
        }
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        self.shared.state.lock().closed = true;
        self.shared.work.notify_all();
    }
}

impl Shared {
    fn work(&self, waker: Option<OverlayWaker>) {
        let home = home::home_dir();
        while let Some(job) = self.next_job() {
            // Without holding the lock.
            let changed = match job {
                Job::Find(query) => {
                    let answer =
                        find(&query, home.as_deref(), &|root, start| self.root(root, start));
                    self.state.lock().store(query, answer)
                },
                Job::Count(directory) => {
                    let count = count_entries(&directory);
                    match &mut self.state.lock().counted {
                        Some((path, counted)) if *path == directory => {
                            *counted = count;
                            true
                        },
                        _ => false,
                    }
                },
                Job::Details(path, due) => {
                    let details = Details::read(&path);
                    let mut state = self.state.lock();
                    let changed = state.store_details(path, details);
                    // Checked with the lock held: a frame before `due` finds them.
                    changed && Instant::now() >= due
                },
            };
            if changed && let Some(waker) = &waker {
                waker.wake();
            }
        }
    }

    /// Walk up from a directory, unless that was done a moment ago. Used by workers.
    fn root(&self, root: Root, start: PathBuf) -> Option<PathBuf> {
        let key = (root, start);
        if let Some((since, found)) = self.state.lock().roots.get(&key)
            && since.elapsed() < LIFETIME
        {
            return found.clone();
        }
        let found = root.find(&key.1);
        remember(&mut self.state.lock().roots, key, found.clone());
        found
    }

    /// Wait for something to do, `None` when the thread should end.
    fn next_job(&self) -> Option<Job> {
        let mut state = self.state.lock();
        let mut waited = false;
        loop {
            if !state.closed {
                if let Some(query) = state.next_query.take() {
                    state.running.push(query.clone());
                    return Some(Job::Find(query));
                }
                if let Some(directory) = state.next_count.take() {
                    return Some(Job::Count(directory));
                }
                if let Some((path, due)) = state.next_details.take() {
                    state.running_details.push(path.clone());
                    return Some(Job::Details(path, due));
                }
            }
            if state.closed || waited {
                state.workers -= 1;
                return None;
            }

            state.idle += 1;
            waited = self.work.wait_for(&mut state, IDLE_TIMEOUT).timed_out();
            state.idle -= 1;
        }
    }
}

impl State {
    /// Keep an answer, returns whether it is news.
    fn store(&mut self, query: Query, answer: Answer) -> bool {
        self.running.retain(|running| *running != query);

        remember(&mut self.answers, query, answer)
    }

    fn store_details(&mut self, path: PathBuf, details: Option<Details>) -> bool {
        self.running_details.retain(|running| *running != path);
        remember(&mut self.details, path, details)
    }
}

/// Add to a bounded cache, returns whether the value is news.
fn remember<K: Clone + Eq + Hash, V: Clone + PartialEq>(
    cache: &mut HashMap<K, (Instant, V)>,
    key: K,
    value: V,
) -> bool {
    if cache.len() >= MAX_ANSWERS && !cache.contains_key(&key) {
        let oldest = cache.iter().min_by_key(|(_, (since, _))| *since);
        if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
            cache.remove(&oldest);
        }
    }

    let previous = cache.insert(key, (Instant::now(), value.clone()));
    previous.is_none_or(|(_, previous)| previous != value)
}

/// Find the first path that exists.
fn find(
    query: &Query,
    home: Option<&Path>,
    find_root: &dyn Fn(Root, PathBuf) -> Option<PathBuf>,
) -> Answer {
    query.paths.iter().enumerate().find_map(|(index, (path, expect, anchor))| {
        let base = query.base.as_deref();
        let path = match anchor {
            Anchor::Directory => absolute(path, base, home)?,
            Anchor::Above(..) if Path::new(path).is_absolute() => path.into(),
            Anchor::Above(root, start) => {
                find_root(*root, absolute(start, base, home)?)?.join(path)
            },
        };
        let (path, kind) = match fs::metadata(&path) {
            Ok(metadata) if *expect == Expect::ListedFile && metadata.is_dir() => return None,
            Ok(metadata) => (simplify(path, &metadata), Kind::new(&metadata)),
            Err(_) if *expect != Expect::Existing => {
                fs::symlink_metadata(&path).ok().filter(Metadata::is_symlink)?;
                (path.components().collect(), Kind::BrokenLink)
            },
            Err(_) => return None,
        };
        Some((index, Target { path: path.into_os_string().into_string().ok()?, kind }))
    })
}

/// Absolute path for one found in output.
pub fn absolute(path: &str, base: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = path.strip_prefix("~/") {
        return Some(home?.join(rest.trim_start_matches('/')));
    }
    let path = Path::new(path);
    if path.is_absolute() {
        return Some(path.into());
    }
    base.filter(|base| base.is_absolute()).map(|base| base.join(path))
}

/// Remove `.`, repeated slashes and, unless a symbolic link gives them another meaning, `..`.
fn simplify(path: PathBuf, metadata: &Metadata) -> PathBuf {
    // `components` takes care of everything else.
    let plain: PathBuf = path.components().collect();
    if !plain.components().any(|component| component == Component::ParentDir) {
        return plain;
    }

    let mut simple = PathBuf::new();
    for component in plain.components() {
        match component {
            Component::ParentDir => {
                simple.pop();
            },
            component => simple.push(component),
        }
    }
    let same = fs::metadata(&simple).is_ok_and(|other| same_file(metadata, &other));
    if same { simple } else { plain }
}

#[cfg(unix)]
pub fn same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(not(unix))]
pub fn same_file(_: &Metadata, _: &Metadata) -> bool {
    // Windows resolves `..` like this itself.
    true
}

impl Kind {
    fn new(metadata: &Metadata) -> Self {
        if metadata.is_dir() {
            Self::Directory
        } else if metadata.is_file() {
            Self::File { size: metadata.len(), executable: is_executable(metadata) }
        } else {
            Self::Special
        }
    }
}

#[cfg(unix)]
fn is_executable(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &Metadata) -> bool {
    false
}

/// Count the entries of a directory, giving up at some point.
pub fn count_entries(directory: &Path) -> Option<EntryCount> {
    let count = fs::read_dir(directory).ok()?.take(MAX_ENTRIES + 1).count();
    Some(EntryCount { count: count.min(MAX_ENTRIES), more: count > MAX_ENTRIES })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(base: Option<&Path>, paths: &[&str]) -> Query {
        Query {
            base: base.map(Into::into),
            paths: paths
                .iter()
                .map(|path| (path.to_string(), Expect::Existing, Anchor::Directory))
                .collect(),
        }
    }

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src/bin")).unwrap();
        fs::write(dir.path().join("src/a b.rs"), "12345").unwrap();
        dir
    }

    #[test]
    fn finds_first_existing() {
        let dir = tree();
        let base = Some(dir.path());
        let root = dir.path().to_str().unwrap();
        let find = |base, paths: &[&str]| find(&query(base, paths), base, &|_, _| None);

        let (index, target) = find(base, &["gone", "./src//a b.rs", "src"]).unwrap();
        assert_eq!((index, target.path), (1, format!("{root}/src/a b.rs")));
        assert_eq!(target.kind, Kind::File { size: 5, executable: false });

        let (_, target) = find(base, &["src/"]).unwrap();
        assert_eq!((target.path, target.kind), (format!("{root}/src"), Kind::Directory));
        assert_eq!(
            find(base, &["src/bin/../a b.rs"]).unwrap().1.path,
            format!("{root}/src/a b.rs")
        );
        assert_eq!(find(base, &["~/src"]).unwrap().1.path, format!("{root}/src"));

        assert_eq!(find(base, &["src/a b.rs/", "nothing"]), None);
        assert_eq!(find(None, &["src", "~/src"]), None);
        assert_eq!(find(Some(Path::new("relative")), &["src"]), None);
        assert!(find(None, &[root]).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn expectations() {
        let dir = tree();
        std::os::unix::fs::symlink("gone", dir.path().join("broken")).unwrap();
        let find = |path: &str, expect| {
            let paths = vec![(path.to_owned(), expect, Anchor::Directory)];
            let query = Query { base: Some(dir.path().into()), paths };
            let answer = find(&query, None, &|_, _| None);
            answer.map(|(_, target)| target.kind)
        };
        assert_eq!(find("src", Expect::Listed), Some(Kind::Directory));
        assert_eq!(find("src", Expect::ListedFile), None);
        assert_eq!(find("broken", Expect::Existing), None);
        assert_eq!(find("./broken", Expect::Listed), Some(Kind::BrokenLink));
        assert_eq!(find("./broken", Expect::ListedFile), Some(Kind::BrokenLink));
        assert_eq!(find("gone", Expect::Listed), None);
    }

    #[test]
    fn anchors() {
        let dir = tree();
        let start = dir.path().join("src/bin");
        let find = |path: &str, anchor: &Anchor| {
            let paths = vec![(path.to_owned(), Expect::Existing, anchor.clone())];
            let answer = find(&Query { base: Some(start.clone()), paths }, None, &|_, start| {
                start.ends_with("src").then(|| dir.path().to_owned())
            });
            answer.map(|(_, target)| target.path)
        };
        let anchor = |start: &str| Anchor::Above(Root::Repository, start.into());
        let expected = dir.path().join("src/a b.rs").to_str().unwrap().to_owned();
        assert_eq!(find("src/a b.rs", &anchor("/x/src")), Some(expected.clone()));
        assert_eq!(find(&expected, &anchor("/x/src")), Some(expected.clone()));
        // Relative to the directory of the command, and with no root to be found.
        assert_eq!(find("src/a b.rs", &anchor("../../src")), Some(expected));
        assert_eq!(find("src/a b.rs", &anchor(".")), None);
        assert_eq!(find("src/a b.rs", &Anchor::Directory), None);
        // These have no home directory.
        assert_eq!(find("~/src/a b.rs", &anchor("/x/src")), None);
    }

    #[cfg(unix)]
    #[test]
    fn parent_of_symlink_is_kept() {
        let dir = tree();
        std::os::unix::fs::symlink("src/bin", dir.path().join("link")).unwrap();
        // This is src/a b.rs, not a file next to the link.
        let query = query(Some(dir.path()), &["link/../a b.rs"]);
        let (_, target) = find(&query, None, &|_, _| None).unwrap();
        assert!(target.path.ends_with("link/../a b.rs"), "{}", target.path);
    }

    #[test]
    fn counts_are_bounded() {
        let dir = tree();
        let count = |path: &Path| count_entries(path).map(|entries| (entries.count, entries.more));
        assert_eq!(count(&dir.path().join("src")), Some((2, false)));
        assert_eq!(count(&dir.path().join("gone")), None);
        for i in 0..=MAX_ENTRIES {
            fs::write(dir.path().join(format!("src/{i}")), "").unwrap();
        }
        assert_eq!(count(&dir.path().join("src")), Some((MAX_ENTRIES, true)));
    }

    #[test]
    fn answers_arrive_from_worker() {
        let dir = tree();
        let resolver = Resolver::default();
        let wait = |query: &Query| {
            for _ in 0..500 {
                if let Some(answer) = resolver.find(query) {
                    return answer;
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("no answer");
        };

        assert_eq!(resolver.find(&query(Some(dir.path()), &["src"])), None);
        assert!(wait(&query(Some(dir.path()), &["src"])).is_some());
        assert!(wait(&query(Some(dir.path()), &["gone"])).is_none());
        assert!(resolver.shared.state.lock().running.is_empty());
        assert_eq!(resolver.shared.state.lock().workers, 1);
    }

    #[test]
    fn details_arrive_from_worker() {
        let dir = tree();
        let resolver = Resolver::default();
        let wait = |path: &Path| {
            assert_eq!(resolver.details(path, Instant::now()), None);
            for _ in 0..500 {
                if resolver.shared.state.lock().details.contains_key(path) {
                    return resolver.details(path, Instant::now());
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("no answer");
        };
        assert_eq!(wait(&dir.path().join("src")).unwrap().entries.unwrap().count, 2);
        assert_eq!(wait(&dir.path().join("gone")), None);
        let state = resolver.shared.state.lock();
        assert!(state.running_details.is_empty() && state.next_details.is_none());
    }

    #[test]
    fn answers_are_bounded_and_only_news_once() {
        let mut state = State::default();
        for i in 0..MAX_ANSWERS + 10 {
            assert!(state.store(query(None, &[&i.to_string()]), None));
        }
        assert_eq!(state.answers.len(), MAX_ANSWERS);
        assert!(!state.store(query(None, &["200"]), None));
        assert!(!state.answers.contains_key(&query(None, &["0"])));
    }
}
