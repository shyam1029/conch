//! The safe [`Terminal`] type.

use std::fmt;
use std::ptr::{self, NonNull};

use conch_vt_sys as sys;

use crate::Error;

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
/// # Example
///
/// ```
/// use conch_vt::{CursorPosition, Terminal};
///
/// let mut terminal = Terminal::new(80, 24)?;
/// terminal.write(b"hello");
/// assert_eq!(terminal.cursor(), CursorPosition { x: 5, y: 0 });
/// # Ok::<(), conch_vt::Error>(())
/// ```
pub struct Terminal {
    /// The libghostty-vt handle. Never NULL; owned by this value and freed in `Drop`.
    raw: NonNull<sys::GhosttyTerminalImpl>,
}

// SAFETY: libghostty-vt documents that calls on one handle are not thread-safe, but it creates
// no threads, keeps no thread-local state, and runs callbacks on the calling thread. So a handle
// may move between threads as long as only one thread uses it at a time. `Terminal` is not `Sync`
// and mutates only through `&mut self`, which guarantees exactly that.
unsafe impl Send for Terminal {}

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
        Ok(Self { raw })
    }

    /// Feeds bytes to the terminal, exactly as a program wrote them to the pseudo-terminal.
    ///
    /// This never fails: libghostty-vt treats its input as untrusted, so malformed sequences are
    /// skipped and logged internally instead of corrupting state. Input may be split anywhere,
    /// even in the middle of an escape sequence; the parser carries on where it stopped.
    pub fn write(&mut self, bytes: &[u8]) {
        // SAFETY: `self.raw` is a live handle (created in `new`, freed only in `drop`), and
        // `&mut self` guarantees no other call on it is running. `bytes` is valid for reads of
        // `bytes.len()` bytes for the whole call, which processes the bytes before returning. No
        // callbacks are installed, so the call can't re-enter this terminal.
        unsafe { sys::ghostty_terminal_vt_write(self.raw.as_ptr(), bytes.as_ptr(), bytes.len()) }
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
        // SAFETY: `self.raw` is a live handle and `&mut self` makes this the only call on it.
        unsafe { sys::ghostty_terminal_reset(self.raw.as_ptr()) }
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
        // SAFETY: `self.raw` came from a successful `ghostty_terminal_new` and has not been freed:
        // this is the only place that frees it, `drop` runs at most once, and the handle is never
        // used again afterwards.
        unsafe { sys::ghostty_terminal_free(self.raw.as_ptr()) }
    }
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
}
