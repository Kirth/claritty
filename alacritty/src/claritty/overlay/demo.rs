//! Demo layer exercising the overlay: anchoring, input routing and GL state restore.
//!
//! Enabled with `debug.overlay_demo = true`, toggled with the `ToggleOverlayDemo` action, e.g.
//!
//! ```toml
//! [debug]
//! overlay_demo = true
//!
//! [[keyboard.bindings]]
//! key = "F12"
//! mods = "Control|Shift"
//! action = "ToggleOverlayDemo"
//! ```
//!
//! When opened it shows a chip attached to the line the terminal cursor was on (it follows that
//! line through new output and scrolling) and a panel with a text field whose content the
//! "Send" button writes to the PTY. Shift and the right mouse button on a line opens it there.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use egui::{Align2, Color32, CornerRadius, Id, Sense, Stroke, TextEdit, vec2};

use log::info;
use winit::event::MouseButton;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;

use crate::claritty::overlay::{
    FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker, PointerState,
};
use crate::event::EventProxy;

/// Columns between the anchor cell and the chip.
const CHIP_OFFSET: usize = 2;

#[derive(Debug, Default)]
pub struct DemoLayer {
    open: bool,

    /// Focus the text field on the next frame.
    focus_text: bool,

    /// Line of the anchor, counted from the top of the scrollback, and its column.
    anchor: Option<(usize, Column)>,
    /// Set when opening: anchor to this place in the next `prepare`.
    anchor_to: Option<AnchorTo>,

    /// Viewport position of the anchor cell this frame.
    anchor_viewport: Option<Point<usize>>,

    text: String,
    status: String,

    /// Last logged position of the send button.
    logged_button: Option<(i32, i32)>,

    waker: Option<OverlayWaker>,
    /// Steps done by the background thread.
    background: Arc<AtomicUsize>,
}

#[derive(Debug, Clone, Copy)]
enum AnchorTo {
    Cursor,
    Point(Point),
}

impl DemoLayer {
    /// Show or hide the demo.
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open_at(AnchorTo::Cursor);
        }
    }

    fn open_at(&mut self, anchor: AnchorTo) {
        self.open = true;
        self.focus_text = true;
        self.anchor_to = Some(anchor);
        self.status.clear();
    }

    /// Finish two steps in the background, redrawing in the two ways available to threads.
    fn start_background(&self, ctx: &egui::Context) {
        let Some(waker) = self.waker.clone() else { return };
        let (ctx, background) = (ctx.clone(), self.background.clone());
        background.store(0, Ordering::Relaxed);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            background.store(1, Ordering::Relaxed);
            waker.wake();
            std::thread::sleep(Duration::from_secs(1));
            background.store(2, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    /// Log where the send button is, so test scripts can click it.
    fn log_button_position(&mut self, rect: egui::Rect, frame: &FrameInfo) {
        let center = rect.center() * frame.pixels_per_point;
        let center = Some((center.x.round() as i32, center.y.round() as i32));
        if center != self.logged_button {
            self.logged_button = center;
            if let Some((x, y)) = center {
                info!("Overlay demo: send button at {x},{y}");
            }
        }
    }

    fn send(&mut self, actions: &mut Vec<OverlayAction>) {
        actions.push(OverlayAction::WriteToPty(self.text.as_bytes().to_vec()));
        self.status = format!("wrote {} bytes to the PTY", self.text.len());
    }
}

impl OverlayLayer for DemoLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, frame: &FrameInfo) {
        if !self.open {
            return;
        }

        let grid = terminal.grid();
        let history = grid.history_size();
        if let Some(anchor) = self.anchor_to.take() {
            let point = match anchor {
                AnchorTo::Cursor => grid.cursor.point,
                AnchorTo::Point(point) => point,
            };
            self.anchor = Some(((point.line.0 + history as i32).max(0) as usize, point.column));
        }

        self.anchor_viewport = self.anchor.and_then(|(row, column)| {
            let line = Line(row as i32 - history as i32);
            (line >= grid.topmost_line())
                .then(|| frame.grid_to_viewport(Point::new(line, column)))
                .flatten()
        });
    }

    fn visible(&self) -> bool {
        self.open
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let theme = &frame.theme;

        // Chip anchored to a cell, the size of a cell run, in the terminal font.
        if let Some(anchor) = self.anchor_viewport {
            let label = format!("demo {}:{}", anchor.line, anchor.column.0);
            let start = anchor.column.0 + CHIP_OFFSET;
            let rect = frame.span_rect(anchor.line, start, start + label.chars().count() + 2);
            egui::Area::new(Id::unique("claritty-demo-chip"))
                .fixed_pos(rect.min)
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    let (rect, response) = ui.allocate_exact_size(rect.size(), Sense::click());
                    let fill = if response.hovered() { theme.accent } else { theme.surface(0.3) };
                    let text = if response.hovered() { theme.background } else { theme.foreground };
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(4),
                        fill,
                        Stroke::new(1., theme.accent),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        &label,
                        theme.monospace.clone(),
                        text,
                    );
                    if response.on_hover_text("Click to copy the anchor").clicked() {
                        actions.push(OverlayAction::CopyToClipboard(label));
                    }
                });
        }

        // Floating panel.
        let grid = frame.grid_rect();
        let mut open = true;
        egui::Window::new("Claritty overlay demo")
            .id(Id::unique("claritty-demo-panel"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::RIGHT_BOTTOM)
            .default_pos(grid.right_bottom() - vec2(16., 16.))
            .show(ctx, |ui| {
                ui.label("Text to write to the PTY:");
                let response = ui.add(
                    TextEdit::singleline(&mut self.text)
                        .font(theme.monospace.clone())
                        .desired_width(frame.cell_size().x * 32.),
                );
                if std::mem::take(&mut self.focus_text) {
                    response.request_focus();
                }
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                ui.horizontal(|ui| {
                    let send = ui.button("Send");
                    self.log_button_position(send.rect, frame);
                    if send.clicked() || enter {
                        self.send(actions);
                    }
                    if ui.button("Copy").clicked() {
                        actions.push(OverlayAction::CopyToClipboard(self.text.clone()));
                    }
                    if ui.button("Close").clicked() {
                        actions.push(OverlayAction::Close);
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Paste").clicked() {
                        actions.push(OverlayAction::Paste(self.text.clone()));
                    }
                    if ui.button("Page up").clicked() {
                        actions.push(OverlayAction::Scroll(Scroll::PageUp));
                    }
                    if ui.button("Bottom").clicked() {
                        actions.push(OverlayAction::Scroll(Scroll::Bottom));
                    }
                    let steps = self.background.load(Ordering::Relaxed);
                    if ui.button(format!("Thread {steps}")).clicked() {
                        self.start_background(ctx);
                    }
                });

                if !self.status.is_empty() {
                    ui.colored_label(theme.green(), &self.status);
                }

                // Grid cell under the pointer, when it is over the terminal.
                let hovered = match frame.pointer {
                    Some(point) => {
                        let line = frame.viewport_to_grid(point).line;
                        format!(
                            "pointer: cell {}:{} (grid line {})",
                            point.line, point.column.0, line.0
                        )
                    },
                    None => "pointer: not on the terminal".into(),
                };
                ui.label(egui::RichText::new(hovered).color(theme.dim()).small());
                ui.label(
                    egui::RichText::new(format!(
                        "{}x{} cells, offset {}, {:.2} px/pt",
                        frame.columns,
                        frame.screen_lines,
                        frame.display_offset,
                        frame.pixels_per_point
                    ))
                    .color(theme.dim())
                    .small(),
                );
            });

        if !open {
            self.close();
        }

        // Outline of the top-left cell, to check grid alignment in screenshots. It is painted in
        // the background order, which does not take pointer input.
        let origin = frame.cell_rect(Point::new(0, Column(0)));
        let layer = egui::LayerId::new(egui::Order::Background, Id::unique("claritty-demo-origin"));
        let stroke = Stroke::new(1., Color32::from_rgb(255, 0, 255));
        ctx.layer_painter(layer).rect_stroke(origin, 0., stroke, egui::StrokeKind::Inside);
    }

    fn close(&mut self) {
        self.open = false;
        self.anchor = None;
        self.anchor_viewport = None;
        self.focus_text = false;
    }

    fn captures_keyboard(&self) -> bool {
        // Until the text field has focus, so nothing typed right after opening is lost.
        self.focus_text
    }

    fn on_pointer_change(&mut self, _pointer: &PointerState, moved: bool) -> bool {
        self.open && moved
    }

    fn on_grid_press(&mut self, press: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        let wanted = press.button == MouseButton::Right && press.modifiers.shift_key();
        if wanted {
            self.open_at(AnchorTo::Point(press.point));
        }
        wanted
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        self.waker = Some(waker.clone());
    }

    fn on_escape(&mut self, _actions: &mut Vec<OverlayAction>) -> bool {
        let was_open = self.open;
        self.close();
        was_open
    }
}
