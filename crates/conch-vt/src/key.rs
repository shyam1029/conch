//! Keyboard input: turning key presses into the bytes a program expects, with libghostty-vt's
//! key encoder.
//!
//! The encoding depends on what the running program asked for (cursor-key application mode, the
//! kitty keyboard protocol, …), so [`KeyEncoder::encode`] reads the terminal's current modes on
//! every call. Callers pass raw macOS values — [`Key::from_macos_keycode`] and
//! [`Mods::from_macos_flags`] do the mapping — so it's all testable without `AppKit`.
//!
//! ```
//! use conch_vt::{Key, KeyAction, KeyEncoder, KeyEvent, Mods, Terminal};
//!
//! let terminal = Terminal::new(80, 24)?;
//! let mut encoder = KeyEncoder::new();
//! let ctrl_c = KeyEvent {
//!     action: KeyAction::Press,
//!     key: Key::from_macos_keycode(0x08), // kVK_ANSI_C
//!     mods: Mods::from_macos_flags(1 << 18), // NSEvent.ModifierFlags.control
//!     text: "c".into(),
//!     ..KeyEvent::default()
//! };
//! let mut bytes = Vec::new();
//! encoder.encode(&terminal, &ctrl_c, &mut bytes);
//! assert_eq!(bytes, b"\x03");
//! # Ok::<(), conch_vt::Error>(())
//! ```

use std::fmt;
use std::ops::{BitOr, BitOrAssign};
use std::ptr::{self, NonNull};

use conch_vt_sys as sys;

use crate::{Error, Terminal};

/// A physical key, independent of the keyboard layout (the "a" key is `A` on a Russian layout
/// too). Values follow the W3C UI Events `KeyboardEvent.code` set, as libghostty-vt defines them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Key(sys::GhosttyKey);

impl Key {
    /// Whether it's a modifier key (Shift, Control, Option or Command, either side) or Caps Lock.
    pub fn is_modifier(self) -> bool {
        matches!(
            self.0,
            sys::GHOSTTY_KEY_SHIFT_LEFT
                | sys::GHOSTTY_KEY_SHIFT_RIGHT
                | sys::GHOSTTY_KEY_CONTROL_LEFT
                | sys::GHOSTTY_KEY_CONTROL_RIGHT
                | sys::GHOSTTY_KEY_ALT_LEFT
                | sys::GHOSTTY_KEY_ALT_RIGHT
                | sys::GHOSTTY_KEY_META_LEFT
                | sys::GHOSTTY_KEY_META_RIGHT
                | sys::GHOSTTY_KEY_CAPS_LOCK
        )
    }

    /// A key libghostty-vt doesn't know; it's encoded from its text alone.
    pub const UNIDENTIFIED: Key = Key(sys::GHOSTTY_KEY_UNIDENTIFIED);
    /// The A key.
    pub const A: Key = Key(sys::GHOSTTY_KEY_A);
    /// Return.
    pub const ENTER: Key = Key(sys::GHOSTTY_KEY_ENTER);
    /// Tab.
    pub const TAB: Key = Key(sys::GHOSTTY_KEY_TAB);
    /// Space bar.
    pub const SPACE: Key = Key(sys::GHOSTTY_KEY_SPACE);
    /// Backspace (labelled "delete" on Mac keyboards).
    pub const BACKSPACE: Key = Key(sys::GHOSTTY_KEY_BACKSPACE);
    /// Forward delete.
    pub const DELETE: Key = Key(sys::GHOSTTY_KEY_DELETE);
    /// Escape.
    pub const ESCAPE: Key = Key(sys::GHOSTTY_KEY_ESCAPE);
    /// Up arrow.
    pub const ARROW_UP: Key = Key(sys::GHOSTTY_KEY_ARROW_UP);
    /// Down arrow.
    pub const ARROW_DOWN: Key = Key(sys::GHOSTTY_KEY_ARROW_DOWN);
    /// Left arrow.
    pub const ARROW_LEFT: Key = Key(sys::GHOSTTY_KEY_ARROW_LEFT);
    /// Right arrow.
    pub const ARROW_RIGHT: Key = Key(sys::GHOSTTY_KEY_ARROW_RIGHT);
    /// F1.
    pub const F1: Key = Key(sys::GHOSTTY_KEY_F1);
    /// Enter on the numeric keypad.
    pub const NUMPAD_ENTER: Key = Key(sys::GHOSTTY_KEY_NUMPAD_ENTER);

    /// Maps a macOS virtual key code (`NSEvent.keyCode`, Carbon's `kVK_*`) to a physical key.
    /// Unknown codes give [`Key::UNIDENTIFIED`].
    #[allow(
        clippy::too_many_lines,
        reason = "a lookup table: one line per key code"
    )]
    pub fn from_macos_keycode(code: u16) -> Key {
        #[allow(clippy::wildcard_imports)]
        use sys::*;
        Key(match code {
            0x00 => GHOSTTY_KEY_A,
            0x01 => GHOSTTY_KEY_S,
            0x02 => GHOSTTY_KEY_D,
            0x03 => GHOSTTY_KEY_F,
            0x04 => GHOSTTY_KEY_H,
            0x05 => GHOSTTY_KEY_G,
            0x06 => GHOSTTY_KEY_Z,
            0x07 => GHOSTTY_KEY_X,
            0x08 => GHOSTTY_KEY_C,
            0x09 => GHOSTTY_KEY_V,
            0x0A => GHOSTTY_KEY_INTL_BACKSLASH, // ISO section key
            0x0B => GHOSTTY_KEY_B,
            0x0C => GHOSTTY_KEY_Q,
            0x0D => GHOSTTY_KEY_W,
            0x0E => GHOSTTY_KEY_E,
            0x0F => GHOSTTY_KEY_R,
            0x10 => GHOSTTY_KEY_Y,
            0x11 => GHOSTTY_KEY_T,
            0x12 => GHOSTTY_KEY_DIGIT_1,
            0x13 => GHOSTTY_KEY_DIGIT_2,
            0x14 => GHOSTTY_KEY_DIGIT_3,
            0x15 => GHOSTTY_KEY_DIGIT_4,
            0x16 => GHOSTTY_KEY_DIGIT_6,
            0x17 => GHOSTTY_KEY_DIGIT_5,
            0x18 => GHOSTTY_KEY_EQUAL,
            0x19 => GHOSTTY_KEY_DIGIT_9,
            0x1A => GHOSTTY_KEY_DIGIT_7,
            0x1B => GHOSTTY_KEY_MINUS,
            0x1C => GHOSTTY_KEY_DIGIT_8,
            0x1D => GHOSTTY_KEY_DIGIT_0,
            0x1E => GHOSTTY_KEY_BRACKET_RIGHT,
            0x1F => GHOSTTY_KEY_O,
            0x20 => GHOSTTY_KEY_U,
            0x21 => GHOSTTY_KEY_BRACKET_LEFT,
            0x22 => GHOSTTY_KEY_I,
            0x23 => GHOSTTY_KEY_P,
            0x24 => GHOSTTY_KEY_ENTER,
            0x25 => GHOSTTY_KEY_L,
            0x26 => GHOSTTY_KEY_J,
            0x27 => GHOSTTY_KEY_QUOTE,
            0x28 => GHOSTTY_KEY_K,
            0x29 => GHOSTTY_KEY_SEMICOLON,
            0x2A => GHOSTTY_KEY_BACKSLASH,
            0x2B => GHOSTTY_KEY_COMMA,
            0x2C => GHOSTTY_KEY_SLASH,
            0x2D => GHOSTTY_KEY_N,
            0x2E => GHOSTTY_KEY_M,
            0x2F => GHOSTTY_KEY_PERIOD,
            0x30 => GHOSTTY_KEY_TAB,
            0x31 => GHOSTTY_KEY_SPACE,
            0x32 => GHOSTTY_KEY_BACKQUOTE,
            0x33 => GHOSTTY_KEY_BACKSPACE, // labelled "delete" on Mac keyboards
            0x35 => GHOSTTY_KEY_ESCAPE,
            0x36 => GHOSTTY_KEY_META_RIGHT,
            0x37 => GHOSTTY_KEY_META_LEFT,
            0x38 => GHOSTTY_KEY_SHIFT_LEFT,
            0x39 => GHOSTTY_KEY_CAPS_LOCK,
            0x3A => GHOSTTY_KEY_ALT_LEFT,
            0x3B => GHOSTTY_KEY_CONTROL_LEFT,
            0x3C => GHOSTTY_KEY_SHIFT_RIGHT,
            0x3D => GHOSTTY_KEY_ALT_RIGHT,
            0x3E => GHOSTTY_KEY_CONTROL_RIGHT,
            0x3F => GHOSTTY_KEY_FN,
            0x40 => GHOSTTY_KEY_F17,
            0x41 => GHOSTTY_KEY_NUMPAD_DECIMAL,
            0x43 => GHOSTTY_KEY_NUMPAD_MULTIPLY,
            0x45 => GHOSTTY_KEY_NUMPAD_ADD,
            0x47 => GHOSTTY_KEY_NUM_LOCK, // "clear" on Mac keypads
            0x48 => GHOSTTY_KEY_AUDIO_VOLUME_UP,
            0x49 => GHOSTTY_KEY_AUDIO_VOLUME_DOWN,
            0x4A => GHOSTTY_KEY_AUDIO_VOLUME_MUTE,
            0x4B => GHOSTTY_KEY_NUMPAD_DIVIDE,
            0x4C => GHOSTTY_KEY_NUMPAD_ENTER,
            0x4E => GHOSTTY_KEY_NUMPAD_SUBTRACT,
            0x4F => GHOSTTY_KEY_F18,
            0x50 => GHOSTTY_KEY_F19,
            0x51 => GHOSTTY_KEY_NUMPAD_EQUAL,
            0x52 => GHOSTTY_KEY_NUMPAD_0,
            0x53 => GHOSTTY_KEY_NUMPAD_1,
            0x54 => GHOSTTY_KEY_NUMPAD_2,
            0x55 => GHOSTTY_KEY_NUMPAD_3,
            0x56 => GHOSTTY_KEY_NUMPAD_4,
            0x57 => GHOSTTY_KEY_NUMPAD_5,
            0x58 => GHOSTTY_KEY_NUMPAD_6,
            0x59 => GHOSTTY_KEY_NUMPAD_7,
            0x5A => GHOSTTY_KEY_F20,
            0x5B => GHOSTTY_KEY_NUMPAD_8,
            0x5C => GHOSTTY_KEY_NUMPAD_9,
            0x5D => GHOSTTY_KEY_INTL_YEN,
            0x5E => GHOSTTY_KEY_INTL_RO,
            0x5F => GHOSTTY_KEY_NUMPAD_COMMA,
            0x60 => GHOSTTY_KEY_F5,
            0x61 => GHOSTTY_KEY_F6,
            0x62 => GHOSTTY_KEY_F7,
            0x63 => GHOSTTY_KEY_F3,
            0x64 => GHOSTTY_KEY_F8,
            0x65 => GHOSTTY_KEY_F9,
            0x67 => GHOSTTY_KEY_F11,
            0x69 => GHOSTTY_KEY_F13,
            0x6A => GHOSTTY_KEY_F16,
            0x6B => GHOSTTY_KEY_F14,
            0x6D => GHOSTTY_KEY_F10,
            0x6E => GHOSTTY_KEY_CONTEXT_MENU,
            0x6F => GHOSTTY_KEY_F12,
            0x71 => GHOSTTY_KEY_F15,
            0x72 => GHOSTTY_KEY_INSERT, // "help" on old Mac keyboards, Insert on PC ones
            0x73 => GHOSTTY_KEY_HOME,
            0x74 => GHOSTTY_KEY_PAGE_UP,
            0x75 => GHOSTTY_KEY_DELETE, // forward delete
            0x76 => GHOSTTY_KEY_F4,
            0x77 => GHOSTTY_KEY_END,
            0x78 => GHOSTTY_KEY_F2,
            0x79 => GHOSTTY_KEY_PAGE_DOWN,
            0x7A => GHOSTTY_KEY_F1,
            0x7B => GHOSTTY_KEY_ARROW_LEFT,
            0x7C => GHOSTTY_KEY_ARROW_RIGHT,
            0x7D => GHOSTTY_KEY_ARROW_DOWN,
            0x7E => GHOSTTY_KEY_ARROW_UP,
            // Unused codes, and JIS Eisu (0x66) / Kana (0x68): libghostty-vt 1.1.0 has no
            // Lang1/Lang2 keys, and they send nothing anyway.
            _ => GHOSTTY_KEY_UNIDENTIFIED,
        })
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({})", self.0)
    }
}

/// Modifier keys held (and lock keys active) during a key event, including which side.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mods(u16);

impl Mods {
    /// No modifiers.
    pub const NONE: Mods = Mods(0);
    /// Shift.
    pub const SHIFT: Mods = Mods(1 << 0);
    /// Control.
    pub const CTRL: Mods = Mods(1 << 1);
    /// Option (alt).
    pub const ALT: Mods = Mods(1 << 2);
    /// Command (super).
    pub const SUPER: Mods = Mods(1 << 3);
    /// Caps Lock is on.
    pub const CAPS_LOCK: Mods = Mods(1 << 4);
    /// Num Lock is on.
    pub const NUM_LOCK: Mods = Mods(1 << 5);
    /// The right Shift (only meaningful with [`SHIFT`](Self::SHIFT)).
    pub const SHIFT_SIDE: Mods = Mods(1 << 6);
    /// The right Control (only meaningful with [`CTRL`](Self::CTRL)).
    pub const CTRL_SIDE: Mods = Mods(1 << 7);
    /// The right Option (only meaningful with [`ALT`](Self::ALT)).
    pub const ALT_SIDE: Mods = Mods(1 << 8);
    /// The right Command (only meaningful with [`SUPER`](Self::SUPER)).
    pub const SUPER_SIDE: Mods = Mods(1 << 9);

    /// The raw libghostty-vt bitmask.
    pub(crate) fn bits(self) -> u16 {
        self.0
    }

    /// The modifiers in both `self` and `other`.
    #[must_use]
    pub fn intersection(self, other: Mods) -> Mods {
        Mods(self.0 & other.0)
    }

    /// Whether all of `other` is set.
    pub fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no modifier is set.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Maps raw `NSEvent.ModifierFlags` bits, including the device-dependent bits that tell left
    /// from right. With both keys of a pair held, the right one is reported (as Ghostty does).
    pub fn from_macos_flags(flags: u64) -> Mods {
        // NSEvent.ModifierFlags (device-independent).
        const CAPS_LOCK: u64 = 1 << 16;
        const SHIFT: u64 = 1 << 17;
        const CONTROL: u64 = 1 << 18;
        const OPTION: u64 = 1 << 19;
        const COMMAND: u64 = 1 << 20;
        // IOKit NX_DEVICE*KEYMASK (device-dependent): set for the right-hand key.
        const RIGHT_SHIFT: u64 = 0x0004;
        const RIGHT_CONTROL: u64 = 0x2000;
        const RIGHT_OPTION: u64 = 0x0040;
        const RIGHT_COMMAND: u64 = 0x0010;

        let mut mods = Mods::NONE;
        for (modifier, right, mod_bit, side_bit) in [
            (SHIFT, RIGHT_SHIFT, Mods::SHIFT, Mods::SHIFT_SIDE),
            (CONTROL, RIGHT_CONTROL, Mods::CTRL, Mods::CTRL_SIDE),
            (OPTION, RIGHT_OPTION, Mods::ALT, Mods::ALT_SIDE),
            (COMMAND, RIGHT_COMMAND, Mods::SUPER, Mods::SUPER_SIDE),
        ] {
            if flags & modifier != 0 {
                mods |= mod_bit;
                if flags & right != 0 {
                    mods |= side_bit;
                }
            }
        }
        if flags & CAPS_LOCK != 0 {
            mods |= Mods::CAPS_LOCK;
        }
        mods
    }
}

impl BitOr for Mods {
    type Output = Mods;
    fn bitor(self, rhs: Mods) -> Mods {
        Mods(self.0 | rhs.0)
    }
}

impl BitOrAssign for Mods {
    fn bitor_assign(&mut self, rhs: Mods) {
        self.0 |= rhs.0;
    }
}

impl fmt::Debug for Mods {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Mods({:#06x})", self.0)
    }
}

/// What happened to the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyAction {
    /// Pressed.
    #[default]
    Press,
    /// Held down, repeating.
    Repeat,
    /// Released (sent only to programs that ask for releases, e.g. via the kitty protocol).
    Release,
}

/// One key event, with raw values already mapped (see [`Key`] and [`Mods`]).
#[derive(Debug, Clone, Default)]
pub struct KeyEvent {
    /// Press, repeat or release.
    pub action: KeyAction,
    /// The physical key.
    pub key: Key,
    /// Modifiers held.
    pub mods: Mods,
    /// Modifiers the keyboard layout used to produce `text` (for example Shift for "A"), so the
    /// encoder doesn't apply them again.
    pub consumed_mods: Mods,
    /// The text the key produced on the current layout (`NSEvent.characters`). Text containing
    /// control characters (C0, DEL, C1) or macOS's private-use function-key characters is ignored
    /// automatically; the key is then encoded from [`key`](Self::key) and the modifiers (so
    /// Ctrl+letter works on any layout).
    pub text: String,
    /// The character the key produces without modifiers (for the kitty protocol and
    /// option-as-alt).
    pub unshifted: Option<char>,
    /// The key is part of an input-method composition (dead key, IME).
    pub composing: bool,
}

/// Whether macOS's Option key acts as Alt (sending an ESC prefix, as shells expect for word
/// movement) or types special characters (the macOS default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptionAsAlt {
    /// Option types characters (Option+e → dead key, Option+b → "∫").
    #[default]
    No,
    /// Both Option keys act as Alt.
    Both,
    /// Only the left Option key acts as Alt.
    Left,
    /// Only the right Option key acts as Alt.
    Right,
}

/// Turns key events into bytes for the program, following the terminal's current input modes.
/// Reuse one per terminal.
///
/// `Send` but not `Sync`: use it from one thread at a time (the IO thread).
pub struct KeyEncoder {
    encoder: NonNull<sys::GhosttyKeyEncoderImpl>,
    /// Reused for every event; its text is cleared after each `encode`.
    event: NonNull<sys::GhosttyKeyEventImpl>,
    option_as_alt: OptionAsAlt,
}

// SAFETY: both handles are owned exclusively by this value; libghostty-vt creates no threads and
// keeps no thread-local state, so they may move between threads. All calls on them take
// `&mut self` (or `self` in `Drop`), so only one thread uses them at a time. The event never keeps
// a pointer to caller text past `encode`: a guard clears it on every path, including panics.
unsafe impl Send for KeyEncoder {}

impl KeyEncoder {
    /// Creates an encoder.
    ///
    /// # Panics
    ///
    /// If libghostty-vt can't allocate it (out of memory).
    pub fn new() -> Self {
        let mut encoder: sys::GhosttyKeyEncoder = ptr::null_mut();
        let mut event: sys::GhosttyKeyEvent = ptr::null_mut();
        // SAFETY: NULL allocators select the default allocator; the out pointers are valid,
        // writable locals. Each handle is checked below and freed if either step failed.
        let codes = unsafe {
            [
                sys::ghostty_key_encoder_new(ptr::null(), &raw mut encoder),
                sys::ghostty_key_event_new(ptr::null(), &raw mut event),
            ]
        };
        if let (true, Some(encoder), Some(event)) = (
            codes.iter().all(|&c| c == sys::GHOSTTY_SUCCESS),
            NonNull::new(encoder),
            NonNull::new(event),
        ) {
            return Self {
                encoder,
                event,
                option_as_alt: OptionAsAlt::No,
            };
        }
        // SAFETY: both `_free` functions accept NULL (documented) and nothing else holds these.
        unsafe {
            sys::ghostty_key_event_free(event);
            sys::ghostty_key_encoder_free(encoder);
        }
        panic!("libghostty-vt could not allocate a key encoder (out of memory)");
    }

    /// Sets how the Option key behaves. Kept across calls to [`encode`](Self::encode).
    pub fn set_option_as_alt(&mut self, option_as_alt: OptionAsAlt) {
        self.option_as_alt = option_as_alt;
    }

    /// Encodes `event` for the program running in `terminal` and appends the bytes to `out`.
    /// Appends nothing for events that send nothing (a modifier key alone, a release outside the
    /// kitty protocol, …).
    ///
    /// # Panics
    ///
    /// Only if libghostty-vt breaks its documented contract (a library bug).
    pub fn encode(&mut self, terminal: &Terminal, event: &KeyEvent, out: &mut Vec<u8>) {
        self.sync_options(terminal);
        let text = sendable_text(&event.text);
        let enc = self.encoder.as_ptr();
        let ev = self.event.as_ptr();
        // SAFETY: `ev` is the live event handle owned by `self` (`&mut self`: no other call on it).
        // The UTF-8 text is not copied by the library: it points into `event.text`, which outlives
        // this call, and is cleared again below before returning.
        unsafe {
            check(sys::ghostty_key_event_set_action(ev, action(event.action)));
            check(sys::ghostty_key_event_set_key(ev, event.key.0));
            check(sys::ghostty_key_event_set_mods(ev, event.mods.0));
            check(sys::ghostty_key_event_set_consumed_mods(
                ev,
                event.consumed_mods.0,
            ));
            check(sys::ghostty_key_event_set_composing(ev, event.composing));
            check(sys::ghostty_key_event_set_unshifted_codepoint(
                ev,
                event.unshifted.map_or(0, u32::from),
            ));
            check(sys::ghostty_key_event_set_utf8(
                ev,
                sys::GhosttyString {
                    ptr: text.as_ptr(),
                    len: text.len(),
                },
            ));
        }
        // From here until it's dropped (on return or unwind), the event points into `event.text`.
        let _clear_text = ClearText(self.event);

        let mut buf = [0_u8; 128];
        let mut written = 0;
        // SAFETY: both handles are live; `buf` is valid for `buf.len()` writes; `written` is a
        // valid out location.
        let code = unsafe {
            sys::ghostty_key_encoder_encode(enc, ev, buf.as_mut_ptr(), buf.len(), &raw mut written)
        };
        match Error::check(code) {
            Ok(()) => out.extend_from_slice(&buf[..written.min(buf.len())]),
            Err(Error::OutOfSpace) => {
                // `written` is the size needed; encode again into a buffer that large.
                let start = out.len();
                out.resize(start + written, 0);
                let mut again = 0;
                // SAFETY: as above; the tail of `out` is valid for `written` writes.
                let code = unsafe {
                    sys::ghostty_key_encoder_encode(
                        enc,
                        ev,
                        out[start..].as_mut_ptr(),
                        written,
                        &raw mut again,
                    )
                };
                check(code);
                out.truncate(start + again.min(written));
            }
            Err(err) => panic!("libghostty-vt rejected key encoding: {err}"),
        }
    }

    /// Applies the terminal's input modes, then our own option-as-alt setting (which syncing
    /// resets).
    fn sync_options(&mut self, terminal: &Terminal) {
        let value: sys::GhosttyOptionAsAlt = match self.option_as_alt {
            OptionAsAlt::No => sys::GHOSTTY_OPTION_AS_ALT_FALSE,
            OptionAsAlt::Both => sys::GHOSTTY_OPTION_AS_ALT_TRUE,
            OptionAsAlt::Left => sys::GHOSTTY_OPTION_AS_ALT_LEFT,
            OptionAsAlt::Right => sys::GHOSTTY_OPTION_AS_ALT_RIGHT,
        };
        // SAFETY: the encoder handle is live and used only here (`&mut self`). `terminal.raw()`
        // is live; the call only reads its modes, and `Terminal` isn't `Sync`, so nothing writes
        // to it meanwhile. MACOS_OPTION_AS_ALT takes a `GhosttyOptionAsAlt*`, read during the call.
        unsafe {
            check(sys::ghostty_key_encoder_set_from_terminal(
                self.encoder.as_ptr(),
                terminal.raw(),
            ));
            check(sys::ghostty_key_encoder_set(
                self.encoder.as_ptr(),
                sys::GHOSTTY_KEY_ENCODER_OPT_MACOS_OPTION_AS_ALT,
                (&raw const value).cast(),
            ));
        }
    }
}

impl Default for KeyEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for KeyEncoder {
    fn drop(&mut self) {
        // SAFETY: both handles were created in `new`, are owned only by this value and are freed
        // only here (`drop` runs once).
        unsafe {
            sys::ghostty_key_event_free(self.event.as_ptr());
            sys::ghostty_key_encoder_free(self.encoder.as_ptr());
        }
    }
}

impl fmt::Debug for KeyEncoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyEncoder")
            .field("option_as_alt", &self.option_as_alt)
            .finish_non_exhaustive()
    }
}

/// Clears a key event's text when dropped, so the event never keeps pointing at caller memory.
struct ClearText(NonNull<sys::GhosttyKeyEventImpl>);

impl Drop for ClearText {
    fn drop(&mut self) {
        // SAFETY: the event handle is live (owned by the `KeyEncoder` that created this guard and
        // outlives it). A zero-length string clears the text; its pointer isn't read. The result
        // is ignored: it fails only for a NULL handle, and panicking in `drop` could abort.
        let _ = unsafe {
            sys::ghostty_key_event_set_utf8(
                self.0.as_ptr(),
                sys::GhosttyString {
                    ptr: ptr::null(),
                    len: 0,
                },
            )
        };
    }
}

fn action(action: KeyAction) -> sys::GhosttyKeyAction {
    match action {
        KeyAction::Press => sys::GHOSTTY_KEY_ACTION_PRESS,
        KeyAction::Repeat => sys::GHOSTTY_KEY_ACTION_REPEAT,
        KeyAction::Release => sys::GHOSTTY_KEY_ACTION_RELEASE,
    }
}

/// libghostty-vt wants no control characters or macOS function-key characters (U+F700–U+F8FF) as
/// key text: for those keys it encodes from the physical key instead. C1 controls are dropped too,
/// since some programs treat them as escape sequences.
fn sendable_text(text: &str) -> &str {
    if text.chars().all(is_text_char) {
        text
    } else {
        ""
    }
}

/// Whether `c` can be sent as typed text: not a control character (C0, DEL, C1) and not one of
/// macOS's private-use function-key characters (U+F700–U+F8FF, what arrows and F-keys report).
pub fn is_text_char(c: char) -> bool {
    !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(&c)
}

/// Setter results: they fail only for a NULL handle or an out-of-range value, neither possible
/// here.
fn check(code: sys::GhosttyResult) {
    if let Err(err) = Error::check(code) {
        panic!("libghostty-vt rejected a key encoder call: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Terminal;

    // macOS virtual key codes (Carbon `kVK_*`), as AppKit reports them in `NSEvent.keyCode`.
    const VK_A: u16 = 0x00;
    const VK_B: u16 = 0x0B;
    const VK_C: u16 = 0x08;
    const VK_RETURN: u16 = 0x24;
    const VK_DELETE: u16 = 0x33; // backspace
    const VK_ESCAPE: u16 = 0x35;
    const VK_UP: u16 = 0x7E;
    const VK_F1: u16 = 0x7A;
    const VK_KEYPAD_ENTER: u16 = 0x4C;
    const VK_RIGHT_OPTION: u16 = 0x3D;
    const VK_LEFT_SHIFT: u16 = 0x38;
    const VK_CAPS_LOCK: u16 = 0x39;

    // `NSEvent.ModifierFlags` raw bits (device-independent + device-dependent side bits).
    const NS_SHIFT: u64 = 1 << 17;
    const NS_CONTROL: u64 = 1 << 18;
    const NS_OPTION: u64 = 1 << 19;
    const NS_COMMAND: u64 = 1 << 20;
    const NS_CAPS_LOCK: u64 = 1 << 16;
    const NX_LEFT_SHIFT: u64 = 0x0002;
    const NX_RIGHT_SHIFT: u64 = 0x0004;
    const NX_RIGHT_OPTION: u64 = 0x0040;

    fn press(keycode: u16, flags: u64, text: &str) -> KeyEvent {
        KeyEvent {
            action: KeyAction::Press,
            key: Key::from_macos_keycode(keycode),
            mods: Mods::from_macos_flags(flags),
            text: text.to_owned(),
            ..KeyEvent::default()
        }
    }

    fn encode(terminal: &Terminal, encoder: &mut KeyEncoder, event: &KeyEvent) -> Vec<u8> {
        let mut out = Vec::new();
        encoder.encode(terminal, event, &mut out);
        out
    }

    /// Encodes one event with a fresh terminal and encoder.
    fn encode_one(event: &KeyEvent) -> Vec<u8> {
        let terminal = Terminal::new(80, 24).expect("terminal");
        encode(&terminal, &mut KeyEncoder::new(), event)
    }

    #[test]
    fn macos_keycodes_map_to_physical_keys() {
        assert_eq!(Key::from_macos_keycode(VK_A), Key::A);
        assert_eq!(Key::from_macos_keycode(VK_RETURN), Key::ENTER);
        assert_eq!(Key::from_macos_keycode(VK_UP), Key::ARROW_UP);
        assert_eq!(Key::from_macos_keycode(VK_F1), Key::F1);
        assert_eq!(Key::from_macos_keycode(VK_KEYPAD_ENTER), Key::NUMPAD_ENTER);
        assert_eq!(Key::from_macos_keycode(0x34), Key::UNIDENTIFIED); // unused code
        assert_eq!(Key::from_macos_keycode(0xFFFF), Key::UNIDENTIFIED);
    }

    #[test]
    fn keycode_table_has_no_duplicates() {
        let mut seen = std::collections::HashSet::new();
        for code in 0..=0x7F_u16 {
            let key = Key::from_macos_keycode(code);
            if key != Key::UNIDENTIFIED {
                assert!(
                    seen.insert(key),
                    "{key:?} mapped twice (second at {code:#x})"
                );
            }
        }
        assert!(seen.len() > 100, "table looks incomplete: {}", seen.len());
    }

    #[test]
    fn macos_modifier_flags_map_to_mods_with_sides() {
        let mods = Mods::from_macos_flags(NS_SHIFT | NX_LEFT_SHIFT);
        assert!(mods.contains(Mods::SHIFT) && !mods.contains(Mods::SHIFT_SIDE));
        let mods = Mods::from_macos_flags(NS_SHIFT | NX_RIGHT_SHIFT);
        assert!(mods.contains(Mods::SHIFT | Mods::SHIFT_SIDE));
        let mods = Mods::from_macos_flags(NS_OPTION | NX_RIGHT_OPTION);
        assert!(mods.contains(Mods::ALT | Mods::ALT_SIDE));
        let mods = Mods::from_macos_flags(NS_CONTROL | NS_COMMAND | NS_CAPS_LOCK);
        assert!(mods.contains(Mods::CTRL | Mods::SUPER | Mods::CAPS_LOCK));
        assert!(!mods.contains(Mods::SHIFT));
        // A side bit without its modifier is ignored.
        assert_eq!(Mods::from_macos_flags(NX_RIGHT_SHIFT), Mods::NONE);
    }

    #[test]
    fn printable_keys_send_their_text() {
        assert_eq!(encode_one(&press(VK_A, 0, "a")), b"a");
        assert_eq!(encode_one(&press(VK_A, NS_SHIFT, "A")), b"A");
        assert_eq!(encode_one(&press(VK_A, 0, "é")), "é".as_bytes());
    }

    #[test]
    fn control_keys() {
        assert_eq!(encode_one(&press(VK_C, NS_CONTROL, "c")), b"\x03");
        assert_eq!(encode_one(&press(VK_RETURN, 0, "\r")), b"\r");
        assert_eq!(encode_one(&press(VK_DELETE, 0, "\x7f")), b"\x7f");
        assert_eq!(encode_one(&press(VK_ESCAPE, 0, "\x1b")), b"\x1b");
    }

    #[test]
    fn function_keys_ignore_macos_private_use_text() {
        // AppKit reports arrows and F-keys with text in U+F700-U+F8FF; it must not be sent.
        assert_eq!(encode_one(&press(VK_UP, 0, "\u{F700}")), b"\x1b[A");
        assert_eq!(encode_one(&press(VK_F1, 0, "\u{F704}")), b"\x1bOP");
    }

    #[test]
    fn cursor_keys_follow_application_mode() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        let up = press(VK_UP, 0, "");
        assert_eq!(encode(&terminal, &mut encoder, &up), b"\x1b[A");
        terminal.write(b"\x1b[?1h"); // DECCKM on (vim, less)
        assert_eq!(encode(&terminal, &mut encoder, &up), b"\x1bOA");
        terminal.write(b"\x1b[?1l");
        assert_eq!(encode(&terminal, &mut encoder, &up), b"\x1b[A");
    }

    #[test]
    fn kitty_keyboard_protocol_follows_the_terminal() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        terminal.write(b"\x1b[>1u"); // a program pushes "disambiguate escape codes"
        assert_eq!(
            encode(&terminal, &mut encoder, &press(VK_ESCAPE, 0, "\x1b")),
            b"\x1b[27u"
        );
    }

    #[test]
    fn the_kitty_protocol_reports_caps_lock() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        terminal.write(b"\x1b[>9u"); // disambiguate + report all keys
        let mut a = press(VK_A, NS_CAPS_LOCK, "A");
        a.unshifted = Some('a');
        // Modifiers: 1 + 64 (Caps Lock).
        assert_eq!(encode(&terminal, &mut encoder, &a), b"\x1b[97;65u");
        // The key itself is key 57358.
        assert!(Key::from_macos_keycode(VK_CAPS_LOCK).is_modifier());
        let lock = encode(
            &terminal,
            &mut encoder,
            &press(VK_CAPS_LOCK, NS_CAPS_LOCK, ""),
        );
        assert!(
            lock.starts_with(b"\x1b[57358;"),
            "{:?}",
            String::from_utf8_lossy(&lock)
        );
    }

    #[test]
    fn caps_lock_changes_nothing_in_the_legacy_encoding() {
        for (code, flags, text) in [
            (VK_A, 0, "A"),
            (VK_C, NS_CONTROL, "c"),
            (VK_C, NS_CONTROL, "C"),
            (VK_B, NS_OPTION, "B"),
            (VK_RETURN, 0, "\r"),
            (VK_RETURN, NS_SHIFT, "\r"),
            (VK_DELETE, NS_CONTROL, "\x7f"),
            (VK_ESCAPE, 0, "\x1b"),
            (VK_UP, 0, ""),
            (VK_UP, NS_SHIFT, ""),
            (VK_F1, 0, ""),
            (VK_CAPS_LOCK, 0, ""),
        ] {
            for option_as_alt in [OptionAsAlt::No, OptionAsAlt::Both] {
                let terminal = Terminal::new(80, 24).expect("terminal");
                let mut encoder = KeyEncoder::new();
                encoder.set_option_as_alt(option_as_alt);
                let mut off = press(code, flags, text);
                off.unshifted = text.chars().next().map(|c| c.to_ascii_lowercase());
                let mut on = off.clone();
                on.mods |= Mods::CAPS_LOCK;
                assert_eq!(
                    encode(&terminal, &mut encoder, &on),
                    encode(&terminal, &mut encoder, &off),
                    "{code:#x} {flags:#x} {text:?} {option_as_alt:?}"
                );
            }
        }
    }

    #[test]
    fn modifier_keys_are_known() {
        for code in [0x38, 0x3C, 0x3B, 0x3E, 0x3A, 0x3D, 0x37, 0x36] {
            assert!(Key::from_macos_keycode(code).is_modifier(), "{code:#x}");
        }
        assert!(!Key::from_macos_keycode(VK_A).is_modifier());
        assert!(!Key::from_macos_keycode(VK_RETURN).is_modifier());
    }

    #[test]
    fn the_terminal_knows_the_kitty_flags_a_program_set() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        assert_eq!(terminal.kitty_keyboard_flags(), 0);
        terminal.write(b"\x1b[>9u"); // disambiguate + report all keys
        assert_eq!(terminal.kitty_keyboard_flags(), 9);
        terminal.write(b"\x1b[<u");
        assert_eq!(terminal.kitty_keyboard_flags(), 0);
    }

    #[test]
    fn command_combinations_are_reported_with_the_kitty_protocol() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        terminal.write(b"\x1b[>1u");
        let mut event = press(VK_A, NS_COMMAND, "");
        event.unshifted = Some('a');
        // Key 97 ('a') with Super (8): modifiers 1 + 8.
        assert_eq!(encode(&terminal, &mut encoder, &event), b"\x1b[97;9u");
    }

    #[test]
    fn a_lone_modifier_key_is_reported_only_when_all_keys_are_asked_for() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        let shift = press(VK_LEFT_SHIFT, NS_SHIFT, "");
        terminal.write(b"\x1b[>1u");
        assert_eq!(
            encode(&terminal, &mut encoder, &shift),
            b"",
            "not asked for"
        );
        terminal.write(b"\x1b[>9u");
        // Left Shift is key 57441 in the kitty protocol.
        let bytes = encode(&terminal, &mut encoder, &shift);
        assert!(
            bytes.starts_with(b"\x1b[57441;"),
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
    }

    #[test]
    fn option_is_a_character_key_by_default() {
        // Option+b types "∫" on a US layout; with option-as-alt off, that's what's sent.
        assert_eq!(encode_one(&press(VK_B, NS_OPTION, "∫")), "∫".as_bytes());
    }

    #[test]
    fn option_as_alt_sends_an_escape_prefix() {
        let terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        encoder.set_option_as_alt(OptionAsAlt::Both);
        let mut event = press(VK_B, NS_OPTION, "b");
        event.unshifted = Some('b');
        assert_eq!(encode(&terminal, &mut encoder, &event), b"\x1bb");
    }

    #[test]
    fn option_as_alt_left_leaves_right_option_for_characters() {
        let terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        encoder.set_option_as_alt(OptionAsAlt::Left);
        let mut right = press(VK_B, NS_OPTION | NX_RIGHT_OPTION, "∫");
        right.unshifted = Some('b');
        assert_eq!(encode(&terminal, &mut encoder, &right), "∫".as_bytes());
        // The setting survives syncing with the terminal's modes on every call.
        assert_eq!(encode(&terminal, &mut encoder, &right), "∫".as_bytes());
    }

    #[test]
    fn modifier_keys_alone_and_releases_send_nothing_by_default() {
        let option = KeyEvent {
            key: Key::from_macos_keycode(VK_RIGHT_OPTION),
            mods: Mods::from_macos_flags(NS_OPTION | NX_RIGHT_OPTION),
            ..KeyEvent::default()
        };
        assert_eq!(encode_one(&option), b"");
        let mut release = press(VK_A, 0, "a");
        release.action = KeyAction::Release;
        assert_eq!(encode_one(&release), b"");
    }

    #[test]
    fn output_is_appended_and_the_encoder_is_reusable() {
        let terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        let mut out = b"x".to_vec();
        encoder.encode(&terminal, &press(VK_A, 0, "a"), &mut out);
        encoder.encode(&terminal, &press(VK_B, 0, "b"), &mut out);
        assert_eq!(out, b"xab");
    }

    #[test]
    fn both_shift_keys_report_the_right_one() {
        let mods = Mods::from_macos_flags(NS_SHIFT | NX_LEFT_SHIFT | NX_RIGHT_SHIFT);
        assert!(mods.contains(Mods::SHIFT | Mods::SHIFT_SIDE));
    }

    #[test]
    fn modified_special_keys() {
        let up = |flags| encode_one(&press(VK_UP, flags, ""));
        assert_eq!(up(NS_SHIFT), b"\x1b[1;2A");
        assert_eq!(up(NS_CONTROL), b"\x1b[1;5A");
    }

    #[test]
    fn repeats_send_like_presses() {
        let mut repeat = press(VK_A, 0, "a");
        repeat.action = KeyAction::Repeat;
        assert_eq!(encode_one(&repeat), b"a");
    }

    #[test]
    fn kitty_report_events_sends_releases() {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        let mut encoder = KeyEncoder::new();
        terminal.write(b"\x1b[>3u"); // disambiguate + report event types
        let mut release = press(VK_A, 0, "a");
        release.action = KeyAction::Release;
        release.unshifted = Some('a');
        assert_eq!(encode(&terminal, &mut encoder, &release), b"\x1b[97;1:3u");
    }

    #[test]
    fn c1_control_text_is_not_sent() {
        // U+009B is a C1 "CSI"; it must never reach the program as text.
        let out = encode_one(&press(VK_A, 0, "\u{9b}"));
        assert!(!out.windows(2).any(|w| w == [0xC2, 0x9B]), "{out:?}");
    }

    #[test]
    fn long_text_uses_the_retry_path() {
        let text = "é".repeat(150); // 300 bytes: more than the 128-byte first buffer
        assert_eq!(encode_one(&press(VK_A, 0, &text)), text.as_bytes());
    }

    #[test]
    fn key_encoder_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<KeyEncoder>();
    }

    #[test]
    fn mods_combine_and_intersect() {
        let both = Mods::SHIFT | Mods::ALT;
        assert!(both.contains(Mods::SHIFT) && both.contains(Mods::ALT));
        assert_eq!(both.intersection(Mods::SHIFT | Mods::CTRL), Mods::SHIFT);
        assert!(both.intersection(Mods::CTRL).is_empty());
    }

    #[test]
    fn text_characters_exclude_controls_and_function_key_characters() {
        assert!(is_text_char('a') && is_text_char('\u{65e5}') && is_text_char('\u{1f600}'));
        for c in ['\u{1b}', '\r', '\u{7f}', '\u{9b}', '\u{f702}', '\u{f8ff}'] {
            assert!(!is_text_char(c), "{c:?}");
        }
    }
}
