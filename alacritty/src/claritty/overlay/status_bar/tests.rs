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
    assert!(matches!(&actions[0], OverlayAction::Paste(text) if text.starts_with("cd ")));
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
