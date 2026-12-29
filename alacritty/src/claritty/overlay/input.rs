//! Routing of window events between egui and the terminal.

use std::time::{Duration, Instant};

use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceId, ElementState, Ime, KeyEvent, MouseButton, Touch, TouchPhase, WindowEvent,
};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::Point;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{ClipboardType, viewport_to_point};

use crate::claritty::overlay::frame::cell_at_physical;
use crate::claritty::overlay::{GridPress, KeyPress, Overlay, PointerState, Runtime};
use crate::claritty::row_offsets::RowOffsets;
use crate::config::Action;
use crate::display::SizeInfo;
use crate::event::{ClickState, Mouse};
use crate::input::{ActionContext, CLICK_THRESHOLD, Processor};

/// How long a press waits for a layer to decide whether it wants it.
const MAX_PRESS_DELAY: Duration = Duration::from_millis(150);

/// A press on the grid that neither a layer nor the terminal has got yet.
///
/// See [`OverlayLayer::is_undecided`](super::OverlayLayer::is_undecided).
pub(super) struct DeferredPress {
    press: GridPress,
    at: Instant,
    /// The button was released in the meantime.
    released: bool,
    /// What was pressed on. The same place can show something else by the time of the decision.
    row: Row<Cell>,
}

impl DeferredPress {
    /// Time left to decide.
    pub(super) fn remaining(&self) -> Duration {
        MAX_PRESS_DELAY.saturating_sub(self.at.elapsed())
    }
}

/// Offer a window event to the overlay.
///
/// Returns `true` if the overlay consumed the event and the terminal must not see it. Without a
/// visible layer this only keeps track of the pointer and modifiers, offers mouse presses on the
/// grid to the layers, and finishes input egui already owns.
pub fn handle_window_event<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    event: &WindowEvent,
) -> bool {
    let overlay = &processor.ctx.display().overlay;
    if overlay.failed || overlay.layers.is_empty() {
        return false;
    }

    if ends_deferral(processor, event) {
        settle_press(processor, true);
    }

    // Track pointer and modifiers even while hidden, for layers that open later.
    let overlay = &mut processor.ctx.display().overlay;
    match event {
        WindowEvent::CursorMoved { position, .. } => overlay.pointer = Some(*position),
        WindowEvent::CursorLeft { .. } => overlay.pointer = None,
        WindowEvent::ModifiersChanged(modifiers) => overlay.modifiers = *modifiers,
        // The terminal is about to use its pointer position.
        WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } => {
            return_pointer(processor);
        },
        _ => (),
    }

    let consumed = route_event(processor, event);
    if !consumed && is_terminal_input(event) {
        let mut redraw = false;
        for layer in &mut processor.ctx.display().overlay.layers {
            redraw |= layer.on_terminal_input();
        }
        if redraw {
            processor.ctx.mark_dirty();
        }
    }

    if matches!(
        event,
        WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::ModifiersChanged(_)
    ) {
        update_pointer_state(processor);
    }

    consumed
}

/// Whether an event is one that [`OverlayLayer::on_terminal_input`] reports.
///
/// [`OverlayLayer::on_terminal_input`]: super::OverlayLayer::on_terminal_input
fn is_terminal_input(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::KeyboardInput { event: key, is_synthetic: false, .. } => {
            key.state == ElementState::Pressed && !is_modifier(&key.logical_key)
        },
        WindowEvent::MouseWheel { .. } => true,
        _ => false,
    }
}

fn is_modifier(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::CapsLock
                | NamedKey::Control
                | NamedKey::Fn
                | NamedKey::FnLock
                | NamedKey::Hyper
                | NamedKey::Meta
                | NamedKey::NumLock
                | NamedKey::Shift
                | NamedKey::Super
        )
    )
}

/// Give the pointer back to the terminal if what it was over is gone, without it having moved.
fn return_pointer<T: EventListener, A: ActionContext<T>>(processor: &mut Processor<T, A>) {
    let display = processor.ctx.display();
    let scale_factor = display.window.scale_factor;
    let overlay = &mut display.overlay;

    let over = overlay.is_visible()
        && overlay.pointer.is_some_and(|position| over_egui(overlay, position, scale_factor));
    if overlay.pointer_over && overlay.pointer_grab == 0 && !over {
        overlay.pointer_over = false;
        replay_pointer(processor);
    }
}

/// Tell the terminal where the pointer is; it did not see it move while it was over egui.
pub(super) fn replay_pointer<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
) {
    if let Some(position) = processor.ctx.display().overlay.pointer {
        processor.mouse_moved(position);
    }
    processor.reset_mouse_cursor();
}

/// Tell layers about the pointer and redraw if one cares.
fn update_pointer_state<T: EventListener, A: ActionContext<T>>(processor: &mut Processor<T, A>) {
    let size = processor.ctx.size_info();
    let mouse_mode = processor.ctx.mouse_mode();
    let dragging = terminal_button_down(processor);
    let display = processor.ctx.display();
    let cursor_hidden = !display.window.mouse_visible();
    let overlay = &mut display.overlay;

    let cell = overlay.pointer_cell(&size, &display.row_offsets);
    let modifiers = overlay.modifiers.state();
    let state = PointerState { cell, modifiers, mouse_mode, dragging, cursor_hidden };
    let old = std::mem::replace(&mut overlay.pointer_state, state);
    if old == state {
        return;
    }

    // Tell every layer, even if one already wants a frame.
    let mut redraw = false;
    for layer in &mut overlay.layers {
        redraw |= layer.on_pointer_change(&state, old.cell != cell);
    }
    if redraw {
        processor.ctx.mark_dirty();
    }
}

fn route_event<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    event: &WindowEvent,
) -> bool {
    if let WindowEvent::MouseInput { state, button, .. } = event
        && grid_input(processor, *state, *button)
    {
        processor.ctx.mark_dirty();
        return true;
    }

    if let WindowEvent::KeyboardInput { event: key, is_synthetic: false, .. } = event
        && offer_key(processor, key)
    {
        processor.ctx.mark_dirty();
        return true;
    }

    let overlay = &mut processor.ctx.display().overlay;
    let visible = overlay.is_visible();
    let owns_input = !overlay.captured_keys.is_empty()
        || overlay.pointer_grab != 0
        || !overlay.touch_grab.is_empty();
    if !visible && !owns_input {
        return false;
    }

    let route = match event {
        WindowEvent::KeyboardInput { event: key, is_synthetic: false, .. } => {
            keyboard(processor, key, visible)
        },
        WindowEvent::Ime(ime) => {
            let to_overlay = processor.ctx.display().overlay.keyboard_owner().is_some();
            match ime {
                // Alacritty tracks whether IME is enabled, egui does not care.
                Ime::Enabled | Ime::Disabled => Route::Both,
                _ if to_overlay => Route::Overlay,
                _ => Route::Terminal,
            }
        },
        WindowEvent::CursorMoved { position, .. } if visible => cursor_moved(processor, *position),
        WindowEvent::MouseInput { state, button, .. } => mouse_input(processor, *state, *button),
        WindowEvent::MouseWheel { .. } if visible => {
            let display = processor.ctx.display();
            let (overlay, scale_factor) = (&display.overlay, display.window.scale_factor);
            match overlay.pointer {
                Some(position) if over_egui(overlay, position, scale_factor) => Route::Overlay,
                _ => Route::Terminal,
            }
        },
        WindowEvent::Touch(touch) => touch_input(processor, touch, visible),
        WindowEvent::CursorLeft { .. } if visible => {
            processor.ctx.display().overlay.pointer_over = false;
            Route::Both
        },
        WindowEvent::Focused(focused) => {
            if !focused {
                // Releases of keys and buttons held now will not arrive.
                let overlay = &mut processor.ctx.display().overlay;
                overlay.captured_keys.clear();
                overlay.pointer_grab = 0;
                overlay.touch_grab.clear();
                overlay.grid_grab = 0;
            }
            if visible { Route::Both } else { Route::Terminal }
        },
        WindowEvent::ModifiersChanged(_)
        | WindowEvent::Resized(_)
        | WindowEvent::ScaleFactorChanged { .. }
            if visible =>
        {
            Route::Both
        },
        _ => Route::Terminal,
    };

    match route {
        Route::Terminal => false,
        Route::Swallow => true,
        Route::Passive => {
            // No frame may follow to consume an egui event, so do not queue one.
            processor.ctx.display().overlay.out_of_sync = true;
            false
        },
        Route::Overlay | Route::Both => {
            let display = processor.ctx.display();
            let window = display.window.winit_window();
            if visible {
                display.overlay.sync(window);
            }
            let runtime = display.overlay.runtime(window);
            let _ = runtime.state.on_window_event(window, event);
            if route == Route::Overlay && matches!(event, WindowEvent::CursorMoved { .. }) {
                // The terminal hides the mouse cursor while typing.
                display.window.set_mouse_visible(true);
            }
            processor.ctx.mark_dirty();
            route == Route::Overlay
        },
        Route::Handled => {
            processor.ctx.mark_dirty();
            true
        },
    }
}

/// Who gets an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// Terminal only, egui never sees it.
    Terminal,
    /// egui only.
    Overlay,
    /// egui sees it, the terminal handles it as well.
    Both,
    /// Pointer motion over the terminal. Nothing egui shows can have changed; it catches up with
    /// the pointer position when it runs next.
    Passive,
    /// Neither, and nothing changes.
    Swallow,
    /// Consumed, already handled by the overlay.
    Handled,
}

/// Offer a key to layers that do not own the keyboard, unless one does.
fn offer_key<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    key: &KeyEvent,
) -> bool {
    if key.state == ElementState::Released
        || is_modifier(&key.logical_key)
        || processor.ctx.display().hint_state.active()
        || processor.ctx.display().overlay.keyboard_owner().is_some()
    {
        return false;
    }
    let press = KeyPress {
        key: &key.logical_key,
        text: key.text_with_all_modifiers(),
        modifiers: processor.ctx.modifiers().state(),
        is_repeat: key.repeat,
        is_accept: processor.is_bound_to(key, &Action::AcceptPath),
    };
    let overlay = &mut processor.ctx.display().overlay;
    let (consumed, actions) = overlay.key_press(&press);
    if consumed {
        overlay.capture_key(key, None);
    }
    for action in actions {
        super::carry_out(&mut processor.ctx, action);
    }
    consumed
}

fn keyboard<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    key: &KeyEvent,
    visible: bool,
) -> Route {
    let modifiers = processor.ctx.modifiers().state();
    let overlay = &mut processor.ctx.display().overlay;
    let captured = overlay.captured_keys.iter().position(|(k, _)| *k == key.physical_key);

    // A release goes wherever its press went.
    if key.state == ElementState::Released {
        return match captured {
            Some(index) => {
                overlay.captured_keys.swap_remove(index);
                Route::Overlay
            },
            None => Route::Terminal,
        };
    }

    let owner = overlay.keyboard_owner();

    // The key which opened a layer closes it again.
    let toggle = owner.and_then(|index| overlay.layers[index].toggle_action());
    if let Some(action) = toggle
        && processor.is_bound_to(key, &action)
    {
        if key.repeat {
            return Route::Swallow;
        }
        let overlay = &mut processor.ctx.display().overlay;
        if let Some(index) = owner {
            overlay.layers[index].close();
        }
        overlay.capture_key(key, None);
        return Route::Handled;
    }
    let overlay = &mut processor.ctx.display().overlay;

    // So does a repeat, unless whoever got the press is gone.
    if key.repeat {
        let captured = captured.map(|index| overlay.captured_keys[index].1);
        let route = route_repeat(captured, owner, is_activation(&key.logical_key), || {
            overlay.runtime.as_ref().is_some_and(|runtime| runtime.ctx.text_edit_focused())
        });
        if route != Route::Overlay {
            return route;
        }
    } else if let Some(index) = captured {
        // Its release got lost.
        overlay.captured_keys.swap_remove(index);
    }

    if !visible {
        return Route::Terminal;
    }

    // Escape goes to the topmost visible layer that wants it.
    if key.logical_key == Key::Named(NamedKey::Escape) && overlay.escape() {
        overlay.capture_key(key, None);
        return Route::Handled;
    }

    if owner.is_none() {
        return Route::Terminal;
    }
    overlay.capture_key(key, owner);

    // egui-winit has no clipboard here, Alacritty's is used instead.
    let shortcut = clipboard_shortcut(&key.logical_key, modifiers);
    match shortcut {
        Some(ClipboardShortcut::Paste) => {
            let text = processor.ctx.clipboard_mut().load(ClipboardType::Clipboard);
            let text = text.replace("\r\n", "\n");
            let display = processor.ctx.display();
            let runtime = display.overlay.runtime(display.window.winit_window());
            if !text.is_empty() {
                runtime.state.egui_input_mut().events.push(egui::Event::Paste(text));
            }
            Route::Handled
        },
        Some(ClipboardShortcut::Copy) => {
            let display = processor.ctx.display();
            let runtime = display.overlay.runtime(display.window.winit_window());
            runtime.state.egui_input_mut().events.push(egui::Event::Copy);
            Route::Handled
        },
        None => Route::Overlay,
    }
}

/// Where a key repeat goes.
///
/// `captured` is set if the press went to the overlay, to the keyboard owner inside of it.
/// Repeats of a press the terminal got stay with the terminal, even if a layer took the keyboard
/// since. Repeats of a press that closed its layer, or made it give up the keyboard, go nowhere:
/// they would be typed into the shell. Keys that activate a focused widget do so only once.
fn route_repeat(
    captured: Option<Option<usize>>,
    owner: Option<usize>,
    activation: bool,
    text_edit_focused: impl FnOnce() -> bool,
) -> Route {
    match captured {
        None => Route::Terminal,
        Some(None) => Route::Swallow,
        Some(captured) if captured != owner => Route::Swallow,
        Some(_) if activation && !text_edit_focused() => Route::Swallow,
        Some(_) => Route::Overlay,
    }
}

/// Whether a key activates the focused widget.
fn is_activation(key: &Key) -> bool {
    matches!(key, Key::Named(NamedKey::Enter | NamedKey::Space))
        || matches!(key, Key::Character(c) if c == " ")
}

/// Offer a mouse press on the terminal grid to the layers.
///
/// Returns `true` if a layer consumed the press, or if this is the release of such a press. The
/// release of another press may complete a click, which is offered to the layers as well.
fn grid_input<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    state: ElementState,
    button: MouseButton,
) -> bool {
    let bit = button_bit(button);

    if state == ElementState::Released {
        let overlay = &mut processor.ctx.display().overlay;
        let grabbed = overlay.grid_grab & bit != 0;
        overlay.grid_grab &= !bit;
        if let Some(deferred) = &mut overlay.deferred {
            deferred.released |= deferred.press.button == button;
        }
        if !grabbed && button == MouseButton::Left {
            grid_click(processor);
        }
        return grabbed;
    }

    if terminal_button_down(processor) {
        return false;
    }

    let mouse = processor.ctx.mouse();
    let next = next_click(mouse, button, mouse.last_click_timestamp.elapsed());
    let Some(mut press) = grid_press_at_pointer(processor, button) else { return false };
    let reported = press.mouse_mode && !press.modifiers.shift_key();
    press.clicks = match next {
        ClickState::DoubleClick if !reported => 2,
        ClickState::TripleClick if !reported => 3,
        _ => 1,
    };
    let overlay = &mut processor.ctx.display().overlay;
    let was_visible = overlay.is_visible();
    let consumed = overlay.grid_press(&press);
    let undecided = !consumed && overlay.layers.iter().any(|layer| layer.is_undecided(&press));
    if consumed || undecided {
        overlay.grid_grab |= bit;
    }
    if was_visible != overlay.is_visible() {
        processor.ctx.mark_dirty();
    }
    if consumed {
        count_consumed(processor, &press);
    } else if undecided {
        let row = processor.ctx.terminal().grid()[press.point.line].clone();
        let deferred = DeferredPress { press, at: Instant::now(), released: false, row };
        processor.ctx.display().overlay.deferred = Some(deferred);
    }
    consumed || undecided
}

/// Keep the terminal counting clicks it does not get, so that one more after a double click is a
/// triple click.
fn count_consumed<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    press: &GridPress,
) {
    if press.clicks > 1 {
        let mouse = processor.ctx.mouse_mut();
        mouse.click_state = next_click(mouse, press.button, Duration::ZERO);
        mouse.last_click_timestamp = Instant::now();
        mouse.block_hint_launcher = true;
    }
}

/// Whether a deferred press must not wait any longer, since it has to come before this event.
fn ends_deferral<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    event: &WindowEvent,
) -> bool {
    let size = processor.ctx.size_info();
    let display = processor.ctx.display();
    let Some(deferred) = &display.overlay.deferred else { return false };
    match event {
        // The release may come before the decision.
        WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
        WindowEvent::CursorMoved { position, .. } => {
            let (x, y) = (position.x as f32, position.y as f32);
            let cell = cell_at_physical(&size, &display.row_offsets, x, y);
            cell != Some(deferred.press.cell)
        },
        WindowEvent::KeyboardInput { .. }
        | WindowEvent::Ime(_)
        | WindowEvent::MouseWheel { .. }
        | WindowEvent::Touch(_)
        | WindowEvent::CursorLeft { .. }
        | WindowEvent::Focused(_)
        | WindowEvent::ModifiersChanged(_)
        | WindowEvent::Resized(_)
        | WindowEvent::ScaleFactorChanged { .. } => true,
        _ => false,
    }
}

/// Offer a deferred press again, and hand it to the terminal if nobody is going to want it.
///
/// With `now` there is no more time to decide.
pub(super) fn settle_press<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    now: bool,
) {
    let Some(deferred) = processor.ctx.display().overlay.deferred.take() else { return };
    let press = &deferred.press;

    let grid = processor.ctx.terminal().grid();
    let unchanged = press.point.line >= grid.topmost_line()
        && press.point.line <= grid.bottommost_line()
        && viewport_to_point(grid.display_offset(), press.cell) == press.point
        && grid[press.point.line] == deferred.row;
    if unchanged {
        let overlay = &mut processor.ctx.display().overlay;
        if overlay.grid_press(press) {
            count_consumed(processor, press);
            processor.ctx.mark_dirty();
            return;
        }
        let undecided = overlay.layers.iter().any(|layer| layer.is_undecided(press));
        if undecided && !now && !deferred.remaining().is_zero() {
            overlay.deferred = Some(deferred);
            return;
        }
    }

    // Replay it, as if no time had passed.
    let overlay = &mut processor.ctx.display().overlay;
    overlay.grid_grab &= !button_bit(press.button);
    overlay.clear_focus();
    processor.ctx.mouse_mut().last_click_timestamp += deferred.at.elapsed();
    processor.mouse_input(ElementState::Pressed, press.button);
    if deferred.released {
        processor.mouse_input(ElementState::Released, press.button);
    }
    processor.ctx.mark_dirty();
}

/// What the terminal takes the next press of a button for, some time after the last one.
fn next_click(mouse: &Mouse, button: MouseButton, elapsed: Duration) -> ClickState {
    let continues = button == mouse.last_click_button && elapsed < CLICK_THRESHOLD;
    match mouse.click_state {
        ClickState::Click if continues => ClickState::DoubleClick,
        ClickState::DoubleClick if continues => ClickState::TripleClick,
        _ => ClickState::Click,
    }
}

/// Offer a click to the layers when the left button is released.
///
/// What counts as a click is up to the terminal, which handled the press and all motion since.
fn grid_click<T: EventListener, A: ActionContext<T>>(processor: &mut Processor<T, A>) {
    let mouse = processor.ctx.mouse();
    let is_click = mouse.left_button_state == ElementState::Pressed
        && mouse.click_state == ClickState::Click
        && !mouse.block_hint_launcher;
    // The terminal reports the release instead if Shift was let go.
    let reported = processor.ctx.mouse_mode() && !processor.ctx.modifiers().state().shift_key();
    if !is_click || reported {
        return;
    }

    let Some(click) = grid_press_at_pointer(processor, MouseButton::Left) else { return };
    if processor.ctx.display().overlay.grid_click(&click) {
        processor.ctx.mouse_mut().block_hint_launcher = true;
        processor.ctx.mark_dirty();
    }
}

/// Describe a press at the pointer, `None` if it is not on a free cell of the grid.
fn grid_press_at_pointer<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    button: MouseButton,
) -> Option<GridPress> {
    let size = processor.ctx.size_info();
    let mouse_mode = processor.ctx.mouse_mode();
    let modifiers = processor.ctx.modifiers().state();
    let display_offset = processor.ctx.terminal().grid().display_offset();
    let display = processor.ctx.display();
    let scale_factor = display.window.scale_factor;
    let overlay = &mut display.overlay;

    let position = overlay.pointer?;
    if overlay.pointer_grab != 0
        || (overlay.is_visible() && over_egui(overlay, position, scale_factor))
    {
        return None;
    }
    let (x, y) = (position.x as f32, position.y as f32);
    let cell = cell_at_physical(&size, &display.row_offsets, x, y)?;

    let logical = position.to_logical::<f32>(scale_factor);
    Some(GridPress {
        button,
        clicks: 1,
        modifiers,
        cell,
        point: viewport_to_point(display_offset, cell),
        position: egui::pos2(logical.x, logical.y),
        mouse_mode,
        covered: overlay.layers.iter().any(|layer| layer.covers(cell)),
    })
}

fn cursor_moved<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    position: PhysicalPosition<f64>,
) -> Route {
    let terminal_drag = terminal_button_down(processor);
    let display = processor.ctx.display();
    let scale_factor = display.window.scale_factor;
    let overlay = &mut display.overlay;

    let over =
        !terminal_drag && (overlay.pointer_grab != 0 || over_egui(overlay, position, scale_factor));
    let was_over = std::mem::replace(&mut overlay.pointer_over, over);

    if over && !was_over {
        // The terminal loses the pointer: drop its hover state (hint underline, cursor icon).
        let mouse = processor.ctx.mouse_mut();
        mouse.inside_text_area = false;
        mouse.hint_highlight_dirty = true;
    } else if !over && was_over {
        processor.reset_mouse_cursor();
    }

    if over {
        Route::Overlay
    } else if was_over {
        // egui needs to see the pointer leave its areas.
        Route::Both
    } else {
        Route::Passive
    }
}

fn mouse_input<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    state: ElementState,
    button: MouseButton,
) -> Route {
    let terminal_drag = terminal_button_down(processor);
    let display = processor.ctx.display();
    let scale_factor = display.window.scale_factor;
    let overlay = &mut display.overlay;
    let bit = button_bit(button);

    match state {
        ElementState::Pressed if overlay.is_visible() => {
            let over = !terminal_drag
                && overlay.pointer.is_some_and(|pos| over_egui(overlay, pos, scale_factor));
            if over {
                overlay.pointer_grab |= bit;
                Route::Overlay
            } else {
                // egui sees clicks outside of its areas too: they unfocus text fields and close
                // popups. The terminal handles them as usual.
                Route::Both
            }
        },
        ElementState::Released if overlay.pointer_grab & bit != 0 => {
            overlay.pointer_grab &= !bit;
            Route::Overlay
        },
        ElementState::Released if overlay.is_visible() => Route::Both,
        _ => Route::Terminal,
    }
}

fn touch_input<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    touch: &Touch,
    visible: bool,
) -> Route {
    let display = processor.ctx.display();
    let scale_factor = display.window.scale_factor;
    let overlay = &mut display.overlay;

    // A touch stays with whoever it started on.
    let grabbed = overlay.touch_grab.iter().position(|id| *id == touch.id);
    match (touch.phase, grabbed) {
        (TouchPhase::Started, _) if visible && over_egui(overlay, touch.location, scale_factor) => {
            overlay.touch_grab.push(touch.id);
            Route::Overlay
        },
        (TouchPhase::Moved, Some(_)) => Route::Overlay,
        (TouchPhase::Ended | TouchPhase::Cancelled, Some(index)) => {
            overlay.touch_grab.swap_remove(index);
            Route::Overlay
        },
        _ => Route::Terminal,
    }
}

/// Whether a window position is over something egui drew in the last frame.
fn over_egui(overlay: &Overlay, position: PhysicalPosition<f64>, scale_factor: f64) -> bool {
    overlay.runtime.as_ref().is_some_and(|runtime| runtime.is_over(position, scale_factor))
}

/// Whether a mouse button is held that was pressed in the terminal.
fn terminal_button_down<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
) -> bool {
    let mouse = processor.ctx.mouse();
    [mouse.left_button_state, mouse.middle_button_state, mouse.right_button_state]
        .contains(&ElementState::Pressed)
}

fn button_bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Right => 1 << 1,
        MouseButton::Middle => 1 << 2,
        MouseButton::Back => 1 << 3,
        MouseButton::Forward => 1 << 4,
        MouseButton::Other(_) => 1 << 5,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardShortcut {
    Copy,
    Paste,
}

/// Clipboard shortcuts for text fields: the usual GUI ones and the terminal ones.
fn clipboard_shortcut(key: &Key, modifiers: ModifiersState) -> Option<ClipboardShortcut> {
    let command =
        if cfg!(target_os = "macos") { modifiers.super_key() } else { modifiers.control_key() };

    match key {
        Key::Named(NamedKey::Paste) => Some(ClipboardShortcut::Paste),
        Key::Named(NamedKey::Copy) => Some(ClipboardShortcut::Copy),
        Key::Named(NamedKey::Insert) if modifiers.shift_key() => Some(ClipboardShortcut::Paste),
        Key::Character(c) if command && c.eq_ignore_ascii_case("v") => {
            Some(ClipboardShortcut::Paste)
        },
        // Plain `Ctrl+C` is handled by egui-winit itself; `Ctrl+Shift+C` is the terminal habit.
        Key::Character(c) if command && modifiers.shift_key() && c.eq_ignore_ascii_case("c") => {
            Some(ClipboardShortcut::Copy)
        },
        _ => None,
    }
}

impl Overlay {
    /// egui runtime, created on first use.
    pub(super) fn runtime(&mut self, window: &winit::window::Window) -> &mut Runtime {
        self.runtime.get_or_insert_with(|| {
            Runtime::new(window, &self.theme, &self.font, self.waker.clone())
        })
    }

    /// Catch egui up on pointer, modifiers and focus, which it only sees change while a layer is
    /// visible.
    ///
    /// Only call this when egui is about to run: until then it would miss further changes.
    pub(super) fn sync(&mut self, window: &winit::window::Window) {
        let runtime = self.runtime.get_or_insert_with(|| {
            Runtime::new(window, &self.theme, &self.font, self.waker.clone())
        });
        if std::mem::take(&mut self.out_of_sync) {
            // These are only used as opaque identifiers, egui-winit ignores them.
            let device_id = DeviceId::dummy();
            let pointer = match self.pointer {
                Some(position) => WindowEvent::CursorMoved { device_id, position },
                None => WindowEvent::CursorLeft { device_id },
            };
            let _ = runtime.state.on_window_event(window, &pointer);
            let modifiers = WindowEvent::ModifiersChanged(self.modifiers);
            let _ = runtime.state.on_window_event(window, &modifiers);
            // Without window focus egui hides the text cursor.
            runtime.state.egui_input_mut().focused = window.has_focus();
        }
    }

    /// Remember that the overlay got a key press, and the layer it was meant for.
    fn capture_key(&mut self, key: &KeyEvent, owner: Option<usize>) {
        if !self.captured_keys.iter().any(|(captured, _)| *captured == key.physical_key) {
            self.captured_keys.push((key.physical_key, owner));
        }
    }

    /// Visible terminal cell under the pointer, `None` while it is over egui.
    pub(super) fn pointer_cell(
        &self,
        size: &SizeInfo,
        row_offsets: &RowOffsets,
    ) -> Option<Point<usize>> {
        let position = self.pointer.filter(|_| !self.pointer_over)?;
        cell_at_physical(size, row_offsets, position.x as f32, position.y as f32)
    }
}

impl Runtime {
    /// Whether egui wants the pointer at a window position: it is over an area egui drew in the
    /// last frame, or dragging something of egui's.
    pub(super) fn is_over(&self, position: PhysicalPosition<f64>, scale_factor: f64) -> bool {
        let position = position.to_logical::<f32>(scale_factor);
        let layer = self.ctx.layer_id_at(egui::pos2(position.x, position.y));
        self.ctx.egui_is_using_pointer()
            || layer.is_some_and(|layer| layer.order != egui::Order::Background)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_shortcuts() {
        let ctrl = ModifiersState::CONTROL;
        let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
        let v = Key::Character("v".into());
        let c = Key::Character("C".into());

        if !cfg!(target_os = "macos") {
            assert_eq!(clipboard_shortcut(&v, ctrl), Some(ClipboardShortcut::Paste));
            assert_eq!(clipboard_shortcut(&v, ctrl_shift), Some(ClipboardShortcut::Paste));
            assert_eq!(clipboard_shortcut(&c, ctrl_shift), Some(ClipboardShortcut::Copy));
            assert_eq!(clipboard_shortcut(&c, ctrl), None);
        }
        assert_eq!(clipboard_shortcut(&v, ModifiersState::empty()), None);
        assert_eq!(
            clipboard_shortcut(&Key::Named(NamedKey::Insert), ModifiersState::SHIFT),
            Some(ClipboardShortcut::Paste)
        );
        assert_eq!(
            clipboard_shortcut(&Key::Named(NamedKey::Insert), ModifiersState::empty()),
            None
        );
    }

    #[test]
    fn repeats_follow_their_press() {
        // The terminal got the press: a layer that opened since does not get the repeats.
        assert_eq!(route_repeat(None, Some(0), true, || true), Route::Terminal);
        // The press closed the layer, or moved the keyboard to another one.
        assert_eq!(route_repeat(Some(Some(0)), None, true, || false), Route::Swallow);
        assert_eq!(route_repeat(Some(Some(0)), Some(1), false, || true), Route::Swallow);
        // Escape handled by a layer belongs to nobody afterwards.
        assert_eq!(route_repeat(Some(None), None, false, || false), Route::Swallow);
        assert_eq!(route_repeat(Some(None), Some(0), false, || true), Route::Swallow);
        // Still the same layer: typing repeats, activating a button does not.
        assert_eq!(route_repeat(Some(Some(0)), Some(0), false, || false), Route::Overlay);
        assert_eq!(route_repeat(Some(Some(0)), Some(0), true, || true), Route::Overlay);
        assert_eq!(route_repeat(Some(Some(0)), Some(0), true, || false), Route::Swallow);
    }

    #[test]
    fn clicks_are_counted_like_the_terminal_does() {
        let (left, right) = (MouseButton::Left, MouseButton::Right);
        let after = |click_state| Mouse { click_state, ..Mouse::default() };
        let soon = Duration::from_millis(100);
        assert_eq!(next_click(&after(ClickState::None), left, soon), ClickState::Click);
        assert_eq!(next_click(&after(ClickState::Click), left, soon), ClickState::DoubleClick);
        assert_eq!(next_click(&after(ClickState::Click), right, soon), ClickState::Click);
        assert_eq!(next_click(&after(ClickState::Click), left, CLICK_THRESHOLD), ClickState::Click);
        let double = after(ClickState::DoubleClick);
        assert_eq!(next_click(&double, left, soon), ClickState::TripleClick);
        assert_eq!(next_click(&after(ClickState::TripleClick), left, soon), ClickState::Click);
    }

    #[test]
    fn button_bits_are_distinct() {
        let buttons = [
            MouseButton::Left,
            MouseButton::Right,
            MouseButton::Middle,
            MouseButton::Back,
            MouseButton::Forward,
            MouseButton::Other(7),
        ];
        let all = buttons.iter().fold(0, |all, &button| {
            assert_eq!(all & button_bit(button), 0);
            all | button_bit(button)
        });
        assert_eq!(all.count_ones(), buttons.len() as u32);
    }
}
