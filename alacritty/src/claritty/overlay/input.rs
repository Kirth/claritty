//! Routing of window events between egui and the terminal.

use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceId, ElementState, Ime, KeyEvent, MouseButton, Touch, TouchPhase, WindowEvent,
};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::term::ClipboardType;

use crate::claritty::overlay::{Overlay, Runtime};
use crate::input::{ActionContext, Processor};

/// Offer a window event to the overlay.
///
/// Returns `true` if the overlay consumed the event and the terminal must not see it. Does
/// nothing and returns `false` unless a layer is visible or egui still owns a key or button.
pub fn handle_window_event<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    event: &WindowEvent,
) -> bool {
    let overlay = &mut processor.ctx.display().overlay;

    // Track pointer and modifiers even while hidden, for layers that open later.
    match event {
        WindowEvent::CursorMoved { position, .. } => overlay.pointer = Some(*position),
        WindowEvent::CursorLeft { .. } => overlay.pointer = None,
        WindowEvent::ModifiersChanged(modifiers) => overlay.modifiers = *modifiers,
        _ => (),
    }

    let visible = overlay.is_visible();
    let owns_input = !overlay.captured_keys.is_empty()
        || overlay.pointer_grab != 0
        || !overlay.touch_grab.is_empty();
    if overlay.failed || (!visible && !owns_input) {
        return false;
    }

    let route = match event {
        WindowEvent::KeyboardInput { event: key, is_synthetic: false, .. } => {
            keyboard(processor, key, visible)
        },
        WindowEvent::Ime(ime) => {
            let to_overlay = visible && keyboard_to_overlay(&processor.ctx.display().overlay);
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
        Route::Overlay | Route::Both | Route::Passive => {
            let display = processor.ctx.display();
            let window = display.window.winit_window();
            let runtime = display.overlay.runtime(window);
            let _ = runtime.state.on_window_event(window, event);
            if route == Route::Overlay && matches!(event, WindowEvent::CursorMoved { .. }) {
                // The terminal hides the mouse cursor while typing.
                display.window.set_mouse_visible(true);
            }
            if route != Route::Passive {
                processor.ctx.mark_dirty();
            }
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
    /// Like `Both`, but nothing egui shows can have changed, so no redraw is needed.
    Passive,
    /// Consumed, already handled by the overlay.
    Handled,
}

fn keyboard<T: EventListener, A: ActionContext<T>>(
    processor: &mut Processor<T, A>,
    key: &KeyEvent,
    visible: bool,
) -> Route {
    let modifiers = processor.ctx.modifiers().state();
    let overlay = &mut processor.ctx.display().overlay;

    // A release goes wherever its press went.
    if key.state == ElementState::Released {
        return match overlay.captured_keys.iter().position(|k| *k == key.physical_key) {
            Some(index) => {
                overlay.captured_keys.swap_remove(index);
                Route::Overlay
            },
            None => Route::Terminal,
        };
    }

    if !visible {
        return Route::Terminal;
    }

    // Escape goes to the topmost visible layer that wants it.
    if key.logical_key == Key::Named(NamedKey::Escape)
        && overlay.layers.iter_mut().rev().filter(|layer| layer.visible()).any(|l| l.on_escape())
    {
        overlay.capture_key(key);
        return Route::Handled;
    }

    if !keyboard_to_overlay(overlay) {
        return Route::Terminal;
    }
    overlay.capture_key(key);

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

/// Whether keyboard input goes to egui rather than the terminal.
fn keyboard_to_overlay(overlay: &Overlay) -> bool {
    overlay.layers.iter().any(|layer| layer.visible() && layer.captures_keyboard())
        || overlay.runtime.as_ref().is_some_and(|runtime| runtime.ctx.text_edit_focused())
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
        let runtime =
            self.runtime.get_or_insert_with(|| Runtime::new(window, &self.theme, &self.font));

        // egui only sees window events while a layer is visible: catch up on what it missed.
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

        runtime
    }

    fn capture_key(&mut self, key: &KeyEvent) {
        if !self.captured_keys.contains(&key.physical_key) {
            self.captured_keys.push(key.physical_key);
        }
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
