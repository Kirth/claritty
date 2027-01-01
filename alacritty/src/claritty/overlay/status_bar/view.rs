//! Drawing the bar.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Color32, CursorIcon, FontId, Galley, Id, Order, Painter, Pos2, Rect, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};

use crate::claritty::overlay::icons::Icon;
use crate::claritty::overlay::status_bar::model::{Bar, Click, Content, Model, Segment, Tone};
use crate::claritty::overlay::theme::mix;
use crate::claritty::overlay::{FrameInfo, Theme};

/// Size of text relative to the font of the terminal.
const TEXT_SIZE: f32 = 0.9;

/// Colors and sizes derived from the frame.
struct Look<'a> {
    theme: &'a Theme,
    font: FontId,
    key_font: FontId,
    /// Color of the host rule.
    host: Color32,
    /// Space beside the content of a segment.
    padding: f32,
    dot: f32,
    /// Height of the line an icon is in.
    icon: f32,
    dot_gap: f32,
    progress: egui::Vec2,
    key_padding: f32,
}

/// Something in the bar and where it goes.
enum Item {
    Text(Arc<Galley>),
    Key(Arc<Galley>),
    Dot,
    Icon(Icon),
    Progress(f32),
}

impl<'a> Look<'a> {
    fn new(theme: &'a Theme, host: Option<Color32>) -> Self {
        let mut font = theme.monospace.clone();
        font.size *= TEXT_SIZE;
        let size = font.size;
        let mut key_font = font.clone();
        key_font.size *= 0.85;
        Self {
            theme,
            font,
            key_font,
            host: host.unwrap_or(theme.red()),
            padding: (size * 0.8).round(),
            dot: size * 0.55,
            icon: (size * 1.2).round(),
            dot_gap: size * 0.45,
            progress: vec2(size * 5., (size * 0.4).round()),
            key_padding: size * 0.35,
        }
    }

    fn color(&self, tone: Tone) -> Color32 {
        let theme = self.theme;
        match tone {
            Tone::Normal => theme.foreground,
            Tone::Dim => theme.dim(),
            Tone::Separator => theme.surface(0.6),
            Tone::Accent => theme.accent,
            Tone::Running => theme.readable(theme.running),
            Tone::Directory => theme.secondary,
            Tone::Good => theme.readable(theme.green()),
            Tone::Bad => theme.failure,
            Tone::Warning => theme.readable(theme.yellow()),
            Tone::Host => theme.readable(self.host),
        }
    }

    /// Color behind a segment.
    fn fill(&self, tone: Tone) -> Color32 {
        match tone {
            Tone::Host => self.host.gamma_multiply(0.22),
            tone => self.color(tone).gamma_multiply(0.13),
        }
    }

    fn text(&self, painter: &Painter, text: &str, font: &FontId, max_width: f32) -> Arc<Galley> {
        let format = TextFormat::simple(font.clone(), Color32::PLACEHOLDER);
        let mut job = LayoutJob::single_section(text.to_owned(), format);
        job.wrap =
            TextWrapping { max_width, max_rows: 1, break_anywhere: true, ..Default::default() };
        painter.layout_job(job)
    }

    /// Width something needs, and how much wider it would like to be.
    fn width(&self, painter: &Painter, content: &Content) -> (f32, f32) {
        let text = |text: &str, font| self.text(painter, text, font, f32::INFINITY).size().x;
        match content {
            Content::Text(content) => (text(content, &self.font), 0.),
            Content::Elastic(content, min) => {
                let full = text(content, &self.font);
                let mut short: String = content.chars().take(*min).collect();
                short.push('…');
                let short = text(&short, &self.font).min(full);
                (short, full - short)
            },
            Content::Key(key) => {
                (text(key, &self.key_font) + 2. * self.key_padding + self.dot_gap, 0.)
            },
            Content::Dot => (self.dot + self.dot_gap, 0.),
            Content::Icon(icon) => (icon.size(self.icon).x + self.dot_gap, 0.),
            Content::Progress(_) => (self.progress.x, 0.),
        }
    }

    fn segment_width(&self, painter: &Painter, segment: &Segment) -> f32 {
        let widths = segment.pieces.iter().map(|piece| self.width(painter, &piece.content).0);
        (widths.sum::<f32>() + 2. * self.padding).ceil()
    }

    fn bar_width(&self, painter: &Painter, bar: &Bar) -> f32 {
        bar.segments().map(|segment| self.segment_width(painter, segment)).sum()
    }

    fn draw(&self, painter: &Painter, item: Item, rect: Rect, color: Color32) {
        let y = rect.center().y;
        match item {
            Item::Text(galley) => {
                painter.galley(pos2(rect.min.x, y - galley.size().y / 2.), galley, color);
            },
            Item::Key(galley) => {
                let size = galley.size() + 2. * vec2(self.key_padding, 1.);
                let key = Rect::from_min_size(pos2(rect.min.x, y - size.y / 2.), size);
                let border = Stroke::new(1., self.theme.border());
                painter.rect(key, 3., self.theme.background, border, StrokeKind::Inside);
                painter.galley(key.min + vec2(self.key_padding, 1.), galley, color);
            },
            Item::Dot => {
                let radius = self.dot / 2.;
                painter.circle_filled(pos2(rect.min.x + radius, y), radius, color);
            },
            Item::Icon(icon) => {
                let size = icon.size(self.icon);
                let corner = pos2(rect.min.x, y - size.y / 2.);
                icon.paint(painter, Rect::from_min_size(corner, size), color);
            },
            Item::Progress(progress) => {
                let track = Rect::from_center_size(rect.center(), self.progress);
                painter.rect_filled(track, track.height() / 2., self.theme.surface(0.3));
                let done = track.with_max_x(track.min.x + track.width() * progress);
                painter.rect_filled(done, track.height() / 2., color);
            },
        }
    }
}

/// Draw the bar. Returns what was clicked, whether that was with the right button, and where it is.
pub fn show(
    ctx: &egui::Context,
    frame: &FrameInfo,
    area: Rect,
    is_top: bool,
    model: &Model,
    host: Option<Color32>,
) -> Option<(Click, bool, Rect)> {
    let look = Look::new(&frame.theme, host);
    let mut used = None;
    egui::Area::new(Id::unique("status-bar"))
        .order(Order::Middle)
        .fixed_pos(area.min)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            // Takes the pointer, so that nothing here gets to the application in the terminal.
            ui.allocate_rect(area, Sense::empty());
            let painter = ui.painter().with_clip_rect(area);

            let is_production = model.production.is_some();
            if is_production {
                // Opaque, so that an image behind the terminal does not change the color.
                let theme = &frame.theme;
                painter.rect_filled(area, 0., mix(theme.surface(0.), theme.red(), 0.22));
            }

            let bar = model.fit(|bar| look.bar_width(&painter, bar) <= area.width());
            // Negative if even the narrowest one is too wide.
            let mut spare = area.width() - look.bar_width(&painter, &bar);

            let border = Stroke::new(1., frame.theme.border());
            let separator = area.y_range().shrink((area.height() * 0.25).round());
            let widths = bar.right.iter().map(|segment| look.segment_width(&painter, segment));
            let right_start = area.max.x - widths.sum::<f32>();
            let mut x = area.min.x;
            for (index, segment) in bar.left.iter().enumerate() {
                if index > 0 {
                    painter.vline(x - 0.5, separator, border);
                }
                let right = show_segment(ui, &painter, &look, area, segment, x, &mut spare);
                used = used.take().or(right.1);
                x = right.0;
            }
            let mut x = right_start.max(x);
            for (index, segment) in bar.right.iter().enumerate() {
                if index > 0 {
                    painter.vline(x + 0.5, separator, border);
                }
                let right = show_segment(ui, &painter, &look, area, segment, x, &mut 0.);
                used = used.take().or(right.1);
                x = right.0;
            }

            let y = if is_top { area.max.y - 0.5 } else { area.min.y + 0.5 };
            let edge = if is_production { Stroke::new(1., frame.theme.red()) } else { border };
            painter.hline(area.x_range(), y, edge);
        });
    used
}

/// Draw a segment at `x`, returning its right end and what was clicked.
fn show_segment(
    ui: &Ui,
    painter: &Painter,
    look: &Look<'_>,
    area: Rect,
    segment: &Segment,
    x: f32,
    spare: &mut f32,
) -> (f32, Option<(Click, bool, Rect)>) {
    // Elastic text takes what it can get.
    let mut widths = Vec::with_capacity(segment.pieces.len());
    let mut extra = 0.;
    for piece in &segment.pieces {
        let (width, more) = look.width(painter, &piece.content);
        let least = if matches!(piece.content, Content::Elastic(..)) { -width } else { 0. };
        let more = more.min(*spare).max(least);
        *spare -= more;
        extra += more;
        widths.push(width + more);
    }
    let right = x + (look.segment_width(painter, segment) + extra).ceil();
    // Rounding must not push the last one out.
    if *spare > 0. {
        *spare = (*spare - 1.).max(0.);
    }

    if let Some(tone) = segment.fill {
        let rect = area.with_min_x(x).with_max_x(right);
        painter.rect_filled(rect, 0., look.fill(tone));
    }

    let mut used = None;
    let mut x = x + look.padding;
    let mut start = 0;
    while start < segment.pieces.len() {
        // Neighbors that do the same are one button.
        let click = &segment.pieces[start].click;
        let same = |piece: &&_| {
            let piece: &super::model::Piece = piece;
            click.is_some() && piece.click == *click
        };
        let count = segment.pieces[start..].iter().take_while(same).count().max(1);
        let pieces = start..start + count;
        start = pieces.end;

        let width: f32 = widths[pieces.clone()].iter().sum();
        let rect = area.with_min_x(x).with_max_x(x + width);
        let mut hovered = false;
        if let Some(click) = click {
            // Not focusable, the keyboard stays with the terminal.
            let response = ui
                .interact(rect, Id::unique(("status-bar", click)), Sense::CLICK)
                .on_hover_cursor(CursorIcon::PointingHand);
            hovered = response.hovered();
            if response.clicked() || response.secondary_clicked() {
                used = Some((click.clone(), response.secondary_clicked(), rect));
            }
        }

        for (piece, width) in segment.pieces[pieces.clone()].iter().zip(&widths[pieces]) {
            let rect = area.with_min_x(x).with_max_x(x + width);
            let color = look.color(piece.tone);
            let item = match &piece.content {
                Content::Text(text) => {
                    Item::Text(look.text(painter, text, &look.font, f32::INFINITY))
                },
                // Half a pixel more, so that text of just that width is not shortened.
                Content::Elastic(text, _) => {
                    Item::Text(look.text(painter, text, &look.font, width + 0.5))
                },
                Content::Key(key) => {
                    Item::Key(look.text(painter, key, &look.key_font, f32::INFINITY))
                },
                Content::Dot => Item::Dot,
                Content::Icon(icon) => Item::Icon(*icon),
                Content::Progress(progress) => Item::Progress(*progress),
            };
            if hovered && let Item::Text(galley) = &item {
                underline(painter, rect.min.x, rect.center().y, galley, color);
            }
            look.draw(painter, item, rect, color);
            x += width;
        }
    }
    (right, used)
}

fn underline(painter: &Painter, x: f32, center: f32, galley: &Galley, color: Color32) {
    let from: Pos2 = pos2(x, center + galley.size().y / 2. - 1.);
    painter.hline(from.x..=from.x + galley.size().x, from.y, Stroke::new(1., color));
}
