//! Claritty: asking before a risky command runs in production.
//!
//! What is production and what is risky is decided by [`claritty_core::production`]. The shell holds
//! the line back when Enter is pressed and asks with `OSC 133 ; P ; k=guard`, see
//! [`ShellMark::Guard`](claritty_core::ShellMark::Guard). The terminal shows a banner if the
//! command has to be confirmed.
//!
//! Output can forge everything a shell sends. So nothing that is sent makes a place any less
//! production: only a header that ends does. All that a forged question gets is a banner, and an
//! answer of cursor keys, and even that only just after a key was pressed.

use std::time::{Duration, Instant};

use claritty_core::production::{Finding, MAX_CHECKED_BYTES, Place, Rules, places_of};
use claritty_core::scope::{ScopeKind, report};
use claritty_core::{BlockId, BlockState, CommandFlags, EnvironmentKey, GuardQuestion, ScopeLevel};
use log::debug;

use crate::event::{Event, EventListener};
use crate::term::blocks::Block;
use crate::term::scopes::{Integration, Scope};
use crate::term::{Term, TermMode};

/// Most questions answered within [`ANSWER_PERIOD`]. A person does not press Enter that often.
const MAX_ANSWERS_PER_PERIOD: u32 = 20;
const ANSWER_PERIOD: Duration = Duration::from_secs(1);

/// Most keys that may still lead to a question, and for how long they do.
const MAX_ENTERS: u8 = 8;
const MAX_ENTER_AGE: Duration = Duration::from_secs(5);

/// Most closed scopes to remember.
const MAX_LEFT: usize = 16;

/// Most levels of scopes whose production is kept for every row.
const MAX_LEVELS: usize = u16::BITS as usize;

/// Why there is a banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerKind {
    /// The command waits for another Enter.
    Held,
    /// The text was not pasted, and is if that is done again.
    HeldPaste,
    /// It ran, as nobody asked before.
    Unguarded,
}

/// About a risky command, shown above its prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardBanner {
    pub kind: BannerKind,
    pub finding: Finding,

    /// Block of the command, `None` in a shell that does not report its commands.
    pub block: Option<BlockId>,
}

/// Something typed at the keyboard, see [`Term::guard_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardKey<'a> {
    Enter,
    Text(&'a str),
    Backspace,
    /// The line is empty after this, like with `Ctrl+C` or `Ctrl+U`.
    Clear,
    /// Runs the line like Enter, by the default bindings of a shell.
    Submit,
    /// Moves the cursor, recalls or completes something, or has another meaning.
    Other,
}

/// A line typed into a shell that does not report anything, `None` if it is not known.
#[derive(Debug)]
struct Typed(Option<String>);

impl Default for Typed {
    fn default() -> Self {
        Self(Some(String::new()))
    }
}

impl Typed {
    fn update(&mut self, key: GuardKey<'_>) {
        match (key, &mut self.0) {
            (GuardKey::Enter | GuardKey::Clear, _) => *self = Self::default(),
            (GuardKey::Text(text), Some(line)) if line.len() + text.len() <= MAX_CHECKED_BYTES => {
                line.push_str(text);
            },
            (GuardKey::Backspace, Some(line)) => drop(line.pop()),
            _ => self.0 = None,
        }
    }
}

/// What the terminal knows about commands that wait for confirmation.
#[derive(Debug, Default)]
pub(super) struct Guard {
    banner: Option<GuardBanner>,

    /// The line that was asked about at the current prompt, without blanks.
    asked: Option<String>,

    /// What was confirmed at the current prompt, without blanks. This can be a part of a command, or
    /// several of them.
    confirmed: Option<String>,

    /// Some of [`Self::confirmed`] is running already.
    is_confirmed_running: bool,

    /// What was typed since Enter was pressed the last time.
    typed: Typed,

    /// The terminal held Enter back, and then it was pressed again. Nothing was typed since.
    is_passed: bool,

    /// Enter was pressed since the running command started.
    has_entered: bool,

    /// The text the terminal did not paste.
    held_paste: Option<String>,

    /// Production scopes that were closed, until the shell they were opened from is back. A mark that
    /// closes one may be forged, but its output does not know what that shell calls itself.
    left: Vec<Left>,

    /// Keys that may run a line and were not asked about yet, and when the last of them was pressed.
    /// Any program can ask, but not press Enter.
    entered: Option<(Instant, u8)>,

    /// Start of the current [`ANSWER_PERIOD`], and the answers given in it.
    answers: Option<(Instant, u32)>,
}

/// A scope that was closed.
#[derive(Debug)]
struct Left {
    header: BlockId,
    opener: String,
    place: Place,
}

impl Guard {
    /// A key was pressed that may run a line.
    fn count_enter(&mut self) {
        let enters = self.entered.map_or(0, |(_, enters)| enters);
        self.entered = Some((Instant::now(), MAX_ENTERS.min(enters + 1)));
    }

    /// Whether one more question is answered.
    fn count_answer(&mut self) -> bool {
        let now = Instant::now();
        let entered = self.entered.filter(|(at, _)| now.duration_since(*at) < MAX_ENTER_AGE);
        self.entered = entered.and_then(|(at, enters)| Some((at, enters.checked_sub(1)?)));
        if self.entered.is_none() {
            return false;
        }
        let (start, answers) = self
            .answers
            .filter(|(start, _)| now.duration_since(*start) < ANSWER_PERIOD)
            .unwrap_or((now, 0));
        self.answers = Some((start, answers + 1));
        answers < MAX_ANSWERS_PER_PERIOD
    }
}

/// A command line without what shells change when they put it into the history.
fn squeeze(line: &str) -> String {
    line.chars().filter(|c| !c.is_whitespace() && *c != ';' && *c != '\\').collect()
}

/// What the shell is told to do with a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Run = 0,
    Hold = 1,
    /// Run it if the shell has held it before. A forged question may have come first.
    Confirmed = 2,
}

/// Where a shell is, by the scopes around it. Of several hosts only the last one counts.
pub fn place_of(chain: &[ScopeLevel]) -> Place {
    let mut place = Place::default();
    for level in chain.iter().rev() {
        match level.kind {
            ScopeKind::Ssh => {
                let user_and_host = level.user.as_ref().zip(level.host.as_ref());
                let names = [level.host.clone(), level.address.clone(), Some(level.label.clone())];
                place.hosts.extend(names.into_iter().flatten().filter(|name| !name.is_empty()));
                place.hosts.extend(user_and_host.map(|(user, host)| format!("{user}@{host}")));
                break;
            },
            ScopeKind::Kube => {
                place.contexts.extend(level.context.clone());
                break;
            },
            // These are on the same host.
            ScopeKind::Shell
            | ScopeKind::Nix
            | ScopeKind::Sudo
            | ScopeKind::Su
            | ScopeKind::Docker => (),
        }
    }
    place
}

/// Which of the scopes around a shell are production, as bits, the outermost one first.
fn production_levels(rules: &Rules, chain: &[ScopeLevel]) -> u16 {
    if !rules.is_active() {
        return 0;
    }
    (0..chain.len().min(MAX_LEVELS))
        .filter(|index| rules.production_inside(&place_of(&chain[..=*index])).is_some())
        .fold(0, |levels, index| levels | 1 << index)
}

impl<T> Term<T> {
    /// What is known about where commands run that are typed now.
    ///
    /// This is the only place that decides about it. It errs on the side of too many hosts: marks can
    /// be forged, so a scope that was closed counts until the shell it was opened from is back, and
    /// so do all hosts in the line of that command while no shell confirmed to be in there.
    fn place(&self) -> Place {
        let scopes = &self.blocks().scopes;
        let scope = &scopes.top().scope;
        let mut place = place_of(&scope.chain);
        let context = self.blocks().environment().get(EnvironmentKey::KubeContext);
        place.active_context = context.map(Into::into);

        for left in &self.guard.left {
            place.extend(left.place.clone());
        }

        // Commands that started shells and still run, or may do so.
        let running: Vec<&Block> = self
            .blocks()
            .iter()
            .rev()
            .filter(|block| match block.state {
                BlockState::Running => self.blocks().active().is_some_and(|b| b.id == block.id),
                BlockState::Scope => true,
                _ => false,
            })
            .take(scopes.depth() + 1)
            .collect();
        for closed in scopes.recently_closed() {
            if running.iter().any(|block| Some(block.id) == closed.header) {
                place.extend(place_of(&closed.chain));
            }
        }

        let is_unconfirmed = scope.integration != Integration::Present || scope.is_uncertain;
        let opened_by = running.first().filter(|block| match block.state {
            BlockState::Scope => is_unconfirmed && scope.header == Some(block.id),
            _ => true,
        });
        if let Some(block) = opened_by
            && let Some(command) = &block.command
        {
            let context = block.environment.get(EnvironmentKey::KubeContext);
            // Without a scope only a command that starts a shell is of interest.
            let shells_only = block.state == BlockState::Running;
            place.extend(places_of(command, block.alias.as_deref(), context, shells_only));
        }
        place
    }

    /// Name of the host or Kubernetes context that is production, if commands typed now run there.
    pub fn production(&self) -> Option<String> {
        let rules = &self.config.production;
        // Finding out where that is takes some time.
        let place = rules.is_active().then(|| self.place())?;
        rules.production(&place).map(Into::into)
    }

    /// Name of the production host or container a scope is in.
    pub fn scope_production(&self, scope: &Scope) -> Option<String> {
        let rules = &self.config.production;
        let place = rules.is_active().then(|| place_of(&scope.chain))?;
        rules.production_inside(&place).map(Into::into)
    }

    /// What to show above the prompt about a risky command.
    pub fn guard_banner(&self) -> Option<&GuardBanner> {
        self.guard.banner.as_ref().filter(|_| !self.mode.contains(TermMode::ALT_SCREEN))
    }

    /// Something other than Enter goes to the shell, so the line is being edited. Returns whether a
    /// banner is gone.
    pub fn dismiss_guard(&mut self) -> bool {
        self.guard.asked = None;
        self.guard.is_passed = false;
        self.guard.held_paste = None;
        self.guard.banner.take().is_some()
    }

    /// Something is typed. Returns whether it must not get to the shell.
    ///
    /// Shells with the integration ask on their own. For others all there is to go by are the keys.
    pub fn guard_key(&mut self, key: GuardKey<'_>) -> bool {
        let is_held = self.holds_key(key);
        if !is_held {
            self.plain_key(key);
        }
        is_held
    }

    fn holds_key(&mut self, key: GuardKey<'_>) -> bool {
        if !self.config.production.is_active() {
            return false;
        }
        if matches!(key, GuardKey::Enter | GuardKey::Submit) {
            self.guard.count_enter();
        }
        self.forget_confirmed_rest();
        if key != GuardKey::Enter {
            self.dismiss_guard();
            self.guard.typed.update(key);
            return false;
        }

        // Pressed for something that asks before there is a shell, like a password.
        if self.current_scope().is_connected != Some(false) {
            self.guard.has_entered = true;
            if self.current_scope().integration == Integration::Absent {
                self.blocks.scopes.top_mut().scope.is_opaque = true;
            }
        }
        if !self.holds_enter() {
            self.guard.typed = Typed::default();
            return false;
        }
        if self.guard.banner.take_if(|banner| banner.kind == BannerKind::Held).is_some() {
            self.guard.typed = Typed::default();
            self.guard.is_passed = true;
            return false;
        }

        let place = self.place();
        let rules = &self.config.production;
        let finding = match &self.guard.typed.0 {
            Some(line) => rules.check(line, None, &place),
            None => rules.finding("untracked", "was not typed in full, so nobody knows", &place),
        };
        match finding {
            Some(finding) => {
                self.show_banner(BannerKind::Held, finding);
                true
            },
            None => {
                self.guard.typed = Typed::default();
                false
            },
        }
    }

    /// Text is pasted. Returns whether it must not get to the shell, which would run it at once.
    pub fn guard_paste(&mut self, text: &str) -> bool {
        let is_held = self.holds_paste(text);
        if !is_held {
            self.plain_paste(text);
        }
        is_held
    }

    fn holds_paste(&mut self, text: &str) -> bool {
        if !self.config.production.is_active() {
            return false;
        }
        // Bound to a key, or to run what was put at the prompt.
        if matches!(text, "\r" | "\n") {
            return self.holds_key(GuardKey::Enter);
        }
        self.forget_confirmed_rest();
        let is_run = text.contains(['\n', '\r']) && !self.mode.contains(TermMode::BRACKETED_PASTE);
        if is_run {
            let lines = text.split(['\n', '\r']).filter(|line| !line.is_empty());
            lines.take(MAX_ENTERS.into()).for_each(|_| self.guard.count_enter());
        }
        let is_repeated = self.guard.held_paste.as_deref() == Some(text);
        self.dismiss_guard();
        if !is_run || !self.holds_enter() {
            self.guard.typed.update(if is_run { GuardKey::Clear } else { GuardKey::Text(text) });
            return false;
        }
        if is_repeated {
            self.guard.typed = Typed::default();
            self.guard.is_passed = true;
            return false;
        }

        let place = self.place();
        let line = self.guard.typed.0.clone().unwrap_or_default() + &text.replace('\r', "\n");
        let finding = self.config.production.check(&line, None, &place);
        let is_held = finding.is_some();
        if let Some(finding) = finding {
            self.show_banner(BannerKind::HeldPaste, finding);
            self.guard.held_paste = Some(text.into());
        }
        is_held
    }

    /// What is typed from here on is something else than the lines that were confirmed together.
    fn forget_confirmed_rest(&mut self) {
        if std::mem::take(&mut self.guard.is_confirmed_running) {
            self.guard.confirmed = None;
        }
    }

    /// Whether the terminal has to look at commands, as the shell that is in production does not.
    fn holds_enter(&self) -> bool {
        if !self.config.production.hold_without_integration
            || self.mode.intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
        {
            return false;
        }
        let Some(block) = self.blocks().active() else { return false };
        let is_shell = match block.state {
            BlockState::Prompt => {
                let scope = self.current_scope();
                !scope.guards || scope.is_uncertain
            },
            // Nobody reported from in there.
            BlockState::Scope => self.current_scope().is_connected != Some(false),
            // Only for a command that starts a shell, others may be anything.
            BlockState::Running => {
                let command = block.command.as_deref().unwrap_or_default();
                let context = block.environment.get(EnvironmentKey::KubeContext);
                let place = places_of(command, block.alias.as_deref(), context, true);
                self.config.production.production_inside(&place).is_some()
            },
            _ => false,
        };
        is_shell && self.production().is_some()
    }

    /// Whether Enter was pressed since the running command started, so a shell in it that says it
    /// asks may be forged.
    pub(super) fn is_opaque_header(&self) -> bool {
        self.guard.has_entered
    }

    /// The innermost scope is about to be closed.
    pub(super) fn keep_left_scope(&mut self) {
        let scope = &self.blocks().scopes.top().scope;
        let place = place_of(&scope.chain);
        let is_production = self.config.production.production_inside(&place).is_some();
        let (Some(header), Some(opener)) = (scope.header, scope.opener.clone()) else { return };
        let left = &mut self.guard.left;
        let is_known = left.iter().any(|left| left.header == header && left.place == place);
        if is_production && !is_known {
            if left.len() >= MAX_LEFT {
                left.remove(0);
            }
            left.push(Left { header, opener, place });
        }
    }

    /// The shell with this name is at a prompt, so whatever was opened from it is over.
    pub(super) fn forget_left_scopes(&mut self, id: &str) {
        let left = &mut self.guard.left;
        let over = left.iter().filter(|left| left.opener == id).map(|left| left.header).min();
        if let Some(over) = over {
            left.retain(|left| left.header < over);
        }
    }

    /// Show a banner for the active block.
    fn show_banner(&mut self, kind: BannerKind, finding: Finding) {
        let block = self.blocks().active().map(|block| block.id);
        self.guard.banner = Some(GuardBanner { kind, finding, block });
    }

    /// Whether a prompt with the shell integration is waiting for a command.
    fn is_at_prompt(&self) -> bool {
        !self.mode.contains(TermMode::ALT_SCREEN)
            && self.blocks().scopes.top().scope.is_reporting()
            && self.blocks().active().is_some_and(|block| block.state == BlockState::Prompt)
    }

    /// A block was created, for a prompt.
    pub(super) fn start_guard(&mut self, id: BlockId) {
        self.guard.asked = None;
        // Shells run pasted lines one after the other, with a prompt for each.
        if !self.guard.is_confirmed_running {
            self.guard.confirmed = None;
        }
        self.guard.is_passed = false;
        self.guard.typed = Typed::default();
        // One about a command that ran stays until something is typed.
        self.guard.banner.take_if(|banner| banner.kind == BannerKind::Held);

        let levels = production_levels(&self.config.production, &self.current_scope().chain);
        let is_production = self.production().is_some();
        if let Some(block) = self.blocks.get_mut(id) {
            block.production_levels = levels;
            block.flags.is_production = is_production;
        }
    }

    /// A command starts. Finds out what there is to say about it afterwards.
    pub(super) fn guard_command(
        &mut self,
        command: Option<&str>,
        alias: Option<&str>,
    ) -> CommandFlags {
        let guard = std::mem::take(&mut self.guard);
        self.guard.answers = guard.answers;
        self.guard.left = guard.left;
        self.guard.entered = guard.entered;
        let rules = self.config.production.clone();
        if !rules.is_active() {
            return CommandFlags::default();
        }

        let place = self.place();
        let finding = command.and_then(|command| rules.check(command, alias, &place));
        // A command sent somewhere else runs in production, too.
        let is_production = rules.production(&place).is_some() || finding.is_some();
        let mut flags = CommandFlags { is_production, ..Default::default() };
        let squeezed = command.map(squeeze).unwrap_or_default();
        let is_asked = guard.asked.as_ref() == Some(&squeezed);
        let is_held = guard.banner.is_some_and(|banner| banner.kind == BannerKind::Held);
        // There may be more lines before and after.
        let is_confirmed = guard.confirmed.as_ref().is_some_and(|confirmed| {
            squeezed.contains(confirmed) || (!squeezed.is_empty() && confirmed.contains(&squeezed))
        });
        if is_confirmed {
            self.guard.confirmed = guard.confirmed;
            self.guard.is_confirmed_running = true;
        }
        if is_confirmed || guard.is_passed || (is_asked && is_held) {
            flags.is_confirmed = finding.is_some() || is_confirmed;
        } else if let Some(finding) = finding.filter(|_| !is_asked) {
            flags.is_unguarded = true;
            self.show_banner(BannerKind::Unguarded, finding);
        }
        flags
    }
}

impl<T: EventListener> Term<T> {
    /// `OSC 133 ; P ; k=guard`: may this line run?
    pub(super) fn guard_question(&mut self, question: GuardQuestion) {
        // Commands of a program that is running are not ours to judge.
        let is_expected = self.config.production.is_active() && self.current_scope().asks;
        if !is_expected || !self.is_at_prompt() || !self.guard.count_answer() {
            debug!("Ignoring question about a command");
            return;
        }

        let place = self.place();
        let GuardQuestion { nonce, line, alias } = question;
        let rules = self.config.production.clone();
        let finding = match &line {
            Some(line) => rules.check(line, alias.as_deref(), &place),
            None => rules.finding("unknown", "is too long to be checked", &place),
        };
        let asked = Some(squeeze(line.as_deref().unwrap_or_default()));
        let is_held = self.guard.asked == asked
            && self.guard.banner.as_ref().is_some_and(|banner| banner.kind == BannerKind::Held);
        let verdict = match (&finding, is_held) {
            (None, _) => Verdict::Run,
            // It was confirmed when the terminal held it.
            (Some(_), _) if self.guard.is_passed => Verdict::Run,
            (Some(_), false) => Verdict::Hold,
            (Some(_), true) => Verdict::Confirmed,
        };
        let is_production = rules.production(&place).is_some();
        let rule = finding.as_ref().map_or(0, |finding| finding.rule.number());
        let answer = report(nonce, &[verdict as u8, rule, u8::from(is_production)]);
        self.event_proxy.send_event(Event::PtyWrite(answer));
        if verdict == Verdict::Confirmed || (finding.is_some() && verdict == Verdict::Run) {
            self.guard.confirmed = asked.clone();
        }
        self.guard.asked = asked;
        match finding.filter(|_| verdict == Verdict::Hold) {
            Some(finding) => self.show_banner(BannerKind::Held, finding),
            None => self.guard.banner = None,
        }
    }

    /// `OSC 133 ; P ; k=guard ; late`: the shell did not wait any longer for an answer.
    pub(super) fn guard_late(&mut self, is_held: bool) {
        if !self.is_at_prompt() {
            return;
        }
        if !is_held {
            // What it was asked about runs, whatever the answer would have been.
            self.guard.asked = None;
            self.guard.banner = None;
        } else if self.guard.banner.is_none() {
            let place = self.place();
            let reason = "looks risky, and there was no answer in time";
            if let Some(finding) = self.config.production.finding("unanswered", reason, &place) {
                self.show_banner(BannerKind::Held, finding);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::{Arc, Mutex};

    use claritty_core::percent_encode;

    use crate::term::Config;
    use crate::term::test::TermSize;
    use crate::vte::ansi::Processor;

    /// Keeps what was sent to the shell, and the flags of finished commands.
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<CommandFlags>>>);

    impl EventListener for Recorder {
        fn send_event(&self, event: Event) {
            match event {
                Event::PtyWrite(text) => self.0.lock().unwrap().push(text),
                Event::CommandFinished(record) => self.1.lock().unwrap().push(record.flags),
                _ => (),
            }
        }
    }

    struct Harness {
        term: Term<Recorder>,
        parser: Processor,
        recorder: Recorder,
    }

    fn rules() -> Rules {
        Rules {
            hosts: vec!["prod-*".into()],
            kube_contexts: vec!["live-*".into()],
            ..Default::default()
        }
    }

    impl Harness {
        fn new() -> Self {
            Self::with(rules())
        }

        fn with(rules: Rules) -> Self {
            let config = Config { production: Arc::new(rules), ..Default::default() };
            let recorder = Recorder::default();
            let term = Term::new(config, &TermSize::new(60, 20), recorder.clone());
            Self { term, parser: Processor::new(), recorder }
        }

        fn feed(&mut self, text: &str) {
            self.parser.advance(&mut self.term, text.as_bytes());
        }

        fn scope(&mut self, what: &str) {
            self.feed(&format!("\x1b]133;P;k=scope;{what}\x07"));
        }

        fn prompt(&mut self, id: &str) {
            self.scope(&format!("here=id={id}&shell=bash&guard=1"));
            self.feed("\x1b]133;A\x07$ \x1b]133;B\x07");
        }

        fn run(&mut self, line: &str) {
            let line = percent_encode(line.as_bytes());
            self.feed(&format!("\r\n\x1b]133;C;cmdline_url={line}\x07"));
        }

        fn end(&mut self) {
            self.feed("\x1b]133;D;0\x07");
        }

        fn finished(&self) -> CommandFlags {
            *self.recorder.1.lock().unwrap().last().unwrap()
        }

        fn answers(&self) -> Vec<String> {
            std::mem::take(&mut *self.recorder.0.lock().unwrap())
        }

        /// Ask, and return the verdict.
        fn ask(&mut self, line: &str) -> Option<u8> {
            let line = percent_encode(line.as_bytes());
            // Somebody pressed Enter.
            self.term.guard.count_enter();
            self.feed(&format!("\x1b]133;P;k=guard;n=7;line={line}\x07"));
            let answers = self.answers();
            assert!(answers.len() <= 1);
            let answer = answers.first()?;
            let known = (0..3).find(|verdict| {
                let start = report(7, &[*verdict]);
                answer.starts_with(&start[..start.len() - 3])
            });
            Some(known.unwrap())
        }

        fn banner(&self) -> Option<(BannerKind, &str)> {
            self.term.guard_banner().map(|banner| (banner.kind, banner.finding.rule.name()))
        }

        /// At the prompt of a shell behind `ssh HOST`.
        fn on_host(host: &str) -> Self {
            let mut h = Self::new();
            h.prompt("r");
            h.run(&format!("ssh {host}"));
            h.scope(&format!("enter=id=a&parent=r&kind=ssh&host={host}"));
            h.prompt("A");
            h
        }
    }

    #[test]
    fn risky_commands_are_held() {
        let mut h = Harness::on_host("prod-1");
        assert_eq!(h.term.production().as_deref(), Some("prod-1"));
        assert!(h.term.blocks().active().unwrap().flags.is_production);

        assert_eq!(h.ask("ls"), Some(0));
        assert_eq!(h.banner(), None);
        assert_eq!(h.ask("rm -rf x"), Some(1));
        assert_eq!(h.banner(), Some((BannerKind::Held, "rm")));
        // The prompt may be drawn again.
        h.feed("\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(h.ask("rm -rf x"), Some(2));
        h.run("rm -rf x");
        assert_eq!(h.banner(), None);
        h.end();
        assert_eq!(
            h.finished(),
            CommandFlags { is_production: true, is_confirmed: true, ..Default::default() }
        );

        // The next prompt starts over, and so does another line, or a key.
        h.prompt("A");
        assert_eq!(h.ask("rm -rf x"), Some(1));
        assert_eq!(h.ask("rm -rf y"), Some(1));
        assert!(h.term.dismiss_guard());
        assert_eq!(h.banner(), None);
        assert_eq!(h.ask("rm -rf y"), Some(1));
        assert_eq!(h.ask("ls"), Some(0));
        assert_eq!(h.banner(), None);
        h.run("ls");
        h.end();
        assert_eq!(h.finished(), CommandFlags { is_production: true, ..Default::default() });

        // Interrupted.
        h.prompt("A");
        assert_eq!(h.ask("rm -rf x"), Some(1));
        h.feed("\x1b]133;D\x07");
        h.prompt("A");
        assert_eq!(h.banner(), None);
    }

    #[test]
    fn answers_are_keys() {
        let mut h = Harness::on_host("prod-1");
        for (nonce, question, fields) in [
            (65535, "line=rm%20-rf%20x", [1, 1, 1]),
            (1, "long", [1, 28, 1]),
            (2, "line=k;alias_url=rm%20-rf", [1, 1, 1]),
            (3, "line=ls", [0, 0, 1]),
        ] {
            let question = format!("\x1b]133;P;k=guard;n={nonce};{question}\x07");
            // One for each time that Enter is pressed.
            h.feed(&question);
            assert_eq!(h.answers(), [] as [&str; 0]);
            assert!(!h.term.guard_key(GuardKey::Enter));
            h.feed(&question.repeat(3));
            assert_eq!(h.answers(), [report(nonce, &fields)]);
        }
    }

    #[test]
    fn nobody_asked() {
        let mut h = Harness::on_host("prod-1");
        h.run("rm -rf x");
        assert_eq!(h.banner(), Some((BannerKind::Unguarded, "rm")));
        h.end();
        assert!(h.finished().is_unguarded && h.finished().is_production);
        // It stays until something is typed.
        h.prompt("A");
        assert_eq!(h.banner(), Some((BannerKind::Unguarded, "rm")));
        assert!(h.term.dismiss_guard());

        // What was asked about is not what runs.
        assert_eq!(h.ask("ls"), Some(0));
        h.run("rm -rf x");
        h.end();
        assert!(h.finished().is_unguarded);
        h.prompt("A");
        assert_eq!(h.ask("rm -rf x"), Some(1));
        h.run("rm -rf y");
        h.end();
        assert!(h.finished().is_unguarded && !h.finished().is_confirmed);

        // Sent from here.
        let mut h = Harness::new();
        h.prompt("r");
        h.run("ssh prod-1 reboot");
        h.end();
        assert!(h.finished().is_unguarded && h.finished().is_production);
        h.prompt("r");
        h.run("reboot");
        h.end();
        assert_eq!(h.finished(), CommandFlags::default());
    }

    #[test]
    fn questions_that_are_ignored() {
        let mut h = Harness::on_host("prod-1");
        h.feed("\x1b[?1049h");
        assert_eq!(h.ask("rm -rf x"), None);
        h.feed("\x1b[?1049l");
        assert_eq!(h.banner(), None);
        h.run("cat log");
        assert_eq!(h.ask("rm -rf x"), None);
        assert_eq!(h.banner(), None);
        h.end();

        // There is an end to it.
        h.prompt("A");
        let count = |h: &mut Harness| (0..100).filter(|_| h.ask("reboot").is_some()).count() as u32;
        assert_eq!(count(&mut h), MAX_ANSWERS_PER_PERIOD);

        // Not from something that is no shell with the integration.
        let mut h = Harness::new();
        h.feed("\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(h.ask("ls"), None);
    }

    #[test]
    fn only_the_last_host_counts() {
        let mut h = Harness::on_host("prod-1");
        h.run("ssh staging-1");
        h.scope("enter=id=b&parent=A&kind=ssh&host=staging-1");
        h.prompt("B");
        assert_eq!(h.term.production(), None);
        assert_eq!(h.ask("reboot"), Some(0));
        let depth = h.term.row_depths(crate::index::Line(0), crate::index::Line(19)).unwrap();
        assert!(depth.into_iter().any(|row| row.depth == 2 && row.production == 0b01));
        // Another shell on the same host.
        h.scope("exit=id=b&status=0&reason=exit");
        h.end();
        h.prompt("A");
        assert_eq!(h.term.production().as_deref(), Some("prod-1"));
        h.run("sudo -i");
        h.scope("enter=id=c&parent=A&kind=sudo&user=root");
        h.prompt("C");
        assert_eq!(h.term.production().as_deref(), Some("prod-1"));
        assert_eq!(h.term.blocks().active().unwrap().production_levels, 0b11);
    }

    #[test]
    fn kubernetes_contexts() {
        let mut h = Harness::new();
        h.prompt("r");
        h.feed("\x1b]133;P;k=e;env=kube=live-eu\x07");
        assert_eq!(h.term.production().as_deref(), Some("live-eu"));
        assert_eq!(h.ask("kubectl delete pod x"), Some(1));
        assert_eq!(h.ask("rm -rf x"), Some(0));
        h.run("kubectl exec -it x -- bash");
        h.scope("enter=id=a&parent=r&kind=kube&context=live-eu&pod=x");
        h.prompt("A");
        assert_eq!(h.ask("rm -rf x"), Some(1));
    }

    /// Marks that say the shell is somewhere else do not make it so.
    #[test]
    fn forged_marks_do_not_end_production() {
        for forged in [
            "exit=id=a&status=0&reason=exit",
            "exit=id=a&reason=lost",
            "here=id=r",
            "enter=id=x&parent=r&kind=ssh&host=staging-1",
            "here=id=other",
        ] {
            let mut h = Harness::on_host("prod-1");
            h.scope(forged);
            assert!(h.term.production().is_some(), "{forged}");
            // The name of the first shell is random.
            if forged != "here=id=r" {
                h.run("cat file");
                h.scope(forged);
                assert!(h.term.production().is_some(), "{forged}");
                h.end();
                h.prompt("A");
                assert!(h.term.production().is_some(), "{forged}");
            }
        }

        // It does end with the command that opened it.
        let mut h = Harness::on_host("prod-1");
        h.scope("exit=id=a&status=0&reason=exit");
        assert!(h.term.production().is_some());
        h.end();
        h.prompt("r");
        assert_eq!(h.term.production(), None);
    }

    /// Whatever the header says counts while no shell confirmed to be there.
    #[test]
    fn unconfirmed_scopes() {
        let mut h = Harness::new();
        h.prompt("r");
        h.run("ssh staging-1; ssh prod-1");
        assert_eq!(h.term.production().as_deref(), Some("prod-1"));
        h.scope("enter=id=a&parent=r&kind=ssh&host=staging-1&si=0");
        assert_eq!(h.term.production().as_deref(), Some("prod-1"));
        h.end();

        let mut h = Harness::new();
        h.prompt("r");
        h.run("ssh prod-1 tail -f log");
        assert_eq!(h.term.production(), None);
    }

    fn typed(h: &mut Harness, line: &str) -> bool {
        for c in line.chars() {
            assert!(!h.term.guard_key(GuardKey::Text(&c.to_string())));
        }
        h.term.guard_key(GuardKey::Enter)
    }

    #[test]
    fn shells_that_do_not_ask() {
        for enter in ["enter=id=a&parent=r&kind=ssh&host=prod-1&si=0", "x"] {
            let mut h = Harness::new();
            h.prompt("r");
            h.run("ssh prod-1");
            h.scope(enter);
            assert!(!typed(&mut h, "ls"), "{enter}");
            assert!(!typed(&mut h, ""), "{enter}");
            assert!(typed(&mut h, "rm -rf x"), "{enter}");
            assert_eq!(h.banner(), Some((BannerKind::Held, "rm")));
            assert!(!h.term.guard_key(GuardKey::Enter));
            assert_eq!(h.banner(), None);

            // Another key first.
            assert!(typed(&mut h, "rm -rf xy"));
            h.term.guard_key(GuardKey::Backspace);
            assert_eq!(h.banner(), None);
            assert!(h.term.guard_key(GuardKey::Enter));
            h.term.guard_key(GuardKey::Clear);
            assert!(!h.term.guard_key(GuardKey::Enter));

            // From the history.
            h.term.guard_key(GuardKey::Other);
            assert!(h.term.guard_key(GuardKey::Enter));
            assert_eq!(h.banner(), Some((BannerKind::Held, "untracked")));
            assert!(!h.term.guard_key(GuardKey::Enter));

            // Something with the whole screen, or the mouse.
            for mode in ["1049", "1000"] {
                h.feed(&format!("\x1b[?{mode}h"));
                assert!(!typed(&mut h, "rm -rf x"));
                h.feed(&format!("\x1b[?{mode}l"));
            }

            // Now that something was typed, nobody can say that it does ask.
            h.scope("here=id=x&guard=1");
            h.feed("\x1b]133;A\x07$ \x1b]133;B\x07");
            assert!(typed(&mut h, "rm -rf x"), "{enter}");
        }
    }

    #[test]
    fn pasting_into_shells_that_do_not_ask() {
        let mut h = Harness::new();
        h.prompt("r");
        h.run("ssh prod-1");
        assert!(!h.term.guard_paste("ls\n"));
        assert!(!h.term.guard_paste("rm -rf x"));
        assert!(h.term.guard_key(GuardKey::Enter));
        h.term.guard_key(GuardKey::Clear);
        assert!(h.term.guard_paste("cd x\nrm -rf x\n"));
        assert_eq!(h.banner(), Some((BannerKind::HeldPaste, "rm")));
        assert!(!h.term.guard_paste("cd x\nrm -rf x\n"));
        assert_eq!(h.banner(), None);
        assert!(h.term.guard_paste("rm -rf x\n"));
        h.term.guard_key(GuardKey::Text(" "));
        assert!(h.term.guard_paste("rm -rf x\n"));
        // The shell gets it as a whole, and it does not run.
        h.feed("\x1b[?2004h");
        assert!(!h.term.guard_paste("rm -rf x\n"));
    }

    #[test]
    fn enter_is_only_held_where_nobody_else_does() {
        let mut h = Harness::new();
        h.prompt("r");
        assert!(!typed(&mut h, "rm -rf x"));
        h.run("ssh prod-1");
        h.scope("enter=id=a&parent=r&kind=ssh&host=prod-1&up=0");
        // The password.
        assert!(!typed(&mut h, "rm -rf x"));
        h.scope("up=id=a");
        h.scope("here=id=A&shell=bash&guard=1");
        h.feed("\x1b]133;A\x07$ \x1b]133;B\x07");
        assert!(!typed(&mut h, "rm -rf x"));
        // In a program, which is not ours to judge.
        h.run("python");
        assert!(!typed(&mut h, "rm -rf x"));
        h.end();

        // It says that it asks, but there is reason to doubt it.
        h.term.blocks.scopes.top_mut().scope.is_opaque = true;
        h.prompt("A");
        assert!(typed(&mut h, "rm -rf x"));
        assert!(!h.term.guard_key(GuardKey::Enter));
        // If it does ask after all, once is enough.
        assert_eq!(h.ask("rm -rf x"), Some(0));
        h.run("rm -rf x");
        h.end();
        assert!(h.finished().is_confirmed && !h.finished().is_unguarded);

        let off = Rules { hold_without_integration: false, ..rules() };
        let mut h = Harness::with(off);
        h.prompt("r");
        h.run("ssh prod-1");
        assert!(!typed(&mut h, "rm -rf x"));
    }

    #[test]
    fn answers_that_come_too_late() {
        let mut h = Harness::on_host("prod-1");
        h.ask("rm -rf x");
        h.feed("\x1b]133;P;k=guard;late=run\x07");
        assert_eq!(h.banner(), None);
        h.run("rm -rf x");
        h.end();
        assert!(h.finished().is_unguarded);
        h.prompt("A");
        h.term.dismiss_guard();
        h.feed("\x1b]133;P;k=guard;late=held\x07");
        assert_eq!(h.banner(), Some((BannerKind::Held, "unanswered")));
    }

    #[test]
    fn commands_of_several_lines() {
        let mut h = Harness::on_host("prod-1");
        assert_eq!(h.ask("for x in a; do\nrm -rf $x"), Some(1));
        assert_eq!(h.ask("for x in a; do\nrm -rf $x"), Some(2));
        h.term.guard_key(GuardKey::Text("done"));
        h.run("for x in a; do rm -rf $x; done");
        h.end();
        assert!(h.finished().is_confirmed);
    }

    #[test]
    fn without_a_configuration() {
        let mut h = Harness::with(Rules::default());
        h.prompt("r");
        h.run("ssh prod-1 reboot");
        h.end();
        assert_eq!(h.finished(), CommandFlags::default());
        assert_eq!((h.banner(), h.term.production()), (None, None));
    }
}
