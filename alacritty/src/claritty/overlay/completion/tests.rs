use super::*;

use std::fs;

use tempfile::TempDir;
use winit::keyboard::ModifiersState;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

use crate::claritty::overlay::Theme;
use crate::display::SizeInfo;

/// A shell that has a line editor and nothing else, in a terminal of 60x10 cells.
struct Fixture {
    terminal: Term<VoidListener>,
    parser: Processor<StdSyncHandler>,
    layer: CompletionLayer,
    size: SizeInfo,
    now: Instant,
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with_config(|_| ())
    }

    fn with_config(change: impl FnOnce(&mut Completion)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src/sub")).unwrap();
        fs::create_dir(dir.path().join("scripts")).unwrap();
        fs::write(dir.path().join("setup.py"), "").unwrap();
        fs::write(dir.path().join("README.md"), "text").unwrap();
        fs::write(dir.path().join("src/main.rs"), "").unwrap();

        let mut config = UiConfig::default();
        config.history.enabled = false;
        change(&mut config.completion);
        let size = SizeInfo::new(600., 200., 10., 20., 0., 0., false);
        let mut layer = CompletionLayer::new(&config, Files::new(None));
        layer.local_host = Some("box".into());
        let terminal = Term::new(TermConfig::default(), &size, VoidListener);
        let now = Instant::now();
        let mut fixture = Self { terminal, parser: Processor::new(), layer, size, now, dir };
        fixture.prompt();
        fixture
    }

    fn print(&mut self, text: &str) {
        self.parser.advance(&mut self.terminal, text.as_bytes());
    }

    fn prompt(&mut self) {
        let directory = self.dir.path().to_str().unwrap().to_owned();
        self.print("\x1b]133;P;k=scope;here=id=a&shell=bash\x07");
        self.print(&format!("\x1b]7;file://box{directory}\x07"));
        self.print(&format!("\x1b]133;P;k=e;env=home={directory}\x07"));
        self.print("\x1b]133;A\x07$ \x1b]133;B\x07");
        self.update();
    }

    fn update(&mut self) {
        let offset = self.terminal.grid().display_offset();
        let frame = FrameInfo::new(&self.size, 1., offset, Theme::default());
        self.layer.update(&self.terminal, &frame, self.now);
    }

    /// Let time pass, with a frame whenever the layer wants one, until what it asked for is there.
    fn wait(&mut self, time: u64) {
        let end = self.now + Duration::from_millis(time);
        for _ in 0..100 {
            self.update();
            match self.layer.wake_after() {
                Some(wake) if self.now + wake <= end => self.now += wake,
                _ => break,
            }
        }
        self.now = end;
        for _ in 0..200 {
            self.update();
            let is_waiting = self.layer.is_open && self.layer.made_from.is_none();
            if !is_waiting {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn key(&mut self, key: NamedKey, modifiers: ModifiersState) -> (bool, Vec<OverlayAction>) {
        let text = (key == NamedKey::Backspace).then_some("\x08");
        self.press(Key::Named(key), text, modifiers)
    }

    fn press(
        &mut self,
        key: Key,
        text: Option<&str>,
        modifiers: ModifiersState,
    ) -> (bool, Vec<OverlayAction>) {
        let is_accept = key == Key::Named(NamedKey::Tab) && modifiers.is_empty();
        let press = KeyPress { key: &key, text, modifiers, is_repeat: false, is_accept };
        let mut actions = Vec::new();
        let consumed = self.layer.on_key(&press, &mut actions);
        if !consumed {
            self.layer.on_terminal_input();
        }
        (consumed, actions)
    }

    /// Type something without the shell having shown it.
    fn send(&mut self, text: &str) {
        for c in text.chars() {
            let c = c.to_string();
            let (consumed, _) =
                self.press(Key::Character(c.as_str().into()), Some(&c), ModifiersState::empty());
            assert!(!consumed);
        }
    }

    fn type_text(&mut self, text: &str) {
        self.send(text);
        self.print(text);
        self.wait(100);
    }

    /// Press a key that is for the list and types something, and let the shell show it.
    fn accept(&mut self, key: NamedKey) -> (usize, String) {
        let (consumed, actions) = self.key(key, ModifiersState::empty());
        assert!(consumed);
        let [OverlayAction::Type { line, delete, text }] = &actions[..] else {
            panic!("{actions:?}")
        };
        assert_eq!(*line, self.terminal.typed_line().unwrap().text);
        let (delete, text) = (*delete, text.clone());
        self.print(&"\x08 \x08".repeat(delete));
        self.print(&text);
        self.wait(20);
        (delete, text)
    }

    fn rows(&self) -> Vec<&str> {
        assert_eq!(self.layer.visible(), !self.layer.rows.entries.is_empty());
        self.layer.rows.entries.iter().map(|entry| &*entry.name).collect()
    }

    fn line(&self) -> String {
        self.terminal.typed_line().unwrap().text
    }
}

const NONE: ModifiersState = ModifiersState::empty();

#[test]
fn opens_after_a_pause() {
    let mut f = Fixture::new();
    f.send("cat s");
    f.print("cat s");
    f.update();
    assert_eq!(f.layer.wake_after(), Some(Duration::from_millis(100)));
    f.wait(99);
    assert!(f.rows().is_empty());
    f.wait(1);
    assert_eq!(f.rows(), ["scripts", "setup.py", "src"]);
    // From here on there is no need to wait.
    f.send("r");
    f.print("r");
    f.update();
    assert_eq!(f.rows(), ["src"]);
    f.type_text("x");
    assert!(f.rows().is_empty());
}

#[test]
fn only_while_typing() {
    let mut f = Fixture::new();
    // The shell recalled it.
    f.key(NamedKey::ArrowUp, NONE);
    f.print("cat s");
    f.wait(1000);
    assert!(f.rows().is_empty());
    f.type_text("r");
    f.wait(400);
    assert_eq!(f.rows(), ["src"]);
    // Something that moves the cursor closes it.
    f.key(NamedKey::ArrowLeft, NONE);
    assert!(f.rows().is_empty());
    f.wait(1000);
    assert!(f.rows().is_empty());
}

#[test]
fn accepting_goes_on_in_directories() {
    let mut f = Fixture::new();
    f.type_text("cd ");
    assert_eq!(f.rows(), ["scripts", "src"]);
    f.type_text("sr");
    assert_eq!(f.accept(NamedKey::Tab), (0, "c/".into()));
    assert_eq!(f.line(), "cd src/");
    assert_eq!(f.rows(), ["sub"]);
    f.accept(NamedKey::Tab);
    assert_eq!(f.line(), "cd src/sub/");
    assert!(f.rows().is_empty());
    // Nothing is there, so it is the shell's.
    assert!(!f.key(NamedKey::Tab, NONE).0);
}

#[test]
fn accepting_replaces_what_is_not_the_start() {
    let mut f = Fixture::new();
    f.type_text("vim ./adm");
    assert_eq!(f.rows(), ["README.md"]);
    assert_eq!(f.accept(NamedKey::Tab), (3, "README.md ".into()));
    assert_eq!(f.line(), "vim ./README.md ");
    assert!(f.rows().is_empty());
}

#[test]
fn moving() {
    let mut f = Fixture::new();
    f.type_text("cat s");
    let selected = |f: &Fixture| f.layer.rows.selected;
    // Enter runs what is there until the user chose something.
    assert!(!f.key(NamedKey::Enter, NONE).0);

    let mut f2 = Fixture::new();
    f2.type_text("cat s");
    let f = &mut f2;
    assert!(f.key(NamedKey::ArrowDown, NONE).0);
    assert!(f.key(NamedKey::ArrowDown, NONE).0);
    assert!(f.key(NamedKey::ArrowDown, NONE).0);
    assert_eq!(selected(f), 2);
    assert!(f.key(NamedKey::Tab, ModifiersState::SHIFT).0);
    assert_eq!(selected(f), 0);
    assert!(f.key(NamedKey::Tab, ModifiersState::SHIFT).0);
    assert!(f.key(NamedKey::ArrowUp, NONE).0);
    // The next one is for the history of the shell.
    assert!(!f.key(NamedKey::ArrowUp, NONE).0);
    assert!(f.rows().is_empty());

    let mut f = Fixture::new();
    f.type_text("cat s");
    f.key(NamedKey::ArrowDown, NONE);
    // It is still chosen after another look at the directory.
    f.now += Duration::from_secs(60);
    f.wait(0);
    f.accept(NamedKey::Enter);
    assert_eq!(f.line(), "cat setup.py ");
    // Typing on means nothing is chosen.
    let mut f = Fixture::new();
    f.type_text("cat s");
    f.key(NamedKey::ArrowDown, NONE);
    f.type_text("r");
    assert!(!f.key(NamedKey::Enter, NONE).0);
}

#[test]
fn escape_is_for_the_word() {
    let mut f = Fixture::new();
    f.type_text("cat s");
    assert!(f.layer.on_escape(&mut Vec::new()));
    assert!(f.rows().is_empty());
    assert!(!f.layer.on_escape(&mut Vec::new()));
    f.wait(1000);
    assert!(!f.key(NamedKey::Tab, NONE).0);
    f.type_text("r");
    f.wait(1000);
    assert!(f.rows().is_empty());
    // The next word is another one.
    f.type_text("c s");
    assert_eq!(f.rows().len(), 3);
}

#[test]
fn nothing_is_taken_before_the_shell_caught_up() {
    let mut f = Fixture::new();
    f.type_text("cat s");
    f.send("r");
    for key in [NamedKey::Tab, NamedKey::ArrowDown, NamedKey::Enter] {
        let mut f = Fixture::new();
        f.type_text("cat s");
        f.send("r");
        assert!(!f.key(key, NONE).0);
    }

    // The shell made something else of it, which counts after a while.
    f.print("xc");
    f.print("\x08\x08rc");
    f.wait(100);
    assert!(!f.layer.is_current());
    f.wait(300);
    assert!(f.layer.is_current());
}

#[test]
fn not_while_a_command_runs() {
    let mut f = Fixture::new();
    f.type_text("cat s");
    f.key(NamedKey::Enter, NONE);
    f.print("\r\n\x1b]133;C\x07");
    f.update();
    assert!(f.rows().is_empty());
    f.type_text("cat s");
    f.wait(1000);
    assert!(f.rows().is_empty());

    f.print("\r\n\x1b]133;D;0\x07");
    f.prompt();
    f.type_text("cat s");
    assert_eq!(f.rows().len(), 3);
    f.print("\x1b[?1049h");
    f.update();
    assert!(f.rows().is_empty());
}

#[test]
fn not_in_other_places() {
    for scope in ["kind=sudo&user=root", "kind=docker&host=x", "kind=kube&host=x", "kind=su&user=x"]
    {
        let mut f = Fixture::new();
        f.print(&format!("x\r\n\x1b]133;C\x07\x1b]133;P;k=scope;enter=id=b&{scope}\x07"));
        f.print("\x1b]133;P;k=scope;here=id=b&shell=bash\x07\x1b]7;file://box/\x07");
        f.print("\x1b]133;A\x07# \x1b]133;B\x07");
        f.update();
        f.type_text("cat /et");
        f.wait(1000);
        assert!(f.rows().is_empty(), "{scope}");
    }

    // The prompt is on a host that was not announced.
    let mut f = Fixture::new();
    f.print("\r\n\x1b]7;file://host2/\x07\x1b]133;A\x07$ \x1b]133;B\x07");
    f.update();
    f.type_text("cat /et");
    f.wait(1000);
    assert!(f.rows().is_empty());
}

#[test]
fn switched_off() {
    let mut f = Fixture::with_config(|config| config.paths = false);
    f.type_text("cat s");
    f.wait(1000);
    assert!(f.rows().is_empty());
    assert!(!f.key(NamedKey::Tab, NONE).0);
}

#[test]
fn long_lists_scroll() {
    let mut f = Fixture::with_config(|config| config.max_rows = 2);
    f.type_text("cat s");
    let shown = |f: &Fixture| (f.layer.rows.top, f.layer.rows.selected);
    assert_eq!(shown(&f), (0, 0));
    f.key(NamedKey::ArrowDown, NONE);
    assert_eq!(shown(&f), (0, 1));
    f.key(NamedKey::ArrowDown, NONE);
    assert_eq!(shown(&f), (1, 2));
    f.key(NamedKey::ArrowUp, NONE);
    f.key(NamedKey::ArrowUp, NONE);
    assert_eq!(shown(&f), (0, 0));
}

#[test]
fn accepted_paths_come_first() {
    let mut f = Fixture::new();
    f.type_text("cat s");
    f.key(NamedKey::ArrowDown, NONE);
    f.accept(NamedKey::Tab);
    f.type_text("s");
    assert_eq!(f.rows(), ["setup.py", "scripts", "src"]);
}

#[test]
fn parents_of_directories() {
    let block = |cwd: &str| {
        let mut f = Fixture::new();
        f.print(&format!("\x1b]7;file://box{cwd}\x07"));
        f.terminal.blocks().active().unwrap().clone()
    };
    let block = block("/srv/link");
    let directory = |line: &str| directory(Some("/home/demo"), &block, &Word::parse(line).unwrap());
    assert_eq!(directory("cd ../x").as_deref(), Some("/srv"));
    assert_eq!(directory("cat ../x").as_deref(), Some("/srv/link/.."));
    assert_eq!(directory("cat ./a/../x").as_deref(), Some("/srv/link/a/.."));
    assert_eq!(directory("cat ~/x").as_deref(), Some("/home/demo"));
    assert_eq!(directory("cat /x").as_deref(), Some("/"));
}
