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

use claritty_core::scope::{ScopeEnter, report};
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

/// Most identifiers a shell goes by besides its first one. Further ones are not remembered.
const MAX_ALIASES: usize = 4;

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

    /// Prompts are showing that may be those of another shell than the one of this scope, so where
    /// commands run is not known. In particular, that is not to be taken for the shell further out
    /// that is left when scopes were closed. This ends when the shell of the scope reports itself.
    /// Scopes opened in the meantime stay uncertain until they are closed.
    pub is_uncertain: bool,

    pub integration: Integration,

    /// Whether there is a connection, if that is known.
    pub is_connected: Option<bool>,

    pub entered_at: SystemTime,

    /// The shell says that it asks before it runs a command.
    pub(super) asks: bool,

    /// The same, and there is no reason to doubt it.
    pub(super) guards: bool,

    /// The shell does not say when a command starts.
    pub(super) is_plain: bool,

    /// Enter was pressed in it before the shell said that it asks. Whoever says so later may be a file
    /// that is printed.
    pub(super) is_opaque: bool,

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

    /// What the shell it was started from calls itself.
    pub(super) opener: Option<String>,

    /// Identifiers in the wire format: as announced, and what the shell called itself first. Others
    /// that were reported later are in `aliases`. They may well be forged.
    pub(super) announced: Option<String>,
    reported: Option<String>,
    aliases: Vec<String>,

    /// The scope around it was uncertain.
    is_uncertain_around: bool,

    /// A scope in it was closed, but its shell did not report itself since then.
    is_unconfirmed: bool,

    /// The closed scope it was really started from, if it was opened again without that one: the
    /// outer shell only learns which one continues a job, and that may be a shell further in.
    origin: Option<ScopeId>,
}

/// How well a scope is known by an identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Name {
    /// It was announced with it, or it is the first one the shell reported.
    Own,
    Alias,
}

impl Scope {
    fn new(id: ScopeId, kind: ScopeKind, target: ScopeTarget) -> Self {
        Self {
            id,
            kind,
            target,
            parent: None,
            header: None,
            chain: Arc::default(),
            is_inferred: false,
            is_uncertain: false,
            integration: Integration::Unknown,
            is_connected: None,
            entered_at: SystemTime::now(),
            asks: false,
            guards: false,
            is_plain: false,
            is_opaque: false,
            commands: 0,
            failures: 0,
            end: None,
            started: Instant::now(),
            connected: None,
            is_ready: false,
            answers: 0,
            opener: None,
            announced: None,
            reported: None,
            aliases: Vec::new(),
            is_uncertain_around: false,
            is_unconfirmed: false,
            origin: None,
        }
    }

    /// Whether its files are not those of the shell it was started from.
    pub fn is_remote(&self) -> bool {
        self.kind.is_remote()
    }

    /// Whether the shell said who it is, which it does at every prompt.
    pub(super) fn is_reporting(&self) -> bool {
        self.reported.is_some()
    }

    /// Whether it goes by an identifier of the wire format.
    fn name(&self, name: &str) -> Option<Name> {
        let is_name = |known: &Option<String>| known.as_deref() == Some(name);
        if is_name(&self.announced) || is_name(&self.reported) {
            Some(Name::Own)
        } else {
            self.aliases.iter().any(|alias| alias == name).then_some(Name::Alias)
        }
    }

    /// Whether `name` is the identifier it was announced with, which is that of no other scope.
    fn is_announced_as(&self, name: &str) -> bool {
        self.announced.as_deref() == Some(name)
    }

    /// A scope in it was closed, which does not mean that its shell is back.
    fn expect_shell(&mut self) {
        self.is_unconfirmed = true;
    }

    /// The shell called `name` says whether it asks before it runs something. Only one that is certain
    /// to be the shell of this scope is believed.
    pub(super) fn set_guards(&mut self, name: &str, asks: bool) {
        self.asks = asks;
        self.guards = asks && !self.is_opaque && self.name(name) == Some(Name::Own);
    }

    /// The shell of the scope is certainly the one that shows prompts.
    pub(super) fn confirm(&mut self) {
        self.is_unconfirmed = false;
        self.is_uncertain = self.is_uncertain_around;
    }

    /// A prompt is about to show.
    pub(super) fn prompt(&mut self) {
        self.is_uncertain |= self.is_unconfirmed;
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
    ///
    /// Its first identifier is never forgotten, whatever comes after it.
    pub(super) fn report(&mut self, id: String, shell: Option<String>) {
        if self.reported.is_none() {
            self.aliases.retain(|alias| *alias != id);
            self.reported = Some(id);
        } else if self.name(&id).is_none() && self.aliases.len() < MAX_ALIASES {
            self.aliases.push(id);
        }
        self.integration = Integration::Present;
        self.is_connected = self.is_connected.map(|_| true);
        // What it runs is of interest when there is nothing better to say.
        if self.kind == ScopeKind::Shell && self.target.name.is_none() {
            self.target.name = shell;
        }
    }
}

/// What the terminal knew about the shell around a scope.
#[derive(Debug, Clone, Default, PartialEq)]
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
        let root = Scope::new(ScopeId::ROOT, ScopeKind::Shell, ScopeTarget::default());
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

    #[cfg(test)]
    pub(super) fn frames(&self) -> &[Frame] {
        &self.open
    }

    /// All identifiers of open scopes.
    #[cfg(test)]
    pub fn names(&self) -> Vec<&str> {
        let names = self.open().flat_map(|scope| {
            // Most shells are told what to call themselves.
            let reported =
                scope.reported.iter().filter(|name| scope.announced.as_ref() != Some(name));
            scope.announced.iter().chain(reported).chain(&scope.aliases)
        });
        names.map(String::as_str).collect()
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
        self.find(name).map(|(index, _)| index)
    }

    /// Like [`Self::position`], with what kind of identifier it is.
    pub fn find(&self, name: &str) -> Option<(usize, Name)> {
        self.open().enumerate().rev().find_map(|(index, scope)| Some((index, scope.name(name)?)))
    }

    /// The last one that was closed of those with an identifier of the wire format.
    fn find_closed(&self, name: &str) -> Option<&Scope> {
        self.closed.iter().rev().find(|scope| scope.name(name).is_some())
    }

    /// Whether the innermost scope can take `name` as the one of its shell. `is_new` if nothing is
    /// known of what runs in it yet.
    ///
    /// It cannot if that is the shell of another scope, no matter if that is still open. Only in one
    /// that is new this may be a shell which outlived an earlier connection.
    pub fn is_free(&self, name: &str, is_new: bool) -> bool {
        self.find_closed(name).is_none_or(|scope| is_new && !scope.is_announced_as(name))
    }

    /// Answer to a question about an open scope by the identifier it was announced with, if there is
    /// one. `nonce` tells whoever asked that this is theirs.
    pub fn answer(&mut self, name: &str, nonce: u16) -> Option<String> {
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
        let age = u8::try_from(age.as_secs()).unwrap_or(u8::MAX);
        Some(report(nonce, &[progress.code(), age]))
    }

    /// Closed scopes, latest first.
    pub fn recently_closed(&self) -> impl Iterator<Item = &Scope> {
        self.closed.iter().rev()
    }

    /// Whether a block is that of a command whose scope is still open.
    pub fn is_header(&self, block: BlockId) -> bool {
        self.open().any(|scope| scope.header == Some(block))
    }

    /// Open a scope that was announced.
    ///
    /// If there was one with that identifier it is the same again, whatever the target is now.
    pub fn enter(&mut self, enter: ScopeEnter, header: BlockId, outside: Surroundings) -> ScopeId {
        let id = match self.reopen(&enter.id, header, outside.clone()) {
            Some(id) => id,
            None => self.push(enter.kind, enter.target, header, outside),
        };
        let scope = &mut self.top_mut().scope;
        if scope.announced.is_none() {
            scope.aliases.retain(|alias| *alias != enter.id);
            scope.announced = Some(enter.id);
        }
        scope.integration =
            if enter.may_report { Integration::Unknown } else { Integration::Absent };
        (scope.connected, scope.is_ready) = (None, false);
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

    /// Open a scope again that was closed. Its shell was only suspended, for example, and there is
    /// one more command that continues it.
    ///
    /// It is another scope with the kind, target and identifiers of the earlier one. The
    /// scopes around that are in its chain, unless there are others now.
    pub fn reopen(
        &mut self,
        name: &str,
        header: BlockId,
        outside: Surroundings,
    ) -> Option<ScopeId> {
        let earlier = self.find_closed(name)?.clone();
        Some(self.open_again(earlier, header, outside))
    }

    fn open_again(&mut self, earlier: Scope, header: BlockId, outside: Surroundings) -> ScopeId {
        let around = &self.top().scope.chain;
        let is_same_place = earlier.chain.len() > around.len() && earlier.chain.starts_with(around);
        // The one around it may be open by now, as another scope with the same names.
        let origin = earlier.origin.or(earlier.parent).filter(|_| is_same_place);
        let origin = origin.and_then(|id| self.closed.iter().rev().find(|scope| scope.id == id));
        let is_open = |name: &String| self.find(name).is_some();
        let origin = origin.filter(|s| !s.announced.iter().chain(&s.reported).any(is_open));
        let origin = origin.map(|scope| scope.id);

        let id = self.push(earlier.kind, earlier.target, header, outside);
        let scope = &mut self.top_mut().scope;
        if is_same_place {
            scope.chain = earlier.chain;
        }
        scope.origin = origin;
        scope.is_inferred = earlier.is_inferred;
        scope.is_connected = earlier.is_connected.map(|_| true);
        scope.connected = earlier.connected;
        scope.is_ready = earlier.is_ready;
        scope.answers = earlier.answers;

        // An open one may have some of them by now.
        let is_unused = |name: &String| self.find(name).is_none();
        let announced = earlier.announced.filter(is_unused);
        let reported = earlier.reported.filter(is_unused);
        let aliases = earlier.aliases.into_iter().filter(is_unused).collect();
        let scope = &mut self.top_mut().scope;
        (scope.announced, scope.reported, scope.aliases) = (announced, reported, aliases);
        id
    }

    /// The scope at `index` of the stack, if it was opened again without the closed scope `name` it
    /// was started from, directly or not.
    pub fn find_opened_from(&self, name: &str) -> Option<usize> {
        self.open().rposition(|scope| {
            let mut origin = scope.origin;
            for _ in 0..MAX_OPEN_SCOPES {
                let Some(id) = origin else { break };
                let Some(around) = self.closed.iter().rev().find(|scope| scope.id == id) else {
                    break;
                };
                if around.name(name).is_some() {
                    return true;
                }
                origin = around.origin.or(around.parent);
            }
            false
        })
    }

    /// What to give to [`Self::continue_origin`] once the scope at `index` of the stack is closed.
    pub fn origin(&self, index: usize) -> Option<(ScopeId, bool)> {
        let around = &self.open.get(index.checked_sub(1)?)?.scope;
        Some((self.open.get(index)?.scope.origin?, around.is_unconfirmed))
    }

    /// A scope was closed that was opened again without the one it was started from. The shell of
    /// that is the one to come back, so it is opened now.
    pub fn continue_origin(
        &mut self,
        (origin, was_unconfirmed): (ScopeId, bool),
        header: BlockId,
        outside: Surroundings,
    ) -> Option<ScopeId> {
        let earlier = self.closed.iter().rev().find(|scope| scope.id == origin)?.clone();
        self.top_mut().scope.is_unconfirmed = was_unconfirmed;
        let id = self.open_again(earlier, header, outside);
        self.top_mut().scope.expect_shell();
        Some(id)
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
        let is_uncertain = parent.is_uncertain || parent.is_unconfirmed;
        let scope = Scope {
            parent: Some(parent.id),
            header: Some(header),
            chain: parent.chain.iter().cloned().chain([level]).collect(),
            is_uncertain,
            is_uncertain_around: is_uncertain,
            opener: parent.reported.clone(),
            ..Scope::new(id, kind, target)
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
        self.top_mut().scope.expect_shell();
        Some(Closed { header, outside, suspended })
    }
}

/// What is left of a scope that was closed.
pub(super) struct Closed {
    pub header: Option<BlockId>,
    pub outside: Surroundings,
    pub suspended: Option<(Active, Option<Capture>)>,
}
