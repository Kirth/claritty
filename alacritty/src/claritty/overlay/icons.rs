//! Icons drawn as shapes, which look the same with every font and stay sharp at every size.

use std::f32::consts::{PI, TAU};

use egui::epaint::PathShape;
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Folder,
    File,
    /// Something that leads elsewhere.
    Link,
    Magnifier,
    Check,
    Cross,
    /// Something is being recorded.
    Dot,
    /// A prompt with a cursor.
    Prompt,
    /// Rows and columns.
    Table,
    ArrowUp,
    ArrowDown,
    /// The mark of Claritty.
    Triangle,
}

impl Icon {
    /// Space it needs in a line of this height. What is drawn is not as high as the line.
    pub fn size(self, line_height: f32) -> Vec2 {
        let width = match self {
            Self::Folder | Self::Prompt | Self::Triangle => 0.9,
            Self::Magnifier => 0.85,
            Self::Check => 0.65,
            Self::File | Self::Link => 0.9,
            Self::Cross => 0.65,
            Self::Table => 0.9,
            Self::ArrowUp | Self::ArrowDown => 0.6,
            Self::Dot => 0.5,
        };
        vec2((width * line_height).round(), line_height)
    }

    /// Draw it in the middle of `rect`, as large as fits a line of that height.
    pub fn paint(self, painter: &Painter, rect: Rect, color: Color32) {
        // Lines are at least one pixel wide.
        let scale = painter.pixels_per_point();
        let unit = rect.height();
        let width = (unit * 0.075).max(1. / scale);
        self.paint_with(painter, rect, color, color, width);
    }

    /// The same with a width for the lines, and another color at the right end.
    pub fn paint_with(
        self,
        painter: &Painter,
        rect: Rect,
        color: Color32,
        end_color: Color32,
        width: f32,
    ) {
        let scale = painter.pixels_per_point();
        let unit = rect.height();
        let snap = |value: f32| (value * scale).round() / scale;
        let center = pos2(snap(rect.center().x), snap(rect.center().y));
        // In parts of the height of the line from the center.
        let at = |x: f32, y: f32| center + vec2(x, y) * unit;
        let stroke = Stroke::new(width, color);
        let line = |points: Vec<Pos2>| round_line(painter, points, stroke);

        match self {
            Self::Folder => {
                let (left, right) = (-0.38, 0.38);
                let (top, lid, bottom) = (-0.28, -0.18, 0.27);
                let corner = 0.08;
                let mut points = Vec::new();
                arc(&mut points, at(left + corner, top + corner), corner * unit, PI, 1.5 * PI);
                points.push(at(-0.1, top));
                points.push(at(0., lid));
                arc(&mut points, at(right - corner, lid + corner), corner * unit, 1.5 * PI, TAU);
                let below = bottom - corner;
                arc(&mut points, at(right - corner, below), corner * unit, 0., 0.5 * PI);
                arc(&mut points, at(left + corner, below), corner * unit, 0.5 * PI, PI);
                painter.add(PathShape::closed_line(points, stroke));
            },
            Self::File => {
                let (left, right, top, bottom, fold) = (-0.25, 0.25, -0.34, 0.34, 0.18);
                let points = [
                    (left, top),
                    (right - fold, top),
                    (right, top + fold),
                    (right, bottom),
                    (left, bottom),
                ];
                let points = points.map(|(x, y)| at(x, y)).into();
                painter.add(PathShape::closed_line(points, stroke));
                line(
                    [(right - fold, top), (right - fold, top + fold), (right, top + fold)]
                        .map(|(x, y)| at(x, y))
                        .into(),
                );
            },
            Self::Link => {
                // An arrow out of a box.
                let points = [(-0.02, -0.24), (-0.28, -0.24), (-0.28, 0.28), (0.24, 0.28)];
                let mut points: Vec<_> = points.map(|(x, y)| at(x, y)).into();
                points.push(at(0.24, 0.04));
                line(points);
                line(vec![at(-0.04, 0.04), at(0.32, -0.32)]);
                line(vec![at(0.1, -0.32), at(0.32, -0.32), at(0.32, -0.1)]);
            },
            Self::Magnifier => {
                painter.circle_stroke(at(-0.07, -0.07), 0.29 * unit, stroke);
                line(vec![at(0.14, 0.14), at(0.36, 0.36)]);
            },
            Self::Check => line(vec![at(-0.27, 0.02), at(-0.1, 0.19), at(0.27, -0.2)]),
            Self::Cross => {
                line(vec![at(-0.2, -0.2), at(0.2, 0.2)]);
                line(vec![at(0.2, -0.2), at(-0.2, 0.2)]);
            },
            Self::Dot => {
                painter.circle_filled(center, 0.2 * unit, color);
            },
            Self::Prompt => {
                line(vec![at(-0.38, -0.22), at(-0.14, 0.), at(-0.38, 0.22)]);
                line(vec![at(-0.02, 0.27), at(0.38, 0.27)]);
            },
            Self::Table => {
                let (left, right, top, bottom) = (-0.36, 0.36, -0.3, 0.3);
                let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
                let corners = corners.map(|(x, y)| at(x, y)).into();
                painter.add(PathShape::closed_line(corners, stroke));
                line(vec![at(left, -0.1), at(right, -0.1)]);
                line(vec![at(left, 0.1), at(right, 0.1)]);
                line(vec![at(-0.08, top), at(-0.08, bottom)]);
            },
            Self::ArrowUp | Self::ArrowDown => {
                let up = if self == Self::ArrowUp { 1. } else { -1. };
                line(vec![at(0., 0.26 * up), at(0., -0.26 * up)]);
                line(vec![at(-0.18, -0.07 * up), at(0., -0.26 * up), at(0.18, -0.07 * up)]);
            },
            Self::Triangle => {
                let (top, left, right) = (at(0., -0.36), at(-0.42, 0.33), at(0.42, 0.33));
                let blend = |at: Pos2| {
                    let amount = (at.x - left.x) / (right.x - left.x).max(f32::EPSILON);
                    super::theme::mix(color, end_color, amount)
                };
                // Parts short enough to each have a color.
                const STEPS: usize = 12;
                for (from, to) in [(left, top), (top, right), (right, left)] {
                    for step in 0..STEPS {
                        let part = |step: usize| from.lerp(to, step as f32 / STEPS as f32);
                        let (from, to) = (part(step), part(step + 1));
                        let stroke = Stroke::new(width, blend(from.lerp(to, 0.5)));
                        painter.line_segment([from, to], stroke);
                    }
                    painter.circle_filled(from, width / 2., blend(from));
                }
            },
        }
    }
}

/// A line with round ends and corners.
fn round_line(painter: &Painter, points: Vec<Pos2>, stroke: Stroke) {
    // Smaller than a pixel they only make it look uneven.
    if stroke.width * painter.pixels_per_point() >= 1.5 {
        for point in &points {
            painter.circle_filled(*point, stroke.width / 2., stroke.color);
        }
    }
    painter.add(Shape::line(points, stroke));
}

fn arc(points: &mut Vec<Pos2>, center: Pos2, radius: f32, from: f32, to: f32) {
    const STEPS: usize = 5;
    points.extend((0..=STEPS).map(|step| {
        let angle = from + (to - from) * step as f32 / STEPS as f32;
        center + radius * Vec2::angled(angle)
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 12] = [
        Icon::Folder,
        Icon::File,
        Icon::Link,
        Icon::Magnifier,
        Icon::Check,
        Icon::Cross,
        Icon::Dot,
        Icon::Prompt,
        Icon::Table,
        Icon::ArrowUp,
        Icon::ArrowDown,
        Icon::Triangle,
    ];

    #[test]
    fn icons_stay_in_their_space() {
        for (icon, height) in ALL.into_iter().flat_map(|icon| [8., 17., 40.].map(|h| (icon, h))) {
            let ctx = egui::Context::default();
            let rect = Rect::from_min_size(pos2(50., 50.), icon.size(height));
            let mut output = ctx.run_pass(egui::RawInput::default(), |ctx| {
                icon.paint(&ctx.debug_painter(), rect, Color32::WHITE);
            });
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty(), "{icon:?}");
            for shape in &output.shapes {
                let bounds = shape.shape.visual_bounding_rect();
                assert!(rect.expand(1.).contains_rect(bounds), "{icon:?} {height}: {bounds:?}");
            }
        }
    }
}
