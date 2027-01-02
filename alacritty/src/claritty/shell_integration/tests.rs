//! Tests running the real shells in a pty, set up the way the injection does it.
//!
//! A missing shell fails the tests, unless `CLARITTY_ALLOW_MISSING_SHELLS` is set.

#![cfg(target_os = "linux")]

use std::io::{ErrorKind, Read, Write};
use std::mem;
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use claritty_core::scope::report;
use claritty_core::{ShellMark, WorkingDirectory, parse_shell_mark, parse_working_directory};
use tempfile::TempDir;

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::tty::{self, Pty};
use alacritty_terminal::vte::ansi::Processor;

use super::*;

mod completion;
mod containers;
mod production;
mod prompt;
mod remote;
mod scopes;

/// Only bounds how long a failing test hangs, nothing waits for it to pass.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The same for the state of the prompt.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(20);

/// Directory the scripted session changes to.
const DIR: &str = "d ä;b%c";

/// Command full of characters that need encoding.
const QUOTED: &str = r#"echo "a;b" 'q' 100% ä"#;

type Env = HashMap<String, String>;

fn find_shell(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).map(|dir| dir.join(name)).find(|path| path.is_file());
    match found {
        Some(path) => Some(path.to_str().unwrap().to_owned()),
        None if std::env::var_os("CLARITTY_ALLOW_MISSING_SHELLS").is_some() => None,
        None => panic!("{name} is not installed (CLARITTY_ALLOW_MISSING_SHELLS=1 skips the test)"),
    }
}

/// A home directory with startup files.
struct Home(TempDir);

impl Home {
    fn new(files: &[(&str, &str)]) -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        fs::create_dir(home.0.path().join(DIR)).unwrap();
        for (name, contents) in files {
            let path = home.0.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        home
    }

    fn path(&self) -> PathBuf {
        self.0.path().canonicalize().unwrap()
    }

    /// The complete environment of the session, before the injection.
    fn env(&self, extra: &[(&str, &str)]) -> Env {
        let home = self.path().to_str().unwrap().to_owned();
        let mut env = Env::from([
            ("PATH".into(), std::env::var("PATH").unwrap()),
            ("HOME".into(), home),
            ("TERM".into(), "xterm-256color".into()),
            ("LC_ALL".into(), "C.UTF-8".into()),
        ]);
        env.extend(extra.iter().map(|(key, value)| (key.to_string(), value.to_string())));
        env
    }
}

/// Collects what the terminal answers to queries.
#[derive(Clone, Default)]
struct Answers(Arc<Mutex<String>>);

impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            self.0.lock().unwrap().push_str(&text);
        }
    }
}

struct Session {
    pty: Pty,
    output: Vec<u8>,

    /// What a user would see.
    term: Term<Answers>,
    parser: Processor,
    answers: Answers,

    /// Keep answers about commands from the shell.
    is_mute: bool,
}

fn window_size(columns: u16, lines: u16) -> WindowSize {
    WindowSize { num_lines: lines, num_cols: columns, cell_width: 1, cell_height: 1 }
}

impl Session {
    /// Start `program` with exactly `env`, with the injection applied when `injected`.
    fn start(program: &str, args: &[&str], home: &Home, env: Env, injected: bool) -> Self {
        Self::start_sized(program, args, home, env, injected, (250, 50))
    }

    fn start_sized(
        program: &str,
        args: &[&str],
        home: &Home,
        mut env: Env,
        injected: bool,
        (columns, lines): (u16, u16),
    ) -> Self {
        let mut args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        if injected {
            let lookup = |key: &str| env.get(key).cloned();
            let injection = prepare(&Default::default(), program, &args, &lookup).unwrap();
            args = injection.args.unwrap_or(args);
            env.extend(injection.env);
        }

        let mut command = vec!["-i".to_owned()];
        command.extend(env.iter().map(|(key, value)| format!("{key}={value}")));
        command.push(program.into());
        command.extend(args);

        let options = PtyOptions {
            shell: Some(Shell::new("env".into(), command)),
            working_directory: Some(home.path()),
            ..Default::default()
        };
        let pty = tty::new(&options, window_size(columns, lines), 0).unwrap();
        let answers = Answers::default();
        let size = TermSize::new(columns.into(), lines.into());
        let term = Term::new(Config::default(), &size, answers.clone());
        Self { pty, output: Vec::new(), term, parser: Processor::new(), answers, is_mute: false }
    }

    fn resize(&mut self, columns: u16, lines: u16) {
        self.term.resize(TermSize::new(columns.into(), lines.into()));
        self.pty.on_resize(window_size(columns, lines));
    }

    fn send(&mut self, input: &str) {
        let mut input = input.as_bytes();
        while !input.is_empty() {
            match self.pty.file().write(input) {
                Ok(written) => input = &input[written..],
                Err(err) if err.kind() == ErrorKind::WouldBlock => self.poll(libc::POLLOUT, 1000),
                Err(err) => panic!("write failed: {err}\n{}", self.dump()),
            }
        }
    }

    fn poll(&self, events: libc::c_short, timeout: libc::c_int) {
        let mut fd = libc::pollfd { fd: self.pty.file().as_raw_fd(), events, revents: 0 };
        unsafe { libc::poll(&mut fd, 1, timeout) };
    }

    /// Read what is available, `false` once the shell is gone.
    fn read(&mut self) -> bool {
        self.read_for(1000)
    }

    /// Like [`Self::read`], waiting for at most `timeout` milliseconds.
    fn read_for(&mut self, timeout: libc::c_int) -> bool {
        self.poll(libc::POLLIN, timeout);
        let mut buffer = [0; 4096];
        match self.pty.file().read(&mut buffer) {
            Ok(0) => return false,
            Ok(read) => {
                self.output.extend_from_slice(&buffer[..read]);
                self.parser.advance(&mut self.term, &buffer[..read]);
            },
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => (),
            // Linux reports EIO when the other side of the pty was closed.
            Err(_) => return false,
        }

        // fish 4 waits for the terminal to answer its queries.
        let answers = mem::take(&mut *self.answers.0.lock().unwrap());
        // Those about commands have three fields.
        if !(self.is_mute && answers.len() == report(0, &[0; 3]).len()) {
            self.send(&answers);
        }

        true
    }

    fn wait(&mut self, what: &str, done: impl Fn(&[ShellMark]) -> bool) {
        let start = Instant::now();
        while !done(&marks(&self.output)) {
            assert!(self.read(), "shell exited waiting for {what}\n{}", self.dump());
            assert!(start.elapsed() < TIMEOUT, "timeout waiting for {what}\n{}", self.dump());
        }
    }

    /// The rows of the screen, without trailing blanks.
    fn screen(&self) -> Vec<String> {
        let columns = self.term.columns();
        let rows = (0..self.term.screen_lines() as i32).map(|line| {
            let row = &self.term.grid()[Line(line)];
            let text: String = row[..].iter().take(columns).map(|cell| cell.c).collect();
            text.trim_end().to_owned()
        });
        rows.collect()
    }

    /// Wait until `done`, which has to stay that way until the shell is quiet.
    fn settle(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        let mut quiet_since = Instant::now();
        while !done(self) || quiet_since.elapsed() < Duration::from_millis(150) {
            let state = |session: &Self| {
                let empty = session.term.prompt_input_is_empty();
                format!("{empty:?}\n{}\n{}", session.screen().join("\n"), session.dump())
            };
            assert!(start.elapsed() < SETTLE_TIMEOUT, "timeout: {what}\n{}", state(self));
            let count = self.output.len();
            assert!(self.read_for(50), "shell exited: {what}\n{}", state(self));
            if self.output.len() != count {
                quiet_since = Instant::now();
            }
        }
    }

    /// Exit the shell and return everything it printed.
    fn finish(mut self) -> Vec<u8> {
        self.send("exit\r");
        let start = Instant::now();
        while self.read() {
            assert!(start.elapsed() < TIMEOUT, "timeout waiting for exit\n{}", self.dump());
        }
        self.output
    }

    fn dump(&self) -> String {
        dump(&self.output)
    }
}

fn dump(output: &[u8]) -> String {
    String::from_utf8_lossy(output).replace('\x1b', "\\e").replace('\x07', "\\a")
}

#[derive(Debug, Clone, PartialEq)]
enum Osc {
    Mark(ShellMark),
    Directory(WorkingDirectory),
}

/// The complete OSC 7 and 133 sequences in `output`.
fn oscs(output: &[u8]) -> Vec<Osc> {
    let mut found = Vec::new();
    let mut rest = output;
    while let Some(start) = rest.windows(2).position(|window| window == b"\x1b]") {
        rest = &rest[start + 2..];
        let Some(end) = rest.iter().position(|byte| matches!(byte, 0x07 | 0x1b)) else { break };
        let params: Vec<_> = rest[..end].split(|byte| *byte == b';').collect();
        found.extend(parse_shell_mark(&params).map(Osc::Mark));
        found.extend(parse_working_directory(&params).map(Osc::Directory));
        rest = &rest[end..];
    }
    found
}

/// The marks but for the environment and the scope, which come with every prompt, and what is typed there.
fn marks(output: &[u8]) -> Vec<ShellMark> {
    let mark = |osc| match osc {
        Osc::Mark(ShellMark::Environment(_) | ShellMark::Scope(_) | ShellMark::Line(_)) => None,
        Osc::Mark(mark) => Some(mark),
        Osc::Directory(_) => None,
    };
    oscs(output).into_iter().filter_map(mark).collect()
}

/// Working directory in effect when each command started.
fn command_directories(output: &[u8]) -> Vec<PathBuf> {
    let mut current = None;
    let mut directories = Vec::new();
    for osc in oscs(output) {
        match osc {
            Osc::Directory(directory) => {
                assert!(directory.host.is_some(), "OSC 7 without host");
                current = Some(directory.path);
            },
            Osc::Mark(ShellMark::OutputStart { .. }) => {
                directories.push(current.clone().expect("no OSC 7 before the first command"))
            },
            Osc::Mark(_) => (),
        }
    }
    directories
}

/// `<u:...>` tokens, which only the startup files in these tests print.
fn tokens(output: &[u8]) -> Vec<String> {
    let output = String::from_utf8_lossy(output);
    let token = |part: &str| part.split_once('>').map(|(token, _)| token.to_owned());
    output.split("<u:").skip(1).filter_map(token).collect()
}

/// What the user does at a prompt.
struct Step<'a> {
    input: &'a str,
    /// Command line the shell should report and its status, `None` when nothing runs.
    command: Option<(&'a str, i32)>,
    /// Whether a new prompt follows. fish clears the line in place on `Ctrl+C`.
    prompt: bool,
}

fn run(input: &str, status: i32) -> Step<'_> {
    Step { input, command: Some((input, status)), prompt: true }
}

/// Run `steps`, check that exactly the expected marks were sent and return the output.
///
/// `first_prompt` is what the shell should send for the first prompt.
fn check(mut session: Session, first_prompt: &[ShellMark], steps: &[Step<'_>]) -> Vec<u8> {
    let mut expected = first_prompt.to_vec();
    session.wait("the first prompt", |marks| marks.len() >= first_prompt.len());

    for step in steps {
        // The marks come before the shell reads input, until then Ctrl+C is lost.
        if step.input.contains('\x03') {
            session.settle("the shell to be ready", |_| true);
        }
        session.send(step.input);
        // Everything is one line, unless the input brings its own line ends.
        if step.command.is_some() || step.input.is_empty() {
            session.send("\r");
        }

        if let Some((command, status)) = step.command {
            expected.push(ShellMark::OutputStart { command: Some(command.into()), alias: None });
            expected.push(ShellMark::CommandEnd { exit_code: Some(status) });
        } else if step.prompt {
            expected.push(ShellMark::CommandEnd { exit_code: None });
        }
        if step.prompt {
            expected.extend([ShellMark::PromptStart, ShellMark::InputStart]);
        }
        let count = expected.len();
        session.wait(&format!("the prompt after {:?}", step.input), |marks| marks.len() >= count);
    }

    let output = session.finish();
    let mut actual = marks(&output);
    // fish and bash differ on whether a D follows `exit`.
    let exit = actual.iter().rposition(|mark| matches!(mark, ShellMark::OutputStart { .. }));
    actual.truncate(exit.unwrap() + 1);
    expected.push(ShellMark::OutputStart { command: Some("exit".into()), alias: None });
    assert_eq!(actual, expected, "\n{}", dump(&output));
    output
}

const PROMPT: [ShellMark; 2] = [ShellMark::PromptStart, ShellMark::InputStart];

/// The scripted session, with the parts that depend on the shell's syntax.
fn steps<'a>(cd: &'a str, multi_line: Step<'a>, subshell: &'a str, fish: bool) -> Vec<Step<'a>> {
    vec![
        run("true", 0),
        run("false", 1),
        run(cd, 0),
        run(QUOTED, 0),
        Step { input: "", command: None, prompt: true },
        multi_line,
        Step { input: "ab\x03", command: None, prompt: !fish },
        run(subshell, 3),
    ]
}

/// Check the directories the commands of [`steps`] ran in, `exit` included.
fn check_directories(output: &[u8], home: &Home) {
    let (start, end) = (home.path(), home.path().join(DIR));
    let expected = [&start, &start, &start, &end, &end, &end, &end];
    assert_eq!(command_directories(output).iter().collect::<Vec<_>>(), expected);
}

const FOR_LOOP: &str = "for i in 1 2; do\necho \"<$i>\"\ndone";

#[test]
fn zsh_injected() {
    let Some(zsh) = find_shell("zsh") else { return };
    let home = Home::new(&[(
        ".zshrc",
        r#"
        source "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.zsh"
        source "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.zsh"
        precmd() { print -rn "<u:precmd:$?>" }
        preexec() { print -rn "<u:preexec>" }
        # What prompt themes do.
        theme() { PS1="theme> " }
        precmd_functions+=(theme)
        "#,
    )]);
    let session = Session::start(&zsh, &[], &home, home.env(&[]), true);
    let cd = format!("cd '{DIR}'");
    let steps = steps(&cd, run(FOR_LOOP, 0), "(exit 3)", false);

    // The theme replaces the marked prompt the first time, so it is drawn again.
    let first = [ShellMark::PromptStart, ShellMark::PromptStart, ShellMark::InputStart];
    let output = check(session, &first, &steps);
    check_directories(&output, &home);

    let expected = "precmd:0 preexec precmd:0 preexec precmd:1 preexec precmd:0 preexec precmd:0 \
                    precmd:0 preexec precmd:0 precmd:130 preexec precmd:3 preexec";
    assert_eq!(tokens(&output).join(" "), expected);
}

#[test]
fn bash_injected() {
    let Some(bash) = find_shell("bash") else { return };
    let home = Home::new(&[(
        ".bashrc",
        r#"
        source "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.bash"
        source "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.bash"
        PROMPT_COMMAND='printf "<u:pc:%s>" "$?";'
        PS0='<u:ps0>'
        trap 'debug_trap=1' DEBUG
        trap 'trap -p DEBUG > "$HOME/debug-trap"' EXIT
        "#,
    )]);
    let session = Session::start(&bash, &[], &home, home.env(&[]), true);
    let cd = format!("cd '{DIR}'");
    // bash joins the lines of a compound command in its history.
    let joined = "for i in 1 2; do echo \"<$i>\"; done";
    let for_loop = Step { input: FOR_LOOP, command: Some((joined, 0)), prompt: true };
    let steps = steps(&cd, for_loop, "(exit 3)", false);
    let output = check(session, &PROMPT, &steps);
    check_directories(&output, &home);

    let expected = "pc:0 ps0 pc:0 ps0 pc:1 ps0 pc:0 ps0 pc:0 pc:0 ps0 pc:0 pc:130 ps0 pc:3 ps0";
    assert_eq!(tokens(&output).join(" "), expected);
    let trap = fs::read_to_string(home.path().join("debug-trap")).unwrap();
    assert!(trap.contains("debug_trap=1"), "{trap}");
}

#[test]
fn fish_injected() {
    let Some(fish) = find_shell("fish") else { return };
    let home = Home::new(&[(
        ".config/fish/config.fish",
        r#"
        source "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.fish"
        source "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.fish"
        set -g fish_greeting
        function user_prompt --on-event fish_prompt
            printf '<u:event>'
        end
        function fish_prompt
            printf '<u:%s>> ' $status
        end
        "#,
    )]);
    let session = Session::start(&fish, &[], &home, home.env(&[]), true);
    let cd = format!("cd '{DIR}'");
    let for_loop = run("for i in 1 2\necho \"<$i>\"\nend", 0);
    let steps = steps(&cd, for_loop, "sh -c 'exit 3'", true);
    let output = check(session, &PROMPT, &steps);
    check_directories(&output, &home);

    // fish may draw a prompt more than once, so look at the status it shows first.
    let tokens = tokens(&output);
    let statuses: Vec<_> =
        tokens.windows(2).filter(|pair| pair[0] == "event").map(|pair| pair[1].as_str()).collect();
    assert_eq!(statuses, ["0", "0", "1", "0", "0", "0", "0", "3"]);
}

/// The documented way to use the scripts on a remote host.
#[test]
fn sourced_by_hand() {
    let scripts = concat!(env!("CARGO_MANIFEST_DIR"), "/extra/shell-integration");
    for (name, rc) in [("bash", ".bashrc"), ("zsh", ".zshrc"), ("fish", ".config/fish/config.fish")]
    {
        let Some(shell) = find_shell(name) else { continue };
        let source = format!("source '{scripts}/claritty.{name}'\n").repeat(2);
        let home = Home::new(&[(rc, &source)]);
        let session = Session::start(&shell, &[], &home, home.env(&[]), false);
        check(session, &PROMPT, &[run("true", 0), run("false", 1)]);

        // Turned off through the environment.
        let env = home.env(&[(ENV_ENABLE, "0"), ("fish_features", "no-mark-prompt")]);
        let output = Session::start(&shell, &[], &home, env, false).finish();
        assert_eq!(marks(&output), [], "{name}");
    }
}

#[test]
fn bash_prompt_command_array() {
    let Some(bash) = find_shell("bash") else { return };
    let home = Home::new(&[(
        ".bashrc",
        r#"PROMPT_COMMAND=('printf "<u:one:%s>" "$?"' 'printf "<u:two>"; PS1="theme> "')"#,
    )]);
    let session = Session::start(&bash, &[], &home, home.env(&[]), true);
    let output = check(session, &PROMPT, &[run("true", 0), run("false", 1)]);

    // Older bash only runs the first element, with or without the integration.
    let version = std::process::Command::new(&bash)
        .args(["-c", "echo $((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1]))"])
        .output()
        .unwrap();
    let version: u32 = String::from_utf8(version.stdout).unwrap().trim().parse().unwrap();
    let expected =
        if version >= 501 { "one:0 two one:0 two one:1 two" } else { "one:0 one:0 one:1" };
    assert_eq!(tokens(&output).join(" "), expected);
}

/// Lines bash keeps out of its history must not be reported as the previous command.
#[test]
fn bash_command_missing_from_history() {
    let Some(bash) = find_shell("bash") else { return };
    let home = Home::new(&[(".bashrc", "HISTCONTROL=ignorespace\nHISTTIMEFORMAT='%F '\n")]);
    let mut session = Session::start(&bash, &[], &home, home.env(&[]), true);
    session.wait("the first prompt", |marks| marks.len() >= 2);
    session.send("true\r false\r");
    let output = session.finish();
    let commands: Vec<_> = marks(&output)
        .into_iter()
        .filter_map(|mark| match mark {
            ShellMark::OutputStart { command, .. } => Some(command),
            _ => None,
        })
        .collect();
    assert_eq!(commands, [Some("true".into()), None, Some("exit".into())]);
}

/// Go through what users do at a prompt, checking that the terminal knows whether they typed
/// something. The last line of the prompt has to be `> `, with `right` at the end of the row.
fn check_prompt_input(name: &str, variant: &str, home: &Home, env: &[(&str, &str)], right: &str) {
    let Some(shell) = find_shell(name) else { return };
    let what = |step: &str| format!("{name}, {variant}: {step}");

    let mut session = Session::start_sized(&shell, &[], home, home.env(env), true, (60, 12));
    let is_empty = |session: &Session| session.term.prompt_input_is_empty() == Some(true);
    let last_row = |session: &Session| {
        let line = session.term.grid().cursor.point.line;
        session.screen()[line.0 as usize].clone()
    };
    let shows_prompt = |session: &Session| {
        let row = last_row(session);
        row.contains('>') && row.ends_with(right) && is_empty(session)
    };

    let blocks = |session: &Session| session.term.blocks().len();
    session.settle(&what("first prompt"), |s| blocks(s) == 1 && shows_prompt(s));
    session.send("true\r");
    session.settle(&what("command"), |s| blocks(s) == 2 && shows_prompt(s));

    session.send("ls");
    let typed = |session: &Session| {
        last_row(session).contains("> ls") && session.term.prompt_input_is_empty() == Some(false)
    };
    session.settle(&what("typing"), typed);
    session.send("\x7f\x7f");
    session.settle(&what("erasing"), shows_prompt);

    // So much input that there is no room for a right prompt.
    session.send(&"x".repeat(55));
    session.settle(&what("long input"), |s| last_row(s).ends_with("xxxxx"));
    session.send("\x15");
    session.settle(&what("erasing long input"), shows_prompt);

    session.send("\x0c");
    session.settle(&what("clear"), |s| !s.screen().join("").contains("true") && shows_prompt(s));

    for (columns, lines) in [(80, 12), (50, 12), (50, 9), (60, 14)] {
        session.resize(columns, lines);
        session.settle(&what(&format!("resize to {columns}x{lines}")), |s| shows_prompt(s));
    }
    session.send("ls");
    session.settle(&what("typing after resize"), typed);
    session.send("\x7f\x7f");
    session.settle(&what("erasing after resize"), shows_prompt);

    // None of this made another block.
    assert_eq!(blocks(&session), 2, "{name}, {variant}");

    // Output without a trailing line feed.
    session.send("printf partial\r");
    session.settle(&what("partial line"), |s| blocks(s) == 3 && shows_prompt(s));
    session.send("clear\r");
    session.settle(&what("clear command"), |s| {
        s.term.blocks().last_finished().and_then(|block| block.command.as_deref()) == Some("clear")
            && shows_prompt(s)
    });
    session.send("\r");
    session.settle(&what("empty line"), shows_prompt);
    session.send("true\r");
    session.settle(&what("last command"), shows_prompt);

    let last = session.term.blocks().last_finished().unwrap();
    assert_eq!(last.command.as_deref(), Some("true"), "{name}, {variant}");
}

/// Run [`check_prompt_input`] for a list of variants: name, startup file and right prompt.
fn check_prompts(shell: &str, rc: &str, env: &[(&str, &str)], variants: &[(&str, String, &str)]) {
    std::thread::scope(|scope| {
        for (variant, startup, right) in variants {
            scope.spawn(move || {
                let home = Home::new(&[(rc, startup)]);
                check_prompt_input(shell, &format!("{variant} {env:?}"), &home, env, right);
            });
        }
    });
}

/// The same with context rows, and with the prompt replaced.
fn check_managed_prompts(shell: &str, rc: &str, variants: &[(&str, String, &str)]) {
    check_prompts(shell, rc, &[(ENV_PROMPT, "user"), (ENV_CONTEXT_ROWS, "1")], variants);
    let variants: Vec<_> = variants.iter().map(|(name, rc, _)| (*name, rc.clone(), "")).collect();
    let env = [(ENV_PROMPT, "managed"), (ENV_PROMPT_SYMBOL, "M>"), (ENV_CONTEXT_ROWS, "1")];
    check_prompts(shell, rc, &env, &variants);
}

#[test]
fn zsh_prompt_input() {
    let variants = [
        ("plain", "PS1='> '", ""),
        ("right", "PS1='> ' RPROMPT=right", "right"),
        ("colored right", "PS1='%F{red}>%f ' RPROMPT='%K{blue} %? ä %k'", "0 ä"),
        ("no indent", "PS1='> ' RPROMPT=right ZLE_RPROMPT_INDENT=0", "right"),
        ("wide indent", "PS1='> ' RPROMPT=right ZLE_RPROMPT_INDENT=5", "right"),
        ("empty right", "setopt prompt_subst; PS1='> ' RPROMPT='$NOTHING'", ""),
        ("two lines", "PS1=$'top\\n> '", ""),
        ("two lines, right", "PS1=$'top\\n> ' RPROMPT=right", "right"),
        ("transient", "setopt transient_rprompt; PS1='> ' RPROMPT=right", "right"),
        ("no PROMPT_SP", "unsetopt prompt_sp; PS1='> ' RPROMPT=right", "right"),
        // Set by a hook, like most themes do.
        ("theme", "theme() { PS1='> '; RPS1=right }; precmd_functions+=(theme)", "right"),
        (
            "reset-prompt",
            "PS1='> ' RPS1=right
            zle-line-init() { zle reset-prompt }; zle -N zle-line-init",
            "right",
        ),
        // Always the last hook, like powerlevel10k.
        (
            "last theme",
            "theme() {
                PS1='> '; RPS1=right
                precmd_functions=(${precmd_functions:#theme} theme)
            }
            precmd_functions+=(theme)",
            "right",
        ),
        // Hooks of the line editor that were there before, or do not care about others.
        (
            "theme with line editor hook",
            "zle-line-init() { print -n '\\e]0;init\\a' }; zle -N zle-line-init
            theme() { PS1='> '; RPS1=right }; precmd_functions+=(theme)",
            "right",
        ),
        // Shown for as long as the prompt is active.
        (
            "transient prompt",
            "precmd() { PS1='> '; RPS1=right }
            zle-line-finish() { PS1='$ '; RPS1=; zle reset-prompt }; zle -N zle-line-finish",
            "right",
        ),
    ];
    let variants = variants.map(|(name, rc, right)| (name, format!("bindkey -e\n{rc}\n"), right));
    check_prompts("zsh", ".zshrc", &[], &variants);
    check_managed_prompts("zsh", ".zshrc", &variants);
}

#[test]
fn bash_prompt_input() {
    let variants = [
        ("plain", "PS1='> '"),
        ("two lines", "PS1='top\\n> '"),
        ("colored", "PS1='\\[\\e[31m\\]top\\n\\[\\e[32m\\]>\\[\\e[0m\\] '"),
        ("array", "PROMPT_COMMAND=('PS1=\"top\\n> \"' true)"),
    ];
    let variants = variants.map(|(name, rc)| (name, format!("{rc}\n"), ""));
    check_prompts("bash", ".bashrc", &[], &variants);
    check_managed_prompts("bash", ".bashrc", &variants);
}

#[test]
fn fish_prompt_input() {
    let plain = "set -g fish_greeting\nfunction fish_prompt; printf '> '; end\n";
    let two_lines = "set -g fish_greeting\nfunction fish_prompt; printf 'top\\n> '; end\n";
    let right = "function fish_right_prompt; echo r$status; echo ight; end\n";
    let variants = [
        ("plain", plain.to_owned(), ""),
        ("right", format!("{plain}{right}"), "r0ight"),
        ("empty right", format!("{plain}function fish_right_prompt; end\n"), ""),
        ("two lines", two_lines.to_owned(), ""),
        ("two lines, right", format!("{two_lines}{right}"), "r0ight"),
    ];
    let rc = ".config/fish/config.fish";
    check_prompts("fish", rc, &[], &variants);
    check_prompts("fish", rc, &[("fish_features", "no-mark-prompt")], &variants);
    check_managed_prompts("fish", rc, &variants);
}

/// A leading space keeps a command out of the history, so it has to be reported.
#[test]
fn zsh_leading_space() {
    let Some(zsh) = find_shell("zsh") else { return };
    for rc in [
        "",
        "setopt hist_ignore_space",
        "setopt hist_ignore_space hist_reduce_blanks hist_ignore_all_dups hist_no_store",
        "HISTSIZE=0",
        "HISTSIZE=1 SAVEHIST=0; unsetopt bang_hist; setopt hist_ignore_space",
        // Hooks that keep lines out of the history themselves.
        "zshaddhistory() { return 1 }",
        "zshaddhistory() { return 2 }; setopt hist_ignore_space",
    ] {
        let home = Home::new(&[(".zshrc", &format!("{rc}\n"))]);
        let session = Session::start(&zsh, &[], &home, home.env(&[]), true);
        // The second time it is a repeated command.
        let steps = [run("true", 0), run(" true", 0), run(" true", 0), run("  (exit 3)", 3)];
        check(session, &PROMPT, &steps);
    }
}

/// Run commands and check what the terminal knows about them: their text and alias.
fn check_aliases(mut session: Session, what: &str, commands: &[(&str, Option<&str>)]) {
    let prompts = |marks: &[ShellMark]| {
        marks.iter().filter(|mark| matches!(mark, ShellMark::InputStart)).count()
    };
    session.wait("the first prompt", |marks| prompts(marks) >= 1);
    for (i, (command, _)) in commands.iter().enumerate() {
        session.send(&format!("{command}\r"));
        session.wait(command, |marks| prompts(marks) >= i + 2);
    }

    // One block for each of them, and the prompt that is showing.
    let blocks: Vec<_> = session
        .term
        .blocks()
        .iter()
        .map(|block| (block.command.as_deref(), block.alias.as_deref()))
        .collect();
    let mut expected: Vec<_> =
        commands.iter().map(|(command, alias)| (Some(*command), *alias)).collect();
    expected.push((None, None));
    assert_eq!(blocks, expected, "{what}\n{}", session.dump());
    session.finish();
}

/// The functions for `ls` that come with fish add indicators to the names.
#[test]
fn fish_ls_functions() {
    let Some(fish) = find_shell("fish") else { return };
    for features in ["no-mark-prompt", "mark-prompt"] {
        let config = "alias l='ls -a'\nfunction la; true; end\n";
        let home = Home::new(&[
            (".config/fish/config.fish", config),
            (".config/fish/functions/mine.fish", "function mine; end\n"),
        ]);
        let env = home.env(&[("fish_features", features)]);
        let session = Session::start(&fish, &[], &home, env, true);
        let commands = [
            ("ls .", Some("ls -F")),
            // It looked at what `ls` supports by now.
            ("ls", Some("ls -F")),
            ("ll .", Some("ls -F -lh")),
            ("l", Some("ls -F -a")),
            ("command ls", None),
            ("la", None),
            ("mine", None),
        ];
        check_aliases(session, features, &commands);
    }
}

/// Aliases are reported with the command, without running anything in them.
#[test]
fn aliases() {
    // Name and value. The function tells whether something was run.
    let aliases = [
        ("ll", "ls -l"),
        ("l", "ll -a"),
        ("ls", "ls --color=auto"),
        ("loop1", "loop2 x"),
        ("loop2", "loop1 y"),
        ("hostile", "echo \"$(echo x >> hostile)\" \\; ä%"),
        ("huge", &"x".repeat(5000)),
    ];
    // Command line and what is reported for it.
    let commands = [
        ("l .", Some("ls --color=auto -l -a")),
        ("  ls", Some("ls --color=auto")),
        ("ll>x", Some("ls --color=auto -l")),
        ("\\ls", None),
        ("command ls", None),
        ("true ls", None),
        ("lx", None),
        ("hostile", Some("echo \"$(echo x >> hostile)\" \\; ä%")),
        ("loop1", Some("loop1 y x")),
        ("huge", None),
        ("noalias", None),
    ];

    for (name, rc, last, features) in [
        ("bash", ".bashrc", "shopt -u expand_aliases", ""),
        ("zsh", ".zshrc", "unsetopt aliases", ""),
        // fish 4 sends the marks itself, unless that is turned off.
        ("fish", ".config/fish/config.fish", "functions --erase ll", "no-mark-prompt"),
        ("fish", ".config/fish/config.fish", "functions --erase ll", "mark-prompt"),
    ] {
        let Some(shell) = find_shell(name) else { continue };
        let is_fish = name == "fish";
        let mut startup = String::from("lx() { :; }\nnoalias() { :; }\n");
        if is_fish {
            startup = "function lx; end\nfunction noalias; end\n".into();
        }
        for (alias, value) in aliases {
            // fish evaluates what it is given and refuses loops, so it gets no mean ones.
            if !is_fish || !(alias.starts_with("loop") || alias == "hostile") {
                startup += &format!("alias {alias}='{value}'\n");
            }
        }

        let home = Home::new(&[(rc, &startup)]);
        let env = home.env(&[("fish_features", features)]);
        let session = Session::start(&shell, &[], &home, env, true);
        let commands: Vec<_> = commands
            .into_iter()
            .filter(|(command, _)| !is_fish || !matches!(*command, "loop1" | "hostile" | "\\ls"))
            .chain([(last, None), ("ll", None)])
            .collect();
        check_aliases(session, &format!("{name} {features}"), &commands);
        if !is_fish {
            // Run by typing it, but not by reporting it.
            assert_eq!(fs::read_to_string(home.path().join("hostile")).unwrap(), "x\n", "{name}");
        }
    }
}

/// The hooks must not change what the user's next command sees in `$?` and `PIPESTATUS`.
#[test]
fn exit_status_is_preserved() {
    for (name, rc, pipestatus) in [
        ("bash", ".bashrc", "${PIPESTATUS[*]}"),
        ("zsh", ".zshrc", "$pipestatus"),
        ("fish", ".config/fish/config.fish", "$pipestatus"),
    ] {
        let Some(shell) = find_shell(name) else { continue };
        let home = Home::new(&[(rc, "\n")]);
        let mut session = Session::start(&shell, &[], &home, home.env(&[]), true);
        session.wait("the first prompt", |marks| marks.len() >= 2);
        let status = if name == "fish" { "$status" } else { "$?" };
        session.send(&format!("false\recho {status} > status\r"));
        session.send(&format!("false | true | false\recho {pipestatus} > pipestatus\r"));
        session.finish();
        let read = |file| fs::read_to_string(home.path().join(file)).unwrap();
        assert_eq!(read("status"), "1\n", "{name}");
        assert_eq!(read("pipestatus"), "1 0 1\n", "{name}");
    }
}

/// Start a shell with and without the injection and check that the startup files that ran and
/// the state they left (written to `$STATE` on exit) are the same. Returns the startup files.
fn compare_startup(shell: &str, args: &[&str], home: &Home, extra: &[(&str, &str)]) -> String {
    let start = |injected: bool| {
        let state = home.path().join("state");
        let _ = fs::remove_file(&state);
        let mut env = home.env(extra);
        env.insert("STATE".into(), state.to_str().unwrap().into());
        let output = Session::start(shell, args, home, env, injected).finish();
        assert_eq!(injected, !marks(&output).is_empty(), "{}", dump(&output));
        let state = fs::read_to_string(state).unwrap_or_else(|_| panic!("{}", dump(&output)));
        let state: Vec<_> = state
            .lines()
            .filter(|line| {
                let is_expected = |name: &&str| line.contains(name);
                ![ENV_DIR, "CLARITTY_SCOPE=", "BASHPID"].iter().any(is_expected)
            })
            .map(ToOwned::to_owned)
            .collect();
        (tokens(&output).join(" "), state)
    };

    let (plain, injected) = (start(false), start(true));
    assert_eq!(injected, plain, "{shell} {args:?} {extra:?}");
    injected.0
}

#[test]
fn bash_startup_files() {
    let Some(bash) = find_shell("bash") else { return };
    // The options, the exported variables and the history file.
    let state =
        "trap '{ shopt -p; shopt -po; export -p; echo \"$HISTFILE\"; } > \"$STATE\"' EXIT\n";
    let file = |name: &str| format!("printf '<u:{name}>'\n{state}");
    let home = Home::new(&[
        (".bashrc", &file("bashrc")),
        (".bash_profile", &file("bash_profile")),
        (".profile", &file("profile")),
        ("custom", &file("custom")),
    ]);
    let custom = home.path().join("custom");
    let custom = custom.to_str().unwrap();

    let env = [("ENV", "/nonexistent")];
    assert_eq!(compare_startup(&bash, &[], &home, &[]), "bashrc");
    assert_eq!(compare_startup(&bash, &[], &home, &env), "bashrc");
    assert_eq!(compare_startup(&bash, &[], &home, &[("HISTFILE", "/dev/null")]), "bashrc");
    assert_eq!(compare_startup(&bash, &["--rcfile", custom], &home, &[]), "custom");
    assert_eq!(compare_startup(&bash, &["--noediting", "-il"], &home, &[]), "bash_profile");
    fs::remove_file(home.path().join(".bash_profile")).unwrap();
    assert_eq!(compare_startup(&bash, &["--login"], &home, &[]), "profile");

    // Nothing writes the state here.
    for args in [&["--norc"][..], &["--noprofile", "-l"]] {
        let output = Session::start(&bash, args, &home, home.env(&[]), true).finish();
        assert_eq!(tokens(&output), [""; 0]);
        assert!(!marks(&output).is_empty());
    }
}

#[test]
fn zsh_startup_files() {
    let Some(zsh) = find_shell("zsh") else { return };
    let state = "zshexit() { { setopt; export; echo \"${ZDOTDIR-unset}\" } > $STATE }\n";
    let files = [".zshenv", ".zprofile", ".zshrc", ".zlogin"];
    let write = |dir: &Path| {
        for name in files {
            let contents = format!("print -n '<u:{}>'\n{state}", &name[1..]);
            fs::write(dir.join(name), contents).unwrap();
        }
    };
    let home = Home::new(&[]);
    write(&home.path());
    let login = "zshenv zprofile zshrc zlogin";
    assert_eq!(compare_startup(&zsh, &[], &home, &[]), "zshenv zshrc");
    assert_eq!(compare_startup(&zsh, &["-l"], &home, &[]), login);

    // ZDOTDIR from the environment.
    let home = Home::new(&[("zdotdir/x", "")]);
    let zdotdir = home.path().join("zdotdir");
    write(&zdotdir);
    let env = [("ZDOTDIR", zdotdir.to_str().unwrap())];
    assert_eq!(compare_startup(&zsh, &[], &home, &env), "zshenv zshrc");

    // ZDOTDIR set by ~/.zshenv.
    let zshenv = "print -n '<u:home>'\nexport ZDOTDIR=$HOME/zdotdir\n";
    fs::write(home.path().join(".zshenv"), zshenv).unwrap();
    assert_eq!(compare_startup(&zsh, &["-l"], &home, &[]), "home zprofile zshrc zlogin");
}

#[test]
fn fish_startup_files() {
    let Some(fish) = find_shell("fish") else { return };
    let home = Home::new(&[(
        ".config/fish/config.fish",
        r#"
        printf '<u:config>'
        function fish_prompt; end
        function state --on-event fish_exit
            begin; set -q XDG_DATA_DIRS; echo $status; env | sort; end > $STATE
        end
        "#,
    )]);
    // fish 4 sends marks without the integration, which this comparison does not want.
    for dirs in [None, Some("/usr/share"), Some("/a b:/usr/share")] {
        let mut env = vec![("fish_features", "no-mark-prompt")];
        env.extend(dirs.map(|dirs| ("XDG_DATA_DIRS", dirs)));
        assert_eq!(compare_startup(&fish, &[], &home, &env), "config");
    }
}

fn plan_for(program: &str, args: &[&str], env: &[(&str, &str)]) -> Option<Injection> {
    let args: Vec<_> = args.iter().map(|arg| arg.to_string()).collect();
    let env: HashMap<_, _> = env.iter().copied().collect();
    let lookup = |key: &str| env.get(key).map(|value| value.to_string());
    plan(ShellKind::detect(program)?, program, &args, Path::new("/run/scripts"), &lookup)
}

#[test]
fn only_interactive_shells_are_injected() {
    assert_eq!(plan_for("/bin/dash", &[], &[]), None);
    assert_eq!(plan_for("nu", &[], &[]), None);
    for args in [&["-c", "true"][..], &["script.sh"], &["--posix"], &["-lc", "true"], &["--rcfile"]]
    {
        assert_eq!(plan_for("/bin/bash", args, &[]), None, "{args:?}");
    }
    assert_eq!(plan_for("zsh", &["-f"], &[]), None);
    assert_eq!(plan_for("fish", &["--no-config"], &[]), None);
    assert!(plan_for("/opt/bin/zsh", &["-l"], &[]).is_some());
}

#[test]
fn config_and_environment_turn_injection_off() {
    let base = tempfile::tempdir().unwrap();
    let runtime = base.path().to_str().unwrap().to_owned();
    let prepared = |config: &ShellIntegration, enable: Option<&str>| {
        let lookup = |key: &str| match key {
            "XDG_RUNTIME_DIR" => Some(runtime.clone()),
            ENV_ENABLE => enable.map(Into::into),
            _ => None,
        };
        prepare(config, "zsh", &[], &lookup).is_some()
    };

    let on = ShellIntegration::default();
    assert!(prepared(&on, None));
    assert!(prepared(&on, Some("1")));
    assert!(!prepared(&on, Some("0")));
    assert!(!prepared(&ShellIntegration { enabled: false, ..on.clone() }, None));
    assert!(!prepared(&ShellIntegration { zsh: false, ..on.clone() }, None));
    assert!(prepared(&ShellIntegration { bash: false, ..on }, None));
}

#[test]
#[ignore = "for scripts/test-remote-integration.py"]
fn write_integration() {
    let base = std::env::var("CLARITTY_WRITE_INTEGRATION").unwrap();
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(base);
    fs::create_dir_all(&base).unwrap();
    println!("{}", install(&base).unwrap().display());
}

#[test]
fn scripts_are_installed_privately() {
    let base = tempfile::tempdir().unwrap();
    let dir = install(base.path()).unwrap();
    let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o777;
    assert_eq!(mode(&base.path().join("claritty")), 0o700);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("claritty.zsh")), 0o600);

    // Changed files and loose permissions are repaired.
    fs::write(dir.join("claritty.zsh"), "tampered").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(install(base.path()).unwrap(), dir);
    assert_eq!(fs::read_to_string(dir.join("claritty.zsh")).unwrap(), FILES[1].1);
    assert_eq!(mode(&dir), 0o700);

    // A symlink planted in place of the directory is not followed.
    let base = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    symlink(target.path(), base.path().join("claritty")).unwrap();
    assert_eq!(install(base.path()).unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(fs::read_dir(target.path()).unwrap().count(), 0);
}
