//! Claritty: shells inside of shells.
//!
//! The wire format is in [`claritty_core::scope`]. The terminal has a stack of open scopes, with its
//! first shell at the bottom, and remembers some that were closed. How the marks of the shells in
//! them become blocks is a matter of [`super::blocks`].
//!
//! A scope is opened by the command that is running, its *header*. The block of that is in
//! [`BlockState::Scope`](claritty_core::BlockState::Scope) for as long as the scope is open, and
//! continues to run after that: `ssh a; ssh b` opens two scopes, one after the other.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use claritty_core::scope::ScopeEnter;
use claritty_core::{
    BlockId, ScopeId, ScopeKind, ScopeLevel, ScopeProgress, ScopeReason, ScopeTarget,
    ShellEnvironment, WorkingDirectory,
};

use crate::term::blocks::Active;
use crate::term::capture::Capture;

/// Most scopes open at once, including the first shell. Further ones are ignored.
pub const MAX_OPEN_SCOPES: usize = 16;

/// Most closed scopes to remember.
pub const MAX_CLOSED_SCOPES: usize = 256;

/// Most questions about a single scope that are answered. Its wrapper has one.
const MAX_ANSWERS: u8 = 4;

/// Most questions answered within [`ANSWER_PERIOD`]. Output can ask as well, by opening scopes just
/// for that.
const MAX_ANSWERS_PER_PERIOD: u32 = 16;
const ANSWER_PERIOD: Duration = Duration::from_secs(1);

/// Whether the shell of a scope reports its commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integration {
    /// Nothing was heard of it yet.
    Unknown,
    Present,
    /// It never did, or was said not to.
    Absent,
}

/// How a scope was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopeEnd {
    pub reason: ScopeReason,
    pub status: Option<i32>,
    pub duration: Duration,
}

/// A shell started from another one, or the first one.
#[derive(Debug, Clone)]
pub struct Scope {
    pub id: ScopeId,
    pub kind: ScopeKind,
    pub target: ScopeTarget,

    /// The scope it was opened in, `None` for the first shell.
    pub parent: Option<ScopeId>,

    /// Block of the command that opened it, `None` for the first shell.
    pub header: Option<BlockId>,

    /// All scopes from the outermost one to this, without the first shell.
    pub chain: Arc<[ScopeLevel]>,

    /// The shell was not announced, so `kind` and `target` come from the command line.
    pub is_inferred: bool,

    pub integration: Integration,

    /// Whether there is a connection, if that is known.
    pub is_connected: Option<bool>,

    pub entered_at: SystemTime,

    /// Commands that ran in it, and how many of them failed. Those in scopes within do not count.
    pub commands: u32,
    pub failures: u32,

    /// `None` while it is open.
    pub end: Option<ScopeEnd>,

    started: Instant,

    /// When the connection was made, as far as somebody said so.
    connected: Option<Instant>,

    /// What starts the shell on the other side of a connection was there.
    is_ready: bool,

    /// Questions about it that were answered.
    answers: u8,

    /// Identifiers in the wire format: as announced, and what the shell calls itself.
    announced: Option<String>,
    reported: Option<String>,
}

impl Scope {
    /// Whether its files are not those of the shell it was started from.
    pub fn is_remote(&self) -> bool {
        self.kind.is_remote()
    }

    /// Whether the shell said who it is, which it does at every prompt.
    pub(super) fn is_reporting(&self) -> bool {
        self.reported.is_some()
    }

    /// The connection was made.
    pub(super) fn connect(&mut self) {
        self.is_connected = Some(true);
        self.connected.get_or_insert_with(Instant::now);
    }

    /// The integration arrived where the shell is, which loads it if `will_report`.
    pub(super) fn ready(&mut self, will_report: bool, shell: Option<String>) {
        self.connect();
        self.is_ready = true;
        if will_report {
            self.integration = Integration::Present;
        } else if self.reported.is_none() {
            self.integration = Integration::Absent;
        }
        if self.kind == ScopeKind::Shell && self.target.name.is_none() {
            self.target.name = shell;
        }
    }

    /// How far it got, and the time since it was connected.
    fn progress(&self) -> (ScopeProgress, Duration) {
        let progress = if self.is_ready || self.reported.is_some() {
            ScopeProgress::Ready
        } else if self.connected.is_some() {
            ScopeProgress::Connected
        } else {
            ScopeProgress::None
        };
        (progress, self.connected.map(|connected| connected.elapsed()).unwrap_or_default())
    }

    /// The shell of the scope is there, and calls itself `id`.
    pub(super) fn report(&mut self, id: String, shell: Option<String>) {
        self.reported = Some(id);
        self.integration = Integration::Present;
        self.is_connected = self.is_connected.map(|_| true);
        // What it runs is of interest when there is nothing better to say.
        if self.kind == ScopeKind::Shell && self.target.name.is_none() {
            self.target.name = shell;
        }
    }
}

/// What the terminal knew about the shell around a scope.
#[derive(Debug, Clone, Default)]
pub(super) struct Surroundings {
    pub working_directory: Option<WorkingDirectory>,
    pub host: Option<String>,
    pub environment: Arc<ShellEnvironment>,
}

/// An open scope.
#[derive(Debug)]
pub(super) struct Frame {
    pub scope: Scope,
    pub outside: Surroundings,

    /// The header and its output so far, once there are blocks in the scope.
    pub suspended: Option<(Active, Option<Capture>)>,

    /// The shell in the scope reported a directory.
    pub has_directory: bool,
}

/// Scopes of a terminal.
#[derive(Debug)]
pub(super) struct Scopes {
    /// Never empty, the first one is that of the first shell.
    open: Vec<Frame>,
    closed: VecDeque<Scope>,
    next_id: u64,

    /// Start of the current [`ANSWER_PERIOD`], and the answers given in it.
    answers: Option<(Instant, u32)>,
}

impl Scopes {
    pub fn new() -> Self {
        let root = Scope {
            id: ScopeId::ROOT,
            kind: ScopeKind::Shell,
            target: ScopeTarget::default(),
            parent: None,
            header: None,
            chain: Arc::default(),
            is_inferred: false,
            integration: Integration::Unknown,
            is_connected: None,
            entered_at: SystemTime::now(),
            commands: 0,
            failures: 0,
            end: None,
            started: Instant::now(),
            connected: None,
            is_ready: false,
            answers: 0,
            announced: None,
            reported: None,
        };
        let outside = Surroundings::default();
        let root = Frame { scope: root, outside, suspended: None, has_directory: false };
        Self { open: vec![root], closed: VecDeque::new(), next_id: 1, answers: None }
    }

    /// Open scopes, outermost first.
    pub fn open(&self) -> impl DoubleEndedIterator<Item = &Scope> + ExactSizeIterator {
        self.open.iter().map(|frame| &frame.scope)
    }

    pub fn depth(&self) -> usize {
        self.open.len()
    }

    #[cfg(test)]
    pub fn closed(&self) -> usize {
        self.closed.len()
    }

    /// The innermost scope.
    pub fn top(&self) -> &Frame {
        &self.open[self.open.len() - 1]
    }

    pub fn top_mut(&mut self) -> &mut Frame {
        let last = self.open.len() - 1;
        &mut self.open[last]
    }

    pub fn get(&self, id: ScopeId) -> Option<&Scope> {
        let is_it = |scope: &&Scope| scope.id == id;
        self.open().rev().find(is_it).or_else(|| self.closed.iter().rev().find(is_it))
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Scope> {
        Some(&mut self.open.get_mut(index)?.scope)
    }

    /// Position of an open scope in the stack by an identifier of the wire format.
    pub fn position(&self, name: &str) -> Option<usize> {
        let is_name = |known: &Option<String>| known.as_deref() == Some(name);
        self.open().rposition(|scope| is_name(&scope.announced) || is_name(&scope.reported))
    }

    /// Answer to a question about an open scope by the identifier it was announced with, if there is
    /// one. That is all in it that is not from here, and consists of letters, digits, `-` and `_`.
    pub fn answer(&mut self, name: &str) -> Option<String> {
        let now = Instant::now();
        let (start, answers) = self
            .answers
            .filter(|(start, _)| now.duration_since(*start) < ANSWER_PERIOD)
            .unwrap_or((now, 0));
        let mut frames = self.open.iter_mut().rev();
        let scope = &mut frames.find(|frame| frame.scope.announced.as_deref() == Some(name))?.scope;
        if answers >= MAX_ANSWERS_PER_PERIOD || scope.answers >= MAX_ANSWERS {
            return None;
        }
        scope.answers += 1;
        self.answers = Some((start, answers + 1));
        let (progress, age) = scope.progress();
        let (progress, age) = (progress.name(), age.as_secs());
        Some(format!("\x1b]133;P;k=scope;id={name};state={progress};age={age}\x07"))
    }

    /// Whether a block is that of a command whose scope is still open.
    pub fn is_header(&self, block: BlockId) -> bool {
        self.open().any(|scope| scope.header == Some(block))
    }

    /// Open a scope that was announced.
    pub fn enter(&mut self, enter: ScopeEnter, header: BlockId, outside: Surroundings) -> ScopeId {
        let id = self.push(enter.kind, enter.target, header, outside);
        let scope = &mut self.top_mut().scope;
        scope.announced = Some(enter.id);
        scope.integration =
            if enter.may_report { Integration::Unknown } else { Integration::Absent };
        scope.is_connected = enter.is_pending.then_some(false);
        id
    }

    /// Open a scope that nobody announced.
    pub fn infer(
        &mut self,
        kind: ScopeKind,
        target: ScopeTarget,
        header: BlockId,
        outside: Surroundings,
    ) -> ScopeId {
        let id = self.push(kind, target, header, outside);
        self.top_mut().scope.is_inferred = true;
        id
    }

    fn push(
        &mut self,
        kind: ScopeKind,
        target: ScopeTarget,
        header: BlockId,
        outside: Surroundings,
    ) -> ScopeId {
        let id = ScopeId(self.next_id);
        self.next_id += 1;
        let parent = &self.top().scope;
        let level = ScopeLevel::new(kind, &target);
        let scope = Scope {
            id,
            kind,
            target,
            parent: Some(parent.id),
            header: Some(header),
            chain: parent.chain.iter().cloned().chain([level]).collect(),
            is_inferred: false,
            integration: Integration::Unknown,
            is_connected: None,
            entered_at: SystemTime::now(),
            commands: 0,
            failures: 0,
            end: None,
            started: Instant::now(),
            connected: None,
            is_ready: false,
            answers: 0,
            announced: None,
            reported: None,
        };
        self.open.push(Frame { scope, outside, suspended: None, has_directory: false });
        id
    }

    /// Close the innermost scope, unless that is the first shell. The caller deals with the blocks.
    pub fn close(&mut self, mut reason: ScopeReason, status: Option<i32>) -> Option<Closed> {
        if self.open.len() == 1 {
            return None;
        }
        let Frame { mut scope, outside, suspended, .. } = self.open.pop()?;
        if reason == ScopeReason::Lost
            && scope.is_connected == Some(false)
            && scope.integration != Integration::Present
        {
            reason = ScopeReason::Failed;
        }
        if scope.integration == Integration::Unknown {
            scope.integration = Integration::Absent;
        }
        scope.end = Some(ScopeEnd { reason, status, duration: scope.started.elapsed() });

        let header = scope.header;
        if self.closed.len() >= MAX_CLOSED_SCOPES {
            self.closed.pop_front();
        }
        self.closed.push_back(scope);
        Some(Closed { header, outside, suspended })
    }
}

/// What is left of a scope that was closed.
pub(super) struct Closed {
    pub header: Option<BlockId>,
    pub outside: Surroundings,
    pub suspended: Option<(Active, Option<Capture>)>,
}
