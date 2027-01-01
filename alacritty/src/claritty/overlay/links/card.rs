//! Card with facts about a link, shown while the pointer rests on it.
//!
//! It is only painted, not an egui area: the pointer and the keyboard go through it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, Id, LayerId, Order, Rect, Stroke, pos2, vec2};

use crate::claritty::history_cli::local_time_parts;
use crate::claritty::overlay::FrameInfo;
use crate::claritty::overlay::links::details::{Details, FileKind};
use crate::claritty::overlay::links::entity::{Position, is_deceptive};
use crate::claritty::overlay::links::helpers::{ListedSize, Listing};
use crate::claritty::overlay::links::menu::{self, abbreviate_home, format_entries, format_size};

/// Space between the border and the text.
const PADDING: egui::Vec2 = vec2(14., 7.);

/// Space above and below the line under the title.
const SEPARATOR: f32 = 5.;

/// Widest text, in cells of the small font.
const MAX_WIDTH: f32 = 64.;

/// Most lines a path is wrapped to.
const MAX_PATH_ROWS: usize = 3;

/// What the card says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// Path with the home directory abbreviated.
    pub path: String,
    pub facts: String,
    pub rows: Vec<(&'static str, String)>,
    /// Something that stands out, below the title.
    pub notice: Option<String>,
}

impl Card {
    pub fn new(path: &str, details: &Details, home: Option<&str>, now: SystemTime) -> Self {
        let kind = match details.kind {
            FileKind::Directory => "directory",
            FileKind::File => "file",
            FileKind::Executable => "executable",
            FileKind::Socket => "socket",
            FileKind::Pipe => "named pipe",
            FileKind::BlockDevice => "block device",
            FileKind::CharacterDevice => "character device",
            FileKind::Unknown => "special file",
            FileKind::BrokenLink => "broken symlink",
        };
        let mut facts = match details.link {
            Some(_) if details.kind != FileKind::BrokenLink => format!("symlink to {kind}"),
            _ => kind.to_owned(),
        };
        let count = details.size.map(format_size).or(details.entries.map(format_entries));
        if let Some(count) = count {
            facts += &format!(" · {count}");
        }

        let mut rows = Vec::new();
        if let Some(link) = &details.link {
            let target = printable(&link.to_string_lossy());
            let missing = details.kind == FileKind::BrokenLink;
            rows.push(("target", if missing { target + " · missing" } else { target }));
        }
        if let Some(modified) = details.modified {
            rows.push(("modified", format_modified(modified, now)));
        }
        let mode = details.mode.map(format_mode);
        let owner = details.owner.as_ref().map(|(user, group)| format!("{user}:{group}"));
        let access: Vec<_> = mode.into_iter().chain(owner).collect();
        if !access.is_empty() {
            rows.push(("access", printable(&access.join(" · "))));
        }

        Self { path: abbreviate_home(path, home), facts, rows, notice: None }
    }

    /// For a path on another machine that nobody looked at: what the output says about it.
    pub fn listed(path: &str, listing: Option<&Listing>, home: Option<&str>) -> Self {
        let path = abbreviate_home(path, home);
        let Some(listing) = listing else {
            return Self { path, facts: "not verified".into(), rows: Vec::new(), notice: None };
        };

        let is_executable = listing.mode.chars().skip(1).any(|c| "xst".contains(c));
        let mut facts = match listing.mode.chars().next() {
            Some('d') => "directory",
            Some('-') if is_executable => "executable",
            Some('-') => "file",
            Some('l') => "symlink",
            Some('s') => "socket",
            Some('p') => "named pipe",
            Some('b') => "block device",
            Some('c') => "character device",
            _ => "special file",
        }
        .to_owned();
        let size = match &listing.size {
            // Those of directories and links say nothing about what is in there.
            _ if listing.mode.starts_with(['d', 'l']) => None,
            ListedSize::Bytes(size) => Some(format_size(*size)),
            ListedSize::Text(size) => Some(printable(size)),
            ListedSize::None => None,
        };
        if let Some(size) = size {
            facts += &format!(" · {size}");
        }
        if listing.links != "1" && !listing.mode.starts_with('d') {
            facts += &format!(" · {} links", printable(&listing.links));
        }

        let mut rows = Vec::new();
        if let Some(target) = &listing.target {
            rows.push(("target", printable(target)));
        }
        rows.push(("modified", printable(&listing.modified)));
        let mode = listing.mode.chars().skip(1).collect();
        let owner = [&listing.owner, &listing.group].into_iter().flatten().cloned();
        let owner = owner.collect::<Vec<_>>().join(":");
        let access: Vec<String> = [mode, owner].into_iter().filter(|s| !s.is_empty()).collect();
        rows.push(("access", printable(&access.join(" · "))));
        Self { path, facts, rows, notice: None }
    }

    /// Add the machine the path is on, and what is known about access to its files.
    pub fn on_host(mut self, host: String, access: Option<String>) -> Self {
        self.rows.insert(0, ("host", host));
        if let Some(access) = access {
            self.rows.push(("files", printable(&access)));
        }
        self
    }

    /// Add what the output says besides the path.
    pub fn with_context(
        mut self,
        position: Option<Position>,
        status: Option<&'static str>,
    ) -> Self {
        if let Some(Position { line, .. }) = position {
            self.facts += &format!(" · line {line}");
        }
        if let Some(status) = status {
            self.rows.insert(0, ("status", status.into()));
        }
        self
    }

    /// Draw the card beside a link, `first` and `last` being the parts of it on its first and
    /// last row.
    pub fn show(self, ctx: &egui::Context, frame: &FrameInfo, (first, last): (Rect, Rect)) {
        let theme = &frame.theme;
        let mut font = theme.monospace.clone();
        font.size *= menu::SMALL;
        let screen = frame.screen_rect();
        let cell = frame.cell_size().x * menu::SMALL;
        let max_width = (MAX_WIDTH * cell).min(screen.width() - 2. * (PADDING.x + menu::MARGIN));

        let layout = |text: String, color: Color32, max_width: f32, max_rows: usize| {
            let format = TextFormat { font_id: font.clone(), color, ..Default::default() };
            let mut job = LayoutJob::single_section(text, format);
            job.wrap =
                TextWrapping { max_width, max_rows, break_anywhere: true, ..Default::default() };
            ctx.fonts_mut(|fonts| fonts.layout_job(job))
        };

        let path = layout(self.path, theme.foreground, max_width, MAX_PATH_ROWS);
        let facts = layout(self.facts, theme.dim(), max_width, 1);
        let amber = theme.readable(theme.yellow());
        let notice = self.notice.map(|notice| layout(notice, amber, max_width, 2));
        let label_chars = self.rows.iter().map(|(label, _)| label.len()).max().unwrap_or_default();
        let indent = (label_chars + 2) as f32 * cell;
        let rows: Vec<_> = self
            .rows
            .into_iter()
            .map(|(label, value)| {
                let label = layout(label.into(), theme.dim(), max_width, 1);
                (label, layout(value, theme.foreground, (max_width - indent).max(cell), 1))
            })
            .collect();

        let width = rows.iter().map(|(_, value)| indent + value.size().x).fold(0., f32::max);
        let titles: Vec<_> = [path, facts].into_iter().chain(notice).collect();
        let width = titles.iter().map(|title| title.size().x).fold(width, f32::max);
        let mut height = titles.iter().map(|title| title.size().y).sum::<f32>();
        if !rows.is_empty() {
            height += 2. * SEPARATOR + rows.iter().map(|(_, value)| value.size().y).sum::<f32>();
        }
        let size = (vec2(width, height) + 2. * PADDING).ceil();
        let rect = Rect::from_min_size(menu::place(first, last, size, screen), size);

        let layer = LayerId::new(Order::Tooltip, Id::unique("links-card"));
        let painter = ctx.layer_painter(layer).with_clip_rect(screen);
        menu::paint_frame(&painter, rect, theme);

        let left = rect.left() + PADDING.x;
        let mut y = rect.top() + PADDING.y;
        for galley in titles {
            let height = galley.size().y;
            painter.galley(pos2(left, y), galley, theme.foreground);
            y += height;
        }
        if !rows.is_empty() {
            y += SEPARATOR;
            let stroke = Stroke::new(1., theme.surface(0.35));
            painter.hline(rect.x_range().shrink(6.), y.round(), stroke);
            y += SEPARATOR;
        }
        for (label, value) in rows {
            let height = value.size().y;
            painter.galley(pos2(left, y), label, theme.foreground);
            painter.galley(pos2(left + indent, y), value, theme.foreground);
            y += height;
        }
    }
}

/// Text that shows as what it is: the target of a link can be anything.
fn printable(text: &str) -> String {
    text.chars().map(|c| if is_deceptive(c) { '\u{fffd}' } else { c }).collect()
}

/// Permission bits like `ls` shows them.
fn format_mode(mode: u32) -> String {
    let mut text = String::with_capacity(9);
    for (shift, special, letter) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = mode >> shift;
        text.push(if bits & 4 != 0 { 'r' } else { '-' });
        text.push(if bits & 2 != 0 { 'w' } else { '-' });
        text.push(match (bits & 1 != 0, mode & special != 0) {
            (true, true) => letter,
            (false, true) => letter.to_ascii_uppercase(),
            (true, false) => 'x',
            (false, false) => '-',
        });
    }
    text
}

fn format_modified(modified: SystemTime, now: SystemTime) -> String {
    let seconds = match modified.duration_since(UNIX_EPOCH) {
        Ok(since) => since.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    };
    let (year, month, day, hour, minute) = local_time_parts(seconds);
    let absolute = format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}");
    match now.duration_since(modified) {
        Ok(age) => format!("{absolute} · {}", format_age(age)),
        Err(_) => format!("{absolute} · in the future"),
    }
}

pub fn format_age(age: Duration) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;

    let seconds = age.as_secs();
    let (count, unit) = match seconds {
        _ if seconds < MINUTE => return "just now".into(),
        _ if seconds < HOUR => (seconds / MINUTE, "minute"),
        _ if seconds < DAY => (seconds / HOUR, "hour"),
        // Months and years of average length.
        _ if seconds < 60 * DAY => (seconds / DAY, "day"),
        _ if seconds < 730 * DAY => (seconds * 100 / (3044 * DAY), "month"),
        _ => (seconds * 100 / (36525 * DAY), "year"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::claritty::overlay::links::resolve::EntryCount;

    fn details(kind: FileKind) -> Details {
        Details {
            kind,
            size: None,
            entries: None,
            modified: None,
            mode: None,
            owner: None,
            link: None,
        }
    }

    #[test]
    fn contents() {
        let now = SystemTime::now();
        let card = |details: &Details| Card::new("/home/me/x", details, Some("/home/me"), now);

        let mut file = details(FileKind::File);
        file.size = Some(1536);
        file.mode = Some(0o644);
        file.owner = Some(("me".into(), "users".into()));
        file.modified = Some(now - Duration::from_secs(7200));
        let shown = card(&file);
        assert_eq!((shown.path.as_str(), shown.facts.as_str()), ("~/x", "file · 1.5 KiB"));
        let labels: Vec<_> = shown.rows.iter().map(|(label, _)| *label).collect();
        assert_eq!(labels, ["modified", "access"]);
        assert!(shown.rows[0].1.ends_with(" · 2 hours ago"));
        assert_eq!(shown.rows[1].1, "rw-r--r-- · me:users");

        let shown = shown.with_context(Some(Position { line: 7, column: Some(2) }), Some("new"));
        assert_eq!(shown.facts, "file · 1.5 KiB · line 7");
        assert_eq!(shown.rows[0], ("status", "new".into()));

        let mut directory = details(FileKind::Directory);
        directory.entries = Some(EntryCount { count: 1000, more: true });
        assert_eq!(card(&directory).facts, "directory · over 1000 entries");
        directory.link = Some("else\x1bwhere".into());
        let shown = card(&directory);
        assert_eq!(shown.facts, "symlink to directory · over 1000 entries");
        assert_eq!(shown.rows, [("target", "else\u{fffd}where".into())]);

        let mut broken = details(FileKind::BrokenLink);
        broken.link = Some("gone".into());
        let shown = card(&broken);
        assert_eq!(shown.facts, "broken symlink");
        assert_eq!(shown.rows, [("target", "gone · missing".into())]);
    }

    #[test]
    fn listed_contents() {
        let mut listing = Listing {
            mode: "-rw-r--r--".into(),
            links: "2".into(),
            owner: Some("me".into()),
            group: Some("users".into()),
            size: ListedSize::Bytes(1536),
            modified: "Jan 2 03:04".into(),
            target: None,
        };
        let card = |listing: &Listing| Card::listed("/home/me/x", Some(listing), Some("/home/me"));
        let shown = card(&listing).on_host("me@jump-1".into(), Some("not verified".into()));
        assert_eq!(
            (shown.path.as_str(), shown.facts.as_str()),
            ("~/x", "file · 1.5 KiB · 2 links")
        );
        assert_eq!(
            shown.rows,
            [
                ("host", "me@jump-1".into()),
                ("modified", "Jan 2 03:04".into()),
                ("access", "rw-r--r-- · me:users".into()),
                ("files", "not verified".into()),
            ]
        );

        listing.mode = "lrwxrwxrwx".into();
        (listing.links, listing.owner, listing.group) = ("1".into(), None, None);
        listing.target = Some("a\u{202e}b".into());
        let shown = card(&listing);
        assert_eq!(shown.facts, "symlink");
        assert_eq!(shown.rows[0], ("target", "a\u{fffd}b".into()));
        assert_eq!(shown.rows[2], ("access", "rwxrwxrwx".into()));
        assert_eq!(Card::listed("/x", None, None).facts, "not verified");
    }

    #[test]
    fn modes() {
        assert_eq!(format_mode(0o755), "rwxr-xr-x");
        assert_eq!(format_mode(0o640), "rw-r-----");
        assert_eq!(format_mode(0o4755), "rwsr-xr-x");
        assert_eq!(format_mode(0o2644), "rw-r-Sr--");
        assert_eq!(format_mode(0o1777), "rwxrwxrwt");
        assert_eq!(format_mode(0o1776), "rwxrwxrwT");
    }

    #[test]
    fn ages() {
        const DAY: u64 = 86_400;
        let age = |seconds| format_age(Duration::from_secs(seconds));
        assert_eq!(age(59), "just now");
        assert_eq!(age(60), "1 minute ago");
        assert_eq!(age(7199), "1 hour ago");
        assert_eq!(age(DAY), "1 day ago");
        assert_eq!(age(59 * DAY), "59 days ago");
        assert_eq!(age(61 * DAY), "2 months ago");
        assert_eq!(age(355 * DAY), "11 months ago");
        assert_eq!(age(731 * DAY), "2 years ago");

        let now = SystemTime::now();
        assert!(format_modified(now + Duration::from_secs(99), now).ends_with("in the future"));
        // Before 1970.
        format_modified(UNIX_EPOCH - Duration::from_secs(99), now);
    }
}
