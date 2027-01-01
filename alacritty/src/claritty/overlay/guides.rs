//! Lines along the rows of shells inside of shells, like those for indentation in an editor.
//!
//! The rows themselves are moved to the right by the terminal, see
//! [`RowOffsets`](crate::claritty::row_offsets::RowOffsets). There is a line for every scope around
//! a row, below the stripes of the commands outside of that scope.

use egui::Rect;

use alacritty_terminal::term::Term;

use crate::claritty::overlay::blocks::{background_painter, stripe_position};
use crate::claritty::overlay::{FrameInfo, OverlayAction, OverlayLayer};
use crate::claritty::row_offsets::Guide;
use crate::event::EventProxy;

/// How much of the accent color the lines have. That of the innermost open scope stands out.
const STRENGTH: f32 = 0.35;
const CURRENT_STRENGTH: f32 = 0.7;

#[derive(Debug, Default)]
pub struct GuidesLayer {
    guides: Vec<Guide>,
}

/// Where a line goes, in points: a whole number of physical pixels wide, and aligned to them.
fn guide_rect(frame: &FrameInfo, guide: &Guide) -> Rect {
    let scale = frame.pixels_per_point;
    let width = scale.round().max(1.);
    // In the middle of the stripes of the shell around it.
    let left = frame.padding_x + f32::from(guide.offset);
    let (x, stripe) = stripe_position(left / scale);
    let x = ((x + stripe / 2.) * scale - width / 2.).floor().max(0.);
    let y = frame.padding_y + guide.first as f32 * frame.cell_height;
    let lines = guide.last - guide.first + 1;
    frame.px_rect(x, y, width, lines as f32 * frame.cell_height)
}

impl OverlayLayer for GuidesLayer {
    fn prepare(&mut self, _: &Term<EventProxy>, frame: &FrameInfo) {
        self.guides = frame.row_offsets.guides();
    }

    fn visible(&self) -> bool {
        !self.guides.is_empty()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, _: &mut Vec<OverlayAction>) {
        let painter = background_painter(ctx);
        for guide in &self.guides {
            let strength = if guide.is_current { CURRENT_STRENGTH } else { STRENGTH };
            let theme = &frame.theme;
            let color = if guide.is_production { theme.red() } else { theme.secondary };
            let color = color.gamma_multiply(strength);
            painter.rect_filled(guide_rect(frame, guide), 0., color);
        }
    }
}
