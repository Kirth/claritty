//! Which part of the window egui changed since the last frame.
//!
//! The terminal reports its own damage, and everything is redrawn in every frame anyway: damage
//! only tells the compositor what to look at. Decorations of command blocks are nearly always
//! visible, so damaging all that egui draws would make every typed character damage most of the
//! window.
//!
//! Instead the shapes of a frame are compared with those of the frame before, in the order they are
//! painted. If the unchanged ones are in the same order in both, then any pixel outside of the
//! others looks the same as before, apart from what the terminal draws below. So the damage is where
//! shapes that are not in both frames are now, and where they were.

use egui::epaint::{ClippedShape, Shape};
use egui::{TextureId, TexturesDelta};

use crate::claritty::overlay::FrameInfo;

/// Maximum number of separate rectangles per frame before they are merged into one.
const MAX_RECTS: usize = 16;

/// Added around shapes, in physical pixels: egui smooths edges across a pixel, and may move shapes
/// and clip rectangles by up to one to align them.
const MARGIN: f32 = 2.;

/// Rectangle in physical pixels from the top left of the window: x, y, width and height.
pub(super) type PxRect = (i32, i32, i32, i32);

/// The shapes of the last frame that was drawn.
#[derive(Default)]
pub(super) struct ShapeDamage {
    shapes: Vec<Painted>,

    /// Pixels per point and size of the window.
    geometry: (f32, f32, f32),
}

struct Painted {
    shape: ClippedShape,
    rect: Option<PxRect>,
}

impl ShapeDamage {
    /// Take the shapes of the frame being drawn, and return what differs from the one before.
    pub(super) fn update(
        &mut self,
        shapes: &[ClippedShape],
        textures: &TexturesDelta,
        frame: &FrameInfo,
    ) -> Vec<PxRect> {
        let geometry = (frame.pixels_per_point, frame.width, frame.height);
        let new: Vec<_> = shapes
            .iter()
            .map(|shape| Painted { shape: shape.clone(), rect: bounds(shape, frame) })
            .collect();
        let old = std::mem::replace(&mut self.shapes, new);
        let new = &self.shapes;

        let comparable = std::mem::replace(&mut self.geometry, geometry) == geometry
            && !replaces_texture(textures);
        let changed = if comparable { changes(&old, new) } else { old.iter().chain(new).collect() };
        merge(changed.into_iter().filter_map(|painted| painted.rect))
    }

    /// Nothing is drawn anymore. Returns where something was.
    pub(super) fn clear(&mut self) -> Vec<PxRect> {
        merge(std::mem::take(&mut self.shapes).into_iter().filter_map(|painted| painted.rect))
    }
}

/// Shapes that are not in both frames.
///
/// Everything between the first and the last change counts as changed if shapes were added or
/// removed. Finding out more is not worth it: that happens when something opens, or when the
/// content of the terminal changes as well.
fn changes<'a>(old: &'a [Painted], new: &'a [Painted]) -> Vec<&'a Painted> {
    let same = |(old, new): &(&Painted, &Painted)| is_same(&old.shape, &new.shape);
    let start = old.iter().zip(new).take_while(same).count();
    let (old, new) = (&old[start..], &new[start..]);
    let end = old.iter().rev().zip(new.iter().rev()).take_while(same).count();
    let (old, new) = (&old[..old.len() - end], &new[..new.len() - end]);

    if old.len() == new.len() {
        let changed = old.iter().zip(new).filter(|pair| !same(pair));
        changed.flat_map(|(old, new)| [old, new]).collect()
    } else {
        old.iter().chain(new).collect()
    }
}

fn is_same(old: &ClippedShape, new: &ClippedShape) -> bool {
    // There is no way to know what a callback paints.
    !matches!(new.shape, Shape::Callback(_)) && old == new
}

/// Whether shapes can look different without having changed themselves.
///
/// New glyphs are added to the font texture without touching others. Everything else is not
/// looked into.
fn replaces_texture(textures: &TexturesDelta) -> bool {
    textures.set.iter().any(|(id, deltas)| {
        *id != TextureId::default() || deltas.iter().any(|delta| delta.is_whole())
    })
}

/// The pixels a shape may touch.
fn bounds(shape: &ClippedShape, frame: &FrameInfo) -> Option<PxRect> {
    let mut rect = shape.shape.visual_bounding_rect();
    if let Shape::Path(path) = &shape.shape {
        // Corners stick out further than the line is wide.
        rect = rect.expand(2. * path.stroke.width);
    }
    // The clip rectangle is not affected by it. The margin is.
    let transform = shape.transform_after_tessellation;
    if !rect.is_negative() {
        rect = transform * rect;
    }
    if rect.any_nan() || shape.clip_rect.any_nan() {
        return frame.rect_to_px(frame.screen_rect());
    }
    let rect = rect.intersect(shape.clip_rect);
    // Expanding must not turn nothing into something.
    if rect.is_negative() {
        return None;
    }
    frame.rect_to_px(rect.expand(MARGIN * transform.scaling.max(1.) / frame.pixels_per_point))
}

/// Merge rectangles that overlap.
///
/// Those with much around them that is in neither stay apart, like a narrow column that crosses
/// the end of a row: being damaged twice does no harm. If there are too many then these are merged
/// as well, and all of them if that is not enough.
fn merge(rects: impl Iterator<Item = PxRect>) -> Vec<PxRect> {
    let mut merged = merge_if(rects, |a, b| {
        overlap(a, b) && area(union(a, b)) <= area(a).saturating_add(area(b))
    });
    if merged.len() > MAX_RECTS {
        merged = merge_if(merged.into_iter(), overlap);
    }
    if merged.len() > MAX_RECTS {
        merged = merged.into_iter().reduce(union).into_iter().collect();
    }
    merged
}

fn merge_if(
    rects: impl Iterator<Item = PxRect>,
    condition: impl Fn(PxRect, PxRect) -> bool,
) -> Vec<PxRect> {
    let mut merged: Vec<PxRect> = Vec::new();
    for mut rect in rects {
        // The union may be merged with others that `rect` was not.
        while let Some(index) = merged.iter().position(|other| condition(*other, rect)) {
            rect = union(merged.swap_remove(index), rect);
        }
        merged.push(rect);
    }
    merged
}

fn area(rect: PxRect) -> i64 {
    i64::from(rect.2) * i64::from(rect.3)
}

fn overlap(a: PxRect, b: PxRect) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

fn union(a: PxRect, b: PxRect) -> PxRect {
    let (x, y) = (a.0.min(b.0), a.1.min(b.1));
    let (right, bottom) = ((a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
    (x, y, right - x, bottom - y)
}

#[cfg(test)]
mod tests {
    use super::*;

    use egui::emath::TSTransform;
    use egui::epaint::{ImageDelta, RectShape};
    use egui::{Color32, ColorImage, Rect, TextureOptions, pos2, vec2};

    use crate::claritty::overlay::Theme;
    use crate::display::SizeInfo;

    fn frame() -> FrameInfo {
        FrameInfo::new(&SizeInfo::new(800., 600., 10., 20., 0., 0., false), 1., 0, Theme::default())
    }

    /// A square of 10 pixels.
    fn square(x: f32, y: f32, color: Color32) -> ClippedShape {
        let rect = Rect::from_min_size(pos2(x, y), vec2(10., 10.));
        let shape = Shape::Rect(RectShape::filled(rect, 0., color));
        ClippedShape::new(Rect::EVERYTHING, shape)
    }

    /// The square with its margin.
    fn around(x: i32, y: i32) -> PxRect {
        (x - 2, y - 2, 14, 14)
    }

    fn damage(old: &[ClippedShape], new: &[ClippedShape]) -> Vec<PxRect> {
        let mut damage = ShapeDamage::default();
        let textures = TexturesDelta::default();
        damage.update(old, &textures, &frame());
        let mut rects = damage.update(new, &textures, &frame());
        rects.sort_unstable();
        rects
    }

    const RED: Color32 = Color32::RED;

    #[test]
    fn unchanged_shapes_are_not_damaged() {
        let shapes = [square(100., 100., RED), square(300., 300., RED)];
        assert!(damage(&shapes, &shapes).is_empty());
        assert_eq!(damage(&[], &shapes), [around(100, 100), around(300, 300)]);
    }

    #[test]
    fn old_and_new_place_are_damaged() {
        let [a, b, c] = [100., 200., 300.].map(|x| square(x, 100., RED));
        let moved = square(500., 100., RED);
        assert_eq!(
            damage(&[a.clone(), b.clone(), c.clone()], &[a.clone(), moved, c.clone()]),
            [around(200, 100), around(500, 100)]
        );
        // Removed, added, and only another color.
        assert_eq!(
            damage(&[a.clone(), b.clone(), c.clone()], &[a.clone(), c.clone()]),
            [around(200, 100)]
        );
        assert_eq!(damage(&[a.clone(), c.clone()], &[a.clone(), b, c.clone()]), [around(200, 100)]);
        let blue = square(100., 100., Color32::BLUE);
        assert_eq!(damage(&[a, c.clone()], &[blue, c]), [around(100, 100)]);
    }

    #[test]
    fn painting_order_matters() {
        let (a, b) = (square(100., 100., RED), square(105., 100., Color32::BLUE));
        assert_eq!(damage(&[a.clone(), b.clone()], &[b, a]), [(98, 98, 19, 14)]);
    }

    #[test]
    fn hiding_damages_what_was_there() {
        let mut damage = ShapeDamage::default();
        damage.update(&[square(100., 100., RED)], &TexturesDelta::default(), &frame());
        assert_eq!(damage.clear(), [around(100, 100)]);
        assert!(damage.clear().is_empty());
    }

    #[test]
    fn everything_is_damaged_if_shapes_cannot_be_compared() {
        let shapes = [square(100., 100., RED)];
        let image = ColorImage::filled([1, 1], RED);
        let whole = ImageDelta::full(image.clone(), TextureOptions::LINEAR);
        let part = ImageDelta::partial([0, 0], image, TextureOptions::LINEAR);
        let mut damage = ShapeDamage::default();
        let mut update = |id, delta: Option<&ImageDelta>, frame: &FrameInfo| {
            let mut textures = TexturesDelta::default();
            if let Some(delta) = delta {
                textures.push(id, delta.clone());
            }
            let rects = damage.update(&shapes, &textures, frame);
            textures.clear();
            rects.len()
        };

        let (font, other) = (TextureId::default(), TextureId::User(1));
        assert_eq!(update(font, None, &frame()), 1);
        assert_eq!(update(font, None, &frame()), 0);
        assert_eq!(update(font, Some(&whole), &frame()), 1);
        assert_eq!(update(font, Some(&part), &frame()), 0);
        assert_eq!(update(other, Some(&part), &frame()), 1);

        let mut scaled = frame();
        scaled.pixels_per_point = 2.;
        // Where it was, and where it is.
        assert_eq!(update(font, None, &scaled), 2);
        assert_eq!(update(font, None, &scaled), 0);
    }

    #[test]
    fn clipped_and_transformed_shapes() {
        let mut shape = square(100., 100., RED);
        shape.clip_rect = Rect::from_min_max(pos2(105., 0.), pos2(800., 600.));
        assert_eq!(damage(&[], &[shape.clone()]), [(103, 98, 9, 14)]);
        shape.clip_rect = Rect::from_min_max(pos2(200., 0.), pos2(800., 600.));
        assert!(damage(&[], &[shape.clone()]).is_empty());
        shape.clip_rect = Rect::EVERYTHING;
        shape.transform_after_tessellation = TSTransform::from_translation(vec2(50., 0.));
        assert_eq!(damage(&[], &[shape.clone()]), [around(150, 100)]);
        shape.shape = Shape::Noop;
        assert!(damage(&[], &[shape]).is_empty());
    }

    #[test]
    fn rectangles_are_merged() {
        assert_eq!(merge([(0, 0, 10, 10), (5, 2, 10, 10)].into_iter()), [(0, 0, 15, 12)]);
        assert_eq!(merge([(0, 0, 10, 10), (10, 0, 10, 10)].into_iter()).len(), 2);
        // The last one connects the others.
        let connected = [(0, 0, 10, 10), (20, 0, 10, 10), (5, 0, 20, 10)];
        assert_eq!(merge(connected.into_iter()), [(0, 0, 30, 10)]);
        let many = (0..17).map(|i| (i * 20, 0, 10, 10));
        assert_eq!(merge(many), [(0, 0, 330, 10)]);
    }

    #[test]
    fn rectangles_with_much_around_them_stay_apart() {
        let (column, row) = ((90, 0, 10, 100), (50, 0, 45, 10));
        assert_eq!(merge([column, row].into_iter()), [column, row]);
        // What is within one of them does not count.
        assert_eq!(merge([column, row, (60, 2, 5, 5)].into_iter()).len(), 2);
        // Not if there are too many.
        let rows = (0..17).map(|i| (50, i * 20, 45, 10));
        let column = (90, 0, 10, 400);
        assert_eq!(merge(rows.chain([column])), [(50, 0, 50, 400)]);
    }
}
