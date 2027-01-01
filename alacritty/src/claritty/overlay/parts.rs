//! Parts that lists and panels over the terminal have in common.

use egui::epaint::Shadow;
use egui::{Color32, CornerRadius, Painter, Rect, Stroke, StrokeKind, pos2, vec2};

use crate::claritty::overlay::Theme;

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
