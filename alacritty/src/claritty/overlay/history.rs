//! History search palette: find, preview, paste and re-run recorded commands.
//!
//! Opened with the `ToggleHistorySearch` action. It starts out with the commands run in the
//! terminal's current directory, newest first.
//!
//! The palette never touches the database on the UI thread. [`Palette`] holds the state and
//! decides what to load, [`worker`] is the thread that owns the read-only store, and
//! [`HistoryLayer`] carries messages between the two. Every search has a generation number, and
//! results of any generation but the latest are dropped.
//!
//! While it is open, the thread that writes the history tells the layer about new commands
//! ([`Listener`]), and the list is loaded again. Commands of other processes show up with the next
//! search.
//!
//! The thread starts when the palette is first opened. While the palette is closed it has no
//! database open and waits for a message.

use std::path::PathBuf;
use std::sync::Arc;

use egui::{Id, Order, Sense};

use alacritty_terminal::term::Term;

use crate::claritty::overlay::{FrameInfo, GridPress, OverlayAction, OverlayLayer, OverlayWaker};
use crate::claritty::recorder::Listener;
use crate::config::{Action, UiConfig};
use crate::event::EventProxy;

mod model;
mod palette;
mod view;
mod worker;

pub(super) use model::{elide_end, elide_start};
use palette::{Palette, TerminalContext};
use worker::{Request, Worker};

/// How much the terminal behind the palette is dimmed.
const DIM_OPACITY: f32 = 0.45;

pub struct HistoryLayer {
    enabled: bool,

    /// Location of the database.
    path: PathBuf,

    /// The open palette.
    palette: Option<Palette>,

    waker: Option<OverlayWaker>,
    worker: Option<Worker>,

    /// Tells about new commands while the palette is open.
    listener: Option<Arc<Listener>>,

    /// Search generation, kept across openings so results of an earlier one are recognised.
    generation: u64,
}

impl HistoryLayer {
    pub fn new(config: &UiConfig) -> Self {
        Self {
            enabled: config.history.enabled,
            path: config.history.database_path(),
            palette: None,
            waker: None,
            worker: None,
            listener: None,
            generation: 0,
        }
    }

    /// Open or close the palette.
    pub fn toggle(&mut self) {
        if self.palette.is_some() {
            self.close();
        } else {
            // First, so that nothing written since the first search is missed.
            self.listener = self.waker.clone().map(|waker| Listener::new(move || waker.wake()));
            self.palette = Some(Palette::new(self.enabled, self.path.clone(), self.generation));
        }
    }

    /// Hand the requests of the palette to the worker.
    fn flush(&mut self) {
        let Some(palette) = &mut self.palette else { return };
        for request in palette.take_requests() {
            if self.worker.is_none() {
                self.worker =
                    self.waker.clone().and_then(|waker| Worker::spawn(move || waker.wake()));
            }
            if let Some(worker) = &self.worker {
                worker.send(request);
            }
        }
    }
}

impl OverlayLayer for HistoryLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, _frame: &FrameInfo) {
        let Some(palette) = &mut self.palette else { return };

        palette.update_terminal(TerminalContext::new(terminal));
        if self.listener.as_ref().is_some_and(|listener| listener.take_written()) {
            palette.refresh();
        }
        if let Some(worker) = &self.worker {
            while let Some(response) = worker.try_recv() {
                palette.receive(response);
            }
        }
        self.flush();
    }

    fn visible(&self) -> bool {
        self.palette.is_some()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
        let Some(palette) = &mut self.palette else { return };

        // Covers the terminal and what other layers draw on it, and keeps the pointer from both.
        // It moves above other areas of its order when it appears.
        let screen = frame.screen_rect();
        egui::Area::new(Id::unique("history-backdrop"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.allocate_rect(screen, Sense::click_and_drag());
                let color = frame.theme.background.gamma_multiply(DIM_OPACITY);
                ui.painter().rect_filled(screen, 0., color);
            });

        palette.ui(ctx, frame, actions);
        self.flush();
    }

    fn close(&mut self) {
        if let Some(palette) = self.palette.take() {
            self.listener = None;
            self.generation = palette.generation();
            if let Some(worker) = &self.worker {
                worker.send(Request::Close);
            }
        }
    }

    fn on_escape(&mut self, _actions: &mut Vec<OverlayAction>) -> bool {
        let Some(palette) = &mut self.palette else { return false };
        if !palette.step_back() {
            self.close();
        }
        true
    }

    fn captures_keyboard(&self) -> bool {
        self.palette.is_some()
    }

    fn toggle_action(&self) -> Option<Action> {
        Some(Action::ToggleHistorySearch)
    }

    fn on_grid_press(&mut self, _press: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        let open = self.palette.is_some();
        self.close();
        open
    }

    fn config_changed(&mut self, config: &UiConfig) {
        let (enabled, path) = (config.history.enabled, config.history.database_path());
        if (enabled, &path) == (self.enabled, &self.path) {
            return;
        }
        self.enabled = enabled;
        self.path = path;
        if let Some(palette) = &mut self.palette {
            palette.set_source(enabled, self.path.clone());
        }
    }

    fn attach(&mut self, waker: &OverlayWaker) {
        self.waker = Some(waker.clone());
    }
}
