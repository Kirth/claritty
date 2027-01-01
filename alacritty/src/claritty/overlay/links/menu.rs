//! Context menu of a link.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, Color32, Id, Key, Painter, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};

use crate::claritty::overlay::links::command::{Editor, Place, edit_there, quote, unrecorded};
use crate::claritty::overlay::links::entity::Position;
use crate::claritty::overlay::links::remote::{Origin, RemotePrompt};
use crate::claritty::overlay::links::resolve::{EntryCount, Kind, Target};
use crate::claritty::overlay::parts::{paint_panel, paint_selected_row};
use crate::claritty::overlay::{FrameInfo, OverlayAction, Theme};

/// Program opening files and directories with whatever the desktop has set up for them.
#[cfg(not(any(target_os = "macos", windows)))]
const OPENER: &str = "xdg-open";
#[cfg(target_os = "macos")]
const OPENER: &str = "open";
// Unlike `cmd /c start` this does not interpret the path.
#[cfg(windows)]
const OPENER: &str = "explorer";

/// Space between the border and the content.
const PADDING: f32 = 6.;

/// Space beside the text of an item.
const ITEM_PADDING: f32 = 8.;

/// Height of the line between groups of items.
const GROUP_GAP: f32 = 7.;

/// Distance to the link and to the edges of the window.
pub const MARGIN: f32 = 3.;

/// Size of secondary text, relative to the font of the terminal.
pub const SMALL: f32 = 0.85;

/// Most lines the path is wrapped to.
const MAX_PATH_ROWS: usize = 3;

/// Narrowest and widest menu, in cells.
const WIDTH: (f32, f32) = (34., 60.);

/// Something to choose in a menu.
pub trait Choice: Copy {
    /// The key for it. The first one has `Enter` instead.
    fn key(self) -> Key;

    /// Whether there is a line above it.
    fn starts_group(self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    ChangeDirectory,
    ListContents,
    Edit,
    Open,
    CopyPath,
    InsertPath,
    /// With the editor of the shell on another machine.
    EditThere,
    /// With the user and host in front.
    CopyAddress,
    /// Put a copy of a file on another machine into the directory for downloads.
    Download,
    /// Put a copy of it into the directory of the shell on this machine.
    CopyHere,
    /// For something that is not a path.
    CopyText,
}

impl Item {
    /// What can be done with a target, the default first.
    ///
    /// Without a prompt there is nowhere to put a command line.
    pub fn for_target(target: &Target, position: Option<Position>, at_prompt: bool) -> Vec<Self> {
        let mut items = match target.kind {
            Kind::Directory => vec![
                Self::ChangeDirectory,
                Self::ListContents,
                Self::CopyPath,
                Self::InsertPath,
                Self::Open,
            ],
            // Opening programs and launchers may run them, a click should not.
            Kind::File { executable, .. }
                if position.is_some() || executable || target.path.ends_with(".desktop") =>
            {
                vec![Self::Edit, Self::Open, Self::CopyPath, Self::InsertPath]
            },
            Kind::File { .. } => vec![Self::Open, Self::Edit, Self::CopyPath, Self::InsertPath],
            Kind::Special | Kind::BrokenLink | Kind::Unverified => {
                vec![Self::CopyPath, Self::InsertPath]
            },
        };
        items.retain(|item| at_prompt || !item.needs_prompt());
        items
    }

    /// What can be done with a target on another machine, the default first.
    pub fn for_remote(
        target: &Target,
        position: Option<Position>,
        origin: &Origin,
        has_files: bool,
    ) -> Vec<Self> {
        let kind = target.kind;
        let is_launcher = target.path.ends_with(".desktop");
        let mut items = match kind {
            Kind::Directory => vec![Self::ChangeDirectory, Self::ListContents],
            Kind::File { .. } => vec![Self::EditThere],
            Kind::Special | Kind::BrokenLink => vec![],
            Kind::Unverified if position.is_some() => vec![Self::EditThere],
            // It can be either.
            Kind::Unverified => vec![Self::ChangeDirectory, Self::ListContents, Self::EditThere],
        };
        if let Kind::File { executable, .. } = kind
            && has_files
        {
            // A launcher could start anything here.
            if !is_launcher {
                let is_first = position.is_none() && !executable;
                items.insert(if is_first { 0 } else { 1 }, Self::Open);
            }
            items.extend([Self::Download, Self::CopyHere]);
        }
        items.extend([Self::CopyPath, Self::CopyAddress, Self::InsertPath]);
        items.retain(|item| match item {
            Self::CopyAddress => origin.address().is_some(),
            item => origin.at_prompt() || !item.needs_prompt(),
        });
        items
    }

    pub fn needs_prompt(self) -> bool {
        matches!(
            self,
            Self::ChangeDirectory
                | Self::ListContents
                | Self::Edit
                | Self::InsertPath
                | Self::EditThere
        )
    }

    /// Whether the command line may run right away.
    ///
    /// These are fixed commands that only look at a directory, or open an editor on the machine
    /// the prompt is on. Everything else needs a program the user chose, or is only a part of a
    /// command.
    pub fn is_runnable(self) -> bool {
        matches!(self, Self::ChangeDirectory | Self::ListContents | Self::EditThere)
    }

    /// Text in the menu. `runs` tells whether [runnable](Self::is_runnable) items do run now.
    pub fn label(self, target: &Target, position: Option<Position>, runs: bool) -> String {
        match self {
            Self::ChangeDirectory if runs => "cd here".into(),
            Self::ChangeDirectory => "cd here (at prompt)".into(),
            Self::ListContents if runs => "List contents".into(),
            Self::ListContents => "List contents (at prompt)".into(),
            Self::Edit => match position {
                Some(position) => format!("Edit at line {}", position.line),
                None => "Edit at prompt".into(),
            },
            Self::Open if target.kind == Kind::Directory => "Open in file manager".into(),
            Self::Open => "Open".into(),
            Self::CopyPath => "Copy absolute path".into(),
            Self::InsertPath => "Insert path at prompt".into(),
            Self::EditThere => {
                let line = position.map(|position| format!(" at line {}", position.line));
                let note = if runs { "" } else { " (at prompt)" };
                format!("Edit on host{}{note}", line.unwrap_or_default())
            },
            Self::CopyAddress => "Copy as user@host:path".into(),
            Self::Download => "Download".into(),
            Self::CopyHere => "Copy to the local directory".into(),
            Self::CopyText => "Copy".into(),
        }
    }

    /// Carry the item out. Everything for the shell is put at the prompt. Whether it runs is up to
    /// the layer.
    pub fn action(
        self,
        target: &Target,
        position: Option<Position>,
        editor: &Editor,
        place: &Place,
    ) -> OverlayAction {
        let path = &target.path;
        match self {
            Self::ChangeDirectory => OverlayAction::Paste(place.change_directory(path)),
            Self::ListContents => {
                OverlayAction::Paste(format!("ls -l {}", quote(&place.name(path))))
            },
            Self::Edit => {
                let line = editor.command_line(&place.name(path), position);
                OverlayAction::Paste(unrecorded(line))
            },
            Self::InsertPath => OverlayAction::Paste(quote(&place.name(path))),
            Self::EditThere => {
                OverlayAction::Paste(unrecorded(edit_there(&place.name(path), position)))
            },
            // What needs the other machine is up to `LinksLayer::carry_out`.
            Self::CopyPath
            | Self::CopyAddress
            | Self::Download
            | Self::CopyHere
            | Self::CopyText => OverlayAction::CopyToClipboard(path.clone()),
            Self::Open => OverlayAction::Spawn { program: OPENER.into(), args: vec![path.clone()] },
        }
    }
}

impl Choice for Item {
    fn key(self) -> Key {
        match self {
            Self::ChangeDirectory => Key::D,
            Self::ListContents => Key::L,
            Self::Edit => Key::E,
            Self::Open => Key::O,
            Self::CopyPath => Key::C,
            Self::InsertPath => Key::I,
            Self::EditThere => Key::E,
            Self::CopyAddress => Key::R,
            Self::Download => Key::W,
            Self::CopyHere => Key::H,
            Self::CopyText => Key::C,
        }
    }
}

/// What the menu shows, besides the items.
pub struct Header {
    /// Path with the home directory abbreviated.
    pub path: String,
    pub facts: String,
    /// Shown below the items.
    pub footer: Option<String>,
}

impl Header {
    pub fn new(
        target: &Target,
        position: Option<Position>,
        entries: Option<EntryCount>,
        home: Option<&str>,
    ) -> Self {
        let mut facts = match target.kind {
            Kind::Directory => match entries {
                Some(entries) => format!("directory · {}", format_entries(entries)),
                None => "directory".into(),
            },
            Kind::File { size, .. } => format!("file · {}", format_size(size)),
            Kind::Special => "special file".into(),
            Kind::BrokenLink => "broken symlink".into(),
            Kind::Unverified => "not verified".into(),
        };
        if let Some(Position { line, column }) = position {
            facts += &format!(" · line {line}");
            if let Some(column) = column {
                facts += &format!(", column {column}");
            }
        }
        Self { path: abbreviate_home(&target.path, home), facts, footer: None }
    }

    /// The same for a path on another machine, with why nothing can be done at the prompt.
    pub fn on_other_host(mut self, origin: &Origin) -> Self {
        self.path = format!("{}: {}", origin.label(), self.path);
        if let RemotePrompt::Elsewhere(reason) = &origin.prompt {
            self.facts += &format!(" · {reason}");
        }
        self
    }
}

pub fn abbreviate_home(path: &str, home: Option<&str>) -> String {
    let home = home.map(|home| home.trim_end_matches('/')).filter(|home| !home.is_empty());
    match home.and_then(|home| path.strip_prefix(home)) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => path.into(),
    }
}

pub fn format_entries(entries: EntryCount) -> String {
    match entries {
        EntryCount { count: 1, .. } => "1 entry".into(),
        EntryCount { count, more: false } => format!("{count} entries"),
        EntryCount { count, more: true } => format!("over {count} entries"),
    }
}

pub fn format_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    let mut unit = "bytes";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if size < 1024. {
            break;
        }
        size /= 1024.;
        unit = next;
    }
    match unit {
        "bytes" if bytes == 1 => "1 byte".into(),
        "bytes" => format!("{bytes} bytes"),
        unit if size < 10. => format!("{size:.1} {unit}"),
        unit => format!("{size:.0} {unit}"),
    }
}

pub fn area_id() -> Id {
    Id::unique("links-menu")
}

/// Draw the menu and handle its input, returns the item that was chosen.
///
/// `first` and `last` are the parts of the link on its first and last row.
pub fn show<T: Choice>(
    ctx: &egui::Context,
    frame: &FrameInfo,
    (first, last): (Rect, Rect),
    header: Header,
    items: &[(T, String)],
    selected: &mut usize,
) -> Option<T> {
    let theme = &frame.theme;
    let accent = theme.accent;
    let cell = frame.cell_size();
    let font = theme.monospace.clone();
    let mut small = font.clone();
    small.size *= SMALL;

    let mut chosen = keyboard(ctx, items, selected);

    // Lay out the text to find the size.
    let screen = frame.screen_rect();
    let key_labels: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(i, (item, _))| if i == 0 { "Enter" } else { item.key().name() })
        .collect();
    let item_chars = items
        .iter()
        .zip(&key_labels)
        .map(|((_, label), key)| label.chars().count() + key.len() + 3)
        .max()
        .unwrap_or_default() as f32;
    let header_chars = (header.path.chars().count() as f32 * SMALL).ceil();
    let width = item_chars.max(header_chars).clamp(WIDTH.0, WIDTH.1) * cell.x
        + 2. * (PADDING + ITEM_PADDING);
    let width = width.min(screen.width() - 2. * MARGIN);
    let text_width = width - 2. * (PADDING + ITEM_PADDING);

    let layout = |text: String, color: Color32, max_rows: usize| {
        let format = TextFormat { font_id: small.clone(), color, ..Default::default() };
        let mut job = LayoutJob::single_section(text, format);
        job.wrap = TextWrapping {
            max_width: text_width,
            max_rows,
            break_anywhere: true,
            ..Default::default()
        };
        ctx.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let path = layout(header.path, theme.foreground, MAX_PATH_ROWS);
    let facts = layout(header.facts, theme.dim(), 2);
    let footer = header.footer.map(|footer| layout(footer, theme.dim(), 1));

    let row_height = (cell.y * 1.25).round();
    let header_height = path.size().y + facts.size().y + 12.;
    let footer_height = footer.as_ref().map_or(0., |footer| footer.size().y + GROUP_GAP);
    let groups = items.iter().filter(|(item, _)| item.starts_group()).count();
    let items_height = items.len() as f32 * row_height + groups as f32 * GROUP_GAP;
    let size = vec2(width, header_height + items_height + footer_height + 2. * PADDING);
    let position = place(first, last, size, screen);

    egui::Area::new(area_id())
        .order(egui::Order::Foreground)
        .fixed_pos(position)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::click());
            let painter = ui.painter().with_clip_rect(screen);

            paint_frame(&painter, rect, theme);

            // Header.
            let left = rect.left() + PADDING + ITEM_PADDING;
            let mut y = rect.top() + PADDING + 1.;
            let path_height = path.size().y;
            painter.galley(pos2(left, y), path, theme.foreground);
            painter.galley(pos2(left, y + path_height), facts, theme.dim());
            y = rect.top() + PADDING + header_height;
            let separator = |y: f32| {
                let stroke = Stroke::new(1., theme.surface(0.35));
                painter.hline(rect.x_range().shrink(PADDING), y, stroke);
            };
            separator(y - 5.);

            // Items.
            for (i, ((item, label), key)) in items.iter().zip(&key_labels).enumerate() {
                if item.starts_group() {
                    separator((y + GROUP_GAP / 2.).round());
                    y += GROUP_GAP;
                }
                let row = Rect::from_min_size(
                    pos2(rect.left() + PADDING, y),
                    vec2(width - 2. * PADDING, row_height),
                );
                y += row_height;
                let response = ui.interact(row, Id::unique(("links-item", i)), Sense::click());
                if response.clicked() {
                    chosen = Some(*item);
                }
                // A resting pointer does not fight with the arrow keys.
                if response.hovered() && ui.input(|input| input.pointer.delta() != Vec2::ZERO) {
                    *selected = i;
                }

                let (text_color, key_color) = if *selected == i {
                    paint_selected_row(&painter, row, theme.selection(), theme);
                    (accent, accent)
                } else {
                    (theme.foreground, theme.dim())
                };
                painter.text(
                    row.left_center() + vec2(ITEM_PADDING, 0.),
                    Align2::LEFT_CENTER,
                    label,
                    font.clone(),
                    text_color,
                );
                painter.text(
                    row.right_center() - vec2(ITEM_PADDING, 0.),
                    Align2::RIGHT_CENTER,
                    key,
                    small.clone(),
                    key_color,
                );
            }
            if let Some(footer) = footer {
                painter.galley(pos2(left, y + GROUP_GAP / 2.), footer, theme.dim());
            }
        });

    chosen
}

/// Background, border and shadow of what belongs to a link.
pub fn paint_frame(painter: &Painter, rect: Rect, theme: &Theme) {
    paint_panel(painter, rect, theme, theme.border());
}

/// Move the selection with the keyboard, returns the item chosen with it.
fn keyboard<T: Choice>(
    ctx: &egui::Context,
    items: &[(T, String)],
    selected: &mut usize,
) -> Option<T> {
    let count = items.len();
    *selected = (*selected).min(count.saturating_sub(1));

    let mut chosen = None;
    ctx.input(|input| {
        for event in &input.events {
            let egui::Event::Key { key, pressed: true, modifiers, .. } = event else { continue };
            let previous = (*selected + count - 1) % count;
            let next = (*selected + 1) % count;
            match key {
                Key::Tab if modifiers.shift_only() => *selected = previous,
                _ if !modifiers.is_none() => (),
                Key::ArrowUp => *selected = previous,
                Key::ArrowDown | Key::Tab => *selected = next,
                Key::Home => *selected = 0,
                Key::End => *selected = count - 1,
                Key::Enter => chosen = Some(items[*selected].0),
                key => {
                    let item = items.iter().find(|(item, _)| item.key() == *key);
                    chosen = item.map(|(item, _)| *item).or(chosen);
                },
            }
        }
    });
    chosen
}

/// Where a menu or card goes: below the link if it fits there, otherwise above, inside of the window.
pub fn place(first: Rect, last: Rect, size: Vec2, screen: Rect) -> Pos2 {
    let below = last.bottom() + MARGIN;
    let above = first.top() - MARGIN - size.y;
    let (x, y) = if below + size.y + MARGIN > screen.bottom() && above >= screen.top() {
        (first.left(), above)
    } else {
        (last.left(), below)
    };

    // Rather cut off the end than the header.
    pos2(
        x.min(screen.right() - MARGIN - size.x).max(screen.left() + MARGIN),
        y.min(screen.bottom() - MARGIN - size.y).max(screen.top()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(path: &str, kind: Kind) -> Target {
        Target { path: path.into(), kind }
    }

    fn file(executable: bool) -> Kind {
        Kind::File { size: 1, executable }
    }

    #[test]
    fn default_items() {
        let at = Some(Position { line: 3, column: None });
        let first = |path, kind, position, at_prompt| {
            Item::for_target(&target(path, kind), position, at_prompt)[0]
        };
        assert_eq!(first("/a", Kind::Directory, None, true), Item::ChangeDirectory);
        assert_eq!(first("/a", file(false), None, true), Item::Open);
        assert_eq!(first("/a", file(false), at, true), Item::Edit);
        assert_eq!(first("/a", file(true), None, true), Item::Edit);
        assert_eq!(first("/a.desktop", file(false), None, true), Item::Edit);
        assert_eq!(first("/a", Kind::Special, None, true), Item::CopyPath);

        for kind in [Kind::Directory, file(true), Kind::Special, Kind::BrokenLink] {
            let items = Item::for_target(&target("/a", kind), at, false);
            assert!(!items.is_empty() && items.iter().all(|item| !item.needs_prompt()));
        }
    }

    #[test]
    fn actions_quote_paths() {
        let editor = Editor::Command("vi".into());
        let target = target("/tmp/a'; $(x)", Kind::Directory);
        let paste = |item: Item| match item.action(&target, None, &editor, &Place::default()) {
            OverlayAction::Paste(text) => text,
            action => panic!("{action:?}"),
        };
        assert_eq!(paste(Item::ChangeDirectory), r"cd '/tmp/a'\''; $(x)'");
        assert_eq!(paste(Item::ListContents), r"ls -l '/tmp/a'\''; $(x)'");
        assert_eq!(paste(Item::InsertPath), r"'/tmp/a'\''; $(x)'");
        assert_eq!(paste(Item::Edit), r" vi '/tmp/a'\''; $(x)'");
        assert!(matches!(
            Item::Open.action(&target, None, &editor, &Place::default()),
            OverlayAction::Spawn { args, .. } if args == [target.path.clone()]
        ));
    }

    #[test]
    fn header_text() {
        assert_eq!(abbreviate_home("/home/me/x", Some("/home/me")), "~/x");
        assert_eq!(abbreviate_home("/home/me", Some("/home/me/")), "~");
        assert_eq!(abbreviate_home("/home/meow", Some("/home/me")), "/home/meow");
        assert_eq!(abbreviate_home("/x", Some("/")), "/x");

        assert_eq!(format_size(0), "0 bytes");
        assert_eq!(format_size(1), "1 byte");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(123456), "121 KiB");
        assert_eq!(format_size(5 << 40), "5.0 TiB");
    }

    #[test]
    fn placement() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400., 300.));
        let size = vec2(100., 80.);
        let at = |x, y| {
            let link = Rect::from_min_size(pos2(x, y), vec2(40., 10.));
            place(link, link, size, screen)
        };
        assert_eq!(at(50., 50.), pos2(50., 63.));
        assert_eq!(at(50., 250.), pos2(50., 167.));
        assert_eq!(at(380., 50.), pos2(297., 63.));
        assert_eq!(at(0., 50.), pos2(3., 63.));

        // Neither below nor above: keep the header visible.
        let link = Rect::from_min_size(pos2(50., 20.), vec2(40., 10.));
        assert_eq!(place(link, link, vec2(100., 290.), screen), pos2(50., 7.));
        assert_eq!(place(link, link, vec2(100., 400.), screen), pos2(50., 0.));
    }
}
