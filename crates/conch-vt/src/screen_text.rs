//! Reading the screen as plain text, using libghostty-vt's formatter.

use std::marker::PhantomData;
use std::ptr::{self, NonNull};

use conch_vt_sys as sys;

use crate::{Error, Terminal};

impl Terminal {
    /// The visible screen as plain text: one line per row, joined with `\n`.
    ///
    /// Colours and styles are removed, trailing spaces on each line and trailing blank rows are
    /// trimmed, and a long line that wrapped onto several rows comes out as several lines, exactly
    /// as it appears on screen. Lines that scrolled off the top are not included; see
    /// [`Terminal::all_text`] for those.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] if libghostty-vt can't allocate its formatter.
    ///
    /// # Example
    ///
    /// ```
    /// let mut terminal = conch_vt::Terminal::new(20, 2)?;
    /// terminal.write(b"\x1b[1;31mhello\x1b[0m\r\nworld\r\nagain");
    /// // Two rows: "hello" has scrolled off the top.
    /// assert_eq!(terminal.screen_text()?, "world\nagain");
    /// # Ok::<(), conch_vt::Error>(())
    /// ```
    pub fn screen_text(&self) -> Result<String, Error> {
        let all = self.all_text()?;
        // The formatter doesn't unwrap lines, so every row is exactly one line of output and the
        // first `scrollback_rows()` lines are the scrollback. Everything after them is the screen.
        let visible: Vec<&str> = all.split('\n').skip(self.scrollback_rows()).collect();
        Ok(visible.join("\n"))
    }

    /// The scrollback followed by the visible screen, as plain text: one line per row.
    ///
    /// The same formatting as [`Terminal::screen_text`], but starting from the oldest line still
    /// kept in scrollback.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] if libghostty-vt can't allocate its formatter.
    pub fn all_text(&self) -> Result<String, Error> {
        let bytes = Formatter::new(self)?.format()?;
        // The plain-text formatter emits UTF-8. `from_utf8_lossy` never panics: if that ever
        // changed, bad bytes would show up as U+FFFD instead of crashing the terminal.
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The selected text, if anything is selected: plain text, wrapped lines joined back
    /// together and trailing spaces trimmed (what Ghostty copies to the clipboard).
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] if libghostty-vt can't allocate its formatter.
    pub fn selection_text(&self) -> Result<Option<String>, Error> {
        let Some(selection) = self.selection() else {
            return Ok(None);
        };
        self.format_selection(&selection)
    }

    /// The text of `selection`, a snapshot taken from this terminal since its last change.
    pub(crate) fn format_selection(
        &self,
        selection: &sys::GhosttySelection,
    ) -> Result<Option<String>, Error> {
        let formatter = Formatter::new(self)?;
        formatter.select(selection)?;
        let bytes = formatter.format()?;
        // Only blank cells selected: nothing to copy (an empty copy would wipe the clipboard).
        if bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }
}

/// A libghostty-vt formatter, set to its defaults (plain text, trimmed, no unwrapping).
///
/// The C library stores a *borrowed* pointer to the terminal and requires the terminal to outlive
/// the formatter. The lifetime `'a` encodes that rule: a `Formatter<'a>` borrows the `Terminal` for
/// `'a`, so the compiler refuses any code that would drop or mutate the terminal while the
/// formatter still exists.
struct Formatter<'a> {
    raw: NonNull<sys::GhosttyFormatterImpl>,
    /// Holds the borrow of the terminal without storing a reference (zero-sized).
    _terminal: PhantomData<&'a Terminal>,
}

impl<'a> Formatter<'a> {
    fn new(terminal: &'a Terminal) -> Result<Self, Error> {
        let mut handle: sys::GhosttyFormatter = ptr::null_mut();
        // SAFETY: a NULL allocator selects the default allocator. `handle` is a valid, writable
        // location for the result. `terminal.raw()` is a live terminal handle, and the returned
        // `Formatter<'a>` borrows `terminal` for `'a`, so the terminal outlives the formatter as
        // the library requires.
        let code = unsafe {
            sys::ghostty_formatter_terminal_new(ptr::null(), &raw mut handle, terminal.raw())
        };
        Error::check(code)?;
        let raw = NonNull::new(handle).expect("libghostty-vt reported success with a NULL handle");
        Ok(Self {
            raw,
            _terminal: PhantomData,
        })
    }

    /// Formats only `selection`, with wrapped lines joined back together.
    fn select(&self, selection: &sys::GhosttySelection) -> Result<(), Error> {
        let unwrap = true;
        // SAFETY: the formatter handle is live; each value points to the documented type
        // (`bool` for UNWRAP, `GhosttySelection` for SELECTION) for the duration of the call,
        // and the formatter copies what it keeps. The selection was read from the borrowed
        // terminal, which can't change while the formatter borrows it.
        unsafe {
            Error::check(sys::ghostty_formatter_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_FORMATTER_OPT_UNWRAP,
                (&raw const unwrap).cast(),
            ))?;
            Error::check(sys::ghostty_formatter_set(
                self.raw.as_ptr(),
                sys::GHOSTTY_FORMATTER_OPT_SELECTION,
                std::ptr::from_ref(selection).cast(),
            ))
        }
    }

    /// Formats the terminal's current screen into a new buffer.
    ///
    /// Uses the C API's two-step pattern: ask for the required size, then fill a buffer of
    /// exactly that size.
    fn format(&self) -> Result<Vec<u8>, Error> {
        let mut needed: usize = 0;
        // SAFETY: a NULL buffer with length 0 is the documented way to query the required size.
        // `needed` is a live, aligned `usize` (same layout as C's `size_t`) that outlives the call.
        // The formatter handle is live (freed only in `drop`).
        let code = unsafe {
            sys::ghostty_formatter_format_buf(
                self.raw.as_ptr(),
                ptr::null_mut(),
                0,
                &raw mut needed,
            )
        };
        match Error::check(code) {
            // Documented: empty output needs no space, so the size query succeeds with 0.
            Ok(()) => return Ok(Vec::new()),
            Err(Error::OutOfSpace) => {}
            Err(err) => return Err(err),
        }

        let mut buf = vec![0_u8; needed];
        let mut written: usize = 0;
        // SAFETY: `buf` is valid for writes of `buf.len()` bytes and `written` is a live `usize`,
        // both outliving the call. The terminal can't change between the size query and this call:
        // the formatter borrows it immutably for `'a` (so no `&mut Terminal` can exist) and
        // `Terminal` is not `Sync` (so no other thread can use it).
        let code = unsafe {
            sys::ghostty_formatter_format_buf(
                self.raw.as_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &raw mut written,
            )
        };
        Error::check(code)?;
        buf.truncate(written);
        Ok(buf)
    }
}

impl Drop for Formatter<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.raw` came from a successful `ghostty_formatter_terminal_new`, is freed only
        // here, and `drop` runs at most once. The terminal it borrows is still alive (`'a`).
        unsafe { sys::ghostty_formatter_free(self.raw.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;

    use crate::Terminal;

    /// Writes `input` into a fresh `cols` × `rows` terminal and returns its screen text.
    fn screen(cols: u16, rows: u16, input: &[u8]) -> String {
        let mut terminal = Terminal::new(cols, rows).expect("terminal");
        terminal.write(input);
        terminal.screen_text().expect("screen text")
    }

    #[test]
    fn empty_terminal_has_empty_text() {
        assert_eq!(screen(20, 5, b""), "");
    }

    #[test]
    fn plain_lines() {
        assert_snapshot!(screen(20, 5, b"first line\r\nsecond line\r\nthird"));
    }

    #[test]
    fn colours_and_styles_are_stripped() {
        assert_snapshot!(screen(
            30,
            3,
            b"\x1b[1;31mbold red\x1b[0m plain \x1b[4;38;2;0;128;255munderlined rgb\x1b[0m"
        ));
    }

    #[test]
    fn cursor_movement_places_text() {
        // CUP (ESC[row;colH) writes text at absolute positions, out of order.
        assert_snapshot!(screen(
            12,
            4,
            b"\x1b[3;5Hmiddle\x1b[1;1Htop-left\x1b[4;9Hend"
        ));
    }

    #[test]
    fn long_line_wraps_onto_the_next_row() {
        assert_snapshot!(screen(10, 4, b"0123456789abcdefghij-wrapped"));
    }

    #[test]
    fn clear_screen_removes_earlier_text() {
        // ED 2 (ESC[2J) clears the screen, CUP home (ESC[H) moves the cursor to the top left.
        assert_snapshot!(screen(20, 4, b"old text\r\nmore old\x1b[2J\x1b[Hnew text"));
    }

    #[test]
    fn unicode_and_wide_characters() {
        // Accents, an emoji and CJK characters; the last two each take two cells.
        assert_snapshot!(screen(20, 3, "héllo 🙂 世界!".as_bytes()));
    }

    #[test]
    fn output_scrolls_when_the_screen_is_full() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        terminal.write(b"line 1\r\nline 2\r\nline 3\r\nline 4\r\nline 5");
        assert_eq!(terminal.scrollback_rows(), 2);
        assert_snapshot!("scrolled_screen", terminal.screen_text().expect("text"));
        assert_snapshot!("scrolled_all", terminal.all_text().expect("text"));
    }

    #[test]
    fn trailing_spaces_are_trimmed() {
        // "text   " loses its trailing spaces. The second row holds only spaces that were
        // explicitly written: libghostty-vt keeps it as an empty line. The third row was never
        // written, so it is dropped as a trailing blank row.
        assert_eq!(screen(20, 3, b"text   \r\n   \r\n"), "text\n");
    }

    #[test]
    fn screen_text_reflects_later_writes() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        terminal.write(b"before");
        assert_eq!(terminal.screen_text().expect("text"), "before");
        terminal.write(b" after");
        assert_eq!(terminal.screen_text().expect("text"), "before after");
    }
}
