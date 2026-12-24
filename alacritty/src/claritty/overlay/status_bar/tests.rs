use super::*;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

use crate::claritty::overlay::Theme;
use crate::display::SizeInfo;

const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";

/// A terminal with a status bar, of 40x9 cells and the bar.
struct Fixture {
    terminal: Term<VoidListener>,
    parser: Processor<StdSyncHandler>,
    layer: StatusBarLayer,
    size: SizeInfo,
}

impl Fixture {
    fn new() -> Self {
        let mut size = SizeInfo::new(400., 200., 10., 20., 0., 0., false);
        size.reserve_status_bar(BarPosition::Bottom);
        let mut layer = StatusBarLayer::new(&UiConfig::default());
        layer.local_host = Some("box".into());
        layer.home = Some("/home/me".into());
        layer.editor = Editor::Command("vi".into());
        let terminal = Term::new(TermConfig::default(), &size, VoidListener);
        Self { terminal, parser: Processor::new(), layer, size }
    }

    fn print(&mut self, text: &str) {
        self.parser.advance(&mut self.terminal, text.as_bytes());
    }

    fn prompt(&mut self, host: &str, directory: &str) {
        self.print(&format!("\x1b]7;file://{host}{directory}\x07{PROMPT}"));
    }

    fn update(&mut self) {
        let offset = self.terminal.grid().display_offset();
        let frame = FrameInfo::new(&self.size, 1., offset, Theme::default());
        self.layer.update(&self.terminal, &frame);
    }

    fn click(&mut self, click: Click) -> Vec<OverlayAction> {
        self.layer.clicked = Some(click);
        self.update();
        std::mem::take(&mut self.layer.ready)
    }

    /// Report the environment, as the shell does before a prompt.
    fn report(&mut self, facts: &str) {
        self.print(&format!("\x1b]133;P;k=e;env={facts}\x07"));
    }

    /// Branch and badges in the bar.
    fn environment(&self) -> (Option<String>, Vec<String>) {
        let model = self.layer.model();
        let badges = model.badges.into_iter().map(|badge| {
            format!("{} {}{}", badge.label, badge.value, if badge.is_warning { "!" } else { "" })
        });
        (model.git.map(|git| git.head), badges.collect())
    }

    fn host(&self) -> Option<&str> {
        self.layer.host.as_ref().map(|host| host.name.as_str())
    }

    fn lines(&self) -> Option<Lines> {
        self.layer.running.as_ref()?.output.lines
    }
}

#[test]
fn a_row_is_reserved() {
    let mut size = SizeInfo::new(400., 200., 10., 20., 5., 5., false);
    let lines = size.screen_lines();
    size.reserve_status_bar(BarPosition::Bottom);
    assert_eq!(size.screen_lines(), lines - 1);
    assert_eq!(size.padding_y(), 5.);
    // The padding is part of the bar.
    assert_eq!(size.status_bar(), Some((175., 25.)));
    assert_eq!(size.available_lines(), size.screen_lines());

    let mut size = SizeInfo::new(400., 200., 10., 20., 5., 5., false);
    size.reserve_status_bar(BarPosition::Top);
    assert_eq!(size.screen_lines(), lines - 1);
    assert_eq!((size.padding_y(), size.padding_bottom()), (25., 5.));
    assert_eq!(size.status_bar(), Some((0., 25.)));
    assert_eq!(size.available_lines(), size.screen_lines());

    // Nothing to share.
    let mut size = SizeInfo::new(400., 40., 10., 20., 0., 0., false);
    size.reserve_status_bar(BarPosition::Bottom);
    assert_eq!((size.screen_lines(), size.status_bar()), (2, None));
}

#[test]
fn directories_run_only_at_an_empty_prompt() {
    let mut fixture = Fixture::new();
    fixture.prompt("box", "/srv/it's/here");
    fixture.update();
    assert_eq!(fixture.layer.directory.len(), 4);

    let cd = || Click::ChangeDirectory("/srv/it's".into());
    let actions = fixture.click(cd());
    assert_eq!(actions.len(), 2, "{actions:?}");
    assert!(matches!(&actions[0], OverlayAction::Paste(text) if text == "cd .."));
    assert!(matches!(&actions[1], OverlayAction::WriteToPty(bytes) if bytes == b"\r"));

    // Typed text.
    fixture.print("ls");
    assert!(matches!(&fixture.click(cd())[..], [OverlayAction::Paste(_)]));

    // A running command.
    fixture.print("\r\n\x1b]133;C\x07");
    assert!(fixture.click(cd()).is_empty());
}

#[test]
fn typing_after_a_click_takes_it_back() {
    let mut fixture = Fixture::new();
    fixture.prompt("box", "/srv");
    fixture.update();
    fixture.layer.clicked = Some(Click::ChangeDirectory("/".into()));
    fixture.layer.on_terminal_input();
    fixture.update();
    assert!(fixture.layer.ready.is_empty());
}

#[test]
fn scopes_are_shown_as_a_chain() {
    let mut fixture = Fixture::new();
    let scope = |what: &str| format!("\x1b]133;P;k=scope;{what}\x07");
    let run = |command: &str| format!("\r\n\x1b]133;C;cmdline_url={command}\x07");
    let chain = |fixture: &mut Fixture| {
        fixture.update();
        let host = fixture.layer.host.clone()?;
        Some(host.outer.into_iter().chain([host.name]).collect::<Vec<_>>().join(" › "))
    };

    fixture.print(&scope("here=id=r"));
    fixture.prompt("box", "/home/me");
    fixture.print(&(run("nix-shell") + &scope("enter=id=n&kind=nix&name=ops")));
    assert_eq!(chain(&mut fixture).as_deref(), Some("nix: ops"));
    fixture.print(&scope("here=id=n"));
    fixture.report("nix=impure&nix_name=ops");
    fixture.prompt("box", "/home/me");
    assert_eq!(chain(&mut fixture).as_deref(), Some("nix: ops"));
    assert!(fixture.layer.model().badges.is_empty());
    // Still on this machine.
    assert_eq!(fixture.layer.directory[0].label, "~");

    fixture.print(&(run("ssh%20jump") + &scope("enter=id=a&kind=ssh&label=deploy@jump&host=jump")));
    assert_eq!(chain(&mut fixture).as_deref(), Some("nix: ops › deploy@jump"));
    assert!(fixture.layer.directory.is_empty());
    fixture.print(&scope("here=id=A"));
    fixture.prompt("jump", "/srv");
    // A shell that was not announced, and has not reported anything.
    fixture.print(&run("ssh%20worker"));
    assert_eq!(chain(&mut fixture).as_deref(), Some("nix: ops › deploy@jump › worker"));
    fixture.print("\x1b]133;D;0\x07");

    fixture.print(&scope("exit=id=a&reason=lost&status=255"));
    fixture.print("\x1b]133;D;255\x07");
    fixture.prompt("box", "/home/me");
    assert_eq!(chain(&mut fixture).as_deref(), Some("nix: ops"));
    fixture.print(&scope("here=id=r"));
    fixture.prompt("box", "/home/me");
    assert_eq!(chain(&mut fixture), None);
}

#[test]
fn remote_shells_have_a_host() {
    let mut fixture = Fixture::new();
    fixture.prompt("box", "/srv");
    fixture.update();
    assert_eq!(fixture.host(), None);
    assert!(fixture.layer.repository_directory.is_some());

    // One that reports nothing.
    fixture.print("ssh me@web\r\n\x1b]133;C\x07");
    fixture.update();
    assert_eq!(fixture.host(), Some("me@web"));
    assert!(fixture.layer.directory.is_empty() && fixture.layer.repository_directory.is_none());

    fixture.print("\x1b]133;D;0\x07");
    fixture.prompt("box", "/srv");
    fixture.update();
    assert_eq!(fixture.host(), None);

    // One that does. Nothing there can be changed to from here.
    fixture.prompt("elsewhere", "/srv/api");
    fixture.update();
    assert_eq!(fixture.host(), Some("elsewhere"));
    assert!(fixture.layer.directory.iter().all(|crumb| crumb.path.is_none()));
    assert!(fixture.layer.repository_directory.is_none());
}

#[test]
fn output_is_counted() {
    let mut fixture = Fixture::new();
    fixture.prompt("box", "/");
    fixture.print("x\r\n\x1b]133;C\x07");
    fixture.update();
    assert_eq!(fixture.lines(), Some(Lines { count: 0, more: false }));
    fixture.print("a\r\nb");
    fixture.update();
    assert_eq!(fixture.lines(), Some(Lines { count: 2, more: false }));
    for _ in 0..50 {
        fixture.print("\r\nc");
        fixture.update();
    }
    assert_eq!(fixture.lines(), Some(Lines { count: 52, more: false }));
    fixture.print(&"\r\nc".repeat(500));
    fixture.update();
    assert_eq!(fixture.lines(), Some(Lines { count: 552, more: false }));

    // Another screen has no lines worth counting.
    fixture.print("\x1b[?1049h");
    fixture.update();
    assert_eq!(fixture.lines(), None);
    fixture.print("\x1b[?1049l");
    fixture.update();
    assert_eq!(fixture.lines(), Some(Lines { count: 552, more: false }));
}

#[test]
fn evicted_output_is_counted_as_more() {
    let mut fixture = Fixture::new();
    fixture.terminal.set_options(TermConfig { scrolling_history: 20, ..Default::default() });
    fixture.prompt("box", "/");
    fixture.print("x\r\n\x1b]133;C\x07");
    fixture.print(&"c\r\n".repeat(200));
    fixture.update();
    assert_eq!(fixture.lines(), Some(Lines { count: 28, more: true }));
}

#[test]
fn repository_is_read_when_something_happened() {
    let mut fixture = Fixture::new();
    fixture.prompt("box", "/srv");
    fixture.update();
    assert_eq!(fixture.layer.requests.len(), 1);
    fixture.update();
    fixture.print("x");
    fixture.update();
    assert_eq!(fixture.layer.requests.len(), 1);

    fixture.print("\r\n\x1b]133;C\x07\x1b]133;D;0\x07");
    fixture.prompt("box", "/srv");
    fixture.update();
    assert_eq!(fixture.layer.requests.len(), 2);

    // Answers to earlier questions do not count.
    let head = Head { root: "/srv".into(), name: "main".into(), is_detached: false };
    let answer =
        |generation, status| Response::Git { generation, head: Some(head.clone()), status };
    let status = Status { changed: 2, ..Default::default() };
    let generation = fixture.layer.git.generation;
    fixture.layer.answer(answer(generation - 1, Some(status)));
    assert_eq!(fixture.layer.git.head, None);
    fixture.layer.answer(answer(generation, Some(status)));
    let git = fixture.layer.model().git.unwrap();
    assert_eq!((git.changed, git.is_count_stale), (2, false));

    // No telling: the old numbers stay, but look like that.
    fixture.layer.answer(answer(generation, None));
    let git = fixture.layer.model().git.unwrap();
    assert_eq!((git.changed, git.is_count_stale), (2, true));

    let mut other = head.clone();
    other.name = "topic".into();
    fixture.layer.answer(Response::Head { generation, head: Some(other) });
    assert_eq!(fixture.layer.model().git.unwrap().changed, 0);
}

#[test]
fn environment_is_what_the_shell_reported() {
    let mut fixture = Fixture::new();
    let shows = |branch: Option<&str>, badges: &[&str]| {
        (branch.map(str::to_owned), badges.iter().map(|badge| badge.to_string()).collect())
    };
    fixture.report("branch=main&aws=dev");
    fixture.prompt("box", "/srv");
    fixture.update();
    assert_eq!(fixture.environment(), shows(Some("main"), &["aws dev"]));

    // Badges change without anything else, and ask for nothing.
    let requests = fixture.layer.requests.len();
    fixture.report("branch=main&nix=impure&kube=eu-prod&kube_ns=web");
    fixture.update();
    let badges = ["nix dev shell", "k8s eu-prod/web!"];
    assert_eq!(fixture.environment(), shows(Some("main"), &badges));
    assert_eq!(fixture.layer.requests.len(), requests);

    // Nothing is known about where a command connects to.
    fixture.print("ssh me@web\r\n\x1b]133;C\x07");
    fixture.update();
    assert_eq!(fixture.environment(), shows(None, &[]));

    // Unless there is a shell that tells.
    fixture.prompt("elsewhere", "/srv/api");
    fixture.report("branch=there&kube=lab");
    fixture.update();
    assert_eq!(fixture.environment(), shows(Some("there"), &["k8s lab"]));
    fixture.print("x\r\n\x1b]133;C\x07\x1b]133;D;0\x07");
    fixture.update();
    assert_eq!(fixture.environment(), shows(Some("there"), &["k8s lab"]));

    let mut config = UiConfig::default();
    config.status_bar.warn_contexts = vec!["la?".into()];
    fixture.layer.config_changed(&config);
    fixture.update();
    assert_eq!(fixture.environment().1, ["k8s lab!"]);
}

#[test]
fn latest_branch_counts() {
    let mut fixture = Fixture::new();
    fixture.report("branch=main");
    fixture.prompt("box", "/srv");
    fixture.update();
    let read = |fixture: &mut Fixture, name: &str| {
        let head = Head { root: "/srv".into(), name: name.into(), is_detached: false };
        let status = Some(Status { changed: 2, ..Default::default() });
        let generation = fixture.layer.git.generation;
        fixture.layer.answer(Response::Git { generation, head: Some(head), status });
    };
    let git = |fixture: &Fixture| {
        let git = fixture.layer.model().git.unwrap();
        (git.head, git.changed, git.is_detached)
    };
    read(&mut fixture, "main");
    assert_eq!(git(&fixture), ("main".into(), 2, false));

    // The numbers belong to the other branch.
    fixture.report("branch=topic");
    fixture.update();
    assert_eq!(git(&fixture), ("topic".into(), 0, false));
    read(&mut fixture, "topic");
    assert_eq!(git(&fixture), ("topic".into(), 2, false));

    // Someone else switched, which the shell notices later.
    read(&mut fixture, "other");
    fixture.update();
    assert_eq!(git(&fixture), ("other".into(), 2, false));

    fixture.report("branch=a549e8a");
    fixture.update();
    assert_eq!(git(&fixture), ("a549e8a".into(), 0, true));

    // Out of the repository.
    fixture.report("aws=x");
    fixture.update();
    assert_eq!(fixture.environment(), (None, vec!["aws x".into()]));
}

#[test]
fn notifications_are_for_the_running_command() {
    let mut fixture = Fixture::new();
    assert!(!fixture.layer.toggle_notify());
    fixture.prompt("box", "/");
    fixture.print("x\r\n\x1b]133;C\x07");
    fixture.update();
    let block = fixture.layer.running.as_ref().unwrap().block;
    assert!(fixture.layer.toggle_notify());
    assert_eq!(fixture.layer.notify, Some(block));
    assert!(fixture.layer.toggle_notify());
    assert_eq!(fixture.layer.notify, None);
}

#[test]
fn configuration_overrides_toggling_only_when_it_changes() {
    let mut config = UiConfig::default();
    let mut layer = StatusBarLayer::new(&config);
    assert_eq!(layer.position(), Some(BarPosition::Bottom));
    layer.toggle();
    config.status_bar.position = BarPosition::Top;
    layer.config_changed(&config);
    assert_eq!(layer.position(), None);
    config.status_bar.enabled = false;
    layer.config_changed(&config);
    assert_eq!(layer.position(), None);
    config.status_bar.enabled = true;
    layer.config_changed(&config);
    assert_eq!(layer.position(), Some(BarPosition::Top));
}
