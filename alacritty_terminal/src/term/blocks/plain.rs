//! Shells that only say where their prompt is, like `sh` in a container.
//!
//! Such a shell has nothing to run before a command, so there is no `C`. What is left is the line feed
//! that follows once Enter was pressed. Without Enter a line feed is something else: busybox goes to the
//! next row with one when the line is too long, and lists names for Tab.
//!
//! The prompt for another line of the same command has a mark of its own (`P ; k=s`). When that
//! arrives the command did not start after all. What it is cannot be told from the screen anymore.

use std::time::{Duration, Instant};

use claritty_core::{BlockState, RowKind};

use super::row_cells;
use crate::event::EventListener;
use crate::grid::Dimensions;
use crate::index::Column;
use crate::term::cell::Flags;
use crate::term::guard::GuardKey;
use crate::term::{Term, TermMode};

/// Most lines sent at once whose commands are recognized.
const MAX_ENTERS: u8 = 64;

/// Time after which a prompt has read everything that was typed before it was there.
const SETTLED: Duration = Duration::from_millis(200);

/// Enter keys that did not run anything yet.
#[derive(Debug, Default)]
pub(super) struct Enters {
    count: u8,
    /// When the prompt was drawn.
    prompted: Option<Instant>,
}

impl Enters {
    pub fn prompt(&mut self) {
        self.prompted = Some(Instant::now());
    }

    /// Something is typed. What is left over at a prompt went to the program before.
    fn press(&mut self, count: usize, is_at_prompt: bool) {
        if is_at_prompt && self.prompted.is_none_or(|prompted| prompted.elapsed() > SETTLED) {
            self.count = 0;
        }
        let count = u8::try_from(count).unwrap_or(MAX_ENTERS);
        self.count = self.count.saturating_add(count).min(MAX_ENTERS);
    }

    fn take(&mut self) -> bool {
        let is_any = self.count > 0;
        self.count = self.count.saturating_sub(1);
        is_any
    }
}

impl<T> Term<T> {
    /// Whether the shell at the prompt does not say when a command starts.
    fn is_plain(&self) -> bool {
        self.blocks.scopes.top().scope.is_plain && !self.mode.contains(TermMode::ALT_SCREEN)
    }

    /// A key goes to the terminal.
    pub(in crate::term) fn plain_key(&mut self, key: GuardKey<'_>) {
        if self.is_plain() {
            let is_enter = matches!(key, GuardKey::Enter | GuardKey::Submit);
            let is_at_prompt = self.blocks.active_state() == Some(BlockState::Prompt);
            self.blocks.enters.press(usize::from(is_enter), is_at_prompt);
        }
    }

    /// Text goes to the terminal. Several lines are several commands for shells like these.
    pub(in crate::term) fn plain_paste(&mut self, text: &str) {
        if self.is_plain() {
            let is_at_prompt = self.blocks.active_state() == Some(BlockState::Prompt);
            let lines = text.replace("\r\n", "\n").matches(['\n', '\r']).count();
            self.blocks.enters.press(lines, is_at_prompt);
        }
    }

    /// Whether a line feed can be the start of a command.
    #[inline]
    pub(in crate::term) fn is_at_plain_prompt(&self) -> bool {
        self.is_plain() && self.blocks.active_state() == Some(BlockState::Prompt)
    }
}

impl<T: EventListener> Term<T> {
    /// A line feed at the prompt of such a shell.
    pub(in crate::term) fn plain_linefeed(&mut self) {
        let line = self.grid.cursor.point.line;
        if !self.blocks.enters.take() {
            // Go on below as if the terminal had done that, so that it is one line.
            let last_column = self.grid.last_column();
            let (rows, column) = (line, self.grid.cursor.point.column);
            let is_full = self.grid[line][last_column].c != ' ';
            let is_input = self.blocks.active.as_ref().is_some_and(|active| {
                active.input_start.is_some() && active.behind_input.is_none()
            });
            if is_full && is_input && column == Column(0) && !row_cells(&self.grid, rows).1 {
                self.grid[line][last_column].flags.insert(Flags::WRAPLINE);
            }
            self.move_to_next_line();
            return;
        }

        self.move_to_next_line();
        let Some(active) = &self.blocks.active else { return };
        let (id, input_start) = (active.id, active.input_start);
        let is_continued = active.is_continued;
        let command = if is_continued { None } else { self.read_back_command(id) };
        let is_empty = command.as_ref().is_some_and(|command| command.trim().is_empty());
        if is_empty {
            return;
        }
        // An empty one stands for one that is not known.
        self.output_start(Some(command.unwrap_or_default()), None);
        if let Some(active) = &mut self.blocks.active {
            active.read_back = true;
            active.guessed_from = Some(input_start);
        }
    }

    /// `OSC 133 ; P ; k=s`: the shell asks for another line of the same command.
    pub(super) fn continuation(&mut self) {
        let cursor = self.grid.cursor.point;
        let Some(id) = self.blocks.active.as_ref().map(|active| active.id) else { return };
        let Some(index) = self.blocks.index(id) else { return };
        let blocks = &mut self.blocks;
        let (Some(active), Some(block)) = (&mut blocks.active, blocks.blocks.get_mut(index)) else {
            return;
        };
        match block.state {
            BlockState::Prompt => active.is_continued = true,
            // Nothing was printed since.
            BlockState::Running if let Some(input_start) = active.guessed_from => {
                let marks = self.grid.marks(cursor.line);
                let is_start = marks.get(RowKind::Output).is_some_and(|mark| {
                    (mark.block, mark.column) == (id, cursor.column) && !mark.continued
                });
                if !is_start {
                    return;
                }
                let old_bytes = block.text_bytes();
                block.state = BlockState::Prompt;
                block.command = None;
                block.started_at = None;
                blocks.text_bytes = blocks.text_bytes - old_bytes + block.text_bytes();
                active.started = None;
                active.read_back = false;
                active.guessed_from = None;
                active.input_start = input_start;
                active.is_continued = true;
                blocks.capture = None;
                self.grid.update_marks(cursor.line, |marks| marks.remove(RowKind::Output));
            },
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::event::VoidListener;
    use crate::term::Config;
    use crate::term::test::TermSize;
    use crate::vte::ansi::{Processor, StdSyncHandler};

    const HERE: &str = "\x1b]133;P;k=scope;here=id=a&shell=sh&starts=0\x07";

    struct Shell(Term<VoidListener>);

    impl Shell {
        fn new(columns: usize) -> Self {
            let mut shell =
                Self(Term::new(Config::default(), &TermSize::new(columns, 12), VoidListener));
            shell.prompt(0);
            shell
        }

        fn feed(&mut self, text: &str) {
            Processor::<StdSyncHandler>::new().advance(&mut self.0, text.as_bytes());
        }

        fn prompt(&mut self, status: i32) {
            self.feed(&format!("{HERE}\x1b]133;D;{status}\x07\x1b]133;A\x07$ \x1b]133;B\x07"));
        }

        fn enter(&mut self, echo: &str) {
            self.0.guard_key(GuardKey::Enter);
            self.feed(echo);
        }

        /// Command, status and output of finished blocks.
        fn blocks(&self) -> Vec<(String, Option<i32>, String)> {
            let blocks = self.0.blocks();
            let finished = blocks.iter().filter(|block| block.state == BlockState::Finished);
            finished
                .map(|block| {
                    let output = self.0.block_output_text(block.id).unwrap_or_default();
                    (block.command.clone().unwrap_or_default(), block.exit_code, output)
                })
                .collect()
        }
    }

    fn block(command: &str, status: i32, output: &str) -> (String, Option<i32>, String) {
        (command.into(), Some(status), output.into())
    }

    #[test]
    fn commands() {
        let mut shell = Shell::new(20);
        shell.feed("ls /");
        assert_eq!(shell.0.typed_line().unwrap().text, "ls /");
        shell.enter("\r\n");
        assert_eq!(shell.0.blocks().active().unwrap().state, BlockState::Running);
        shell.feed("\x1b[1;34mbin\x1b[m\r\ndev\r\n");
        shell.prompt(0);
        assert_eq!(shell.0.prompt_input_is_empty(), Some(true));
        // One that prints nothing, and one that fails.
        shell.feed("cd /x");
        shell.enter("\r\n");
        shell.prompt(2);
        // No command at all.
        shell.enter("\r\n");
        shell.prompt(2);
        shell.feed("  ");
        shell.enter("\r\n");
        shell.prompt(2);
        // Interrupted.
        shell.feed("rm x^C\r\n");
        shell.prompt(130);
        assert_eq!(shell.blocks(), [block("ls /", 0, "bin\ndev"), block("cd /x", 2, "")]);
    }

    #[test]
    fn line_feeds_without_enter() {
        // busybox goes on below by itself, and repeats the prompt after a list of names.
        let mut shell = Shell::new(10);
        shell.feed("echo 012\r\r\n3456");
        assert_eq!(shell.0.typed_line().unwrap().text, "echo 0123456");
        shell.enter("\r\n");
        shell.feed("0123456\r\n");
        shell.prompt(0);
        shell.feed("ls /b");
        shell.0.guard_key(GuardKey::Other);
        shell.feed("\r\nbin boot\r\n");
        shell.prompt(0);
        shell.feed("ls /bin");
        shell.enter("\r\n");
        shell.prompt(0);
        // One that fits exactly is not one line with its output.
        shell.feed("echo 123");
        shell.enter("\r\n");
        shell.feed("123\r\n");
        shell.prompt(0);
        let expected = [
            block("echo 0123456", 0, "0123456"),
            block("ls /bin", 0, ""),
            block("echo 123", 0, "123"),
        ];
        assert_eq!(shell.blocks(), expected);
    }

    #[test]
    fn several_lines() {
        let mut shell = Shell::new(20);
        let more = "\x1b]133;P;k=s\x07> ";
        shell.feed("for i in 1 2");
        shell.enter("\r\n");
        shell.feed(more);
        assert_eq!(shell.0.blocks().active().unwrap().state, BlockState::Prompt);
        shell.feed("do echo $i; done");
        shell.enter("\r\n");
        shell.feed("1\r\n2\r\n");
        shell.prompt(0);
        // Not by a program that prints the same.
        shell.feed("cat x");
        shell.enter("\r\n");
        shell.feed("x\r\n");
        shell.feed(more);
        assert_eq!(shell.0.blocks().active().unwrap().state, BlockState::Running);
        shell.feed("\r\n");
        shell.prompt(0);
        let expected = [block("", 0, "1\n2"), block("cat x", 0, "x\n> ")];
        let blocks = shell.blocks();
        assert_eq!(blocks[0], expected[0]);
        assert_eq!(blocks[1].0, "cat x");
        assert!(blocks[1].2.starts_with("x\n>"));
    }

    #[test]
    fn typed_ahead() {
        let mut shell = Shell::new(20);
        shell.0.guard_paste("sleep 1\nls\n");
        shell.feed("sleep 1\r\n");
        shell.prompt(0);
        shell.feed("ls\r\n");
        shell.prompt(0);
        // Nothing is left.
        shell.feed("a\r\n");
        assert_eq!(shell.blocks(), [block("sleep 1", 0, ""), block("ls", 0, "")]);

        // What a program read does not count later.
        let mut shell = Shell::new(20);
        shell.feed("cat");
        shell.enter("\r\n");
        shell.enter("\r\n");
        shell.enter("\r\n");
        shell.prompt(0);
        std::thread::sleep(SETTLED + Duration::from_millis(50));
        shell.0.guard_key(GuardKey::Text("l"));
        shell.feed("l\r\nls lsof\r\n");
        assert_eq!(shell.blocks().len(), 1);
    }

    /// Shells that say when a command starts are not affected.
    #[test]
    fn other_shells() {
        let mut shell = Shell::new(20);
        shell.feed("\x1b]133;P;k=scope;here=id=a&shell=sh\x07");
        shell.feed("ls");
        shell.enter("\r\n");
        assert_eq!(shell.0.blocks().active().unwrap().state, BlockState::Prompt);
    }
}
