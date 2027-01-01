//! egui overlay drawn on top of the terminal.
//!
//! Claritty's UI (chips on command rows, menus on paths, the history palette, side panels) is
//! drawn with [egui] into Alacritty's own OpenGL context, after the terminal and Alacritty's own
//! overlays (search bar, message bar, hint previews) and before the buffer swap. Every window has
//! its own [`Overlay`], with its own egui context and its own layers.
//!
//! # Writing a layer
//!
//! A feature is an [`OverlayLayer`] in its own file, registered with one line in
//! [`builtin_layers`]. A minimal layer that shows a button below the cursor:
//!
//! ```ignore
//! #[derive(Default)]
//! pub struct HelloLayer {
//!     open: bool,
//!     cursor: Option<Point<usize>>,
//! }
//!
//! impl OverlayLayer for HelloLayer {
//!     fn prepare(&mut self, term: &Term<EventProxy>, frame: &FrameInfo) {
//!         // Runs with the terminal locked: copy out what `ui` needs, nothing more.
//!         self.cursor = frame.grid_to_viewport(term.grid().cursor.point);
//!     }
//!
//!     fn visible(&self) -> bool {
//!         self.open && self.cursor.is_some()
//!     }
//!
//!     fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>) {
//!         let Some(cursor) = self.cursor else { return };
//!         egui::Area::new(egui::Id::unique("hello"))
//!             .fixed_pos(frame.cell_rect(cursor).left_bottom())
//!             .show(ctx, |ui| {
//!                 if ui.button("say hi").clicked() {
//!                     actions.push(OverlayAction::Paste("echo hi".into()));
//!                     actions.push(OverlayAction::Close);
//!                 }
//!             });
//!     }
//!
//!     fn close(&mut self) {
//!         self.open = false;
//!     }
//!
//!     fn on_escape(&mut self, _actions: &mut Vec<OverlayAction>) -> bool {
//!         std::mem::take(&mut self.open)
//!     }
//! }
//! ```
//!
//! All layers of a window share one egui context, so **egui ids are global per window**: prefix
//! every id (`Id::unique("history-list")`, and `.id(..)` on `egui::Window`, which otherwise uses
//! its title) with the name of your layer.
//!
//! To open it from a key binding, add an [`Action`](crate::config::Action) variant and in its
//! handler call `ctx.display().overlay.layer_mut::<HelloLayer>()`, change the layer's state and
//! `ctx.mark_dirty()`. See `Action::ToggleOverlayDemo` for an example. Such a handler can also
//! emit actions itself, with [`Overlay::push_action`].
//!
//! [`OverlayLayer::config_changed`] is called when the configuration was reloaded; the
//! configuration at startup is available in [`builtin_layers`].
//!
//! # Frame lifecycle
//!
//! For every frame Alacritty draws:
//!
//! 1. [`OverlayLayer::prepare`] runs for *every* registered layer, with the terminal locked. This
//!    is the only place a layer can read terminal state. Copy what you need and return; the PTY
//!    reader thread is blocked meanwhile. Layers must not keep references to the terminal.
//! 2. If no layer is [`visible`](OverlayLayer::visible), nothing else happens: egui does not run,
//!    no GL state is touched, and the frame is exactly Alacritty's.
//! 3. Otherwise, after the terminal lock is released, one egui pass runs, calling
//!    [`OverlayLayer::ui`] for each visible layer in registration order (later layers draw on
//!    top), and the result is painted.
//!
//! A frame is only drawn when something changed: terminal output, input, or an egui repaint
//! request. egui's repaint requests (`ctx.request_repaint()`, `request_repaint_after`, hover
//! animations, text cursor blinking) go through Alacritty's scheduler, so an idle overlay does not
//! redraw.
//!
//! Each frame is drawn completely, but the compositor is only told about what changed: where
//! shapes differ from those of the last frame, and what the terminal reports. Set
//! `debug.full_overlay_damage` to rule that out as the reason for something stale on the screen.
//!
//! Since [`visible`](OverlayLayer::visible) is asked after `prepare`, a layer can decide in
//! `prepare` whether it shows anything. Its `visible()` is then `false` until a frame was drawn,
//! so whatever opens it has to mark the window dirty, and keys typed before that frame go to the
//! terminal.
//!
//! ## Work in other threads
//!
//! Layers get an [`OverlayWaker`] through [`OverlayLayer::attach`]. A thread that finished
//! something for a layer stores the result and calls [`OverlayWaker::wake`], which causes a frame,
//! whether or not a layer is visible. `ctx.request_repaint()` works from other threads as well,
//! but only while a layer is visible, and `request_repaint_after` does not wait there.
//!
//! A hidden layer that wants to show itself later returns the time left from
//! [`OverlayLayer::wake_after`].
//!
//! # Coordinates
//!
//! egui works in logical points, the terminal in physical pixels and grid cells. [`FrameInfo`]
//! converts: [`FrameInfo::cell_rect`] and [`FrameInfo::span_rect`] give the rectangle of a cell
//! or a run of cells on a viewport line, [`FrameInfo::cell_at`] goes back. Grid points (which
//! stay attached to text while scrolling) convert with [`FrameInfo::grid_to_viewport`].
//!
//! # Input
//!
//! While at least one layer is visible, window events go to egui first:
//!
//! - **Pointer**: events over an egui area (anything a layer drew with `egui::Area`,
//!   `egui::Window`, a popup, ... except in the `Background` order) and drags that started in
//!   egui go to egui only. Everything else goes to the terminal as before, and drags that started
//!   in the terminal stay with the terminal.
//! - **Hovering the terminal** does not cause frames by itself. Every layer, visible or not, is
//!   told through [`OverlayLayer::on_pointer_change`] when the pointer enters another cell, or
//!   anything else in [`PointerState`] changes, and returns `true` if that needs a frame. In that
//!   frame [`FrameInfo::pointer`] is the cell under the pointer.
//! - **Covering the terminal**: what a layer paints in egui's `Background` order does not take
//!   pointer input. [`OverlayLayer::covers`] tells the layers registered after it which cells are
//!   hidden that way; they find the answer in [`FrameInfo::pointer_covered`].
//!   Whole columns at the right edge are announced with [`OverlayLayer::reserved_columns`], for
//!   others to not draw there.
//! - **Clicking the terminal**: every layer, visible or not, is offered presses on grid cells
//!   through [`OverlayLayer::on_grid_press`] before the terminal handles them. A layer that wants
//!   clicks without taking anything away from text selection uses [`OverlayLayer::on_grid_click`]
//!   instead: the terminal gets the press as usual, and the click is offered when the button is
//!   released without the pointer having moved. The conditions are those of Alacritty's own hints.
//!   [`GridPress::clicks`] tells the second press of a double click from others. A layer that
//!   consumes it keeps the terminal from selecting a word; the third one still selects the line.
//!   A layer that waits for something to know whether it wants a press says so in
//!   [`OverlayLayer::is_undecided`]. The press is offered again after the next frame, and goes to
//!   the terminal if that takes too long or the user does something else.
//! - **Links**: text a layer returns from [`OverlayLayer::link`] is underlined by the terminal,
//!   exactly like Alacritty's hints, and gets their mouse cursor. No layer has to be visible for
//!   that.
//! - **Keyboard**: goes to the layer that owns it (see below), otherwise to the terminal, Tab
//!   included. Repeats and the release of a key always follow its press. If the press made its
//!   layer close or give up the keyboard, they are dropped; holding Enter in a menu does not
//!   press Enter in the shell. Repeats of Enter and Space do not reach a layer unless a text
//!   field has focus.
//! - **Escape**: offered to visible layers first, whether or not they own the keyboard, from top
//!   to bottom as seen on the screen, through [`OverlayLayer::on_escape`]; the first one
//!   returning `true` consumes it.
//! - **Paste** (`Ctrl+V`, `Ctrl+Shift+V`, `Shift+Insert`) into a focused text field uses
//!   Alacritty's clipboard; egui's copy goes to Alacritty's clipboard as well.
//! - Window events like resize, scale factor and focus changes always reach both.
//!
//! # Keyboard focus
//!
//! At most one layer owns the keyboard: the topmost visible layer that returns `true` from
//! [`OverlayLayer::captures_keyboard`], otherwise the layer containing the focused widget. Only
//! the owner sees key, text, IME and paste events in `ctx.input(..)`; widgets of other layers lose
//! their focus. "Topmost" is what the user sees: layers are compared by their topmost egui area,
//! and one that just opened is above the others. (`ctx.input(|i| i.keys_down)` and modifiers are
//! not filtered.)
//!
//! A layer takes keyboard focus by focusing a widget, typically a text field when it opens:
//! `response.request_focus()`. It gives it back with `response.surrender_focus()`, or by
//! hiding. Tab moves between widgets while the layer owns the keyboard. Clicking a text field
//! focuses it, clicking into the terminal (outside of egui areas) gives the keyboard back to the
//! terminal. A modal layer that wants keys without a focused widget (arrow keys in a menu)
//! returns `true` from `captures_keyboard`.
//!
//! Focus only exists once the layer was drawn. Keys pressed between opening a layer and its
//! first frame go to the terminal unless `captures_keyboard` is `true`, so a layer that opens
//! with a focused text field should return `true` at least until it requested focus. Input
//! captured that early is replayed once the text field exists.
//!
//! Key bindings of the terminal do not run while a layer owns the keyboard, except the one that
//! toggles it, see [`OverlayLayer::toggle_action`].
//!
//! # Look
//!
//! The egui style is derived from the terminal colors, see [`Theme`], which every layer also
//! gets through [`FrameInfo::theme`]. What is active is in [`Theme::accent`]. Its monospace font follows the terminal's current font size.
//! `TextStyle::Monospace` uses the configured terminal font
//! when fontconfig can find it as a TrueType/OpenType file, egui's bundled monospace font
//! otherwise.

use std::any::Any;
use std::num::NonZeroUsize;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;
use std::time::Duration;
use std::{mem, thread};

use glow::HasContext;
use glutin::context::PossiblyCurrentContext;
use glutin::display::{GetGlDisplay, GlDisplay};
use log::{error, info, trace};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{Modifiers, MouseButton};
use winit::keyboard::{Key, ModifiersState, PhysicalKey};
use winit::window::CursorIcon;

use crossfont::Size as FontSize;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::Point;
use alacritty_terminal::term::guard::GuardKey;
use alacritty_terminal::term::{ClipboardType, Term, TermMode};
use claritty_core::BlockId;

use crate::claritty::remote::files::Files;
use crate::claritty::row_offsets::RowOffsets;
use crate::config::font::Font;
use crate::config::{Action, UiConfig};
use crate::display::SizeInfo;
use crate::display::damage::DamageTracker;
use crate::display::window::Window;
use crate::event::{Event, EventProxy, EventType};
use crate::input::{ActionContext, Processor};
use crate::scheduler::{Scheduler, TimerId, Topic};

mod blocks;
mod completion;
mod context;
mod damage;
mod demo;
mod frame;
mod gl_state;
mod guides;
mod history;
mod icons;
mod input;
mod links;
mod map;
mod notices;
mod parts;
mod production;
mod status_bar;
mod table;
mod theme;

pub use blocks::{BlocksConfig, BlocksLayer, copy_last_output, jump_to_prompt};
pub use completion::Completion;
pub use demo::DemoLayer;
pub use frame::FrameInfo;
pub use history::HistoryLayer;
pub use input::handle_window_event;
pub use links::Links;
pub use map::{MapMode, jump_to_failed};
pub use notices::NoticesLayer;
pub use status_bar::{BarPosition, StatusBarConfig, StatusBarLayer, notify};
pub use table::toggle_table_panel;
pub use theme::{OverlayConfig, Theme};

use completion::CompletionLayer;
use context::ContextLayer;
use damage::{PxRect, ShapeDamage};
use gl_state::SavedGlState;
use guides::GuidesLayer;
use input::DeferredPress;
use links::LinksLayer;
use links::kube::marks::MarksLayer;
use map::MapLayer;
use production::ProductionLayer;
use table::{RowRequest, TableLayer};

/// Repaint delays above this are treated as "no repaint needed".
const MAX_REPAINT_DELAY: Duration = Duration::from_secs(60 * 60);

/// Cells of the viewport in reading order. Rows in between are covered entirely.
pub type CellRange = RangeInclusive<Point<usize>>;

/// Layers every window starts with.
///
/// Feature layers register here, one line each. Later ones are drawn on top, and know what
/// earlier ones [cover](OverlayLayer::covers).
fn builtin_layers(config: &UiConfig) -> Vec<Box<dyn OverlayLayer>> {
    let files = Files::for_window(config);
    let mut layers: Vec<Box<dyn OverlayLayer>> = vec![
        // First, as the others have to keep clear of it.
        Box::new(MapLayer::new(config)),
        // Below the decorations of blocks.
        Box::new(GuidesLayer::default()),
        Box::new(BlocksLayer::new(config)),
        Box::new(MarksLayer::new(config)),
        Box::new(ContextLayer::new(config)),
        Box::new(ProductionLayer::default()),
        Box::new(LinksLayer::new(config, files.clone())),
        Box::new(CompletionLayer::new(config, files.clone())),
        Box::new(StatusBarLayer::new(config)),
        Box::new(NoticesLayer::new(files)),
        Box::new(TableLayer::new(config)),
        Box::new(HistoryLayer::new(config)),
    ];
    if config.debug.overlay_demo {
        layers.push(Box::new(DemoLayer::default()));
    }
    layers
}

/// A piece of overlay UI.
///
/// See the [module documentation](self) for the frame lifecycle, input and focus rules.
pub trait OverlayLayer: Any {
    /// Copy what [`Self::ui`] needs out of the terminal.
    ///
    /// Called for every registered layer on every frame, visible or not, with the terminal
    /// locked. Keep it cheap, and return early when there is nothing to do.
    fn prepare(&mut self, _terminal: &Term<EventProxy>, _frame: &FrameInfo) {}

    /// Whether the layer currently shows anything.
    ///
    /// egui only runs while at least one layer is visible.
    fn visible(&self) -> bool;

    /// Build the UI for this frame.
    ///
    /// Use `egui::Area`/`egui::Window` (not panels, which would cover the terminal), positioned
    /// with [`FrameInfo`]. Requests for things outside of egui go into `actions`; they are carried
    /// out after the frame.
    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, actions: &mut Vec<OverlayAction>);

    /// Hide the layer. Called for [`OverlayAction::Close`].
    fn close(&mut self) {}

    /// Escape was pressed while this layer was visible. Return `true` to consume it (usually
    /// after hiding), `false` to pass it on to the next layer and eventually the terminal.
    fn on_escape(&mut self, _actions: &mut Vec<OverlayAction>) -> bool {
        false
    }

    /// Whether this layer wants the keyboard while it is visible, even without a focused widget.
    fn captures_keyboard(&self) -> bool {
        false
    }

    /// The action whose key binding opens and closes this layer.
    ///
    /// Key bindings do not run while a layer owns the keyboard. This is the exception: pressing
    /// a key bound to it calls [`Self::close`], and holding it down does not toggle repeatedly.
    fn toggle_action(&self) -> Option<Action> {
        None
    }

    /// Something in [`PointerState`] changed. Return `true` to draw a frame.
    ///
    /// `moved` is set if the cell did, which is all that layers without interest in modifiers and
    /// the like have to look at. Nothing is drawn for a pointer moving over the terminal unless a
    /// layer asks for it here, so return `true` only if the frame would look different.
    ///
    /// Also called while the layer is hidden, so it can show itself in [`Self::prepare`].
    fn on_pointer_change(&mut self, _pointer: &PointerState, _moved: bool) -> bool {
        false
    }

    /// Whether the terminal cell is taken by something this layer paints in egui's background
    /// order, which lets the pointer through. Asked after [`Self::prepare`].
    ///
    /// Layers registered later find the answer for the cell under the pointer in
    /// [`FrameInfo::pointer_covered`], and for presses in [`GridPress::covered`]. Clicks still
    /// arrive in [`Self::on_grid_click`], consume them there if they must not do anything to the
    /// text below.
    fn covers(&self, _cell: Point<usize>) -> bool {
        false
    }

    /// The directory named by something this layer paints over a cell. Asked if the layer
    /// [covers](Self::covers) the cell under the pointer.
    ///
    /// The links make it one of theirs, see [`FrameInfo::chip_directory`].
    fn directory_at(&self, _cell: Point<usize>, _frame: &FrameInfo) -> Option<ChipDirectory> {
        None
    }

    /// Columns at the right edge this layer covers in this frame. Asked after [`Self::prepare`].
    ///
    /// Layers registered later find the most of them in [`FrameInfo::reserved_columns`].
    fn reserved_columns(&self) -> usize {
        0
    }

    /// A mouse button was pressed on a terminal cell, before the terminal handles it.
    ///
    /// Offered to every layer, hidden ones included, topmost first. Return `true` to consume the
    /// press: neither the terminal nor egui sees it or its release, and widgets lose keyboard
    /// focus.
    fn on_grid_press(&mut self, _press: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        false
    }

    /// Whether it is not known yet if the layer wants a press it did not consume, and will be in a
    /// moment.
    ///
    /// Then the press is offered again with [`Self::on_grid_press`] after the next frames, for a
    /// short time. The terminal gets it if no layer consumes it.
    fn is_undecided(&self, _press: &GridPress) -> bool {
        false
    }

    /// The terminal was clicked with the left mouse button.
    ///
    /// Offered when the button is released, to all layers like [`Self::on_grid_press`], if the
    /// pointer did not move since the press, the press did not clear a selection and was not part
    /// of a double click, and the application did not get it. The terminal handled the press and
    /// will handle the release. Return `true` to consume the click, so it does not trigger one of
    /// Alacritty's hints as well.
    fn on_grid_click(&mut self, _click: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        false
    }

    /// A key was pressed or repeats, and no layer owns the keyboard. Return `true` to consume it.
    ///
    /// Offered to every layer, hidden ones included, topmost first, before key bindings and the
    /// terminal. The `actions` are carried out right away, so before the next key.
    fn on_key(&mut self, _key: &KeyPress<'_>, _actions: &mut Vec<OverlayAction>) -> bool {
        false
    }

    /// The terminal got a key press or a turn of the mouse wheel, whatever it does with it. Return
    /// `true` to draw a frame.
    ///
    /// Told to every layer, hidden ones included. Pressing only a modifier does not count.
    fn on_terminal_input(&mut self) -> bool {
        false
    }

    /// Draw another frame after some time, even if nothing happens. Asked for every frame.
    ///
    /// Unlike egui's `request_repaint_after` this works while the layer is hidden. The latest
    /// answer replaces earlier ones.
    fn wake_after(&self) -> Option<Duration> {
        None
    }

    /// Text to show as a link, asked after [`Self::prepare`]. The first layer with one wins.
    fn link(&self) -> Option<&CellRange> {
        None
    }

    /// Whether nobody checked that there is something behind [`Self::link`]. It looks different then.
    fn link_is_tentative(&self) -> bool {
        false
    }

    /// The configuration was reloaded.
    fn config_changed(&mut self, _config: &UiConfig) {}

    /// Called once, before anything else: keep a clone of `waker` to redraw from other threads.
    fn attach(&mut self, _waker: &OverlayWaker) {}
}

/// A directory on this machine shown on top of the terminal, see [`OverlayLayer::directory_at`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChipDirectory {
    pub path: String,
    /// Columns it takes on the line of the cell.
    pub columns: Range<usize>,
}

/// The pointer and what decides about its meaning, see [`OverlayLayer::on_pointer_change`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PointerState {
    /// Viewport cell, `None` while the pointer is over the overlay or outside of the grid.
    pub cell: Option<Point<usize>>,
    pub modifiers: ModifiersState,
    /// The application in the terminal asked for mouse events.
    pub mouse_mode: bool,
    /// A mouse button is held that was pressed in the terminal.
    pub dragging: bool,
    /// The mouse cursor was hidden by typing and is about to show again.
    pub cursor_hidden: bool,
}

/// Mouse press or click on a cell of the terminal, see [`OverlayLayer::on_grid_press`] and
/// [`OverlayLayer::on_grid_click`].
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code, reason = "API for feature layers, not all used by the demo")]
pub struct GridPress {
    pub button: MouseButton,
    /// Presses of this button in quick succession, this one included: 2 for a double click. The
    /// terminal starts over after 3. Always 1 for what the application in the terminal gets.
    pub clicks: u8,
    pub modifiers: ModifiersState,
    /// Viewport cell, line `0` is the topmost visible line.
    pub cell: Point<usize>,
    /// The same cell as a grid point, which stays attached to its text while scrolling.
    pub point: Point,
    /// Pointer position in egui points.
    pub position: egui::Pos2,
    /// The application in the terminal asked for mouse events. Leave such presses alone unless
    /// Shift is held, which is how users bypass mouse reporting.
    pub mouse_mode: bool,
    /// A layer below paints something over the cell, see [`OverlayLayer::covers`].
    pub covered: bool,
}

/// A key, see [`OverlayLayer::on_key`].
#[derive(Debug, Clone, Copy)]
pub struct KeyPress<'a> {
    pub key: &'a Key,
    /// What it types, with Shift and the like.
    pub text: Option<&'a str>,
    pub modifiers: ModifiersState,
    pub is_repeat: bool,
    /// It is bound to [`Action::AcceptPath`].
    pub is_accept: bool,
}

/// Redraws the window from any thread, for layers that wait for work done in the background.
///
/// Store the result where the layer finds it (a channel, a mutex), then call [`Self::wake`]. The
/// next frame runs [`OverlayLayer::prepare`], also while no layer is visible.
#[derive(Debug, Clone)]
pub struct OverlayWaker(EventProxy);

impl OverlayWaker {
    pub fn wake(&self) {
        self.0.send_event(EventType::OverlayRepaint);
    }
}

/// Something a layer wants done outside of egui.
#[derive(Debug, Clone)]
pub enum OverlayAction {
    /// Write raw bytes to the PTY, unfiltered: a `\r` runs what is at the prompt.
    ///
    /// Like typing, this clears the selection and scrolls to the bottom.
    WriteToPty(Vec<u8>),

    /// Put text at the prompt without running it.
    ///
    /// Always goes to the PTY, also while Alacritty's search is open. Clears the selection and
    /// scrolls to the bottom. Control characters (escape sequences included) are removed, and so
    /// are line breaks at the end. What happens to the other line breaks and tabs depends on the
    /// application:
    ///
    /// - With bracketed paste (all common shells at their prompt) they are kept, and the shell
    ///   inserts them literally.
    /// - Without it they are indistinguishable from the Enter and Tab keys, so each run of them
    ///   becomes one space. Nothing runs, but a multi-line script is no longer the same script.
    Paste(String),

    /// Press Backspace a number of times and type text, if the command line still is `line` up to the
    /// cursor. There must be no control characters in the text.
    Type { line: String, delete: usize, text: String },

    /// Put text on the system clipboard.
    CopyToClipboard(String),

    /// Scroll the terminal viewport.
    Scroll(Scroll),

    /// Start a program detached from the terminal, in the shell's working directory.
    #[allow(dead_code, reason = "API for feature layers, not used by the demo")]
    Spawn { program: String, args: Vec<String> },

    /// Open the history palette, or close it.
    ToggleHistory,

    /// Show the table a command printed in a panel, see [`table`].
    OpenTable(BlockId),

    /// Do something with a link in a row of output, or open its menu.
    UseRow(RowRequest),

    /// There was none for an earlier [`Self::UseRow`].
    NothingInRow { is_menu: bool },

    /// Hide the layer that emitted this, through [`OverlayLayer::close`].
    ///
    /// Has no effect in [`Overlay::push_action`], which is not called by a layer.
    Close,
}

/// The overlay of one window.
pub struct Overlay {
    layers: Vec<Box<dyn OverlayLayer>>,

    /// egui context and input state, created the first time a layer is visible.
    runtime: Option<Runtime>,

    /// GL painter, created on the first visible frame.
    painter: Option<GlPainter>,

    /// Frame geometry prepared under the terminal lock for the frame being drawn.
    frame: Option<FrameInfo>,

    theme: Theme,
    font: Font,

    /// Actions emitted by layers, executed after the frame.
    pending: Vec<OverlayAction>,

    /// What was drawn in the last frame, to find out what changed.
    shapes: ShapeDamage,

    /// Damage the whole window in every frame, for debugging.
    full_damage: bool,

    /// Layers drawn in the last frame, one bit each.
    drawn_layers: u64,

    /// The mouse cursor icon needs to be recomputed by the terminal.
    reset_mouse_cursor: bool,

    /// Overlay could not be initialized, do not try again.
    failed: bool,

    /// Last known pointer position in the window, physical pixels.
    pointer: Option<PhysicalPosition<f64>>,

    /// Pointer was over an egui area at the last pointer event.
    pointer_over: bool,

    /// Mouse buttons whose press went to egui.
    pointer_grab: u8,

    /// Active touches that started on egui.
    touch_grab: Vec<u64>,

    /// Mouse buttons whose press on the grid was consumed by a layer.
    grid_grab: u8,

    /// Press on the grid that waits for a layer to decide.
    deferred: Option<DeferredPress>,

    /// Pointer at the last pointer event.
    pointer_state: PointerState,

    /// One of Alacritty's own hints is highlighted under the pointer, set before
    /// [`Self::prepare`].
    pub terminal_hint: bool,

    /// Text to show as a link in the frame being drawn.
    link: Option<CellRange>,

    /// See [`OverlayLayer::link_is_tentative`].
    link_is_tentative: bool,

    /// The link changed, so the mouse cursor may have to.
    link_changed: bool,

    /// Keys whose press the overlay got, so repeats and the release do not go to the terminal,
    /// with the layer owning the keyboard at that time.
    captured_keys: Vec<(PhysicalKey, Option<usize>)>,

    /// Layers in the last frame, topmost first.
    stacking: Vec<usize>,

    /// Layer whose widget has egui's keyboard focus.
    focus_owner: Option<usize>,

    /// Handed to layers, set once the window has an event proxy.
    waker: Option<OverlayWaker>,

    /// Keyboard modifiers, tracked even while hidden.
    modifiers: Modifiers,

    /// egui missed window events since it last ran.
    out_of_sync: bool,
}

/// egui state that lives as long as the window, once created.
struct Runtime {
    ctx: egui::Context,
    state: egui_winit::State,
}

struct GlPainter {
    painter: egui_glow::Painter,
    srgb_framebuffer: bool,
}

impl Overlay {
    pub fn new(config: &UiConfig) -> Self {
        Self {
            layers: builtin_layers(config),
            theme: Theme::from_config(config),
            font: config.font.clone(),
            runtime: None,
            painter: None,
            frame: None,
            pending: Vec::new(),
            shapes: ShapeDamage::default(),
            full_damage: config.debug.full_overlay_damage,
            drawn_layers: 0,
            reset_mouse_cursor: false,
            failed: false,
            pointer: None,
            pointer_over: false,
            pointer_grab: 0,
            touch_grab: Vec::new(),
            grid_grab: 0,
            deferred: None,
            pointer_state: PointerState::default(),
            terminal_hint: false,
            link: None,
            link_is_tentative: false,
            link_changed: false,
            captured_keys: Vec::new(),
            stacking: Vec::new(),
            focus_owner: None,
            waker: None,
            modifiers: Modifiers::default(),
            out_of_sync: true,
        }
    }

    /// Connect the overlay to the event loop.
    pub fn attach(&mut self, event_proxy: EventProxy) {
        let waker = OverlayWaker(event_proxy);
        for layer in &mut self.layers {
            layer.attach(&waker);
        }
        self.waker = Some(waker);
    }

    /// Tell which process the shell in the terminal is.
    pub fn set_shell(&mut self, shell: u32) {
        if let Some(notices) = self.layer_mut::<NoticesLayer>() {
            notices.files().set_shell(shell);
        }
    }

    /// Queue an action from outside of a layer, like a key binding handler.
    #[allow(dead_code, reason = "API for feature layers, not used by the demo")]
    pub fn push_action(&mut self, action: OverlayAction) {
        self.pending.push(action);
    }

    /// Visible layers, topmost first.
    ///
    /// Layers are ordered by the topmost egui area each one showed in the last frame. Layers that
    /// were not drawn yet are above those, the last registered one first.
    fn visible_top_down(&self) -> Vec<usize> {
        let new = (0..self.layers.len()).rev().filter(|index| !self.stacking.contains(index));
        new.chain(self.stacking.iter().copied())
            .filter(|&index| self.layers.get(index).is_some_and(|layer| layer.visible()))
            .collect()
    }

    /// The one layer that gets keyboard input, if any; without one it goes to the terminal.
    ///
    /// This is the topmost visible layer that captures the keyboard, otherwise the visible layer
    /// whose widget has focus.
    fn keyboard_owner(&self) -> Option<usize> {
        let visible = self.visible_top_down();
        visible
            .iter()
            .copied()
            .find(|&index| self.layers[index].captures_keyboard())
            .or_else(|| self.focus_owner.filter(|owner| visible.contains(owner)))
    }

    /// Offer Escape to the visible layers.
    fn escape(&mut self) -> bool {
        for index in self.visible_top_down() {
            let mut actions = Vec::new();
            let layer = self.layers[index].as_mut();
            let consumed = layer.on_escape(&mut actions);
            finish_actions(layer, actions, &mut self.pending);
            if consumed {
                return true;
            }
        }
        false
    }

    /// Offer a key to all layers, returns whether one consumed it and what it wants done.
    fn key_press(&mut self, key: &KeyPress<'_>) -> (bool, Vec<OverlayAction>) {
        let earlier = mem::take(&mut self.pending);
        let consumed = self.offer_top_down(|layer, actions| layer.on_key(key, actions));
        (consumed, mem::replace(&mut self.pending, earlier))
    }

    /// Offer a mouse press on the grid to all layers.
    fn grid_press(&mut self, press: &GridPress) -> bool {
        let consumed = self.offer_top_down(|layer, actions| layer.on_grid_press(press, actions));
        if consumed {
            // egui does not see the press, which would have unfocused its widgets.
            self.clear_focus();
        }
        consumed
    }

    /// Offer a click on the grid to all layers.
    fn grid_click(&mut self, click: &GridPress) -> bool {
        self.offer_top_down(|layer, actions| layer.on_grid_click(click, actions))
    }

    /// Offer something to all layers until one consumes it, visible ones first.
    fn offer_top_down(
        &mut self,
        mut offer: impl FnMut(&mut dyn OverlayLayer, &mut Vec<OverlayAction>) -> bool,
    ) -> bool {
        let visible = self.visible_top_down();
        let hidden = (0..self.layers.len()).rev().filter(|index| !visible.contains(index));
        for index in visible.iter().copied().chain(hidden) {
            let mut actions = Vec::new();
            let layer = self.layers[index].as_mut();
            let consumed = offer(layer, &mut actions);
            finish_actions(layer, actions, &mut self.pending);
            if consumed {
                return true;
            }
        }
        false
    }

    /// Text to show as a link in the frame being drawn.
    pub fn link(&self) -> Option<&CellRange> {
        self.link.as_ref()
    }

    /// Whether nobody checked that the link leads somewhere.
    pub fn link_is_tentative(&self) -> bool {
        self.link_is_tentative
    }

    /// Take keyboard focus away from egui's widgets.
    fn clear_focus(&mut self) {
        self.focus_owner = None;
        if let Some(runtime) = &self.runtime {
            runtime.ctx.memory_mut(|memory| memory.stop_text_input());
        }
    }

    /// The first layer of type `L`.
    pub fn layer_mut<L: OverlayLayer>(&mut self) -> Option<&mut L> {
        self.layers.iter_mut().find_map(|layer| (layer.as_mut() as &mut dyn Any).downcast_mut())
    }

    /// Where the status bar needs a row of the window, if it is shown.
    pub fn status_bar_position(&mut self) -> Option<BarPosition> {
        self.layer_mut::<StatusBarLayer>()?.position()
    }

    /// Whether any layer is visible.
    pub fn is_visible(&self) -> bool {
        self.layers.iter().any(|layer| layer.visible())
    }

    /// Whether the event loop has work for [`process_pending`].
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
            || self.reset_mouse_cursor
            || self.link_changed
            || self.deferred.is_some()
    }

    /// Apply a new configuration.
    pub fn update_config(&mut self, config: &UiConfig) {
        if config.debug.overlay_demo != self.layer_mut::<DemoLayer>().is_some() {
            if config.debug.overlay_demo {
                let mut demo = DemoLayer::default();
                if let Some(waker) = &self.waker {
                    demo.attach(waker);
                }
                self.layers.push(Box::new(demo));
            } else {
                self.layers.retain(|layer| !(layer.as_ref() as &dyn Any).is::<DemoLayer>());

                // Layers are remembered by index.
                self.stacking.clear();
                self.clear_focus();
                for (_, owner) in &mut self.captured_keys {
                    *owner = None;
                }
                if self.drawn_layers != 0 {
                    self.drawn_layers = u64::MAX;
                }
            }
        }

        self.full_damage = config.debug.full_overlay_damage;
        for layer in &mut self.layers {
            layer.config_changed(config);
        }

        let theme = Theme::from_config(config);
        let font_changed =
            config.font.normal() != self.font.normal() || config.font.bold() != self.font.bold();
        if let Some(runtime) = &self.runtime {
            if theme != self.theme {
                runtime.ctx.all_styles_mut(|style| theme.apply(style));
            }
            if font_changed {
                runtime.ctx.set_fonts(theme::font_definitions(&config.font));
            }
        }
        self.theme = theme;
        self.font = config.font.clone();
    }

    /// Let layers copy what they need out of the terminal.
    ///
    /// Called with the terminal locked, right before the frame is drawn.
    pub fn prepare(
        &mut self,
        terminal: &Term<EventProxy>,
        size: &SizeInfo,
        row_offsets: &RowOffsets,
        scale_factor: f64,
        font_size: FontSize,
        search_active: bool,
    ) {
        trace!("Drawing a frame");
        if self.layers.is_empty() {
            return;
        }

        // The font size can be changed at runtime, and includes the scale factor.
        let font_size = font_size.as_px() / scale_factor as f32;
        if self.theme.monospace.size != font_size {
            self.theme.monospace.size = font_size;
            if let Some(runtime) = &self.runtime {
                runtime.ctx.all_styles_mut(|style| self.theme.apply(style));
            }
        }

        let display_offset = terminal.grid().display_offset();
        let mut frame =
            FrameInfo::new(size, scale_factor as f32, display_offset, self.theme.clone());
        frame.row_offsets.clone_from(row_offsets);
        // A layer may have appeared under the pointer.
        let covered = self.is_visible()
            && self
                .pointer
                .zip(self.runtime.as_ref())
                .is_some_and(|(position, runtime)| runtime.is_over(position, scale_factor));
        frame.search_active = search_active;
        frame.pointer = self.pointer_cell(size, row_offsets).filter(|_| !covered);
        frame.terminal_hint = self.terminal_hint;
        for layer in &mut self.layers {
            layer.prepare(terminal, &frame);
            if let Some(cell) = frame.pointer.filter(|cell| layer.covers(*cell)) {
                frame.pointer_covered = true;
                frame.chip_directory = layer.directory_at(cell, &frame);
            }
            frame.reserved_columns = frame.reserved_columns.max(layer.reserved_columns());
        }
        let layer = self.layers.iter().find(|layer| layer.link().is_some());
        self.link_is_tentative = layer.is_some_and(|layer| layer.link_is_tentative());
        let link = layer.and_then(|layer| layer.link());
        if link != self.link.as_ref() {
            self.link = link.cloned();
            self.link_changed = true;
        }
        self.frame = Some(frame);
    }

    /// Run egui and paint the visible layers.
    ///
    /// Called at the end of [`Display::draw`](crate::display::Display::draw), with the window's
    /// context current, after everything else is drawn and before the buffer swap.
    pub fn draw(
        &mut self,
        window: &mut Window,
        context: &PossiblyCurrentContext,
        size: &SizeInfo,
        damage: &mut DamageTracker,
        scheduler: &mut Scheduler,
    ) {
        let frame = self.frame.take();
        if !self.is_visible() {
            if self.drawn_layers != 0 {
                self.hide();
            }
            let changed = self.shapes.clear();
            self.add_damage(&changed, size, damage);
            self.schedule_repaint(self.wake_after(), window, scheduler);
            return;
        }

        let Some(frame) = frame.filter(|_| !self.failed) else { return };

        self.sync(window.winit_window());
        let owner = self.keyboard_owner();
        if owner.is_none() || self.focus_owner != owner {
            // Another layer took the keyboard.
            self.clear_focus();
        }
        let visible_layers = layer_mask(&self.layers);
        let runtime = self.runtime.as_mut().expect("runtime was just created");

        let mut raw_input = runtime.state.take_egui_input(window.winit_window());
        raw_input.screen_rect = Some(frame.screen_rect());
        if let Some(viewport) = raw_input.viewports.get_mut(&egui::ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(frame.pixels_per_point);
        }

        // Hold back input that only works after another frame.
        let layer_opened = visible_layers & !self.drawn_layers != 0;
        let held_input = hold_input(&mut raw_input.events, layer_opened);
        self.drawn_layers = visible_layers;

        // Run the layers.
        let mut actions = mem::take(&mut self.pending);
        let layers = &mut self.layers;
        let pass = run_layers(&runtime.ctx, raw_input, layers, &frame, owner, &mut actions);
        let mut output = pass.output;
        self.stacking = pass.stacking;
        self.focus_owner = pass.focus_owner;

        // Things egui wants from the platform.
        for command in mem::take(&mut output.platform_output.commands) {
            match command {
                egui::OutputCommand::CopyText(text) => {
                    actions.push(OverlayAction::CopyToClipboard(text));
                },
                command => log::debug!("Overlay ignores {}", command_name(&command)),
            }
        }
        let scale_factor = window.scale_factor;
        if self.pointer_over && !self.pointer.is_some_and(|pos| runtime.is_over(pos, scale_factor))
        {
            // What was under the pointer is gone.
            self.pointer_over = false;
            self.reset_mouse_cursor = true;
        } else if self.pointer_over {
            window.set_mouse_cursor(cursor_icon(output.platform_output.cursor_icon));
        }
        if let Some(ime) = &output.platform_output.ime {
            let rect = output.pixels_per_point * ime.cursor_rect;
            window.winit_window().set_ime_cursor_area(
                PhysicalPosition::new(rect.min.x, rect.min.y),
                PhysicalSize::new(rect.width(), rect.height()),
            );
        }
        self.pending = actions;

        // Schedule egui's next repaint through Alacritty's scheduler.
        let repaint_delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
        // Run again right away to deliver held input, or if a layer opened or closed itself.
        let repaint_delay = if held_input.is_empty() && layer_mask(layers) == visible_layers {
            repaint_delay
        } else {
            Duration::ZERO
        };
        runtime.state.egui_input_mut().events.extend(held_input);
        let ppp = output.pixels_per_point;
        let changed = self.shapes.update(&output.shapes, &output.textures_delta, &frame);
        let primitives = runtime.ctx.tessellate(mem::take(&mut output.shapes), ppp);

        self.add_damage(&changed, size, damage);

        let repaint_delay = self.wake_after().map_or(repaint_delay, |wake| wake.min(repaint_delay));
        self.schedule_repaint(Some(repaint_delay), window, scheduler);
        let Some(runtime) = &mut self.runtime else { return };

        // Paint.
        let screen_size = [frame.width as u32, frame.height as u32];
        unsafe {
            let new_gl = self.painter.is_none().then(|| GlFunctions::load(context));
            let srgb_framebuffer = match (&self.painter, &new_gl) {
                (Some(gl), _) => gl.srgb_framebuffer,
                (None, Some(gl)) => gl.srgb_framebuffer,
                (None, None) => false,
            };
            let saved = SavedGlState::save(srgb_framebuffer);

            if let Some(gl) = new_gl {
                match GlPainter::new(gl) {
                    Ok(painter) => {
                        runtime.state.set_max_texture_side(painter.painter.max_texture_side());
                        self.painter = Some(painter);
                    },
                    Err(err) => {
                        error!("Could not create the overlay painter, overlay disabled: {err}");
                        self.failed = true;
                        output.textures_delta.clear();
                    },
                }
            }

            if let Some(gl) = &mut self.painter {
                gl.painter.paint_and_update_textures(
                    screen_size,
                    ppp,
                    &primitives,
                    &mut output.textures_delta,
                );
            }

            saved.restore();
            debug_assert_eq!(SavedGlState::save(srgb_framebuffer), saved);
        }
    }

    /// Tell the compositor what egui changed.
    fn add_damage(&self, changed: &[PxRect], size: &SizeInfo, damage: &mut DamageTracker) {
        for &(x, y, width, height) in changed {
            damage.frame().add_viewport_rect(size, x, y, width, height);
        }
        if self.full_damage {
            damage.frame().mark_fully_damaged();
        }
    }

    /// When the first of the layers wants another frame, or a deferred press has to be settled.
    fn wake_after(&self) -> Option<Duration> {
        let deferred = self.deferred.as_ref().map(DeferredPress::remaining);
        self.layers.iter().filter_map(|layer| layer.wake_after()).chain(deferred).min()
    }

    /// Draw the next frame after some time, replacing what was scheduled before.
    fn schedule_repaint(
        &self,
        delay: Option<Duration>,
        window: &Window,
        scheduler: &mut Scheduler,
    ) {
        let timer_id = TimerId::new(Topic::Overlay, window.id());
        scheduler.unschedule(timer_id);
        if let Some(delay) = delay.filter(|delay| *delay < MAX_REPAINT_DELAY) {
            let event = Event::new(EventType::OverlayRepaint, window.id());
            scheduler.schedule(event, delay, false, timer_id);
        }
    }

    /// Clean up after the last visible layer disappeared.
    fn hide(&mut self) {
        self.drawn_layers = 0;
        self.out_of_sync = true;
        self.stacking.clear();
        self.clear_focus();

        if let Some(runtime) = &mut self.runtime {
            // Keep releases, so egui does not believe keys or buttons are still held next time.
            runtime.state.egui_input_mut().events.retain(|event| {
                matches!(
                    event,
                    egui::Event::Key { pressed: false, .. }
                        | egui::Event::PointerButton { pressed: false, .. }
                )
            });
        }

        if mem::take(&mut self.pointer_over) {
            self.reset_mouse_cursor = true;
        }
    }

    /// The OpenGL context was lost and recreated: everything GL is gone.
    pub fn on_context_lost(&mut self) {
        // The painter's GL objects died with the old context, deleting them now would hit
        // whatever reuses their names in the new one.
        mem::forget(self.painter.take());
        // A fresh egui context re-uploads its font atlas.
        self.runtime = None;
        self.stacking.clear();
        self.focus_owner = None;
        self.drawn_layers = 0;
        self.out_of_sync = true;
    }

    /// Free GL resources. The window's context must be current.
    pub fn destroy_gl(&mut self) {
        if let Some(mut gl) = self.painter.take() {
            gl.painter.destroy();
        }
    }
}

impl Runtime {
    fn new(
        window: &winit::window::Window,
        theme: &Theme,
        font: &Font,
        waker: Option<OverlayWaker>,
    ) -> Self {
        let ctx = egui::Context::default();
        ctx.options_mut(|options| {
            // Ctrl +/- is the terminal's font size.
            options.zoom_with_keyboard = false;
            // A single pass per frame, so every layer's `ui` runs exactly once per frame and its
            // actions are not duplicated.
            options.max_passes = NonZeroUsize::MIN;
        });
        // Requests from this thread come from input, which redraws anyway, or from within a frame,
        // which schedules what egui asks for. Other threads have to wake up the event loop.
        if let Some(waker) = waker {
            let event_loop_thread = thread::current().id();
            ctx.set_request_repaint_callback(move |_| {
                if thread::current().id() != event_loop_thread {
                    waker.wake();
                }
            });
        }

        ctx.set_fonts(theme::font_definitions(font));
        ctx.all_styles_mut(|style| theme.apply(style));

        let scale_factor = Some(window.scale_factor() as f32);
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            window,
            scale_factor,
            None,
            None,
        );

        Self { ctx, state }
    }
}

/// OpenGL functions for egui's painter.
struct GlFunctions {
    gl: glow::Context,
    srgb_framebuffer: bool,
}

impl GlFunctions {
    /// Look up the functions, without changing any OpenGL state.
    fn load(context: &PossiblyCurrentContext) -> Self {
        let display = context.display();
        let gl = unsafe {
            glow::Context::from_loader_function_cstr(|symbol| display.get_proc_address(symbol))
        };
        let srgb_framebuffer = !cfg!(target_os = "macos")
            && gl.supported_extensions().iter().any(|ext| ext.ends_with("ARB_framebuffer_sRGB"));
        Self { gl, srgb_framebuffer }
    }
}

impl GlPainter {
    fn new(functions: GlFunctions) -> Result<Self, String> {
        let GlFunctions { gl, srgb_framebuffer } = functions;
        let painter =
            egui_glow::Painter::new(Arc::new(gl), "", None, true).map_err(|err| err.to_string())?;
        info!("Overlay painter ready (sRGB framebuffer control: {srgb_framebuffer})");
        Ok(Self { painter, srgb_framebuffer })
    }
}

/// Carry out what layers asked for and finish up after a frame.
///
/// Called from the event loop with the terminal locked, after window events were processed.
pub fn process_pending<T: EventListener, A: ActionContext<T>>(processor: &mut Processor<T, A>) {
    input::settle_press(processor, false);

    let overlay = &mut processor.ctx.display().overlay;
    let actions = mem::take(&mut overlay.pending);
    let reset_mouse_cursor = mem::take(&mut overlay.reset_mouse_cursor);

    let link_changed = mem::take(&mut overlay.link_changed) && !overlay.pointer_over;

    if reset_mouse_cursor {
        input::replay_pointer(processor);
    } else if link_changed {
        processor.reset_mouse_cursor();
    }

    let ctx = &mut processor.ctx;
    for action in actions {
        carry_out(ctx, action);
    }
}

fn carry_out<T: EventListener, A: ActionContext<T>>(ctx: &mut A, action: OverlayAction) {
    // The prompt is behind the panel.
    if matches!(
        action,
        OverlayAction::WriteToPty(_) | OverlayAction::Paste(_) | OverlayAction::Type { .. }
    ) && let Some(table) = ctx.display().overlay.layer_mut::<TableLayer>()
    {
        table.close();
    }
    match action {
        OverlayAction::WriteToPty(bytes) => write_to_shell(ctx, bytes),
        OverlayAction::Paste(text) => {
            let bracketed = ctx.terminal().mode().contains(TermMode::BRACKETED_PASTE);
            write_to_shell(ctx, paste_bytes(&text, bracketed));
        },
        OverlayAction::Type { line, delete, text } => type_text(ctx, &line, delete, &text),
        OverlayAction::CopyToClipboard(text) => {
            ctx.clipboard_mut().store(ClipboardType::Clipboard, text)
        },
        OverlayAction::Scroll(scroll) => ctx.scroll(scroll),
        OverlayAction::Spawn { program, args } => ctx.spawn_daemon(&program, args.as_slice()),
        OverlayAction::ToggleHistory => {
            if let Some(history) = ctx.display().overlay.layer_mut::<HistoryLayer>() {
                history.toggle();
            }
        },
        OverlayAction::OpenTable(block) => {
            if let Some(table) = ctx.display().overlay.layer_mut::<TableLayer>() {
                table.open(block, 0);
            }
        },
        OverlayAction::UseRow(request) => {
            if let Some(links) = ctx.display().overlay.layer_mut::<LinksLayer>() {
                links.use_row(request);
            }
        },
        OverlayAction::NothingInRow { is_menu } => {
            let table = ctx.display().overlay.layer_mut::<TableLayer>();
            if let Some(text) = table.and_then(|table| table.nothing_in_row(is_menu)) {
                ctx.clipboard_mut().store(ClipboardType::Clipboard, text);
            }
        },
        // Handled while running the layers.
        OverlayAction::Close => (),
    }
    ctx.mark_dirty();
}

/// Do [`OverlayAction::Type`], the way the keys would.
fn type_text<T: EventListener, A: ActionContext<T>>(
    ctx: &mut A,
    line: &str,
    delete: usize,
    text: &str,
) {
    let is_there = ctx.terminal().typed_line().is_some_and(|typed| typed.text == line);
    if !is_there || text.chars().any(char::is_control) {
        return;
    }
    ctx.on_terminal_input_start();
    for _ in 0..delete {
        ctx.terminal_mut().guard_key(GuardKey::Backspace);
    }
    ctx.terminal_mut().guard_key(GuardKey::Text(text));
    let mut bytes = vec![b'\x7f'; delete];
    bytes.extend_from_slice(text.as_bytes());
    ctx.write_to_pty(bytes);
}

fn write_to_shell<T: EventListener, A: ActionContext<T>>(ctx: &mut A, bytes: Vec<u8>) {
    if !bytes.is_empty() {
        ctx.on_terminal_input_start();
        if is_held_back(ctx.terminal_mut(), &bytes) {
            ctx.mark_dirty();
            return;
        }
        ctx.write_to_pty(bytes);
    }
}

/// Whether something must not get to the shell yet. Commands from here are asked about like those
/// that are typed.
fn is_held_back<T: EventListener>(terminal: &mut Term<T>, bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let text = text.replace("\x1b[200~", "").replace("\x1b[201~", "");
    terminal.guard_paste(&text)
}

/// What to write to the PTY for [`OverlayAction::Paste`].
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim_end_matches('\n');

    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' if bracketed => result.push(c),
            '\n' | '\t' if result.ends_with([' ', '\n', '\t']) => (),
            '\n' | '\t' => result.push(' '),
            // This includes the 8-bit forms of the escape sequences.
            c if c.is_control() => (),
            c => result.push(c),
        }
    }

    if bracketed && !result.is_empty() {
        result = format!("\x1b[200~{result}\x1b[201~");
    }
    result.into_bytes()
}

/// Result of running egui over the layers once.
struct Pass {
    output: egui::FullOutput,
    /// Layers that ran, topmost first.
    stacking: Vec<usize>,
    /// Layer whose widget has keyboard focus.
    focus_owner: Option<usize>,
}

/// Run the visible layers through one egui pass.
///
/// Only `owner` sees keyboard input.
fn run_layers(
    ctx: &egui::Context,
    raw_input: egui::RawInput,
    layers: &mut [Box<dyn OverlayLayer>],
    frame: &FrameInfo,
    owner: Option<usize>,
    actions: &mut Vec<OverlayAction>,
) -> Pass {
    // egui layers and the overlay layer that drew them.
    let mut areas: Vec<(egui::LayerId, usize)> = Vec::new();
    let mut ran = Vec::new();

    let output = ctx.run_pass(raw_input, |ctx| {
        let mut keyboard: Vec<_> = ctx.input_mut(|input| {
            input.events.extract_if(.., |event| is_keyboard_event(event)).collect()
        });

        for (index, layer) in layers.iter_mut().enumerate().filter(|(_, layer)| layer.visible()) {
            if owner == Some(index) {
                ctx.input_mut(|input| input.events.append(&mut keyboard));
            }

            let mut new = Vec::new();
            layer.ui(ctx, frame, &mut new);
            finish_actions(layer.as_mut(), new, actions);
            ran.push(index);

            if owner == Some(index) {
                ctx.input_mut(|input| input.events.retain(|event| !is_keyboard_event(event)));
            }

            // Attribute egui layers that were painted to for the first time.
            let painted: Vec<_> = ctx.memory(|memory| memory.layer_ids().collect());
            ctx.graphics(|graphics| {
                for id in painted {
                    let painted = graphics.get(id).is_some_and(|list| !list.is_empty());
                    if painted && !areas.iter().any(|(area, _)| *area == id) {
                        areas.push((id, index));
                    }
                }
            });
        }
    });

    // Order layers by their topmost area; the last registered one wins without any.
    let order: Vec<_> = ctx.memory(|memory| memory.layer_ids().collect());
    let mut stacking = ran;
    stacking.sort_by_key(|index| {
        let top = order.iter().rposition(|id| areas.contains(&(*id, *index)));
        std::cmp::Reverse((top, *index))
    });

    // A widget outside of any known area still keeps the keyboard in the overlay.
    let focused = ctx.memory(|memory| memory.focused());
    let focus_owner = focused.and_then(|id| {
        let area = ctx.read_response(id).map(|response| response.layer_id);
        areas
            .iter()
            .find(|(id, _)| Some(*id) == area)
            .map(|(_, index)| *index)
            .or_else(|| stacking.first().copied())
    });

    Pass { output, stacking, focus_owner }
}

/// Queue the actions a layer emitted, carrying out [`OverlayAction::Close`] right away.
fn finish_actions(
    layer: &mut dyn OverlayLayer,
    mut new: Vec<OverlayAction>,
    actions: &mut Vec<OverlayAction>,
) {
    let count = new.len();
    new.retain(|action| !matches!(action, OverlayAction::Close));
    if new.len() != count {
        layer.close();
    }
    actions.append(&mut new);
}

/// Visible layers, one bit each in registration order.
fn layer_mask(layers: &[Box<dyn OverlayLayer>]) -> u64 {
    layers.iter().enumerate().fold(0, |mask, (i, layer)| mask | u64::from(layer.visible()) << i)
}

/// Take out input that has to wait for the next frame.
///
/// - A layer that just opened needs one frame to lay itself out and focus its text field. What was
///   typed in the meantime would be lost.
/// - Pressing a mouse button takes focus from a text field for the whole frame, so what was typed
///   just before would be lost as well.
fn hold_input(events: &mut Vec<egui::Event>, layer_opened: bool) -> Vec<egui::Event> {
    if layer_opened {
        return events.extract_if(.., |event| is_keyboard_event(event)).collect();
    }

    let press =
        |event: &egui::Event| matches!(event, egui::Event::PointerButton { pressed: true, .. });
    let click_after_typing = events
        .iter()
        .position(is_keyboard_event)
        .and_then(|typed| events[typed..].iter().position(press).map(|offset| typed + offset));
    click_after_typing.map(|index| events.split_off(index)).unwrap_or_default()
}

/// Whether an egui event is typed input.
fn is_keyboard_event(event: &egui::Event) -> bool {
    use egui::Event;
    matches!(
        event,
        Event::Key { .. }
            | Event::Text(_)
            | Event::Ime(_)
            | Event::Paste(_)
            | Event::Copy
            | Event::Cut
    )
}

/// Map egui's cursor icon to winit's.
fn cursor_icon(icon: egui::CursorIcon) -> CursorIcon {
    use egui::CursorIcon as Egui;
    match icon {
        Egui::PointingHand => CursorIcon::Pointer,
        Egui::Text => CursorIcon::Text,
        Egui::VerticalText => CursorIcon::VerticalText,
        Egui::Grab => CursorIcon::Grab,
        Egui::Grabbing => CursorIcon::Grabbing,
        Egui::Move | Egui::AllScroll => CursorIcon::Move,
        Egui::NotAllowed | Egui::NoDrop => CursorIcon::NotAllowed,
        Egui::Wait => CursorIcon::Wait,
        Egui::Progress => CursorIcon::Progress,
        Egui::Help => CursorIcon::Help,
        Egui::Crosshair => CursorIcon::Crosshair,
        Egui::ResizeHorizontal | Egui::ResizeColumn => CursorIcon::EwResize,
        Egui::ResizeVertical | Egui::ResizeRow => CursorIcon::NsResize,
        Egui::ResizeNeSw => CursorIcon::NeswResize,
        Egui::ResizeNwSe => CursorIcon::NwseResize,
        _ => CursorIcon::Default,
    }
}

/// What a command is, without the text it can have.
fn command_name(command: &egui::OutputCommand) -> String {
    let debug = format!("{command:?}");
    debug.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::index::{Column, Line};

    use egui::{Event as EguiEvent, Id, Key, Order, RawInput};

    /// Layer with one text field in an area of its own.
    #[derive(Default)]
    struct TestLayer {
        name: &'static str,
        visible: bool,
        captures: bool,
        request_focus: bool,
        close: bool,
        consumes_press: bool,
        consumes_click: bool,
        order: Option<Order>,
        text: String,
        saw_enter: bool,
        log: Arc<std::sync::Mutex<Vec<&'static str>>>,
    }

    impl OverlayLayer for TestLayer {
        fn visible(&self) -> bool {
            self.visible
        }

        fn ui(&mut self, ctx: &egui::Context, _: &FrameInfo, actions: &mut Vec<OverlayAction>) {
            self.saw_enter = ctx.input(|input| input.key_pressed(Key::Enter));
            egui::Area::new(Id::unique(self.name)).order(self.order.unwrap_or(Order::Middle)).show(
                ctx,
                |ui| {
                    let response = ui.text_edit_singleline(&mut self.text);
                    if mem::take(&mut self.request_focus) {
                        response.request_focus();
                    }
                },
            );
            if self.close {
                actions.push(OverlayAction::CopyToClipboard(self.name.into()));
                actions.push(OverlayAction::Close);
            }
        }

        fn close(&mut self) {
            self.visible = false;
        }

        fn captures_keyboard(&self) -> bool {
            self.captures
        }

        fn on_escape(&mut self, actions: &mut Vec<OverlayAction>) -> bool {
            self.log.lock().unwrap().push(self.name);
            actions.push(OverlayAction::Close);
            true
        }

        fn on_grid_press(&mut self, _: &GridPress, _: &mut Vec<OverlayAction>) -> bool {
            self.log.lock().unwrap().push(self.name);
            self.consumes_press
        }

        fn on_grid_click(&mut self, _: &GridPress, _: &mut Vec<OverlayAction>) -> bool {
            self.log.lock().unwrap().push(self.name);
            self.consumes_click
        }
    }

    fn overlay(layers: Vec<TestLayer>) -> Overlay {
        let mut overlay = Overlay::new(&UiConfig::default());
        overlay.layers =
            layers.into_iter().map(|layer| Box::new(layer) as Box<dyn OverlayLayer>).collect();
        overlay
    }

    fn layer(name: &'static str) -> TestLayer {
        TestLayer { name, visible: true, ..Default::default() }
    }

    fn get(overlay: &mut Overlay, index: usize) -> &mut TestLayer {
        (overlay.layers[index].as_mut() as &mut dyn Any).downcast_mut().unwrap()
    }

    /// Run a frame without a window.
    fn run(overlay: &mut Overlay, ctx: &egui::Context, events: Vec<EguiEvent>) {
        let size = SizeInfo::new(800., 600., 10., 20., 0., 0., false);
        let frame = FrameInfo::new(&size, 1., 0, overlay.theme.clone());
        let input = RawInput { screen_rect: Some(frame.screen_rect()), events, ..<_>::default() };
        let owner = overlay.keyboard_owner();
        let layers = &mut overlay.layers;
        let mut pass = run_layers(ctx, input, layers, &frame, owner, &mut overlay.pending);
        pass.output.textures_delta.clear();
        overlay.stacking = pass.stacking;
        overlay.focus_owner = pass.focus_owner;
    }

    fn enter_and_text() -> Vec<EguiEvent> {
        let enter = EguiEvent::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        vec![EguiEvent::Text("x".into()), enter]
    }

    #[test]
    fn focused_layer_owns_keyboard() {
        let ctx = egui::Context::default();
        let mut overlay = overlay(vec![layer("a"), layer("b")]);
        run(&mut overlay, &ctx, vec![]);
        assert_eq!(overlay.keyboard_owner(), None);

        get(&mut overlay, 0).request_focus = true;
        run(&mut overlay, &ctx, vec![]);
        assert_eq!(overlay.keyboard_owner(), Some(0));

        run(&mut overlay, &ctx, enter_and_text());
        assert_eq!(get(&mut overlay, 0).text, "x");
        assert!(get(&mut overlay, 0).saw_enter);
        assert!(!get(&mut overlay, 1).saw_enter);

        // Hidden layers own nothing.
        get(&mut overlay, 0).request_focus = true;
        run(&mut overlay, &ctx, vec![]);
        get(&mut overlay, 0).visible = false;
        assert_eq!(overlay.keyboard_owner(), None);
    }

    #[test]
    fn topmost_capturing_layer_owns_keyboard() {
        let ctx = egui::Context::default();
        let mut overlay = overlay(vec![layer("a"), layer("b"), layer("c")]);
        get(&mut overlay, 0).order = Some(Order::Foreground);
        get(&mut overlay, 0).captures = true;
        get(&mut overlay, 1).captures = true;
        get(&mut overlay, 2).request_focus = true;

        // Not drawn yet: registration order.
        assert_eq!(overlay.keyboard_owner(), Some(1));

        run(&mut overlay, &ctx, vec![]);
        run(&mut overlay, &ctx, vec![]);
        assert_eq!(overlay.stacking[0], 0);
        assert_eq!(overlay.keyboard_owner(), Some(0));

        run(&mut overlay, &ctx, enter_and_text());
        assert!(get(&mut overlay, 0).saw_enter);
        assert!(!get(&mut overlay, 1).saw_enter);
        assert!(!get(&mut overlay, 2).saw_enter);
        assert_eq!(get(&mut overlay, 2).text, "");
    }

    #[test]
    fn escape_goes_top_down() {
        let ctx = egui::Context::default();
        let mut overlay = overlay(vec![layer("a"), layer("b"), layer("c")]);
        get(&mut overlay, 0).order = Some(Order::Foreground);
        get(&mut overlay, 2).visible = false;
        run(&mut overlay, &ctx, vec![]);
        // Opened since the last frame, so on top of everything.
        get(&mut overlay, 2).visible = true;
        let log = get(&mut overlay, 0).log.clone();
        get(&mut overlay, 1).log = log.clone();
        get(&mut overlay, 2).log = log.clone();

        while overlay.escape() {}
        assert_eq!(*log.lock().unwrap(), ["c", "a", "b"]);
        assert!(!overlay.is_visible());
        assert!(!overlay.has_pending());
    }

    #[test]
    fn grid_press_reaches_hidden_layers() {
        let mut overlay = overlay(vec![layer("a"), layer("b"), layer("c")]);
        let log = get(&mut overlay, 0).log.clone();
        get(&mut overlay, 1).log = log.clone();
        get(&mut overlay, 2).log = log.clone();
        get(&mut overlay, 2).visible = false;
        get(&mut overlay, 0).consumes_press = true;
        overlay.focus_owner = Some(1);

        let press = GridPress {
            button: MouseButton::Left,
            clicks: 1,
            modifiers: ModifiersState::empty(),
            cell: Point::new(0, Column(0)),
            point: Point::new(Line(0), Column(0)),
            position: egui::pos2(0., 0.),
            mouse_mode: false,
            covered: false,
        };
        assert!(overlay.grid_press(&press));
        assert_eq!(*log.lock().unwrap(), ["b", "a"]);
        assert_eq!(overlay.focus_owner, None);

        get(&mut overlay, 0).consumes_press = false;
        assert!(!overlay.grid_press(&press));
        assert_eq!(*log.lock().unwrap(), ["b", "a", "b", "a", "c"]);

        // Clicks go the same way, but leave the focus alone.
        log.lock().unwrap().clear();
        overlay.focus_owner = Some(1);
        get(&mut overlay, 2).consumes_click = true;
        assert!(overlay.grid_click(&press));
        assert_eq!(*log.lock().unwrap(), ["b", "a", "c"]);
        assert_eq!(overlay.focus_owner, Some(1));
    }

    #[test]
    fn typing_before_a_click_is_not_lost() {
        let button = |pressed| EguiEvent::PointerButton {
            pos: egui::pos2(500., 500.),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let typed = EguiEvent::Text("x".into());

        let mut events = vec![button(true), button(false), typed.clone()];
        assert!(hold_input(&mut events, false).is_empty());
        assert_eq!(hold_input(&mut events, true), std::slice::from_ref(&typed));

        let mut events = vec![EguiEvent::PointerMoved(egui::pos2(500., 500.)), typed];
        events.extend([button(true), button(false)]);
        let held = hold_input(&mut events, false);
        assert_eq!(held, [button(true), button(false)]);

        let ctx = egui::Context::default();
        let mut overlay = overlay(vec![layer("a")]);
        get(&mut overlay, 0).request_focus = true;
        run(&mut overlay, &ctx, vec![]);
        run(&mut overlay, &ctx, events);
        run(&mut overlay, &ctx, held);
        assert_eq!(get(&mut overlay, 0).text, "x");
        assert_eq!(overlay.keyboard_owner(), None);
    }

    #[test]
    fn close_action_hides_layer_and_keeps_others() {
        let ctx = egui::Context::default();
        let mut overlay = overlay(vec![layer("a"), layer("b")]);
        get(&mut overlay, 0).close = true;
        run(&mut overlay, &ctx, vec![]);
        assert!(!get(&mut overlay, 0).visible);
        assert!(get(&mut overlay, 1).visible);
        assert!(
            matches!(&overlay.pending[..], [OverlayAction::CopyToClipboard(name)] if name == "a")
        );
    }

    #[test]
    fn paste_never_executes() {
        let paste = |text, bracketed| String::from_utf8(paste_bytes(text, bracketed)).unwrap();

        assert_eq!(paste("ls -l", false), "ls -l");
        assert_eq!(paste("ls -l\r\n", false), "ls -l");
        assert_eq!(paste("a\r\nb\n\n\tc \n d\re", false), "a b c  d e");
        assert_eq!(paste("a\x1b[201~\x03\u{9b}b\x7f\x04", false), "a[201~b");
        assert_eq!(paste("\n\x1b\n", true), "\x1b[200~\n\x1b[201~");
        assert_eq!(paste("\n", true), "");

        assert_eq!(paste("ls\n", true), "\x1b[200~ls\x1b[201~");
        assert_eq!(paste("a\r\n\tb\rc\n", true), "\x1b[200~a\n\tb\nc\x1b[201~");
        assert_eq!(paste("a\x1b[201~\rrm", true), "\x1b[200~a[201~\nrm\x1b[201~");
    }
}
