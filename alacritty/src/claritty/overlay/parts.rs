//! Parts that lists and panels over the terminal have in common.

use std::sync::Arc;
use std::time::Duration;

use egui::epaint::Shadow;
use egui::text::{CCursor, LayoutJob, TextFormat, TextWrapping};
use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Painter, Rect, Sense, Stroke,
    StrokeKind, TextBuffer, TextEdit, Ui, UiBuilder, Vec2, pos2, vec2,
};

use crate::claritty::overlay::Theme;
use crate::claritty::overlay::theme::mix;

/// Size of chips and hints relative to the terminal font.
const SMALL_FONT: f32 = 0.86;

/// Size of the text field relative to the terminal font.
const QUERY_FONT: f32 = 1.15;

/// How long the cursor of the text field shows, and how long it does not, in seconds.
const CURSOR_BLINK: f64 = 0.5;

/// Background, border and shadow of a panel.
pub fn paint_panel(painter: &Painter, rect: Rect, theme: &Theme, border: Color32) {
    let radius = CornerRadius::same((theme.monospace.size * 0.45).round() as u8);
    let shadow =
        Shadow { offset: [0, 5], blur: 14, spread: 0, color: Color32::from_black_alpha(110) };
    painter.add(shadow.as_shape(rect, radius));
    painter.rect(rect, radius, theme.surface(0.05), Stroke::new(1., border), StrokeKind::Inside);
}

/// Background of the selected one of several rows, with a bar at its left end.
pub fn paint_selected_row(painter: &Painter, row: Rect, color: Color32, theme: &Theme) {
    let scale = painter.pixels_per_point();
    let bar_width = ((row.height() * 0.14 * scale).round() / scale).max(2. / scale);
    let radius = (row.height() * 0.17).round() as u8;
    let body = row.with_min_x(row.left() + bar_width / 2.);
    painter.rect_filled(body, CornerRadius { nw: 0, sw: 0, ne: radius, se: radius }, color);
    let bar = Rect::from_min_size(pos2(row.left(), row.top()), vec2(bar_width, row.height()));
    painter.rect_filled(bar, bar_width / 2., theme.accent);
}

/// Set the unit of a duration apart from the number, like `1.2 s`. Those with more than one unit
/// stay as they are.
pub fn spaced(mut duration: String) -> String {
    let is_number = |c: char| c.is_ascii_digit() || c == '.';
    if let Some(unit) = duration.find(|c| !is_number(c)).filter(|index| *index > 0)
        && !duration[unit..].contains(is_number)
    {
        duration.insert(unit, ' ');
    }
    duration
}

/// Sizes that follow from the font.
pub struct Metrics {
    pub font: FontId,
    pub bold: FontId,
    pub small: FontId,
    /// The one of the text field.
    pub query: FontId,
    /// Width of a character.
    pub char: f32,
    pub small_char: f32,
    /// Height of a row in the list.
    pub row: f32,
    /// Height of a row of output.
    pub line: f32,
    pub small_line: f32,
    pub query_line: f32,
    /// Space beside the text in the panel.
    pub pad: f32,
    /// Space beside the rows of the list, which reach further than their text.
    pub inset: f32,
}

impl Metrics {
    pub fn new(ctx: &egui::Context, theme: &Theme) -> Self {
        let font = theme.monospace.clone();
        let small = FontId::new(font.size * SMALL_FONT, font.family.clone());
        let query = FontId::new(font.size * QUERY_FONT, font.family.clone());
        let bold = theme.bold(ctx);
        ctx.fonts_mut(|fonts| {
            let line = fonts.row_height(&font).ceil();
            Self {
                char: fonts.glyph_width(&font, 'M').max(1.),
                small_char: fonts.glyph_width(&small, 'M').max(1.),
                row: (line * 1.3).round(),
                line,
                small_line: fonts.row_height(&small).ceil(),
                query_line: fonts.row_height(&query).ceil(),
                pad: (line * 0.9).round(),
                inset: (line * 0.35).round(),
                font,
                bold,
                small,
                query,
            }
        })
    }

    /// Height of a row in the explanation of the syntax.
    pub fn help_line(&self) -> f32 {
        (self.small_line * 1.25).round()
    }
}

/// Radius of the corners of the panel.
pub fn panel_radius(metrics: &Metrics) -> u8 {
    (metrics.line * 0.45).round() as u8
}

/// Text on one line, cut to `width`.
pub fn elided(ui: &Ui, text: &str, font: &FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font.clone(), color);
    job.wrap = TextWrapping::truncate_at_width(width.max(1.));
    ui.painter().layout_job(job)
}

/// How the text of a field is laid out.
pub type Layouter<'a> = dyn FnMut(&Ui, &dyn TextBuffer, f32) -> Arc<Galley> + 'a;

/// A text field that always has the focus, with a cursor like the one of the terminal.
///
/// `cursor` is the byte it is at, and when it last moved.
#[allow(clippy::too_many_arguments)]
pub fn text_field(
    ui: &mut Ui,
    metrics: &Metrics,
    theme: &Theme,
    field: Rect,
    id: Id,
    text: &mut String,
    (last_cursor, moved): (&mut usize, &mut f64),
    layouter: &mut Layouter<'_>,
) {
    let mut focused = false;
    let output = ui.scope_builder(UiBuilder::new().max_rect(field), |ui| {
        // A block is drawn instead.
        ui.visuals_mut().text_cursor.stroke = Stroke::NONE;
        ui.visuals_mut().text_cursor.blink = false;
        let output = TextEdit::singleline(text)
            .id(id)
            .font(metrics.query.clone())
            .text_color(theme.foreground)
            .layouter(layouter)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            // Keeps Tab from moving the focus.
            .lock_focus(true)
            .desired_width(field.width())
            .show(ui);
        if output.response.has_focus() {
            focused = true;
        } else {
            output.response.request_focus();
        }
        output
    });
    let output = output.inner;

    let primary = output.cursor_range.map(|range| range.primary);
    let cursor = primary.map_or(usize::MAX, |cursor| cursor.index.0);
    let cursor = text.char_indices().nth(cursor).map_or(text.len(), |(index, _)| index);
    let now = ui.input(|input| input.time);
    if *last_cursor != cursor || output.response.changed() {
        *moved = now;
    }
    *last_cursor = cursor;

    // On for as long as off, starting over when it moves.
    let phase = ((now - *moved).max(0.) / CURSOR_BLINK) as u64;
    if theme.cursor_blinks && focused {
        let next = *moved + (phase + 1) as f64 * CURSOR_BLINK - now;
        ui.ctx().request_repaint_after(Duration::from_secs_f64(next.max(0.01)));
    }
    if !theme.cursor_blinks || phase.is_multiple_of(2) {
        let at = primary.unwrap_or(CCursor::new(text.chars().count()));
        let at = output.galley.pos_from_cursor(at).translate(output.galley_pos.to_vec2());
        let under = text[cursor..].chars().next().filter(|c| !c.is_whitespace());
        let under = under.map(|c| {
            ui.painter().layout_no_wrap(c.into(), metrics.query.clone(), theme.background)
        });
        let plain = metrics.char * QUERY_FONT;
        let width = under.as_ref().map_or(plain, |galley| galley.size().x.max(plain));
        let block = Rect::from_min_size(
            pos2(at.left(), field.center().y - metrics.query_line / 2.),
            vec2(width, metrics.query_line),
        );
        ui.painter().rect_filled(block, 0., theme.cursor);
        if let Some(under) = under {
            ui.painter().galley(pos2(at.left(), at.top()), under, theme.background);
        }
    }
}

/// Boxes with text, side by side and wrapped into lines.
pub struct Flow {
    galleys: Vec<Arc<Galley>>,
    /// Boxes relative to the section.
    pub rects: Vec<Rect>,
    /// Height of the section.
    pub height: f32,
}

impl Flow {
    pub fn new(
        galleys: Vec<Arc<Galley>>,
        padding: Vec2,
        metrics: &Metrics,
        width: f32,
        gap: f32,
    ) -> Self {
        let margin = (metrics.line * 0.45).round();
        let line_gap = (metrics.small_line * 0.35).round();
        let line = metrics.small_line + 2. * padding.y;
        let (mut x, mut y) = (metrics.pad, margin);
        let mut rects = Vec::with_capacity(galleys.len());
        for galley in &galleys {
            let size = vec2(galley.size().x + 2. * padding.x, line);
            if x > metrics.pad && x + size.x > width - metrics.pad {
                x = metrics.pad;
                y += line + line_gap;
            }
            rects.push(Rect::from_min_size(pos2(x, y), size));
            x += size.x + gap;
        }
        let height = if galleys.is_empty() { 0. } else { y + line + margin };
        Self { galleys, rects, height }
    }

    pub fn width(&self) -> f32 {
        self.rects.iter().fold(0., |width: f32, rect| width.max(rect.right()))
    }

    pub fn items(&self, section: Rect) -> impl Iterator<Item = (Rect, &Arc<Galley>)> {
        let offset = section.min.to_vec2();
        self.rects.iter().map(move |rect| rect.translate(offset)).zip(&self.galleys)
    }
}

/// Place hints, each a key and what it does.
pub fn lay_out_hints(
    ui: &Ui,
    metrics: &Metrics,
    theme: &Theme,
    hints: &[(&str, &str)],
    width: f32,
) -> Flow {
    let galleys = hints
        .iter()
        .map(|(key, label)| {
            let mut job = LayoutJob::default();
            let format = |color| TextFormat::simple(metrics.small.clone(), color);
            job.append(key, 0., format(mix(theme.dim(), theme.foreground, 0.5)));
            job.append(label, 2. * metrics.small_char, format(theme.dim()));
            ui.painter().layout_job(job)
        })
        .collect();
    let padding = vec2(0.8 * metrics.small_char, (metrics.small_line * 0.14).round());
    Flow::new(galleys, padding, metrics, width, metrics.small_char)
}

/// Draw hints with a cap around the key, and return the one that was clicked.
pub fn hints_ui(
    ui: &Ui,
    metrics: &Metrics,
    theme: &Theme,
    rect: Rect,
    salt: &str,
    hints: &[(&str, &str)],
    flow: &Flow,
) -> Option<usize> {
    let mut clicked = None;
    // Spread over the width if they are on one line.
    let is_line = flow.rects.iter().all(|other| other.top() == flow.rects[0].top());
    let spare = rect.width() - flow.width() - metrics.pad;
    let step =
        if is_line && hints.len() > 2 { (spare / (hints.len() - 1) as f32).max(0.) } else { 0. };
    for (index, ((key, _), (rect, galley))) in hints.iter().zip(flow.items(rect)).enumerate() {
        let rect = rect.translate(vec2((index as f32 * step).round(), 0.));
        let response = ui
            .interact(rect, Id::unique((salt, *key)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let corner = CornerRadius::same((metrics.line * 0.2).round() as u8);
        if response.hovered() {
            ui.painter().rect_filled(rect, corner, theme.surface(0.2));
        }
        // A key cap around the key.
        let key_width = (key.chars().count() as f32 + 1.6) * metrics.small_char;
        let cap = Rect::from_min_size(rect.min, vec2(key_width, rect.height()));
        let border = Stroke::new(1., theme.surface(0.75));
        ui.painter().rect(cap, corner, theme.surface(0.08), border, StrokeKind::Inside);
        let pos = rect.min + vec2(0.8 * metrics.small_char, (rect.height() - galley.size().y) / 2.);
        ui.painter().galley(pos, galley.clone(), theme.dim());
        if response.clicked() {
            clicked = Some(index);
        }
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_are_apart() {
        for (text, expected) in
            [("18ms", "18 ms"), ("1.2s", "1.2 s"), ("2m03s", "2m03s"), ("", ""), ("x", "x")]
        {
            assert_eq!(spaced(text.into()), expected);
        }
    }
}
