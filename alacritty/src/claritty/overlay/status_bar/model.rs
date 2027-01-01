//! What the bar says, and what it leaves out when there is no room.
//!
//! Nothing here knows about egui. [`Model::fit`] composes the [`Bar`] with everything in it, and
//! leaves out more and more [`Step`] by step until it is narrow enough.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use claritty_core::BlockId;

use crate::claritty::overlay::blocks::format_duration;
use crate::claritty::overlay::icons::Icon;
use crate::claritty::overlay::parts::spaced;

/// Fewest characters of a shortened command.
const MIN_COMMAND: usize = 14;

/// Fewest characters of a shortened directory name.
const MIN_DIRECTORY: usize = 12;

/// Most and fewest characters of what is production.
const MAX_PRODUCTION: usize = 60;
const MIN_PRODUCTION: usize = 24;

const ELLIPSIS: &str = "…";

/// Everything there is to show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    /// Name of what makes this production.
    pub production: Option<String>,
    pub host: Option<Host>,
    pub directory: Vec<Crumb>,
    pub git: Option<Git>,
    pub badges: Vec<Badge>,
    pub state: State,
    pub recording: Option<Recording>,
    pub clock: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Host {
    /// Shells around the one it is about, outermost first.
    pub outer: Vec<String>,
    pub name: String,
    pub label: Option<String>,
    /// A rule matched.
    pub highlighted: bool,
}

/// A directory in the path to the current one, which is the last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    /// `None` if it cannot be changed to.
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Git {
    /// Branch, or commit if none is checked out.
    pub head: String,
    pub is_detached: bool,
    pub ahead: usize,
    pub behind: usize,
    pub changed: usize,
    /// `head` is about to be read again, and that is taking a while.
    pub is_stale: bool,
    /// The same for the numbers.
    pub is_count_stale: bool,
}

/// Something about the environment of the shell, like `nix: dev shell`, or only a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub label: String,
    pub value: String,
    /// For something that is easily confused with something harmless.
    pub is_warning: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum State {
    /// Nothing ran yet.
    #[default]
    None,
    Finished {
        block: BlockId,
        exit_code: Option<i32>,
        duration: Option<Duration>,
    },
    Running {
        command: String,
        elapsed: Duration,
        lines: Option<Lines>,
        /// How long it takes most of the time.
        usual: Option<Duration>,
        notify: Notify,
    },
}

/// Lines of output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lines {
    pub count: usize,
    /// There were more, which are gone.
    pub more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notify {
    pub is_on: bool,
    /// Key that toggles it.
    pub key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recording {
    On,
    Off,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Dim,
    /// For what is off.
    Separator,
    Accent,
    Running,
    Directory,
    Good,
    Bad,
    Warning,
    /// Color of the matching host rule.
    Host,
}

/// What a click does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Click {
    ChangeDirectory(PathBuf),
    ScrollTo(BlockId),
    ToggleNotify,
    ToggleHistory,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(String),
    /// Text that may be cut off, but not to fewer characters than this.
    Elastic(String, usize),
    /// Name of a key.
    Key(String),
    Dot,
    Icon(Icon),
    /// Progress from 0 to 1.
    Progress(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub content: Content,
    pub tone: Tone,
    pub click: Option<Click>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Segment {
    pub pieces: Vec<Piece>,
    /// Color behind it.
    pub fill: Option<Tone>,
}

/// Segments from left to right, in two groups at the ends of the bar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bar {
    pub left: Vec<Segment>,
    pub right: Vec<Segment>,
}

/// Something to leave out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Clock,
    Recording,
    Notify,
    Changes,
    AheadBehind,
    /// One more directory in the middle of the path.
    MiddleDirectory,
    Usual,
    Lines,
    Badges,
    /// One more of the shells around the current one.
    OuterScope,
    Git,
    FirstDirectory,
    Duration,
    Directory,
    Host,
}

/// What is left out.
#[derive(Debug, Clone, Copy, Default)]
struct Omitted {
    clock: bool,
    recording: bool,
    notify: bool,
    changes: bool,
    ahead_behind: bool,
    middle_directories: usize,
    usual: bool,
    lines: bool,
    badges: bool,
    outer_scopes: usize,
    git: bool,
    first_directory: bool,
    duration: bool,
    directory: bool,
    host: bool,
}

impl Omitted {
    fn add(&mut self, step: Step) {
        match step {
            Step::Clock => self.clock = true,
            Step::Recording => self.recording = true,
            Step::Notify => self.notify = true,
            Step::Changes => self.changes = true,
            Step::AheadBehind => self.ahead_behind = true,
            Step::MiddleDirectory => self.middle_directories += 1,
            Step::Usual => self.usual = true,
            Step::Lines => self.lines = true,
            Step::Badges => self.badges = true,
            Step::OuterScope => self.outer_scopes += 1,
            Step::Git => self.git = true,
            Step::FirstDirectory => self.first_directory = true,
            Step::Duration => self.duration = true,
            Step::Directory => self.directory = true,
            Step::Host => self.host = true,
        }
    }
}

impl Piece {
    fn text(text: impl Into<String>, tone: Tone) -> Self {
        Self { content: Content::Text(text.into()), tone, click: None }
    }

    fn new(content: Content, tone: Tone) -> Self {
        Self { content, tone, click: None }
    }

    fn on_click(mut self, click: Option<Click>) -> Self {
        self.click = click;
        self
    }
}

impl Segment {
    fn new(pieces: Vec<Piece>) -> Self {
        Self { pieces, fill: None }
    }

    fn filled(mut self, tone: Tone) -> Self {
        self.fill = Some(tone);
        self
    }
}

impl Bar {
    pub fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.left.iter().chain(&self.right)
    }
}

impl Model {
    /// The widest bar that `fits`, or the narrowest there is.
    pub fn fit(&self, mut fits: impl FnMut(&Bar) -> bool) -> Bar {
        let mut omitted = Omitted::default();
        let mut bar = self.compose(&omitted);
        for step in self.steps() {
            if fits(&bar) {
                break;
            }
            omitted.add(step);
            bar = self.compose(&omitted);
        }
        bar
    }

    /// What to leave out, least important first.
    fn steps(&self) -> impl Iterator<Item = Step> + use<> {
        let middle = self.directory.len().saturating_sub(2);
        let scopes = self.host.as_ref().map_or(0, |host| host.outer.len());
        [Step::Clock, Step::Recording, Step::Notify, Step::Changes, Step::AheadBehind]
            .into_iter()
            .chain(std::iter::repeat_n(Step::MiddleDirectory, middle))
            .chain([Step::Usual, Step::Lines, Step::Badges])
            .chain(std::iter::repeat_n(Step::OuterScope, scopes))
            .chain([Step::Git, Step::FirstDirectory, Step::Duration, Step::Directory, Step::Host])
    }

    fn compose(&self, omitted: &Omitted) -> Bar {
        let mut bar = Bar::default();

        // This is never left out.
        if let Some(name) = &self.production {
            let name =
                Content::Elastic(name.chars().take(MAX_PRODUCTION).collect(), MIN_PRODUCTION);
            let pieces =
                vec![Piece::text("PRODUCTION ", Tone::Bad), Piece::new(name, Tone::Normal)];
            bar.left.push(Segment::new(pieces).filled(Tone::Bad));
        }
        if let Some(host) = self.host.as_ref().filter(|_| !omitted.host) {
            bar.left.push(host.segment(omitted));
        }
        if !self.directory.is_empty() && !omitted.directory {
            bar.left.push(directory_segment(&self.directory, omitted));
        }
        if let Some(git) = self.git.as_ref().filter(|_| !omitted.git) {
            bar.left.push(git.segment(omitted));
        }
        if !omitted.badges {
            bar.left.extend(self.badges.iter().map(Badge::segment));
        }

        match &self.state {
            State::None => (),
            State::Finished { block, exit_code, duration } => {
                let duration = duration.filter(|_| !omitted.duration);
                bar.right.push(finished_segment(*block, *exit_code, duration));
            },
            State::Running { command, elapsed, lines, usual, notify } => {
                let lines = lines.filter(|_| !omitted.lines);
                let usual = usual.filter(|_| !omitted.usual);
                bar.left.push(running_segment(command, *elapsed, lines, usual));
                if !omitted.notify {
                    bar.right.push(notify.segment());
                }
            },
        }

        if let Some(recording) = self.recording.filter(|_| !omitted.recording) {
            bar.right.push(recording.segment());
        }
        if let Some(clock) = self.clock.as_ref().filter(|_| !omitted.clock) {
            bar.right.push(Segment::new(vec![Piece::text(clock, Tone::Dim)]));
        }
        bar
    }
}

impl Host {
    fn segment(&self, omitted: &Omitted) -> Segment {
        let tone = if self.highlighted { Tone::Host } else { Tone::Normal };
        let mut pieces = Vec::new();
        if let Some(label) = &self.label {
            pieces.push(Piece::text(format!("{label} "), tone));
        }
        if omitted.outer_scopes > 0 && !self.outer.is_empty() {
            pieces.push(Piece::text(format!("{ELLIPSIS} › "), Tone::Dim));
        }
        for outer in self.outer.iter().skip(omitted.outer_scopes) {
            pieces.push(Piece::text(outer, Tone::Normal));
            pieces.push(Piece::text(" › ", Tone::Dim));
        }
        let name = Content::Elastic(self.name.clone(), MIN_DIRECTORY);
        pieces.push(Piece::new(name, if self.highlighted { Tone::Normal } else { tone }));
        let segment = Segment::new(pieces);
        if self.highlighted { segment.filled(Tone::Host) } else { segment }
    }
}

fn directory_segment(crumbs: &[Crumb], omitted: &Omitted) -> Segment {
    let last = crumbs.len() - 1;
    // Those in the middle go from left to right.
    let hidden = 1..(1 + omitted.middle_directories).min(last.max(1));
    let separator = || Piece::text("/", Tone::Directory);
    let mut pieces = vec![Piece::new(Content::Icon(Icon::Prompt), Tone::Directory)];
    let mut elided = false;
    for (i, crumb) in crumbs.iter().enumerate() {
        if hidden.contains(&i) || (omitted.first_directory && i < last) {
            if !elided {
                pieces.push(Piece::text(ELLIPSIS, Tone::Dim));
                pieces.push(separator());
            }
            elided = true;
            continue;
        }
        let content = if i == last {
            Content::Elastic(crumb.label.clone(), MIN_DIRECTORY)
        } else {
            Content::Text(crumb.label.clone())
        };
        let click = crumb.path.clone().map(Click::ChangeDirectory);
        pieces.push(Piece::new(content, Tone::Directory).on_click(click));
        // The root has its slash already.
        if i < last && crumb.label != "/" {
            pieces.push(separator());
        }
    }
    Segment::new(pieces)
}

impl Git {
    fn segment(&self, omitted: &Omitted) -> Segment {
        let head_tone = if self.is_stale { Tone::Dim } else { Tone::Accent };
        let head = Content::Elastic(self.head.clone(), MIN_DIRECTORY);
        let mut pieces = Vec::new();
        if self.is_detached {
            pieces.push(Piece::text("detached ", Tone::Dim));
        }
        pieces.push(Piece::new(head, head_tone));

        let mut distance = String::new();
        if !omitted.ahead_behind {
            if self.ahead > 0 {
                distance += &format!(" ↑{}", self.ahead);
            }
            if self.behind > 0 {
                distance += &format!(" ↓{}", self.behind);
            }
        }
        if self.changed > 0 && !omitted.changes {
            if !distance.is_empty() {
                distance += " ·";
            }
            pieces.push(Piece::text(distance + " ", Tone::Dim));
            let tone = if self.is_count_stale { Tone::Dim } else { Tone::Warning };
            pieces.push(Piece::text(format!("{} changed", self.changed), tone));
        } else if !distance.is_empty() {
            pieces.push(Piece::text(distance, Tone::Dim));
        }
        Segment::new(pieces)
    }
}

impl Badge {
    fn segment(&self) -> Segment {
        let tone = if self.is_warning { Tone::Warning } else { Tone::Normal };
        if self.value.is_empty() {
            return Segment::new(vec![Piece::text(self.label.clone(), tone)]);
        }
        Segment::new(vec![
            Piece::text(format!("{}: ", self.label), Tone::Dim),
            Piece::new(Content::Elastic(self.value.clone(), MIN_DIRECTORY), tone),
        ])
    }
}

fn finished_segment(block: BlockId, exit_code: Option<i32>, duration: Option<Duration>) -> Segment {
    let (icon, mut text, tone) = match exit_code {
        Some(0) => (Some(Icon::Check), "ok".to_owned(), Tone::Good),
        Some(code) => (Some(Icon::Cross), format!("exit {code}"), Tone::Bad),
        None => (None, "done".to_owned(), Tone::Dim),
    };
    if let Some(duration) = duration {
        text += &format!("  {}", spaced(format_duration(duration)));
    }
    let icon = icon.map(|icon| Piece::new(Content::Icon(icon), tone));
    let pieces = icon.into_iter().chain([Piece::text(text, tone)]);
    Segment::new(pieces.map(|piece| piece.on_click(Some(Click::ScrollTo(block)))).collect())
}

fn running_segment(
    command: &str,
    elapsed: Duration,
    lines: Option<Lines>,
    usual: Option<Duration>,
) -> Segment {
    let mut pieces = vec![
        Piece::new(Content::Dot, Tone::Running),
        Piece::new(Content::Elastic(command.to_owned(), MIN_COMMAND), Tone::Running),
        Piece::text(" · ", Tone::Dim),
        // On its own, as it is all that changes every second.
        Piece::text(format_timer(elapsed), Tone::Dim),
    ];
    if let Some(Lines { count, more }) = lines.filter(|lines| lines.count > 0) {
        let more = if more { "+" } else { "" };
        let noun = if count == 1 { "line" } else { "lines" };
        pieces.push(Piece::text(format!(" · {}{more} {noun}", group_digits(count)), Tone::Dim));
    }
    if let Some(usual) = usual {
        pieces.push(Piece::text(format!(" · usually ~{} ", format_timer(usual)), Tone::Dim));
        let progress = elapsed.as_secs_f32() / usual.as_secs_f32().max(1.);
        pieces.push(Piece::new(Content::Progress(progress.min(1.)), Tone::Running));
    }
    Segment::new(pieces)
}

impl Notify {
    fn segment(&self) -> Segment {
        let click = Some(Click::ToggleNotify);
        let mut pieces = Vec::new();
        if self.is_on {
            pieces.push(Piece::new(Content::Dot, Tone::Accent).on_click(click.clone()));
        } else if let Some(key) = &self.key {
            pieces.push(Piece::new(Content::Key(key.clone()), Tone::Dim).on_click(click.clone()));
        }
        let (text, tone) = if self.is_on {
            ("will notify when done", Tone::Accent)
        } else {
            ("notify when done", Tone::Dim)
        };
        pieces.push(Piece::text(text, tone).on_click(click));
        Segment::new(pieces)
    }
}

impl Recording {
    fn segment(self) -> Segment {
        let (text, mark, mark_tone, tone) = match self {
            Self::On => ("recording", Content::Dot, Tone::Bad, Tone::Normal),
            Self::Off => ("not recording", Content::Dot, Tone::Separator, Tone::Dim),
            Self::Unavailable => {
                ("history unavailable", Content::Icon(Icon::Cross), Tone::Bad, Tone::Bad)
            },
        };
        let click = Some(Click::ToggleHistory);
        Segment::new(vec![
            Piece::new(mark, mark_tone).on_click(click.clone()),
            Piece::text(text, tone).on_click(click),
        ])
    }
}

/// The directories a path leads through. Those of this machine start with `~` where possible, and
/// can be changed to.
pub fn breadcrumbs(path: &Path, home: Option<&Path>, is_local: bool) -> Vec<Crumb> {
    let crumb = |label: String, path: &Path| {
        // Control characters do not survive being pasted.
        let text = path.to_str().filter(|path| !path.chars().any(char::is_control));
        let label = label.chars().map(|c| if c.is_control() { '?' } else { c }).collect();
        Crumb { label, path: text.filter(|_| is_local).map(PathBuf::from) }
    };

    let home = home.filter(|home| is_local && home.parent().is_some());
    let (mut current, rest) =
        match home.and_then(|home| Some((home, path.strip_prefix(home).ok()?))) {
            Some((home, rest)) => (home.to_owned(), rest),
            None => (PathBuf::from("/"), path.strip_prefix("/").unwrap_or(path)),
        };
    let start = if current.parent().is_some() { "~" } else { "/" };
    let mut crumbs = vec![crumb(start.into(), &current)];
    for component in rest.components() {
        let Component::Normal(name) = component else { continue };
        current.push(name);
        crumbs.push(crumb(name.to_string_lossy().into_owned(), &current));
    }
    crumbs
}

/// Time as `0:42`, `12:00` or `1:02:03`, whose width rarely changes.
pub fn format_timer(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    match hours {
        0 => format!("{minutes}:{:02}", seconds % 60),
        _ => format!("{hours}:{minutes:02}:{:02}", seconds % 60),
    }
}

/// `1318` as `1 318`.
fn group_digits(number: usize) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(' ');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text of a bar, with an elastic one at its shortest.
    fn text(bar: &Bar) -> String {
        let segment = |segment: &Segment| {
            let pieces = segment.pieces.iter().map(|piece| match &piece.content {
                Content::Text(text) => text.clone(),
                Content::Elastic(text, min) => text.chars().take(*min).collect(),
                Content::Key(key) => format!("[{key}]"),
                Content::Dot => "* ".into(),
                Content::Icon(Icon::Prompt) => "> ".into(),
                Content::Icon(Icon::Check) => "+ ".into(),
                Content::Icon(_) => "x ".into(),
                Content::Progress(_) => "=====".into(),
            });
            pieces.collect::<String>()
        };
        let group = |group: &[Segment]| group.iter().map(segment).collect::<Vec<_>>().join("|");
        format!("{}||{}", group(&bar.left), group(&bar.right))
    }

    fn fit(model: &Model, width: usize) -> String {
        text(&model.fit(|bar| text(bar).chars().count() <= width))
    }

    fn crumbs(path: &str) -> Vec<Crumb> {
        breadcrumbs(Path::new(path), Some(Path::new("/home/me")), true)
    }

    fn idle() -> Model {
        Model {
            production: None,
            host: None,
            directory: crumbs("/home/me/Computer/work/alacritty"),
            git: Some(Git {
                head: "claritty".into(),
                ahead: 2,
                behind: 1,
                changed: 3,
                ..Default::default()
            }),
            badges: vec![Badge {
                label: "nix".into(),
                value: "dev shell".into(),
                is_warning: false,
            }],
            state: State::Finished {
                block: BlockId(1),
                exit_code: Some(0),
                duration: Some(Duration::from_millis(48_300)),
            },
            recording: Some(Recording::On),
            clock: Some("14:32".into()),
        }
    }

    #[test]
    fn segments_drop_in_order() {
        let model = idle();
        let all = "> ~/Computer/work/alacritty|claritty ↑2 ↓1 · 3 changed|nix: dev shell||\
                   + ok  48.3 s|* recording|14:32";
        assert_eq!(fit(&model, 200), all);
        assert_eq!(fit(&model, all.chars().count()), all);

        let mut width = all.chars().count();
        let mut seen = vec![all.to_owned()];
        while width > 0 {
            width -= 1;
            let text = fit(&model, width);
            if seen.last() != Some(&text) {
                seen.push(text);
            }
        }
        let left = [
            "> ~/Computer/work/alacritty|claritty ↑2 ↓1 · 3 changed|nix: dev shell||+ ok  48.3 s|* recording",
            "> ~/Computer/work/alacritty|claritty ↑2 ↓1 · 3 changed|nix: dev shell||+ ok  48.3 s",
            "> ~/Computer/work/alacritty|claritty ↑2 ↓1|nix: dev shell||+ ok  48.3 s",
            "> ~/Computer/work/alacritty|claritty|nix: dev shell||+ ok  48.3 s",
            "> ~/…/work/alacritty|claritty|nix: dev shell||+ ok  48.3 s",
            "> ~/…/alacritty|claritty|nix: dev shell||+ ok  48.3 s",
            "> ~/…/alacritty|claritty||+ ok  48.3 s",
            "> ~/…/alacritty||+ ok  48.3 s",
            "> …/alacritty||+ ok  48.3 s",
            "> …/alacritty||+ ok",
            "||+ ok",
        ];
        assert_eq!(seen[1..], left);
    }

    #[test]
    fn production_is_never_left_out() {
        let model = Model { production: Some("db-prod-1".into()), ..idle() };
        for width in [20, 40, 80, 200] {
            let text = fit(&model, width);
            assert!(text.starts_with("PRODUCTION db-prod-1"), "{width}: {text}");
        }
    }

    #[test]
    fn running_command_is_kept_longest() {
        let mut model = idle();
        model.badges.clear();
        model.state = State::Running {
            command: "cargo test --workspace".into(),
            elapsed: Duration::from_secs(42),
            lines: Some(Lines { count: 1318, more: false }),
            usual: Some(Duration::from_secs(70)),
            notify: Notify { is_on: false, key: Some("N".into()) },
        };
        let running = "* cargo test --w · 0:42 · 1 318 lines · usually ~1:10 =====";
        assert_eq!(
            fit(&model, 200),
            format!(
                "> ~/Computer/work/alacritty|claritty ↑2 ↓1 · 3 changed|{running}||\
                 [N]notify when done|* recording|14:32"
            )
        );
        assert_eq!(fit(&model, 86), format!("> ~/…/alacritty|claritty|{running}||"));
        assert_eq!(fit(&model, 62), "> ~/…/alacritty|claritty|* cargo test --w · 0:42||");
        assert_eq!(fit(&model, 0), "* cargo test --w · 0:42||");
    }

    #[test]
    fn states() {
        let state = |state| fit(&Model { state, ..Default::default() }, 100);
        let finished = |exit_code, millis| State::Finished {
            block: BlockId(3),
            exit_code,
            duration: Some(Duration::from_millis(millis)),
        };
        assert_eq!(state(State::None), "||");
        assert_eq!(state(finished(Some(101), 6400)), "||x exit 101  6.4 s");
        assert_eq!(state(finished(None, 100)), "||done  100 ms");

        let bar = Model { state: finished(Some(1), 1), ..Default::default() }.fit(|_| true);
        assert_eq!(bar.right[0].pieces[1].tone, Tone::Bad);
        assert_eq!(bar.right[0].pieces[0].click, Some(Click::ScrollTo(BlockId(3))));
    }

    #[test]
    fn detached_and_clean() {
        let git = Git { head: "a549e8a".into(), is_detached: true, ..Default::default() };
        let model = Model { git: Some(git), ..Default::default() };
        assert_eq!(fit(&model, 100), "detached a549e8a||");
    }

    #[test]
    fn badges() {
        let badge = |label: &str, value: &str, is_warning| Badge {
            label: label.into(),
            value: value.into(),
            is_warning,
        };
        let badges = vec![badge("direnv", "", false), badge("k8s", "eu-prod", true)];
        let bar = Model { badges, ..Default::default() }.fit(|_| true);
        assert_eq!(text(&bar), "direnv|k8s: eu-prod||");
        assert_eq!(bar.left[1].pieces[1].tone, Tone::Warning);
    }

    #[test]
    fn outer_scopes_are_left_out_first() {
        let outer = vec!["nix: ops".into(), "jump".into()];
        let host = Host { outer, name: "worker".into(), ..Default::default() };
        let model = Model { host: Some(host), ..Default::default() };
        assert_eq!(fit(&model, 100), "nix: ops › jump › worker||");
        assert_eq!(fit(&model, 25), "… › jump › worker||");
        assert_eq!(fit(&model, 14), "… › worker||");
    }

    #[test]
    fn hosts_are_highlighted_by_rules() {
        let host = |highlighted: bool| Host {
            outer: Vec::new(),
            name: "deploy@api".into(),
            label: highlighted.then(|| "PROD".into()),
            highlighted,
        };
        let bar = |highlighted: bool| {
            Model { host: Some(host(highlighted)), ..Default::default() }.fit(|_| true)
        };
        assert_eq!(text(&bar(true)), "PROD deploy@api||");
        assert_eq!(bar(true).left[0].fill, Some(Tone::Host));
        assert_eq!(text(&bar(false)), "deploy@api||");
        assert_eq!(bar(false).left[0].fill, None);
    }

    #[test]
    fn paths() {
        let labels = |crumbs: Vec<Crumb>| {
            crumbs.into_iter().map(|crumb| crumb.label).collect::<Vec<_>>().join(",")
        };
        assert_eq!(labels(crumbs("/home/me")), "~");
        assert_eq!(labels(crumbs("/home/me/a/b")), "~,a,b");
        assert_eq!(labels(crumbs("/home/meow")), "/,home,meow");
        assert_eq!(labels(crumbs("/")), "/");
        assert_eq!(crumbs("/home/me/a/b")[1].path.as_deref(), Some(Path::new("/home/me/a")));
        assert_eq!(crumbs("/srv/api")[0].path.as_deref(), Some(Path::new("/")));
        assert_eq!(
            fit(&Model { directory: crumbs("/srv/api"), ..Default::default() }, 99),
            "> /srv/api||"
        );

        // Not here, or not possible to paste.
        let remote = breadcrumbs(Path::new("/home/me/x"), Some(Path::new("/home/me")), false);
        assert!(remote.iter().all(|crumb| crumb.path.is_none()));
        assert_eq!(labels(remote), "/,home,me,x");
        let odd = crumbs("/a/b\nc/d");
        assert_eq!(
            odd.iter().map(|crumb| crumb.path.is_some()).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        assert_eq!(labels(odd), "/,a,b?c,d");
        // A home of `/` is no reason to call everything `~`.
        assert_eq!(labels(breadcrumbs(Path::new("/x"), Some(Path::new("/")), true)), "/,x");
    }

    #[test]
    fn numbers() {
        let timer = |seconds| format_timer(Duration::from_secs(seconds));
        assert_eq!(
            [timer(0), timer(42), timer(70), timer(3723)],
            ["0:00", "0:42", "1:10", "1:02:03"]
        );
        assert_eq!([1, 999, 1318, 1234567].map(group_digits), ["1", "999", "1 318", "1 234 567"]);
    }
}
