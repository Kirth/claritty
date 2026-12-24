//! The status bar: where the shell is, and what it is doing.
//!
//! The bar has a row of the window for itself, which the grid does not get, see
//! [`SizeInfo::reserve_status_bar`](crate::display::SizeInfo::reserve_status_bar). Programs see a
//! smaller terminal, and nothing in it is covered. From the edge of the window towards the grid
//! come the status bar, the message bar and the search. At the top there is only the status bar.
//!
//! - **[Model](model)** is what there is to say, and what is left out if there is no room.
//! - **[Drawing](view)** puts it on the screen.
//! - **[Worker]** is a thread for everything that has to wait: the state of the [`git`] repository,
//!   and the history that knows how long a command usually takes.
//!
//! The layer copies what changed out of the terminal, which is nothing in most frames. It causes
//! a frame when the worker has an answer, once per second while a command runs, and once per
//! minute if there is a clock. Otherwise it waits for others to cause them. The state of the
//! repository is asked for when the directory changes, when a command finished, when the shell
//! reports another branch, and when the window gets the focus.
//!
//! What the shell integration reports about the environment, which it does at every prompt, needs
//! no thread. That is the branch, which shows until the thread has read it as well, and the same
//! [badges] that [context rows](super::context) have. Another one has to be added there.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::Rect;
use log::{Level, log_enabled, trace};
use winit::keyboard::{Key, ModifiersState};

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{
    BlockId, BlockState, CommandRecord, RowKind, ScopeId, ScopeKind, ScopeLevel, ShellEnvironment,
    WorkingDirectory,
};
use claritty_store::local_hostname;

use crate::claritty::history_cli::local_time_parts;
use crate::claritty::overlay::blocks::{elapsed, until_next_second};
use crate::claritty::overlay::context::badges;
use crate::claritty::overlay::links::command::{Editor, Place};
use crate::claritty::overlay::links::menu::{self, Header, Item as MenuItem};
use crate::claritty::overlay::links::reader::Reader;
use crate::claritty::overlay::links::resolve::{Kind, Target};
use crate::claritty::overlay::links::{Prompt, carry_out, editor, is_local};
use crate::claritty::overlay::{FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker};
use crate::claritty::recorder::{Listener, RecorderState};
use crate::config::{Action, BindingKey, UiConfig};
use crate::event::EventProxy;

mod config;
mod git;
mod model;
mod notification;
mod remote;
mod view;
mod worker;

pub use config::{BarPosition, StatusBarConfig};
pub use notification::notify;

use config::SegmentName;
use git::{Head, Status};
use model::{Badge, Click, Lines, Model, Notify, Recording, State, breadcrumbs};
use worker::{Request, Response, Usual, Worker};

/// Commands running for less than this do not show, so quick ones do not flash.
const MIN_RUNNING: Duration = Duration::from_millis(300);

/// Commands running for less than this are not looked up in the history.
const MIN_USUAL: Duration = Duration::from_secs(1);

/// How long the state of a repository may be out of date before it looks like that.
const MAX_STALE: Duration = Duration::from_millis(100);

/// Added to delays, so that a frame is never a bit too early.
const MARGIN: Duration = Duration::from_millis(10);

/// Most characters of a command to show.
const MAX_COMMAND: usize = 300;

/// Most rows searched per frame for the start of the output.
const MAX_ROWS: i32 = 20_000;

pub struct StatusBarLayer {
    config: StatusBarConfig,
    /// Changed by [`Self::toggle`], otherwise as configured.
    enabled: bool,
    /// Key bound to [`Action::NotifyWhenDone`].
    notify_key: Option<String>,

    history_enabled: bool,
    history_path: PathBuf,
    redact: Vec<String>,

    /// Run `cd` instead of only putting it at the prompt.
    execute: bool,
    editor: Editor,

    local_host: Option<String>,
    home: Option<PathBuf>,

    reader: Reader,
    waker: Option<OverlayWaker>,
    worker: Option<Worker>,
    /// Causes a frame when recording starts or fails.
    recorder: Option<Arc<Listener>>,

    /// Where to draw, as of the last frame.
    area: Option<Rect>,

    /// What the shell last reported, the command that was running then, and in which scope.
    context: (Option<WorkingDirectory>, Option<BlockId>, ScopeId),
    /// Directory on this machine whose repository is of interest.
    repository_directory: Option<PathBuf>,
    host: Option<model::Host>,
    /// Color of the rule matching the host.
    host_color: Option<egui::Color32>,
    directory: Vec<model::Crumb>,
    git: GitState,

    /// The running command has a shell somewhere else, which reports nothing.
    is_command_remote: bool,
    /// The shell in the innermost scope reported nothing yet.
    is_scope_silent: bool,
    /// One of the scopes is a Nix shell.
    is_in_nix_scope: bool,
    /// Last report of the shell, `None` to look at it again.
    environment: Option<ShellEnvironment>,
    badges: Vec<Badge>,
    /// Name of the host or context that is production, while commands would run there.
    production: Option<String>,

    finished: Option<Finished>,
    running: Option<Running>,
    /// Command that was asked to tell when it is done.
    notify: Option<BlockId>,
    focused: bool,

    /// To be sent to the worker once the terminal is not locked anymore.
    requests: Vec<Request>,

    /// Click to be carried out with a look at the terminal.
    clicked: Option<Click>,
    /// What it caused.
    ready: Vec<OverlayAction>,
    menu: Option<Menu>,
    /// The prompt as of the last frame, while there is a menu.
    prompt: Prompt,
    /// Where the shell is, as of the same time.
    place: Place,
}

#[derive(Default)]
struct GitState {
    head: Option<Head>,
    status: Option<Status>,
    /// The last attempt to get the status failed.
    is_status_old: bool,
    /// When it was asked for, while there is no answer.
    pending: Option<Instant>,
    /// Number of the last request, answers to others are ignored.
    generation: u64,
}

#[derive(Clone, Copy)]
struct Finished {
    block: BlockId,
    exit_code: Option<i32>,
    duration: Option<Duration>,
}

struct Running {
    block: BlockId,
    /// First line of the command.
    shown: String,
    command: String,
    directory: Option<PathBuf>,
    host: Option<String>,
    started_at: Option<SystemTime>,
    /// `None` before it is known.
    usual: Option<Option<Duration>>,
    /// Usual duration was asked for.
    asked: bool,
    output: Output,
}

/// Where the output of the running command starts.
#[derive(Default)]
struct Output {
    /// Line in the grid, and the size of the history and number of columns at that time.
    start: Option<(Line, usize, usize)>,
    /// The start is gone.
    evicted: bool,
    lines: Option<Lines>,
}

/// Menu of a directory.
struct Menu {
    target: Target,
    anchor: Rect,
    selected: usize,
}

impl Output {
    /// Count the lines, which takes as long as looking at those printed since the last frame.
    fn update<T>(&mut self, terminal: &Term<T>, block: BlockId) {
        // The other screen has no history.
        if terminal.mode().contains(TermMode::ALT_SCREEN) {
            self.lines = None;
            return;
        }

        let grid = terminal.grid();
        let cursor = grid.cursor.point;
        let top = grid.topmost_line();
        if !self.evicted {
            let (history, columns) = (terminal.history_size(), terminal.columns());
            // Without a full history the lines move by as many as it grew.
            let expected = match self.start {
                Some((line, old_history, old_columns)) if old_columns == columns => {
                    line - history.saturating_sub(old_history)
                },
                _ => cursor.line,
            };
            let expected = expected.max(top).min(grid.bottommost_line());
            let end = (expected.0 - MAX_ROWS).max(top.0);
            let starts = |line: &Line| {
                let mut marks = terminal.row_marks(*line, *line);
                marks.any(|(_, mark)| mark.block == block && mark.kind == RowKind::Output)
            };
            let found = (end..=expected.0).rev().map(Line).find(starts);
            // Either it scrolled out of the history or the screen was cleared.
            self.evicted = found.is_none();
            self.start = found.map(|line| (line, history, columns));
        }

        let start = self.start.map_or(top, |(line, ..)| line);
        let count = (cursor.line.0 - start.0).max(0) as usize + usize::from(cursor.column.0 > 0);
        self.lines = Some(Lines { count, more: self.evicted });
    }
}

impl StatusBarLayer {
    pub fn new(config: &UiConfig) -> Self {
        Self {
            config: config.status_bar.clone(),
            enabled: config.status_bar.enabled,
            notify_key: notify_key(config),
            history_enabled: config.history.enabled,
            history_path: config.history.database_path(),
            redact: config.history.redact.clone(),
            execute: config.links.execute,
            editor: editor(config),
            local_host: local_hostname(),
            home: home::home_dir(),
            reader: Reader::default(),
            waker: None,
            worker: None,
            recorder: None,
            area: None,
            context: (None, None, ScopeId::ROOT),
            repository_directory: None,
            host: None,
            host_color: None,
            directory: Vec::new(),
            git: GitState::default(),
            is_command_remote: false,
            is_scope_silent: false,
            is_in_nix_scope: false,
            environment: None,
            badges: Vec::new(),
            production: None,
            finished: None,
            running: None,
            notify: None,
            focused: true,
            requests: Vec::new(),
            clicked: None,
            ready: Vec::new(),
            menu: None,
            prompt: Prompt::default(),
            place: Place::default(),
        }
    }

    /// Where the bar needs a row, if it is to be shown.
    pub fn position(&self) -> Option<BarPosition> {
        self.enabled.then_some(self.config.position)
    }

    /// Show or hide the bar, until the configuration says something else.
    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
    }

    /// Tell when the running command is done, or do not. Returns whether there is one.
    pub fn toggle_notify(&mut self) -> bool {
        let Some(running) = &self.running else { return false };
        self.notify = (self.notify != Some(running.block)).then_some(running.block);
        true
    }

    /// A command finished. Returns whether the user was notified.
    ///
    /// This does not wait for a frame, as there may be none while nobody can see the window.
    pub fn command_finished(&mut self, record: &CommandRecord, focused: bool) -> bool {
        let is_asked_for = self.notify.take_if(|block| *block == record.block).is_some();
        let is_long =
            self.config.notify_after().is_some_and(|notify_after| record.duration >= notify_after);
        let notify = is_asked_for || (is_long && !focused);
        if notify {
            notification::send(record, &self.redact);
        }
        notify
    }

    /// Copy what changed out of the terminal.
    fn update<T>(&mut self, terminal: &Term<T>, frame: &FrameInfo) {
        self.update_running(terminal);

        self.area = frame.status_bar;
        if self.area.is_none() {
            // Start over when the bar is back.
            self.context = (None, None, ScopeId::ROOT);
            self.environment = None;
            self.finished = None;
            self.menu = None;
            self.clicked = None;
            return;
        }

        self.production = terminal.production();
        self.receive();
        let mut refresh = self.update_finished(terminal);
        refresh |= self.update_context(terminal);
        refresh |= terminal.is_focused && !self.focused;
        self.focused = terminal.is_focused;
        let is_other_branch = self.update_environment(terminal);
        if refresh || is_other_branch {
            self.request_git();
        }
        // The latest of what the shell and the worker say counts. The worker cannot read the
        // repositories of other hosts.
        if is_other_branch || self.repository_directory.is_none() {
            self.use_reported_branch();
        }

        if let Some(running) = &mut self.running {
            running.output.update(terminal, running.block);
        }

        if self.clicked.is_some() || self.menu.is_some() {
            self.prompt = Prompt::of(terminal, self.local_host.as_deref());
            self.place = Place::of(terminal, self.local_host.as_deref(), self.home.as_deref());
        }
        if let Some(click) = self.clicked.take() {
            self.carry_out(terminal, click);
        }
    }

    fn update_running<T>(&mut self, terminal: &Term<T>) {
        let running = terminal.blocks().active();
        let Some(block) = running.filter(|block| block.state == BlockState::Running) else {
            self.running = None;
            return;
        };
        if self.running.as_ref().is_some_and(|running| running.block == block.id) {
            return;
        }
        let command = block.command.as_deref().unwrap_or_default().trim();
        let mut lines = command.lines();
        let line = lines.next().unwrap_or_default();
        let mut shown: String =
            line.chars().map(|c| if c.is_control() { ' ' } else { c }).take(MAX_COMMAND).collect();
        if lines.next().is_some() {
            shown.push_str(" …");
        }
        self.running = Some(Running {
            block: block.id,
            shown,
            command: command.into(),
            directory: block.cwd.clone(),
            host: block.host.clone(),
            started_at: block.started_at,
            usual: None,
            asked: false,
            output: Output::default(),
        });
    }

    /// Look at the last finished command. Returns whether it is another one.
    fn update_finished<T>(&mut self, terminal: &Term<T>) -> bool {
        let Some(block) = terminal.blocks().last_finished() else { return false };
        if self.finished.is_some_and(|finished| finished.block == block.id) {
            return false;
        }
        let (exit_code, duration) = (block.exit_code, block.duration);
        self.finished = Some(Finished { block: block.id, exit_code, duration });
        true
    }

    /// Look at where the shell is. Returns whether that is somewhere else now.
    fn update_context<T>(&mut self, terminal: &Term<T>) -> bool {
        let directory = terminal.working_directory();
        let running = self.running.as_ref().map(|running| running.block);
        let scope = terminal.current_scope();
        // While nothing is known about it the command that opened it is still the active block.
        let is_silent =
            terminal.blocks().active().is_some_and(|block| block.state == BlockState::Scope);
        if self.context.0.as_ref() == directory
            && (self.context.1, self.context.2) == (running, scope.id)
            && self.is_scope_silent == is_silent
        {
            return false;
        }
        self.context = (directory.cloned(), running, scope.id);
        self.is_scope_silent = is_silent;
        self.is_in_nix_scope = scope.chain.iter().any(|level| level.kind == ScopeKind::Nix);

        let is_shell_local =
            is_local(directory.and_then(|directory| directory.host.as_deref()), self.local_host());
        let block = running.and_then(|block| terminal.block(block));
        // A command in a remote shell is where that is, unless it connects to yet another one.
        let destination = block.and_then(remote::block_destination);
        let is_scope_remote = scope.chain.iter().any(|level| level.kind.is_remote());
        let is_command_remote = destination.is_some()
            || block
                .is_some_and(|block| !is_scope_remote && self.reader.is_remote(terminal, block))
            || (is_silent && scope.is_remote());
        self.is_command_remote = is_command_remote;
        let is_shell_local = is_shell_local && !is_scope_remote;

        // A command that connects somewhere matters more than where it was started.
        let destination = match block.filter(|_| is_command_remote) {
            Some(_) => Some(destination.unwrap_or_else(|| "remote".into())),
            None if !scope.chain.is_empty() => None,
            None => directory.and_then(|directory| directory.host.as_deref()).and_then(|host| {
                let destination = || {
                    remote::find_destination(terminal, host)
                        .unwrap_or_else(|| host.chars().filter(|c| !c.is_control()).collect())
                };
                (!is_shell_local).then(destination)
            }),
        };
        let reported = directory.and_then(|directory| directory.host.as_deref());
        let reported = reported.filter(|_| !is_shell_local && !is_command_remote);
        self.set_host(&scope.chain, destination, reported);

        // There is no telling what the directory is over there.
        let directory = directory.filter(|_| !is_command_remote);
        self.directory = directory.map_or_else(Vec::new, |directory| {
            breadcrumbs(&directory.path, self.home.as_deref(), is_shell_local)
        });

        let directory = directory.filter(|_| is_shell_local).map(|directory| &directory.path);
        if directory == self.repository_directory.as_ref() {
            return false;
        }
        self.repository_directory = directory.cloned();
        true
    }

    /// Look at what the shell says about its environment. Returns whether the branch is another
    /// one.
    fn update_environment<T>(&mut self, terminal: &Term<T>) -> bool {
        let environment = terminal.shell_environment();
        if self.environment.as_ref() == Some(environment) {
            return false;
        }
        let badges = badges(environment, &self.config.warn_contexts).into_iter();
        self.badges = badges
            .map(|badge| Badge {
                label: badge.label.into(),
                value: badge.value,
                is_warning: badge.warn,
            })
            .collect();
        let is_other_branch = self.reported_branch() != environment.branch.as_deref();
        self.environment = Some(environment.clone());
        is_other_branch
    }

    fn reported_branch(&self) -> Option<&str> {
        self.environment.as_ref()?.branch.as_deref()
    }

    /// Show the branch the shell reported, without waiting for the worker.
    fn use_reported_branch(&mut self) {
        let shown = self.git.head.as_ref().map(|head| head.name.as_str());
        let branch = self.reported_branch().filter(|_| !self.is_command_remote);
        if branch == shown {
            return;
        }
        let root = self.git.head.as_ref().map(|head| &head.root);
        let root = root.or(self.repository_directory.as_ref()).cloned().unwrap_or_default();
        let head = branch.map(|branch| Head::reported(root, branch));
        self.git.set_head(head);
    }

    fn local_host(&self) -> Option<&str> {
        self.local_host.as_deref()
    }

    /// Show the scopes in `chain`, and in those a host as `name` if there is one. The innermost host
    /// calls itself `reported`.
    fn set_host(&mut self, chain: &[ScopeLevel], name: Option<String>, reported: Option<&str>) {
        let mut outer: Vec<_> = chain.iter().map(ToString::to_string).collect();
        let level =
            chain.iter().rev().find(|level| level.host.is_some()).filter(|_| name.is_none());
        let known = level.into_iter().flat_map(|level| {
            [Some(level.label.as_str()), level.host.as_deref(), level.address.as_deref()]
        });
        let known: Vec<_> = known.flatten().map(ToOwned::to_owned).collect();
        let Some(name) = name.or_else(|| outer.pop()) else {
            self.host = None;
            return;
        };
        let names = [name.as_str(), remote::host_of(&name)].into_iter().chain(reported);
        let names = names.chain(known.iter().map(String::as_str));
        let rule = self.config.host_rule(names);
        let label = rule.and_then(|rule| rule.label.clone()).filter(|label| !label.is_empty());
        let highlighted = rule.is_some();
        self.host_color = rule.and_then(|rule| rule.color).map(|color| {
            let (r, g, b) = color.as_tuple();
            egui::Color32::from_rgb(r, g, b)
        });
        self.host = Some(model::Host { outer, name, label, highlighted });
    }

    /// Ask for the state of the repository.
    fn request_git(&mut self) {
        self.git.generation += 1;
        let directory = self.repository_directory.as_ref();
        let Some(directory) = directory.filter(|_| self.config.shows(SegmentName::Git)) else {
            self.git = GitState { generation: self.git.generation, ..Default::default() };
            return;
        };
        let at = Instant::now();
        self.git.pending.get_or_insert(at);
        let generation = self.git.generation;
        self.requests.push(Request::Git { directory: directory.clone(), generation, at });
    }

    /// Take the answers of the worker.
    fn receive(&mut self) {
        while let Some(response) = self.worker.as_ref().and_then(Worker::try_recv) {
            self.answer(response);
        }
    }

    fn answer(&mut self, response: Response) {
        match response {
            Response::Head { generation, head } if generation == self.git.generation => {
                self.git.set_head(head);
            },
            Response::Git { generation, head, status } if generation == self.git.generation => {
                self.git.set_head(head);
                self.git.pending = None;
                self.git.is_status_old = status.is_none();
                self.git.status = status.or(self.git.status);
            },
            Response::Usual { block, duration } => {
                if let Some(running) = &mut self.running
                    && running.block == block
                {
                    running.usual = Some(duration);
                }
            },
            // There will be another answer.
            Response::Head { .. } | Response::Git { .. } => (),
        }
    }

    /// Hand requests to the worker.
    fn flush(&mut self) {
        if self.requests.is_empty() {
            return;
        }
        if self.worker.is_none() {
            self.worker = self.waker.clone().and_then(|waker| Worker::spawn(move || waker.wake()));
        }
        for request in self.requests.drain(..) {
            if let Some(worker) = &self.worker {
                worker.send(request);
            }
        }
    }

    /// Do what a click asked for.
    fn carry_out<T>(&mut self, terminal: &Term<T>, click: Click) {
        match click {
            Click::ChangeDirectory(path) => {
                // Without a prompt there is nowhere to put the command.
                if self.prompt.is_showing
                    && let Some(target) = directory_target(path)
                {
                    let runs = self.execute && self.prompt.is_empty;
                    let item = MenuItem::ChangeDirectory;
                    let ready = &mut self.ready;
                    carry_out(item, &target, None, &self.editor, &self.place, runs, ready);
                }
            },
            Click::ScrollTo(block) => self.ready.extend(scroll_to(terminal, block)),
            Click::ToggleNotify => {
                self.toggle_notify();
            },
            Click::ToggleHistory => self.ready.push(OverlayAction::ToggleHistory),
        }
    }

    /// Everything there is to show at the moment.
    fn model(&self) -> Model {
        let shows = |segment| self.config.shows(segment);

        let git = self.git.head.as_ref().filter(|_| shows(SegmentName::Git)).map(|head| {
            let is_late = self.git.pending.is_some_and(|since| since.elapsed() >= MAX_STALE);
            let status = self.git.status.unwrap_or_default();
            model::Git {
                head: head.name.clone(),
                is_detached: head.is_detached,
                ahead: status.ahead,
                behind: status.behind,
                changed: status.changed,
                is_stale: is_late && self.reported_branch() != Some(head.name.as_str()),
                is_count_stale: is_late || self.git.is_status_old,
            }
        });

        let recording = match RecorderState::current() {
            _ if !self.history_enabled => Recording::Off,
            RecorderState::Unavailable => Recording::Unavailable,
            // It takes a moment to open the database.
            RecorderState::Starting | RecorderState::Recording => Recording::On,
        };

        Model {
            production: self.production.clone(),
            host: self.host.clone().filter(|_| shows(SegmentName::Host)),
            directory: if shows(SegmentName::Directory) {
                self.directory.clone()
            } else {
                Vec::new()
            },
            git,
            badges: if shows(SegmentName::Environment) && !self.is_command_remote {
                // The scope says so already.
                let is_known = |badge: &&Badge| self.is_in_nix_scope && badge.label == "nix";
                self.badges.iter().filter(|badge| !is_known(badge)).cloned().collect()
            } else {
                Vec::new()
            },
            state: if shows(SegmentName::State) { self.state() } else { State::None },
            recording: shows(SegmentName::Recording).then_some(recording),
            clock: shows(SegmentName::Clock).then(|| {
                let (.., hour, minute) = local_time_parts(unix_seconds());
                format!("{hour:02}:{minute:02}")
            }),
        }
    }

    fn state(&self) -> State {
        if let Some(running) = &self.running {
            let elapsed = elapsed(running.started_at);
            if elapsed >= MIN_RUNNING {
                return State::Running {
                    command: running.shown.clone(),
                    elapsed,
                    lines: running.output.lines,
                    usual: running.usual.flatten(),
                    notify: Notify {
                        is_on: self.notify == Some(running.block),
                        key: self.notify_key.clone(),
                    },
                };
            }
        }
        match self.finished {
            Some(Finished { block, exit_code, duration }) => {
                State::Finished { block, exit_code, duration }
            },
            None => State::None,
        }
    }

    /// Ask how long the running command usually takes, once it is worth it.
    fn request_usual(&mut self) {
        let Some(running) = self.running.as_mut().filter(|running| !running.asked) else { return };
        if !self.history_enabled
            || !self.config.shows(SegmentName::State)
            || elapsed(running.started_at) < MIN_USUAL
        {
            return;
        }
        running.asked = true;
        if let Some(directory) = running.directory.clone().filter(|_| !running.command.is_empty()) {
            self.requests.push(Request::Usual(Usual {
                block: running.block,
                database: self.history_path.clone(),
                command: running.command.clone(),
                directory,
                host: running.host.clone(),
            }));
        }
    }

    /// Time until the bar looks different, if nothing else happens.
    fn next_change(&self, model: &Model) -> Option<Duration> {
        let running = self.running.as_ref().filter(|_| self.config.shows(SegmentName::State));
        let timer = running.map(|running| {
            let elapsed = elapsed(running.started_at);
            match MIN_RUNNING.checked_sub(elapsed) {
                Some(rest) if !rest.is_zero() => rest + MARGIN,
                // Together with the chip of the block.
                _ => until_next_second(elapsed),
            }
        });
        let clock = model.clock.as_ref().map(|_| {
            let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            Duration::from_secs(60 - since.as_secs() % 60) + MARGIN
        });
        let stale = self.git.pending.filter(|_| self.git.head.is_some());
        let stale = stale.and_then(|since| MAX_STALE.checked_sub(since.elapsed()));
        let stale = stale.filter(|rest| !rest.is_zero()).map(|rest| rest + MARGIN);
        [timer, clock, stale].into_iter().flatten().min()
    }

    fn show_menu(
        &mut self,
        ctx: &egui::Context,
        frame: &FrameInfo,
        actions: &mut Vec<OverlayAction>,
    ) {
        let Some(Menu { target, anchor, selected }) = &mut self.menu else { return };
        let runs = self.execute && self.prompt.is_empty;
        let home = self.home.as_ref().and_then(|home| home.to_str());
        let header = Header::new(target, None, None, home);
        let items: Vec<_> = MenuItem::for_target(target, None, self.prompt.is_showing)
            .into_iter()
            .map(|item| (item, item.label(target, None, runs)))
            .collect();
        if let Some(item) = menu::show(ctx, frame, (*anchor, *anchor), header, &items, selected) {
            carry_out(item, target, None, &self.editor, &self.place, runs, actions);
            self.menu = None;
            ctx.request_repaint();
        }
    }
}

impl GitState {
    fn set_head(&mut self, head: Option<Head>) {
        // The numbers belong to a branch.
        if self.head != head {
            self.status = None;
        }
        self.head = head;
    }
}

impl OverlayLayer for StatusBarLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        let start = log_enabled!(Level::Trace).then(Instant::now);
        self.update(terminal, frame);
        if let Some(start) = start {
            trace!("Status bar prepared in {} ns", start.elapsed().as_nanos());
        }
    }

    fn visible(&self) -> bool {
        self.area.is_some()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        actions.append(&mut self.ready);
        let Some(area) = self.area else { return };
        self.request_usual();
        self.flush();

        let model = self.model();
        if let Some(delay) = self.next_change(&model) {
            ctx.request_repaint_after(delay);
        }
        let is_top = self.config.position == BarPosition::Top;
        let used = view::show(ctx, frame, area, is_top, &model, self.host_color);

        if let Some((click, is_menu, anchor)) = used {
            self.menu = None;
            match click {
                Click::ChangeDirectory(path) if is_menu => {
                    self.menu =
                        directory_target(path).map(|target| Menu { target, anchor, selected: 0 });
                    self.prompt = Prompt::default();
                },
                _ if is_menu => (),
                click => self.clicked = Some(click),
            }
            // The next frame looks at the terminal.
            ctx.request_repaint();
        } else {
            self.show_menu(ctx, frame, actions);
        }
    }

    fn close(&mut self) {
        self.menu = None;
    }

    fn on_escape(&mut self, _actions: &mut Vec<OverlayAction>) -> bool {
        self.menu.take().is_some()
    }

    fn captures_keyboard(&self) -> bool {
        self.menu.is_some()
    }

    fn on_grid_press(&mut self, _press: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        self.menu = None;
        false
    }

    fn on_terminal_input(&mut self) -> bool {
        // What was typed after the click may not be at the prompt yet.
        if matches!(self.clicked, Some(Click::ChangeDirectory(_))) {
            self.clicked = None;
        }
        false
    }

    fn config_changed(&mut self, config: &UiConfig) {
        if config.status_bar.enabled != self.config.enabled {
            self.enabled = config.status_bar.enabled;
        }
        self.config = config.status_bar.clone();
        self.notify_key = notify_key(config);
        self.history_enabled = config.history.enabled;
        self.history_path = config.history.database_path();
        self.redact = config.history.redact.clone();
        self.execute = config.links.execute;
        self.editor = editor(config);

        // Look at everything again: rules and segments may be others.
        self.context = (None, None, ScopeId::ROOT);
        self.environment = None;
        self.repository_directory = None;
        self.finished = None;
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        self.waker = Some(waker.clone());
        let waker = waker.clone();
        self.recorder = Some(Listener::for_state(move || waker.wake()));
    }
}

fn unix_seconds() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

fn directory_target(path: PathBuf) -> Option<Target> {
    let path = path.into_os_string().into_string().ok()?;
    Some(Target { path, kind: Kind::Directory })
}

/// Scroll the start of a block to the top, as far as possible.
fn scroll_to<T>(terminal: &Term<T>, block: BlockId) -> Option<OverlayAction> {
    if terminal.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let start = terminal.block_lines(block)?.start;
    let offset = (-start.0).clamp(0, terminal.history_size() as i32);
    let delta = offset - terminal.grid().display_offset() as i32;
    (delta != 0).then_some(OverlayAction::Scroll(Scroll::Delta(delta)))
}

/// Name of the key that toggles the notification, like `Ctrl+Shift+N`.
fn notify_key(config: &UiConfig) -> Option<String> {
    let mut bindings = config.key_bindings().iter();
    let binding = bindings.find(|binding| binding.action == Action::NotifyWhenDone)?;
    let key = match &binding.trigger {
        BindingKey::Keycode { key: Key::Character(key), .. } => key.to_uppercase(),
        BindingKey::Keycode { key: Key::Named(key), .. } => format!("{key:?}"),
        _ => return None,
    };
    let modifiers = [
        (ModifiersState::CONTROL, "Ctrl"),
        (ModifiersState::ALT, "Alt"),
        (ModifiersState::SHIFT, "Shift"),
        (ModifiersState::SUPER, "Super"),
    ];
    let held = modifiers.into_iter().filter(|(modifier, _)| binding.mods.contains(*modifier));
    let names: Vec<_> = held.map(|(_, name)| name.to_owned()).chain([key]).collect();
    Some(names.join("+"))
}

#[cfg(test)]
mod tests;
