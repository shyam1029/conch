//! Reading the terminal for drawing: libghostty-vt's *render state*.
//!
//! A render state is a snapshot of everything needed to draw one frame: rows, cells, cursor and
//! colours. Only the first half of an update needs the terminal; reading afterwards doesn't, so a
//! renderer can work on its own thread while the terminal keeps processing output.
//!
//! ```
//! use conch_vt::{Dirty, Terminal};
//!
//! let mut terminal = Terminal::new(20, 3)?;
//! terminal.write(b"hi");
//! let state = terminal.take_render_state().expect("first and only render state");
//!
//! // First half on the thread that owns the terminal, second half anywhere.
//! let updating = state.begin_update(&mut terminal).map_err(|err| err.error())?;
//! let mut state = updating.end_update();
//! assert_eq!(state.dirty(), Dirty::Full);
//!
//! let mut rows = state.rows();
//! let mut first = rows.next().expect("a row");
//! let mut cells = first.cells();
//! let mut text = Vec::new();
//! cells.next().expect("a cell").codepoints(&mut text);
//! assert_eq!(text, ['h' as u32]);
//! # Ok::<(), conch_vt::Error>(())
//! ```
//!
//! Row and cell views borrow the render state, so they can't be kept across the next update
//! (libghostty-vt: "It is unsafe to use row data after updating the render state"). This doesn't
//! compile:
//!
//! ```compile_fail,E0505
//! # let mut terminal = conch_vt::Terminal::new(20, 3).unwrap();
//! # let state = terminal.take_render_state().unwrap();
//! let mut state = state.update(&mut terminal).unwrap();
//! let mut rows = state.rows();
//! let row = rows.next();
//! let state = state.update(&mut terminal); // state is still borrowed by `row`
//! drop(row);
//! ```

use std::ffi::c_void;
use std::fmt;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use conch_vt_sys as sys;

use crate::{Error, GridSize, Terminal};

// Style flag bits (C macros, so bindgen doesn't generate them; values from style.h).
const STYLE_BOLD: u16 = 1 << 0;
const STYLE_ITALIC: u16 = 1 << 1;
const STYLE_FAINT: u16 = 1 << 2;
const STYLE_BLINK: u16 = 1 << 3;
const STYLE_INVERSE: u16 = 1 << 4;
const STYLE_INVISIBLE: u16 = 1 << 5;
const STYLE_STRIKETHROUGH: u16 = 1 << 6;
const STYLE_OVERLINE: u16 = 1 << 7;
const STYLE_UNDERLINE_SHIFT: u16 = 8;
const STYLE_UNDERLINE_MASK: u16 = 0x7 << STYLE_UNDERLINE_SHIFT;

/// Upper bound for [`Cell::codepoints`]. libghostty-vt keeps far fewer per cell (65 in testing,
/// even for hostile input); this only guards against a library bug requesting a huge buffer.
pub const MAX_CELL_CODEPOINTS: usize = 1024;

/// First buffer size in [`Cell::codepoints`]; larger graphemes take one more library call.
const INITIAL_CELL_CODEPOINTS: usize = 16;

/// An RGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl From<sys::GhosttyColorRgb> for Rgb {
    fn from(c: sys::GhosttyColorRgb) -> Self {
        Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }
    }
}

/// How much of the render state changed in the last update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dirty {
    /// Nothing changed; drawing can be skipped.
    Clean,
    /// Some rows changed; see [`Rows::next_dirty`].
    Partial,
    /// Global state changed (size, colours, screen switch, …); redraw everything.
    Full,
}

/// How a cell relates to wide (two-cell) characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellWidth {
    /// An ordinary one-cell character (or empty).
    Narrow,
    /// The first cell of a two-cell character; draw the character here, two cells wide.
    Wide,
    /// The second cell of a two-cell character; draw only the background.
    SpacerTail,
    /// An empty cell at a line end where a wide character didn't fit and wrapped.
    SpacerHead,
}

/// Underline style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Underline {
    /// Not underlined.
    None,
    /// A single line.
    Single,
    /// A double line.
    Double,
    /// A wavy line.
    Curly,
    /// A dotted line.
    Dotted,
    /// A dashed line.
    Dashed,
}

/// A cell's text attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    flags: u16,
}

impl Style {
    /// Bold.
    pub fn bold(self) -> bool {
        self.flags & STYLE_BOLD != 0
    }
    /// Italic.
    pub fn italic(self) -> bool {
        self.flags & STYLE_ITALIC != 0
    }
    /// Faint (dim).
    pub fn faint(self) -> bool {
        self.flags & STYLE_FAINT != 0
    }
    /// Blinking.
    pub fn blink(self) -> bool {
        self.flags & STYLE_BLINK != 0
    }
    /// Foreground and background swapped. The renderer applies this.
    pub fn inverse(self) -> bool {
        self.flags & STYLE_INVERSE != 0
    }
    /// Hidden text (draw the background only).
    pub fn invisible(self) -> bool {
        self.flags & STYLE_INVISIBLE != 0
    }
    /// Struck through.
    pub fn strikethrough(self) -> bool {
        self.flags & STYLE_STRIKETHROUGH != 0
    }
    /// Line above the text.
    pub fn overline(self) -> bool {
        self.flags & STYLE_OVERLINE != 0
    }
    /// Underline style. A style this version doesn't know is reported as `Single`.
    pub fn underline(self) -> Underline {
        match u32::from((self.flags & STYLE_UNDERLINE_MASK) >> STYLE_UNDERLINE_SHIFT) {
            sys::GHOSTTY_SGR_UNDERLINE_NONE => Underline::None,
            sys::GHOSTTY_SGR_UNDERLINE_DOUBLE => Underline::Double,
            sys::GHOSTTY_SGR_UNDERLINE_CURLY => Underline::Curly,
            sys::GHOSTTY_SGR_UNDERLINE_DOTTED => Underline::Dotted,
            sys::GHOSTTY_SGR_UNDERLINE_DASHED => Underline::Dashed,
            _ => Underline::Single,
        }
    }
}

/// Cursor shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    /// A vertical bar.
    Bar,
    /// A filled block.
    Block,
    /// An underline.
    Underline,
    /// An outlined block.
    BlockHollow,
}

/// Where the cursor is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorCell {
    /// Column, from the left.
    pub x: u16,
    /// Row, from the top of the viewport.
    pub y: u16,
    /// The cursor sits on the second half of a wide character (draw it from `x - 1`, two wide).
    pub wide_tail: bool,
}

/// Everything needed to draw the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// The program wants the cursor shown.
    pub visible: bool,
    /// The cursor should blink.
    pub blinking: bool,
    /// Shape. A shape this version doesn't know is reported as `Block`.
    pub style: CursorStyle,
    /// Position, or `None` if it's outside the viewport (for example, scrolled away).
    pub position: Option<CursorCell>,
}

/// The terminal's default colours (programs can change them, e.g. with OSC 10/11/12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colors {
    /// Default background, used for cells without their own background.
    pub background: Rgb,
    /// Default foreground, used for cells without their own foreground.
    pub foreground: Rgb,
    /// Explicit cursor colour, if a program set one.
    pub cursor: Option<Rgb>,
    /// ANSI red (palette 1), as the theme and programs have it.
    pub red: Rgb,
    /// ANSI green (palette 2).
    pub green: Rgb,
}

/// A terminal's render state: the snapshot a renderer reads to draw a frame.
///
/// Get it once from [`Terminal::take_render_state`]. An update has two halves:
/// [`begin_update`](Self::begin_update) needs `&mut Terminal`, so it runs on the thread that owns
/// the terminal; [`end_update`](UpdatingRenderState::end_update) and all reading can run on
/// another thread while the terminal keeps working.
///
/// The getters panic only if libghostty-vt breaks its documented contract (a library bug); no
/// terminal input can cause that.
///
/// `Send` but not `Sync`, like [`Terminal`]: one thread at a time. This doesn't compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<conch_vt::RenderState>();
/// ```
#[derive(Debug)]
pub struct RenderState {
    raw: NonNull<sys::GhosttyRenderStateImpl>,
    /// Reused for every [`RenderState::rows`]; owned by this value.
    rows: NonNull<sys::GhosttyRenderStateRowIteratorImpl>,
    /// Reused for every [`Row::cells`]; owned by this value.
    cells: NonNull<sys::GhosttyRenderStateRowCellsImpl>,
    /// Shared with the terminal that created this state: `true` while this state exists (reset
    /// in `Drop`), and its identity tells [`RenderState::begin_update`] which terminal it belongs
    /// to.
    token: Arc<AtomicBool>,
    /// The terminal's effective default colours, read in [`RenderState::begin_update`].
    /// Workaround: in libghostty-vt 1.1.0 the render state's own default colours stay at
    /// white-on-black even after an OSC 10/11/12 override or a configured default, while the
    /// terminal reports them correctly.
    terminal_colors: TerminalColors,
}

/// Default colours as the terminal reports them; `None` where none is set.
#[derive(Debug, Clone, Copy, Default)]
struct TerminalColors {
    foreground: Option<Rgb>,
    background: Option<Rgb>,
    cursor: Option<Rgb>,
    red: Rgb,
    green: Rgb,
}

impl TerminalColors {
    fn read(terminal: &Terminal) -> Self {
        let color = |key| {
            let mut rgb = zeroed_rgb();
            // SAFETY: COLOR_FOREGROUND / BACKGROUND / CURSOR are documented with output type
            // `GhosttyColorRgb`; `rgb` is a live value of that type. `terminal.raw()` is live, and
            // the caller holds `&mut Terminal`, so no other call on it is running.
            let code =
                unsafe { sys::ghostty_terminal_get(terminal.raw(), key, (&raw mut rgb).cast()) };
            match Error::check(code) {
                Ok(()) => Some(Rgb::from(rgb)),
                // Documented: no colour set.
                Err(Error::NoValue) => None,
                Err(err) => panic!("libghostty-vt rejected terminal colour query {key}: {err}"),
            }
        };
        let mut palette = [sys::GhosttyColorRgb { r: 0, g: 0, b: 0 }; 256];
        // SAFETY: COLOR_PALETTE is documented with output type `GhosttyColorRgb[256]`, which
        // `palette` is; the terminal is live and borrowed as above.
        let code = unsafe {
            sys::ghostty_terminal_get(
                terminal.raw(),
                sys::GHOSTTY_TERMINAL_DATA_COLOR_PALETTE,
                palette.as_mut_ptr().cast(),
            )
        };
        debug_assert!(Error::check(code).is_ok(), "palette query rejected");
        TerminalColors {
            red: Rgb::from(palette[1]),
            green: Rgb::from(palette[2]),
            foreground: color(sys::GHOSTTY_TERMINAL_DATA_COLOR_FOREGROUND),
            background: color(sys::GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND),
            cursor: color(sys::GHOSTTY_TERMINAL_DATA_COLOR_CURSOR),
        }
    }
}

// SAFETY: the three handles are owned exclusively by this value and libghostty-vt creates no
// threads and keeps no thread-local state, so they may move between threads. Calls on them need
// `&mut self` or `self` (except reads with `&self`, which can't overlap because `RenderState` is
// not `Sync`), so only one thread uses them at a time. The only call that also touches the
// terminal, `begin_update`, takes `&mut Terminal`, which rules out concurrent terminal use.
unsafe impl Send for RenderState {}

/// A render state between the two halves of an update. It has no readers: call
/// [`end_update`](Self::end_update) first (on any thread). The default colours were already
/// captured from the terminal in `begin_update`.
#[derive(Debug)]
pub struct UpdatingRenderState(RenderState);

/// A failed [`RenderState::begin_update`]. Holds the render state, so it isn't lost:
/// [`into_state`](Self::into_state) gives it back to try again later.
#[derive(Debug)]
pub struct UpdateError {
    state: RenderState,
    error: Error,
}

impl UpdateError {
    /// What went wrong.
    pub fn error(&self) -> Error {
        self.error
    }

    /// The render state, unchanged by the failed update.
    pub fn into_state(self) -> RenderState {
        self.state
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "render state update failed: {}", self.error)
    }
}

impl std::error::Error for UpdateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

impl RenderState {
    /// Allocates the render state and its reusable iterators.
    ///
    /// # Panics
    ///
    /// If libghostty-vt can't allocate them (out of memory).
    pub(crate) fn new(token: Arc<AtomicBool>) -> Self {
        let mut raw: sys::GhosttyRenderState = ptr::null_mut();
        let mut rows: sys::GhosttyRenderStateRowIterator = ptr::null_mut();
        let mut cells: sys::GhosttyRenderStateRowCells = ptr::null_mut();
        // SAFETY: NULL allocators select the default allocator; each out pointer is a valid,
        // writable local. Each handle is checked below and freed if any step failed.
        let codes = unsafe {
            [
                sys::ghostty_render_state_new(ptr::null(), &raw mut raw),
                sys::ghostty_render_state_row_iterator_new(ptr::null(), &raw mut rows),
                sys::ghostty_render_state_row_cells_new(ptr::null(), &raw mut cells),
            ]
        };
        if let (true, Some(raw), Some(rows), Some(cells)) = (
            codes.iter().all(|&c| c == sys::GHOSTTY_SUCCESS),
            NonNull::new(raw),
            NonNull::new(rows),
            NonNull::new(cells),
        ) {
            return Self {
                raw,
                rows,
                cells,
                token,
                terminal_colors: TerminalColors::default(),
            };
        }
        // SAFETY: each `_free` accepts NULL (documented), and nothing else holds these handles
        // yet, so freeing whichever were created is sound.
        unsafe {
            sys::ghostty_render_state_row_cells_free(cells);
            sys::ghostty_render_state_row_iterator_free(rows);
            sys::ghostty_render_state_free(raw);
        }
        panic!("libghostty-vt could not allocate a render state (out of memory)");
    }

    /// First half of an update: captures what changed in `terminal` since the last update.
    ///
    /// This consumes the terminal's dirty state, which is why a terminal has only one render
    /// state at a time. On failure the render state is handed back inside the error.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] if `terminal` isn't the terminal this render state came from;
    /// [`Error::OutOfMemory`] if the update needs memory and allocation fails.
    pub fn begin_update(
        mut self,
        terminal: &mut Terminal,
    ) -> Result<UpdatingRenderState, UpdateError> {
        if !Arc::ptr_eq(&self.token, terminal.render_state_token()) {
            return Err(UpdateError {
                state: self,
                error: Error::InvalidValue,
            });
        }
        // SAFETY: both handles are live. `self` is owned, so nothing else uses the render state;
        // `&mut Terminal` guarantees no other call on the terminal is running. The terminal is
        // only read during this call.
        let code =
            unsafe { sys::ghostty_render_state_begin_update(self.raw.as_ptr(), terminal.raw()) };
        match Error::check(code) {
            Ok(()) => {
                self.terminal_colors = TerminalColors::read(terminal);
                Ok(UpdatingRenderState(self))
            }
            Err(error) => Err(UpdateError { state: self, error }),
        }
    }

    /// Both halves of an update on one thread.
    ///
    /// # Errors
    ///
    /// As [`begin_update`](Self::begin_update).
    pub fn update(self, terminal: &mut Terminal) -> Result<RenderState, UpdateError> {
        self.begin_update(terminal)
            .map(UpdatingRenderState::end_update)
    }

    /// Whether this render state came from `terminal` (so [`begin_update`](Self::begin_update)
    /// with it can succeed).
    pub fn is_from(&self, terminal: &Terminal) -> bool {
        Arc::ptr_eq(&self.token, terminal.render_state_token())
    }

    /// How much changed in the last update.
    pub fn dirty(&self) -> Dirty {
        // SAFETY: DIRTY is documented with output type `GhosttyRenderStateDirty` (a C enum).
        let dirty: sys::GhosttyRenderStateDirty =
            unsafe { self.get(sys::GHOSTTY_RENDER_STATE_DATA_DIRTY) };
        match dirty {
            sys::GHOSTTY_RENDER_STATE_DIRTY_FALSE => Dirty::Clean,
            sys::GHOSTTY_RENDER_STATE_DIRTY_PARTIAL => Dirty::Partial,
            // FULL, and anything newer: redrawing everything is always correct.
            _ => Dirty::Full,
        }
    }

    /// Size in cells at the last update.
    pub fn size(&self) -> GridSize {
        // SAFETY: COLS and ROWS are documented with output type `uint16_t`.
        unsafe {
            GridSize {
                cols: self.get(sys::GHOSTTY_RENDER_STATE_DATA_COLS),
                rows: self.get(sys::GHOSTTY_RENDER_STATE_DATA_ROWS),
            }
        }
    }

    /// The default colours at the last update: the terminal's current ones (including OSC
    /// 10/11/12 overrides), falling back to the render state's built-in white-on-black.
    pub fn colors(&self) -> Colors {
        // SAFETY: the three COLOR_* keys are documented with output type `GhosttyColorRgb`, and
        // COLOR_CURSOR_HAS_VALUE with `bool`.
        let (background, foreground, cursor) = unsafe {
            let rgb = |key| {
                let mut value = zeroed_rgb();
                self.get_into(key, (&raw mut value).cast());
                Rgb::from(value)
            };
            let has_cursor: bool = self.get(sys::GHOSTTY_RENDER_STATE_DATA_COLOR_CURSOR_HAS_VALUE);
            (
                rgb(sys::GHOSTTY_RENDER_STATE_DATA_COLOR_BACKGROUND),
                rgb(sys::GHOSTTY_RENDER_STATE_DATA_COLOR_FOREGROUND),
                has_cursor.then(|| rgb(sys::GHOSTTY_RENDER_STATE_DATA_COLOR_CURSOR)),
            )
        };
        let from_terminal = self.terminal_colors;
        Colors {
            background: from_terminal.background.unwrap_or(background),
            foreground: from_terminal.foreground.unwrap_or(foreground),
            cursor: from_terminal.cursor.or(cursor),
            red: from_terminal.red,
            green: from_terminal.green,
        }
    }

    /// Everything needed to draw the cursor.
    pub fn cursor(&self) -> Cursor {
        // SAFETY: output types per render.h: VISUAL_STYLE `GhosttyCursorStyle` (C enum);
        // VISIBLE, BLINKING, VIEWPORT_HAS_VALUE, VIEWPORT_WIDE_TAIL `bool`; VIEWPORT_X/Y
        // `uint16_t`.
        unsafe {
            let style: sys::GhosttyCursorStyle =
                self.get(sys::GHOSTTY_RENDER_STATE_DATA_CURSOR_VISUAL_STYLE);
            let style = match style {
                sys::GHOSTTY_CURSOR_STYLE_BAR => CursorStyle::Bar,
                sys::GHOSTTY_CURSOR_STYLE_UNDERLINE => CursorStyle::Underline,
                sys::GHOSTTY_CURSOR_STYLE_BLOCK_HOLLOW => CursorStyle::BlockHollow,
                _ => CursorStyle::Block,
            };
            let in_viewport: bool =
                self.get(sys::GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_HAS_VALUE);
            Cursor {
                visible: self.get(sys::GHOSTTY_RENDER_STATE_DATA_CURSOR_VISIBLE),
                blinking: self.get(sys::GHOSTTY_RENDER_STATE_DATA_CURSOR_BLINKING),
                style,
                position: in_viewport.then(|| CursorCell {
                    x: self.get(sys::GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_X),
                    y: self.get(sys::GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_Y),
                    wide_tail: self.get(sys::GHOSTTY_RENDER_STATE_DATA_CURSOR_VIEWPORT_WIDE_TAIL),
                }),
            }
        }
    }

    /// Marks everything as drawn: dirty becomes [`Dirty::Clean`] and every row flag is cleared.
    /// Call it after a frame was drawn completely. Until then, changes keep accumulating across
    /// updates, so skipping a frame loses nothing.
    ///
    /// # Panics
    ///
    /// Only if libghostty-vt breaks its documented contract (a library bug).
    pub fn mark_clean(&mut self) {
        // SAFETY: the handle is live and `&mut self` makes this the only call on it.
        let code = unsafe { sys::ghostty_render_state_clean(self.raw.as_ptr()) };
        if let Err(err) = Error::check(code) {
            panic!("libghostty-vt rejected render state clean: {err}");
        }
    }

    /// The rows captured by the last update, top to bottom (the viewport).
    pub fn rows(&mut self) -> Rows<'_> {
        let mut handle = self.rows.as_ptr();
        // SAFETY: ROW_ITERATOR is documented with output type `GhosttyRenderStateRowIterator`:
        // the library fills the pre-allocated iterator `handle` points at. Both handles are live,
        // and `&mut self` (held by the returned `Rows` for its lifetime) keeps anything else from
        // using them, including the next update.
        unsafe {
            self.get_into(
                sys::GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR,
                (&raw mut handle).cast(),
            );
        }
        Rows {
            iter: self.rows,
            cells: self.cells,
            _state: PhantomData,
        }
    }

    /// Reads one value with `ghostty_render_state_get`.
    ///
    /// # Safety
    ///
    /// `T` must be exactly the output type documented for `key`.
    unsafe fn get<T: Default>(&self, key: sys::GhosttyRenderStateData) -> T {
        let mut value = T::default();
        // SAFETY: forwarded to the caller; `value` is a live, aligned `T`.
        unsafe { self.get_into(key, (&raw mut value).cast()) };
        value
    }

    /// # Safety
    ///
    /// `out` must point to a live value of the output type documented for `key`.
    unsafe fn get_into(&self, key: sys::GhosttyRenderStateData, out: *mut c_void) {
        // SAFETY: the caller guarantees `out`; the handle is live and, `RenderState` not being
        // `Sync`, no other thread uses it now.
        let code = unsafe { sys::ghostty_render_state_get(self.raw.as_ptr(), key, out) };
        if let Err(err) = Error::check(code) {
            panic!("libghostty-vt rejected render state query {key}: {err}");
        }
    }
}

impl Drop for RenderState {
    fn drop(&mut self) {
        // SAFETY: all three handles were created in `new`, are owned only by this value, and are
        // freed only here (`drop` runs once). A render state never references the terminal
        // outside `begin_update`, so freeing it doesn't involve the terminal.
        unsafe {
            sys::ghostty_render_state_row_cells_free(self.cells.as_ptr());
            sys::ghostty_render_state_row_iterator_free(self.rows.as_ptr());
            sys::ghostty_render_state_free(self.raw.as_ptr());
        }
        // The terminal may hand out a new render state now.
        self.token.store(false, Ordering::Release);
    }
}

impl UpdatingRenderState {
    /// Second half of an update. Doesn't touch the terminal, so it can run on any thread while
    /// the terminal keeps changing.
    ///
    /// # Panics
    ///
    /// If libghostty-vt reports a failure. Its documentation names only a NULL handle (impossible
    /// here), but the phase does deferred work on the render state's own memory, so running out
    /// of memory is conceivable; like any Rust allocation failure, that's a panic.
    pub fn end_update(self) -> RenderState {
        let state = self.0;
        // SAFETY: the handle is live and owned by `state`; this phase "exclusively reads and
        // writes memory owned by the render state" (render.h), so the terminal isn't involved.
        let code = unsafe { sys::ghostty_render_state_end_update(state.raw.as_ptr()) };
        if let Err(err) = Error::check(code) {
            panic!("libghostty-vt rejected end of render state update: {err}");
        }
        state
    }
}

/// The rows of a render state. A lending iterator: each [`Row`] must be dropped before the next.
/// [`next`](Self::next) and [`next_dirty`](Self::next_dirty) share one position.
///
/// Two rows can't be held at once (they share one libghostty-vt iterator). This doesn't compile:
///
/// ```compile_fail,E0499
/// # let mut terminal = conch_vt::Terminal::new(20, 3).unwrap();
/// # let state = terminal.take_render_state().unwrap();
/// let mut state = state.update(&mut terminal).unwrap();
/// let mut rows = state.rows();
/// let first = rows.next();
/// let second = rows.next(); // `rows` is still borrowed by `first`
/// drop(first);
/// ```
#[derive(Debug)]
pub struct Rows<'a> {
    iter: NonNull<sys::GhosttyRenderStateRowIteratorImpl>,
    cells: NonNull<sys::GhosttyRenderStateRowCellsImpl>,
    _state: PhantomData<&'a mut RenderState>,
}

impl Rows<'_> {
    /// The next row, top to bottom.
    #[allow(
        clippy::should_implement_trait,
        reason = "a lending iterator: each item borrows the iterator, which `Iterator` can't express"
    )]
    pub fn next(&mut self) -> Option<Row<'_>> {
        // SAFETY: the iterator was filled by `RenderState::rows` and the render state is borrowed
        // mutably for this `Rows`' lifetime, so it hasn't been updated since.
        let moved = unsafe { sys::ghostty_render_state_row_iterator_next(self.iter.as_ptr()) };
        moved.then(|| self.row())
    }

    /// The next row that needs redrawing: none if nothing changed, only changed rows after a
    /// partial update, every row after a full one.
    pub fn next_dirty(&mut self) -> Option<Row<'_>> {
        let mut y: u16 = 0;
        // SAFETY: as in `next`; `y` is a valid out location for the row index.
        let moved = unsafe {
            sys::ghostty_render_state_row_iterator_next_dirty(self.iter.as_ptr(), &raw mut y)
        };
        moved.then(|| self.row())
    }

    fn row(&mut self) -> Row<'_> {
        Row {
            rows: self.iter,
            cells: self.cells,
            _rows: PhantomData,
        }
    }
}

/// One row of a render state.
#[derive(Debug)]
pub struct Row<'a> {
    rows: NonNull<sys::GhosttyRenderStateRowIteratorImpl>,
    cells: NonNull<sys::GhosttyRenderStateRowCellsImpl>,
    _rows: PhantomData<&'a mut ()>,
}

impl Row<'_> {
    /// Row position from the top of the viewport.
    pub fn y(&self) -> u16 {
        let mut y: i32 = 0;
        // SAFETY: VIEWPORT_Y is documented with output type `int32_t`.
        unsafe {
            self.get(
                sys::GHOSTTY_RENDER_STATE_ROW_DATA_VIEWPORT_Y,
                (&raw mut y).cast(),
            );
        }
        // Without overscan (not used) rows are always 0..rows.
        debug_assert!(y >= 0, "negative viewport row {y} without overscan");
        u16::try_from(y).unwrap_or(0)
    }

    /// Whether this row changed since the render state was last marked clean.
    pub fn dirty(&self) -> bool {
        let mut dirty = false;
        // SAFETY: DIRTY is documented with output type `bool`.
        unsafe {
            self.get(
                sys::GHOSTTY_RENDER_STATE_ROW_DATA_DIRTY,
                (&raw mut dirty).cast(),
            );
        }
        dirty
    }

    /// The cells of this row, left to right.
    pub fn cells(&mut self) -> Cells<'_> {
        let mut handle = self.cells.as_ptr();
        // SAFETY: CELLS is documented with output type `GhosttyRenderStateRowCells`: the library
        // fills the pre-allocated cells iterator `handle` points at, for the current row.
        unsafe {
            self.get(
                sys::GHOSTTY_RENDER_STATE_ROW_DATA_CELLS,
                (&raw mut handle).cast(),
            );
        }
        Cells {
            cells: self.cells,
            _row: PhantomData,
        }
    }

    /// # Safety
    ///
    /// `out` must point to a live value of the output type documented for `key`.
    unsafe fn get(&self, key: sys::GhosttyRenderStateRowData, out: *mut c_void) {
        // SAFETY: the caller guarantees `out`; the iterator is positioned on this row and the
        // render state can't be updated while this `Row` borrows it.
        let code = unsafe { sys::ghostty_render_state_row_get(self.rows.as_ptr(), key, out) };
        if let Err(err) = Error::check(code) {
            panic!("libghostty-vt rejected row query {key}: {err}");
        }
    }
}

/// The cells of a row. A lending iterator: each [`Cell`] must be dropped before the next.
///
/// Read a row's [`y`](Row::y) and [`dirty`](Row::dirty) before calling [`Row::cells`]: the cells
/// borrow the row. Two cells can't be held at once. This doesn't compile:
///
/// ```compile_fail,E0499
/// # let mut terminal = conch_vt::Terminal::new(20, 3).unwrap();
/// # let state = terminal.take_render_state().unwrap();
/// let mut state = state.update(&mut terminal).unwrap();
/// let mut rows = state.rows();
/// let mut row = rows.next().unwrap();
/// let mut cells = row.cells();
/// let first = cells.next();
/// let second = cells.next(); // `cells` is still borrowed by `first`
/// drop(first);
/// ```
#[derive(Debug)]
pub struct Cells<'a> {
    cells: NonNull<sys::GhosttyRenderStateRowCellsImpl>,
    _row: PhantomData<&'a mut ()>,
}

impl Cells<'_> {
    /// The next cell, left to right.
    #[allow(
        clippy::should_implement_trait,
        reason = "a lending iterator: each item borrows the iterator, which `Iterator` can't express"
    )]
    pub fn next(&mut self) -> Option<Cell<'_>> {
        // SAFETY: the cells iterator was filled by `Row::cells` for a row of a render state that
        // can't be updated while borrowed.
        let moved = unsafe { sys::ghostty_render_state_row_cells_next(self.cells.as_ptr()) };
        moved.then_some(Cell {
            cells: self.cells,
            _cells: PhantomData,
        })
    }
}

/// One cell of a row.
#[derive(Debug)]
pub struct Cell<'a> {
    cells: NonNull<sys::GhosttyRenderStateRowCellsImpl>,
    _cells: PhantomData<&'a mut ()>,
}

impl Cell<'_> {
    /// Replaces `out` with the cell's codepoints: the base character first, then any combining
    /// marks or joined characters. Empty for a cell without text. Reuse `out` across cells to
    /// avoid allocating.
    ///
    /// At most [`MAX_CELL_CODEPOINTS`] are returned (libghostty-vt itself keeps far fewer).
    ///
    /// # Panics
    ///
    /// Only if libghostty-vt breaks its documented contract (a library bug).
    pub fn codepoints(&self, out: &mut Vec<u32>) {
        out.clear();
        // Start small (most cells have one codepoint); retry once if the cell needs more.
        let mut cap = INITIAL_CELL_CODEPOINTS;
        let mut reported = 0;
        for attempt in 0..2 {
            out.resize(cap, 0);
            let mut buf = sys::GhosttyCodepointBuffer {
                ptr: out.as_mut_ptr(),
                cap,
                len: 0,
            };
            // SAFETY: GRAPHEMES_BUF is documented with output type `GhosttyCodepointBuffer`;
            // `buf.ptr` is valid for `buf.cap` writes (the `Vec` has exactly that length) and
            // outlives the call. The library writes at most `cap` codepoints and reports the total.
            let code = unsafe {
                sys::ghostty_render_state_row_cells_get(
                    self.cells.as_ptr(),
                    sys::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_BUF,
                    (&raw mut buf).cast(),
                )
            };
            reported = buf.len;
            match Error::check(code) {
                // First attempt too small: retry once with room for all of them (capped).
                Err(Error::OutOfSpace)
                    if attempt == 0 && reported > cap && cap < MAX_CELL_CODEPOINTS =>
                {
                    cap = reported.min(MAX_CELL_CODEPOINTS);
                }
                // Done. (Still out of space means over the cap: the first `cap` were written,
                // keep those.)
                Ok(()) | Err(Error::OutOfSpace) => break,
                Err(err) => panic!("libghostty-vt rejected grapheme query: {err}"),
            }
        }
        // Never keep more than the library reported, nor more than was written.
        out.truncate(reported.min(cap));
    }

    /// How this cell relates to wide characters. Unknown kinds are reported as `Narrow`.
    ///
    /// # Panics
    ///
    /// Only if libghostty-vt breaks its documented contract (a library bug).
    pub fn width(&self) -> CellWidth {
        let mut raw: sys::GhosttyCell = 0;
        // SAFETY: RAW is documented with output type `GhosttyCell` (`u64`).
        unsafe {
            self.get(
                sys::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW,
                (&raw mut raw).cast(),
            );
        }
        let mut wide: sys::GhosttyCellWide = sys::GHOSTTY_CELL_WIDE_NARROW;
        // SAFETY: `ghostty_cell_get` reads a plain cell value; WIDE is documented with output type
        // `GhosttyCellWide`, and `wide` is a live, aligned value of that type.
        let code = unsafe {
            sys::ghostty_cell_get(raw, sys::GHOSTTY_CELL_DATA_WIDE, (&raw mut wide).cast())
        };
        if let Err(err) = Error::check(code) {
            panic!("libghostty-vt rejected cell width query: {err}");
        }
        match wide {
            sys::GHOSTTY_CELL_WIDE_WIDE => CellWidth::Wide,
            sys::GHOSTTY_CELL_WIDE_SPACER_TAIL => CellWidth::SpacerTail,
            sys::GHOSTTY_CELL_WIDE_SPACER_HEAD => CellWidth::SpacerHead,
            _ => CellWidth::Narrow,
        }
    }

    /// The cell's text attributes.
    pub fn style(&self) -> Style {
        // SAFETY: an all-zero `GhosttyStyle` is valid (plain integers and a union of integers).
        let mut style: sys::GhosttyStyle = unsafe { std::mem::zeroed() };
        // SAFETY: STYLE is documented with output type `GhosttyStyle`.
        unsafe {
            self.get(
                sys::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE,
                (&raw mut style).cast(),
            );
        }
        Style { flags: style.flags }
    }

    /// The cell's own foreground colour, or `None` to use the default foreground.
    pub fn fg(&self) -> Option<Rgb> {
        self.color(sys::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR)
    }

    /// The cell's own background colour, or `None` to use the default background.
    pub fn bg(&self) -> Option<Rgb> {
        self.color(sys::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR)
    }

    /// Whether the cell is inside the current selection.
    pub fn selected(&self) -> bool {
        let mut selected = false;
        // SAFETY: SELECTED is documented with output type `bool`.
        unsafe {
            self.get(
                sys::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_SELECTED,
                (&raw mut selected).cast(),
            );
        }
        selected
    }

    fn color(&self, key: sys::GhosttyRenderStateRowCellsData) -> Option<Rgb> {
        let mut rgb = zeroed_rgb();
        // SAFETY: FG_COLOR / BG_COLOR are documented with output type `GhosttyColorRgb`, and
        // `rgb` is a live, aligned value of that type.
        let code = unsafe {
            sys::ghostty_render_state_row_cells_get(self.cells.as_ptr(), key, (&raw mut rgb).cast())
        };
        match Error::check(code) {
            Ok(()) => Some(rgb.into()),
            // Documented: the cell has no colour of its own.
            Err(Error::NoValue) => None,
            Err(err) => panic!("libghostty-vt rejected cell colour query {key}: {err}"),
        }
    }

    /// # Safety
    ///
    /// `out` must point to a live value of the output type documented for `key`.
    unsafe fn get(&self, key: sys::GhosttyRenderStateRowCellsData, out: *mut c_void) {
        // SAFETY: the caller guarantees `out`; the cells iterator is positioned on this cell of a
        // render state that can't be updated while borrowed.
        let code =
            unsafe { sys::ghostty_render_state_row_cells_get(self.cells.as_ptr(), key, out) };
        if let Err(err) = Error::check(code) {
            panic!("libghostty-vt rejected cell query {key}: {err}");
        }
    }
}

fn zeroed_rgb() -> sys::GhosttyColorRgb {
    sys::GhosttyColorRgb { r: 0, g: 0, b: 0 }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use insta::assert_snapshot;

    use super::*;

    /// A terminal plus its render state, updated after writing `input`.
    fn updated(cols: u16, rows: u16, input: &[u8]) -> (Terminal, RenderState) {
        let mut terminal = Terminal::new(cols, rows).expect("terminal");
        terminal.write(input);
        let state = terminal.take_render_state().expect("first render state");
        let state = state.update(&mut terminal).expect("update");
        (terminal, state)
    }

    fn text(cell: &Cell<'_>, buf: &mut Vec<u32>) -> String {
        cell.codepoints(buf);
        buf.iter().filter_map(|&cp| char::from_u32(cp)).collect()
    }

    /// Visible text, one line per row, trailing spaces trimmed, trailing empty rows dropped.
    fn screen(state: &mut RenderState) -> Vec<String> {
        let mut buf = Vec::new();
        let mut lines = Vec::new();
        let mut rows = state.rows();
        while let Some(mut row) = rows.next() {
            let mut line = String::new();
            let mut cells = row.cells();
            while let Some(cell) = cells.next() {
                let t = text(&cell, &mut buf);
                line.push_str(if t.is_empty() { " " } else { &t });
            }
            lines.push(line.trim_end().to_owned());
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    fn dirty_rows(state: &mut RenderState) -> Vec<u16> {
        let mut rows = state.rows();
        let mut ys = Vec::new();
        while let Some(row) = rows.next_dirty() {
            ys.push(row.y());
        }
        ys
    }

    /// Every cell that isn't plain: text, width, style, colours. For snapshots.
    fn dump(state: &mut RenderState) -> String {
        let mut out = String::new();
        let mut buf = Vec::new();
        let mut rows = state.rows();
        while let Some(mut row) = rows.next() {
            let y = row.y();
            let mut x = 0;
            let mut cells = row.cells();
            while let Some(cell) = cells.next() {
                let t = text(&cell, &mut buf);
                let (style, width) = (cell.style(), cell.width());
                let mut attrs = String::new();
                if let Some(c) = cell.fg() {
                    let _ = write!(attrs, " fg=#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
                }
                if let Some(c) = cell.bg() {
                    let _ = write!(attrs, " bg=#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
                }
                for (on, name) in [
                    (style.bold(), "bold"),
                    (style.italic(), "italic"),
                    (style.faint(), "faint"),
                    (style.blink(), "blink"),
                    (style.inverse(), "inverse"),
                    (style.invisible(), "invisible"),
                    (style.strikethrough(), "strike"),
                    (style.overline(), "overline"),
                ] {
                    if on {
                        let _ = write!(attrs, " {name}");
                    }
                }
                if style.underline() != Underline::None {
                    let _ = write!(attrs, " underline={:?}", style.underline());
                }
                if width != CellWidth::Narrow {
                    let _ = write!(attrs, " {width:?}");
                }
                if !attrs.is_empty() || (!t.is_empty() && t.chars().count() > 1) {
                    let cps: Vec<String> = buf.iter().map(|cp| format!("U+{cp:04X}")).collect();
                    let _ = writeln!(out, "({x},{y}) {t:?} [{}]{attrs}", cps.join(" "));
                }
                x += 1;
            }
        }
        out
    }

    #[test]
    fn only_one_render_state_per_terminal() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let first = terminal.take_render_state();
        assert!(first.is_some());
        assert!(
            terminal.take_render_state().is_none(),
            "second while the first exists"
        );
    }

    #[test]
    fn first_update_is_full_and_reads_back_text() {
        let (_t, mut state) = updated(20, 4, b"hello\r\nworld");
        assert_eq!(state.dirty(), Dirty::Full);
        assert_eq!(state.size(), GridSize { cols: 20, rows: 4 });
        assert_eq!(screen(&mut state), ["hello", "world"]);
    }

    #[test]
    fn partial_update_marks_written_row_and_old_cursor_row() {
        let (mut terminal, mut state) = updated(20, 6, b"");
        state.mark_clean();
        terminal.write(b"\x1b[3;1Hrow three");
        let mut state = state.update(&mut terminal).expect("update");
        assert_eq!(state.dirty(), Dirty::Partial);
        // Row 2 was written; row 0 is where the cursor was before (it must be erased).
        assert_eq!(dirty_rows(&mut state), [0, 2]);
    }

    #[test]
    fn no_change_is_clean() {
        let (mut terminal, mut state) = updated(20, 4, b"text");
        state.mark_clean();
        let mut state = state.update(&mut terminal).expect("update");
        assert_eq!(state.dirty(), Dirty::Clean);
        assert_eq!(dirty_rows(&mut state), [] as [u16; 0]);
    }

    #[test]
    fn dirty_rows_accumulate_until_marked_clean() {
        let (mut terminal, mut state) = updated(20, 6, b"");
        state.mark_clean();
        terminal.write(b"\x1b[2;1Htwo");
        let state = state.update(&mut terminal).expect("update"); // not marked clean
        terminal.write(b"\x1b[5;1Hfive");
        let mut state = state.update(&mut terminal).expect("update");
        assert_eq!(dirty_rows(&mut state), [0, 1, 4]);
    }

    #[test]
    fn resize_makes_the_next_update_full() {
        let (mut terminal, mut state) = updated(20, 4, b"text");
        state.mark_clean();
        terminal
            .resize(GridSize { cols: 30, rows: 5 }, 8, 16)
            .expect("resize");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.dirty(), Dirty::Full);
        assert_eq!(state.size(), GridSize { cols: 30, rows: 5 });
    }

    #[test]
    fn colours() {
        let (_t, mut state) = updated(
            40,
            3,
            b"\x1b[31mred\x1b[0m \x1b[38;5;208m256\x1b[0m \x1b[38;2;1;2;3mrgb\x1b[0m \x1b[44mbg\x1b[0m",
        );
        assert_snapshot!(dump(&mut state));
    }

    #[test]
    fn styles() {
        let (_t, mut state) = updated(
            40,
            3,
            b"\x1b[1mB\x1b[0m\x1b[3mI\x1b[0m\x1b[2mF\x1b[0m\x1b[7mV\x1b[0m\x1b[9mS\x1b[0m\x1b[4mU\x1b[0m\x1b[4:2mD\x1b[0m\x1b[4:3mC\x1b[0m\x1b[4:4mO\x1b[0m\x1b[4:5mA\x1b[0m\x1b[8mH\x1b[0m",
        );
        assert_snapshot!(dump(&mut state));
    }

    #[test]
    fn wide_characters_and_graphemes() {
        let (_t, mut state) = updated(20, 3, "世界 👩‍💻 e\u{301}".as_bytes());
        assert_snapshot!(dump(&mut state));
    }

    #[test]
    fn cursor_position_visibility_and_style() {
        let (mut terminal, state) = updated(20, 4, b"abc");
        let cursor = state.cursor();
        assert!(cursor.visible);
        assert_eq!(
            cursor.position,
            Some(CursorCell {
                x: 3,
                y: 0,
                wide_tail: false
            })
        );

        // Hide it, and switch to a blinking bar (DECSCUSR 5).
        terminal.write(b"\x1b[?25l\x1b[5 q");
        let state = state.update(&mut terminal).expect("update");
        let cursor = state.cursor();
        assert!(!cursor.visible);
        assert_eq!(cursor.style, CursorStyle::Bar);
        assert!(cursor.blinking);

        // Steady block (DECSCUSR 2).
        terminal.write(b"\x1b[?25h\x1b[2 q");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.cursor().style, CursorStyle::Block);
        assert!(!state.cursor().blinking);
    }

    #[test]
    fn the_default_cursor_applies_until_a_program_picks_one() {
        let mut terminal = Terminal::new(20, 4).expect("terminal");
        terminal.set_default_cursor(CursorStyle::Underline, true);
        let state = terminal.take_render_state().expect("first render state");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.cursor().style, CursorStyle::Underline);
        assert!(state.cursor().blinking);
        // A program's choice (steady bar) wins; resetting it (CSI 0 q) returns to the default.
        terminal.write(b"\x1b[6 q");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.cursor().style, CursorStyle::Bar);
        terminal.write(b"\x1b[0 q");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.cursor().style, CursorStyle::Underline);
        assert!(state.cursor().blinking);
    }

    #[test]
    fn theme_colours_apply_and_reset() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        let state = terminal.take_render_state().expect("first render state");
        let state = state.update(&mut terminal).expect("update");
        let built_in = state.colors();

        let mut palette = [None; 256];
        palette[1] = Some(Rgb { r: 200, g: 0, b: 0 });
        let colors = crate::TerminalColors {
            background: Some(Rgb { r: 1, g: 2, b: 3 }),
            foreground: Some(Rgb { r: 4, g: 5, b: 6 }),
            cursor: Some(Rgb { r: 7, g: 8, b: 9 }),
            palette,
        };
        terminal.set_colors(&colors);
        terminal.write(b"\x1b[31mA\x1b[0m\x1b[32mB");
        let mut state = state.update(&mut terminal).expect("update");
        assert_eq!(state.colors().background, Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(state.colors().foreground, Rgb { r: 4, g: 5, b: 6 });
        assert_eq!(state.colors().cursor, Some(Rgb { r: 7, g: 8, b: 9 }));
        let cells = dump(&mut state);
        assert!(
            cells.contains("fg=#c80000"),
            "palette 1 from the theme: {cells}"
        );

        // Back to libghostty's own colours.
        terminal.set_colors(&crate::TerminalColors::default());
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.colors(), built_in);
    }

    #[test]
    fn programs_can_still_change_theme_colours_and_reset_to_them() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        let theme = crate::TerminalColors {
            background: Some(Rgb { r: 1, g: 2, b: 3 }),
            ..crate::TerminalColors::default()
        };
        terminal.set_colors(&theme);
        let state = terminal.take_render_state().expect("first render state");
        // A program's own background (OSC 11) wins, and survives a theme reload…
        terminal.write(b"\x1b]11;rgb:aa/bb/cc\x1b\\");
        terminal.set_colors(&theme);
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(
            state.colors().background,
            Rgb {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc
            }
        );
        // …until it resets it (OSC 111): back to the theme's.
        terminal.write(b"\x1b]111\x1b\\");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.colors().background, Rgb { r: 1, g: 2, b: 3 });
    }

    #[test]
    fn osc_11_changes_the_default_background() {
        let (_t, state) = updated(20, 3, b"\x1b]11;rgb:12/34/56\x1b\\");
        assert_eq!(
            state.colors().background,
            Rgb {
                r: 0x12,
                g: 0x34,
                b: 0x56
            }
        );
    }

    #[test]
    fn default_colours_without_overrides_are_white_on_black() {
        let (_t, state) = updated(20, 3, b"");
        let colors = state.colors();
        assert_eq!(colors.background, Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            colors.foreground,
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(colors.cursor, None);
    }

    #[test]
    fn osc_12_sets_an_explicit_cursor_colour() {
        let (_t, state) = updated(20, 3, b"\x1b]12;#ff8800\x07");
        assert_eq!(
            state.colors().cursor,
            Some(Rgb {
                r: 0xff,
                g: 0x88,
                b: 0x00
            })
        );
    }

    // Shows the hand-off works; it can only catch unsound sharing when run under ThreadSanitizer.
    #[test]
    fn end_update_and_reading_can_happen_on_another_thread() {
        let mut terminal = Terminal::new(40, 8).expect("terminal");
        terminal.write(b"before");
        let state = terminal.take_render_state().expect("render state");
        let updating = state.begin_update(&mut terminal).expect("begin");
        // The second half and all reading happen elsewhere while the terminal keeps changing.
        let reader = std::thread::spawn(move || {
            let mut state = updating.end_update();
            screen(&mut state)
        });
        for _ in 0..200 {
            terminal.write(b"\r\nafter after after");
        }
        let lines = reader.join().expect("reader thread");
        assert_eq!(lines, ["before"]);
    }

    #[test]
    fn updating_from_another_terminal_is_an_error_that_returns_the_state() {
        let mut first = Terminal::new(10, 3).expect("terminal");
        let mut second = Terminal::new(10, 3).expect("terminal");
        let state = first.take_render_state().expect("render state");
        let err = state.begin_update(&mut second).expect_err("wrong terminal");
        assert_eq!(err.error(), Error::InvalidValue);
        // The state isn't lost: it still works with its own terminal.
        let state = err.into_state();
        assert!(state.is_from(&first) && !state.is_from(&second));
        let state = state.update(&mut first).expect("own terminal");
        assert_eq!(state.dirty(), Dirty::Full);
    }

    #[test]
    fn update_error_is_a_std_error() {
        fn assert_error<E: std::error::Error>() {}
        assert_error::<UpdateError>();
    }

    #[test]
    fn a_dropped_render_state_can_be_taken_again() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        let state = terminal.take_render_state().expect("first");
        assert!(terminal.take_render_state().is_none());
        drop(state);
        let state = terminal.take_render_state().expect("again after drop");
        assert_eq!(
            state.update(&mut terminal).expect("update").dirty(),
            Dirty::Full
        );
    }

    #[test]
    fn render_state_outlives_its_terminal() {
        // The render state is a self-contained copy: reading it doesn't need the terminal.
        let (terminal, mut state) = updated(20, 3, b"\x1b[1;31mstill here\x1b[0m");
        drop(terminal);
        assert_eq!(screen(&mut state), ["still here"]);
        assert_snapshot!(dump(&mut state));
    }

    #[test]
    fn row_dirty_flags_match_next_dirty() {
        let (mut terminal, mut state) = updated(20, 4, b"");
        state.mark_clean();
        terminal.write(b"\x1b[3;1Hx");
        let mut state = state.update(&mut terminal).expect("update");
        let mut flags = Vec::new();
        let mut rows = state.rows();
        while let Some(row) = rows.next() {
            flags.push(row.dirty());
        }
        assert_eq!(flags, [true, false, true, false]);
    }

    #[test]
    fn alternate_screen_switch_is_full() {
        let (mut terminal, mut state) = updated(20, 4, b"main");
        state.mark_clean();
        terminal.write(b"\x1b[?1049h");
        let mut state = state.update(&mut terminal).expect("update");
        assert_eq!(state.dirty(), Dirty::Full);
        assert_eq!(screen(&mut state), [] as [String; 0]);
    }

    #[test]
    fn cursor_on_the_tail_of_a_wide_character() {
        // "世" fills columns 0-1; CHA 2 puts the cursor on column 1 (1-based 2): the tail.
        let (_t, state) = updated(20, 3, "世\x1b[2G".as_bytes());
        assert_eq!(
            state.cursor().position,
            Some(CursorCell {
                x: 1,
                y: 0,
                wide_tail: true
            })
        );
    }

    #[test]
    fn osc_10_sets_and_osc_110_resets_the_foreground() {
        let (mut terminal, state) = updated(20, 3, b"\x1b]10;#102030\x07");
        assert_eq!(
            state.colors().foreground,
            Rgb {
                r: 0x10,
                g: 0x20,
                b: 0x30
            }
        );
        terminal.write(b"\x1b]110\x07");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(
            state.colors().foreground,
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
    }

    #[test]
    fn configured_default_background_is_reported() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        let default = sys::GhosttyColorRgb { r: 1, g: 2, b: 3 };
        // SAFETY: COLOR_BACKGROUND takes a `GhosttyColorRgb*`, copied during the call.
        let code = unsafe {
            sys::ghostty_terminal_set(
                terminal.raw(),
                sys::GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND,
                (&raw const default).cast(),
            )
        };
        assert_eq!(code, sys::GHOSTTY_SUCCESS);
        let state = terminal.take_render_state().expect("render state");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(state.colors().background, Rgb { r: 1, g: 2, b: 3 });
    }

    #[test]
    fn long_grapheme_is_read_completely() {
        // Far more combining marks than the initial buffer: forces the retry path.
        let mut input = String::from("e");
        input.extend(std::iter::repeat_n('\u{301}', 40));
        let (_t, mut state) = updated(10, 2, input.as_bytes());
        let mut rows = state.rows();
        let mut row = rows.next().expect("row");
        let mut cells = row.cells();
        let cell = cells.next().expect("cell");
        let mut buf = Vec::new();
        cell.codepoints(&mut buf);
        assert_eq!(buf.len(), 41);
        assert_eq!(buf[0], u32::from('e'));
    }

    #[test]
    fn render_state_and_updating_state_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<RenderState>();
        assert_send::<UpdatingRenderState>();
    }
}
