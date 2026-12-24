//! A file from another machine that is open in a program here.
//!
//! There is a copy of it in a directory of its own. When that was saved, the new contents go back, if the
//! file over there is still the one that was fetched: see [`Ident`]. Otherwise nothing is written, and
//! the user decides.
//!
//! The rule that everything here follows: **what is written over must have been seen**. New contents
//! only ever replace a file the agent found to be the same as when it was fetched, as this last wrote it,
//! or as it was when the user was shown a conflict and chose to overwrite it. There is no way
//! to skip that test, "overwrite" merely tests for something else. When it is not known whether an
//! upload arrived, because the connection broke, the contents over there tell.
//!
//! This only has the state, and what to do next. [`Work`] does it, in the thread of a connection, and
//! [`Files`](super::files::Files) brings them together.

use std::cell::{Cell, RefCell};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use super::agent::{Agent, Error, How, Ident, Presence, random_token};

/// A file must not change for this long before its contents are taken for complete.
const SETTLED: Duration = Duration::from_millis(200);

/// The same if it is empty now: many programs empty a file before they write it.
const SETTLED_EMPTY: Duration = Duration::from_secs(1);

/// Times to wait before attempts to upload again.
const RETRIES: [u64; 6] = [2, 5, 15, 30, 60, 120];

/// Most attempts to read a file that keeps changing.
const MAX_READS: usize = 3;

/// Most names to try for a file next to another one.
const MAX_NAMES: u32 = 20;

/// Names in the directory of a copy: contents that are the same as over there, and where that is.
pub const BASE: &str = "base";
pub const ORIGIN: &str = "origin";
/// Directory with nothing but the copy, as programs put files next to it.
pub const FILES: &str = "file";

pub type Contents = Arc<Vec<u8>>;

/// An upload the user wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    /// The path as it was opened, or a new one.
    pub path: Vec<u8>,
    /// What must be there.
    expected: Ident,
    how: How,
    /// Contents the user agreed to upload. `None` if there was no need to, or not yet.
    agreed: Option<Contents>,
    /// Contents that may be there as well: those the user was shown in a conflict, and those of an
    /// upload nobody knows the outcome of.
    known: Vec<Contents>,
    /// This is to replace what the user was shown in a conflict.
    is_over_theirs: bool,
    /// Path this is to be saved next to, and how many names were taken already.
    beside: Option<(Vec<u8>, u32)>,
}

/// What somebody else did to the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theirs {
    ident: Ident,
    /// `None` if there is nothing that could be shown.
    pub contents: Option<Contents>,
    pub reason: String,
}

impl Theirs {
    /// Whether there is something that can be overwritten, or nothing at all.
    pub fn is_replaceable(&self) -> bool {
        match self.ident.presence {
            Presence::File => self.contents.is_some() && self.ident.writable,
            Presence::None => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Nothing to upload.
    Clean,
    /// Look whether the file is still the same.
    Checking(Goal),
    /// It is, and the user has to agree first.
    Confirm(Goal),
    Writing(Goal),
    /// It is not, and the user has to decide.
    Conflict(Theirs),
    /// It cannot be replaced, only written into. The user has to agree to that.
    InPlace(Goal, String),
    /// It did not work, and why.
    Failed(Goal, String),
    /// There is no connection.
    Pending(Goal, String),
}

/// Something that is worth telling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// Contents are in the file with this path.
    Uploaded(Vec<u8>),
    Conflict(String),
    Failed(String),
    Pending(String),
}

#[derive(Debug)]
pub struct Session {
    directory: PathBuf,
    /// The copy.
    pub file: PathBuf,
    pub path: Vec<u8>,
    /// What the file over there is like, as of the last time that its contents were `base`.
    known: Ident,
    /// Contents of the copy that are not over there, as far as anybody knows.
    pub mine: Option<Contents>,
    /// Changes with `mine`, so that nobody agrees to something else than what was shown.
    pub revision: u64,
    pub phase: Phase,
    how: How,
    max: u64,

    settle: Settle,
    /// Attempts without a connection, and when to make the next one.
    attempts: usize,
    pub retry_at: Option<Instant>,
}

/// Read a file until it did not change meanwhile. `restart` is called before another attempt.
///
/// `progress` gets the bytes so far and the size.
pub fn fetch(
    agent: &mut Agent,
    path: &[u8],
    max: u64,
    progress: &mut dyn FnMut(u64, u64),
    take: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    restart: &mut dyn FnMut() -> io::Result<()>,
) -> Result<Ident, Error> {
    let mut reads = 0;
    loop {
        let size = Cell::new(0);
        let mut done = 0;
        let (before, after) = agent.read(path, max, &mut |all| size.set(all), &mut |bytes| {
            done += bytes.len() as u64;
            progress(done, size.get());
            take(bytes)
        })?;
        // Without anything that tells there is no reason to try again.
        if before.is_same(&after) || after.key.is_none() && before.path == after.path {
            return Ok(after);
        }
        reads += 1;
        if reads == MAX_READS {
            return Err(Error::Refused("changing".into()));
        }
        restart()?;
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Local(err)
    }
}

fn read_all(agent: &mut Agent, path: &[u8], max: u64) -> Result<(Ident, Contents), Error> {
    let contents = RefCell::new(Vec::new());
    let ident = fetch(
        agent,
        path,
        max,
        &mut |_, _| (),
        &mut |bytes| {
            contents.borrow_mut().extend_from_slice(bytes);
            Ok(())
        },
        &mut || {
            contents.borrow_mut().clear();
            Ok(())
        },
    )?;
    Ok((ident, Arc::new(contents.into_inner())))
}

/// Create a file only the user can read.
fn create(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Create a directory only the user can look into, and those around it.
pub fn create_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Name for the copy of a file. It keeps its extension, as that decides what opens it.
pub fn local_name(path: &[u8]) -> String {
    const MAX: usize = 120;
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or_default();
    let name = String::from_utf8_lossy(name);
    let is_fine = |c: char| !c.is_control() && !"/\\:\u{fffd}".contains(c);
    let name: String = name.chars().map(|c| if is_fine(c) { c } else { '_' }).collect();
    let count = name.chars().count();
    let mut name: String = name.chars().skip(count.saturating_sub(MAX)).collect();
    if name.starts_with('-') || matches!(name.as_str(), "" | "." | "..") {
        name.insert(0, '_');
    }
    name
}

impl Session {
    /// Fetch a file into a new directory.
    pub fn open(
        agent: &mut Agent,
        path: &[u8],
        host: &str,
        directory: PathBuf,
        max: u64,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Self, Error> {
        create_directory(&directory.join(FILES))?;
        let result = Self::fill(agent, path, host, directory.clone(), max, progress);
        if result.is_err() {
            let _ = fs::remove_dir_all(directory);
        }
        result
    }

    fn fill(
        agent: &mut Agent,
        path: &[u8],
        host: &str,
        directory: PathBuf,
        max: u64,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Self, Error> {
        let file = directory.join(FILES).join(local_name(path));
        let base = directory.join(BASE);
        let mut origin = format!("{host}:").into_bytes();
        origin.extend_from_slice(path);
        create(&directory.join(ORIGIN))?.write_all(&origin)?;

        let output = RefCell::new(create(&base)?);
        let known = fetch(
            agent,
            path,
            max,
            progress,
            &mut |bytes| output.borrow_mut().write_all(bytes),
            &mut || {
                fs::remove_file(&base)?;
                *output.borrow_mut() = create(&base)?;
                Ok(())
            },
        )?;
        drop(output);
        io::copy(&mut File::open(&base)?, &mut create(&file)?)?;
        if !known.writable {
            // So that the program says it as well.
            let mut permissions = fs::metadata(&file)?.permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&file, permissions)?;
        }

        let settle = Settle::new(&file);
        Ok(Self {
            directory,
            file,
            path: path.to_vec(),
            known,
            mine: None,
            revision: 0,
            phase: Phase::Clean,
            how: How::Rename,
            max,
            settle,
            attempts: 0,
            retry_at: None,
        })
    }

    pub fn is_writable(&self) -> bool {
        self.known.writable
    }

    /// Whether the copy can be used for the file, which is like `now`.
    pub fn is_current(&self, now: &Ident) -> bool {
        self.phase != Phase::Clean || self.known.is_same(now)
    }

    /// What would be replaced and what would be there instead, for the user to compare.
    pub fn versions(&self) -> Option<(Contents, Contents)> {
        let mine = self.mine.clone()?;
        let theirs = match &self.phase {
            Phase::Conflict(theirs) => theirs.contents.clone().unwrap_or_default(),
            Phase::Checking(goal)
            | Phase::Writing(goal)
            | Phase::Confirm(goal)
            | Phase::InPlace(goal, _)
            | Phase::Failed(goal, _)
            | Phase::Pending(goal, _) => {
                if goal.beside.is_some() || goal.expected.presence != Presence::File {
                    Contents::default()
                } else if goal.is_over_theirs {
                    goal.known.first().cloned().unwrap_or_default()
                } else {
                    Arc::new(self.base().ok()?)
                }
            },
            Phase::Clean => return None,
        };
        Some((theirs, mine))
    }

    /// Contents that were the same here and there the last time.
    pub fn base(&self) -> io::Result<Vec<u8>> {
        fs::read(self.directory.join(BASE))
    }

    /// Replace what [`Self::base`] returns, in one step.
    fn set_base(&self, contents: &[u8]) -> io::Result<()> {
        let new = self.directory.join("base.new");
        let _ = fs::remove_file(&new);
        create(&new)?.write_all(contents)?;
        fs::rename(new, self.directory.join(BASE))
    }

    /// Look whether the copy was saved. Returns when to look again, if something is going on.
    pub fn poll(&mut self) -> Option<Duration> {
        match self.settle.poll(&self.file, self.max) {
            Settling::Quiet => None,
            Settling::Wait(rest) => Some(rest),
            Settling::Changed(contents) => {
                self.saved(Arc::new(contents));
                None
            },
            Settling::TooLarge => {
                let reason = "the file is too large by now".into();
                self.revision += 1;
                self.phase = Phase::Failed(self.goal(), reason);
                None
            },
        }
    }

    /// The upload that a saved file asks for.
    fn goal(&self) -> Goal {
        Goal {
            path: self.path.clone(),
            expected: self.known.clone(),
            how: self.how,
            agreed: None,
            known: Vec::new(),
            is_over_theirs: false,
            beside: None,
        }
    }

    /// The copy has new contents.
    pub fn saved(&mut self, contents: Contents) {
        let is_stuck = matches!(self.phase, Phase::Failed(..) | Phase::Pending(..));
        if self.mine.as_ref() == Some(&contents) && !is_stuck {
            return;
        }
        let is_base = self.base().is_ok_and(|base| base == *contents);
        self.revision += 1;
        self.mine = Some(contents);
        match &mut self.phase {
            // What is on its way decides what is next, see `finish`.
            Phase::Checking(_) | Phase::Writing(_) => (),
            // Back to how it was.
            _ if is_base => self.settled(),
            Phase::Clean => self.phase = Phase::Checking(self.goal()),
            // Still the same question, but nobody agreed to these contents.
            Phase::Conflict(_) => (),
            Phase::Confirm(goal) | Phase::InPlace(goal, _) => goal.agreed = None,
            Phase::Failed(goal, _) | Phase::Pending(goal, _) => {
                goal.agreed = None;
                self.phase = Phase::Checking(goal.clone());
            },
        }
    }

    /// There is nothing left to upload.
    fn settled(&mut self) {
        self.mine = None;
        self.phase = Phase::Clean;
        self.attempts = 0;
        self.retry_at = None;
    }

    /// What to do over there next.
    pub fn work(&self) -> Option<Work> {
        let (goal, is_commit) = match &self.phase {
            Phase::Checking(goal) => (goal, false),
            Phase::Writing(goal) => (goal, true),
            _ => return None,
        };
        Some(Work {
            goal: goal.clone(),
            is_commit,
            mine: goal.agreed.clone().or_else(|| self.mine.clone())?,
            base: self.directory.join(BASE),
            like: self.known.path.clone(),
            max: self.max,
            token: random_token(),
        })
    }

    /// Take in how that went. `ask` is whether the user has to agree before anything is written.
    pub fn finish(&mut self, work: Work, outcome: Outcome, ask: bool) -> Option<News> {
        let Work { mut goal, mine, is_commit, .. } = work;
        let is_latest = self.mine.as_ref() == Some(&mine);
        if !matches!(outcome, Outcome::Unreachable(_)) {
            self.attempts = 0;
            self.retry_at = None;
        }
        match outcome {
            Outcome::Same(expected) => {
                goal.expected = expected;
                let is_agreed = !ask || goal.agreed.is_some();
                self.phase = if is_agreed { Phase::Writing(goal) } else { Phase::Confirm(goal) };
                None
            },
            Outcome::Written(ident) => {
                self.path = goal.path;
                self.known = ident;
                let path = self.path.clone();
                let result = self.set_base(&mine);
                let newer = self.mine.take().filter(|_| !is_latest);
                self.settled();
                if let Some(newer) = newer {
                    self.saved(newer);
                }
                Some(match result {
                    Ok(()) => News::Uploaded(path),
                    Err(err) => News::Failed(format!("uploaded, but: {err}")),
                })
            },
            Outcome::Theirs(theirs) => {
                let news = News::Conflict(theirs.reason.clone());
                self.phase = Phase::Conflict(theirs);
                Some(news)
            },
            Outcome::Taken => {
                let (beside, count) = goal.beside.unwrap_or_else(|| (goal.path.clone(), 0));
                if count >= MAX_NAMES {
                    let reason = "there is no name left for the file".to_owned();
                    self.phase = Phase::Failed(self.goal(), reason.clone());
                    return Some(News::Failed(reason));
                }
                goal.beside = Some((beside.clone(), count + 1));
                goal.path = beside;
                goal.path.extend(format!("-{}", count + 2).into_bytes());
                goal.expected = Ident::missing(goal.path.clone());
                self.phase = Phase::Checking(goal);
                None
            },
            Outcome::InPlace(reason) => {
                self.phase = Phase::InPlace(goal, reason);
                None
            },
            Outcome::Refused(reason) => {
                goal.agreed = None;
                self.phase = Phase::Failed(goal, reason.clone());
                Some(News::Failed(reason))
            },
            Outcome::Unreachable(reason) => {
                let is_final = super::channel::is_final(&reason);
                let is_first = self.attempts == 0;
                let wait = RETRIES[self.attempts.min(RETRIES.len() - 1)];
                self.attempts += 1;
                self.retry_at = (!is_final).then(|| Instant::now() + Duration::from_secs(wait));
                if is_commit && !goal.known.contains(&mine) {
                    goal.known.push(mine);
                }
                self.phase = Phase::Pending(goal, reason.clone());
                is_first.then_some(News::Pending(reason))
            },
        }
    }

    /// The user agrees to upload what was shown with some revision.
    pub fn confirm(&mut self, revision: u64) -> bool {
        let Phase::Confirm(goal) = &self.phase else { return false };
        if self.revision != revision {
            return false;
        }
        self.phase = Phase::Writing(Goal { agreed: self.mine.clone(), ..goal.clone() });
        true
    }

    /// The user does not agree, or not now.
    pub fn decline(&mut self) {
        if let Phase::Confirm(goal) | Phase::InPlace(goal, _) = &self.phase {
            self.phase = Phase::Failed(goal.clone(), "you did not confirm it".into());
        }
    }

    /// The user wants to write over what was shown in a conflict.
    pub fn overwrite(&mut self) -> bool {
        let Phase::Conflict(theirs) = &self.phase else { return false };
        if !theirs.is_replaceable() {
            return false;
        }
        let (expected, known) = (theirs.ident.clone(), theirs.contents.iter().cloned().collect());
        self.phase = Phase::Checking(Goal { expected, known, is_over_theirs: true, ..self.goal() });
        true
    }

    /// The user agrees to write into the file, see [`How::InPlace`].
    pub fn write_in_place(&mut self) -> bool {
        let Phase::InPlace(goal, _) = &self.phase else { return false };
        self.how = How::InPlace;
        self.phase = Phase::Checking(Goal { how: How::InPlace, ..goal.clone() });
        true
    }

    /// The user wants this in another file, next to the one it is from. `stamp` is the time.
    pub fn save_beside(&mut self, stamp: &str) -> bool {
        if !matches!(self.phase, Phase::Conflict(_) | Phase::Failed(..) | Phase::InPlace(..)) {
            return false;
        }
        let mut path = match &self.phase {
            Phase::Conflict(theirs) => theirs.ident.path.clone(),
            _ => self.known.path.clone(),
        };
        path.extend(format!(".claritty-{stamp}").into_bytes());
        self.phase = Phase::Checking(Goal {
            expected: Ident::missing(path.clone()),
            how: How::Rename,
            beside: Some((path.clone(), 0)),
            path,
            ..self.goal()
        });
        true
    }

    pub fn retry(&mut self) -> bool {
        let (Phase::Failed(goal, _) | Phase::Pending(goal, _)) = &self.phase else { return false };
        if self.mine.is_none() {
            self.phase = Phase::Clean;
            self.settle.seen = None;
            return true;
        }
        self.retry_at = None;
        self.phase = Phase::Checking(goal.clone());
        true
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

/// Whether the copy in a directory differs from what is known to be over there.
pub fn is_unsaved(directory: &Path) -> bool {
    copy_in(directory).is_some_and(|file| {
        let (file, base) = (fs::read(file), fs::read(directory.join(BASE)));
        // If in doubt, keep it.
        file.is_ok_and(|file| base.map_or(true, |base| base != file))
    })
}

/// The copy in the directory of a session.
pub fn copy_in(directory: &Path) -> Option<PathBuf> {
    let origin = fs::read(directory.join(ORIGIN)).ok()?;
    let file = directory.join(FILES).join(local_name(&origin));
    file.is_file().then_some(file)
}

/// Look whether a file is complete.
#[derive(Debug, Default)]
struct Settle {
    /// What the file looked like when its contents were taken.
    seen: Option<Mark>,
    /// What it looks like now, and since when.
    changing: Option<(Option<Mark>, Instant)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mark {
    size: u64,
    modified: Option<SystemTime>,
    file: u64,
}

enum Settling {
    Quiet,
    Wait(Duration),
    Changed(Vec<u8>),
    TooLarge,
}

impl Mark {
    fn new(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        let file = std::os::unix::fs::MetadataExt::ino(metadata);
        #[cfg(not(unix))]
        let file = 0;
        Self { size: metadata.len(), modified: metadata.modified().ok(), file }
    }

    fn of(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().filter(Metadata::is_file).map(|metadata| Self::new(&metadata))
    }
}

impl Settle {
    fn new(path: &Path) -> Self {
        Self { seen: Mark::of(path), changing: None }
    }

    fn poll(&mut self, path: &Path, max: u64) -> Settling {
        let mark = Mark::of(path);
        if mark == self.seen {
            self.changing = None;
            return Settling::Quiet;
        }
        let now = Instant::now();
        let since = match &self.changing {
            Some((last, since)) if *last == mark => *since,
            _ => now,
        };
        self.changing = Some((mark.clone(), since));
        // Between a rename of the old one and the new one, or deleted.
        let Some(mark) = mark else { return Settling::Quiet };
        let needed = if mark.size == 0 { SETTLED_EMPTY } else { SETTLED };
        let rest = needed.saturating_sub(now - since);
        if !rest.is_zero() {
            return Settling::Wait(rest);
        }

        if mark.size > max {
            self.seen = Some(mark);
            return Settling::TooLarge;
        }
        let mut contents = Vec::new();
        let result = File::open(path).and_then(|file| {
            let is_same = file.metadata().is_ok_and(|metadata| Mark::new(&metadata) == mark);
            file.take(max + 1).read_to_end(&mut contents).map(|_| is_same)
        });
        // It changed again.
        if !matches!(result, Ok(true)) || Mark::of(path).as_ref() != Some(&mark) {
            self.changing = None;
            return Settling::Wait(SETTLED);
        }
        self.seen = Some(mark);
        self.changing = None;
        Settling::Changed(contents)
    }
}

impl Ident {
    /// A file that is not there yet.
    fn missing(path: Vec<u8>) -> Self {
        Self { presence: Presence::None, key: None, pin: None, mode: None, writable: false, path }
    }
}

/// Something to do over there for a [`Session`].
#[derive(Debug, Clone)]
pub struct Work {
    goal: Goal,
    /// Write it, instead of only looking whether that is possible.
    is_commit: bool,
    mine: Contents,
    base: PathBuf,
    /// The file whose permissions a new one gets.
    like: Vec<u8>,
    max: u64,
    /// Name for the new file as long as it is not in place.
    pub token: String,
}

#[derive(Debug)]
pub enum Outcome {
    /// The file is as expected, or only differs in what does not matter.
    Same(Ident),
    /// It has the new contents.
    Written(Ident),
    Theirs(Theirs),
    /// There is a file where a new one should be.
    Taken,
    InPlace(String),
    Refused(String),
    Unreachable(String),
}

impl Work {
    /// Returns whether the connection is still good as well.
    pub fn run(&self, agent: Result<&mut Agent, String>) -> (Outcome, bool) {
        let result = match agent {
            Ok(agent) if self.is_commit => self.commit(agent),
            Ok(agent) => self.check(agent),
            Err(reason) => return (Outcome::Unreachable(reason), true),
        };
        match result {
            Ok(outcome) => (outcome, true),
            Err(err) if err.is_broken() => (Outcome::Unreachable(err.to_string()), false),
            Err(err) => (Outcome::Refused(err.to_string()), true),
        }
    }

    /// Path of the file this may leave behind if the connection breaks.
    pub fn target(&self) -> Vec<u8> {
        self.goal.expected.path.clone()
    }

    pub fn is_commit(&self) -> bool {
        self.is_commit
    }

    fn check(&self, agent: &mut Agent) -> Result<Outcome, Error> {
        let now = agent.ident(&self.goal.path)?;
        if self.goal.expected.is_same(&now) { Ok(Outcome::Same(now)) } else { self.look(agent) }
    }

    fn commit(&self, agent: &mut Agent) -> Result<Outcome, Error> {
        let Goal { expected, how, beside, .. } = &self.goal;
        let staged = agent.stage(&self.token, *how, &self.mine, &self.like, &expected.path);
        let result = match staged {
            Ok(staged) => agent.commit(*how, expected).map(|ident| (staged, ident)),
            Err(err) => Err(err),
        };
        let reason = match result {
            Ok((staged, ident)) if staged.pin == ident.pin && ident.key.is_some() => {
                return Ok(Outcome::Written(ident));
            },
            // Somebody was very quick, or it cannot be told.
            Ok((_, ident)) => {
                return Ok(match self.look(agent)? {
                    Outcome::Written(ident) => Outcome::Written(ident),
                    _ => Outcome::Written(Ident { key: None, ..ident }),
                });
            },
            Err(Error::Refused(reason)) => reason,
            Err(err) => return Err(err),
        };
        match reason.split(' ').next().unwrap_or_default() {
            "conflict" => match self.look(agent)? {
                // It looks the same again, but was not in between. Ask.
                Outcome::Same(_) if beside.is_none() => self.theirs(agent),
                outcome => Ok(outcome),
            },
            "links" | "owner" | "directory" if *how == How::Rename && beside.is_none() => {
                Ok(Outcome::InPlace(Error::Refused(reason).to_string()))
            },
            _ => Err(Error::Refused(reason)),
        }
    }

    /// Find out what is there instead of what was expected.
    fn look(&self, agent: &mut Agent) -> Result<Outcome, Error> {
        let theirs = match self.theirs(agent)? {
            Outcome::Theirs(theirs) => theirs,
            outcome => return Ok(outcome),
        };
        if let Some(contents) = &theirs.contents {
            // An upload arrived whose answer did not.
            if *contents == self.mine {
                return Ok(Outcome::Written(theirs.ident));
            }
            // Only its time changed, or the like.
            let expected = &self.goal.expected;
            let is_same_file =
                expected.presence == Presence::File && expected.path == theirs.ident.path;
            let is_unchanged = self.goal.known.contains(contents)
                || !self.goal.is_over_theirs
                    && fs::read(&self.base).is_ok_and(|base| base == **contents);
            if is_same_file && is_unchanged {
                return Ok(Outcome::Same(theirs.ident));
            }
        }
        if self.goal.beside.is_some() {
            return Ok(Outcome::Taken);
        }
        Ok(Outcome::Theirs(theirs))
    }

    fn theirs(&self, agent: &mut Agent) -> Result<Outcome, Error> {
        let path = &self.goal.path;
        let mut ident = agent.ident(path)?;
        let expected = &self.goal.expected;
        let mut reason = match ident.presence {
            Presence::None => "it was deleted".to_owned(),
            Presence::Directory => "it is a directory now".into(),
            Presence::Denied => "it cannot be read anymore".into(),
            Presence::Other => "it is not a regular file anymore".into(),
            Presence::File if ident.path != expected.path => {
                let path: String = String::from_utf8_lossy(&ident.path).chars().take(200).collect();
                format!("it leads to {path} now")
            },
            Presence::File if expected.presence == Presence::None => "there is a new one".into(),
            Presence::File => "it was changed".into(),
        };
        let mut contents = None;
        if ident.presence == Presence::File {
            match read_all(agent, path, self.max) {
                Ok((now, theirs)) => (ident, contents) = (now, Some(theirs)),
                Err(Error::Refused(why)) => {
                    reason += &format!(", and {}", Error::Refused(why));
                },
                Err(err) => return Err(err),
            }
        }
        Ok(Outcome::Theirs(Theirs { ident, contents, reason }))
    }
}
