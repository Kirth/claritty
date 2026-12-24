//! Everything a window has to do with files on other machines.
//!
//! The overlay asks questions and passes on what the user chose. It never waits: a thread of this looks
//! after the files that are open and hands what is to be done to the threads of the
//! [connections](super::channel). What to tell the user is in [`Files::notices`].

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::{Condvar, Mutex};

use alacritty_terminal::term::guard::place_of;
use claritty_core::ScopeLevel;
use claritty_core::production::Rules;

use super::Wake;
use super::agent::{Agent, Error, random_token};
use super::channel::Channel;
use super::diff::{self, Lines};
use super::look::bytes;
use super::route::{Route, foreground_command};
use super::session::{self, News, Phase, Session, create_directory, local_name};
use super::transport::Transport;
use crate::claritty::history_cli::local_time_parts;
use crate::config::UiConfig;

/// How often to look at files if nothing tells about changes, and otherwise to be sure.
const POLL: Duration = Duration::from_secs(1);
const POLL_WATCHED: Duration = Duration::from_secs(10);

/// How long good and bad news without a question stay.
const SHOWN: Duration = Duration::from_secs(5);
const SHOWN_ERROR: Duration = Duration::from_secs(15);

/// Transfers that take less are not shown.
const QUICK: Duration = Duration::from_millis(400);

/// A program that ends this soon with an error did not open the file.
const LAUNCHED: Duration = Duration::from_secs(5);

/// Most files that are open at the same time.
const MAX_SESSIONS: usize = 64;

/// Settings from the `[links]` section.
#[derive(Debug, Clone)]
pub struct Settings {
    pub is_enabled: bool,
    pub idle: Duration,
    pub max_size: u64,
    /// `None` for the default application, otherwise words with things to fill in.
    pub open: Option<Vec<String>>,
    pub download_dir: Option<PathBuf>,
    pub rules: Arc<Rules>,
}

/// Where copies are, and where they go if nobody could upload them.
#[derive(Debug, Clone)]
pub struct Directories {
    pub copies: PathBuf,
    pub unsaved: PathBuf,
}

/// The shell a file is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// What to call the machine.
    pub label: String,
    pub user: Option<String>,
    /// The host as it was typed.
    pub host: Option<String>,
    /// What the machine calls itself.
    pub own_name: Option<String>,
    pub chain: Vec<ScopeLevel>,
    /// Nobody can tell which shell that was.
    pub is_uncertain: bool,
}

/// What to do with a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// Open it here, at a line.
    Open(Option<u32>),
    /// Put a copy into a directory here, or the one for downloads.
    Copy(Option<PathBuf>),
}

/// What the user chose for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Confirm,
    Decline,
    Overwrite,
    Beside,
    InPlace,
    Retry,
    /// Compare the versions, or stop that.
    Diff,
    /// Stop showing something that needs no decision.
    Dismiss,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeKind {
    Transfer { done: u64, total: u64 },
    Uploading,
    Confirm { production: String, changes: String },
    Conflict { reason: String, can_overwrite: bool },
    InPlace { reason: String },
    Failed { reason: String },
    Pending { reason: String },
    Done { text: String },
    Error { text: String },
}

/// Something to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub id: u64,
    /// Goes back with [`Files::choose`], so that a choice is about what was shown.
    pub revision: u64,
    pub kind: NoticeKind,
    pub name: String,
    pub host: String,
    pub diff: Option<Arc<Lines>>,
    pub since: Instant,
}

impl NoticeKind {
    /// Whether the user has to decide something.
    pub fn is_question(&self) -> bool {
        !matches!(
            self,
            Self::Transfer { .. } | Self::Uploading | Self::Done { .. } | Self::Error { .. }
        )
    }

    /// How long it stays, `None` until something happens.
    fn lifetime(&self) -> Option<Duration> {
        match self {
            Self::Done { .. } => Some(SHOWN),
            Self::Error { .. } => Some(SHOWN_ERROR),
            _ => None,
        }
    }
}

/// A file that is open.
struct Open {
    id: u64,
    channel: Channel,
    place: Place,
    session: Arc<Mutex<Session>>,
    /// Something is being done over there.
    is_busy: bool,
    is_diff_shown: bool,
}

#[derive(Default)]
struct State {
    settings: Option<Settings>,
    /// Process of the shell in the terminal.
    shell: Option<u32>,
    channels: Vec<(Route, Channel)>,
    open: Vec<Open>,
    notices: Vec<Notice>,
    choices: VecDeque<(u64, u64, Choice)>,
    last_id: u64,
    /// A file here changed, or something was done over there.
    is_dirty: bool,
    is_running: bool,
    is_closed: bool,
    watcher: Option<RecommendedWatcher>,
}

pub struct Inner {
    state: Mutex<State>,
    work: Condvar,
    wake: Mutex<Option<Wake>>,
    directories: Option<Directories>,
}

/// Closes everything when the last layer is gone.
struct Owner(Arc<Inner>);

#[derive(Clone)]
pub struct Files {
    inner: Arc<Inner>,
    _owner: Arc<Owner>,
}

/// Whether the user has to agree to every upload to a file.
///
/// That is so if the machine it is on is production, by the same rules as for commands. `host` is what
/// the machine calls itself. If it is not certain where the file came from it is taken for that.
pub fn save_needs_confirmation(
    rules: &Rules,
    chain: &[ScopeLevel],
    host: Option<&str>,
    is_uncertain: bool,
) -> Option<String> {
    if !rules.is_active() {
        return None;
    }
    let mut place = place_of(chain);
    place.hosts.extend(host.filter(|host| !host.is_empty()).map(Into::into));
    let name = rules.production_inside(&place).map(Into::into);
    name.or_else(|| is_uncertain.then(|| "unknown host".into()))
}

impl Place {
    fn production(&self, rules: &Rules) -> Option<String> {
        save_needs_confirmation(rules, &self.chain, self.own_name.as_deref(), self.is_uncertain)
    }
}

impl Directories {
    /// The usual ones.
    pub fn find() -> Option<Self> {
        let variable = |name| {
            std::env::var_os(name).map(PathBuf::from).filter(|path: &PathBuf| path.is_absolute())
        };
        let home = home::home_dir();
        let state =
            variable("XDG_STATE_HOME").or_else(|| Some(home.as_ref()?.join(".local/state")))?;
        let run = variable("XDG_RUNTIME_DIR").filter(|path| path.is_dir());
        // Rather in the home directory than where others can write.
        let copies = match run {
            Some(run) => run.join("claritty/remote"),
            None => state.join("claritty/remote"),
        };
        Some(Self { copies, unsaved: state.join("claritty/remote-unsaved") })
    }
}

impl Files {
    pub fn for_window(config: &UiConfig) -> Self {
        let directories = Directories::find();
        // Tests must not touch what is there.
        let directories = directories.filter(|_| cfg!(not(test)));
        if let Some(directories) = directories.clone() {
            sweep_once(directories);
        }
        let files = Self::new(directories);
        files.configure(config.remote_settings());
        files
    }

    pub fn new(directories: Option<Directories>) -> Self {
        let inner = Arc::new(Inner {
            state: Mutex::default(),
            work: Condvar::new(),
            wake: Mutex::default(),
            directories,
        });
        Self { _owner: Arc::new(Owner(inner.clone())), inner }
    }

    pub fn attach(&self, wake: Wake) {
        *self.inner.wake.lock() = Some(wake);
    }

    pub fn set_shell(&self, shell: u32) {
        self.inner.state.lock().shell = Some(shell);
    }

    pub fn configure(&self, settings: Settings) {
        let mut state = self.inner.state.lock();
        if !settings.is_enabled {
            // Files that are open keep their connection.
            let used: Vec<_> = state.open.iter().map(|open| open.channel.clone()).collect();
            state.channels.retain(|(_, channel)| {
                let is_used = used.iter().any(|other| other.is(channel));
                if !is_used {
                    channel.close();
                }
                is_used
            });
        }
        state.settings = Some(settings);
    }

    /// The connection to where a route leads, if there is one or there can be.
    ///
    /// Nothing is connected before it is used. `Err` has the reason why that is not possible, which is
    /// empty if the user does not want it.
    pub fn channel(&self, route: &Route) -> Result<Channel, String> {
        let (shell, idle) = {
            let state = self.inner.state.lock();
            let known = state.channels.iter().find(|(known, _)| known == route);
            if let Some((_, channel)) = known {
                return Ok(channel.clone());
            }
            let settings = state.settings.as_ref().filter(|settings| settings.is_enabled);
            (state.shell, settings.ok_or("")?.idle)
        };
        let ssh = shell.and_then(foreground_command);
        let transport = route.program(&ssh.ok_or("there is no ssh running in the terminal")?)?;
        Ok(self.add_channel(route.clone(), Box::new(transport), idle))
    }

    pub fn add_channel(
        &self,
        route: Route,
        transport: Box<dyn Transport>,
        idle: Duration,
    ) -> Channel {
        let inner = Arc::downgrade(&self.inner);
        let wake: Wake = Arc::new(move || {
            if let Some(inner) = inner.upgrade() {
                inner.wake();
            }
        });
        let channel = Channel::new(transport, Some(route.host.clone()), idle, wake);
        self.inner.state.lock().channels.push((route, channel.clone()));
        channel
    }

    pub fn has_channels(&self) -> bool {
        !self.inner.state.lock().channels.is_empty()
    }

    /// Close connections to where no shell is anymore, except for those of files that are open.
    pub fn retain(&self, is_open: impl Fn(&Route) -> bool) {
        let mut state = self.inner.state.lock();
        let used: Vec<_> = state.open.iter().map(|open| open.channel.clone()).collect();
        state.channels.retain(|(route, channel)| {
            let keep = is_open(route) || used.iter().any(|other| other.is(channel));
            if !keep {
                debug!("Closing the connection for remote files, its shell is gone");
                channel.close();
            }
            keep
        });
    }

    /// Get a file, and do something with it.
    pub fn get(&self, channel: &Channel, place: Place, path: PathBuf, purpose: Purpose) {
        let (id, settings) = {
            let mut state = self.inner.state.lock();
            state.last_id += 1;
            let id = state.last_id;
            let Some(settings) = state.settings.clone() else { return };
            state.notices.push(Notice {
                id,
                revision: 0,
                kind: NoticeKind::Transfer { done: 0, total: 0 },
                name: name_of(bytes(&path)),
                host: place.label.clone(),
                diff: None,
                since: Instant::now(),
            });
            (id, settings)
        };
        let inner = self.inner.clone();
        let own_channel = channel.clone();
        channel.run(true, move |agent| {
            let mut progress = |done, total| inner.progress(id, done, total);
            let agent = match agent {
                Ok(agent) => agent,
                Err(reason) => {
                    inner.finish_transfer(id, Err(format!("no connection: {reason}")));
                    return true;
                },
            };
            let result = match purpose {
                Purpose::Open(line) => {
                    inner.open(id, agent, own_channel, place, &path, line, &settings, &mut progress)
                },
                Purpose::Copy(directory) => {
                    let directory = directory.or(settings.download_dir.clone());
                    copy(agent, &path, directory.as_deref(), settings.max_size, &mut progress)
                        .map(|path| Some(format!("saved as {}", path.display())))
                },
            };
            let is_good = !result.as_ref().is_err_and(Error::is_broken);
            inner.finish_transfer(id, result.map_err(|err| err.to_string()));
            is_good
        });
        // The frame finds out when it is to be shown.
        self.inner.wake();
    }

    /// What to show now.
    pub fn notices(&self) -> Vec<Notice> {
        let mut state = self.inner.state.lock();
        state.notices.retain(|notice| {
            notice.kind.lifetime().is_none_or(|lifetime| notice.since.elapsed() < lifetime)
        });
        let is_shown = |notice: &&Notice| {
            !matches!(notice.kind, NoticeKind::Transfer { .. } | NoticeKind::Uploading)
                || notice.since.elapsed() >= QUICK
        };
        state.notices.iter().filter(is_shown).cloned().collect()
    }

    /// When a notice goes away by itself.
    pub fn next_change(&self) -> Option<Duration> {
        let state = self.inner.state.lock();
        let rest = state.notices.iter().filter_map(|notice| {
            let lifetime = match &notice.kind {
                NoticeKind::Transfer { .. } | NoticeKind::Uploading => {
                    return QUICK.checked_sub(notice.since.elapsed());
                },
                kind => kind.lifetime()?,
            };
            Some(lifetime.saturating_sub(notice.since.elapsed()))
        });
        rest.min()
    }

    /// Do what the user chose in a notice.
    pub fn choose(&self, notice: &Notice, choice: Choice) {
        let mut state = self.inner.state.lock();
        if choice == Choice::Dismiss {
            state.notices.retain(|other| other.id != notice.id || other.kind.is_question());
            return;
        }
        state.choices.push_back((notice.id, notice.revision, choice));
        self.inner.work.notify_all();
    }
}

impl Inner {
    fn wake(&self) {
        let wake = self.wake.lock().clone();
        if let Some(wake) = wake {
            wake();
        }
    }

    fn progress(&self, id: u64, done: u64, total: u64) {
        let mut state = self.state.lock();
        let Some(notice) = state.notices.iter_mut().find(|notice| notice.id == id) else { return };
        let NoticeKind::Transfer { done: last, .. } = notice.kind else { return };
        // Not for every piece.
        let step = (total / 50).max(1);
        if last / step == done / step {
            return;
        }
        notice.kind = NoticeKind::Transfer { done, total };
        let is_shown = notice.since.elapsed() >= QUICK;
        drop(state);
        if is_shown {
            self.wake();
        }
    }

    fn finish_transfer(&self, id: u64, result: Result<Option<String>, String>) {
        let mut state = self.state.lock();
        if let Some(notice) = state.notices.iter_mut().find(|notice| notice.id == id) {
            notice.since = Instant::now();
            match result {
                Ok(Some(text)) => notice.kind = NoticeKind::Done { text },
                Ok(None) => state.notices.retain(|notice| notice.id != id),
                Err(text) => notice.kind = NoticeKind::Error { text },
            }
        }
        drop(state);
        self.wake();
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        self: &Arc<Self>,
        id: u64,
        agent: &mut Agent,
        channel: Channel,
        place: Place,
        path: &Path,
        line: Option<u32>,
        settings: &Settings,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Option<String>, Error> {
        // Still open, and either not uploaded or not changed since.
        let known: Vec<_> = {
            let state = self.state.lock();
            let same = state.open.iter().rev().filter(|open| open.channel.is(&channel));
            same.map(|open| open.session.clone()).collect()
        };
        let known = known.into_iter().find(|session| session.lock().path == bytes(path));
        if let Some(known) = known {
            let now = agent.ident(bytes(path))?;
            let session = known.lock();
            if session.is_current(&now) {
                let file = session.file.clone();
                drop(session);
                launch(self, id, settings, &place, path, &file, line);
                return Ok(None);
            }
        }

        let directories = self.directories.as_ref();
        let copies = directories.ok_or_else(|| io::Error::other("no directory for copies"))?;
        if self.state.lock().open.len() >= MAX_SESSIONS {
            return Err(io::Error::other("too many files are open").into());
        }
        create_directory(&copies.copies)?;
        let directory = copies.copies.join(format!("{}-{}", std::process::id(), random_token()));
        let host = &place.label;
        let session =
            Session::open(agent, bytes(path), host, directory, settings.max_size, progress)?;

        let is_writable = session.is_writable();
        let (file, folder) = (session.file.clone(), session.directory().join(session::FILES));
        let mut state = self.state.lock();
        if state.is_closed {
            let _ = fs::remove_dir_all(session.directory());
            return Ok(None);
        }
        state.watch(self, &folder);
        state.open.push(Open {
            id,
            channel,
            place: place.clone(),
            session: Arc::new(Mutex::new(session)),
            is_busy: false,
            is_diff_shown: false,
        });
        self.start(&mut state);
        drop(state);
        launch(self, id, settings, &place, path, &file, line);
        Ok((!is_writable).then(|| "opened to read, it is not writable over there".into()))
    }

    /// Start the thread that looks after open files.
    fn start(self: &Arc<Self>, state: &mut State) {
        if state.is_running {
            self.work.notify_all();
            return;
        }
        let inner = self.clone();
        let thread = thread::Builder::new().name("claritty remote files".into());
        match thread.spawn(move || inner.run()) {
            Ok(_) => state.is_running = true,
            Err(err) => warn!("Cannot look after remote files: {err}"),
        }
    }

    fn run(self: Arc<Self>) {
        let mut wait = Duration::ZERO;
        loop {
            let (sessions, choices) = {
                let mut state = self.state.lock();
                if !state.is_dirty && state.choices.is_empty() && !state.is_closed {
                    self.work.wait_for(&mut state, wait);
                }
                if state.is_closed {
                    return;
                }
                state.is_dirty = false;
                wait = if state.watcher.is_some() { POLL_WATCHED } else { POLL };
                let sessions: Vec<_> =
                    state.open.iter().map(|open| (open.id, open.session.clone())).collect();
                (sessions, std::mem::take(&mut state.choices))
            };
            for (id, revision, choice) in choices {
                self.choose(id, revision, choice);
            }
            for (id, session) in sessions {
                let (rest, retry) = {
                    let mut session = session.lock();
                    let rest = session.poll();
                    let due =
                        session.retry_at.filter(|_| matches!(session.phase, Phase::Pending(..)));
                    if due.is_some_and(|due| due <= Instant::now()) {
                        session.retry();
                    }
                    (rest, due.map(|due| due.saturating_duration_since(Instant::now())))
                };
                let next = [rest, retry].into_iter().flatten().min().unwrap_or(wait);
                wait = wait.min(next.max(Duration::from_millis(10)));
                self.go_on(id);
            }
        }
    }

    fn choose(&self, id: u64, revision: u64, choice: Choice) {
        let session = {
            let mut state = self.state.lock();
            let Some(open) = state.open.iter_mut().find(|open| open.id == id) else { return };
            if choice == Choice::Diff {
                open.is_diff_shown = !open.is_diff_shown;
            }
            open.session.clone()
        };
        let mut session = session.lock();
        // The question is another one by now.
        if session.revision != revision && !matches!(choice, Choice::Diff | Choice::Decline) {
            return;
        }
        match choice {
            Choice::Confirm => _ = session.confirm(revision),
            Choice::Decline => session.decline(),
            Choice::Overwrite => _ = session.overwrite(),
            Choice::Beside => _ = session.save_beside(&stamp()),
            Choice::InPlace => _ = session.write_in_place(),
            Choice::Retry => _ = session.retry(),
            Choice::Diff | Choice::Dismiss => (),
        }
    }

    /// Start what is next for a file, and show how it is.
    fn go_on(self: &Arc<Self>, id: u64) {
        let (session, channel, place, rules, is_diff_shown) = {
            let state = self.state.lock();
            let Some(open) = state.open.iter().find(|open| open.id == id) else { return };
            if open.is_busy {
                return;
            }
            let rules = state.settings.as_ref().map(|settings| settings.rules.clone());
            let rules = rules.unwrap_or_default();
            (
                open.session.clone(),
                open.channel.clone(),
                open.place.clone(),
                rules,
                open.is_diff_shown,
            )
        };
        let production = place.production(&rules);
        let work = session.lock().work();
        if let Some(work) = work {
            self.set_busy(id, true);
            self.show(id, Some(NoticeKind::Uploading), &session, &place, false);
            let inner = self.clone();
            let own_channel = channel.clone();
            channel.run(true, move |agent| {
                let (outcome, is_good) = work.run(agent);
                if !is_good && work.is_commit() {
                    own_channel.clean_up(work.token.clone(), work.target());
                }
                let news = session.lock().finish(work, outcome, production.is_some());
                inner.set_busy(id, false);
                if let Some(news) = news {
                    inner.tell(id, &session, &place, news);
                }
                let mut state = inner.state.lock();
                state.is_dirty = true;
                inner.work.notify_all();
                drop(state);
                is_good
            });
            return;
        }

        let kind = match &session.lock().phase {
            Phase::Conflict(theirs) => Some(NoticeKind::Conflict {
                reason: theirs.reason.clone(),
                can_overwrite: theirs.is_replaceable(),
            }),
            Phase::InPlace(_, reason) => Some(NoticeKind::InPlace { reason: reason.clone() }),
            Phase::Failed(_, reason) => Some(NoticeKind::Failed { reason: reason.clone() }),
            Phase::Pending(_, reason) => Some(NoticeKind::Pending { reason: reason.clone() }),
            Phase::Confirm(_) => Some(NoticeKind::Confirm {
                production: production.unwrap_or_default(),
                changes: String::new(),
            }),
            Phase::Clean | Phase::Checking(_) | Phase::Writing(_) => None,
        };
        self.show(id, kind, &session, &place, is_diff_shown);
    }

    fn set_busy(&self, id: u64, is_busy: bool) {
        let mut state = self.state.lock();
        if let Some(open) = state.open.iter_mut().find(|open| open.id == id) {
            open.is_busy = is_busy;
            if is_busy {
                open.is_diff_shown = false;
            }
        }
    }

    /// Update the notice of a file.
    fn show(
        &self,
        id: u64,
        kind: Option<NoticeKind>,
        session: &Mutex<Session>,
        place: &Place,
        is_diff_shown: bool,
    ) {
        let (revision, name, versions) = {
            let session = session.lock();
            let needs_versions = is_diff_shown || matches!(kind, Some(NoticeKind::Confirm { .. }));
            let versions = needs_versions.then(|| session.versions()).flatten();
            (session.revision, name_of(&session.path), versions)
        };
        // Nothing to do if this is known already.
        let is_known = {
            let state = self.state.lock();
            let old = state.notices.iter().find(|notice| notice.id == id);
            match (old, &kind) {
                (None, None) => true,
                (Some(old), Some(kind)) => {
                    std::mem::discriminant(&old.kind) == std::mem::discriminant(kind)
                        && old.revision == revision
                        && old.diff.is_some() == is_diff_shown
                        && matches!(kind, NoticeKind::Confirm { .. } | NoticeKind::Uploading)
                },
                (Some(old), None) => !old.kind.is_question() && old.kind != NoticeKind::Uploading,
                _ => false,
            }
        };
        if is_known {
            return;
        }
        let kind = match kind {
            Some(NoticeKind::Confirm { production, .. }) => {
                let changes = versions.as_ref().map(|(old, new)| diff::summary(old, new));
                Some(NoticeKind::Confirm { production, changes: changes.unwrap_or_default() })
            },
            kind => kind,
        };
        let diff = versions.filter(|_| is_diff_shown);
        let diff = diff.map(|(old, new)| Arc::new(diff::lines(&old, &new)));

        let mut state = self.state.lock();
        let old = state.notices.iter().position(|notice| notice.id == id);
        let Some(kind) = kind else {
            old.map(|index| state.notices.remove(index));
            drop(state);
            self.wake();
            return;
        };
        let since = Instant::now();
        let host = place.label.clone();
        let notice = Notice { id, revision, kind, name, host, diff, since };
        match old {
            Some(index) => {
                let old = &mut state.notices[index];
                // Still the same question, with or without the comparison.
                let is_same = old.revision == notice.revision && old.kind == notice.kind;
                let since = if is_same { old.since } else { since };
                let notice = Notice { since, ..notice };
                if notice == *old {
                    return;
                }
                *old = notice;
            },
            None => state.notices.push(notice),
        }
        drop(state);
        self.wake();
    }

    /// Tell what happened to a file.
    fn tell(&self, id: u64, session: &Mutex<Session>, place: &Place, news: News) {
        let name = name_of(&session.lock().path);
        let title = match &news {
            News::Uploaded(path) => {
                let text = format!("uploaded to {}", String::from_utf8_lossy(path));
                let mut state = self.state.lock();
                state.notices.retain(|notice| notice.id != id);
                state.notices.push(Notice {
                    id,
                    revision: 0,
                    kind: NoticeKind::Done { text },
                    name,
                    host: place.label.clone(),
                    diff: None,
                    since: Instant::now(),
                });
                drop(state);
                self.wake();
                return;
            },
            News::Conflict(reason) => format!("{name} was not uploaded: {reason}"),
            News::Failed(reason) => format!("{name} was not uploaded: {reason}"),
            News::Pending(reason) => format!("{name} is not uploaded yet: {reason}"),
        };
        // The user is looking at the program they saved it in.
        crate::claritty::overlay::notify(title, format!("On {}", place.label));
    }

    /// Keep what is only here, delete the rest.
    fn shut_down(&self) {
        let (channels, open) = {
            let mut state = self.state.lock();
            state.is_closed = true;
            state.watcher = None;
            self.work.notify_all();
            (std::mem::take(&mut state.channels), std::mem::take(&mut state.open))
        };
        for (_, channel) in channels {
            channel.close();
        }
        for open in open {
            open.channel.close();
            // An upload that is going on still has the file itself, not its directory.
            let directory = open.session.lock().directory().to_owned();
            if let Some(directories) = &self.directories {
                rescue(&directory, directories);
            }
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.shut_down();
    }
}

impl State {
    /// Get told about changes in a directory.
    fn watch(&mut self, inner: &Arc<Inner>, directory: &Path) {
        if self.watcher.is_none() {
            let inner = Arc::downgrade(inner);
            let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
                // Looking at a file causes some as well.
                if event.is_ok_and(|event| event.kind.is_access()) {
                    return;
                }
                if let Some(inner) = inner.upgrade() {
                    inner.state.lock().is_dirty = true;
                    inner.work.notify_all();
                }
            });
            self.watcher = watcher.map_err(|err| info!("Cannot watch files: {err}")).ok();
        }
        if let Some(watcher) = &mut self.watcher
            && let Err(err) = watcher.watch(directory, RecursiveMode::NonRecursive)
        {
            info!("Cannot watch {}: {err}", directory.display());
            // Look at all of them often then.
            self.watcher = None;
        }
    }
}

/// Last part of a path, to show.
fn name_of(path: &[u8]) -> String {
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or_default();
    let name = String::from_utf8_lossy(name);
    name.chars().take(60).map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

/// The local time, for names of files.
fn stamp() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let seconds = now.map_or(0, |now| now.as_secs() as i64);
    let (year, month, day, hour, minute) = local_time_parts(seconds);
    // Offsets of time zones are whole minutes.
    let second = seconds.rem_euclid(60);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// Copy a file into a directory here, without replacing anything. Returns its path.
fn copy(
    agent: &mut Agent,
    path: &Path,
    directory: Option<&Path>,
    max: u64,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, Error> {
    let directory = directory.ok_or_else(|| io::Error::other("there is no directory for it"))?;
    fs::create_dir_all(directory)?;
    let name = local_name(bytes(path));
    let (stem, extension) = match name.rfind('.').filter(|index| *index > 0) {
        Some(index) => name.split_at(index),
        None => (name.as_str(), ""),
    };
    let mut created = None;
    for number in 1..1000 {
        let name = if number == 1 { name.clone() } else { format!("{stem} ({number}){extension}") };
        let path = directory.join(name);
        match File::options().write(true).create_new(true).open(&path) {
            Ok(file) => {
                created = Some((path, file));
                break;
            },
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err.into()),
        }
    }
    let (target, file) = created.ok_or_else(|| io::Error::other("there is no name left for it"))?;
    let result = session::fetch(
        agent,
        bytes(path),
        max,
        progress,
        &mut |bytes| (&file).write_all(bytes),
        &mut || {
            file.set_len(0)?;
            io::Seek::rewind(&mut &file)
        },
    );
    match result {
        Ok(_) => Ok(target),
        Err(err) => {
            let _ = fs::remove_file(target);
            Err(err)
        },
    }
}

/// Split a command into words. There is no shell, only quotes.
pub fn split_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            (c, Some(open)) if c == open => quote = None,
            ('\\', None | Some('"')) => word.get_or_insert_default().push(chars.next()?),
            (c, Some(_)) => word.get_or_insert_default().push(c),
            ('"' | '\'', None) => {
                quote = Some(c);
                word.get_or_insert_default();
            },
            (c, None) if c.is_whitespace() => words.extend(word.take()),
            (c, None) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    (quote.is_none() && !words.is_empty()).then_some(words)
}

/// The program that opens a file, and its arguments.
fn opener(
    template: Option<&[String]>,
    place: &Place,
    path: &Path,
    file: &Path,
    line: Option<u32>,
) -> Vec<String> {
    let file = file.to_string_lossy();
    let Some(template) = template else {
        let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        return vec![program.into(), file.into()];
    };
    let values = [
        ("{file}", file.to_string()),
        ("{host}", place.host.clone().unwrap_or_default()),
        ("{user}", place.user.clone().unwrap_or_default()),
        ("{path}", path.to_string_lossy().into_owned()),
        ("{line}", line.unwrap_or(1).to_string()),
    ];
    // In one go, as a value can have something like this in it.
    let fill = |word: &String| {
        let mut rest = word.as_str();
        let mut filled = String::new();
        while let Some(start) = rest.find('{') {
            filled.push_str(&rest[..start]);
            rest = &rest[start..];
            let value = values.iter().find(|(name, _)| rest.starts_with(name));
            let (length, value) = value.map_or((1, "{"), |(name, value)| (name.len(), value));
            filled.push_str(value);
            rest = &rest[length..];
        }
        filled + rest
    };
    let mut words: Vec<_> = template.iter().map(fill).collect();
    if !template.iter().any(|word| word.contains("{file}")) {
        words.push(file.into());
    }
    words
}

/// Open a copy, without waiting for the program.
fn launch(
    inner: &Arc<Inner>,
    id: u64,
    settings: &Settings,
    place: &Place,
    path: &Path,
    file: &Path,
    line: Option<u32>,
) {
    let words = opener(settings.open.as_deref(), place, path, file, line);
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // It stays when Claritty ends.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let started = Instant::now();
    let inner = inner.clone();
    let (label, name) = (place.label.clone(), name_of(bytes(path)));
    let fail = move |reason: String| {
        let mut state = inner.state.lock();
        state.last_id += 1;
        let id = state.last_id;
        let text = format!("{} could not open it: {reason}", words[0]);
        let kind = NoticeKind::Error { text };
        let since = Instant::now();
        state.notices.push(Notice { id, revision: 0, kind, name, host: label, diff: None, since });
        drop(state);
        inner.wake();
    };
    debug!("Opening remote file {id}");
    match command.spawn() {
        Ok(mut child) => {
            let wait = move || {
                let status = child.wait();
                if let Ok(status) = status
                    && !status.success()
                    && started.elapsed() < LAUNCHED
                {
                    fail(status.to_string());
                }
            };
            let _ = thread::Builder::new().name("claritty remote opener".into()).spawn(wait);
        },
        Err(err) => fail(err.to_string()),
    }
}

/// Keep the copy in a directory if it was not uploaded, and delete the directory.
fn rescue(directory: &Path, directories: &Directories) -> Option<PathBuf> {
    if !session::is_unsaved(directory) {
        let _ = fs::remove_dir_all(directory);
        return None;
    }
    let file = session::copy_in(directory)?;
    let origin = fs::read(directory.join(session::ORIGIN)).unwrap_or_default();
    let keep = || -> io::Result<PathBuf> {
        create_directory(&directories.unsaved)?;
        let target = (1..1000).map(|number| {
            let number = if number == 1 { String::new() } else { format!("-{number}") };
            directories.unsaved.join(stamp() + &number)
        });
        let target = target.into_iter().find(|path| !path.exists());
        let target = target.ok_or_else(|| io::Error::other("no name left"))?;
        create_directory(&target)?;
        let kept = target.join(file.file_name().unwrap_or_default());
        fs::copy(&file, &kept)?;
        fs::write(target.join("from"), &origin)?;
        Ok(kept)
    };
    match keep() {
        Ok(kept) => {
            let origin = String::from_utf8_lossy(&origin).into_owned();
            warn!("{origin} was not uploaded, it is in {}", kept.display());
            let title = format!("{} was not uploaded", name_of(origin.as_bytes()));
            crate::claritty::overlay::notify(title, format!("It is in {}", kept.display()));
            let _ = fs::remove_dir_all(directory);
            Some(kept)
        },
        Err(err) => {
            warn!("Cannot keep {}: {err}", file.display());
            None
        },
    }
}

/// Look after what earlier processes left, once and in another thread.
pub fn sweep_once(directories: Directories) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = thread::Builder::new().spawn(move || sweep(&directories));
    });
}

/// Look after copies of a Claritty that did not end properly.
pub fn sweep(directories: &Directories) {
    for entry in fs::read_dir(&directories.copies).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let process = name.to_str().and_then(|name| name.split_once('-')).map(|(pid, _)| pid);
        let Some(process) = process.and_then(|pid| pid.parse::<i32>().ok()) else { continue };
        if !is_running(process) {
            rescue(&entry.path(), directories);
        }
    }
}

#[cfg(unix)]
fn is_running(process: i32) -> bool {
    // SAFETY: signal 0 only asks.
    let result = unsafe { libc::kill(process, 0) };
    result == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn is_running(_: i32) -> bool {
    true
}
