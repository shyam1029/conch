//! Turning mouse events into the escape sequences a program asked for (mouse tracking modes
//! 9/1000/1002/1003 and formats X10/UTF-8/SGR/urxvt/SGR-pixels), using libghostty-vt's mouse
//! encoder. Programs that didn't ask for mouse events get nothing.

use std::ptr::{self, NonNull};

use conch_vt_sys as sys;

use crate::{Error, Mods, Terminal};

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// A button went down (the wheel counts as buttons 4–7).
    Press,
    /// A button came up.
    Release,
    /// The pointer moved.
    Motion,
}

/// Which button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    /// The primary button.
    Left,
    /// The secondary button.
    Right,
    /// The middle button (wheel click).
    Middle,
    /// Wheel up.
    WheelUp,
    /// Wheel down.
    WheelDown,
    /// Wheel left (horizontal scrolling).
    WheelLeft,
    /// Wheel right.
    WheelRight,
}

/// One mouse event, in pixels from the drawable's top-left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseEvent {
    /// What happened.
    pub action: MouseAction,
    /// The button pressed or released; `None` for motion with no button held.
    pub button: Option<MouseButton>,
    /// Modifiers held.
    pub mods: Mods,
    /// Pointer position in pixels.
    pub x: f32,
    /// Pointer position in pixels.
    pub y: f32,
}

/// The rendered terminal's geometry in pixels, to turn positions into cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseGeometry {
    /// The whole drawable.
    pub width: u32,
    /// The whole drawable.
    pub height: u32,
    /// One cell (non-zero).
    pub cell_width: u32,
    /// One cell (non-zero).
    pub cell_height: u32,
    /// Space around the cells, the same on every side.
    pub padding: u32,
}

/// Encodes mouse events for the program running in a terminal. Reuse one per terminal.
pub struct MouseEncoder {
    encoder: NonNull<sys::GhosttyMouseEncoderImpl>,
    /// Reused for every event.
    event: NonNull<sys::GhosttyMouseEventImpl>,
    /// Buttons currently held (for any-button-pressed motion reporting).
    buttons_down: u8,
}

// SAFETY: both handles are owned exclusively by this value; libghostty-vt creates no threads and
// keeps no thread-local state, so they may move between threads. All calls on them take
// `&mut self` (or `self` in `Drop`), so only one thread uses them at a time.
unsafe impl Send for MouseEncoder {}

impl std::fmt::Debug for MouseEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MouseEncoder")
            .field("buttons_down", &self.buttons_down)
            .finish_non_exhaustive()
    }
}

impl MouseEncoder {
    /// Creates an encoder that reports motion only when the pointer enters another cell (what
    /// xterm and Ghostty do).
    ///
    /// # Panics
    ///
    /// If libghostty-vt can't allocate it (out of memory).
    pub fn new() -> Self {
        let mut encoder: sys::GhosttyMouseEncoder = ptr::null_mut();
        let mut event: sys::GhosttyMouseEvent = ptr::null_mut();
        // SAFETY: NULL allocators select the default allocator; the out pointers are valid,
        // writable locals. Each handle is checked below and freed if either step failed.
        let codes = unsafe {
            [
                sys::ghostty_mouse_encoder_new(ptr::null(), &raw mut encoder),
                sys::ghostty_mouse_event_new(ptr::null(), &raw mut event),
            ]
        };
        if let (true, Some(encoder), Some(event)) = (
            codes.iter().all(|&c| c == sys::GHOSTTY_SUCCESS),
            NonNull::new(encoder),
            NonNull::new(event),
        ) {
            let on = true;
            // SAFETY: the encoder is live and owned here; TRACK_LAST_CELL takes a `bool *`, read
            // during the call.
            unsafe {
                check(sys::ghostty_mouse_encoder_set(
                    encoder.as_ptr(),
                    sys::GHOSTTY_MOUSE_ENCODER_OPT_TRACK_LAST_CELL,
                    (&raw const on).cast(),
                ));
            }
            return Self {
                encoder,
                event,
                buttons_down: 0,
            };
        }
        // SAFETY: both `_free` functions accept NULL (documented) and nothing else holds these.
        unsafe {
            sys::ghostty_mouse_event_free(event);
            sys::ghostty_mouse_encoder_free(encoder);
        }
        panic!("libghostty-vt could not allocate a mouse encoder (out of memory)");
    }

    /// Encodes `event` for the program running in `terminal`, drawn with `geometry`, and appends
    /// the bytes to `out`. Appends nothing if the program didn't ask for this kind of event.
    ///
    /// # Panics
    ///
    /// Only if libghostty-vt breaks its documented contract (a library bug).
    pub fn encode(
        &mut self,
        terminal: &Terminal,
        geometry: MouseGeometry,
        event: &MouseEvent,
        out: &mut Vec<u8>,
    ) {
        self.track_buttons(event);
        // Motion while a button is held is a drag of that button (the lowest one held).
        let button = match (event.action, event.button) {
            (MouseAction::Motion, None) => self.held_button(),
            (_, button) => button,
        };
        let size = sys::GhosttyMouseEncoderSize {
            size: size_of::<sys::GhosttyMouseEncoderSize>(),
            screen_width: geometry.width.max(1),
            screen_height: geometry.height.max(1),
            cell_width: geometry.cell_width.max(1),
            cell_height: geometry.cell_height.max(1),
            padding_top: geometry.padding,
            padding_bottom: geometry.padding,
            padding_right: geometry.padding,
            padding_left: geometry.padding,
        };
        let any_pressed = self.buttons_down != 0;
        let enc = self.encoder.as_ptr();
        let ev = self.event.as_ptr();
        // SAFETY: both handles are live and used only here (`&mut self`). `terminal.raw()` is
        // live; `set_from_terminal` only reads its modes, and `Terminal` isn't `Sync`. SIZE takes
        // a `GhosttyMouseEncoderSize *` (sized struct, `size` set) and ANY_BUTTON_PRESSED a
        // `bool *`, both read during the call.
        unsafe {
            check(sys::ghostty_mouse_encoder_set_from_terminal(
                enc,
                terminal.raw(),
            ));
            check(sys::ghostty_mouse_encoder_set(
                enc,
                sys::GHOSTTY_MOUSE_ENCODER_OPT_SIZE,
                (&raw const size).cast(),
            ));
            check(sys::ghostty_mouse_encoder_set(
                enc,
                sys::GHOSTTY_MOUSE_ENCODER_OPT_ANY_BUTTON_PRESSED,
                (&raw const any_pressed).cast(),
            ));
            check(sys::ghostty_mouse_event_set_action(
                ev,
                match event.action {
                    MouseAction::Press => sys::GHOSTTY_MOUSE_ACTION_PRESS,
                    MouseAction::Release => sys::GHOSTTY_MOUSE_ACTION_RELEASE,
                    MouseAction::Motion => sys::GHOSTTY_MOUSE_ACTION_MOTION,
                },
            ));
            match button {
                Some(button) => check(sys::ghostty_mouse_event_set_button(ev, raw_button(button))),
                None => check(sys::ghostty_mouse_event_clear_button(ev)),
            }
            check(sys::ghostty_mouse_event_set_mods(ev, event.mods.bits()));
            check(sys::ghostty_mouse_event_set_position(
                ev,
                sys::GhosttyMousePosition {
                    x: event.x,
                    y: event.y,
                },
            ));
        }
        // Mouse sequences are short; 128 bytes is the size the header recommends.
        let mut buf = [0_u8; 128];
        let mut written = 0;
        // SAFETY: both handles are live; `buf` is valid for `buf.len()` writes; `written` is a
        // valid out location.
        let code = unsafe {
            sys::ghostty_mouse_encoder_encode(
                enc,
                ev,
                buf.as_mut_ptr(),
                buf.len(),
                &raw mut written,
            )
        };
        // Out of space can't happen for a 128-byte buffer (documented as enough); anything it
        // didn't write is simply not sent.
        if Error::check(code).is_ok() {
            out.extend_from_slice(&buf[..written.min(buf.len())]);
        }
    }

    /// Forgets which buttons are held, for when a release can't arrive (focus lost mid-drag).
    pub fn reset_buttons(&mut self) {
        self.buttons_down = 0;
    }

    /// The lowest held button: Left, then Right, then Middle.
    fn held_button(&self) -> Option<MouseButton> {
        [
            (1, MouseButton::Left),
            (2, MouseButton::Right),
            (4, MouseButton::Middle),
        ]
        .into_iter()
        .find(|&(bit, _)| self.buttons_down & bit != 0)
        .map(|(_, button)| button)
    }

    /// Keeps track of held buttons (the wheel doesn't count).
    fn track_buttons(&mut self, event: &MouseEvent) {
        let bit = match event.button {
            Some(MouseButton::Left) => 1,
            Some(MouseButton::Right) => 2,
            Some(MouseButton::Middle) => 4,
            _ => return,
        };
        match event.action {
            MouseAction::Press => self.buttons_down |= bit,
            MouseAction::Release => self.buttons_down &= !bit,
            MouseAction::Motion => {}
        }
    }
}

impl Default for MouseEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MouseEncoder {
    fn drop(&mut self) {
        // SAFETY: both handles came from successful `_new` calls, are owned by this value, and
        // are never used again after this.
        unsafe {
            sys::ghostty_mouse_event_free(self.event.as_ptr());
            sys::ghostty_mouse_encoder_free(self.encoder.as_ptr());
        }
    }
}

fn raw_button(button: MouseButton) -> sys::GhosttyMouseButton {
    match button {
        MouseButton::Left => sys::GHOSTTY_MOUSE_BUTTON_LEFT,
        MouseButton::Right => sys::GHOSTTY_MOUSE_BUTTON_RIGHT,
        MouseButton::Middle => sys::GHOSTTY_MOUSE_BUTTON_MIDDLE,
        MouseButton::WheelUp => sys::GHOSTTY_MOUSE_BUTTON_FOUR,
        MouseButton::WheelDown => sys::GHOSTTY_MOUSE_BUTTON_FIVE,
        MouseButton::WheelLeft => sys::GHOSTTY_MOUSE_BUTTON_SIX,
        MouseButton::WheelRight => sys::GHOSTTY_MOUSE_BUTTON_SEVEN,
    }
}

/// Reports a rejected call. Only a library bug can cause one; the event is then encoded with
/// whatever was set, which at worst reports the wrong cell. (No panic: this runs on the
/// session's IO thread, and a lost mouse event is better than a lost session.)
fn check(code: sys::GhosttyResult) {
    if let Err(err) = Error::check(code) {
        debug_assert!(false, "libghostty-vt rejected a mouse encoder call: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 × 20 px cells, no padding.
    const GEOMETRY: MouseGeometry = MouseGeometry {
        width: 800,
        height: 480,
        cell_width: 10,
        cell_height: 20,
        padding: 0,
    };

    fn event(action: MouseAction, button: Option<MouseButton>, col: u16, row: u16) -> MouseEvent {
        MouseEvent {
            action,
            button,
            mods: Mods::NONE,
            // The middle of the cell.
            x: f32::from(col) * 10.0 + 5.0,
            y: f32::from(row) * 20.0 + 10.0,
        }
    }

    fn encode(terminal: &Terminal, encoder: &mut MouseEncoder, event: &MouseEvent) -> Vec<u8> {
        let mut out = Vec::new();
        encoder.encode(terminal, GEOMETRY, event, &mut out);
        out
    }

    #[test]
    fn nothing_without_mouse_tracking() {
        let terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = MouseEncoder::new();
        let press = event(MouseAction::Press, Some(MouseButton::Left), 2, 3);
        assert_eq!(encode(&terminal, &mut encoder, &press), b"");
    }

    #[test]
    fn sgr_press_release_and_wheel() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        terminal.write(b"\x1b[?1000h\x1b[?1006h");
        let mut encoder = MouseEncoder::new();
        // Column 2, row 3 → 1-based 3;4.
        let press = event(MouseAction::Press, Some(MouseButton::Left), 2, 3);
        assert_eq!(encode(&terminal, &mut encoder, &press), b"\x1b[<0;3;4M");
        let release = event(MouseAction::Release, Some(MouseButton::Left), 2, 3);
        assert_eq!(encode(&terminal, &mut encoder, &release), b"\x1b[<0;3;4m");
        let wheel = event(MouseAction::Press, Some(MouseButton::WheelUp), 0, 0);
        assert_eq!(encode(&terminal, &mut encoder, &wheel), b"\x1b[<64;1;1M");
    }

    #[test]
    fn motion_is_reported_per_cell_only_when_asked() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        terminal.write(b"\x1b[?1000h\x1b[?1006h");
        let mut encoder = MouseEncoder::new();
        let motion = event(MouseAction::Motion, None, 5, 5);
        assert_eq!(
            encode(&terminal, &mut encoder, &motion),
            b"",
            "1000 reports no motion"
        );
        terminal.write(b"\x1b[?1003h");
        assert_eq!(encode(&terminal, &mut encoder, &motion), b"\x1b[<35;6;6M");
        assert_eq!(
            encode(&terminal, &mut encoder, &motion),
            b"",
            "same cell: nothing"
        );
    }

    #[test]
    fn a_drag_reports_the_held_button() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        terminal.write(b"\x1b[?1002h\x1b[?1006h");
        let mut encoder = MouseEncoder::new();
        let press = event(MouseAction::Press, Some(MouseButton::Left), 1, 1);
        assert_eq!(encode(&terminal, &mut encoder, &press), b"\x1b[<0;2;2M");
        // Motion with no button given, while Left is held: a left-button drag (32 = 0 + motion).
        let drag = event(MouseAction::Motion, None, 3, 1);
        assert_eq!(encode(&terminal, &mut encoder, &drag), b"\x1b[<32;4;2M");
    }

    #[test]
    fn forgetting_held_buttons_stops_drag_reports() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        terminal.write(b"\x1b[?1002h\x1b[?1006h");
        let mut encoder = MouseEncoder::new();
        let press = event(MouseAction::Press, Some(MouseButton::Left), 1, 1);
        encode(&terminal, &mut encoder, &press);
        // The release never arrived (focus lost mid-drag).
        encoder.reset_buttons();
        let motion = event(MouseAction::Motion, None, 3, 1);
        assert_eq!(
            encode(&terminal, &mut encoder, &motion),
            b"",
            "1002 reports drags only"
        );
    }
}
