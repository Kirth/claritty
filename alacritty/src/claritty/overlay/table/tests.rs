use std::time::Instant;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, pos2};

use super::*;
use crate::claritty::overlay::Theme;
use crate::display::SizeInfo;

const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";

const PODS: &str = "\
NAME      READY   STATUS             AGE\r\n\
web-10    1/1     Running            5d\r\n\
web-2     0/1     \x1b[31mCrashLoopBackOff\x1b[0m   45m\r\n\
db-0      1/1     Running            12s\r\n";

struct Fixture {
    terminal: Term<VoidListener>,
    parser: Processor<StdSyncHandler>,
    size: SizeInfo,
    layer: TableLayer,
    ctx: egui::Context,
}

impl Fixture {
    fn new(columns: f32, lines: f32) -> Self {
        let size = SizeInfo::new(columns * 10., lines * 20., 10., 20., 0., 0., false);
        Self {
            terminal: Term::new(
                Config { scrolling_history: 30_000, ..Config::default() },
                &size,
                VoidListener,
            ),
            parser: Processor::new(),
            size,
            layer: TableLayer::new(&UiConfig::default()),
            ctx: egui::Context::default(),
        }
    }

    fn print(&mut self, text: &str) {
        self.parser.advance(&mut self.terminal, text.as_bytes());
    }

    fn start(&mut self, command: &str, output: &str) {
        self.print(&format!("{PROMPT}{command}\r\n\x1b]133;C;cmdline_url={command}\x07{output}"));
    }

    fn run(&mut self, command: &str, output: &str) {
        self.start(command, output);
        self.print("\x1b]133;D;0\x07");
    }

    fn frame(&self) -> FrameInfo {
        let offset = self.terminal.grid().display_offset();
        FrameInfo::new(&self.size, 1., offset, Theme::default())
    }

    fn open(&mut self) -> bool {
        let Some((block, row)) = find_block(&self.terminal, None) else { return false };
        self.layer.open(block, row);
        self.settle();
        true
    }

    /// Like frames without input, with the worker on this thread.
    fn settle(&mut self) {
        let frame = self.frame();
        loop {
            let palette = Palette { list: &self.layer.colors, bold_is_bright: false };
            let Some(panel) = &mut self.layer.panel else { return };
            if !panel.update(&self.terminal, &frame, &palette) {
                self.layer.panel = None;
                return;
            }
            let request = panel.request();
            let is_done = request.is_none() && !panel.reader.is_behind();
            if let Some(request) = request {
                panel.receive(Answer::new(request, None));
            }
            if is_done {
                return;
            }
        }
    }

    fn input(&mut self, events: Vec<Event>) -> Vec<OverlayAction> {
        let frame = self.frame();
        let mut actions = Vec::new();
        let input =
            RawInput { screen_rect: Some(frame.screen_rect()), events, ..RawInput::default() };
        let mut output = self.ctx.run_pass(input, |ctx| {
            if let Some(panel) = &mut self.layer.panel {
                panel.ui(ctx, &frame, &mut actions);
            }
        });
        output.textures_delta.clear();
        self.settle();
        actions
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> Vec<OverlayAction> {
        let event =
            |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        let actions = self.input(vec![event(true)]);
        self.input(vec![event(false)]);
        actions
    }

    fn press(&mut self, key: Key) -> Vec<OverlayAction> {
        self.key(key, Modifiers::NONE)
    }

    fn click(
        &mut self,
        at: Pos2,
        button: PointerButton,
        modifiers: Modifiers,
    ) -> Vec<OverlayAction> {
        let mut actions = self.input(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            actions.extend(self.input(vec![
                Event::ModifiersChanged(modifiers),
                Event::PointerButton { pos: at, button, pressed, modifiers },
            ]));
        }
        actions
    }

    fn type_text(&mut self, text: &str) {
        self.input(vec![]);
        self.input(vec![Event::Text(text.into())]);
    }

    fn panel(&mut self) -> &mut Panel {
        self.layer.panel.as_mut().unwrap()
    }

    /// The first column of the rows that are shown.
    fn names(&mut self) -> Vec<String> {
        let answer = self.panel().answer.as_ref().unwrap();
        let table = answer.table().unwrap();
        let name = |row: &u32| {
            let row = &table.rows[*row as usize];
            let line = &answer.lines[row.line as usize].line;
            line.slice(row.cell(0).unwrap().range()).to_owned()
        };
        answer.order.iter().map(name).collect()
    }
}

fn copied(actions: &[OverlayAction]) -> Option<&str> {
    actions.iter().find_map(|action| match action {
        OverlayAction::CopyToClipboard(text) => Some(text.as_str()),
        _ => None,
    })
}

#[test]
fn blocks_with_tables() {
    let mut fixture = Fixture::new(60., 30.);
    assert!(!fixture.open());
    fixture.run("echo", "hello\r\nworld\r\n");
    assert!(!fixture.open());
    fixture.run("x", PODS);
    fixture.run("echo", "hello\r\n");
    assert!(fixture.open());
    assert_eq!(fixture.names(), ["web-10", "web-2", "db-0"]);

    // The one below the pointer comes first.
    fixture.run("x", &PODS.replace("web", "api"));
    let find = |line| find_block(&fixture.terminal, line).unwrap();
    let last = find(None);
    assert_ne!(find(Some(5)).0, last.0);
    assert_eq!(find(Some(5)).1, 1);
    assert_eq!(find(Some(0)), last);

    // Names in columns are no table, whatever they are.
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("ls", PODS);
    assert!(!fixture.open());

    fixture.run("x", PODS);
    fixture.print("\x1b[?1049h");
    assert!(!fixture.open());
}

#[test]
fn sorting_keeps_the_selected_row() {
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", PODS);
    fixture.open();
    fixture.input(vec![]);
    fixture.press(Key::ArrowDown);
    for _ in 0..4 {
        fixture.press(Key::ArrowRight);
    }
    assert_eq!(fixture.panel().column, Some(3));
    for (expected, selected) in [
        (["db-0", "web-2", "web-10"], 1),
        (["web-10", "web-2", "db-0"], 1),
        (["web-10", "web-2", "db-0"], 1),
    ] {
        fixture.key(Key::S, Modifiers::CTRL);
        assert_eq!(
            (fixture.names(), fixture.panel().selected),
            (expected.map(Into::into).into(), selected)
        );
    }
    assert!(fixture.panel().sort.is_empty());

    // By READY, and by NAME where that is the same.
    fixture.panel().sort_by(1, false);
    fixture.panel().sort_by(0, true);
    fixture.settle();
    assert_eq!(fixture.names(), ["web-2", "db-0", "web-10"]);
    fixture.panel().sort_by(1, true);
    fixture.settle();
    assert_eq!(fixture.names(), ["db-0", "web-10", "web-2"]);
    fixture.panel().sort_by(2, false);
    assert_eq!(fixture.panel().sort, [SortKey { column: 2, is_descending: false }]);
}

#[test]
fn clicks() {
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", PODS);
    fixture.open();
    fixture.input(vec![]);
    fixture.input(vec![]);

    let selected = fixture.panel().view.selected_rect.unwrap();
    let first = selected.left_center() + egui::vec2(40., 0.);
    let header = first - egui::vec2(0., selected.height());
    fixture.click(header, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(fixture.names(), ["db-0", "web-2", "web-10"]);

    let second = first + egui::vec2(0., selected.height());
    let actions = fixture.click(second, PointerButton::Secondary, Modifiers::NONE);
    let [OverlayAction::UseRow(request)] = &actions[..] else { panic!("{actions:?}") };
    assert!(request.is_menu && request.text.starts_with("web-2"));
    // The clicked cell first.
    assert_eq!((request.row, &request.cells[..2]), (2, &[(2, 0), (2, 10)][..]));
    assert_eq!((fixture.panel().selected, fixture.panel().column), (1, Some(0)));
}

#[test]
fn copies() {
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", PODS);
    fixture.open();
    fixture.input(vec![]);
    fixture.press(Key::End);
    assert_eq!(
        copied(&fixture.input(vec![Event::Copy])),
        Some("db-0      1/1     Running            12s")
    );
    fixture.press(Key::ArrowRight);
    assert_eq!(copied(&fixture.input(vec![Event::Copy])), Some("db-0"));

    fixture.type_text("status:run");
    assert_eq!(fixture.names(), ["web-10", "db-0"]);
    let actions = fixture.key(Key::T, Modifiers::CTRL);
    let expected = "NAME\tREADY\tSTATUS\tAGE\nweb-10\t1/1\tRunning\t5d\ndb-0\t1/1\tRunning\t12s\n";
    assert_eq!(copied(&actions), Some(expected));

    // Without a link `Enter` copies.
    let actions = fixture.press(Key::Enter);
    assert!(matches!(&actions[..], [OverlayAction::UseRow(request)] if !request.is_menu));
    assert_eq!(fixture.layer.nothing_in_row(false).as_deref(), Some("db-0"));
    assert_eq!(fixture.layer.nothing_in_row(true), None);
}

#[test]
fn escape_clears_the_filter_first() {
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", PODS);
    fixture.open();
    fixture.type_text("web-2");
    assert_eq!(fixture.names(), ["web-2"]);
    assert!(fixture.layer.on_escape(&mut Vec::new()));
    fixture.settle();
    assert_eq!(fixture.names().len(), 3);
    // What was selected stays so.
    assert_eq!(fixture.panel().selected, 1);
    assert!(fixture.layer.on_escape(&mut Vec::new()));
    assert!(!fixture.layer.visible());
}

#[test]
fn running_commands_add_rows() {
    let mut fixture = Fixture::new(60., 6.);
    fixture.start("x", PODS);
    assert!(fixture.open());
    fixture.type_text("-db");
    fixture.panel().sort_by(0, false);
    fixture.settle();
    fixture.press(Key::End);
    assert_eq!(fixture.names(), ["web-2", "web-10"]);

    for i in 0..20 {
        fixture.print(&format!("web-{i:<5} 1/1     Running            {i}s\r\n"));
        fixture.settle();
    }
    let names = fixture.names();
    assert_eq!((names.len(), names[0].as_str()), (22, "web-0"));
    let selected = fixture.panel().selected;
    assert_eq!(names[selected], "web-10");

    // A line that is not complete yet.
    fixture.print("web-20    1/1     Run");
    fixture.settle();
    fixture.print("ning            1s\r\n\x1b]133;D;0\x07");
    fixture.settle();
    assert_eq!(fixture.names().len(), 23);
    let lines = &fixture.panel().reader.lines;
    assert!(lines.iter().any(|line| line.line.text() == "web-20    1/1     Running            1s"));
    let rows: Vec<_> = lines.iter().map(|line| line.row).collect();
    assert_eq!(rows, (0..rows.len()).collect::<Vec<_>>());
}

#[test]
fn wrapped_lines_are_joined() {
    for columns in [25., 31.] {
        let mut fixture = Fixture::new(columns, 20.);
        fixture.run("x", PODS);
        assert!(fixture.open());
        assert_eq!(fixture.names(), ["web-10", "web-2", "db-0"]);
        let panel = fixture.panel();
        let line = &panel.reader.lines[2];
        assert_eq!((line.row, line.place(3), line.place(columns as usize)), (4, (4, 3), (5, 0)));

        // Another width of the window.
        let size = SizeInfo::new(700., 400., 10., 20., 0., 0., false);
        fixture.terminal.resize(size);
        fixture.size = size;
        fixture.settle();
        assert_eq!(fixture.panel().reader.lines[2].row, 2);
        assert_eq!(fixture.names().len(), 3);
    }
}

#[test]
fn colors_are_kept() {
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", PODS);
    fixture.open();
    let red = fixture.layer.colors[1_usize].as_tuple();
    let runs = &fixture.panel().reader.lines[2].runs;
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[0].1.color, None);
    assert_eq!(
        runs[1],
        (
            34,
            source::Style {
                color: Some(egui::Color32::from_rgb(red.0, red.1, red.2)),
                ..source::Style::default()
            }
        )
    );
}

#[test]
fn several_tables() {
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", &format!("{PODS}\r\n{}", PODS.replace("web", "api").replace("NAME", "NODE")));
    fixture.open();
    fixture.input(vec![]);
    fixture.type_text("-db");
    assert_eq!(fixture.names(), ["web-10", "web-2"]);
    fixture.press(Key::Tab);
    assert_eq!(fixture.names(), ["api-10", "api-2"]);
    fixture.press(Key::Tab);
    assert_eq!(fixture.names(), ["web-10", "web-2"]);

    // The one a row is in.
    let (block, _) = find_block(&fixture.terminal, None).unwrap();
    fixture.layer.open(block, 7);
    fixture.settle();
    assert_eq!((fixture.names().len(), fixture.panel().selected), (3, 1));
    assert_eq!(fixture.names()[1], "api-2");
}

#[test]
fn cleared_output_closes_it() {
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", PODS);
    fixture.open();
    fixture.print("\x1b[?1049h");
    fixture.settle();
    assert!(!fixture.layer.visible());
}

#[test]
fn output_without_its_start() {
    let mut fixture = Fixture::new(60., 6.);
    fixture.terminal.set_options(Config { scrolling_history: 10, ..Config::default() });
    // The command clears the screen first.
    fixture.start("x", &format!("\x1b[H\x1b[2J\x1b[3J{PODS}"));
    assert!(fixture.open());
    for i in 0..8 {
        fixture.print(&format!("new-{i}     1/1     Running            {i}s\r\n"));
        fixture.settle();
    }
    assert_eq!(fixture.names().len(), 11);
    assert!(!fixture.panel().reader.is_frozen);

    // Now the header leaves the scrollback.
    fixture.print(&"x\r\n".repeat(20));
    fixture.settle();
    assert!(fixture.panel().reader.is_frozen);
    assert_eq!(fixture.names().len(), 11);
    assert_eq!(find_block(&fixture.terminal, None), None);
}

#[test]
fn it_can_be_turned_off() {
    let mut config = UiConfig::default();
    config.blocks.table = false;
    let mut fixture = Fixture::new(60., 30.);
    fixture.run("x", PODS);
    fixture.open();
    fixture.layer.config_changed(&config);
    assert!(!fixture.layer.visible());
    fixture.open();
    assert!(!fixture.layer.visible());
}

#[test]
fn small_windows() {
    for (columns, lines) in [(60., 30.), (20., 8.), (8., 3.), (2., 2.)] {
        let mut fixture = Fixture::new(60., 30.);
        fixture.run("x", &format!("{PODS}\r\n{PODS}"));
        fixture.open();
        fixture.size = SizeInfo::new(columns * 10., lines * 20., 10., 20., 0., 0., false);
        for _ in 0..3 {
            fixture.input(vec![Event::PointerMoved(pos2(5., 30.))]);
        }
        fixture.press(Key::PageDown);
        assert!(fixture.layer.visible());
    }
}

/// Prints how long a large table takes, for `cargo test --release -- --ignored --nocapture`.
#[test]
#[ignore = "measures"]
fn speed() {
    let mut fixture = Fixture::new(140., 50.);
    let mut text = "USER         PID %CPU %MEM    VSZ   RSS COMMAND\r\n".to_owned();
    for i in 0..25_000u32 {
        let n = i.wrapping_mul(2_654_435_761);
        let (cpu, memory) = ((n % 1000) as f32 / 10., (n % 77) as f32 / 10.);
        text += &format!(
            "demo     {i:>7} {cpu:>4.1} {memory:>4.1} {:>6} {:>5} /usr/bin/demo --worker {n} --name web-{}\r\n",
            n % 999_999,
            n % 99_999,
            i % 500,
        );
    }
    fixture.run("x", &text);

    let (block, _) = fixture
        .terminal
        .visible_blocks(Line(-29_000), Line(0))
        .iter()
        .map(|visible| (visible.id, 0))
        .next()
        .unwrap();
    let start = Instant::now();
    let tables = source::sample(&fixture.terminal, block);
    println!("look for the button: {:?}, {} tables", start.elapsed(), tables.len());

    fixture.layer.open(block, 0);
    let frame = fixture.frame();
    let palette = Palette { list: &fixture.layer.colors, bold_is_bright: false };
    let panel = fixture.layer.panel.as_mut().unwrap();
    let (start, mut frames, mut longest) = (Instant::now(), 0, Duration::ZERO);
    loop {
        let start = Instant::now();
        panel.update(&fixture.terminal, &frame, &palette);
        longest = longest.max(start.elapsed());
        frames += 1;
        if !panel.reader.is_behind() {
            break;
        }
    }
    println!("read: {:?} in {frames} frames, at most {longest:?} each", start.elapsed());

    let start = Instant::now();
    let request = panel.request().unwrap();
    println!("request: {:?}", start.elapsed());
    let start = Instant::now();
    let answer = Answer::new(request.clone(), None);
    println!("find {} rows: {:?}", answer.order.len(), start.elapsed());
    let known = worker::Known(answer.lines.clone(), answer.tables.clone());
    for (sort, query) in [(Some(5), ""), (Some(6), ""), (None, "web-12"), (Some(5), "web-12")] {
        let sort = sort.map(|column| SortKey { column, is_descending: true }).into_iter().collect();
        let request = Request { sort, query: query.into(), ..request.clone() };
        let start = Instant::now();
        let arranged = Answer::new(request, Some(&known));
        println!("arrange for {query:?}: {} rows, {:?}", arranged.order.len(), start.elapsed());
    }
    panel.receive(answer);
    fixture.input(vec![]);
    let start = Instant::now();
    for _ in 0..50 {
        fixture.input(vec![]);
    }
    println!("draw: {:?}", start.elapsed() / 50);
}
