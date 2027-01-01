//! A list of files and directories while a path is typed at a prompt.
//!
//! The terminal knows what is in front of the cursor, see
//! [`typed_line`](alacritty_terminal::term::Term::typed_line), and [`claritty_core::completion`] what
//! that means. The entries are read here, or over the [connection](crate::claritty::remote) for files on
//! other machines. The shell has no part in it, and only sees keys.
//!
//! The list never has the keyboard. It is offered every key before the terminal, and takes those that
//! are for it while it is open. What was typed can be on its way to the shell and back when the next key
//! is pressed. So this keeps track of what the line should be, and takes no key before it is that.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Align2, Color32, CornerRadius, Id, LayerId, Order, Pos2, Rect, pos2, vec2};
use unicode_width::UnicodeWidthChar;
use winit::keyboard::{Key, NamedKey};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::index::Point;
use alacritty_terminal::term::blocks::{Block, TypedLine};
use alacritty_terminal::term::scopes::Integration;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::completion::{Base, Entry, Insertion, Word, rank};
use claritty_core::{BlockId, ScopeKind};

use crate::claritty::overlay::history::elide_end;
use crate::claritty::overlay::icons::Icon;
use crate::claritty::overlay::links::{
    MARGIN, SMALL, format_age, format_size, is_local, paint_frame, place_below, remote_part,
};
use crate::claritty::overlay::parts::paint_selected_row;
use crate::claritty::overlay::{FrameInfo, KeyPress, OverlayAction, OverlayLayer, OverlayWaker};
use crate::claritty::remote::files::Files;
use crate::claritty::remote::route::Route;
use crate::config::UiConfig;
use crate::event::EventProxy;

mod config;
mod listing;

#[cfg(test)]
mod tests;

pub use config::Completion;

use listing::{Answer, Listing, Listings, Place};

/// Without news for this long the line is what it is, whatever the keys should have done.
const SETTLED: Duration = Duration::from_millis(300);

/// The line may be gone for this long while the shell draws it again.
const REDRAW: Duration = Duration::from_millis(100);

/// Longest name shown, in characters.
const MAX_NAME_CHARS: usize = 48;

/// Characters between the columns.
const GAP: usize = 3;

/// Where a directory is, and what that host is called in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    place: Place,
    host: String,
}

/// What the keys should have done to the line.
#[derive(Debug, Default)]
struct Echo {
    /// `None` if nobody knows.
    expected: Option<String>,
    /// The last key.
    at: Option<Instant>,
    /// The last key was a part of the command line, and did not recall another one or the like.
    is_typing: bool,
    /// That key is already in here when the terminal gets it.
    is_counted: bool,
}

/// The rows of the list.
#[derive(Debug, Default)]
struct Rows {
    entries: Vec<Entry>,
    /// There is more in the directory than what was looked at.
    is_partial: bool,
    selected: usize,
    /// The first one shown.
    top: usize,
    /// The user chose the selected one.
    is_chosen: bool,
}

#[derive(Debug)]
struct MadeFrom {
    line: String,
    source: Source,
    listing: Arc<Listing>,
    /// Which paths were used recently.
    recent: usize,
}

pub struct CompletionLayer {
    config: Completion,
    /// Where the history is, if it is recorded.
    database: Option<PathBuf>,
    local_host: Option<String>,
    files: Files,
    listings: Listings,

    /// The line in front of the cursor and when it became that.
    line: Option<TypedLine>,
    changed: Instant,
    /// Since when there is none, though a prompt is showing.
    gone: Option<Instant>,
    /// The prompt it is at.
    block: Option<BlockId>,
    word: Option<Word>,
    echo: Echo,

    /// Rows are for the line. This is not set while there is nothing to complete.
    is_open: bool,
    /// The block and the line in front of a word that is not to be completed.
    dismissed: Option<(BlockId, String)>,
    /// What the rows were made from, to not do so in every frame.
    made_from: Option<MadeFrom>,
    source: Option<Source>,
    rows: Rows,
    is_connecting: bool,
    /// Viewport cells of the name and of the cursor.
    anchor: Option<(Point<usize>, Point<usize>)>,
    wake: Option<Duration>,
}

impl CompletionLayer {
    pub fn new(config: &UiConfig, files: Files) -> Self {
        Self {
            config: config.completion.clone(),
            database: database(config),
            local_host: claritty_store::local_hostname(),
            files,
            listings: Listings::default(),
            line: None,
            changed: Instant::now(),
            gone: None,
            block: None,
            word: None,
            echo: Echo::default(),
            is_open: false,
            dismissed: None,
            made_from: None,
            source: None,
            rows: Rows::default(),
            is_connecting: false,
            anchor: None,
            wake: None,
        }
    }

    /// Look at the line and find what to show.
    fn update<T: EventListener>(&mut self, terminal: &Term<T>, frame: &FrameInfo, now: Instant) {
        self.wake = None;
        let is_hidden = !self.config.paths
            || !terminal.is_prompt_showing()
            || frame.display_offset != 0
            || frame.search_active
            || terminal.mode().contains(TermMode::VI)
            || terminal.guard_banner().is_some();
        if is_hidden {
            if self.line.is_some() || self.is_open {
                self.close_list();
                self.line = None;
                self.word = None;
                self.echo.is_typing = false;
            }
            return;
        }

        let Some(line) = terminal.typed_line() else {
            // Shells erase the line before they draw it again.
            let since = *self.gone.get_or_insert(now);
            let gone = now.saturating_duration_since(since);
            if self.is_open && gone < REDRAW {
                self.wake = Some(REDRAW - gone);
            } else {
                self.close_list();
                self.line = None;
                self.word = None;
            }
            return;
        };
        self.gone = None;
        let text = line.text.clone();
        self.line_is(line, now);
        if !self.settle(&text, now) && !self.is_open {
            return;
        }

        let Some(word) = self.word.as_ref().filter(|_| self.echo.is_typing) else {
            self.close_list();
            return;
        };
        let waited = now.saturating_duration_since(self.changed);
        if !self.is_open && waited < self.config.delay() {
            self.wake = Some(self.config.delay() - waited);
            return;
        }
        self.is_open = true;

        self.source = source(terminal, word, self.local_host.as_deref());
        let Some(source) = self.source.clone() else {
            self.close_list();
            return;
        };
        self.listings.load_recent(&source.host, self.database.as_deref());
        let answer = self.listings.get(&source.place, now, || {
            let block = terminal.blocks().active().ok_or("no prompt")?;
            self.files.channel(&Route::of(terminal, block)?)
        });
        self.is_connecting = matches!(answer, Answer::Connecting);
        match answer {
            Answer::Ready(listing) => self.make_rows(source, listing),
            Answer::Connecting | Answer::Nothing => {
                self.made_from = None;
                self.rows = Rows::default();
            },
        }
        self.place_list(frame);
    }

    /// Take note of the line.
    fn line_is(&mut self, line: TypedLine, now: Instant) {
        let is_same =
            self.line.as_ref().is_some_and(|old| old.block == line.block && old.text == line.text);
        if is_same {
            self.line = Some(line);
            return;
        }
        // The first look at a new prompt.
        if self.block != Some(line.block) {
            self.block = Some(line.block);
            self.listings.forget();
            self.dismissed = None;
            self.is_open = false;
            if self.echo.expected.is_none() || line.text.is_empty() {
                self.echo.expected = Some(line.text.clone());
            }
        }
        self.changed = now;
        self.word = Word::parse(&line.text);
        if let Some((_, before)) = &self.dismissed {
            let is_other = self.word.as_ref().is_some_and(|word| word.before != *before);
            if is_other || !line.text.starts_with(before) {
                self.dismissed = None;
            } else {
                self.word = None;
            }
        }
        self.line = Some(line);
    }

    /// Whether the line is what the keys should have made it. If they did something else, that counts
    /// after a while.
    fn settle(&mut self, text: &str, now: Instant) -> bool {
        if self.echo.expected.as_deref() == Some(text) {
            return true;
        }
        let latest = self.echo.at.map_or(self.changed, |at| at.max(self.changed));
        let quiet = now.saturating_duration_since(latest);
        if quiet < SETTLED {
            self.wake = Some(SETTLED - quiet);
            return false;
        }
        self.echo.expected = Some(text.into());
        true
    }

    fn make_rows(&mut self, source: Source, listing: Arc<Listing>) {
        let Some((line, word)) = self.line.as_ref().zip(self.word.as_ref()) else { return };
        let recent = self.listings.recent_revision(&source.host);
        let old = self.made_from.as_ref();
        let old = old.filter(|old| old.line == line.text && old.source == source);
        if old.is_some_and(|old| Arc::ptr_eq(&old.listing, &listing) && old.recent == recent) {
            return;
        }
        let is_same_line = old.is_some();
        let used = self.listings.recent(&source.host, &source.place.directory);

        let entries: Vec<_> = rank(word, &listing.entries, &used)
            .into_iter()
            .map(|index| &listing.entries[index])
            .filter(|entry| word.insert(entry).is_some_and(|insertion| is_deletable(&insertion)))
            .cloned()
            .collect();

        // The highlight stays while the user looks at the list.
        let old = std::mem::take(&mut self.rows);
        let chosen = old.entries.get(old.selected).filter(|_| is_same_line && old.is_chosen);
        let selected =
            chosen.and_then(|chosen| entries.iter().position(|entry| entry.name == chosen.name));
        self.rows = Rows {
            entries,
            is_partial: listing.is_partial,
            selected: selected.unwrap_or_default(),
            top: if selected.is_some() { old.top } else { 0 },
            is_chosen: selected.is_some(),
        };
        self.rows.scroll(self.config.max_rows());
        self.made_from = Some(MadeFrom { line: line.text.clone(), source, listing, recent });
    }

    fn place_list(&mut self, frame: &FrameInfo) {
        let Some((line, word)) = self.line.as_ref().zip(self.word.as_ref()) else { return };
        let cursor = frame.grid_to_viewport(line.cursor());
        let name = frame.grid_to_viewport(line.point(word.name_offset()));
        self.anchor = cursor.map(|cursor| (name.unwrap_or(cursor), cursor));
    }

    fn close_list(&mut self) {
        self.is_open = false;
        self.is_connecting = false;
        self.made_from = None;
        self.source = None;
        self.rows = Rows::default();
        self.anchor = None;
    }

    /// Whether the rows are for what is on the line right now.
    fn is_current(&self) -> bool {
        self.visible()
            && self.gone.is_none()
            && !self.rows.entries.is_empty()
            && self.line.as_ref().is_some_and(|line| {
                self.echo.expected.as_ref() == Some(&line.text)
                    && self.made_from.as_ref().is_some_and(|made| made.line == line.text)
            })
    }

    /// Type the selected entry.
    fn accept(&mut self) -> Option<OverlayAction> {
        let entry = self.rows.entries.get(self.rows.selected)?;
        let word = self.word.as_ref()?;
        let line = self.line.as_ref()?;
        let insertion = word.insert(entry).filter(is_deletable)?;
        if let Some(source) = &self.source {
            let directory = source.place.directory.trim_end_matches('/');
            listing::accept(&source.host, format!("{directory}/{}", entry.name));
        }
        self.echo.expected = Some(word.line_after(&insertion));
        self.echo.at = Some(Instant::now());
        self.echo.is_typing = true;
        let delete = insertion.delete.chars().count();
        Some(OverlayAction::Type { line: line.text.clone(), delete, text: insertion.text })
    }
}

impl OverlayLayer for CompletionLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        self.update(terminal, frame, Instant::now());
    }

    fn visible(&self) -> bool {
        self.is_open
            && self.anchor.is_some()
            && (self.is_connecting || !self.rows.entries.is_empty())
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, _: &mut Vec<OverlayAction>) {
        let Some((name, cursor)) = self.anchor else { return };
        // The name may have started on a row above.
        let anchor = if name.line == cursor.line { name } else { cursor };
        paint(ctx, frame, frame.cell_rect(anchor), &self.rows, self.config.max_rows());
    }

    fn close(&mut self) {
        self.close_list();
        self.echo.is_typing = false;
    }

    fn on_escape(&mut self, _: &mut Vec<OverlayAction>) -> bool {
        if !self.visible() {
            return false;
        }
        if let Some((line, word)) = self.line.as_ref().zip(self.word.take()) {
            self.dismissed = Some((line.block, word.before));
        }
        self.close_list();
        true
    }

    fn on_key(&mut self, key: &KeyPress<'_>, actions: &mut Vec<OverlayAction>) -> bool {
        self.echo.is_counted = false;
        if !self.config.paths {
            return false;
        }

        let has_modifiers = !key.modifiers.is_empty();
        let named = match key.key {
            Key::Named(named) => Some(*named),
            _ => None,
        };
        if self.is_current() {
            let is_accepted = key.is_accept
                || (named == Some(NamedKey::Enter) && !has_modifiers && self.rows.is_chosen);
            if is_accepted && !key.is_repeat {
                let action = self.accept();
                let is_done = action.is_some();
                actions.extend(action);
                return is_done;
            }
            let count = self.rows.entries.len();
            let selected = match named {
                Some(NamedKey::ArrowDown) if !has_modifiers => {
                    (self.rows.selected + 1).min(count - 1)
                },
                Some(NamedKey::Tab) if key.modifiers.shift_key() && !key.is_accept => {
                    (self.rows.selected + 1) % count
                },
                // The first one leaves this to the shell.
                Some(NamedKey::ArrowUp) if !has_modifiers && self.rows.selected > 0 => {
                    self.rows.selected - 1
                },
                _ => {
                    self.count(key, named);
                    return false;
                },
            };
            self.rows.selected = selected;
            self.rows.is_chosen = true;
            self.rows.scroll(self.config.max_rows());
            return true;
        }
        self.count(key, named);
        false
    }

    fn on_terminal_input(&mut self) -> bool {
        if std::mem::take(&mut self.echo.is_counted) || !self.config.paths {
            return false;
        }
        // Something else than typing, so there is no telling what the line will be.
        self.echo.expected = None;
        self.echo.is_typing = false;
        self.echo.at = Some(Instant::now());
        let was_visible = self.visible();
        self.close_list();
        was_visible
    }

    fn wake_after(&self) -> Option<Duration> {
        self.wake
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.database = database(config);
        if self.config != config.completion {
            self.config = config.completion.clone();
            self.close();
        }
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        let waker = waker.clone();
        self.listings.attach(Arc::new(move || waker.wake()));
    }
}

impl CompletionLayer {
    /// Keep track of what a key does to the line, if it is one that types.
    fn count(&mut self, key: &KeyPress<'_>, named: Option<NamedKey>) {
        let is_plain =
            !key.modifiers.control_key() && !key.modifiers.alt_key() && !key.modifiers.super_key();
        let text = key.text.filter(|text| is_plain && !text.chars().any(char::is_control));
        if named == Some(NamedKey::Backspace) && key.modifiers.is_empty() {
            if let Some(expected) = &mut self.echo.expected {
                expected.pop();
            }
        } else if let Some(text) = text.filter(|text| !text.is_empty()) {
            if let Some(expected) = &mut self.echo.expected {
                expected.push_str(text);
            }
        } else {
            return;
        }
        self.echo.at = Some(Instant::now());
        self.echo.is_typing = true;
        self.echo.is_counted = true;
    }
}

impl Rows {
    /// Show the selected row.
    fn scroll(&mut self, max_rows: usize) {
        self.top = self.top.min(self.selected).max((self.selected + 1).saturating_sub(max_rows));
        self.top = self.top.min(self.entries.len().saturating_sub(max_rows));
    }
}

fn database(config: &UiConfig) -> Option<PathBuf> {
    config.history.enabled.then(|| config.history.database_path())
}

/// Whether pressing Backspace once for each character deletes it. Shells delete what is on top of a
/// character along with it.
fn is_deletable(insertion: &Insertion) -> bool {
    insertion.delete.chars().all(|c| c.width().is_some_and(|width| width > 0))
}

/// Where the directory of a word is, `None` if there is no telling or no way to look.
fn source<T>(terminal: &Term<T>, word: &Word, local_host: Option<&str>) -> Option<Source> {
    let block = terminal.blocks().active()?;
    let scope = terminal.current_scope();
    if block.is_uncertain || scope.is_uncertain || scope.integration != Integration::Present {
        return None;
    }

    // Others cannot be asked, or may see other files.
    let is_known = scope
        .chain
        .iter()
        .all(|level| matches!(level.kind, ScopeKind::Shell | ScopeKind::Nix | ScopeKind::Ssh));
    let is_here = remote_part(&scope.chain).is_none();
    if !is_known || is_here != is_local(block.host.as_deref(), local_host) {
        return None;
    }
    let route = if is_here { None } else { Some(Route::of(terminal, block).ok()?) };
    let host = match &route {
        Some(route) => route.host.clone(),
        None => local_host.unwrap_or_default().to_owned(),
    };
    Some(Source {
        place: Place { route, directory: directory(terminal.shell_home(), block, word)? },
        host,
    })
}

/// The absolute path of the directory of a word.
fn directory(home: Option<&str>, block: &Block, word: &Word) -> Option<String> {
    let base = match word.base {
        Base::Root => Path::new("/"),
        Base::Home => Path::new(home?),
        Base::Current => block.cwd.as_deref()?,
    };
    if !base.is_absolute() {
        return None;
    }
    let mut path = PathBuf::new();
    for component in base.join(&word.directory).components() {
        match component {
            // `cd` goes to where it came from, everything else follows links first.
            Component::ParentDir if word.changes_directory => {
                path.pop();
            },
            Component::CurDir => (),
            component => path.push(component),
        }
    }
    path.into_os_string().into_string().ok()
}

/// What is said about an entry: its kind or size, and its age.
fn describe(entry: &Entry, now: SystemTime) -> (String, String) {
    let kind = match entry.size {
        _ if entry.is_directory => "directory".into(),
        Some(size) => format_size(size),
        None => "file".into(),
    };
    let age = entry.modified.and_then(|seconds| {
        let modified = UNIX_EPOCH.checked_add(Duration::from_secs(seconds))?;
        Some(format_age(now.duration_since(modified).unwrap_or_default()))
    });
    (kind, age.unwrap_or_default())
}

fn icon(entry: &Entry) -> Icon {
    match entry {
        Entry { is_link: true, .. } => Icon::Link,
        Entry { is_directory: true, .. } => Icon::Folder,
        _ => Icon::File,
    }
}

fn paint(ctx: &egui::Context, frame: &FrameInfo, anchor: Rect, rows: &Rows, max_rows: usize) {
    let theme = &frame.theme;
    let font = theme.monospace.clone();
    let mut small = font.clone();
    small.size *= SMALL;
    let cell = frame.cell_size();
    let row_height = (cell.y * 1.3).round();
    let padding = (cell.y * 0.22).round().max(3.);
    let row_padding = (cell.y * 0.55).round();
    let screen = frame.screen_rect();

    let now = SystemTime::now();
    let shown = &rows.entries[rows.top..(rows.top + max_rows).min(rows.entries.len())];
    let lines: Vec<_> = shown
        .iter()
        .map(|entry| {
            let mut name = elide_end(&entry.name, MAX_NAME_CHARS);
            if entry.is_directory {
                name.push('/');
            }
            let (kind, age) = describe(entry, now);
            (icon(entry), name, kind, age)
        })
        .collect();
    let note = if rows.entries.is_empty() {
        Some("connecting…")
    } else {
        rows.is_partial.then_some("the directory has more, not all of it was looked at")
    };

    // Widths stay the same while scrolling as far as the names go.
    let chars = |text: &str| text.chars().map(|c| c.width().unwrap_or_default()).sum::<usize>();
    let longest = rows.entries.iter().map(|entry| chars(&entry.name) + 1).max().unwrap_or_default();
    let name_width = longest.min(MAX_NAME_CHARS + 1) as f32 * cell.x;
    let kind_chars = lines.iter().map(|line| chars(&line.2)).max().unwrap_or_default().max(9);
    let age_chars = lines.iter().map(|line| chars(&line.3)).max().unwrap_or_default().max(13);
    let details = |count: usize| count as f32 * cell.x * SMALL;
    let icon_size = Icon::Folder.size(cell.y);
    let icon_width = icon_size.x + (cell.y * 0.6).round();
    let wanted = if lines.is_empty() {
        details(note.map_or(0, chars))
    } else {
        icon_width + name_width + details(kind_chars + age_chars + 2 * GAP)
    };
    let edges = 2. * (padding + row_padding);
    let width = (wanted + edges).min(screen.width() - 2. * MARGIN);
    let note_rows = usize::from(note.is_some());
    let size = vec2(width, (lines.len() + note_rows) as f32 * row_height + 2. * padding);

    // The bar at the selected row is right below where the word starts.
    let anchor = anchor.translate(vec2(-padding, 0.));
    let position: Pos2 = place_below(anchor, anchor, size, screen);
    let rect = Rect::from_min_size(position, size);

    // Below menus and the history.
    let layer = LayerId::new(Order::Middle, Id::unique("claritty-completion"));
    let painter = ctx.layer_painter(layer);
    paint_frame(&painter, rect, theme);
    let painter = painter.with_clip_rect(rect);
    let text = |at: Pos2, align: Align2, text: &str, font: &egui::FontId, color: Color32| {
        painter.text(at, align, text, font.clone(), color);
    };

    for (index, (icon, name, kind, age)) in lines.iter().enumerate() {
        let row = Rect::from_min_size(
            pos2(rect.left() + padding, rect.top() + padding + index as f32 * row_height),
            vec2(width - 2. * padding, row_height),
        );
        let is_selected = rows.top + index == rows.selected;
        let tint = theme.accent.gamma_multiply(if rows.is_chosen { 0.24 } else { 0.15 });
        if is_selected {
            paint_selected_row(&painter, row, tint, theme);
        }
        let (icon_color, color) = if is_selected {
            (theme.accent, theme.accent)
        } else {
            (theme.secondary, theme.foreground)
        };
        let right = row.right_center() - vec2(row_padding, 0.);
        text(right, Align2::RIGHT_CENTER, age, &small, theme.dim());
        let kind_right = right - vec2(details(age_chars + GAP), 0.);
        let kind_left = kind_right - vec2(details(kind_chars), 0.);
        text(kind_left, Align2::LEFT_CENTER, kind, &small, theme.dim());
        // In a narrow window the name matters more.
        let left = row.left_center() + vec2(row_padding + icon_width, 0.);
        let galley = painter.layout_no_wrap(name.clone(), font.clone(), color);
        let at = pos2(left.x, left.y - galley.size().y / 2.);
        if at.x + galley.size().x > kind_left.x {
            let end = (at.x + galley.size().x + cell.x / 2.).min(row.max.x);
            let covered = Rect::from_min_max(pos2(at.x, row.min.y), pos2(end, row.max.y));
            painter.rect_filled(covered, CornerRadius::ZERO, theme.surface(0.05));
            if is_selected {
                painter.rect_filled(covered, CornerRadius::ZERO, tint);
            }
        }
        painter.galley(at, galley, color);
        let corner = pos2(row.left() + row_padding, row.center().y - icon_size.y / 2.);
        icon.paint(&painter, Rect::from_min_size(corner, icon_size), icon_color);
    }

    if let Some(note) = note {
        let y = rect.bottom() - padding - row_height / 2.;
        let left = pos2(rect.left() + padding + row_padding, y);
        text(left, Align2::LEFT_CENTER, note, &small, theme.dim());
    }

    // Where in the list this is.
    let count = rows.entries.len();
    if count > max_rows {
        let height = max_rows as f32 * row_height;
        let top = rect.top() + padding + height * rows.top as f32 / count as f32;
        let bar = Rect::from_min_size(
            pos2(rect.right() - 3.5, top),
            vec2(2., height * max_rows as f32 / count as f32),
        );
        painter.rect_filled(bar, CornerRadius::same(1), theme.border());
    }
}
