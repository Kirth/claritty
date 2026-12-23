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
//!     fn on_escape(&mut self) -> bool {
//!         std::mem::take(&mut self.open)
//!     }
//! }
//! ```
//!
//! To open it from a key binding, add an [`Action`](crate::config::Action) variant and in its
//! handler call `ctx.display().overlay.layer_mut::<HelloLayer>()`, change the layer's state and
//! `ctx.mark_dirty()`. See `Action::ToggleOverlayDemo` for an example.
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
//! redraw. If a layer's data changes outside of a frame (a background query finishing), it has to
//! get Alacritty to redraw; the simplest way today is to have the code that delivers the data
//! mark the window dirty. TODO: a cross-thread wakeup for layers.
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
//! - **Keyboard**: goes to egui only while a text field has focus, or while a visible layer's
//!   [`OverlayLayer::captures_keyboard`] returns `true`. Otherwise keys (Tab included) go to the
//!   terminal and egui never sees them. A key release always goes where its press went.
//! - **Escape**: offered to visible layers first, topmost first, through
//!   [`OverlayLayer::on_escape`]; the first one returning `true` consumes it.
//! - **Paste** (`Ctrl+V`, `Ctrl+Shift+V`, `Shift+Insert`) into a focused text field uses
//!   Alacritty's clipboard; egui's copy goes to Alacritty's clipboard as well.
//! - Window events like resize, scale factor and focus changes always reach both.
//!
//! # Keyboard focus
//!
//! A layer takes keyboard focus by focusing a widget, typically a text field when it opens:
//! `response.request_focus()`. It gives it back with `response.surrender_focus()`, or by
//! hiding. When the last visible layer hides, the overlay clears egui's focus. Clicking a text
//! field focuses it, clicking into the terminal (outside of egui areas) gives the keyboard back
//! to the terminal.
//!
//! Focus only exists once the layer was drawn. Keys pressed between opening a layer and its
//! first frame go to the terminal unless [`OverlayLayer::captures_keyboard`] is `true`, so a
//! layer that opens with a focused text field should return `true` at least until it requested
//! focus. Input captured that early is replayed once the text field exists.
//!
//! A modal layer that wants keys without a text field (arrow keys in a menu) returns `true` from
//! [`OverlayLayer::captures_keyboard`] and reads them with `ctx.input(..)`.
//!
//! # Look
//!
//! The egui style is derived from the terminal colors, see [`Theme`], which every layer also
//! gets through [`FrameInfo::theme`]. `TextStyle::Monospace` uses the configured terminal font
//! when fontconfig can find it as a TrueType/OpenType file, egui's bundled monospace font
//! otherwise.

use std::any::Any;
use std::mem;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use glow::HasContext;
use glutin::context::PossiblyCurrentContext;
use glutin::display::{GetGlDisplay, GlDisplay};
use log::{error, info};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::Modifiers;
use winit::keyboard::PhysicalKey;
use winit::window::CursorIcon;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::{ClipboardType, Term};

use crate::config::UiConfig;
use crate::config::font::Font;
use crate::display::SizeInfo;
use crate::display::damage::DamageTracker;
use crate::display::window::Window;
use crate::event::{Event, EventProxy, EventType};
use crate::input::{ActionContext, Processor};
use crate::scheduler::{Scheduler, TimerId, Topic};

mod demo;
mod frame;
mod gl_state;
mod input;
mod theme;

pub use demo::DemoLayer;
pub use frame::FrameInfo;
pub use input::handle_window_event;
pub use theme::Theme;

use gl_state::SavedGlState;

/// Maximum number of separate damage rectangles per frame before they are merged into one.
const MAX_DAMAGE_RECTS: usize = 16;

/// Repaint delays above this are treated as "no repaint needed".
const MAX_REPAINT_DELAY: Duration = Duration::from_secs(60 * 60);

/// Layers every window starts with.
///
/// Feature layers register here, one line each.
fn builtin_layers(config: &UiConfig) -> Vec<Box<dyn OverlayLayer>> {
    let mut layers: Vec<Box<dyn OverlayLayer>> = Vec::new();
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
    fn on_escape(&mut self) -> bool {
        false
    }

    /// Whether all keyboard input should go to egui while this layer is visible, even without a
    /// focused text field.
    fn captures_keyboard(&self) -> bool {
        false
    }
}

/// Something a layer wants done outside of egui.
#[derive(Debug, Clone)]
pub enum OverlayAction {
    /// Write raw bytes to the PTY, as if typed.
    WriteToPty(Vec<u8>),

    /// Paste text into the terminal, with bracketed paste when the application enabled it.
    ///
    /// Prefer this over [`Self::WriteToPty`] for putting a command line at the prompt: it is
    /// safe against embedded escape sequences and does not run the command by itself.
    Paste(String),

    /// Put text on the system clipboard.
    CopyToClipboard(String),

    /// Scroll the terminal viewport.
    Scroll(Scroll),

    /// Start a program detached from the terminal, in the shell's working directory.
    #[allow(dead_code, reason = "API for feature layers, not used by the demo")]
    Spawn { program: String, args: Vec<String> },

    /// Hide the layer that emitted this, through [`OverlayLayer::close`].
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

    /// Keys whose press went to egui, so their release goes there too.
    captured_keys: Vec<PhysicalKey>,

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
            drawn_layers: 0,
            reset_mouse_cursor: false,
            failed: false,
            pointer: None,
            pointer_over: false,
            pointer_grab: 0,
            touch_grab: Vec::new(),
            captured_keys: Vec::new(),
            modifiers: Modifiers::default(),
            out_of_sync: true,
        }
    }

    /// The first layer of type `L`.
    pub fn layer_mut<L: OverlayLayer>(&mut self) -> Option<&mut L> {
        self.layers.iter_mut().find_map(|layer| (layer.as_mut() as &mut dyn Any).downcast_mut())
    }

    /// Whether any layer is visible.
    pub fn is_visible(&self) -> bool {
        self.layers.iter().any(|layer| layer.visible())
    }

    /// Whether the event loop has work for [`process_pending`].
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty() || self.reset_mouse_cursor
    }

    /// Apply a new configuration.
    pub fn update_config(&mut self, config: &UiConfig) {
        if config.debug.overlay_demo != self.layer_mut::<DemoLayer>().is_some() {
            if config.debug.overlay_demo {
                self.layers.push(Box::new(DemoLayer::default()));
            } else {
                self.layers.retain(|layer| !(layer.as_ref() as &dyn Any).is::<DemoLayer>());
            }
        }

        let theme = Theme::from_config(config);
        let font_changed = config.font != self.font;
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
    pub fn prepare(&mut self, terminal: &Term<EventProxy>, size: &SizeInfo, scale_factor: f64) {
        if self.layers.is_empty() {
            return;
        }

        let display_offset = terminal.grid().display_offset();
        let frame = FrameInfo::new(size, scale_factor as f32, display_offset, self.theme.clone());
        for layer in &mut self.layers {
            layer.prepare(terminal, &frame);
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
                self.hide(window, scheduler);
            }
            return;
        }

        let Some(frame) = frame.filter(|_| !self.failed) else { return };

        self.runtime(window.winit_window());
        let runtime = self.runtime.as_mut().expect("runtime was just created");

        let mut raw_input = runtime.state.take_egui_input(window.winit_window());
        raw_input.screen_rect = Some(frame.screen_rect());
        if let Some(viewport) = raw_input.viewports.get_mut(&egui::ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(frame.pixels_per_point);
        }

        // A layer that just opened needs one frame to lay itself out and focus its text field.
        // Hold back what was typed in the meantime, or it would be lost.
        let visible_layers = layer_mask(&self.layers);
        let held_input: Vec<_> = if visible_layers & !self.drawn_layers != 0 {
            raw_input.events.extract_if(.., |event| is_keyboard_event(event)).collect()
        } else {
            Vec::new()
        };
        self.drawn_layers = visible_layers;

        // Run the layers.
        let mut actions = mem::take(&mut self.pending);
        let layers = &mut self.layers;
        let mut output = runtime.ctx.run_pass(raw_input, |ctx| {
            for layer in layers.iter_mut().filter(|layer| layer.visible()) {
                let start = actions.len();
                layer.ui(ctx, &frame, &mut actions);

                let mut new = actions.split_off(start);
                let close_count = new.len();
                new.retain(|action| !matches!(action, OverlayAction::Close));
                if new.len() != close_count {
                    layer.close();
                }
                actions.append(&mut new);
            }
        });

        // Things egui wants from the platform.
        for command in mem::take(&mut output.platform_output.commands) {
            match command {
                egui::OutputCommand::CopyText(text) => {
                    actions.push(OverlayAction::CopyToClipboard(text));
                },
                command => log::debug!("Overlay ignores {command:?}"),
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
        let timer_id = TimerId::new(Topic::Overlay, window.id());
        scheduler.unschedule(timer_id);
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
        if repaint_delay < MAX_REPAINT_DELAY {
            let event = Event::new(EventType::OverlayRepaint, window.id());
            scheduler.schedule(event, repaint_delay, false, timer_id);
        }

        let ppp = output.pixels_per_point;
        let primitives = runtime.ctx.tessellate(mem::take(&mut output.shapes), ppp);

        // Damage what egui draws this frame, and the same area in the next frame, so it gets
        // repainted if the overlay moves or disappears.
        let mut rects: Vec<_> = primitives
            .iter()
            .map(|primitive| match &primitive.primitive {
                egui::epaint::Primitive::Mesh(mesh) => {
                    mesh.calc_bounds().intersect(primitive.clip_rect)
                },
                egui::epaint::Primitive::Callback(callback) => {
                    callback.rect.intersect(primitive.clip_rect)
                },
            })
            .filter_map(|rect| frame.rect_to_px(rect))
            .collect();
        if rects.len() > MAX_DAMAGE_RECTS {
            let union = rects.iter().fold(egui::Rect::NOTHING, |union, &(x, y, w, h)| {
                let rect = egui::Rect::from_min_size(
                    egui::pos2(x as f32, y as f32),
                    egui::vec2(w as f32, h as f32),
                );
                union.union(rect)
            });
            rects = vec![(
                union.min.x as i32,
                union.min.y as i32,
                union.width() as i32,
                union.height() as i32,
            )];
        }
        for (x, y, width, height) in rects {
            damage.frame().add_viewport_rect(size, x, y, width, height);
            damage.next_frame().add_viewport_rect(size, x, y, width, height);
        }

        // Paint.
        let screen_size = [frame.width as u32, frame.height as u32];
        unsafe {
            let srgb_framebuffer = self.painter.as_ref().is_some_and(|gl| gl.srgb_framebuffer);
            let saved = SavedGlState::save(srgb_framebuffer);

            if self.painter.is_none() {
                match GlPainter::new(context) {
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

    /// Clean up after the last visible layer disappeared.
    fn hide(&mut self, window: &mut Window, scheduler: &mut Scheduler) {
        self.drawn_layers = 0;
        self.out_of_sync = true;
        scheduler.unschedule(TimerId::new(Topic::Overlay, window.id()));

        if let Some(runtime) = &mut self.runtime {
            runtime.ctx.memory_mut(|memory| memory.stop_text_input());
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
    fn new(window: &winit::window::Window, theme: &Theme, font: &Font) -> Self {
        let ctx = egui::Context::default();
        ctx.options_mut(|options| {
            // Ctrl +/- is the terminal's font size.
            options.zoom_with_keyboard = false;
            // A single pass per frame, so every layer's `ui` runs exactly once per frame and its
            // actions are not duplicated.
            options.max_passes = NonZeroUsize::MIN;
        });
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

impl GlPainter {
    fn new(context: &PossiblyCurrentContext) -> Result<Self, String> {
        let display = context.display();
        let gl = unsafe {
            glow::Context::from_loader_function_cstr(|symbol| display.get_proc_address(symbol))
        };
        let srgb_framebuffer = !cfg!(target_os = "macos")
            && gl.supported_extensions().iter().any(|ext| ext.ends_with("ARB_framebuffer_sRGB"));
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
    let overlay = &mut processor.ctx.display().overlay;
    let actions = mem::take(&mut overlay.pending);
    let reset_mouse_cursor = mem::take(&mut overlay.reset_mouse_cursor);

    if reset_mouse_cursor {
        processor.reset_mouse_cursor();
    }

    let ctx = &mut processor.ctx;
    for action in actions {
        match action {
            OverlayAction::WriteToPty(bytes) => ctx.write_to_pty(bytes),
            OverlayAction::Paste(text) => ctx.paste(&text, true),
            OverlayAction::CopyToClipboard(text) => {
                ctx.clipboard_mut().store(ClipboardType::Clipboard, text)
            },
            OverlayAction::Scroll(scroll) => ctx.scroll(scroll),
            OverlayAction::Spawn { program, args } => ctx.spawn_daemon(&program, args.as_slice()),
            // Handled while running the layers.
            OverlayAction::Close => (),
        }
        ctx.mark_dirty();
    }
}

/// Visible layers, one bit each in registration order.
fn layer_mask(layers: &[Box<dyn OverlayLayer>]) -> u64 {
    layers.iter().enumerate().fold(0, |mask, (i, layer)| mask | u64::from(layer.visible()) << i)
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
