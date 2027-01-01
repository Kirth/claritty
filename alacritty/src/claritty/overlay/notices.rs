//! What happens to files from other machines, and the questions about them, see
//! [`remote`](crate::claritty::remote).
//!
//! Notices are at the bottom right, above the status bar. They never take the keyboard by themselves:
//! somebody typing a command must not answer a question they did not read. Their buttons can be clicked,
//! and their keys work after `Ctrl+Shift+A`, or a click on the notice, until the next click elsewhere or
//! Escape.

use std::time::Duration;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, Id, Key, Order, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};

use alacritty_terminal::term::Term;

use crate::claritty::overlay::blocks::Look;
use crate::claritty::overlay::links::format_size;
use crate::claritty::overlay::{FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker};
use crate::claritty::remote::diff::{LineKind, Lines};
use crate::claritty::remote::files::{Choice, Files, Notice, NoticeKind};
use crate::config::{Action, UiConfig};
use crate::event::EventProxy;

/// Most notices shown at the same time.
const MAX_SHOWN: usize = 3;

/// Widest notice, in cells.
const MAX_WIDTH: f32 = 76.;

const MARGIN: f32 = 6.;
const PADDING: egui::Vec2 = vec2(10., 6.);

/// A click this soon after a notice came up was meant for what was there before.
const SETTLED: Duration = Duration::from_millis(400);

pub struct NoticesLayer {
    files: Files,
    notices: Vec<Notice>,
    /// The notice that has the keyboard.
    focused: Option<u64>,
    /// How far a comparison is scrolled, in lines.
    scroll: f32,
}

/// Key, what it says there, and what it does.
type Button = (Key, &'static str, &'static str, Choice);

fn buttons(kind: &NoticeKind) -> Vec<Button> {
    let compare: Button = (Key::D, "D", "Compare", Choice::Diff);
    let beside: Button = (Key::S, "S", "Save next to it", Choice::Beside);
    match kind {
        NoticeKind::Confirm { .. } => vec![
            (Key::Enter, "Enter", "Upload", Choice::Confirm),
            compare,
            (Key::N, "N", "Not now", Choice::Decline),
        ],
        NoticeKind::Conflict { can_overwrite, .. } => {
            let mut buttons = vec![compare];
            if *can_overwrite {
                buttons.push((Key::O, "O", "Overwrite anyway", Choice::Overwrite));
            }
            buttons.push(beside);
            buttons
        },
        NoticeKind::InPlace { .. } => {
            vec![(Key::P, "P", "Write into it", Choice::InPlace), compare, beside]
        },
        NoticeKind::Failed { .. } => {
            vec![(Key::R, "R", "Try again", Choice::Retry), compare, beside]
        },
        NoticeKind::Pending { .. } => vec![(Key::R, "R", "Try now", Choice::Retry)],
        NoticeKind::Error { .. } => vec![(Key::X, "X", "Close", Choice::Dismiss)],
        NoticeKind::Transfer { .. } | NoticeKind::Uploading | NoticeKind::Done { .. } => vec![],
    }
}

fn text(notice: &Notice) -> String {
    let Notice { name, host, .. } = notice;
    match &notice.kind {
        NoticeKind::Transfer { done, total } if *total > 0 => {
            format!(
                "Fetching {name} from {host} · {} of {}",
                format_size(*done),
                format_size(*total)
            )
        },
        NoticeKind::Transfer { .. } => format!("Fetching {name} from {host}"),
        NoticeKind::Uploading => format!("Uploading {name} to {host}"),
        NoticeKind::Confirm { production, changes } => {
            format!("production · {production} — upload {name}? · {changes}")
        },
        NoticeKind::Conflict { reason, .. } => {
            format!("{name} on {host} was not uploaded — {reason} since you opened it")
        },
        NoticeKind::InPlace { reason } => format!(
            "{name} on {host} cannot be replaced — {reason}. It can be written into, which others may \
             see half done"
        ),
        NoticeKind::Failed { reason } => format!("{name} on {host} was not uploaded — {reason}"),
        NoticeKind::Pending { reason } => {
            format!("{name} on {host} is not uploaded yet — {reason}")
        },
        NoticeKind::Done { text } | NoticeKind::Error { text } => {
            format!("{name} · {host} — {text}")
        },
    }
}

impl NoticesLayer {
    pub fn new(files: Files) -> Self {
        Self { files, notices: Vec::new(), focused: None, scroll: 0. }
    }

    pub fn files(&self) -> &Files {
        &self.files
    }

    /// Give the keyboard to the first notice with a question, or take it away. Returns whether there
    /// is one.
    pub fn toggle_focus(&mut self) -> bool {
        self.focused = match self.focused {
            Some(_) => None,
            None => self.questions().next().map(|notice| notice.id),
        };
        self.focused.is_some()
    }

    /// Those with something to decide or close, the oldest first.
    fn questions(&self) -> impl Iterator<Item = &Notice> {
        self.notices.iter().filter(|notice| !buttons(&notice.kind).is_empty())
    }

    /// The notices to show: questions first, but not in another order than they came.
    fn shown(&self) -> Vec<Notice> {
        let is_first = |notice: &&Notice| notice.kind.is_question();
        let first = self.notices.iter().filter(is_first);
        let rest = self.notices.iter().filter(|notice| !is_first(notice));
        first.chain(rest).take(MAX_SHOWN).cloned().collect()
    }

    fn choose(&mut self, notice: &Notice, choice: Choice) {
        self.files.choose(notice, choice);
        if choice == Choice::Diff {
            self.scroll = 0.;
        } else {
            self.focused = None;
        }
    }

    /// Paint a notice that ends at some height, and return where it starts.
    fn notice(&mut self, ctx: &egui::Context, frame: &FrameInfo, notice: &Notice, y: f32) -> f32 {
        let look = Look::new(frame);
        let theme = &frame.theme;
        let cell = frame.cell_size();
        let is_focused = self.focused == Some(notice.id);
        let color = match &notice.kind {
            NoticeKind::Confirm { .. }
            | NoticeKind::Conflict { .. }
            | NoticeKind::InPlace { .. }
            | NoticeKind::Failed { .. }
            | NoticeKind::Error { .. } => theme.failure,
            NoticeKind::Pending { .. } => theme.yellow(),
            _ => theme.quiet_good(),
        };

        let right = look.right.min(frame.screen_rect().right() - MARGIN);
        let width = (MAX_WIDTH * cell.x).min(right - frame.screen_rect().left() - MARGIN);
        let max_width = width - 2. * PADDING.x;
        let format = TextFormat {
            font_id: look.font.clone(),
            color: theme.foreground,
            ..Default::default()
        };
        let mut job = LayoutJob::single_section(text(notice), format);
        job.wrap = TextWrapping { max_width, max_rows: 3, ..Default::default() };
        let text = ctx.fonts_mut(|fonts| fonts.layout_job(job));

        let buttons = buttons(&notice.kind);
        let row = if buttons.is_empty() { 0. } else { (cell.y * 1.2).round() };
        let height = text.size().y + row + 2. * PADDING.y;
        let rect = Rect::from_min_max(pos2(right - width, y - height), pos2(right, y));
        let mut chosen = None;
        egui::Area::new(Id::unique(("notices", notice.id)))
            .order(Order::Middle)
            .fixed_pos(rect.min)
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                let (_, response) = ui.allocate_exact_size(rect.size(), Sense::click());
                if response.clicked() && !buttons.is_empty() {
                    self.focused = Some(notice.id);
                }
                let painter = ui.painter();
                // Like the banner about commands in production.
                painter.rect_filled(rect, 3., theme.background);
                let stroke = Stroke::new(if is_focused { 2. } else { 1. }, color);
                painter.rect(rect, 3., color.gamma_multiply(0.25), stroke, StrokeKind::Inside);
                let bottom = rect.min.y + PADDING.y + text.size().y;
                painter.galley(rect.min + PADDING, text, theme.foreground);

                let mut x = rect.min.x + PADDING.x;
                for (key, key_name, label, choice) in &buttons {
                    let label = format!("{key_name} {label}");
                    let size =
                        label.chars().count() as f32 * cell.x * 0.85 + 2. * look.chip_padding;
                    let button = Rect::from_min_size(pos2(x, bottom + 3.), vec2(size, row - 3.));
                    let id = Id::unique(("notices-button", notice.id, *key_name));
                    let response = ui.interact(button, id, Sense::click());
                    let is_settled = notice.since.elapsed() >= SETTLED;
                    let is_pressed = is_focused
                        && ctx.input(|input| input.modifiers.is_none() && input.key_pressed(*key));
                    if is_settled && (response.clicked() || is_pressed) {
                        chosen = Some(*choice);
                    }
                    let fill = if response.hovered() { 0.5 } else { 0.25 };
                    let painter = ui.painter();
                    painter.rect_filled(button, CornerRadius::same(3), color.gamma_multiply(fill));
                    let color = if is_focused { theme.foreground } else { look.text };
                    let font = look.font.clone();
                    painter.text(button.center(), Align2::CENTER_CENTER, label, font, color);
                    x = button.max.x + look.chip_padding;
                }
                if !buttons.is_empty() && notice.kind.is_question() {
                    let hint =
                        if is_focused { "Esc to leave" } else { "Ctrl+Shift+A for the keys" };
                    let width = hint.chars().count() as f32 * cell.x * 0.85;
                    if x + width < rect.max.x - PADDING.x {
                        let at = pos2(rect.max.x - PADDING.x, bottom + 3. + (row - 3.) / 2.);
                        let font = look.font.clone();
                        ui.painter().text(at, Align2::RIGHT_CENTER, hint, font, theme.dim());
                    }
                }
            });
        if let Some(choice) = chosen {
            self.choose(notice, choice);
        }
        rect.min.y
    }

    /// Show the comparison of a notice above it.
    fn diff(&mut self, ctx: &egui::Context, frame: &FrameInfo, lines: &Lines, bottom: f32) {
        let look = Look::new(frame);
        let theme = &frame.theme;
        let screen = frame.screen_rect();
        let row = look.font.size * 1.3;
        let right = look.right.min(screen.right() - MARGIN);
        let width = (right - screen.left() - MARGIN).min(100. * frame.cell_size().x);
        let height = lines.len() as f32 * row + 2. * PADDING.y;
        let height = height.min(bottom - screen.top() - 2. * MARGIN).max(3. * row);
        let rect = Rect::from_min_size(pos2(right - width, bottom - height), vec2(width, height));

        let visible = ((height - 2. * PADDING.y) / row).floor().max(1.);
        let step = |input: &egui::InputState| {
            let pressed = |key| input.num_presses(key) as f32;
            pressed(Key::ArrowDown) - pressed(Key::ArrowUp)
                + (pressed(Key::PageDown) + pressed(Key::Space) - pressed(Key::PageUp)) * visible
        };
        let step = if self.focused.is_some() { ctx.input(step) } else { 0. };

        let show = |ui: &mut Ui| {
            let (background, _) = ui.allocate_exact_size(rect.size(), Sense::click());
            let painter = ui.painter();
            painter.rect_filled(background, 3., theme.background);
            let stroke = Stroke::new(1., theme.border());
            painter.rect(background, 3., theme.surface(0.04), stroke, StrokeKind::Inside);
            let inner = background.shrink2(PADDING);
            let builder = egui::UiBuilder::new().max_rect(inner);
            let mut inner = ui.new_child(builder);
            inner.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let mut area = ScrollArea::both().id_salt("notices-diff-lines").auto_shrink(false);
            if step != 0. {
                area = area.vertical_scroll_offset(((self.scroll + step) * row).max(0.));
            }
            let output = area.show_rows(&mut inner, row, lines.len(), |ui, range| {
                for (kind, line) in &lines[range] {
                    let color: Color32 = match kind {
                        LineKind::Header => theme.dim(),
                        LineKind::Same => look.text,
                        LineKind::Added => theme.readable(theme.green()),
                        LineKind::Removed => theme.readable(theme.red()),
                    };
                    let galley =
                        ui.painter().layout_no_wrap(line.clone(), look.font.clone(), color);
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(galley.size().x, row), Sense::hover());
                    ui.painter().galley(rect.min, galley, color);
                }
            });
            self.scroll = output.state.clamped_offset().y / row;
        };
        egui::Area::new(Id::unique("notices-diff"))
            .order(Order::Middle)
            .fixed_pos(rect.min)
            .constrain(false)
            .fade_in(false)
            .show(ctx, show);
    }
}

impl OverlayLayer for NoticesLayer {
    fn prepare(&mut self, _: &Term<EventProxy>, _: &FrameInfo) {
        self.notices = self.files.notices();
        if !self.questions().any(|notice| Some(notice.id) == self.focused) {
            self.focused = None;
        }
    }

    fn visible(&self) -> bool {
        !self.notices.is_empty()
    }

    fn wake_after(&self) -> Option<Duration> {
        self.files.next_change()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, _: &mut Vec<OverlayAction>) {
        let screen = frame.screen_rect();
        let bar = frame.status_bar.filter(|bar| bar.center().y > screen.center().y);
        let mut y = bar.map_or(screen.bottom(), |bar| bar.top()) - MARGIN;
        for notice in self.shown() {
            y = self.notice(ctx, frame, &notice, y) - MARGIN;
            if let Some(lines) = &notice.diff {
                self.diff(ctx, frame, lines, y);
                // Nothing fits above it.
                break;
            }
        }
    }

    fn close(&mut self) {
        self.focused = None;
    }

    fn toggle_action(&self) -> Option<Action> {
        Some(Action::ToggleRemoteNotice)
    }

    fn on_escape(&mut self, _: &mut Vec<OverlayAction>) -> bool {
        // The comparison first.
        let compared = self.notices.iter().find(|notice| notice.diff.is_some());
        if let Some(notice) = compared.filter(|notice| Some(notice.id) == self.focused) {
            self.files.choose(notice, Choice::Diff);
            return true;
        }
        self.focused.take().is_some()
    }

    fn captures_keyboard(&self) -> bool {
        self.focused.is_some()
    }

    fn on_grid_press(&mut self, _: &GridPress, _: &mut Vec<OverlayAction>) -> bool {
        self.focused = None;
        false
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.files.configure(config.remote_settings());
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        let waker = waker.clone();
        self.files.attach(std::sync::Arc::new(move || waker.wake()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique() {
        let reason = String::new;
        for kind in [
            NoticeKind::Confirm { production: reason(), changes: reason() },
            NoticeKind::Conflict { reason: reason(), can_overwrite: true },
            NoticeKind::InPlace { reason: reason() },
            NoticeKind::Failed { reason: reason() },
            NoticeKind::Pending { reason: reason() },
        ] {
            let buttons = buttons(&kind);
            assert!(kind.is_question() && !buttons.is_empty());
            for (index, (key, ..)) in buttons.iter().enumerate() {
                assert!(buttons[..index].iter().all(|(other, ..)| other != key), "{kind:?}");
            }
        }
        // What cannot be overwritten does not offer it.
        let kind = NoticeKind::Conflict { reason: reason(), can_overwrite: false };
        assert!(buttons(&kind).iter().all(|(.., choice)| *choice != Choice::Overwrite));
    }
}
