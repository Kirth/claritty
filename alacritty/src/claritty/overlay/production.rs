//! The banner about a risky command in production, see [`alacritty_terminal::term::guard`].
//!
//! It covers the row above the prompt, or the one below the cursor if there is none above. The shell
//! prints nothing, so it leaves no traces.

use egui::{Id, LayerId, Order, Stroke, StrokeKind, pos2};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::guard::{BannerKind, GuardBanner};
use claritty_core::{BlockState, RowKind};

use crate::claritty::overlay::blocks::Look;
use crate::claritty::overlay::history::elide_end;
use crate::claritty::overlay::{FrameInfo, OverlayAction, OverlayLayer};
use crate::event::EventProxy;

/// Longest name of a host or context, in characters.
const MAX_NAME_CHARS: usize = 40;

#[derive(Debug, Default)]
pub struct ProductionLayer {
    /// Viewport line and text.
    banner: Option<(usize, String)>,
}

/// What the banner says.
fn text(banner: &GuardBanner) -> String {
    let finding = &banner.finding;
    let name = elide_end(&finding.name, MAX_NAME_CHARS);
    let what_now = match banner.kind {
        BannerKind::Held => "Enter to run, any other key to edit",
        BannerKind::HeldPaste => "not pasted, do it again to run this",
        BannerKind::Unguarded => "ran without a question",
    };
    format!("production · {name} — {} · {what_now}", finding.reason)
}

/// The line of the viewport to cover.
fn line<T>(term: &Term<T>, banner: &GuardBanner) -> usize {
    let top = Line(-(term.grid().display_offset() as i32));
    let last = term.screen_lines() - 1;
    let bottom = top + last;
    let mut marks = term.row_marks(top, bottom);
    let prompt =
        marks.find(|(_, mark)| mark.kind == RowKind::Prompt && Some(mark.block) == banner.block);
    let prompt = prompt.map(|(line, _)| line);
    // Shells that do not report anything are where the cursor is.
    let cursor = term.grid().cursor.point.line;
    let is_reporting = term
        .blocks()
        .active()
        .is_some_and(|block| Some(block.id) == banner.block && block.state == BlockState::Prompt);
    let is_known = is_reporting || banner.kind == BannerKind::Unguarded;
    let prompt = prompt.filter(|_| is_known).unwrap_or(cursor);
    match (prompt - top).0 {
        above if above > 0 => (above as usize - 1).min(last),
        _ => ((cursor - top).0.max(0) as usize + 1).min(last),
    }
}

impl OverlayLayer for ProductionLayer {
    fn prepare(&mut self, term: &Term<EventProxy>, _frame: &FrameInfo) {
        self.banner = term.guard_banner().map(|banner| (line(term, banner), text(banner)));
    }

    fn visible(&self) -> bool {
        self.banner.is_some()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, _: &mut Vec<OverlayAction>) {
        let Some((line, text)) = &self.banner else { return };
        let look = Look::new(frame);
        // Above chips and other decorations, below everything that opens.
        let layer = LayerId::new(Order::Background, Id::unique("claritty-production"));
        let painter = ctx.layer_painter(layer);

        let mut rect = frame.span_rect(*line, 0, frame.columns);
        rect.max.x = rect.max.x.min(look.right);
        let red = frame.theme.red();
        painter.rect_filled(rect, 3., frame.theme.background);
        let stroke = Stroke::new(1., red);
        painter.rect(rect, 3., red.gamma_multiply(0.25), stroke, StrokeKind::Inside);

        let color = frame.theme.foreground;
        let painter = painter.with_clip_rect(rect);
        let galley = painter.layout_no_wrap(text.clone(), look.font.clone(), color);
        let y = rect.center().y - galley.size().y / 2.;
        painter.galley(pos2(rect.min.x + look.chip_padding, y), galley, color);
    }

    fn covers(&self, cell: Point<usize>) -> bool {
        self.banner.as_ref().is_some_and(|(line, _)| *line == cell.line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::guard::GuardKey;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;
    use claritty_core::production::Rules;

    #[test]
    fn banner() {
        let rules = Rules { hosts: vec!["prod-*".into()], ..Default::default() };
        let config = Config { production: Arc::new(rules), ..Default::default() };
        let mut term = Term::new(config, &TermSize::new(80, 10), VoidListener);
        let mut parser: Processor = Processor::new();
        let scope = |what: &str| format!("\x1b]133;P;k=scope;{what}\x07");
        let prompt = "\x1b]133;A\x07$ \x1b]133;B\x07";
        let input = [
            &scope("here=id=r"),
            prompt,
            "ssh prod-1\r\n\x1b]133;C;cmdline_url=ssh%20prod-1\x07",
            &scope("enter=id=a&kind=ssh&host=prod-1"),
            "welcome\r\n",
            &scope("here=id=a&guard=1"),
            prompt,
            "rm -rf x",
        ];
        parser.advance(&mut term, input.concat().as_bytes());
        assert!(!term.guard_key(GuardKey::Enter));
        parser.advance(&mut term, b"\x1b]133;P;k=guard;n=1;line=rm%20-rf%20x\x07");
        let banner = term.guard_banner().unwrap();
        assert_eq!(line(&term, banner), 1);
        let expected = format!(
            "production · prod-1 — {} · Enter to run, any other key to edit",
            banner.finding.reason
        );
        assert_eq!(text(banner), expected);

        // Nothing above.
        parser.advance(&mut term, b"\x1b[H");
        parser.advance(&mut term, "\x1b[2J".as_bytes());
        assert_eq!(line(&term, term.guard_banner().unwrap()), 1);
    }
}
