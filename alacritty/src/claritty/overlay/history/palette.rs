//! State of the open palette, independent of threads and drawing.

use std::mem;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use log::debug;

use alacritty_terminal::term::{Term, TermMode};
use claritty_store::{
    CommandSummary, Found, Highlighter, Key, REDACTED, SearchNote, local_hostname, same_host,
};

use crate::claritty::overlay::OverlayAction;
use crate::claritty::overlay::history::model::{self, Choice, Filter, Search};
use crate::claritty::overlay::history::worker::{Request, Response, Seen, Unavailable};
use crate::event::EventProxy;

/// Results loaded at once.
const PAGE: usize = 100;

/// How often a search is repeated while more and more output is found.
const INDEXING_INTERVAL: Duration = Duration::from_secs(1);

/// Results listed in the log at most.
const LOGGED_ROWS: usize = 30;

/// Matches highlighted in the output at most.
const MAX_OUTPUT_MATCHES: usize = 10_000;

/// What the palette needs to know about the terminal.
#[derive(Debug, Clone, Default)]
pub struct TerminalContext {
    directory: Option<PathBuf>,
    host: Option<String>,

    /// The shell waits for a command, and none is being typed.
    prompt_empty: bool,

    /// Line breaks can be pasted without running anything.
    bracketed_paste: bool,
}

impl TerminalContext {
    pub fn new(terminal: &Term<EventProxy>) -> Self {
        let working_directory = terminal.working_directory();
        let mode = terminal.mode();
        Self {
            directory: working_directory.map(|wd| wd.path.clone()),
            host: working_directory.and_then(|wd| wd.host.clone()).or_else(local_hostname),
            prompt_empty: terminal.prompt_input_is_empty() == Some(true),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
        }
    }

    fn is_local(&self) -> bool {
        match (&self.host, local_hostname()) {
            (Some(host), Some(local)) => same_host(host, &local),
            (host, _) => host.is_none(),
        }
    }
}

/// Where to move the selection, or to scroll the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Up,
    Down,
    PageUp,
    PageDown,
    Start,
    End,
}

/// Things keys and clicks do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Move(Motion),
    /// Put the command at the prompt.
    Paste,
    /// Put the command at the prompt and press Enter.
    Rerun,
    Copy,
    CopyOutput,
    /// Switch between the list and the full output.
    ToggleOutput,
    /// Ask before deleting, or delete when already asked.
    Delete,
    /// Do not delete after all.
    Keep,
    Cycle(Filter),
    /// Open the menu of a chip, or close it.
    ToggleMenu(Filter),
    /// The same for the last one that was open.
    ToggleLastMenu,
    /// Open the menu of the next or previous chip.
    NextMenu(isize),
    /// Take something from the open menu.
    Choose(usize),
    /// Show or hide the cheat sheet.
    ToggleHelp,
    Close,
}

/// What the list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Results {
    /// Waiting for the first answer.
    Loading,
    /// Recording is turned off in the configuration.
    Disabled,
    Unavailable(Unavailable),
    Ready,
}

/// Recorded output of the selected command, broken into rows.
#[derive(Debug, Default)]
pub struct Output {
    pub id: i64,
    pub text: String,
    pub rows: Vec<Range<usize>>,
    /// Width the rows were made for.
    columns: usize,
    pub error: Option<String>,
    /// Where the search occurs in the text.
    pub matches: Vec<Range<usize>>,
    /// Scroll to the first match, or the end, in the next frame.
    pub reveal: bool,
}

impl Output {
    /// Break the text into rows of `columns` columns. Returns whether anything changed.
    pub fn wrap(&mut self, columns: usize) -> bool {
        let changed = self.columns != columns;
        if changed {
            self.columns = columns;
            self.rows = model::wrap_rows(&self.text, columns);
        }
        changed
    }

    fn find_matches(&mut self, search: &Highlighter) {
        self.matches = search.find(&self.text, MAX_OUTPUT_MATCHES);
        self.reveal = true;
    }

    /// Row of the first match.
    pub fn first_match(&self) -> Option<usize> {
        let start = self.matches.first()?.start;
        Some(self.rows.partition_point(|row| row.end <= start))
    }

    /// Matches in a row, relative to its start.
    pub fn matches_in(&self, row: &Range<usize>) -> impl Iterator<Item = Range<usize>> {
        let first = self.matches.partition_point(|found| found.end <= row.start);
        let (start, end) = (row.start, row.end);
        self.matches[first..]
            .iter()
            .take_while(move |found| found.start < end)
            .map(move |found| found.start.max(start) - start..found.end.min(end) - start)
    }
}

/// Position of a scroll area.
#[derive(Debug, Default)]
pub struct Scroll {
    /// Offset in the last frame.
    pub offset: f32,
    /// Offset to jump to in the next one.
    pub jump: Option<f32>,
    /// Height of the visible part in the last frame.
    pub height: f32,
}

/// The open menu of a chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Menu {
    pub filter: Filter,
    pub selected: usize,
}

/// Feedback on the last command, shown until the next one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub error: bool,
}

pub struct Palette {
    path: PathBuf,
    opened: Instant,
    requests: Vec<Request>,

    /// `None` until the first frame.
    pub terminal: Option<TerminalContext>,

    /// The text field, and its cursor in bytes.
    pub text: String,
    pub cursor: usize,
    /// The text was changed by something else than the text field, which has to move its cursor.
    pub move_cursor: bool,

    /// The text of the last search, and what it means.
    pub search: Search,
    /// Why results may be missing.
    pub note: Option<SearchNote>,
    /// When to search again because the output is still being indexed.
    pub search_again: Option<Instant>,

    /// Number of the latest search.
    generation: u64,
    /// When it was made, so all of its pages have the same time filter.
    searched_at: SystemTime,
    /// The first page is still to come.
    searching: bool,
    /// Another page is still to come.
    paging: bool,
    /// Rows received, including ones left out because they were already there.
    fetched: usize,
    /// There are no more than these.
    pub exhausted: bool,
    /// The same search was made again because the history changed. Until the answer is there the
    /// list is still good to use.
    refreshing: bool,

    pub results: Results,
    pub rows: Vec<CommandSummary>,
    pub selected: usize,
    /// Commands in the database.
    pub total: Option<u64>,

    pub output: Option<Output>,
    requested_output: Option<i64>,
    /// Show the output in place of the list.
    pub full_output: bool,
    /// Show the cheat sheet in place of the list.
    pub help: bool,
    pub help_scroll: Scroll,

    pub menu: Option<Menu>,
    last_menu: Filter,
    /// Names for the menus.
    pub seen: Seen,
    /// When the cursor in the text field last moved, in seconds since the start of egui.
    pub cursor_moved: f64,

    /// Paste as soon as the results are there.
    paste_when_ready: bool,
    /// Entry to delete once confirmed.
    pub confirm_delete: Option<i64>,
    pub notice: Option<Notice>,

    pub list_scroll: Scroll,
    pub output_scroll: Scroll,
    /// Scroll the list to the selection in the next frame.
    pub reveal_selection: bool,
    /// Rows the selection moved down in the list since the last frame, because of new ones above.
    pub shifted_rows: isize,
}

impl Palette {
    pub fn new(enabled: bool, path: PathBuf, generation: u64) -> Self {
        Self {
            path,
            opened: Instant::now(),
            requests: Vec::new(),
            terminal: None,
            text: String::new(),
            cursor: 0,
            move_cursor: false,
            search: Search::default(),
            note: None,
            search_again: None,
            generation,
            searched_at: SystemTime::now(),
            searching: false,
            paging: false,
            fetched: 0,
            exhausted: false,
            refreshing: false,
            results: if enabled { Results::Loading } else { Results::Disabled },
            rows: Vec::new(),
            selected: 0,
            total: None,
            output: None,
            requested_output: None,
            full_output: false,
            help: false,
            help_scroll: Scroll::default(),
            menu: None,
            last_menu: Filter::Directory,
            seen: Seen::default(),
            cursor_moved: 0.,
            paste_when_ready: false,
            confirm_delete: None,
            notice: None,
            list_scroll: Scroll::default(),
            output_scroll: Scroll::default(),
            reveal_selection: true,
            shifted_rows: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    /// Requests made since the last call.
    pub fn take_requests(&mut self) -> Vec<Request> {
        mem::take(&mut self.requests)
    }

    /// Take over the state of the terminal, called for every frame.
    ///
    /// The filters stay with the directory the palette was opened in.
    pub fn update_terminal(&mut self, terminal: TerminalContext) {
        if self.terminal.is_none() {
            self.search.context.directory = terminal.directory.clone();
            self.search.context.host = terminal.host.clone();
            self.terminal = Some(terminal);
            self.open();
        } else {
            self.terminal = Some(terminal);
        }
    }

    /// Recording was turned on or off, or uses another database now.
    pub fn set_source(&mut self, enabled: bool, path: PathBuf) {
        self.path = path;
        self.rows.clear();
        self.total = None;
        self.output = None;
        self.requested_output = None;
        self.confirm_delete = None;
        self.full_output = false;
        self.menu = None;
        self.seen = Seen::default();
        self.results = if enabled { Results::Loading } else { Results::Disabled };
        // Drop results from the old database that are still on their way.
        self.generation += 1;
        if self.terminal.is_some() {
            self.open();
        }
    }

    fn open(&mut self) {
        if self.results == Results::Disabled {
            return;
        }
        let local = self.terminal.as_ref().is_some_and(TerminalContext::is_local);
        let directory = self.search.context.directory.clone().filter(|_| local);
        self.requests.push(Request::Open { path: self.path.clone(), directory });
        self.start_search(false);
        // Without a directory it is about all of them.
        let directory = self.search.context.directory.clone().unwrap_or_else(|| "/".into());
        self.requests.push(Request::Seen { directory });
    }

    /// Start a search for the current text.
    fn start_search(&mut self, typing: bool) {
        if self.results == Results::Disabled {
            return;
        }
        self.generation += 1;
        self.searched_at = SystemTime::now();
        self.read_text();
        self.searching = true;
        self.refreshing = false;
        self.paging = false;
        self.confirm_delete = None;
        self.request_rows(0, PAGE, typing);
    }

    /// Find out what the text means.
    fn read_text(&mut self) {
        let context = mem::take(&mut self.search.context);
        let search = Search::new(self.text.clone(), context, self.searched_at);
        let previous = mem::replace(&mut self.search, search);
        let patterns = |search: &Search| search.parsed.query.output.include.clone();
        if patterns(&previous) != patterns(&self.search)
            && let Some(output) = &mut self.output
        {
            output.find_matches(&self.search.output);
        }
    }

    /// Load the list again after the history changed. The selection stays on the same command.
    pub fn refresh(&mut self) {
        // Some more than before, new commands move the others down.
        self.load_again(self.rows.len() + PAGE);
    }

    fn load_again(&mut self, limit: usize) {
        if self.results == Results::Disabled || self.terminal.is_none() {
            return;
        }
        // Results on their way may be from before the change.
        self.generation += 1;
        self.refreshing = !self.searching;
        self.paging = false;
        let limit = if self.refreshing { limit } else { PAGE };
        self.request_rows(0, limit, false);
        self.requests.push(Request::Count);
    }

    fn request_rows(&mut self, offset: usize, limit: usize, typing: bool) {
        let query = Box::new(self.search.query(offset, limit));
        self.requests.push(Request::Search { generation: self.generation, query, typing });
    }

    /// Search again if the text field changed.
    pub fn text_edited(&mut self) {
        if self.text != self.search.text {
            self.notice = None;
            self.full_output = false;
            self.help = false;
            self.menu = None;
            self.start_search(true);
        }
    }

    /// Search again from time to time while output is being indexed. Returns when that is next.
    pub fn follow_indexing(&mut self) -> Option<Duration> {
        let at = self.search_again?;
        let wait = at.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            self.search_again = None;
            // Older commands are found last.
            self.load_again(self.rows.len().max(PAGE));
            return None;
        }
        Some(wait)
    }

    /// Load more results if the list is needed up to `row`.
    pub fn load_up_to(&mut self, row: usize) {
        let loading = self.searching || self.refreshing || self.paging;
        if !loading && !self.exhausted && row + PAGE / 2 >= self.rows.len() {
            self.paging = true;
            self.request_rows(self.fetched, PAGE, false);
        }
    }

    /// Load the output of the selected command, if that did not happen yet.
    pub fn load_output(&mut self) {
        let Some(id) = self.selected_row().map(|row| row.id) else { return };
        if self.requested_output != Some(id) {
            self.requested_output = Some(id);
            self.requests.push(Request::Output { id });
        }
    }

    /// Take an answer from the worker.
    pub fn receive(&mut self, response: Response) {
        match response {
            Response::Context { path, branch, total } if path == self.path => {
                self.total = total;
                if self.search.context.branch != branch {
                    self.search.context.branch = branch;
                    // It may have been typed before it was known.
                    if self.search.parsed.filters(Key::Branch).next().is_some() {
                        self.start_search(false);
                    }
                }
            },
            Response::Count { path, total } if path == self.path => self.total = total,
            Response::Rows { generation, query, result } if generation == self.generation => {
                let limit = query.limit.unwrap_or(usize::MAX);
                self.receive_rows(query.offset, limit, result);
            },
            Response::Seen { path, seen } if path == self.path => {
                let selected = self.choices().into_iter().nth(self.menu.map_or(0, |m| m.selected));
                self.seen = seen;
                // The selection stays where it was.
                let choices = self.choices();
                if let (Some(menu), Some(selected)) = (&mut self.menu, selected) {
                    let same = |choice: &Choice| choice.filter == selected.filter;
                    menu.selected = choices.iter().position(same).unwrap_or_default();
                }
            },
            Response::Output { id, output } if self.requested_output == Some(id) => {
                let (text, error) = match output {
                    Ok(text) => (text.unwrap_or_default(), None),
                    Err(error) => (String::new(), Some(error)),
                };
                let text = model::printable_output(&text);
                let mut output = Output { id, text, error, ..Output::default() };
                output.find_matches(&self.search.output);
                self.output = Some(output);
                self.output_scroll = Scroll::default();
            },
            Response::Deleted { id, result, total } => {
                self.total = total.or(self.total);
                match result {
                    Ok(()) => {
                        self.inform("Entry removed");
                        if let Some(index) = self.rows.iter().position(|row| row.id == id) {
                            self.rows.remove(index);
                            if index < self.selected {
                                self.selected -= 1;
                            }
                        }
                        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
                        self.refresh();
                    },
                    Err(error) => {
                        let text = format!("Not removed: {error}");
                        self.notice = Some(Notice { text, error: true });
                    },
                }
            },
            // Answers to something that no longer matters.
            Response::Context { .. }
            | Response::Count { .. }
            | Response::Rows { .. }
            | Response::Seen { .. }
            | Response::Output { .. } => (),
        }
    }

    fn receive_rows(&mut self, offset: usize, limit: usize, result: Result<Found, Unavailable>) {
        let rows = match result {
            Ok(Found { rows, note }) => {
                self.note = note;
                self.search_again = matches!(note, Some(SearchNote::Indexing { .. }))
                    .then(|| Instant::now() + INDEXING_INTERVAL);
                rows
            },
            Err(reason) => {
                self.searching = false;
                self.refreshing = false;
                self.paging = false;
                self.paste_when_ready = false;
                self.rows.clear();
                self.note = None;
                self.search_again = None;
                self.results = Results::Unavailable(reason);
                return;
            },
        };

        if self.results == Results::Loading {
            debug!("History palette: first results {:?} after opening", self.opened.elapsed());
        }
        if offset == 0 {
            // Not the commands, which are nobody's business.
            let ids: Vec<_> = rows.iter().take(LOGGED_ROWS).map(|row| row.id).collect();
            debug!("History palette: {} results, note {:?}: {ids:?}", rows.len(), self.note);
        }
        self.results = Results::Ready;
        self.exhausted = rows.len() < limit;
        self.fetched = offset + rows.len();

        if offset == 0 {
            self.searching = false;
            let selected = self.selected_row().map(|row| row.id);
            self.rows = rows;
            if mem::take(&mut self.refreshing) {
                self.keep_selected(selected);
            } else {
                self.selected = 0;
                self.reveal_selection = true;
            }
        } else {
            self.paging = false;
            // Commands recorded since the first page shift everything down.
            let known: std::collections::HashSet<_> = self.rows.iter().map(|row| row.id).collect();
            self.rows.extend(rows.into_iter().filter(|row| !known.contains(&row.id)));
        }
    }

    /// Select a command in a list that was loaded again.
    fn keep_selected(&mut self, id: Option<i64>) {
        match self.rows.iter().position(|row| Some(row.id) == id) {
            Some(index) => {
                self.shifted_rows += index as isize - self.selected as isize;
                self.selected = index;
            },
            None => {
                self.selected = self.selected.min(self.rows.len().saturating_sub(1));
                self.confirm_delete = None;
                self.reveal_selection = true;
            },
        }
    }

    pub fn selected_row(&self) -> Option<&CommandSummary> {
        self.rows.get(self.selected)
    }

    /// Output of the selected command, once loaded.
    pub fn selected_output(&mut self) -> Option<&mut Output> {
        let id = self.selected_row()?.id;
        self.output.as_mut().filter(|output| output.id == id)
    }

    pub fn select(&mut self, index: usize) {
        self.confirm_delete = None;
        self.selected = index.min(self.rows.len().saturating_sub(1));
        self.reveal_selection = true;
    }

    /// Whether the selected command can be run right away.
    ///
    /// A command that would not arrive at the shell as it was recorded, or end up behind something
    /// already typed, can only be pasted. Without shell integration there is no way to tell.
    pub fn can_rerun(&self) -> bool {
        let (Some(terminal), Some(row)) = (&self.terminal, self.selected_row()) else {
            return false;
        };
        let command = row.command.trim_end_matches(['\n', '\r']);
        let intact = terminal.bracketed_paste || !command.contains(['\n', '\r', '\t']);
        terminal.prompt_empty && intact && !command.contains(REDACTED)
    }

    /// Close what is shown on top of the results. Returns whether there was something.
    pub fn step_back(&mut self) -> bool {
        self.confirm_delete.take().is_some()
            || self.menu.take().is_some()
            || mem::take(&mut self.help)
    }

    /// What the open menu offers.
    pub fn choices(&self) -> Vec<Choice> {
        self.menu.map(|menu| self.search.choices(menu.filter, &self.seen)).unwrap_or_default()
    }

    fn open_menu(&mut self, filter: Filter) {
        // The text may have changed since the last search.
        self.text_edited();
        self.help = false;
        self.last_menu = filter;
        self.menu = Some(Menu { filter, selected: 0 });
        let current = self.choices().iter().position(|choice| choice.is_current);
        self.menu = Some(Menu { filter, selected: current.unwrap_or_default() });
    }

    /// Write another filter into the text field.
    fn replace_text(&mut self, (text, cursor): (String, usize)) {
        (self.text, self.cursor) = (text, cursor);
        self.move_cursor = true;
        self.full_output = false;
        self.help = false;
        self.start_search(false);
    }

    fn inform(&mut self, text: &str) {
        self.notice = Some(Notice { text: text.into(), error: false });
    }

    /// Carry out a command. `row_height` is the height of a row in the visible list or output.
    pub fn execute(&mut self, command: Command, row_height: f32, actions: &mut Vec<OverlayAction>) {
        self.notice = None;
        // Enter confirms what is being asked.
        let command = match command {
            Command::Paste | Command::Rerun if self.confirm_delete.is_some() => Command::Delete,
            command => command,
        };
        let menu = self.menu.take();
        let command = match (menu, command) {
            (Some(menu), Command::Move(motion)) => {
                let last = self.search.choices(menu.filter, &self.seen).len().saturating_sub(1);
                let selected = match motion {
                    Motion::Up => menu.selected.checked_sub(1).unwrap_or(last),
                    Motion::Down if menu.selected >= last => 0,
                    Motion::Down => menu.selected + 1,
                    Motion::PageUp | Motion::Start => 0,
                    Motion::PageDown | Motion::End => last,
                };
                self.menu = Some(Menu { selected, ..menu });
                return;
            },
            (Some(menu), Command::Paste | Command::Rerun) => {
                self.menu = Some(menu);
                Command::Choose(menu.selected)
            },
            (Some(menu), Command::ToggleOutput) => {
                self.menu = Some(menu);
                Command::NextMenu(1)
            },
            (Some(menu), Command::Choose(_) | Command::NextMenu(_)) => {
                self.menu = Some(menu);
                command
            },
            // The same once more closes it.
            (Some(menu), Command::ToggleMenu(filter)) if menu.filter == filter => return,
            (Some(_), Command::ToggleLastMenu) => return,
            (Some(_), command) if acts_on_selection(command) => return,
            (_, command) => command,
        };
        if command != Command::Delete {
            self.confirm_delete = None;
        }
        if self.help && acts_on_selection(command) {
            // The selection is not visible.
            self.help = false;
            return;
        }

        match command {
            Command::Move(motion) if self.help => {
                scroll(&mut self.help_scroll, motion, row_height);
            },
            Command::Move(motion) if self.full_output => {
                scroll(&mut self.output_scroll, motion, row_height);
            },
            Command::Move(motion) => self.move_selection(motion, row_height),
            Command::Paste | Command::Rerun => {
                if self.searching || self.text != self.search.text {
                    // The list does not match the text yet. Never run something unseen.
                    self.paste_when_ready = true;
                } else {
                    self.accept(command == Command::Rerun && self.can_rerun(), actions);
                }
            },
            Command::Copy => {
                if let Some(row) = self.selected_row() {
                    actions.push(OverlayAction::CopyToClipboard(row.command.clone()));
                    self.inform("Command copied");
                }
            },
            Command::CopyOutput => match self.selected_output() {
                Some(output) if !output.text.is_empty() => {
                    actions.push(OverlayAction::CopyToClipboard(output.text.clone()));
                    self.inform("Output copied");
                },
                Some(_) => self.inform("No output to copy"),
                None => (),
            },
            Command::ToggleHelp => {
                self.help = !self.help;
                self.help_scroll = Scroll::default();
            },
            Command::ToggleOutput => {
                self.help = false;
                self.full_output = !self.full_output && self.selected_row().is_some();
                self.reveal_selection = true;
            },
            Command::Delete => {
                let Some(id) = self.selected_row().map(|row| row.id) else { return };
                if self.confirm_delete.take() == Some(id) {
                    self.requests.push(Request::Delete { id });
                } else {
                    self.confirm_delete = Some(id);
                }
            },
            Command::Keep => (),
            Command::Close => actions.push(OverlayAction::Close),
            Command::Cycle(filter) => {
                // The text may have changed since the last search.
                self.text_edited();
                if let Some((text, cursor)) = self.search.cycle(filter, self.cursor) {
                    self.replace_text((text, cursor));
                }
            },
            Command::ToggleMenu(filter) => self.open_menu(filter),
            Command::ToggleLastMenu => self.open_menu(self.last_menu),
            Command::NextMenu(step) => {
                let Some(menu) = self.menu else { return };
                let index = Filter::ALL.iter().position(|filter| *filter == menu.filter);
                let index = index.unwrap_or_default() as isize + step;
                self.open_menu(Filter::ALL[index.rem_euclid(Filter::ALL.len() as isize) as usize]);
            },
            Command::Choose(index) => {
                let Some(menu) = self.menu else { return };
                if let Some(choice) = self.choices().get(index) {
                    let text = self.search.choose(menu.filter, choice, self.cursor);
                    self.replace_text(text);
                }
                self.menu = None;
            },
        }
    }

    /// Paste now if Enter was pressed before the results arrived.
    pub fn finish_paste(&mut self, actions: &mut Vec<OverlayAction>) {
        if self.paste_when_ready && !self.searching && self.text == self.search.text {
            self.paste_when_ready = false;
            self.accept(false, actions);
        }
    }

    fn accept(&mut self, run: bool, actions: &mut Vec<OverlayAction>) {
        let Some(row) = self.selected_row() else { return };
        actions.push(OverlayAction::Paste(row.command.clone()));
        if run {
            actions.push(OverlayAction::WriteToPty(b"\r".to_vec()));
        }
        actions.push(OverlayAction::Close);
    }

    fn move_selection(&mut self, motion: Motion, row_height: f32) {
        let page = ((self.list_scroll.height / row_height) as usize).saturating_sub(1).max(1);
        let index = match motion {
            Motion::Up => self.selected.saturating_sub(1),
            Motion::Down => self.selected + 1,
            Motion::PageUp => self.selected.saturating_sub(page),
            Motion::PageDown => self.selected + page,
            Motion::Start => 0,
            // The end of what is loaded. More follows from there.
            Motion::End => usize::MAX,
        };
        self.select(index);
    }
}

fn acts_on_selection(command: Command) -> bool {
    match command {
        Command::Paste | Command::Rerun | Command::Copy | Command::CopyOutput | Command::Delete => {
            true
        },
        Command::Move(_)
        | Command::ToggleOutput
        | Command::ToggleHelp
        | Command::Keep
        | Command::Cycle(_)
        | Command::ToggleMenu(_)
        | Command::ToggleLastMenu
        | Command::NextMenu(_)
        | Command::Choose(_)
        | Command::Close => false,
    }
}

fn scroll(scroll: &mut Scroll, motion: Motion, row_height: f32) {
    let page = (scroll.height - row_height).max(row_height);
    let offset = scroll.jump.unwrap_or(scroll.offset);
    scroll.jump = Some(match motion {
        Motion::Up => offset - row_height,
        Motion::Down => offset + row_height,
        Motion::PageUp => offset - page,
        Motion::PageDown => offset + page,
        Motion::Start => 0.,
        Motion::End => f32::MAX,
    });
}

#[cfg(test)]
mod tests {
    use claritty_core::BlockId;
    use claritty_store::{BranchFilter, CwdFilter, ExitFilter, Pattern, Query, Values};

    use super::*;

    fn row(id: i64, command: &str) -> CommandSummary {
        CommandSummary {
            id,
            session_id: "s".into(),
            block: BlockId(id as u64),
            command: command.into(),
            cwd: Some("/work".into()),
            host: None,
            git_branch: None,
            git_commit: None,
            exit_code: Some(0),
            started_at: SystemTime::now(),
            duration: Duration::ZERO,
            output_truncated_bytes: 0,
            total_lines: 0,
            scopes: Default::default(),
            flags: Default::default(),
        }
    }

    fn rows(ids: Range<i64>) -> Vec<CommandSummary> {
        ids.map(|id| row(id, &format!("command {id}"))).collect()
    }

    /// The last search that was requested.
    fn last_search(palette: &mut Palette) -> (u64, Box<Query>) {
        let requests = palette.take_requests();
        let search = requests.into_iter().rev().find_map(|request| match request {
            Request::Search { generation, query, .. } => Some((generation, query)),
            _ => None,
        });
        search.expect("a search")
    }

    fn found(rows: Vec<CommandSummary>) -> Result<Found, Unavailable> {
        Ok(Found { rows, note: None })
    }

    fn answer(palette: &mut Palette, rows: Vec<CommandSummary>) {
        let (generation, query) = last_search(palette);
        palette.receive(Response::Rows { generation, query, result: found(rows) });
    }

    fn typed(palette: &mut Palette, text: &str) {
        palette.text = text.into();
        palette.cursor = text.len();
        palette.text_edited();
    }

    fn open() -> Palette {
        let mut palette = Palette::new(true, "/h.db".into(), 0);
        palette.update_terminal(TerminalContext {
            directory: Some("/work".into()),
            host: Some("host".into()),
            prompt_empty: true,
            bracketed_paste: true,
        });
        palette
    }

    fn execute(palette: &mut Palette, command: Command) -> Vec<OverlayAction> {
        let mut actions = Vec::new();
        palette.execute(command, 10., &mut actions);
        actions
    }

    #[test]
    fn opens_with_commands_of_the_directory() {
        let mut palette = open();
        let requests = palette.take_requests();
        assert!(matches!(&requests[0], Request::Open { .. }));
        match &requests[1] {
            Request::Search { query, typing: false, .. } => {
                assert_eq!(query.cwd, Values::only(CwdFilter::Prefix("/work".into())));
                assert_eq!((query.offset, query.limit), (0, Some(PAGE)));
            },
            request => panic!("{request:?}"),
        }
    }

    #[test]
    fn stale_results_are_dropped() {
        let mut palette = open();
        let (first, query) = last_search(&mut palette);
        palette.text = "new".into();
        palette.text_edited();
        let stale = Response::Rows { generation: first, query, result: found(rows(0..3)) };
        palette.receive(stale);
        assert_eq!(palette.results, Results::Loading);
        assert!(palette.rows.is_empty());

        answer(&mut palette, rows(5..6));
        assert_eq!(palette.rows[0].id, 5);

        // So is the output of a command that is no longer selected.
        palette.load_output();
        palette.receive(Response::Output { id: 4, output: Ok(Some("old".into())) });
        assert!(palette.output.is_none());
        palette.receive(Response::Output { id: 5, output: Ok(Some("new".into())) });
        assert_eq!(palette.selected_output().unwrap().text, "new");
    }

    #[test]
    fn unchanged_text_does_not_search() {
        let mut palette = open();
        palette.take_requests();
        palette.text_edited();
        assert!(palette.take_requests().is_empty());
    }

    #[test]
    fn pages_follow_the_selection() {
        let mut palette = open();
        answer(&mut palette, rows(0..PAGE as i64));
        palette.load_up_to(10);
        assert!(palette.take_requests().is_empty());

        palette.load_up_to(PAGE - 1);
        palette.load_up_to(PAGE - 1);
        let requests = palette.take_requests();
        assert_eq!(requests.len(), 1);
        let Request::Search { generation, query, .. } = requests[0].clone() else { panic!() };
        assert_eq!(query.offset, PAGE);

        // Two commands were recorded meanwhile: the page starts with two known ones.
        let result = found(rows(98..110));
        palette.receive(Response::Rows { generation, query, result });
        assert_eq!(palette.rows.len(), 110);
        assert!(palette.rows.windows(2).all(|pair| pair[1].id == pair[0].id + 1));

        // That was the last page.
        palette.load_up_to(109);
        assert!(palette.take_requests().is_empty());
    }

    #[test]
    fn enter_pastes_and_ctrl_enter_runs() {
        let mut palette = open();
        answer(&mut palette, vec![row(1, "ls -l"), row(2, "echo [REDACTED]")]);

        let actions = execute(&mut palette, Command::Paste);
        assert!(
            matches!(&actions[..], [OverlayAction::Paste(text), OverlayAction::Close] if text == "ls -l")
        );
        let actions = execute(&mut palette, Command::Rerun);
        assert!(matches!(
            &actions[..],
            [OverlayAction::Paste(_), OverlayAction::WriteToPty(bytes), OverlayAction::Close]
                if bytes == b"\r"
        ));

        // The secret is gone, so this is not the command that ran.
        palette.select(1);
        let actions = execute(&mut palette, Command::Rerun);
        assert!(matches!(&actions[..], [OverlayAction::Paste(_), OverlayAction::Close]));
    }

    #[test]
    fn rerun_needs_an_empty_prompt() {
        let mut palette = open();
        answer(&mut palette, vec![row(1, "ls\n"), row(2, "for x in a\ndo echo\ndone")]);
        assert!(palette.can_rerun());
        palette.select(1);
        assert!(palette.can_rerun());

        // Line breaks would be lost.
        palette.terminal.as_mut().unwrap().bracketed_paste = false;
        assert!(!palette.can_rerun());
        palette.select(0);
        assert!(palette.can_rerun());

        palette.terminal.as_mut().unwrap().prompt_empty = false;
        assert!(!palette.can_rerun());
        assert_eq!(execute(&mut palette, Command::Rerun).len(), 2);
    }

    #[test]
    fn enter_waits_for_the_results() {
        let mut palette = open();
        answer(&mut palette, rows(0..2));
        palette.text = "x".into();
        assert!(execute(&mut palette, Command::Rerun).is_empty());
        palette.text_edited();

        let mut actions = Vec::new();
        palette.finish_paste(&mut actions);
        assert!(actions.is_empty());

        answer(&mut palette, vec![row(7, "xyz")]);
        palette.finish_paste(&mut actions);
        // Pasted, not run: the user did not see it.
        assert!(
            matches!(&actions[..], [OverlayAction::Paste(text), OverlayAction::Close] if text == "xyz")
        );
    }

    #[test]
    fn deleting_needs_confirmation() {
        let mut palette = open();
        answer(&mut palette, rows(0..4));
        palette.select(2);

        execute(&mut palette, Command::Delete);
        assert_eq!(palette.confirm_delete, Some(2));
        assert!(palette.step_back());
        assert!(!palette.step_back());
        execute(&mut palette, Command::Delete);
        execute(&mut palette, Command::Move(Motion::Down));
        assert_eq!(palette.confirm_delete, None);
        assert!(palette.take_requests().is_empty());

        palette.select(2);
        execute(&mut palette, Command::Delete);
        // Enter confirms, it does not paste.
        assert!(execute(&mut palette, Command::Paste).is_empty());
        assert_eq!(palette.take_requests(), [Request::Delete { id: 2 }]);

        palette.receive(Response::Deleted { id: 2, result: Ok(()), total: Some(3) });
        answer(&mut palette, vec![row(0, "a"), row(1, "b"), row(3, "d")]);
        assert_eq!(palette.selected_row().unwrap().id, 3);
        assert_eq!(palette.total, Some(3));

        let error = Err("database is locked".into());
        palette.receive(Response::Deleted { id: 3, result: error, total: None });
        assert!(palette.notice.as_ref().unwrap().error);
        assert_eq!(palette.rows.len(), 3);
        assert_eq!(palette.total, Some(3));
    }

    #[test]
    fn new_commands_do_not_move_the_selection() {
        let mut palette = open();
        answer(&mut palette, rows(10..20));
        palette.select(3);

        palette.refresh();
        // The list stays usable meanwhile.
        assert!(palette.can_rerun());
        assert_eq!(execute(&mut palette, Command::Copy).len(), 1);
        palette.select(4);
        execute(&mut palette, Command::Delete);
        let requests = palette.take_requests();
        assert!(matches!(&requests[..], [
            Request::Search { query, typing: false, .. },
            Request::Count
        ] if (query.offset, query.limit) == (0, Some(10 + PAGE))));
        let Request::Search { generation, query, .. } = requests[0].clone() else { panic!() };
        let result = found(rows(8..20));
        palette.receive(Response::Rows { generation, query, result });
        assert_eq!((palette.selected, palette.selected_row().unwrap().id), (6, 14));
        assert_eq!(palette.shifted_rows, 2);
        assert_eq!(palette.confirm_delete, Some(14));
        palette.receive(Response::Count { path: "/h.db".into(), total: Some(12) });
        assert_eq!(palette.total, Some(12));

        // It no longer matches, or was deleted elsewhere.
        palette.refresh();
        answer(&mut palette, rows(8..11));
        assert_eq!((palette.selected, palette.confirm_delete), (2, None));
    }

    #[test]
    fn refreshing_does_not_get_in_the_way_of_a_search() {
        let mut palette = open();
        answer(&mut palette, rows(0..5));
        palette.select(3);
        palette.text = "x".into();
        palette.text_edited();
        palette.refresh();
        // Still a new search: Enter waits for it, and it starts at the top.
        assert!(execute(&mut palette, Command::Paste).is_empty());
        let (generation, query) = last_search(&mut palette);
        assert_eq!((query.words.clone(), query.limit), (vec![Pattern::literal("x")], Some(PAGE)));
        palette.receive(Response::Rows { generation, query, result: found(rows(3..5)) });
        assert_eq!(palette.selected, 0);

        // The other way around.
        palette.refresh();
        palette.text = "y".into();
        palette.text_edited();
        answer(&mut palette, rows(1..5));
        assert_eq!((palette.selected, palette.refreshing), (0, false));

        // The first command ever.
        let mut palette = open();
        let (generation, query) = last_search(&mut palette);
        let result = Err(Unavailable::Missing);
        palette.receive(Response::Rows { generation, query, result });
        palette.refresh();
        answer(&mut palette, rows(1..2));
        assert_eq!(palette.results, Results::Ready);
    }

    #[test]
    fn filters_search_again() {
        let mut palette = open();
        answer(&mut palette, rows(0..3));
        palette.select(2);
        execute(&mut palette, Command::Cycle(Filter::Exit));
        let (_, query) = last_search(&mut palette);
        assert_eq!(query.exit, Values::only(ExitFilter::Failed));
        assert_eq!((palette.text.as_str(), palette.move_cursor), ("exit:fail ", true));

        // The branch is not known, there is nothing to filter by.
        execute(&mut palette, Command::Cycle(Filter::Branch));
        assert!(palette.take_requests().is_empty());
        let context = |branch: &str, path: &str| Response::Context {
            path: path.into(),
            branch: Some(branch.into()),
            total: Some(3),
        };
        palette.receive(context("other", "/other.db"));
        assert_eq!(palette.search.context.branch, None);
        palette.receive(context("main", "/h.db"));
        execute(&mut palette, Command::Cycle(Filter::Branch));
        assert_eq!(
            last_search(&mut palette).1.branch,
            Values::only(BranchFilter::Is("main".into()))
        );
        assert_eq!(palette.text, "exit:fail  branch:.");
    }

    #[test]
    fn disabled_history_asks_for_nothing() {
        let mut palette = Palette::new(false, "/h.db".into(), 0);
        palette.update_terminal(TerminalContext::default());
        palette.text = "x".into();
        palette.text_edited();
        execute(&mut palette, Command::Cycle(Filter::Exit));
        execute(&mut palette, Command::Delete);
        assert!(palette.take_requests().is_empty());

        // Turned on while open.
        palette.set_source(true, "/other.db".into());
        let requests = palette.take_requests();
        assert!(matches!(&requests[0], Request::Open { path, .. } if path == "/other.db"));
        assert!(matches!(&requests[1], Request::Search { .. }));
    }

    #[test]
    fn unavailable_database_recovers() {
        let mut palette = open();
        answer(&mut palette, rows(0..3));
        execute(&mut palette, Command::Cycle(Filter::Exit));
        let (generation, query) = last_search(&mut palette);
        let result = Err(Unavailable::Missing);
        palette.receive(Response::Rows { generation, query, result });
        assert_eq!(palette.results, Results::Unavailable(Unavailable::Missing));
        assert!(palette.selected_row().is_none());

        execute(&mut palette, Command::Cycle(Filter::Exit));
        answer(&mut palette, rows(0..3));
        assert_eq!(palette.results, Results::Ready);
    }

    #[test]
    fn typed_filters_are_searched_for() {
        let mut palette = open();
        answer(&mut palette, rows(0..3));
        typed(&mut palette, "x dir:foo*/ exit:");
        let (_, query) = last_search(&mut palette);
        assert!(matches!(query.cwd.include[..], [CwdFilter::Glob(_)]));
        assert!(query.exit.is_empty());
        assert_eq!(palette.search.parsed.diagnostics.len(), 1);

        // The branch is known a moment after opening the palette.
        typed(&mut palette, "branch:.");
        assert!(last_search(&mut palette).1.branch.is_empty());
        let branch = Some("main".into());
        palette.receive(Response::Context { path: "/h.db".into(), branch, total: Some(3) });
        assert!(!last_search(&mut palette).1.branch.is_empty());
        assert!(palette.search.parsed.diagnostics.is_empty());
    }

    #[test]
    fn matches_in_the_output() {
        let mut palette = open();
        answer(&mut palette, rows(1..2));
        palette.load_output();
        let text = "first\nsome error here\nerror";
        palette.receive(Response::Output { id: 1, output: Ok(Some(text.into())) });
        assert!(palette.output.as_ref().unwrap().matches.is_empty());

        typed(&mut palette, "out:ERROR out:error");
        let output = palette.output.as_mut().unwrap();
        output.wrap(8);
        assert!(output.reveal);
        // "first", "some err", "or here", "error"
        assert_eq!(output.first_match(), Some(1));
        let found: Vec<Vec<_>> =
            output.rows.iter().map(|row| output.matches_in(row).collect()).collect();
        let found: Vec<_> =
            found.into_iter().flatten().map(|part| (part.start, part.end)).collect();
        assert_eq!(found, [(5, 8), (0, 2), (0, 5)]);
    }

    #[test]
    fn indexing_is_followed() {
        let mut palette = open();
        typed(&mut palette, "out:x");
        let (generation, query) = last_search(&mut palette);
        let note = Some(SearchNote::Indexing { percent: 5 });
        let result = Ok(Found { rows: rows(0..1), note });
        palette.receive(Response::Rows { generation, query, result });
        assert_eq!(palette.note, note);
        assert!(palette.follow_indexing().is_some());
        assert!(palette.take_requests().is_empty());

        palette.search_again = Some(Instant::now());
        assert_eq!(palette.follow_indexing(), None);
        answer(&mut palette, rows(0..3));
        assert_eq!((palette.note, palette.follow_indexing()), (None, None));
    }

    #[test]
    fn help_covers_the_selection() {
        let mut palette = open();
        answer(&mut palette, rows(0..3));
        let mut actions = Vec::new();
        for command in [Command::Paste, Command::Delete] {
            palette.execute(Command::ToggleHelp, 10., &mut actions);
            assert!(palette.help);
            palette.execute(command, 10., &mut actions);
            assert!(!palette.help && actions.is_empty() && palette.confirm_delete.is_none());
        }
        palette.execute(Command::ToggleHelp, 10., &mut actions);
        assert!(palette.step_back() && !palette.help && !palette.step_back());
        palette.execute(Command::ToggleHelp, 10., &mut actions);
        typed(&mut palette, "x");
        assert!(!palette.help);
    }
}
