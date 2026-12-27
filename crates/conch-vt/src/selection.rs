//! Selecting text with the mouse (drag, double-click for a word, triple-click for a line) and
//! reading the selection out, with libghostty-vt's selection gestures and formatter.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};

use conch_vt_sys as sys;

use crate::{Error, MouseGeometry, Terminal};

/// Clicks closer together than this count as a double or triple click (macOS's default).
const REPEAT_INTERVAL_NS: u64 = 500_000_000;

/// libghostty-vt's selection gesture and its reusable events. Owned by the [`Terminal`] it's
/// used with, which frees it (the gesture holds tracked references into the terminal).
pub(crate) struct Selector {
    gesture: NonNull<sys::GhosttySelectionGestureImpl>,
    press: NonNull<sys::GhosttySelectionGestureEventImpl>,
    drag: NonNull<sys::GhosttySelectionGestureEventImpl>,
    release: NonNull<sys::GhosttySelectionGestureEventImpl>,
}

// SAFETY: the handles are owned exclusively by this value (inside its `Terminal`), used only
// through `&mut`, and libghostty-vt keeps no thread-local state; it moves between threads only
// together with its terminal. Not `Sync`.
unsafe impl Send for Selector {}

impl Selector {
    /// A selector with no gesture in progress.
    ///
    /// # Panics
    ///
    /// If libghostty-vt can't allocate (out of memory).
    fn new() -> Self {
        let mut gesture: sys::GhosttySelectionGesture = ptr::null_mut();
        // SAFETY: a NULL allocator selects the default one; `gesture` is a valid out location.
        let code = unsafe { sys::ghostty_selection_gesture_new(ptr::null(), &raw mut gesture) };
        Error::check(code).expect("libghostty-vt couldn't create a selection gesture");
        let gesture = NonNull::new(gesture).expect("selection gesture handle");
        Self {
            gesture,
            press: event(sys::GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_PRESS),
            drag: event(sys::GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_DRAG),
            release: event(sys::GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_RELEASE),
        }
    }

    /// The left button went down at (`x`, `y`) pixels from the view's top-left, at `time_ns`
    /// (any monotonic clock; it tells double and triple clicks apart). A single click clears
    /// the selection; a double click selects the word under it, a triple click the line.
    fn press(
        &mut self,
        terminal: &mut Terminal,
        geometry: MouseGeometry,
        x: f32,
        y: f32,
        time_ns: u64,
    ) {
        let Some(cell) = cell_ref(terminal, geometry, x, y) else {
            return;
        };
        let position = sys::GhosttySurfacePosition {
            x: f64::from(x),
            y: f64::from(y),
        };
        let interval = REPEAT_INTERVAL_NS;
        // A click counts as a repeat within a cell's width of the last one.
        let distance = f64::from(geometry.cell_width.max(1));
        let event = self.press.as_ptr();
        set(event, sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REF, &cell);
        set(
            event,
            sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_POSITION,
            &position,
        );
        set(
            event,
            sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_TIME_NS,
            &time_ns,
        );
        set(
            event,
            sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REPEAT_INTERVAL_NS,
            &interval,
        );
        set(
            event,
            sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REPEAT_DISTANCE,
            &distance,
        );
        match self.apply(terminal, event) {
            Some(selection) => terminal.set_selection(Some(&selection)),
            None => terminal.set_selection(None),
        }
    }

    /// The pointer moved to (`x`, `y`) with the left button held: the selection follows it.
    fn drag(&mut self, terminal: &mut Terminal, geometry: MouseGeometry, x: f32, y: f32) {
        let Some(cell) = cell_ref(terminal, geometry, x, y) else {
            return;
        };
        let position = sys::GhosttySurfacePosition {
            x: f64::from(x),
            y: f64::from(y),
        };
        let grid = sys::GhosttySelectionGestureGeometry {
            columns: u32::from(terminal.size().cols).max(1),
            cell_width: geometry.cell_width.max(1),
            padding_left: geometry.padding,
            screen_height: geometry.height.max(1),
        };
        let event = self.drag.as_ptr();
        set(event, sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REF, &cell);
        set(
            event,
            sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_POSITION,
            &position,
        );
        set(
            event,
            sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_GEOMETRY,
            &grid,
        );
        if let Some(selection) = self.apply(terminal, event) {
            terminal.set_selection(Some(&selection));
        }
    }

    /// The left button came up at (`x`, `y`). The selection stays.
    fn release(&mut self, terminal: &mut Terminal, geometry: MouseGeometry, x: f32, y: f32) {
        let event = self.release.as_ptr();
        match cell_ref(terminal, geometry, x, y) {
            Some(cell) => set(event, sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REF, &cell),
            None => clear(event, sys::GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REF),
        }
        let _ = self.apply(terminal, event);
    }

    /// Forgets a gesture in progress (the button's release won't arrive).
    fn reset(&mut self, terminal: sys::GhosttyTerminal) {
        // SAFETY: the gesture handle is live; `terminal` is the live terminal it was used with.
        unsafe { sys::ghostty_selection_gesture_reset(self.gesture.as_ptr(), terminal) }
    }

    /// Frees the gesture and its events. `terminal` is the live terminal it was used with.
    pub(crate) fn free(self, terminal: sys::GhosttyTerminal) {
        // SAFETY: each handle came from a successful `_new` and is freed only here (this
        // consumes the selector); the terminal is still alive, as the gesture requires.
        unsafe {
            sys::ghostty_selection_gesture_event_free(self.press.as_ptr());
            sys::ghostty_selection_gesture_event_free(self.drag.as_ptr());
            sys::ghostty_selection_gesture_event_free(self.release.as_ptr());
            sys::ghostty_selection_gesture_free(self.gesture.as_ptr(), terminal);
        }
    }

    /// Applies an event; the selection it produces, if any.
    fn apply(
        &mut self,
        terminal: &mut Terminal,
        event: sys::GhosttySelectionGestureEvent,
    ) -> Option<sys::GhosttySelection> {
        let mut selection = MaybeUninit::<sys::GhosttySelection>::zeroed();
        // SAFETY: the gesture and event handles are live; `terminal.raw()` is a live terminal
        // borrowed mutably, so nothing else uses it during the call; `selection` is a valid out
        // location (all-zero bytes are a valid `GhosttySelection`: null node pointers, false).
        let code = unsafe {
            sys::ghostty_selection_gesture_event(
                self.gesture.as_ptr(),
                terminal.raw(),
                event,
                selection.as_mut_ptr(),
            )
        };
        // NO_VALUE: this event doesn't produce a selection (a release, a single click).
        Error::check(code).ok()?;
        // SAFETY: on success the library wrote the selection.
        Some(unsafe { selection.assume_init() })
    }
}

fn event(
    kind: sys::GhosttySelectionGestureEventType,
) -> NonNull<sys::GhosttySelectionGestureEventImpl> {
    let mut handle: sys::GhosttySelectionGestureEvent = ptr::null_mut();
    // SAFETY: a NULL allocator selects the default one; `handle` is a valid out location; `kind`
    // is one of the documented event types.
    let code =
        unsafe { sys::ghostty_selection_gesture_event_new(ptr::null(), &raw mut handle, kind) };
    Error::check(code).expect("libghostty-vt couldn't create a selection gesture event");
    NonNull::new(handle).expect("selection gesture event handle")
}

/// Sets an event option. `T` must be the type the option documents (selection.h).
fn set<T>(
    event: sys::GhosttySelectionGestureEvent,
    option: sys::GhosttySelectionGestureEventOption,
    value: &T,
) {
    // SAFETY: `event` is a live handle; `value` points to a live `T` for the call, and every
    // caller passes the documented type for `option`. The library copies what it keeps.
    let code = unsafe {
        sys::ghostty_selection_gesture_event_set(
            event,
            option,
            ptr::from_ref(value).cast::<c_void>(),
        )
    };
    debug_assert!(
        Error::check(code).is_ok(),
        "selection option {option} rejected"
    );
}

/// Clears an event option.
fn clear(
    event: sys::GhosttySelectionGestureEvent,
    option: sys::GhosttySelectionGestureEventOption,
) {
    // SAFETY: `event` is a live handle; NULL clears the option (selection.h).
    let code = unsafe { sys::ghostty_selection_gesture_event_set(event, option, ptr::null()) };
    debug_assert!(
        Error::check(code).is_ok(),
        "selection option {option} not cleared"
    );
}

/// The cell under (`x`, `y`) pixels, clamped to the grid (drags continue outside the view).
pub(crate) fn cell_ref(
    terminal: &Terminal,
    geometry: MouseGeometry,
    x: f32,
    y: f32,
) -> Option<sys::GhosttyGridRef> {
    let size = terminal.size();
    let cell = |pixel: f32, cell: u32, cells: u16| -> u32 {
        let offset = f64::from(pixel) - f64::from(geometry.padding);
        let index = (offset / f64::from(cell.max(1))).floor();
        let last = f64::from(cells.max(1) - 1);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0..cells, finite (NaN becomes 0 via max)"
        )]
        let index = index.max(0.0).min(last) as u32;
        index
    };
    let col = u16::try_from(cell(x, geometry.cell_width, size.cols)).ok()?;
    let row = cell(y, geometry.cell_height, size.rows);
    grid_ref(terminal, sys::GHOSTTY_POINT_TAG_VIEWPORT, col, row)
}

/// The cell at (`col`, `row`) in the coordinates `tag` names (viewport or screen).
pub(crate) fn grid_ref(
    terminal: &Terminal,
    tag: sys::GhosttyPointTag,
    col: u16,
    row: u32,
) -> Option<sys::GhosttyGridRef> {
    let point = sys::GhosttyPoint {
        tag,
        value: sys::GhosttyPointValue {
            coordinate: sys::GhosttyPointCoordinate { x: col, y: row },
        },
    };
    let mut out = MaybeUninit::<sys::GhosttyGridRef>::zeroed();
    // SAFETY: `terminal.raw()` is live; `point` is passed by value as documented; `out` is a
    // valid out location.
    let code = unsafe { sys::ghostty_terminal_grid_ref(terminal.raw(), point, out.as_mut_ptr()) };
    Error::check(code).ok()?;
    // SAFETY: on success the library wrote the reference.
    Some(unsafe { out.assume_init() })
}

impl Terminal {
    /// The left mouse button went down at (`x`, `y`) pixels from the view's top-left, at
    /// `time_ns` (any monotonic clock; it tells double and triple clicks apart). A single click
    /// clears the selection; a double click selects the word under it, a triple click the line.
    /// The selection is drawn by the renderer (cells report `selected`) and read with
    /// [`Terminal::selection_text`].
    pub fn select_press(&mut self, geometry: MouseGeometry, x: f32, y: f32, time_ns: u64) {
        let mut selector = self.selector.take().unwrap_or_else(Selector::new);
        selector.press(self, geometry, x, y, time_ns);
        self.selector = Some(selector);
    }

    /// The pointer moved to (`x`, `y`) with the left button held: the selection follows it.
    pub fn select_drag(&mut self, geometry: MouseGeometry, x: f32, y: f32) {
        let mut selector = self.selector.take().unwrap_or_else(Selector::new);
        selector.drag(self, geometry, x, y);
        self.selector = Some(selector);
    }

    /// The left button came up at (`x`, `y`). The selection stays.
    pub fn select_release(&mut self, geometry: MouseGeometry, x: f32, y: f32) {
        let mut selector = self.selector.take().unwrap_or_else(Selector::new);
        selector.release(self, geometry, x, y);
        self.selector = Some(selector);
    }

    /// Forgets a selection gesture in progress (its release won't arrive). The selection stays.
    pub fn select_reset(&mut self) {
        let terminal = self.raw();
        if let Some(selector) = self.selector.as_mut() {
            selector.reset(terminal);
        }
    }

    /// Sets (or with `None`, clears) the terminal's selection. The terminal keeps its own
    /// tracked copy, so it follows the text as the screen scrolls.
    pub(crate) fn set_selection(&mut self, selection: Option<&sys::GhosttySelection>) {
        let value = selection.map_or(ptr::null(), |s| ptr::from_ref(s).cast::<c_void>());
        // SAFETY: the handle is live and borrowed mutably; `value` is NULL (clear) or points to a
        // live `GhosttySelection` whose references were taken from this terminal since its last
        // change (terminal.h, GHOSTTY_TERMINAL_OPT_SELECTION).
        let code = unsafe {
            sys::ghostty_terminal_set(self.raw(), sys::GHOSTTY_TERMINAL_OPT_SELECTION, value)
        };
        debug_assert!(Error::check(code).is_ok(), "selection rejected");
    }

    /// Selects everything: the scrollback and the screen (Edit > Select All).
    pub fn select_all(&mut self) {
        let cols = self.size().cols;
        let Ok(rows) = u32::try_from(self.scrollbar().total) else {
            return;
        };
        if cols == 0 || rows == 0 {
            return;
        }
        let start = grid_ref(self, sys::GHOSTTY_POINT_TAG_SCREEN, 0, 0);
        let end = grid_ref(self, sys::GHOSTTY_POINT_TAG_SCREEN, cols - 1, rows - 1);
        if let (Some(start), Some(end)) = (start, end) {
            let selection = sys::GhosttySelection {
                start,
                end,
                rectangle: false,
            };
            self.set_selection(Some(&selection));
        }
    }

    /// Clears the selection.
    pub fn clear_selection(&mut self) {
        self.set_selection(None);
    }

    /// Whether anything is selected.
    pub fn has_selection(&self) -> bool {
        self.selection().is_some()
    }

    /// The terminal's selection, if there is one (a snapshot, valid until the terminal changes).
    pub(crate) fn selection(&self) -> Option<sys::GhosttySelection> {
        let mut selection = MaybeUninit::<sys::GhosttySelection>::zeroed();
        // SAFETY: the handle is live; DATA_SELECTION's output type is `GhosttySelection *`, and
        // `selection` is a valid location for one. NO_VALUE means there's no selection.
        let code = unsafe {
            sys::ghostty_terminal_get(
                self.raw(),
                sys::GHOSTTY_TERMINAL_DATA_SELECTION,
                selection.as_mut_ptr().cast(),
            )
        };
        Error::check(code).ok()?;
        // SAFETY: on success the library wrote it.
        Some(unsafe { selection.assume_init() })
    }
}

#[cfg(test)]
mod tests {
    use crate::{MouseGeometry, Terminal};

    /// 80 x 24 cells of 10 x 20 pixels, no padding.
    const GEOMETRY: MouseGeometry = MouseGeometry {
        width: 800,
        height: 480,
        cell_width: 10,
        cell_height: 20,
        padding: 0,
    };

    /// The middle of a cell, in pixels.
    fn at(col: u32, row: u32) -> (f32, f32) {
        #[allow(clippy::cast_precision_loss, reason = "small test values")]
        let point = ((col * 10 + 5) as f32, (row * 20 + 10) as f32);
        point
    }

    /// Near the right edge of a cell: a drag includes a cell once the pointer passes its middle
    /// (as in macOS text selection).
    fn end_of(col: u32, row: u32) -> (f32, f32) {
        #[allow(clippy::cast_precision_loss, reason = "small test values")]
        let point = ((col * 10 + 9) as f32, (row * 20 + 10) as f32);
        point
    }

    fn terminal() -> Terminal {
        let mut terminal = Terminal::new(80, 24).expect("terminal");
        terminal.write(b"hello world\r\nsecond line");
        terminal
    }

    #[test]
    fn select_all_takes_the_scrollback_and_the_screen() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        for n in 0..6 {
            terminal.write(format!("line {n}\r\n").as_bytes());
        }
        terminal.write(b"last");
        terminal.select_all();
        let text = terminal.selection_text().expect("text").expect("selected");
        assert!(
            text.starts_with("line 0\n") && text.trim_end().ends_with("last"),
            "{text:?}"
        );
    }

    #[test]
    fn nothing_is_selected_at_first() {
        assert_eq!(terminal().selection_text().expect("text"), None);
    }

    #[test]
    fn dragging_selects_the_cells_in_between() {
        let mut terminal = terminal();
        let (x, y) = at(0, 0);
        terminal.select_press(GEOMETRY, x, y, 0);
        let (x, y) = end_of(4, 0);
        terminal.select_drag(GEOMETRY, x, y);
        terminal.select_release(GEOMETRY, x, y);
        assert_eq!(
            terminal.selection_text().expect("text").as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn a_drag_across_rows_keeps_the_line_break() {
        let mut terminal = terminal();
        let (x, y) = at(6, 0);
        terminal.select_press(GEOMETRY, x, y, 0);
        let (x, y) = end_of(5, 1);
        terminal.select_drag(GEOMETRY, x, y);
        terminal.select_release(GEOMETRY, x, y);
        assert_eq!(
            terminal.selection_text().expect("text").as_deref(),
            Some("world\nsecond")
        );
    }

    #[test]
    fn a_double_click_selects_a_word_and_a_triple_click_the_line() {
        let mut terminal = terminal();
        let (x, y) = at(8, 0);
        terminal.select_press(GEOMETRY, x, y, 0);
        terminal.select_release(GEOMETRY, x, y);
        terminal.select_press(GEOMETRY, x, y, 100_000_000);
        assert_eq!(
            terminal.selection_text().expect("text").as_deref(),
            Some("world")
        );
        terminal.select_release(GEOMETRY, x, y);
        terminal.select_press(GEOMETRY, x, y, 200_000_000);
        assert_eq!(
            terminal.selection_text().expect("text").as_deref(),
            Some("hello world")
        );
    }

    #[test]
    fn a_single_click_clears_the_selection() {
        let mut terminal = terminal();
        let (x, y) = at(8, 0);
        terminal.select_press(GEOMETRY, x, y, 0);
        terminal.select_release(GEOMETRY, x, y);
        terminal.select_press(GEOMETRY, x, y, 100_000_000);
        terminal.select_release(GEOMETRY, x, y);
        assert!(terminal.selection_text().expect("text").is_some());
        // Long after: a new single click.
        terminal.select_press(GEOMETRY, x, y, 5_000_000_000);
        assert_eq!(terminal.selection_text().expect("text"), None);
    }

    #[test]
    fn clearing_and_positions_outside_the_grid() {
        let mut terminal = terminal();
        // Far outside the view: clamped to the grid, no panic.
        terminal.select_press(GEOMETRY, -50.0, -50.0, 0);
        terminal.select_drag(GEOMETRY, 5000.0, 5000.0);
        terminal.select_release(GEOMETRY, 5000.0, 5000.0);
        assert!(terminal.selection_text().expect("text").is_some());
        terminal.clear_selection();
        assert_eq!(terminal.selection_text().expect("text"), None);
    }

    #[test]
    fn a_blank_selection_has_no_text() {
        let mut terminal = terminal();
        let (x, y) = at(0, 5);
        terminal.select_press(GEOMETRY, x, y, 0);
        let (x, y) = end_of(10, 5);
        terminal.select_drag(GEOMETRY, x, y);
        terminal.select_release(GEOMETRY, x, y);
        assert_eq!(
            terminal.selection_text().expect("text"),
            None,
            "nothing to copy"
        );
    }

    #[test]
    fn dragging_back_to_the_start_leaves_no_stale_selection() {
        let mut terminal = terminal();
        let (x, y) = at(0, 0);
        terminal.select_press(GEOMETRY, x, y, 0);
        let (dx, dy) = end_of(5, 0);
        terminal.select_drag(GEOMETRY, dx, dy);
        terminal.select_drag(GEOMETRY, x, y);
        terminal.select_release(GEOMETRY, x, y);
        let text = terminal.selection_text().expect("text");
        assert!(
            text.as_deref() != Some("hello "),
            "stale selection kept: {text:?}"
        );
    }

    #[test]
    fn a_reset_clears_the_selection() {
        let mut terminal = terminal();
        let (x, y) = at(8, 0);
        terminal.select_press(GEOMETRY, x, y, 0);
        terminal.select_release(GEOMETRY, x, y);
        terminal.select_press(GEOMETRY, x, y, 100_000_000);
        assert!(terminal.has_selection());
        terminal.reset();
        assert!(!terminal.has_selection());
        terminal.write(b"again");
        let (x, y) = at(0, 0);
        terminal.select_press(GEOMETRY, x, y, 5_000_000_000);
        let (x, y) = end_of(4, 0);
        terminal.select_drag(GEOMETRY, x, y);
        assert_eq!(
            terminal.selection_text().expect("text").as_deref(),
            Some("again")
        );
    }
}
