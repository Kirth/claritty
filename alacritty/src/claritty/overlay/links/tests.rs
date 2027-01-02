use super::*;

use std::fs;
use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;
use winit::keyboard::ModifiersState;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::index::{Line, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::term::guard::GuardKey;
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use claritty_core::scope::is_remote_command;

use crate::claritty::overlay::Theme;
use crate::claritty::overlay::table::RowRequest;
use crate::claritty::overlay::table::source::row_text;
use crate::display::SizeInfo;

const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";

/// A terminal with a links layer, of 40x10 cells.
struct Fixture {
    terminal: Term<VoidListener>,
    parser: Processor<StdSyncHandler>,
    layer: LinksLayer,
    size: SizeInfo,
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("a.txt"), "top").unwrap();
        fs::write(dir.path().join("sub/b.txt"), "sub").unwrap();

        let size = SizeInfo::new(400., 200., 10., 20., 0., 0., false);
        let mut layer = LinksLayer::new(&UiConfig::default(), Files::new(None));
        layer.local_host = Some("Box.example.org".into());
        layer.editor = Editor::Command("vi".into());
        Self {
            terminal: Term::new(TermConfig::default(), &size, VoidListener),
            parser: Processor::new(),
            layer,
            size,
            dir,
        }
    }

    fn print(&mut self, text: &str) {
        self.parser.advance(&mut self.terminal, text.as_bytes());
    }

    /// Prompt in a directory, and a command with its output.
    fn run(&mut self, host: &str, directory: &Path, output: &str) {
        let directory = directory.to_str().unwrap();
        self.print(&format!("\x1b]7;file://{host}{directory}\x07{PROMPT}"));
        self.print(&format!("x\r\n\x1b]133;C\x07{output}\x1b]133;D;0\x07"));
    }

    /// The same with a command line, and what the shell says its alias stands for.
    fn run_command(&mut self, command: &str, alias: Option<&str>, output: &str) {
        let directory = self.dir.path().to_str().unwrap().to_owned();
        let encode = |text: &str| text.replace('%', "%25").replace(' ', "%20");
        let alias = alias.map(|alias| format!(";alias_url={}", encode(alias))).unwrap_or_default();
        self.print(&format!("\x1b]7;file://box{directory}\x07{PROMPT}{command}\r\n"));
        self.print(&format!("\x1b]133;C;cmdline_url={}{alias}\x07", encode(command)));
        self.print(&format!("{output}\x1b]133;D;0\x07"));
    }

    fn frame(&self, pointer: Option<(usize, usize)>) -> FrameInfo {
        let offset = self.terminal.grid().display_offset();
        let mut frame = FrameInfo::new(&self.size, 1., offset, Theme::default());
        frame.pointer = pointer.map(|(line, column)| Point::new(line, Column(column)));
        frame
    }

    /// Path below the pointer relative to the directory, once that is known.
    fn hover(&mut self, line: usize, column: usize) -> Option<String> {
        let mut frame = self.frame(Some((line, column)));
        frame.terminal_hint =
            self.terminal.grid()[Line(line as i32)][Column(column)].hyperlink().is_some();
        for _ in 0..50 {
            self.layer.update(&self.terminal, &frame);
            if self.layer.hover.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let path = &self.layer.hover.as_ref()?.target.path;
        Some(path.strip_prefix(self.dir.path().to_str().unwrap()).unwrap().into())
    }

    fn point(&mut self, pointer: &PointerState) -> bool {
        let moved = self.layer.pointer.cell != pointer.cell;
        self.layer.on_pointer_change(pointer, moved)
    }

    fn press_at(&self, line: usize, column: usize, button: MouseButton) -> GridPress {
        let cell = Point::new(line, Column(column));
        GridPress {
            button,
            clicks: 1,
            modifiers: ModifiersState::empty(),
            cell,
            point: self.frame(None).viewport_to_grid(cell),
            position: egui::Pos2::ZERO,
            mouse_mode: false,
            covered: false,
        }
    }

    /// Click with the left button.
    fn click(
        &mut self,
        line: usize,
        column: usize,
        modifiers: ModifiersState,
    ) -> Vec<OverlayAction> {
        let click = GridPress { modifiers, ..self.press_at(line, column, MouseButton::Left) };
        let mut actions = Vec::new();
        if !self.layer.on_grid_press(&click, &mut actions) {
            self.layer.on_grid_click(&click, &mut actions);
        }
        actions
    }

    /// Press the right button, returns whether that was for the layer.
    fn right_click(&mut self, line: usize, column: usize) -> bool {
        let press = self.press_at(line, column, MouseButton::Right);
        self.layer.on_grid_press(&press, &mut Vec::new())
    }

    /// The second press of a double click, `None` if it is left to the terminal.
    fn double_click(
        &mut self,
        line: usize,
        column: usize,
        modifiers: ModifiersState,
    ) -> Option<Vec<OverlayAction>> {
        let press = self.press_at(line, column, MouseButton::Left);
        let press = GridPress { clicks: 2, modifiers, ..press };
        let mut actions = Vec::new();
        self.layer.on_grid_press(&press, &mut actions).then_some(actions)
    }
}

#[test]
fn paths_start_at_the_directory_of_their_command() {
    let mut fixture = Fixture::new();
    let (top, sub) = (fixture.dir.path().to_owned(), fixture.dir.path().join("sub"));
    fixture.run("box", &top, "a.txt b.txt\r\n");
    fixture.run("", &sub, "a.txt b.txt\r\n");
    fixture.print(PROMPT);

    assert_eq!(fixture.hover(1, 0).as_deref(), Some("/a.txt"));
    assert_eq!(fixture.layer.link(), Some(&(Point::new(1, Column(0))..=Point::new(1, Column(4)))));
    assert_eq!(fixture.hover(1, 6), None);
    assert_eq!(fixture.hover(3, 0), None);
    assert_eq!(fixture.hover(3, 6).as_deref(), Some("/sub/b.txt"));
    assert_eq!(fixture.hover(3, 5), None);
}

#[test]
fn no_links_for_other_hosts() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("elsewhere", &top, "a.txt\r\n");
    assert_eq!(fixture.hover(1, 0), None);

    assert!(is_local(None, None));
    assert!(is_local(Some("localhost"), None));
    assert!(is_local(Some("BOX"), Some("box.example.org")));
    assert!(is_local(Some("box.lan"), Some("box")));
    assert!(!is_local(Some("box2"), Some("box")));
    assert!(!is_local(Some("box"), None));
}

#[test]
fn wrapped_paths() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, &format!("{} sub/b.txt:12:3\r\n", "x".repeat(33)));
    for (line, column) in [(1, 35), (2, 0), (2, 7)] {
        assert_eq!(fixture.hover(line, column).as_deref(), Some("/sub/b.txt"));
        let link = fixture.layer.hover.clone().unwrap();
        assert_eq!(link.visible, Point::new(1, Column(34))..=Point::new(2, Column(7)));
        assert_eq!(link.position, Some(Position { line: 12, column: Some(3) }));
        assert_eq!(link.text, "sub/b.txt:12:3");
    }
    assert_eq!(fixture.hover(2, 8), None);
}

#[test]
fn hyperlinks() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    let link = |uri: &str| format!("\x1b]8;;{uri}\x07a.txt\x1b]8;;\x07 ");
    let file = format!("file://box{}/sub", top.display());
    let remote = format!("file://elsewhere{}/sub", top.display());
    let output = [link(&file), link("https://example.org"), link(&remote)].concat();
    fixture.run("box", &top, &output);

    // A file link has a path of its own, others stay with the terminal.
    assert_eq!(fixture.hover(1, 1).as_deref(), Some("/sub"));
    assert_eq!(fixture.layer.link(), Some(&(Point::new(1, Column(0))..=Point::new(1, Column(4)))));
    assert_eq!(fixture.hover(1, 7), None);
    assert_eq!(fixture.hover(1, 13), None);
}

/// Whether actions are a command line for the prompt, which runs or not.
fn is_command(actions: &[OverlayAction], command: &str, runs: bool) -> bool {
    match actions {
        [OverlayAction::Paste(text)] => text == command && !runs,
        [OverlayAction::Paste(text), OverlayAction::WriteToPty(bytes)] => {
            text == command && bytes == b"\r" && runs
        },
        _ => false,
    }
}

#[test]
fn clicks() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "sub a.txt a.txt:3\r\n");
    fixture.print(PROMPT);
    let control = ModifiersState::CONTROL;

    assert!(fixture.hover(1, 1).is_some());
    let actions = fixture.click(1, 1, control);
    assert!(is_command(&actions, "cd 'sub'", true), "{actions:?}");
    assert!(!fixture.layer.visible());

    assert!(fixture.right_click(1, 1));
    assert!(fixture.layer.visible() && fixture.layer.captures_keyboard());
    assert!(fixture.layer.on_escape(&mut Vec::new()));
    assert!(!fixture.layer.visible());

    assert!(fixture.hover(1, 5).is_some());
    let actions = fixture.click(1, 5, control);
    assert!(matches!(&actions[..], [OverlayAction::Spawn { .. }]));
    // Not where the link is.
    assert!(fixture.click(1, 1, control).is_empty());
    assert!(!fixture.layer.visible());

    assert!(fixture.hover(1, 11).is_some());
    let actions = fixture.click(1, 11, control);
    assert!(is_command(&actions, " vi +3 'a.txt'", false), "{actions:?}");

    // While a command runs there is no prompt to put anything at: show the menu instead.
    fixture.print("x\r\n\x1b]133;C\x07");
    assert!(fixture.hover(1, 1).is_some());
    assert!(fixture.click(1, 1, control).is_empty());
    assert!(fixture.layer.visible());
}

#[test]
fn commands_run_only_at_an_empty_prompt() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "sub a.txt:3\r\n");
    let control = ModifiersState::CONTROL;
    let cd = "cd 'sub'";

    // No shell integration at the prompt that is showing.
    assert!(fixture.hover(1, 1).is_some());
    assert!(is_command(&fixture.click(1, 1, control), cd, false));

    fixture.print(PROMPT);
    assert!(fixture.hover(1, 1).is_some());
    assert!(is_command(&fixture.click(1, 1, control), cd, true));
    // An editor never starts by itself.
    assert!(fixture.hover(1, 5).is_some());
    assert!(is_command(&fixture.click(1, 5, control), " vi +3 'a.txt'", false));

    // A key that did not show up yet.
    assert!(fixture.hover(1, 1).is_some());
    assert!(fixture.layer.on_terminal_input());
    assert!(is_command(&fixture.click(1, 1, control), cd, false));
    fixture.print("echo ");
    assert!(fixture.hover(1, 1).is_some());
    assert!(is_command(&fixture.click(1, 1, control), cd, false));

    fixture.print("\x1b[5D\x1b[K");
    assert!(fixture.hover(1, 1).is_some());
    fixture.layer.config.execute = false;
    assert!(is_command(&fixture.click(1, 1, control), cd, false));
    fixture.layer.config.execute = true;
    assert!(is_command(&fixture.click(1, 1, control), cd, true));
}

#[test]
fn paths_are_relative_to_the_prompt() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "sub\r\n");
    // The shell is somewhere else now than when the link was printed.
    fixture.print(&format!("\x1b]7;file://box{}/sub\x07{PROMPT}", top.display()));
    let control = ModifiersState::CONTROL;
    assert!(fixture.hover(1, 1).is_some());
    assert!(is_command(&fixture.click(1, 1, control), "cd '.'", true));
    // The next frame knows whether it still is there.
    let absolute = format!("cd '{}'", top.join("sub").display());
    assert!(is_command(&fixture.click(1, 1, control), &absolute, false));
}

#[test]
fn double_clicks() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "sub other\r\n");
    fixture.print(PROMPT);
    let none = ModifiersState::empty();
    let is_cd = |actions: &[OverlayAction]| is_command(actions, "cd 'sub'", true);

    // The first click does nothing.
    assert!(fixture.hover(1, 1).is_some());
    assert!(fixture.click(1, 1, none).is_empty());
    assert!(!fixture.layer.visible());
    assert!(is_cd(&fixture.double_click(1, 1, none).unwrap()));
    assert!(!fixture.layer.visible());
    // The third one is for the terminal, and so is the second one with `Ctrl`.
    let triple = GridPress { clicks: 3, ..fixture.press_at(1, 1, MouseButton::Left) };
    assert!(!fixture.layer.on_grid_press(&triple, &mut Vec::new()));
    assert!(fixture.double_click(1, 1, ModifiersState::CONTROL).is_none());

    // The application gets presses without Shift, and something can be on top of the text.
    let press = fixture.press_at(1, 1, MouseButton::Right);
    let reported = GridPress { mouse_mode: true, ..press.clone() };
    assert!(!fixture.layer.on_grid_press(&reported, &mut Vec::new()));
    let covered = GridPress { covered: true, ..press };
    assert!(!fixture.layer.on_grid_press(&covered, &mut Vec::new()));
    let bypassing = GridPress { modifiers: ModifiersState::SHIFT, ..reported };
    assert!(fixture.layer.on_grid_press(&bypassing, &mut Vec::new()));
    assert!(fixture.layer.on_escape(&mut Vec::new()));

    // Text that is no link.
    assert_eq!(fixture.hover(1, 5), None);
    assert!(fixture.double_click(1, 5, none).is_none());
    assert!(!fixture.right_click(1, 5));
    assert!(!fixture.layer.visible());

    // Without a prompt there is only the menu.
    fixture.print("x\r\n\x1b]133;C\x07");
    assert!(fixture.hover(1, 1).is_some());
    assert!(fixture.double_click(1, 1, none).unwrap().is_empty());
    assert!(fixture.layer.visible());
}

#[test]
fn clicks_before_the_answer_are_undecided() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "sub other\r\n");
    fixture.print(PROMPT);
    let right = fixture.press_at(1, 1, MouseButton::Right);
    let left = |clicks| GridPress { clicks, ..fixture.press_at(1, 1, MouseButton::Left) };
    let (single, double, triple) = (left(1), left(2), left(3));

    // The pointer just moved there, no frame was drawn yet.
    assert!(fixture.layer.is_undecided(&right));
    assert!(fixture.layer.is_undecided(&double));
    // These are for the terminal in any case.
    assert!(!fixture.layer.is_undecided(&single) && !fixture.layer.is_undecided(&triple));
    let control = GridPress { modifiers: ModifiersState::CONTROL, ..double.clone() };
    assert!(!fixture.layer.is_undecided(&control));
    let reported = GridPress { mouse_mode: true, ..double.clone() };
    assert!(!fixture.layer.is_undecided(&reported));
    let covered = GridPress { covered: true, ..double.clone() };
    assert!(!fixture.layer.is_undecided(&covered));

    // The first frame asks, a later one knows.
    let frame = fixture.frame(Some((1, 1)));
    fixture.layer.update(&fixture.terminal, &frame);
    assert!(fixture.layer.hover.is_none() && fixture.layer.is_undecided(&double));
    assert!(fixture.hover(1, 1).is_some());
    assert!(!fixture.layer.is_undecided(&double));
    // The same place after scrolling is another one.
    let scrolled = GridPress { point: Point::new(Line(0), Column(1)), ..double };
    assert!(fixture.layer.is_undecided(&scrolled));

    // Nothing with that name.
    assert!(fixture.hover(1, 5).is_none());
    let other = GridPress { clicks: 2, ..fixture.press_at(1, 5, MouseButton::Left) };
    assert!(!fixture.layer.is_undecided(&other));

    fixture.layer.config.menu_button = MenuButton::Left;
    assert!(!fixture.layer.is_undecided(&right));
}

#[test]
fn menu_with_the_left_button() {
    let mut fixture = Fixture::new();
    fixture.layer.config.menu_button = MenuButton::Left;
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "sub\r\n");
    fixture.print(PROMPT);
    let none = ModifiersState::empty();

    assert!(fixture.hover(1, 1).is_some());
    assert!(fixture.double_click(1, 1, none).is_none());
    assert!(!fixture.right_click(1, 1));
    assert!(!fixture.layer.visible());
    assert!(fixture.click(1, 1, none).is_empty());
    assert!(fixture.layer.visible());
    assert!(!fixture.click(1, 1, ModifiersState::CONTROL).is_empty());
    assert!(!fixture.layer.visible());
}

#[test]
fn menu_closes_when_its_link_is_gone() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "a.txt\r\nother\r\n");
    let open = |fixture: &mut Fixture| {
        assert!(fixture.hover(1, 0).is_some());
        assert!(fixture.right_click(1, 0));
        assert!(fixture.layer.visible());
    };
    let update = |fixture: &mut Fixture| {
        let frame = fixture.frame(None);
        fixture.layer.update(&fixture.terminal, &frame);
        fixture.layer.visible()
    };

    open(&mut fixture);
    fixture.print("more output");
    assert!(update(&mut fixture));
    fixture.print("\x1b[2;1Hb");
    assert!(!update(&mut fixture));

    fixture.print("\x1b[2;1Ha");
    open(&mut fixture);
    fixture.print(&"\x1b[10;1H\n".repeat(3));
    assert!(!update(&mut fixture));
}

#[test]
fn no_links_on_covered_cells() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "a.txt\r\n");
    assert!(fixture.hover(1, 0).is_some());

    let mut frame = fixture.frame(Some((1, 0)));
    frame.pointer_covered = true;
    fixture.layer.update(&fixture.terminal, &frame);
    assert_eq!(fixture.layer.link(), None);
    assert!(!fixture.right_click(1, 0));
    assert_eq!(fixture.double_click(1, 0, ModifiersState::empty()).map(|_| ()), None);
    assert!(!fixture.layer.visible());
}

#[test]
fn no_links_in_remote_shells() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_str().unwrap().to_owned();
    let start = |command| {
        format!("\x1b]7;file://box{top}\x07{PROMPT}x\r\n\x1b]133;C;cmdline_url={command}\x07")
    };
    // With an explicit link to a file, which says nothing about the host.
    let link = format!("\x1b]8;;file://{top}/a.txt\x07link\x1b]8;;\x07");
    let output = format!("a.txt  {link}\r\n");

    fixture.print(&format!("{}{output}\x1b]133;D;0\x07", start("ssh%20other")));
    fixture.print(&format!("{}{output}\x1b]133;D;0\x07", start("ls")));
    fixture.print(&format!("{}{output}", start("docker%20exec%20-it%20web%20sh")));

    for (line, expected) in [(1, None), (3, Some("/a.txt")), (5, None)] {
        assert_eq!(fixture.hover(line, 0).as_deref(), expected, "line {line}");
        assert_eq!(fixture.hover(line, 7).as_deref(), expected, "line {line}");
    }

    // Full-screen programs over there.
    fixture.print("\x1b[?1049h\x1b[Ha.txt");
    assert_eq!(fixture.hover(0, 0), None);
}

#[test]
fn no_links_below_the_cursor_of_remote_shells() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_str().unwrap().to_owned();
    fixture.print(&format!("\x1b]7;file://box{top}\x07{PROMPT}x\r\n"));
    fixture.print("\x1b]133;C;cmdline_url=ssh%20other\x07a.txt\r\na.txt\r\na.txt\x1b[2A\r");

    // How far the output went is not known anymore after this.
    fixture.terminal.resize(SizeInfo::new(400., 220., 10., 20., 0., 0., false));
    fixture.terminal.resize(fixture.size);

    for line in 1..=3 {
        assert_eq!(fixture.hover(line, 0), None, "line {line}");
    }
}

#[test]
fn remote_shells() {
    for command in [
        "ssh host",
        "/usr/bin/ssh -p 22 me@host",
        "TERM=xterm ssh host ls",
        "sudo -E ssh host",
        "cd /tmp && ssh host",
        "echo ls | ssh host sh",
        "sleep 1; mosh host",
        "telnet host 80",
        "kubectl exec -it pod -- sh",
        "kubectl -n prod exec pod -- ls",
        "docker exec -it web bash",
        "docker compose exec web bash",
        "podman exec web ls",
    ] {
        assert!(is_remote_command(command), "{command}");
    }

    for command in [
        "",
        "ls",
        "ls ssh",
        "ssh-keygen -l",
        "cat ~/.ssh/config",
        "man ssh",
        "git push",
        "nix-shell -p hello",
        "nix develop",
        "exec bash",
        "docker ps",
        "docker build .",
        "kubectl get pods",
    ] {
        assert!(!is_remote_command(command), "{command}");
    }
}

#[test]
fn tracking() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "a.txt\r\n");
    let state = |column, modifiers, mouse_mode| PointerState {
        cell: Some(Point::new(1, Column(column))),
        modifiers,
        mouse_mode,
        ..Default::default()
    };
    let none = ModifiersState::empty();
    let shift = ModifiersState::SHIFT;

    // Frames only when the pointer enters another cell outside of the link.
    assert!(fixture.point(&state(8, none, false)));
    assert!(!fixture.point(&state(8, shift, false)));
    assert!(fixture.point(&state(0, none, false)));
    assert!(fixture.hover(1, 0).is_some());
    assert!(!fixture.point(&state(3, none, false)));
    assert!(fixture.point(&state(5, none, false)));
    let dragging = PointerState { dragging: true, ..state(9, none, false) };
    assert!(!fixture.point(&dragging));

    // With mouse reporting only while Shift is held.
    fixture.print("\x1b[?1000h");
    fixture.point(&state(0, none, true));
    assert_eq!(fixture.hover(1, 0), None);
    assert!(!fixture.point(&state(1, none, true)));
    assert!(fixture.point(&state(1, shift, true)));
    assert!(fixture.hover(1, 0).is_some());
    assert!(fixture.point(&state(1, none, true)));
    fixture.print("\x1b[?1000l");

    // Not while text is being selected, but once it is.
    fixture.point(&state(0, none, false));
    let mut selection =
        Selection::new(SelectionType::Simple, Point::new(Line(1), Column(0)), Side::Left);
    selection.update(Point::new(Line(1), Column(2)), Side::Right);
    fixture.terminal.selection = Some(selection);
    fixture.point(&PointerState { dragging: true, ..state(1, none, false) });
    assert_eq!(fixture.hover(1, 0), None);
    fixture.point(&state(0, none, false));
    assert!(fixture.hover(1, 0).is_some());
    assert_eq!(fixture.layer.wake_after(), None);
    fixture.terminal.selection = None;

    // With the configured modifiers.
    fixture.layer.config.mods.0 = ModifiersState::CONTROL;
    assert_eq!(fixture.hover(1, 0), None);
    fixture.point(&state(0, ModifiersState::CONTROL, false));
    assert!(fixture.hover(1, 0).is_some());
    // Then `Ctrl` with a click is only ambiguous if a click opens the menu.
    assert!(!fixture.click(1, 0, ModifiersState::CONTROL).is_empty());
    assert!(!fixture.layer.visible());
    fixture.layer.config.menu_button = MenuButton::Left;
    assert!(fixture.click(1, 0, ModifiersState::CONTROL).is_empty());
    assert!(fixture.layer.visible());

    let mut config = UiConfig::default();
    config.links.enabled = false;
    fixture.layer.config_changed(&config);
    assert!(!fixture.layer.visible() && fixture.layer.link().is_none());
    assert_eq!(fixture.hover(1, 0), None);
}

#[test]
fn configuration() {
    let config: Links = toml::from_str("").unwrap();
    assert_eq!(config, Links::default());
    let config: Links =
        toml::from_str("enabled = false\nmods = \"Control|Shift\"\neditor = \"hx\"").unwrap();
    assert!(!config.enabled);
    assert_eq!(config.mods.0, ModifiersState::CONTROL | ModifiersState::SHIFT);
    assert_eq!(config.editor.as_deref(), Some("hx"));
    assert!(config.hover_card && config.execute);
    assert_eq!(config.menu_button, MenuButton::Right);
    let config: Links = toml::from_str("menu_button = \"Left\"").unwrap();
    assert_eq!(config.menu_button, MenuButton::Left);
    let config: Links = toml::from_str("menu_button = \"right\"").unwrap();
    assert_eq!(config.menu_button, MenuButton::Right);
    let config: Links = toml::from_str("execute = false").unwrap();
    assert!(!config.execute);
    let config: Links = toml::from_str("hover_card = false\nhover_delay = 100").unwrap();
    assert!(!config.hover_card);
    assert_eq!(config.hover_delay(), Duration::from_millis(100));
}

/// Hover until the card shows, and check that a frame is asked for at the right time.
fn wait_for_card(fixture: &mut Fixture, line: usize, column: usize) {
    fixture.point(&PointerState {
        cell: Some(Point::new(line, Column(column))),
        ..Default::default()
    });
    assert!(fixture.hover(line, column).is_some());
    assert!(!fixture.layer.visible());
    let wait = fixture.layer.wake_after().expect("no frame for the card");
    assert!(wait <= fixture.layer.config.hover_delay());

    let frame = fixture.frame(Some((line, column)));
    for _ in 0..500 {
        fixture.layer.update(&fixture.terminal, &frame);
        if fixture.layer.visible() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(fixture.layer.visible() && fixture.layer.menu.is_none());
    assert!(!fixture.layer.captures_keyboard());
    assert_eq!(fixture.layer.wake_after(), None);
}

#[test]
fn card() {
    let mut fixture = Fixture::new();
    fixture.layer.config.hover_delay = 60;
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "a.txt sub\r\nx a.txt\r\n");
    let at = |line, column| PointerState {
        cell: Some(Point::new(line, Column(column))),
        ..Default::default()
    };
    let update = |fixture: &mut Fixture, line, column| {
        let frame = fixture.frame(Some((line, column)));
        fixture.layer.update(&fixture.terminal, &frame);
        fixture.layer.visible()
    };

    // It stays while the pointer moves on the link, without frames.
    wait_for_card(&mut fixture, 1, 0);
    assert_eq!(fixture.layer.card.as_ref().unwrap().size, Some(3));
    assert!(!fixture.point(&at(1, 2)));
    assert!(update(&mut fixture, 1, 2));

    // Another link starts over.
    assert!(fixture.point(&at(1, 7)));
    assert!(!update(&mut fixture, 1, 7));
    wait_for_card(&mut fixture, 1, 8);

    // Input hides it until the pointer moves again.
    assert!(fixture.layer.on_terminal_input());
    assert!(!fixture.layer.on_terminal_input());
    assert!(!update(&mut fixture, 1, 8) && fixture.layer.wake_after().is_none());
    assert!(fixture.point(&at(1, 7)));
    assert!(!update(&mut fixture, 1, 7) && fixture.layer.wake_after().is_some());

    // So do dragging and the menu.
    wait_for_card(&mut fixture, 1, 0);
    assert!(fixture.point(&PointerState { dragging: true, ..at(1, 1) }));
    assert!(!fixture.layer.visible());
    wait_for_card(&mut fixture, 1, 6);
    assert!(fixture.right_click(1, 6));
    assert!(fixture.layer.menu.is_some() && fixture.layer.card.is_none());
    assert!(fixture.layer.on_escape(&mut Vec::new()));
    assert!(!update(&mut fixture, 1, 6) && fixture.layer.wake_after().is_none());

    // Something else below a pointer that did not move.
    wait_for_card(&mut fixture, 1, 0);
    fixture.print("\x1b[2;1Hsub  ");
    assert!(!update(&mut fixture, 1, 0));
    assert!(fixture.hover(1, 0).is_some());
    assert_eq!(fixture.layer.wake_after(), None);

    // Turned off.
    let mut config = UiConfig::default();
    config.links.hover_card = false;
    fixture.layer.config_changed(&config);
    assert!(!fixture.point(&at(1, 1)));
    fixture.point(&at(2, 2));
    assert!(fixture.hover(2, 2).is_some());
    assert_eq!(fixture.layer.wake_after(), None);
}

#[test]
fn no_card_for_text_appearing_below_the_pointer() {
    let mut fixture = Fixture::new();
    let top = fixture.dir.path().to_owned();
    fixture.run("box", &top, "");
    fixture.point(&PointerState { cell: Some(Point::new(1, Column(0))), ..Default::default() });
    assert_eq!(fixture.hover(1, 0), None);
    fixture.layer.arrived = Instant::now().checked_sub(Duration::from_secs(5));
    fixture.print("a.txt\r\n");
    assert!(fixture.hover(1, 0).is_some());
    assert!(!fixture.layer.visible());
    assert_eq!(fixture.layer.wake_after(), None);
}

/// Names are in the directory that was listed, not the one the command ran in.
#[test]
fn names_in_listings() {
    let mut fixture = Fixture::new();
    fs::write(fixture.dir.path().join("sub/a.txt"), "other").unwrap();
    fixture.run_command("ls sub", None, "a.txt  b.txt\r\n");
    fixture.run_command("ls . sub", None, ".:\r\na.txt  sub\r\n\r\nsub:\r\na.txt  b.txt\r\n");
    fixture.print(PROMPT);

    assert_eq!(fixture.hover(1, 0).as_deref(), Some("/sub/a.txt"));
    assert_eq!(fixture.hover(1, 5), None);
    assert_eq!(fixture.hover(1, 7).as_deref(), Some("/sub/b.txt"));
    // The command itself is not part of the output.
    assert_eq!(fixture.hover(2, 7).as_deref(), Some("/sub"));

    assert_eq!(fixture.hover(3, 0).as_deref(), Some(""));
    assert_eq!(fixture.hover(4, 0).as_deref(), Some("/a.txt"));
    assert_eq!(fixture.hover(4, 7).as_deref(), Some("/sub"));
    assert_eq!(fixture.hover(6, 0).as_deref(), Some("/sub"));
    // The same text in another paragraph.
    fixture.print("\x1b[8;1Ha.txt  sub  ");
    assert_eq!(fixture.hover(7, 0).as_deref(), Some("/sub/a.txt"));
    assert_eq!(fixture.hover(4, 0).as_deref(), Some("/a.txt"));

    // The default helper starts at the working directory everywhere.
    fixture.layer.config.helpers = false;
    assert_eq!(fixture.hover(1, 0).as_deref(), Some("/a.txt"));
    assert_eq!(fixture.hover(7, 0).as_deref(), Some("/a.txt"));
}

#[test]
fn listings_by_aliases() {
    let mut fixture = Fixture::new();
    fixture.run_command("l sub", None, "b.txt\r\n");
    fixture.run_command("l sub", Some("ls -1"), "b.txt\r\n");
    fixture.run_command("l sub", None, "b.txt\r\n");
    fixture.run_command("web", Some("ssh web"), "a.txt\r\n");
    fixture.print(PROMPT);

    assert_eq!(fixture.hover(1, 0), None);
    assert_eq!(fixture.hover(3, 0).as_deref(), Some("/sub/b.txt"));
    // Known from the command before.
    assert_eq!(fixture.hover(5, 0).as_deref(), Some("/sub/b.txt"));
    assert_eq!(fixture.hover(7, 0), None);
}

/// Without the header there is no telling where the names are, so there are no links.
#[test]
fn listing_with_lost_header() {
    let mut fixture = Fixture::new();
    fixture.terminal.set_options(TermConfig { scrolling_history: 5, ..Default::default() });
    let lines = "a.txt\r\n".repeat(20);
    fixture.run_command("ls -1R", None, &format!(".:\r\n{lines}\r\n./sub:\r\nb.txt\r\n"));
    fixture.print(PROMPT);

    assert_eq!(fixture.hover(2, 0), None);
    assert_eq!(fixture.hover(8, 0).as_deref(), Some("/sub/b.txt"));
}

/// Paths that start at the top of a repository, wherever the command ran.
#[test]
fn paths_in_repositories() {
    let mut fixture = Fixture::new();
    fs::create_dir(fixture.dir.path().join(".git")).unwrap();
    fs::write(fixture.dir.path().join(".git/HEAD"), "").unwrap();
    fs::create_dir(fixture.dir.path().join("sub/sub")).unwrap();
    fs::write(fixture.dir.path().join("sub/a.txt"), "other").unwrap();
    let patch =
        "diff --git a/a.txt b/a.txt\r\n--- a/a.txt\r\n+++ b/a.txt\r\n@@ -7 +7 @@\r\n-a\r\n+b\r\n";
    fixture.run_command("cd sub && git diff", None, patch);
    fixture.print(PROMPT);

    assert_eq!(fixture.hover(1, 13).as_deref(), Some("/a.txt"));
    assert_eq!(fixture.hover(3, 6).as_deref(), Some("/a.txt"));
    assert_eq!(fixture.hover(4, 3).as_deref(), Some("/a.txt"));
    assert_eq!(fixture.layer.hover.as_ref().unwrap().position.unwrap().line, 7);
    assert_eq!(fixture.hover(5, 0), None);
    // The items of a line depend on the one that names the file.
    fixture.print("\x1b[2;1Hdiff --git a/gone  b/gone \x1b[8;1H");
    assert_eq!(fixture.hover(4, 3), None);

    fixture.print("\x1b[H\x1b[2J");
    fixture.run_command("cd sub && git status -s", None, " M a.txt\r\n");
    fixture.print(PROMPT);
    assert_eq!(fixture.hover(1, 3).as_deref(), Some("/sub/a.txt"));
    assert_eq!(fixture.layer.hover.as_ref().unwrap().status, Some("modified"));
}

/// Items that go over several rows, and lines a helper leaves to the default one.
#[test]
fn wrapped_and_foreign_lines() {
    let mut fixture = Fixture::new();
    let name = "a name that is much longer than one of the rows here.txt";
    fs::write(fixture.dir.path().join(name), "").unwrap();
    let output = format!("{name}:12:x\r\n");
    fixture.run_command("grep -rn x", None, &output);
    fixture.run_command("cargo run", None, "see a.txt\r\n   Compiling a.txt\r\n");
    fixture.print(PROMPT);

    let path = format!("/{name}");
    assert_eq!(fixture.hover(1, 30), Some(path.clone()));
    assert_eq!(fixture.hover(2, 15), Some(path));
    assert_eq!(fixture.hover(2, 20), None);
    assert_eq!(fixture.hover(4, 5).as_deref(), Some("/a.txt"));
    assert_eq!(fixture.hover(5, 15), None);
}

/// Prints how long looking at a line takes in a large listing. Run it with `--release`.
#[test]
#[ignore = "measurement"]
fn measure_large_output() {
    use std::time::Instant;

    let mut fixture = Fixture::new();
    fixture.size = SizeInfo::new(2000., 1000., 10., 20., 0., 0., false);
    fixture.terminal = Term::new(
        TermConfig { scrolling_history: 100_000, ..Default::default() },
        &fixture.size,
        VoidListener,
    );
    let names: String = (0..8).map(|column| format!("some-file-{column:03}.txt  ")).collect();
    let short = format!("./sub:\r\n{}\r\n", format!("{names}\r\n").repeat(18));
    let long = format!("./sub:\r\n{}\r\n", format!("{names}\r\n").repeat(6000));

    let hunks: String =
        (1..4000).map(|n| format!("@@ -{n} +{n} @@ fn name() {{\r\n-a\r\n+b\r\n")).collect();
    let patch = format!("diff --git a/x b/x\r\nindex 1..2\r\n--- a/x\r\n+++ b/x\r\n{hunks}");
    let matches: String = (1..6000).map(|n| format!("{n}:let x = {n};\r\n")).collect();
    let entries: String = (1..6000).map(|n| format!("│   ├── some-file-{n:04}.txt\r\n")).collect();
    let commands = [
        ("short", "ls -R", short.repeat(5000)),
        ("over the limit", "ls -R", long.repeat(16)),
        ("a patch over the limit", "git diff", patch.clone()),
        ("a patch", "git diff", patch[..patch.len() / 4].to_owned()),
        ("a heading over the limit", "rg let", format!("src/main.rs\r\n{matches}")),
        ("a tree over the limit", "tree", format!(".\r\n├── sub\r\n{entries}")),
        ("ambiguous matches", "grep -rn x", format!("{}\r\n", "a:1:".repeat(100)).repeat(1000)),
    ];
    for (name, command, output) in commands {
        let start = Instant::now();
        fixture.run_command(command, None, &output);
        println!("{name}: printed in {:?}", start.elapsed());

        let frames = 1000;
        let mut measure = |what: &str, cell: &dyn Fn(usize) -> (usize, usize)| {
            let start = Instant::now();
            for index in 0..frames {
                let frame = fixture.frame(Some(cell(index)));
                fixture.layer.update(&fixture.terminal, &frame);
            }
            println!("{name}: {what}: {:?}", start.elapsed() / frames as u32);
        };
        measure("pointer outside", &|_| (45, 199));
        measure("same line", &|_| (45, 0));
        measure("another line each frame", &|index| (20 + index % 25, 0));
    }
}

/// A shell on another machine, started from the first one or the one before.
fn enter_ssh(id: &str, host: &str, shell_host: &str, directory: &str) -> String {
    let mark = |facts: &str| format!("\x1b]133;P;k=scope;{facts}\x07");
    [
        mark(&format!("enter=id={id}&kind=ssh&host={host}&user=me")),
        mark(&format!("up=id={id}")),
        mark(&format!("here=id={id}&shell=bash")),
        format!("\x1b]133;P;k=env;env=home=/home/me\x07\x1b]7;file://{shell_host}{directory}\x07"),
    ]
    .concat()
}

impl Fixture {
    /// Run `ssh jump-1` in the first shell. It is on line 0.
    fn connect(&mut self) {
        self.print("\x1b]133;P;k=scope;here=id=root&shell=zsh\x07");
        self.print(&format!("\x1b]7;file://box/\x07{PROMPT}ssh jump-1\r\n"));
        self.print("\x1b]133;C;cmdline_url=ssh%20jump-1\x07");
        self.print(&enter_ssh("a", "jump-1", "jump", "/srv/app"));
    }

    /// A command and its output in the shell that is there, with its prompt before.
    fn run_there(&mut self, command: &str, output: &str) {
        let encoded = command.replace(' ', "%20").replace('\'', "%27");
        self.print(&format!("{PROMPT}{command}\r\n\x1b]133;C;cmdline_url={encoded}\x07{output}"));
        self.print("\x1b]133;D;0\x07");
    }

    fn hover_there(&mut self, line: usize, column: usize) -> Option<Link> {
        self.layer.update(&self.terminal, &self.frame(Some((line, column))));
        self.layer.hover.clone()
    }

    /// Items of the menu for the link under the pointer.
    fn items_there(&mut self, line: usize, column: usize) -> Vec<MenuItem> {
        let link = self.hover_there(line, column).expect("no link");
        link.remote.unwrap().items(&link.target, link.position)
    }
}

#[test]
fn links_on_other_machines() {
    let mut fixture = Fixture::new();
    fixture.connect();
    // Rows 1 to 4.
    fixture.run_there("ls", "conf  a.txt\r\n");
    fixture.run_there("cat a.txt", "conf /etc/hosts x.c:7:3: error\r\n");
    fixture.print(PROMPT);

    let link = fixture.hover_there(2, 7).unwrap();
    assert_eq!((link.target.path.as_str(), link.target.kind), ("/srv/app/a.txt", Kind::Unverified));
    assert!(fixture.layer.link_is_tentative());
    let origin = link.remote.unwrap().origin;
    assert_eq!((origin.label(), origin.address()), ("me@jump-1".into(), Some("me@jump-1".into())));
    assert_eq!(origin.prompt, RemotePrompt::Showing { is_empty: true });
    assert_eq!(fixture.hover_there(2, 5), None);
    // Names no helper read could be anything.
    assert_eq!(fixture.hover_there(4, 0), None);
    assert_eq!(fixture.hover_there(4, 7), None);
    let link = fixture.hover_there(4, 17).unwrap();
    assert_eq!(link.target.path, "/srv/app/x.c");
    assert_eq!(link.position, Some(Position { line: 7, column: Some(3) }));

    // It is not known what it is, so a double click asks.
    assert!(fixture.hover_there(2, 7).is_some());
    let none = ModifiersState::empty();
    assert!(fixture.double_click(2, 7, none).unwrap().is_empty());
    assert!(fixture.layer.menu.take().is_some());
    // This one is a file.
    assert!(fixture.hover_there(4, 17).is_some());
    let actions = fixture.double_click(4, 17, none).unwrap();
    assert!(is_command(&actions, " ${EDITOR:-vi} +7 'x.c'", true), "{actions:?}");
    // Before the shell reacted.
    let actions = fixture.double_click(4, 17, none).unwrap();
    assert!(is_command(&actions, " ${EDITOR:-vi} +7 '/srv/app/x.c'", false), "{actions:?}");

    // Behind something typed nothing runs.
    fixture.print("echo ");
    assert!(fixture.hover_there(4, 17).is_some());
    let actions = fixture.double_click(4, 17, none).unwrap();
    assert!(is_command(&actions, " ${EDITOR:-vi} +7 'x.c'", false), "{actions:?}");

    fixture.layer.config.remote = false;
    assert_eq!(fixture.hover_there(2, 7), None);
}

#[test]
fn listings_on_other_machines() {
    let mut fixture = Fixture::new();
    fixture.connect();
    let output = "drwxr-xr-x 2 me me 40 Jan 2 03:04 it's\r\n-rw-r--r-- 1 me me 9 Jan 2 03:04 b\r\n";
    fixture.run_there("ls -l /etc", output);
    fixture.print(PROMPT);

    let link = fixture.hover_there(2, 36).unwrap();
    assert_eq!((link.target.path.as_str(), link.target.kind), ("/etc/it's", Kind::Directory));
    let card = link.remote.as_ref().unwrap().card(&link);
    assert_eq!((card.path.as_str(), card.facts.as_str()), ("/etc/it's", "directory"));
    assert!(card.rows.contains(&("host", "me@jump-1".into())));
    let actions = fixture.double_click(2, 36, ModifiersState::empty()).unwrap();
    assert!(is_command(&actions, r"cd '/etc/it'\''s'", true), "{actions:?}");

    use MenuItem::*;
    let expected = [ChangeDirectory, ListContents, CopyPath, CopyAddress, InsertPath];
    assert_eq!(fixture.items_there(2, 36), expected);
    assert_eq!(fixture.items_there(3, 33), [EditThere, CopyPath, CopyAddress, InsertPath]);
    let link = fixture.hover_there(3, 33).unwrap();
    let mut actions = Vec::new();
    fixture.layer.carry_out(CopyAddress, &link, &mut actions);
    assert!(
        matches!(&actions[..], [OverlayAction::CopyToClipboard(path)] if path == "me@jump-1:/etc/b")
    );
}

/// A path only goes to a prompt on the machine it is from.
#[test]
fn prompts_elsewhere() {
    let mut fixture = Fixture::new();
    fixture.connect();
    fixture.run_there("ls", "conf\r\n");
    let reason = |fixture: &mut Fixture, line| {
        let link = fixture.hover_there(line, 0).unwrap();
        let copy = [MenuItem::CopyPath, MenuItem::CopyAddress];
        assert_eq!(fixture.items_there(line, 0), copy);
        assert!(fixture.double_click(line, 0, ModifiersState::empty()).unwrap().is_empty());
        assert!(fixture.layer.menu.take().is_some());
        match link.remote.unwrap().origin.prompt {
            RemotePrompt::Elsewhere(reason) => reason,
            prompt => panic!("{prompt:?}"),
        }
    };

    // Rows 3 and 4: on to the next one.
    fixture.print(&format!("{PROMPT}ssh host2\r\n\x1b]133;C;cmdline_url=ssh%20host2\x07"));
    assert_eq!(reason(&mut fixture, 2), "a command is running");
    fixture.print(&enter_ssh("b", "host2", "host2", "/srv/app"));
    fixture.run_there("ls", "conf\r\n");
    fixture.print(PROMPT);
    assert_eq!(reason(&mut fixture, 2), "the prompt is on me@host2");
    assert!(fixture.items_there(5, 0).contains(&MenuItem::ChangeDirectory));

    // Back on the first one, whose shell reports itself.
    fixture.print("exit\r\n\x1b]133;P;k=scope;exit=id=b&status=0&reason=exit\x07");
    fixture.print("\x1b]133;D;0\x07\x1b]133;P;k=scope;here=id=a&shell=bash\x07");
    fixture.print(&format!("\x1b]7;file://jump/srv/app\x07{PROMPT}"));
    assert_eq!(reason(&mut fixture, 5), "the prompt is on me@jump-1");
    assert!(fixture.items_there(2, 0).contains(&MenuItem::ChangeDirectory));

    // The name now leads to another machine.
    fixture.print(&format!("\r\x1b[K\x1b]7;file://other/srv/app\x07{PROMPT}"));
    assert_eq!(reason(&mut fixture, 2), "the prompt is on another host");

    // And on this machine.
    fixture.print("exit\r\n\x1b]133;P;k=scope;exit=id=a&status=0&reason=exit\x07");
    fixture.print("\x1b]133;D;0\x07\x1b]133;P;k=scope;here=id=root&shell=zsh\x07");
    fixture.print(&format!("\x1b]7;file://box/\x07{PROMPT}"));
    assert_eq!(reason(&mut fixture, 2), "the prompt is on this machine");
}

/// Prompts that could be those of another shell than the one that is known.
#[test]
fn no_links_in_uncertain_scopes() {
    let mut fixture = Fixture::new();
    fixture.connect();
    fixture.run_there("ls", "conf\r\n");
    fixture.print(&format!("{PROMPT}ssh host2\r\n\x1b]133;C;cmdline_url=ssh%20host2\x07"));
    fixture.print(&enter_ssh("b", "host2", "host2", "/srv/app"));
    fixture.print(&format!("{PROMPT}exit\r\n\x1b]133;C;cmdline_url=exit\x07"));
    // Whose prompt this is nobody says.
    fixture.print("\x1b]133;P;k=scope;exit=id=b&status=0&reason=exit\x07\x1b]133;D;0\x07");
    fixture.run_there("ls", "conf\r\n");
    fixture.print(PROMPT);
    let block = fixture.terminal.blocks().last_finished().unwrap();
    assert!(block.is_uncertain);
    assert!(fixture.hover_there(2, 0).is_some());
    assert_eq!(fixture.hover_there(6, 0), None);
    assert!(!fixture.items_there(2, 0).contains(&MenuItem::ChangeDirectory));
}

/// Commands that links run in production are held back until they are confirmed.
#[test]
fn commands_in_production() {
    use claritty_core::production::Rules;

    use crate::claritty::overlay::{is_held_back, paste_bytes};

    let mut fixture = Fixture::new();
    let rules = |host: &str| Rules {
        hosts: vec![host.into()],
        confirm: vec!["cd *".into(), "ls *".into(), "${EDITOR*".into()],
        ..Default::default()
    };
    fixture.connect();
    let output = "drwxr-xr-x 2 me me 40 Jan 2 03:04 d\r\n-rw-r--r-- 1 me me 9 Jan 2 03:04 f\r\n";
    fixture.run_there("ls -l /etc", output);
    fixture.print(PROMPT);
    for (host, is_production) in [("jump-*", true), ("prod-*", false)] {
        let production = Arc::new(rules(host));
        fixture.terminal.set_options(TermConfig { production, ..Default::default() });
        let items = [
            (2, 34, MenuItem::ChangeDirectory),
            (2, 34, MenuItem::ListContents),
            (3, 33, MenuItem::EditThere),
        ];
        for (line, column, item) in items {
            let link = fixture.hover_there(line, column).unwrap();
            let mut actions = Vec::new();
            fixture.layer.carry_out(item, &link, &mut actions);
            let [OverlayAction::Paste(text), OverlayAction::WriteToPty(enter)] = &actions[..]
            else {
                panic!("{item:?}: {actions:?}");
            };
            let text = paste_bytes(text, true);
            assert!(!is_held_back(&mut fixture.terminal, &text), "{item:?}");
            assert_eq!(is_held_back(&mut fixture.terminal, enter), is_production, "{item:?}");
            assert_eq!(fixture.terminal.guard_banner().is_some(), is_production, "{item:?}");
            // As if the line was deleted.
            fixture.terminal.guard_key(GuardKey::Clear);
        }
    }
}

/// With access to the files there everything that exists is a link, like on this machine.
#[cfg(unix)]
#[test]
fn verified_links_on_other_machines() {
    use crate::claritty::remote::files::{Directories, Settings};
    use crate::claritty::remote::route::Route;
    use crate::claritty::remote::tests::Host;

    let host = Host::new();
    host.write("a.txt", "12345");
    host.write("run.desktop", "");
    fs::create_dir(host.path("conf")).unwrap();
    let directory = host.path("").to_str().unwrap().trim_end_matches('/').to_owned();

    let mut fixture = Fixture::new();
    let base = fixture.dir.path().to_owned();
    let directories = Directories { copies: base.join("copies"), unsaved: base.join("unsaved") };
    let files = Files::new(Some(directories));
    let program = base.join("open");
    files.configure(Settings {
        is_enabled: true,
        idle: Duration::from_secs(60),
        max_size: 1000,
        open: Some(vec!["cp".into(), "{file}".into(), program.to_str().unwrap().into()]),
        download_dir: None,
        rules: Arc::default(),
    });
    fixture.layer.files = files.clone();

    fixture.print("\x1b]133;P;k=scope;here=id=root&shell=zsh\x07");
    fixture.print(&format!("\x1b]7;file://box/\x07{PROMPT}ssh jump-1\r\n"));
    fixture.print("\x1b]133;C;cmdline_url=ssh%20jump-1\x07");
    fixture.print(&enter_ssh("a", "jump-1", &local_hostname().unwrap(), &directory));
    // Rows 1 to 4.
    fixture.run_there("cat x", "conf gone a.txt ./a.txt run.desktop\r\n");
    fixture.run_there("ls", "a.txt  gone\r\n");
    fixture.print(PROMPT);

    // Without a running ssh there is no way there, and nothing that is certain.
    assert_eq!(fixture.hover_there(2, 0), None);
    let link = fixture.hover_there(4, 0).unwrap();
    let problem = link.remote.unwrap().problem.unwrap();
    assert_eq!(problem, "no access: there is no ssh running in the terminal");

    let route = {
        let id = fixture.terminal.block_at(fixture.terminal.grid().cursor.point.line).unwrap();
        Route::of(&fixture.terminal, fixture.terminal.block(id).unwrap()).unwrap()
    };
    let transport = Box::new(host.transport());
    let channel = files.add_channel(route, transport, Duration::from_secs(60));
    // Passing over a path does not connect.
    assert!(fixture.hover_there(4, 0).is_some());
    assert_eq!(channel.status(), Status::Idle);
    let find = |fixture: &mut Fixture, line, column| {
        for _ in 0..500 {
            // Resting there does.
            fixture.layer.arrived = Some(Instant::now() - Duration::from_secs(9));
            let link = fixture.hover_there(line, column);
            let is_known =
                link.as_ref().is_none_or(|link| link.remote.as_ref().unwrap().found.is_some());
            channel.wait();
            if is_known && matches!(channel.status(), Status::Ready(_)) && !fixture.layer.unresolved
            {
                return fixture.hover_there(line, column);
            }
        }
        panic!("no answer");
    };
    let link = find(&mut fixture, 4, 0).unwrap();
    assert_eq!(link.target.kind, Kind::File { size: 5, executable: false });
    assert!(!fixture.layer.link_is_tentative());
    let card = link.remote.as_ref().unwrap().card(&link);
    assert_eq!(card.facts, "file · 5 bytes");
    let labels: Vec<_> = card.rows.iter().map(|(label, _)| *label).collect();
    assert_eq!(labels, ["host", "modified", "access"]);
    assert_eq!(find(&mut fixture, 4, 8), None);

    use MenuItem::*;
    // Names nobody recognised.
    assert_eq!(find(&mut fixture, 2, 0).unwrap().target.kind, Kind::Directory);
    assert_eq!(find(&mut fixture, 2, 5), None);
    assert!(find(&mut fixture, 2, 10).is_some());
    let expected = [Open, EditThere, Download, CopyPath, CopyAddress, InsertPath];
    assert_eq!(fixture.items_there(2, 10), expected);
    // These could start a program here.
    assert!(find(&mut fixture, 2, 26).is_some());
    assert!(!fixture.items_there(2, 26).contains(&Open));

    // The first item, whatever the prompt is.
    fixture.print("sleep 9\r\n\x1b]133;C;cmdline_url=sleep%209\x07");
    assert!(find(&mut fixture, 2, 10).is_some());
    assert!(fixture.double_click(2, 10, ModifiersState::empty()).unwrap().is_empty());
    for _ in 0..500 {
        if fs::read(&program).is_ok_and(|contents| contents == b"12345") {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("not opened: {:?}", files.notices());
}

const PODS: &str = "\
NAME       READY   STATUS    AGE\r\n\
web-7d9f   1/1     Running   3d\r\n\
web-8c2a   0/1     Error     3d\r\n";

impl Fixture {
    /// What the shell says about `kubectl` from the next prompt on.
    fn set_context(&mut self, facts: &str) {
        self.print(&format!("\x1b]133;P;k=e;env=home=/home/me&{facts}\x07"));
    }

    fn subject(&mut self, line: usize, column: usize) -> Subject {
        match self.hover_there(line, column).expect("no link").other {
            Some(Other::Resource(subject)) => *subject,
            other => panic!("{other:?}"),
        }
    }

    /// Command line for something to do with the resource under the pointer.
    fn command_for(&mut self, line: usize, column: usize, action: Action) -> String {
        let subject = self.subject(line, column);
        subject.command(action, self.layer.now.as_ref()).unwrap()
    }
}

#[test]
fn resources() {
    let mut fixture = Fixture::new();
    fixture.set_context("kube=dev&kube_ns=shop");
    fixture.run_command("ku get pods", Some("kubectl"), PODS);
    fixture.print(PROMPT);
    let none = ModifiersState::empty();

    assert_eq!(fixture.hover_there(2, 12), None);
    let subject = fixture.subject(2, 3);
    assert_eq!(
        (subject.resource.reference(), subject.namespace()),
        ("pod/web-7d9f".into(), Some("shop"))
    );
    let actions = fixture.double_click(2, 3, none).unwrap();
    assert!(is_command(&actions, "kubectl describe pod 'web-7d9f'", true), "{actions:?}");
    // Before the shell reacted nothing runs, and nothing is taken for granted.
    let subject = fixture.layer.hover.clone().unwrap();
    let mut actions = Vec::new();
    fixture.layer.activate(subject, &mut actions);
    let expected = "kubectl describe pod 'web-7d9f' --context 'dev' -n 'shop'";
    assert!(is_command(&actions, expected, false), "{actions:?}");

    // What changes something is never run.
    use Action::*;
    let subject = fixture.subject(3, 3);
    let now = fixture.layer.now.clone();
    for action in subject.actions(true) {
        let mut actions = Vec::new();
        subject.carry_out(action, now.as_ref(), true, &mut actions);
        let looks = [Describe, Logs, PreviousLogs, FollowLogs, Yaml, Events].contains(&action);
        let runs = actions.iter().any(|action| matches!(action, OverlayAction::WriteToPty(_)));
        assert_eq!(runs, looks, "{action:?}");
        assert_eq!(action.label(true).ends_with('…'), action.needs_prompt() && !looks);
    }
    let commands = [
        (Logs, "logs 'web-8c2a'"),
        (PreviousLogs, "logs --previous 'web-8c2a'"),
        (FollowLogs, "logs -f 'web-8c2a'"),
        (Shell, "exec -it 'web-8c2a' -- sh"),
        (Yaml, "get pod 'web-8c2a' -o yaml"),
        (
            Events,
            "get events --field-selector 'involvedObject.name=web-8c2a,involvedObject.kind=Pod'",
        ),
        (Delete, "delete pod 'web-8c2a'"),
        (PortForward, "port-forward pod/'web-8c2a' "),
    ];
    for (action, expected) in commands {
        assert_eq!(subject.command(action, now.as_ref()).unwrap(), format!("kubectl {expected}"));
    }
    // Without a prompt there is nowhere to put a command.
    assert_eq!(subject.actions(false), [CopyName, CopyReference]);

    fixture.print("echo ");
    assert!(fixture.hover_there(2, 3).is_some());
    let actions = fixture.double_click(2, 3, none).unwrap();
    assert!(is_command(&actions, "kubectl describe pod 'web-7d9f'", false), "{actions:?}");
}

/// Commands go to where the output is from, not to where the prompt is by now.
#[test]
fn resources_in_other_contexts() {
    let run = |before: &str, command: &str, after: &str| {
        let mut fixture = Fixture::new();
        fixture.set_context(before);
        fixture.run_command(command, None, PODS);
        fixture.set_context(after);
        fixture.print(PROMPT);
        // The command can take two rows.
        let line = (1..5).find(|line| fixture.hover_there(*line, 3).is_some()).unwrap();
        let command = fixture.command_for(line, 3, Action::Describe);
        command.strip_prefix("kubectl describe pod 'web-7d9f'").unwrap().to_owned()
    };
    let same = "kube=dev&kube_ns=shop";
    assert_eq!(run(same, "kubectl get po", same), "");
    assert_eq!(run(same, "kubectl get po -n shop", same), "");
    assert_eq!(run(same, "kubectl get po -n web", same), " -n 'web'");
    assert_eq!(run(same, "kubectl get po", "kube=dev&kube_ns=x"), " -n 'shop'");
    assert_eq!(run("kube=dev", "kubectl get po", "kube=dev&kube_ns=x"), " -n 'default'");
    assert_eq!(run(same, "kubectl get po", "kube=prod"), " --context 'dev' -n 'shop'");
    assert_eq!(run(same, "kubectl get po --context prod", same), " --context 'prod'");
    assert_eq!(run(same, "kubectl get po --context prod", "kube=prod"), "");
    assert_eq!(run("", "kubectl get po", ""), "");
    assert_eq!(run("", "kubectl get po -n web", ""), " -n 'web'");

    let other = "kube=dev&kubeconfig=/home/me/.kube/other";
    let expected = " --kubeconfig '/home/me/.kube/other' --context 'dev' -n 'default'";
    assert_eq!(run(other, "kubectl get po", "kube=dev"), expected);
    let expected = " --kubeconfig '/home/me/.kube/config' --context 'dev' -n 'default'";
    assert_eq!(run("kube=dev", "kubectl get po", other), expected);
    assert_eq!(run(other, "kubectl get po", other), "");
    let expected = " --kubeconfig '/k'";
    assert_eq!(run(same, "kubectl get po --kubeconfig /k", same), expected);
}

#[test]
fn resources_that_cannot_be_reached() {
    let mut fixture = Fixture::new();
    fixture.set_context("kube=dev&kubeconfig=1");
    fixture.run_command("kubectl get po", None, PODS);
    fixture.set_context("kube=dev");
    fixture.print(PROMPT);
    let subject = fixture.subject(2, 3);
    assert!(subject.problem(fixture.layer.now.as_ref()).is_some());
    assert!(fixture.double_click(2, 3, ModifiersState::empty()).unwrap().is_empty());
    assert!(fixture.layer.menu.take().is_some());

    // These lead somewhere else, or are no kubectl at all.
    for command in ["AWS_PROFILE=x kubectl get po", "sudo -u me kubectl get po", "cat pods"] {
        fixture.print("\x1b[H\x1b[2J");
        fixture.run_command(command, None, PODS);
        fixture.print(PROMPT);
        for line in 1..5 {
            let link = fixture.hover_there(line, 3);
            assert!(link.is_none_or(|link| link.other.is_none()), "{command}");
        }
    }
    // Without an alias the configuration has the name.
    fixture.print("\x1b[H\x1b[2J");
    fixture.run_command("sudo ku get po", None, PODS);
    fixture.print(PROMPT);
    assert_eq!(fixture.command_for(2, 3, Action::Logs), "sudo ku logs 'web-7d9f'");
}

#[test]
fn resources_by_row() {
    let mut fixture = Fixture::new();
    fixture.run_command("kubectl get po", None, PODS);
    fixture.print(PROMPT);
    let block = fixture.terminal.blocks().last_finished().unwrap();
    let names = ["ku".to_owned()];
    let resource = |row| {
        let subject = kube::resource_of_row(&fixture.terminal, block, &names, row)?;
        Some((subject.resource.name, subject.row.len()))
    };
    assert_eq!(resource(0), None);
    assert_eq!(resource(1), Some(("web-7d9f".into(), 4)));
    assert_eq!(resource(2), Some(("web-8c2a".into(), 4)));
    assert_eq!(resource(3), None);

    let mut counts = kube::marks::Counts::default();
    counts.configure(&fixture.layer.config);
    let count = counts.get(&fixture.terminal, block).unwrap();
    assert_eq!(count.text, "2 pods · 1 failing");
}

#[test]
fn resources_on_other_machines() {
    let mut fixture = Fixture::new();
    fixture.connect();
    fixture.set_context("kube=dev");
    fixture.run_there("kubectl get po", PODS);
    fixture.print(PROMPT);
    let line = (1..6).find(|line| fixture.hover_there(*line, 3).is_some()).unwrap();
    let subject = fixture.subject(line, 3);
    assert_eq!(subject.origin.unwrap().label(), "me@jump-1");
    let actions = fixture.double_click(line, 3, ModifiersState::empty()).unwrap();
    assert!(is_command(&actions, "kubectl describe pod 'web-7d9f'", true), "{actions:?}");
}

/// What the panel for tables asks about a row of the last command, counted from its output.
fn request(fixture: &Fixture, row: usize, columns: &[usize], is_menu: bool) -> RowRequest {
    let block = fixture.terminal.last_finished_block().unwrap();
    let (_, text) = row_text(&fixture.terminal, block, row).unwrap();
    RowRequest {
        block,
        row,
        text,
        cells: columns.iter().map(|column| (row, *column)).collect(),
        rect: Rect::from_min_size(egui::pos2(10., 20.), egui::vec2(100., 20.)),
        is_menu,
    }
}

/// Frames until there is an answer, without a pointer on the terminal.
fn answer(fixture: &mut Fixture) {
    for _ in 0..200 {
        let frame = fixture.frame(None);
        fixture.layer.update(&fixture.terminal, &frame);
        if fixture.layer.asked.is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no answer");
}

#[test]
fn links_in_rows_of_a_table() {
    let mut fixture = Fixture::new();
    let sub = fixture.dir.path().join("sub");
    fixture.run_command("x", None, "NAME    SIZE\r\nnope    1\r\na.txt   3\r\nsub     4\r\n");
    // None of it is on the screen anymore.
    fixture.print(&"\r\n".repeat(30));
    fixture.print(PROMPT);

    // The second cell is the first one with a link.
    let menu = request(&fixture, 3, &[8, 0], true);
    fixture.layer.use_row(menu.clone());
    answer(&mut fixture);
    let open = fixture.layer.menu.as_ref().unwrap();
    assert_eq!(open.link.target.path, sub.to_str().unwrap());
    assert_eq!(open.anchor, Some(menu.rect));
    assert!(fixture.layer.ready.is_empty());
    // There is nothing to underline, and it stays.
    assert_eq!(fixture.layer.link(), None);
    let frame = fixture.frame(None);
    fixture.layer.update(&fixture.terminal, &frame);
    assert!(fixture.layer.menu.is_some());

    // The same as a double click.
    fixture.layer.use_row(request(&fixture, 3, &[0], false));
    assert!(fixture.layer.menu.is_none());
    answer(&mut fixture);
    let pasted = |action: &OverlayAction| matches!(action, OverlayAction::Paste(text) if text.starts_with("cd "));
    assert!(pasted(&fixture.layer.ready[0]), "{:?}", fixture.layer.ready);
    fixture.layer.ready.clear();

    // Without any, or if the text is another one by now.
    let mut moved = request(&fixture, 2, &[0], true);
    moved.text = "other".into();
    for asked in [request(&fixture, 1, &[0, 8], true), moved] {
        fixture.layer.use_row(asked);
        answer(&mut fixture);
        assert!(matches!(fixture.layer.ready[..], [OverlayAction::NothingInRow { is_menu: true }]));
        fixture.layer.ready.clear();
    }

    let mut config = UiConfig::default();
    config.links.enabled = false;
    fixture.layer.config_changed(&config);
    fixture.layer.use_row(request(&fixture, 3, &[0], false));
    answer(&mut fixture);
    assert!(matches!(fixture.layer.ready[..], [OverlayAction::NothingInRow { is_menu: false }]));
}
