//! The safe [`Terminal`] type.

use std::ffi::c_void;
use std::fmt;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use conch_vt_sys as sys;

use crate::clipboard::{
    Clipboard, MAX_CLIPBOARD_WRITE_BYTES, on_clipboard_read, on_clipboard_write,
};
use crate::semantic::{self, Released};
use crate::{CursorStyle, Error, Rgb, SemanticEvent, SemanticKind};

/// A terminal size in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    /// Width in cells.
    pub cols: u16,
    /// Height in cells.
    pub rows: u16,
}

/// A cursor position in cells. Zero-based: `(0, 0)` is the top-left cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorPosition {
    /// Column, counted from the left.
    pub x: u16,
    /// Row, counted from the top of the visible screen.
    pub y: u16,
}

/// Where to move the viewport (see [`Terminal::scroll_viewport`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTo {
    /// The oldest scrollback line.
    Top,
    /// The live screen.
    Bottom,
    /// By this many rows: negative up (older), positive down.
    Delta(isize),
    /// By this many shell prompts above (negative) or below the top row; needs shell
    /// integration.
    Prompt(isize),
}

/// The longest title [`Terminal::title`] returns, in bytes (a title is one line in a tab).
pub const MAX_TITLE_BYTES: usize = 1024;

/// The longest working-folder report kept (a percent-encoded `file://` URL of a long path).
const MAX_PWD_BYTES: usize = 4096;

/// The strings [`Terminal::string_data`] reads.
#[derive(Debug, Clone, Copy)]
enum StringData {
    Title,
    Pwd,
}

/// The foreground a new terminal uses (white).
pub const DEFAULT_FOREGROUND: Rgb = Rgb {
    r: 255,
    g: 255,
    b: 255,
};
/// The background a new terminal uses (black).
pub const DEFAULT_BACKGROUND: Rgb = Rgb { r: 0, g: 0, b: 0 };

/// A theme's colours for the terminal. `None` keeps the built-in colour (white text on black for
/// the foreground and background, libghostty-vt's palette). Programs can still change colours
/// (OSC 4/10/11/12, which outlive a theme change); these are the defaults they reset to (OSC
/// 104/110/111/112) and what colour queries report when a program hasn't changed them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalColors {
    /// The default foreground.
    pub foreground: Option<Rgb>,
    /// The default background.
    pub background: Option<Rgb>,
    /// The cursor.
    pub cursor: Option<Rgb>,
    /// The 256-colour palette; `None` entries keep the built-in palette's colour.
    pub palette: [Option<Rgb>; 256],
}

impl Default for TerminalColors {
    fn default() -> Self {
        Self {
            foreground: None,
            background: None,
            cursor: None,
            palette: [None; 256],
        }
    }
}

/// The most memory one terminal's scrollback may use (256 MiB), however many lines are asked for.
pub const SCROLLBACK_MAX_BYTES: usize = 256 * 1024 * 1024;

/// The viewport's place in the scrollable area (scrollback plus screen), in rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scrollbar {
    /// Rows in the whole area.
    pub total: u64,
    /// The first visible row.
    pub offset: u64,
    /// Visible rows.
    pub len: u64,
}

/// The longest title and body kept of a program's notification, in bytes.
const MAX_NOTIFICATION_TITLE_BYTES: usize = 256;
const MAX_NOTIFICATION_BODY_BYTES: usize = 1024;

/// The most notifications kept until they're taken; later ones are dropped.
pub const MAX_NOTIFICATIONS: usize = 10;

/// A program's request to notify the person (OSC 9 or OSC 777), without control characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotification {
    /// Empty when the sequence has none (OSC 9).
    pub title: String,
    /// The message.
    pub body: String,
}

/// A libghostty-vt terminal: it parses a stream of VT bytes (text and escape sequences, as a
/// shell or program writes them) and keeps the resulting screen state.
///
/// The terminal is freed automatically when the value is dropped.
///
/// # Threads
///
/// libghostty-vt allows a terminal to be used from any thread, but never from two threads at
/// once (ADR-0003). `Terminal` encodes that rule in the type system:
///
/// - It is [`Send`]: it can be moved to another thread, such as the IO thread.
/// - It is **not** [`Sync`]: two threads can never hold a `&Terminal` at the same time. And
///   every method that changes state takes `&mut self`, which is exclusive by definition.
///
/// So "one call at a time" is checked by the compiler. This does not compile (error E0277:
/// `Terminal` doesn't implement `Sync`):
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<conch_vt::Terminal>();
/// ```
///
/// # Replies to queries
///
/// Programs sometimes ask the terminal questions by writing escape sequences: "where is the
/// cursor?" (`ESC[6n`), "what kind of terminal are you?" (`ESC[c`), and so on. They expect the
/// answer as *input*. libghostty-vt produces those answers while processing [`Terminal::write`];
/// `Terminal` collects them, and [`Terminal::take_replies`] hands them out so the caller can write
/// them back to the pseudo-terminal.
///
/// # Example
///
/// ```
/// use conch_vt::{CursorPosition, Terminal};
///
/// let mut terminal = Terminal::new(80, 24)?;
/// terminal.write(b"hello");
/// assert_eq!(terminal.cursor(), CursorPosition { x: 5, y: 0 });
///
/// terminal.write(b"\x1b[6n"); // "where is the cursor?"
/// assert_eq!(terminal.take_replies(), b"\x1b[1;6R"); // row 1, column 6
/// # Ok::<(), conch_vt::Error>(())
/// ```
pub struct Terminal {
    /// The libghostty-vt handle. Never NULL; owned by this value and freed in `Drop`.
    raw: NonNull<sys::GhosttyTerminalImpl>,
    /// State written by libghostty-vt's callbacks (query replies, render hold). A heap allocation
    /// owned by this value (made with `Box::leak` in `new`, freed in `Drop` after the terminal).
    /// It's a raw pointer rather than a `Box` because libghostty-vt keeps a copy of the pointer:
    /// its address must stay valid when the `Terminal` moves, and a `Box` would claim unique
    /// access to it.
    callbacks: NonNull<Callbacks>,
    /// `true` while this terminal's render state exists. Shared with that render state, which
    /// resets it when dropped; `Arc` identity also tells a render state which terminal it
    /// belongs to.
    render_state_out: Arc<AtomicBool>,
    /// Grapheme clustering (mode 2027) is this terminal's default: turned back on after resets.
    grapheme_clustering: bool,
    /// The last byte written was ESC, so a following `c` completes a reset (RIS).
    after_esc: bool,
    /// The mouse selection gesture, created on first use and freed with the terminal (it
    /// holds tracked references into the terminal's pages).
    pub(crate) selector: Option<crate::selection::Selector>,
    /// The search (find bar), while one is open; freed with the terminal, before it.
    pub(crate) search: Option<crate::search::SearchHandle>,
    /// Places whose [`TrackedRef`](crate::TrackedRef) was dropped, freed on the next write.
    pub(crate) released: Arc<Released>,
}

// SAFETY: libghostty-vt documents that calls on one handle are not thread-safe, but it creates
// no threads, keeps no thread-local state, and runs callbacks on the calling thread. So a handle
// may move between threads as long as only one thread uses it at a time. `Terminal` is not `Sync`
// and mutates only through `&mut self`, which guarantees exactly that. The callback state is plain
// data (`Vec<u8>`, `bool`, the command events, the clipboard reader, all `Send`), written only during those same exclusive calls. The
// selection gesture and search handles it owns move with it and are used only through it, under
// the same exclusive access.
unsafe impl Send for Terminal {}

/// Who [`Terminal::write_observed`] hands each command step to.
type Observer<'a> = dyn FnMut(&Terminal, SemanticEvent) + 'a;

/// What libghostty-vt's callbacks record while a [`Terminal`] call runs.
#[derive(Debug, Default)]
pub(crate) struct Callbacks {
    /// Query replies to write back to the program ([`on_write_pty`]).
    replies: Vec<u8>,
    /// The program has asked the terminal not to draw (synchronized output, [`on_render_hold`]).
    render_hold: bool,
    /// Command steps reported by the shell ([`on_semantic_prompt`]) and resets ([`on_reset`]).
    events: Vec<SemanticEvent>,
    /// Programs' notifications not yet taken ([`on_desktop_notification`]).
    notifications: Vec<DesktopNotification>,
    /// Programs' clipboard access ([`on_clipboard_write`], [`on_clipboard_read`]).
    pub(crate) clipboard: Clipboard,
}

/// Compile-time checks that the callbacks have exactly the signatures libghostty-vt expects.
const _: sys::GhosttyTerminalWritePtyFn = Some(on_write_pty);
const _: sys::GhosttyTerminalRenderHoldFn = Some(on_render_hold);
const _: sys::GhosttyTerminalResetFn = Some(on_reset);
const _: sys::GhosttyTerminalSemanticPromptFn = Some(on_semantic_prompt);
const _: sys::GhosttyTerminalDesktopNotificationFn = Some(on_desktop_notification);
const _: sys::GhosttyTerminalClipboardWriteFn = Some(on_clipboard_write);
const _: sys::GhosttyTerminalClipboardReadFn = Some(on_clipboard_read);

impl Terminal {
    /// Creates a terminal of `cols` × `rows` cells with libghostty-vt's default settings.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] if `cols` or `rows` is zero; [`Error::OutOfMemory`] if the library
    /// can't allocate the terminal.
    ///
    /// # Panics
    ///
    /// If libghostty-vt reports success but returns a NULL handle, which would be a library bug.
    pub fn new(cols: u16, rows: u16) -> Result<Self, Error> {
        let mut handle: sys::GhosttyTerminal = ptr::null_mut();
        // SAFETY: a NULL allocator selects the library's default allocator (documented).
        // `handle` is a valid, writable location for the result and outlives the call. The
        // library validates `cols` and `rows` itself and reports zero as GHOSTTY_INVALID_VALUE.
        let code = unsafe { sys::ghostty_terminal_new(ptr::null(), &raw mut handle, cols, rows) };
        Error::check(code)?;
        let raw = NonNull::new(handle).expect("libghostty-vt reported success with a NULL handle");
        let callbacks = NonNull::from(Box::leak(Box::new(Callbacks::default())));
        // From here on `Drop` cleans up both allocations, including on the error path below.
        let mut terminal = Self {
            raw,
            callbacks,
            render_state_out: Arc::new(AtomicBool::new(false)),
            grapheme_clustering: false,
            after_esc: false,
            selector: None,
            search: None,
            released: Arc::default(),
        };
        terminal.install_callbacks()?;
        Ok(terminal)
    }

    /// Turns on grapheme clustering (mode 2027): multi-codepoint characters such as emoji ZWJ
    /// sequences, skin tones and emoji variation selectors take the cells the user sees (one
    /// wide character, not one cell per codepoint). Ghostty's default; programs can still turn it
    /// off. [`crate::unicode::graphemes`] measures text the same way.
    ///
    /// It stays the default: a reset (`ESC c` from a program, as `reset` sends, or
    /// [`reset`](Self::reset)) turns it back on, the way Ghostty restores its configured default.
    pub fn enable_grapheme_clustering(&mut self) {
        self.grapheme_clustering = true;
        self.write_raw(b"\x1b[?2027h", &mut None);
    }

    /// Feeds bytes to the terminal, exactly as a program wrote them to the pseudo-terminal.
    ///
    /// This never fails: libghostty-vt treats its input as untrusted, so malformed sequences are
    /// skipped and logged internally instead of corrupting state. Input may be split anywhere,
    /// even in the middle of an escape sequence; the parser carries on where it stopped.
    ///
    /// If the bytes contain queries, their replies are collected for [`Terminal::take_replies`].
    pub fn write(&mut self, bytes: &[u8]) {
        self.feed(bytes, None);
    }

    /// [`write`](Self::write), handing each command step to `observe` as soon as it's reported,
    /// while the screen is still as the shell left it at that mark. (Such events aren't kept for
    /// [`take_semantic_events`](Self::take_semantic_events).)
    pub fn write_observed(
        &mut self,
        bytes: &[u8],
        mut observe: impl FnMut(&Terminal, SemanticEvent),
    ) {
        self.feed(bytes, Some(&mut observe));
    }

    fn feed(&mut self, bytes: &[u8], mut observe: Option<&mut Observer<'_>>) {
        if !self.grapheme_clustering || bytes.is_empty() {
            self.write_raw(bytes, &mut observe);
            return;
        }
        // Split the input right after each reset (`ESC c`, including one whose ESC ended the
        // previous write) and turn clustering back on there, so text after it is laid out with
        // it. (ESC never occurs inside UTF-8 sequences, so the byte pair can't be part of text.)
        let mut rest = bytes;
        if self.after_esc && rest[0] == b'c' {
            self.write_raw(&rest[..1], &mut observe);
            self.write_raw(b"\x1b[?2027h", &mut observe);
            rest = &rest[1..];
        }
        while let Some(at) = rest.windows(2).position(|pair| pair == b"\x1bc") {
            self.write_raw(&rest[..at + 2], &mut observe);
            self.write_raw(b"\x1b[?2027h", &mut observe);
            rest = &rest[at + 2..];
        }
        self.write_raw(rest, &mut observe);
        self.after_esc = bytes.last() == Some(&0x1b);
    }

    /// Writes, pausing after each OSC sequence so a command step it reported gets the cursor's
    /// place as it was then.
    fn write_raw(&mut self, mut bytes: &[u8], observe: &mut Option<&mut Observer<'_>>) {
        while !bytes.is_empty() {
            // Places dropped since the last pause: none should stay tracked for long.
            self.released.free();
            let reported = self.pending_events().len();
            let mut stop = sys::GhosttyTerminalWriteStop {
                size: std::mem::size_of::<sys::GhosttyTerminalWriteStop>(),
                consumed: 0,
                reached: 0,
                kind: 0,
                introducer: 0,
                end: 0,
                byte: 0,
            };
            // SAFETY: `self.raw` is a live handle (created in `new`, freed only in `drop`), and
            // `&mut self` guarantees no other call on it is running. `bytes` is valid for reads
            // of `bytes.len()` bytes for the whole call, and `stop` is a sized struct with its
            // `size` set. The installed callbacks only record into `Callbacks` and never call
            // back into the terminal, so the call can't re-enter it.
            let code = unsafe {
                sys::ghostty_terminal_vt_write_until(
                    self.raw.as_ptr(),
                    bytes.as_ptr(),
                    bytes.len(),
                    sys::GHOSTTY_TERMINAL_BOUNDARY_OSC_END,
                    &raw mut stop,
                )
            };
            self.place_events(reported);
            if let Some(observe) = observe.as_mut() {
                for event in self.take_semantic_events() {
                    observe(self, event);
                }
            }
            // NO_VALUE: everything was consumed without reaching the end of an OSC.
            if code != sys::GHOSTTY_SUCCESS {
                debug_assert_eq!(code, sys::GHOSTTY_NO_VALUE, "vt_write_until failed");
                break;
            }
            bytes = &bytes[stop.consumed..];
        }
    }

    /// The callback state, for this crate's other modules.
    pub(crate) fn callbacks_mut(&mut self) -> &mut Callbacks {
        // SAFETY: `self.callbacks` is live (allocated in `new`, freed only in `drop`). `&mut self`
        // means no libghostty-vt call (and so no callback) is running, and the borrow is tied to
        // `self`, so this is the only access while it lasts.
        unsafe { &mut *self.callbacks.as_ptr() }
    }

    /// The command events not yet taken.
    pub(crate) fn pending_events(&mut self) -> &mut Vec<SemanticEvent> {
        // SAFETY: `self.callbacks` is live (allocated in `new`, freed only in `drop`). `&mut self`
        // means no libghostty-vt call (and so no callback) is running, and the borrow is tied to
        // `self`, so this is the only access while it lasts.
        unsafe { &mut (*self.callbacks.as_ptr()).events }
    }

    /// Takes the query replies collected so far, leaving none behind.
    ///
    /// Write them to the pseudo-terminal (the program's input) after every [`Terminal::write`]
    /// and [`Terminal::resize`]; programs that ask a question usually wait for the answer.
    pub fn take_replies(&mut self) -> Vec<u8> {
        // SAFETY: `self.callbacks` is live (allocated in `new`, freed only in `drop`). `&mut self`
        // means no libghostty-vt call (and so no callback) is running, so this is the only access.
        std::mem::take(unsafe { &mut (*self.callbacks.as_ptr()).replies })
    }

    /// Takes the programs' notifications collected so far (at most [`MAX_NOTIFICATIONS`]).
    pub fn take_notifications(&mut self) -> Vec<DesktopNotification> {
        // SAFETY: as in `take_replies`: the pointer is live, and `&mut self` means no callback
        // is running.
        std::mem::take(unsafe { &mut (*self.callbacks.as_ptr()).notifications })
    }

    /// Whether the program has asked the terminal not to draw right now: it's in the middle of a
    /// *synchronized update* (mode 2026), used by full-screen programs to avoid showing half-drawn
    /// frames. Renderers should keep showing the previous frame until the hold ends.
    ///
    /// The hold ends when the program ends the update, on [`reset`](Self::reset) and on
    /// [`resize`](Self::resize). A program that crashes mid-update would hold forever, so callers
    /// should also give up after a timeout.
    pub fn render_hold(&self) -> bool {
        // SAFETY: `self.callbacks` is live. It's only written by callbacks during calls that take
        // `&mut self`, and `Terminal` is not `Sync`, so no write can run while this reads.
        unsafe { (*self.callbacks.as_ptr()).render_hold }
    }

    /// Installs [`on_write_pty`], [`on_render_hold`], [`on_semantic_prompt`] and [`on_reset`],
    /// with our [`Callbacks`] as userdata.
    fn install_callbacks(&mut self) -> Result<(), Error> {
        // SAFETY: for pointer-typed options the value is passed directly (documented).
        // USERDATA stores the `Callbacks` pointer, valid until `drop`, which frees the terminal
        // *before* the callback state. WRITE_PTY and RENDER_HOLD store functions whose signatures
        // match `GhosttyTerminalWritePtyFn` / `GhosttyTerminalRenderHoldFn` (checked at compile
        // time above); SEMANTIC_PROMPT, RESET, DESKTOP_NOTIFICATION, CLIPBOARD_WRITE and
        // CLIPBOARD_READ likewise. CLIPBOARD_WRITE_MAX_BYTES takes a `size_t *`, copied during the
        // call. `self.raw` is a live handle and `&mut self` makes this the only call on it.
        unsafe {
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE,
                on_clipboard_write as *const c_void,
            ))?;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_CLIPBOARD_READ,
                on_clipboard_read as *const c_void,
            ))?;
            let max = MAX_CLIPBOARD_WRITE_BYTES;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE_MAX_BYTES,
                (&raw const max).cast(),
            ))?;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_SEMANTIC_PROMPT,
                on_semantic_prompt as *const c_void,
            ))?;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_RESET,
                on_reset as *const c_void,
            ))?;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION,
                on_desktop_notification as *const c_void,
            ))?;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_USERDATA,
                self.callbacks.as_ptr().cast(),
            ))?;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_WRITE_PTY,
                on_write_pty as *const c_void,
            ))?;
            Error::check(sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_RENDER_HOLD,
                on_render_hold as *const c_void,
            ))?;
        }
        Ok(())
    }

    /// Resizes the terminal to `size` cells, each `cell_width_px` × `cell_height_px` pixels.
    ///
    /// The main screen reflows its text to the new width; the alternate screen (used by
    /// full-screen programs like `vim`) does not. The pixel size matters for image protocols and
    /// size reports; until the renderer exists (M1) any reasonable value works.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] if either dimension is zero.
    pub fn resize(
        &mut self,
        size: GridSize,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> Result<(), Error> {
        // Dropped places needn't be reflowed.
        self.released.free();
        // SAFETY: `self.raw` is a live handle and `&mut self` makes this the only call on it.
        // All other arguments are plain values that the library validates.
        let code = unsafe {
            sys::ghostty_terminal_resize(
                self.raw.as_ptr(),
                size.cols,
                size.rows,
                cell_width_px,
                cell_height_px,
            )
        };
        Error::check(code)
    }

    /// Resets the terminal to its initial state (like the `RIS` escape sequence): clears the
    /// screen and scrollback and resets modes. The size is kept.
    pub fn reset(&mut self) {
        // A selection gesture in progress doesn't survive a reset.
        self.select_reset();
        // SAFETY: `self.raw` is a live handle and `&mut self` makes this the only call on it.
        unsafe { sys::ghostty_terminal_reset(self.raw.as_ptr()) }
        // The reset callback only hears a program's own reset.
        semantic::push(self.pending_events(), reset_event());
        self.after_esc = false;
        if self.grapheme_clustering {
            self.write_raw(b"\x1b[?2027h", &mut None);
        }
    }

    /// Keeps about `lines` lines of scrollback (libghostty-vt keeps whole pages, so usually a few
    /// dozen more); 0 keeps none. Lowering it drops the oldest history at once. The byte limit
    /// (10,000 bytes, about one page, by default) is raised to [`SCROLLBACK_MAX_BYTES`], so the
    /// line count is what counts in practice while memory stays bounded.
    pub fn set_scrollback_lines(&mut self, lines: u32) {
        // Lines are pruned a page at a time, so a line limit of 0 still keeps a page; a byte
        // limit of 0 is what turns history off.
        let bytes = if lines == 0 { 0 } else { SCROLLBACK_MAX_BYTES };
        let lines = usize::try_from(lines).unwrap_or(usize::MAX);
        // SAFETY: both options take a `size_t *` (terminal.h), and each points to a live
        // `usize` for the call; the library copies the value. `&mut self` makes this the only
        // call on the live handle.
        unsafe {
            let bytes = sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES,
                (&raw const bytes).cast(),
            );
            debug_assert!(
                Error::check(bytes).is_ok(),
                "scrollback byte limit rejected"
            );
            let count = sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES,
                (&raw const lines).cast(),
            );
            debug_assert!(
                Error::check(count).is_ok(),
                "scrollback line limit rejected"
            );
        }
    }

    /// The title a program set (OSC 0 or 2), or `None` if none has been set. Invalid UTF-8 is
    /// replaced, and at most [`MAX_TITLE_BYTES`] are kept.
    pub fn title(&self) -> Option<String> {
        let bytes = self.string_data(StringData::Title)?;
        let mut title =
            String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_TITLE_BYTES)]).into_owned();
        // Shortened at a character boundary: the cut above can land mid-character, and
        // replacement characters can make it longer than the limit.
        let mut end = title.len().min(MAX_TITLE_BYTES);
        while !title.is_char_boundary(end) {
            end -= 1;
        }
        title.truncate(end);
        Some(title)
    }

    /// The working folder the shell last reported (OSC 7, OSC 9;9 or OSC 1337 `CurrentDir`), as
    /// it sent it: usually a `file://host/path` URL, sometimes a bare path. `None` if none (or
    /// it was cleared, or isn't UTF-8, or is implausibly long).
    pub fn pwd(&self) -> Option<String> {
        let bytes = self.string_data(StringData::Pwd)?;
        if bytes.len() > MAX_PWD_BYTES {
            return None;
        }
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }

    /// A string the terminal keeps, `None` if it's empty. The bytes are the library's, valid
    /// until the next change to the terminal, which needs `&mut self`: they can't outlive
    /// `&self`.
    fn string_data(&self, which: StringData) -> Option<&[u8]> {
        let data = match which {
            StringData::Title => sys::GHOSTTY_TERMINAL_DATA_TITLE,
            StringData::Pwd => sys::GHOSTTY_TERMINAL_DATA_PWD,
        };
        let mut value = sys::GhosttyString {
            ptr: std::ptr::null(),
            len: 0,
        };
        // SAFETY: TITLE's and PWD's output type is `GhosttyString *` (terminal.h); `value` is a
        // live value of that type for the call. `self.raw` is a live handle, and `Terminal` isn't
        // `Sync`, so nothing else calls into it during `&self`.
        let code =
            unsafe { sys::ghostty_terminal_get(self.raw.as_ptr(), data, (&raw mut value).cast()) };
        if Error::check(code).is_err() || value.ptr.is_null() || value.len == 0 {
            return None;
        }
        // SAFETY: the library returned `len` readable bytes at `ptr`, borrowed until the next
        // mutating call on the terminal; every such call takes `&mut self`, so the returned
        // slice (tied to `&self`) can't outlive them.
        Some(unsafe { std::slice::from_raw_parts(value.ptr, value.len) })
    }

    /// Opens a search of this terminal (see [`crate::SearchMut`]); nothing if one is open.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] if it can't be allocated.
    pub fn start_search(&mut self) -> Result<(), Error> {
        if self.search.is_none() {
            self.search = Some(crate::search::SearchHandle::new(self.raw())?);
        }
        Ok(())
    }

    /// The open search, borrowed with this terminal; `None` if there's none.
    pub fn search(&mut self) -> Option<crate::SearchMut<'_>> {
        if self.search.is_some() {
            Some(crate::SearchMut { terminal: self })
        } else {
            None
        }
    }

    /// Closes the search (its results and highlights go).
    pub fn end_search(&mut self) {
        if let Some(search) = self.search.take() {
            search.free();
        }
    }

    /// Sets the default colours (a theme's); see [`TerminalColors`].
    pub fn set_colors(&mut self, colors: &TerminalColors) {
        let rgb = |c: Rgb| sys::GhosttyColorRgb {
            r: c.r,
            g: c.g,
            b: c.b,
        };
        // Clearing the foreground or background (NULL) leaves the render state reporting the last
        // colour, so "no theme colour" sets the built-in white and black explicitly. (Unlike a
        // terminal never given colours, OSC 10/11 queries are then answered.)
        let single = [
            (
                sys::GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND,
                Some(colors.foreground.unwrap_or(DEFAULT_FOREGROUND)),
            ),
            (
                sys::GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND,
                Some(colors.background.unwrap_or(DEFAULT_BACKGROUND)),
            ),
            (sys::GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, colors.cursor),
        ];
        for (option, color) in single {
            let value = color.map(rgb);
            let pointer = value
                .as_ref()
                .map_or(std::ptr::null(), |value| std::ptr::from_ref(value).cast());
            // SAFETY: these options take a `GhosttyColorRgb *`, or NULL to go back to the
            // built-in colour (terminal.h). `value` lives for the call; libghostty-vt 1.1.0 keeps
            // the colour by value (the header doesn't say so: the render-state tests read the
            // colours back after `value` is gone, and are rerun on every library update).
            // `&mut self` makes this the only call on the live handle.
            let code = unsafe { sys::ghostty_terminal_set(self.raw.as_ptr(), option, pointer) };
            debug_assert!(
                Error::check(code).is_ok(),
                "colour option {option} rejected"
            );
        }
        let code = if colors.palette.iter().all(Option::is_none) {
            // SAFETY: NULL resets the palette to the built-in one (terminal.h). As above.
            unsafe {
                sys::ghostty_terminal_set(
                    self.raw.as_ptr(),
                    sys::GHOSTTY_TERMINAL_OPT_COLOR_PALETTE,
                    std::ptr::null(),
                )
            }
        } else {
            let mut palette = [sys::GhosttyColorRgb { r: 0, g: 0, b: 0 }; 256];
            // SAFETY: `palette` has room for the 256 colours the function writes (color.h).
            unsafe { sys::ghostty_color_palette_default(palette.as_mut_ptr()) };
            for (slot, color) in palette.iter_mut().zip(colors.palette) {
                if let Some(color) = color {
                    *slot = rgb(color);
                }
            }
            // SAFETY: PALETTE takes a pointer to exactly 256 `GhosttyColorRgb` (terminal.h);
            // `palette` is that array, alive for the call and kept by value, as above. `&mut self`
            // makes this the only call on the live handle.
            unsafe {
                sys::ghostty_terminal_set(
                    self.raw.as_ptr(),
                    sys::GHOSTTY_TERMINAL_OPT_COLOR_PALETTE,
                    palette.as_ptr().cast(),
                )
            }
        };
        debug_assert!(Error::check(code).is_ok(), "palette rejected");
    }

    /// The cursor shown until a program picks one (and after it resets its choice with
    /// `CSI 0 q`).
    pub fn set_default_cursor(&mut self, style: CursorStyle, blink: bool) {
        let style = match style {
            CursorStyle::Bar => sys::GHOSTTY_CURSOR_STYLE_BAR,
            CursorStyle::Block => sys::GHOSTTY_CURSOR_STYLE_BLOCK,
            CursorStyle::Underline => sys::GHOSTTY_CURSOR_STYLE_UNDERLINE,
            CursorStyle::BlockHollow => sys::GHOSTTY_CURSOR_STYLE_BLOCK_HOLLOW,
        };
        // SAFETY: DEFAULT_CURSOR_STYLE takes a `GhosttyCursorStyle *` and DEFAULT_CURSOR_BLINK a
        // `bool *` (terminal.h); each points to a live local for the call. `&mut self` makes this
        // the only call on the live handle.
        unsafe {
            let code = sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_DEFAULT_CURSOR_STYLE,
                (&raw const style).cast(),
            );
            debug_assert!(Error::check(code).is_ok(), "default cursor style rejected");
            let code = sys::ghostty_terminal_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_OPT_DEFAULT_CURSOR_BLINK,
                (&raw const blink).cast(),
            );
            debug_assert!(Error::check(code).is_ok(), "default cursor blink rejected");
        }
    }

    /// Moves the viewport through the scrollback (on the primary screen; the alternate screen
    /// has no scrollback, so it stays put).
    pub fn scroll_viewport(&mut self, to: ScrollTo) {
        // `delta` and `delta_prompt` are the same `intptr_t` in the union.
        let (tag, delta) = match to {
            ScrollTo::Top => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_TOP, 0),
            ScrollTo::Bottom => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_BOTTOM, 0),
            ScrollTo::Delta(rows) => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA, rows),
            ScrollTo::Prompt(by) => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA_PROMPT, by),
        };
        let behavior = sys::GhosttyTerminalScrollViewport {
            tag,
            value: sys::GhosttyTerminalScrollViewportValue { delta },
        };
        // SAFETY: `self.raw` is a live handle and `&mut self` makes this the only call on it;
        // `behavior` is a fully initialised value of the documented type, passed by value.
        let code = unsafe { sys::ghostty_terminal_scroll_viewport(self.raw.as_ptr(), behavior) };
        // Only fails for an unknown tag or a null handle, neither possible here.
        debug_assert!(Error::check(code).is_ok(), "scroll_viewport failed");
    }

    /// Where the viewport is in the scrollable area, in rows.
    pub fn scrollbar(&self) -> Scrollbar {
        let mut raw = sys::GhosttyTerminalScrollbar {
            total: 0,
            offset: 0,
            len: 0,
        };
        // SAFETY: SCROLLBAR's documented output type is `GhosttyTerminalScrollbar *`; `raw` is a
        // live, aligned value of that type; `self.raw` is a live handle and `Terminal` isn't
        // `Sync`, so no other call runs during `&self`.
        let code = unsafe {
            sys::ghostty_terminal_get(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_DATA_SCROLLBAR,
                (&raw mut raw).cast(),
            )
        };
        if Error::check(code).is_err() {
            return Scrollbar::default();
        }
        Scrollbar {
            total: raw.total,
            offset: raw.offset,
            len: raw.len,
        }
    }

    /// Whether DEC private mode `mode` (as in `ESC [ ? mode h`) is set. Unknown modes are unset.
    pub fn dec_mode(&self, mode: u16) -> bool {
        // Bit 15 marks ANSI modes; DEC private modes have it clear (modes.h).
        let mut config = sys::GhosttyTerminalModeConfig {
            mode: mode & 0x7fff,
            value: false,
        };
        // SAFETY: MODE's documented in/out type is `GhosttyTerminalModeConfig *`, with `mode`
        // set before the call; `config` is a live, aligned value of that type; `self.raw` is a
        // live handle and `Terminal` isn't `Sync`.
        let code = unsafe {
            sys::ghostty_terminal_get(
                self.raw.as_ptr(),
                sys::GHOSTTY_TERMINAL_DATA_MODE,
                (&raw mut config).cast(),
            )
        };
        Error::check(code).is_ok() && config.value
    }

    /// Whether the program asked for mouse events (any tracking mode: 9, 1000, 1002, 1003).
    pub fn mouse_tracking(&self) -> bool {
        [9, 1000, 1002, 1003]
            .into_iter()
            .any(|mode| self.dec_mode(mode))
    }

    /// The kitty keyboard protocol flags the program has set (0: it isn't using the protocol;
    /// 8 is "report all keys", including lone modifier keys).
    pub fn kitty_keyboard_flags(&self) -> u8 {
        // SAFETY: KITTY_KEYBOARD_FLAGS' documented output type is `GhosttyKittyKeyFlags *`
        // (`uint8_t *`), matching `u8`.
        unsafe { self.get(sys::GHOSTTY_TERMINAL_DATA_KITTY_KEYBOARD_FLAGS) }
    }

    /// Whether the cursor is at the shell's prompt or the line being typed there (from the
    /// shell's OSC 133 marks; `false` without them or on the alternate screen).
    pub fn cursor_at_prompt(&self) -> bool {
        // SAFETY: CURSOR_AT_PROMPT's documented output type is `bool *`, matching `bool`.
        unsafe { self.get(sys::GHOSTTY_TERMINAL_DATA_CURSOR_AT_PROMPT) }
    }

    /// Whether the alternate screen (full-screen programs: vim, less…) is showing.
    pub fn alternate_screen(&self) -> bool {
        // SAFETY: ACTIVE_SCREEN's documented output type is `GhosttyTerminalScreen *`.
        let screen: sys::GhosttyTerminalScreen =
            unsafe { self.get(sys::GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN) };
        screen == sys::GHOSTTY_TERMINAL_SCREEN_ALTERNATE
    }

    /// The current size in cells.
    pub fn size(&self) -> GridSize {
        // SAFETY: COLS and ROWS are documented with output type `uint16_t *`, matching `u16`.
        let (cols, rows) = unsafe {
            (
                self.get::<u16>(sys::GHOSTTY_TERMINAL_DATA_COLS),
                self.get::<u16>(sys::GHOSTTY_TERMINAL_DATA_ROWS),
            )
        };
        GridSize { cols, rows }
    }

    /// The current cursor position.
    pub fn cursor(&self) -> CursorPosition {
        // SAFETY: CURSOR_X and CURSOR_Y are documented with output type `uint16_t *`, matching
        // `u16`.
        let (x, y) = unsafe {
            (
                self.get::<u16>(sys::GHOSTTY_TERMINAL_DATA_CURSOR_X),
                self.get::<u16>(sys::GHOSTTY_TERMINAL_DATA_CURSOR_Y),
            )
        };
        CursorPosition { x, y }
    }

    /// How many rows have scrolled off the top of the screen and are kept in scrollback.
    pub fn scrollback_rows(&self) -> usize {
        // SAFETY: SCROLLBACK_ROWS is documented with output type `size_t *`; Rust's `usize` has
        // the same size and alignment as `size_t` on every target we build for.
        unsafe { self.get::<usize>(sys::GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS) }
    }

    /// Hands out this terminal's render state: the snapshot a renderer reads to draw a frame
    /// (see [`RenderState`](crate::RenderState)). Returns `None` while a render state from this
    /// terminal still exists; once it's dropped, a new one can be taken (its first update is
    /// [`Dirty::Full`](crate::Dirty::Full)).
    ///
    /// There can only be one at a time: each update *consumes* the terminal's dirty state, so a
    /// second render state would miss changes and show stale content.
    ///
    /// # Panics
    ///
    /// If libghostty-vt can't allocate the render state (out of memory), like any Rust
    /// allocation failure. The terminal can still hand one out later.
    pub fn take_render_state(&mut self) -> Option<crate::RenderState> {
        if self.render_state_out.load(Ordering::Acquire) {
            return None;
        }
        // Allocate first, mark as taken only on success.
        let state = crate::RenderState::new(Arc::clone(&self.render_state_out));
        self.render_state_out.store(true, Ordering::Release);
        Some(state)
    }

    /// The flag shared with this terminal's render state: identifies the pair.
    pub(crate) fn render_state_token(&self) -> &Arc<AtomicBool> {
        &self.render_state_out
    }

    /// The raw libghostty-vt handle, for other modules of this crate (e.g. the formatter).
    ///
    /// Calling into it is still `unsafe`: callers must uphold the same rules as `Terminal`'s own
    /// methods (no use after drop, no concurrent calls, `&mut` access for anything that mutates).
    pub(crate) fn raw(&self) -> sys::GhosttyTerminal {
        self.raw.as_ptr()
    }

    /// Reads one value from the terminal with `ghostty_terminal_get`.
    ///
    /// Panics if the library rejects the query. For a live handle and a key documented in this
    /// library version that can't happen, so a failure means a bug in this crate.
    ///
    /// # Safety
    ///
    /// `T` must be exactly the output type the C documentation lists for `key`. The library
    /// writes that type through the pointer; any other `T` is undefined behaviour.
    unsafe fn get<T: Default>(&self, key: sys::GhosttyTerminalData) -> T {
        let mut value = T::default();
        // SAFETY: the caller guarantees `T` is the documented output type for `key`. `value` is
        // a live, aligned `T` that outlives the call. `self.raw` is a live handle, and because
        // `Terminal` is not `Sync`, no other thread can be calling into it during `&self`.
        let code =
            unsafe { sys::ghostty_terminal_get(self.raw.as_ptr(), key, (&raw mut value).cast()) };
        if let Err(err) = Error::check(code) {
            panic!("libghostty-vt rejected terminal query {key}: {err}");
        }
        value
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // The selection gesture and the search first, while the terminal they track is still
        // alive.
        if let Some(selector) = self.selector.take() {
            selector.free(self.raw.as_ptr());
        }
        if let Some(search) = self.search.take() {
            search.free();
        }
        // SAFETY: `self.raw` came from a successful `ghostty_terminal_new` and has not been freed:
        // this is the only place that frees it, `drop` runs at most once, and the handle is never
        // used again afterwards.
        unsafe { sys::ghostty_terminal_free(self.raw.as_ptr()) }
        // The terminal is gone, so no callback can run with the callback state any more.
        // SAFETY: `self.callbacks` was created by `Box::leak` in `new`, is freed only here, and
        // `drop` runs at most once, so turning it back into a `Box` and dropping it is sound.
        drop(unsafe { Box::from_raw(self.callbacks.as_ptr()) });
    }
}

/// A copy of the library's `text` without control characters, at most `max` bytes, cut on a
/// character boundary.
///
/// # Safety
///
/// `text.ptr` must be readable for `text.len` bytes, or `text.len` zero.
pub(crate) unsafe fn program_text(text: sys::GhosttyString, max: usize) -> String {
    if text.ptr.is_null() || text.len == 0 {
        return String::new();
    }
    // Only the start is read, however much was sent (a character is at most 4 bytes).
    // SAFETY: by this function's contract, and the length is no more than `text.len`.
    let bytes = unsafe { std::slice::from_raw_parts(text.ptr, text.len.min(4 * max)) };
    let mut clean = String::new();
    for c in String::from_utf8_lossy(bytes).chars() {
        if c.is_control() {
            continue;
        }
        if clean.len() + c.len_utf8() > max {
            break;
        }
        clean.push(c);
    }
    clean
}

/// Queues a program's notification.
///
/// # Safety
///
/// Called by libghostty-vt only, with the userdata installed by `install_callbacks`.
unsafe extern "C" fn on_desktop_notification(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    notification: *const sys::GhosttyTerminalDesktopNotification,
) {
    // SAFETY: `userdata` is the live `Callbacks` pointer; callbacks run on the calling thread
    // during a `&mut Terminal` call, so nothing else accesses it.
    let callbacks = unsafe { &mut *userdata.cast::<Callbacks>() };
    if callbacks.notifications.len() >= MAX_NOTIFICATIONS {
        return;
    }
    // SAFETY: the library passes a valid struct, and both strings are readable until this
    // returns (terminal.h); they're copied here.
    let (title, body) = unsafe {
        let notification = &*notification;
        (
            program_text(notification.title, MAX_NOTIFICATION_TITLE_BYTES),
            program_text(notification.body, MAX_NOTIFICATION_BODY_BYTES),
        )
    };
    callbacks
        .notifications
        .push(DesktopNotification { title, body });
}

/// libghostty-vt's write-back callback: it runs *during* a `Terminal` call (such as `write`)
/// whenever the terminal has an answer for the program, and appends the bytes to the replies in
/// [`Callbacks`]. It must not call back into the terminal (the C API forbids it), and it doesn't.
///
/// A panic here couldn't unwind into C: Rust aborts the process instead. Nothing in it panics;
/// running out of memory while growing the buffer aborts as usual.
unsafe extern "C" fn on_write_pty(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    data: *const u8,
    len: usize,
) {
    if userdata.is_null() || data.is_null() || len == 0 {
        return;
    }
    // SAFETY: `userdata` is the `Callbacks` pointer installed in `Terminal::new`: a live
    // allocation that outlives the terminal (freed after it in `drop`). The callback runs
    // synchronously inside a `Terminal` method holding `&mut self`, so nothing else touches the
    // state meanwhile. `data` is valid for `len` bytes for the duration of this call
    // (documented), and the bytes are copied before returning.
    let (callbacks, bytes) = unsafe {
        (
            &mut *userdata.cast::<Callbacks>(),
            std::slice::from_raw_parts(data, len),
        )
    };
    callbacks.replies.extend_from_slice(bytes);
}

/// libghostty-vt's semantic-prompt callback: the shell reported a step of a command (OSC 133).
/// Only copies it out (the cursor's place is added after the write stops); it must not call back
/// into the terminal, and doesn't.
unsafe extern "C" fn on_semantic_prompt(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    report: *const sys::GhosttyTerminalSemanticPrompt,
) {
    if userdata.is_null() || report.is_null() {
        return;
    }
    // SAFETY: as in `on_write_pty`: a live `Callbacks`, accessed only during an exclusive
    // `Terminal` call. `report` and its strings are valid for the duration of this call
    // (documented), and what's kept is copied before returning.
    let (callbacks, event) = unsafe {
        (
            &mut *userdata.cast::<Callbacks>(),
            semantic::event(&*report),
        )
    };
    if let Some(event) = event {
        semantic::push(&mut callbacks.events, event);
    }
}

/// libghostty-vt's reset callback: the program reset the terminal (`ESC c`). Only records it; it
/// must not call back into the terminal, and doesn't.
unsafe extern "C" fn on_reset(_terminal: sys::GhosttyTerminal, userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: as in `on_write_pty`: a live `Callbacks`, accessed only during an exclusive
    // `Terminal` call.
    let callbacks = unsafe { &mut *userdata.cast::<Callbacks>() };
    semantic::push(&mut callbacks.events, reset_event());
}

/// What a reset is recorded as.
fn reset_event() -> SemanticEvent {
    SemanticEvent {
        kind: SemanticKind::Reset,
        primary_prompt: false,
        exit_code: None,
        command: None,
        position: None,
    }
}

/// libghostty-vt's render-hold callback: runs during a `Terminal` call when the program starts or
/// ends a synchronized update (mode 2026), or when a reset or resize ends one. Only records the
/// flag; it must not call back into the terminal, and doesn't.
unsafe extern "C" fn on_render_hold(
    _terminal: sys::GhosttyTerminal,
    userdata: *mut c_void,
    held: bool,
) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: as in `on_write_pty`: `userdata` is the live `Callbacks` allocation, and the
    // callback runs synchronously inside a `&mut self` call, so this is the only access.
    let callbacks = unsafe { &mut *userdata.cast::<Callbacks>() };
    callbacks.render_hold = held;
}

impl fmt::Debug for Terminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Terminal")
            .field("size", &self.size())
            .field("cursor", &self.cursor())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal() -> Terminal {
        Terminal::new(80, 24).expect("80x24 terminal")
    }

    #[test]
    fn new_reports_its_size() {
        assert_eq!(terminal().size(), GridSize { cols: 80, rows: 24 });
    }

    #[test]
    fn new_rejects_zero_size() {
        assert_eq!(Terminal::new(0, 24).unwrap_err(), Error::InvalidValue);
        assert_eq!(Terminal::new(80, 0).unwrap_err(), Error::InvalidValue);
    }

    #[test]
    fn new_terminal_has_cursor_at_origin() {
        assert_eq!(terminal().cursor(), CursorPosition { x: 0, y: 0 });
    }

    #[test]
    fn writing_text_moves_the_cursor() {
        let mut term = terminal();
        term.write(b"hello");
        assert_eq!(term.cursor(), CursorPosition { x: 5, y: 0 });
    }

    #[test]
    fn carriage_return_and_newline_move_to_next_line_start() {
        let mut term = terminal();
        term.write(b"one\r\ntwo");
        assert_eq!(term.cursor(), CursorPosition { x: 3, y: 1 });
    }

    #[test]
    fn escape_sequence_positions_the_cursor() {
        let mut term = terminal();
        // CUP: move to row 5, column 10 (1-based in the escape sequence).
        term.write(b"\x1b[5;10H");
        assert_eq!(term.cursor(), CursorPosition { x: 9, y: 4 });
    }

    #[test]
    fn escape_sequence_split_across_writes_still_works() {
        let mut term = terminal();
        term.write(b"\x1b[5;");
        term.write(b"10H");
        assert_eq!(term.cursor(), CursorPosition { x: 9, y: 4 });
    }

    #[test]
    fn garbage_input_never_breaks_the_terminal() {
        let mut term = terminal();
        let every_byte: Vec<u8> = (0..=255).collect();
        for _ in 0..16 {
            term.write(&every_byte);
            term.write(b"\x1b[999;999H\x1b[\x1b]\x07\x1bP\x1b\\");
        }
        let cursor = term.cursor();
        assert!(
            cursor.x < 80 && cursor.y < 24,
            "cursor out of bounds: {cursor:?}"
        );
        assert_eq!(term.size(), GridSize { cols: 80, rows: 24 });
    }

    #[test]
    fn resize_changes_the_size() {
        let mut term = terminal();
        let bigger = GridSize {
            cols: 120,
            rows: 40,
        };
        term.resize(bigger, 8, 16).expect("valid resize");
        assert_eq!(term.size(), bigger);
    }

    #[test]
    fn resize_rejects_zero_size() {
        let mut term = terminal();
        let result = term.resize(GridSize { cols: 0, rows: 40 }, 8, 16);
        assert_eq!(result, Err(Error::InvalidValue));
        assert_eq!(term.size(), GridSize { cols: 80, rows: 24 });
    }

    #[test]
    fn reset_clears_state_but_keeps_size() {
        let mut term = terminal();
        term.write(b"some text\r\nmore");
        term.reset();
        assert_eq!(term.cursor(), CursorPosition { x: 0, y: 0 });
        assert_eq!(term.size(), GridSize { cols: 80, rows: 24 });
    }

    #[test]
    fn creating_and_dropping_many_terminals_is_fine() {
        for _ in 0..1_000 {
            let mut term = terminal();
            term.write(b"x");
        }
    }

    #[test]
    fn terminal_can_move_to_another_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<Terminal>();

        let mut term = terminal();
        term.write(b"abc");
        let cursor = std::thread::spawn(move || term.cursor())
            .join()
            .expect("thread finished");
        assert_eq!(cursor, CursorPosition { x: 3, y: 0 });
    }

    #[test]
    fn debug_output_shows_size_and_cursor() {
        let text = format!("{:?}", terminal());
        assert!(text.contains("cols: 80") && text.contains("x: 0"), "{text}");
    }

    #[test]
    fn plain_output_produces_no_replies() {
        let mut term = terminal();
        term.write(b"just text\r\n\x1b[31mred\x1b[0m");
        assert_eq!(term.take_replies(), b"");
    }

    #[test]
    fn cursor_position_query_is_answered() {
        let mut term = terminal();
        term.write(b"abc\x1b[6n");
        // DSR 6 reply: CSI row ; column R, 1-based.
        assert_eq!(term.take_replies(), b"\x1b[1;4R");
    }

    #[test]
    fn primary_device_attributes_query_is_answered() {
        let mut term = terminal();
        term.write(b"\x1b[c");
        // libghostty-vt's documented default: a VT220 with ANSI colour.
        assert_eq!(term.take_replies(), b"\x1b[?62;22c");
    }

    #[test]
    fn take_replies_empties_the_buffer() {
        let mut term = terminal();
        term.write(b"\x1b[6n");
        assert_eq!(term.take_replies(), b"\x1b[1;1R");
        assert_eq!(term.take_replies(), b"");
    }

    #[test]
    fn several_queries_reply_in_order() {
        let mut term = terminal();
        term.write(b"\x1b[6n");
        term.write(b"\x1b[3;7H\x1b[6n");
        assert_eq!(term.take_replies(), b"\x1b[1;1R\x1b[3;7R");
    }

    #[test]
    fn replies_still_work_after_the_terminal_moves() {
        // The C library holds a pointer to the replies buffer; moving the `Terminal` (here into
        // a `Box` and then to another thread) must not invalidate it.
        let boxed = Box::new(terminal());
        let replies = std::thread::spawn(move || {
            let mut term = *boxed;
            term.write(b"\x1b[6n");
            term.take_replies()
        })
        .join()
        .expect("thread finished");
        assert_eq!(replies, b"\x1b[1;1R");
    }

    #[test]
    fn no_render_hold_by_default() {
        assert!(!terminal().render_hold());
    }

    #[test]
    fn synchronized_output_mode_starts_and_ends_a_render_hold() {
        let mut term = terminal();
        term.write(b"\x1b[?2026h"); // begin synchronized update
        assert!(term.render_hold());
        term.write(b"partial frame");
        assert!(term.render_hold());
        term.write(b"\x1b[?2026l"); // end synchronized update
        assert!(!term.render_hold());
    }

    #[test]
    fn resize_ends_a_render_hold() {
        let mut term = terminal();
        term.write(b"\x1b[?2026h");
        let bigger = GridSize {
            cols: 100,
            rows: 30,
        };
        term.resize(bigger, 8, 16).expect("resize");
        assert!(!term.render_hold());
    }

    #[test]
    fn reset_ends_a_render_hold() {
        let mut term = terminal();
        term.write(b"\x1b[?2026h");
        term.reset();
        assert!(!term.render_hold());
    }

    #[test]
    fn replies_and_render_hold_work_together() {
        let mut term = terminal();
        term.write(b"\x1b[?2026h\x1b[6n");
        assert!(term.render_hold());
        assert_eq!(term.take_replies(), b"\x1b[1;1R");
    }

    #[test]
    fn grapheme_clustering_can_be_enabled() {
        // Without mode 2027 a ZWJ emoji sequence takes a cell per emoji; with it, one wide cell.
        let mut terminal = Terminal::new(20, 2).expect("terminal");
        terminal.enable_grapheme_clustering();
        terminal.write("👩‍💻|".as_bytes());
        let text = terminal.screen_text().expect("text");
        assert!(text.starts_with("👩‍💻|"), "{text:?}");
        assert_eq!(terminal.cursor().x, 3, "two cells for the emoji, one for |");
    }

    #[test]
    fn grapheme_clustering_survives_resets() {
        // A program's RIS (`ESC c`, sent by `reset`), even split across writes, and `reset()`.
        for split in [false, true] {
            let mut terminal = Terminal::new(20, 2).expect("terminal");
            terminal.enable_grapheme_clustering();
            if split {
                terminal.write(b"\x1b");
                terminal.write(b"c");
            } else {
                terminal.write(b"\x1bc");
            }
            terminal.write("\u{1f469}\u{200d}\u{1f4bb}|".as_bytes());
            assert_eq!(
                terminal.cursor().x,
                3,
                "split={split}: still clustered after RIS"
            );
        }
        let mut terminal = Terminal::new(20, 2).expect("terminal");
        terminal.enable_grapheme_clustering();
        terminal.reset();
        terminal.write("\u{1f469}\u{200d}\u{1f4bb}|".as_bytes());
        assert_eq!(terminal.cursor().x, 3, "still clustered after reset()");
    }

    #[test]
    fn a_terminal_without_clustering_keeps_the_default_after_ris() {
        let mut terminal = Terminal::new(20, 2).expect("terminal");
        terminal.write("\x1bc\u{1f469}\u{200d}\u{1f4bb}|".as_bytes());
        assert!(
            terminal.cursor().x > 3,
            "one cell per codepoint without mode 2027"
        );
    }

    #[test]
    fn text_after_a_reset_in_the_same_write_is_clustered() {
        let mut terminal = Terminal::new(20, 2).expect("terminal");
        terminal.enable_grapheme_clustering();
        terminal.write("\x1bc\u{1f469}\u{200d}\u{1f4bb}|".as_bytes());
        assert_eq!(terminal.cursor().x, 3);
        // An empty write between ESC and c doesn't lose the pending ESC.
        terminal.write(b"\x1b");
        terminal.write(b"");
        terminal.write("c\u{1f469}\u{200d}\u{1f4bb}|".as_bytes());
        assert_eq!(terminal.cursor().x, 3);
    }

    #[test]
    fn mouse_tracking_alternate_screen_and_alternate_scroll_modes() {
        let mut terminal = Terminal::new(20, 5).expect("terminal");
        assert!(!terminal.mouse_tracking() && !terminal.alternate_screen());
        // libghostty-vt (like Ghostty) starts with alternate scroll on.
        assert!(terminal.dec_mode(1007));
        terminal.write(b"\x1b[?1007l");
        assert!(!terminal.dec_mode(1007));
        terminal.write(b"\x1b[?1000h");
        assert!(terminal.mouse_tracking());
        terminal.write(b"\x1b[?1000l\x1b[?1003h");
        assert!(terminal.mouse_tracking(), "any-event tracking counts too");
        terminal.write(b"\x1b[?1049h\x1b[?1007h");
        assert!(terminal.alternate_screen() && terminal.dec_mode(1007));
        terminal.write(b"\x1b[?1049l");
        assert!(!terminal.alternate_screen());
    }

    #[test]
    fn the_viewport_scrolls_through_scrollback() {
        let mut terminal = Terminal::new(20, 5).expect("terminal");
        for line in 0..30 {
            terminal.write(format!("line {line}\r\n").as_bytes());
        }
        let bottom = terminal.scrollbar();
        assert_eq!(bottom.offset + bottom.len, bottom.total, "at the bottom");
        terminal.scroll_viewport(ScrollTo::Delta(-10));
        assert_eq!(terminal.scrollbar().offset, bottom.offset - 10);
        terminal.scroll_viewport(ScrollTo::Top);
        assert_eq!(terminal.scrollbar().offset, 0);
        terminal.scroll_viewport(ScrollTo::Bottom);
        assert_eq!(terminal.scrollbar(), bottom);
    }

    fn write_lines(terminal: &mut Terminal, count: usize) {
        for n in 0..count {
            terminal.write(format!("line {n}\r\n").as_bytes());
        }
    }

    #[test]
    fn programs_report_their_working_folder() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        assert_eq!(terminal.pwd(), None);
        terminal.write(b"\x1b]7;file://host/Users/me/src\x07");
        assert_eq!(terminal.pwd().as_deref(), Some("file://host/Users/me/src"));
        terminal.write(b"\x1b]7;\x07");
        assert_eq!(terminal.pwd(), None, "cleared");
    }

    #[test]
    fn programs_set_the_title() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        assert_eq!(terminal.title(), None);
        terminal.write(b"\x1b]2;make test\x07");
        assert_eq!(terminal.title().as_deref(), Some("make test"));
        terminal.write(b"\x1b]0;~/src \xe2\x80\x94 zsh\x1b\\");
        assert_eq!(terminal.title().as_deref(), Some("~/src \u{2014} zsh"));
        // An empty title means none; a long one is cut at a character boundary.
        terminal.write(b"\x1b]2;\x07");
        assert_eq!(terminal.title(), None);
        // Three-byte characters, so the limit falls inside one (1500 bytes: libghostty-vt ignores
        // much longer titles itself).
        let long = "\u{20ac}".repeat(500);
        terminal.write(format!("\x1b]2;{long}\x07").as_bytes());
        let title = terminal.title().expect("title");
        assert!(title.len() <= MAX_TITLE_BYTES && title.chars().all(|c| c == '\u{20ac}'));
        assert_eq!(title.len(), MAX_TITLE_BYTES / 3 * 3);
    }

    #[test]
    fn the_scrollback_keeps_as_many_lines_as_asked() {
        let mut terminal = Terminal::new(80, 5).expect("terminal");
        terminal.set_scrollback_lines(100_000);
        write_lines(&mut terminal, 5000);
        let kept = terminal.scrollbar().total;
        assert!(
            kept >= 5000,
            "only {kept} rows kept (the byte limit must be lifted)"
        );

        let mut none = Terminal::new(80, 5).expect("terminal");
        none.set_scrollback_lines(0);
        write_lines(&mut none, 500);
        assert_eq!(none.scrollbar().total, 5, "no history at all");
    }

    #[test]
    fn desktop_notifications_are_collected_from_osc_9_and_777() {
        let mut term = terminal();
        term.write(b"\x1b]9;hello\x07\x1b]777;notify;Title;Body\x07");
        let got: Vec<_> = term
            .take_notifications()
            .into_iter()
            .map(|n| (n.title, n.body))
            .collect();
        assert_eq!(
            got,
            [
                (String::new(), "hello".to_owned()),
                ("Title".to_owned(), "Body".to_owned()),
            ]
        );
        assert_eq!(term.take_notifications().len(), 0);
    }

    #[test]
    fn desktop_notifications_are_cleaned_and_bounded() {
        let mut term = terminal();
        // Both over their limits, yet short enough together for the library to accept.
        let (title, body) = ("\u{e9}".repeat(200), "\u{e9}".repeat(600));
        term.write(format!("\x1b]777;notify;{title};a\tb\u{9b}{body}\x07").as_bytes());
        let notification = term.take_notifications().remove(0);
        assert_eq!(notification.title.len(), 256, "cut on a character boundary");
        assert_eq!(notification.body.len(), 1024);
        assert!(
            notification.body.starts_with("ab\u{e9}"),
            "no control characters"
        );
        for n in 0..30 {
            term.write(format!("\x1b]9;n{n}\x07").as_bytes());
        }
        assert_eq!(term.take_notifications().len(), 10);
    }
}
