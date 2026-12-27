//! Shell integration (OSC 133): the steps of each command, and the places on screen where they
//! happened.
//!
//! libghostty-vt reports each step through a callback, which can't ask the terminal anything, so
//! [`Terminal::write`] stops after every OSC sequence and notes where the cursor is: that place is
//! kept as a [`TrackedRef`], which follows its cell as the screen scrolls, reflows and grows into
//! scrollback.

use std::fmt;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, PoisonError};

use conch_vt_sys as sys;

use crate::{Error, MouseGeometry, Terminal};

/// The longest command line kept from a shell's report, in bytes. A longer one is left out (the
/// typed text on screen stands in), so reports can't pile up memory.
const MAX_COMMAND_BYTES: usize = 16 * 1024;

/// The most events kept for a caller that doesn't take them.
const MAX_PENDING_EVENTS: usize = 10_000;

/// A cell, counted from the oldest scrollback row. Ordered top to bottom, then left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScreenPoint {
    /// Row, counted from the top of the scrollback.
    pub y: u32,
    /// Column, counted from the left.
    pub x: u16,
}

/// What a [`SemanticEvent`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticKind {
    /// The shell started drawing a prompt.
    PromptStart,
    /// The prompt is drawn; what follows is typed.
    InputStart,
    /// The command started running; what follows is its output.
    OutputStart,
    /// The command finished.
    CommandEnd,
    /// The terminal was reset: everything reported before is gone.
    Reset,
}

/// One step of a command, or a reset (see [`Terminal::take_semantic_events`]).
#[derive(Debug)]
pub struct SemanticEvent {
    /// Which step.
    pub kind: SemanticKind,
    /// For a prompt start: the main prompt, not a right-hand or continuation-line one.
    pub primary_prompt: bool,
    /// The exit status, for a command end whose shell sent one.
    pub exit_code: Option<i32>,
    /// The command line, for an output start whose shell sent one. Control characters other than
    /// line breaks and tabs are removed: it can end up on the pasteboard unseen.
    pub command: Option<String>,
    /// Where the cursor was. `None` for a reset and on the alternate screen (which has no
    /// history to come back to).
    pub position: Option<TrackedRef>,
}

/// Places given up by their [`TrackedRef`]s, waiting to be freed.
///
/// Freeing one changes its terminal, so a drop (on whatever thread) only queues it, and the
/// terminal frees the queue while it has exclusive access. The last owner frees the rest, which
/// libghostty-vt allows after the terminal is gone.
#[derive(Debug, Default)]
pub(crate) struct Released(Mutex<Vec<RawRef>>);

#[derive(Debug)]
struct RawRef(NonNull<sys::GhosttyTrackedGridRefImpl>);

// SAFETY: a `RawRef` is only an address until it is used. It is read through `Terminal` (which
// checks it is its own) and freed by that terminal or after it, never concurrently with it.
unsafe impl Send for RawRef {}

impl Released {
    /// Frees what's queued. Call only with exclusive access to the terminal, or after it's gone.
    pub(crate) fn free(&self) {
        let mut queue = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for RawRef(raw) in queue.drain(..) {
            // SAFETY: each came from `ghostty_terminal_grid_ref_track`, was queued once (by its
            // only owner's drop) and is freed only here; the caller rules out concurrent use of
            // the terminal (freeing after the terminal is documented as allowed).
            unsafe { sys::ghostty_tracked_grid_ref_free(raw.as_ptr()) }
        }
    }
}

impl Drop for Released {
    fn drop(&mut self) {
        // The terminal holds one owner until after it is freed, so it is gone or idle here.
        self.free();
    }
}

/// A place in a terminal that follows its cell. It's read through the terminal that made it, and
/// has no value once that cell is trimmed from scrollback or erased with the history.
pub struct TrackedRef {
    raw: NonNull<sys::GhosttyTrackedGridRefImpl>,
    released: Arc<Released>,
}

// SAFETY: the handle is never used through this value alone: reading it takes the owning
// `Terminal` (`&self`, and `Terminal` is not `Sync`), and dropping it only queues the handle
// behind a mutex. So it can move between threads without racing its terminal.
unsafe impl Send for TrackedRef {}

impl fmt::Debug for TrackedRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("TrackedRef").field(&self.raw).finish()
    }
}

impl Drop for TrackedRef {
    fn drop(&mut self) {
        let mut queue = self
            .released
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        queue.push(RawRef(self.raw));
    }
}

/// Queues `event` for [`Terminal::take_semantic_events`].
pub(crate) fn push(events: &mut Vec<SemanticEvent>, event: SemanticEvent) {
    if events.len() < MAX_PENDING_EVENTS {
        events.push(event);
    }
}

/// The event libghostty-vt reports, copied out; `None` for a kind this version doesn't know.
///
/// # Safety
///
/// `report`'s strings must be valid for their lengths, as they are during the callback.
pub(crate) unsafe fn event(report: &sys::GhosttyTerminalSemanticPrompt) -> Option<SemanticEvent> {
    let kind = match report.kind {
        sys::GHOSTTY_SEMANTIC_PROMPT_PROMPT_START => SemanticKind::PromptStart,
        sys::GHOSTTY_SEMANTIC_PROMPT_INPUT_START => SemanticKind::InputStart,
        sys::GHOSTTY_SEMANTIC_PROMPT_OUTPUT_START => SemanticKind::OutputStart,
        sys::GHOSTTY_SEMANTIC_PROMPT_COMMAND_END => SemanticKind::CommandEnd,
        _ => return None,
    };
    let command = &report.command;
    let command = (!command.ptr.is_null() && (1..=MAX_COMMAND_BYTES).contains(&command.len))
        .then(|| {
            // SAFETY: the caller guarantees `len` readable bytes at `ptr`.
            let bytes = unsafe { std::slice::from_raw_parts(command.ptr, command.len) };
            String::from_utf8_lossy(bytes)
                .chars()
                .filter(|&c| !c.is_control() || c == '\n' || c == '\t')
                .collect::<String>()
        })
        .filter(|command| !command.is_empty());
    Some(SemanticEvent {
        kind,
        primary_prompt: report.prompt_kind == sys::GHOSTTY_SEMANTIC_PROMPT_PROMPT_PRIMARY,
        exit_code: report.has_exit_code.then_some(report.exit_code),
        command,
        position: None,
    })
}

impl Terminal {
    /// Takes the command steps reported so far, oldest first, leaving none behind.
    pub fn take_semantic_events(&mut self) -> Vec<SemanticEvent> {
        std::mem::take(self.pending_events())
    }

    /// How many [`TrackedRef`]s of this terminal are alive. Each one makes a resize slower
    /// (libghostty-vt moves every one of them), so their owners should keep few.
    pub fn tracked_refs(&self) -> usize {
        Arc::strong_count(&self.released) - 1
    }

    /// Where `place` is now; `None` if its cell is gone or it belongs to another terminal.
    pub fn ref_point(&self, place: &TrackedRef) -> Option<ScreenPoint> {
        if !Arc::ptr_eq(&place.released, &self.released) {
            return None;
        }
        let mut out = sys::GhosttyPointCoordinate { x: 0, y: 0 };
        // SAFETY: the handle is live (its owner, `place`, is borrowed) and was made by this
        // terminal, checked above; `Terminal` isn't `Sync`, so nothing changes it meanwhile.
        // `out` is a valid out location.
        let code = unsafe {
            sys::ghostty_tracked_grid_ref_point(
                place.raw.as_ptr(),
                sys::GHOSTTY_POINT_TAG_SCREEN,
                &raw mut out,
            )
        };
        Error::check(code).ok()?;
        Some(ScreenPoint { x: out.x, y: out.y })
    }

    /// Tracks the first cell of `row`, counted from the oldest scrollback line; `None` if
    /// there's no such row (or out of memory).
    pub fn track_row(&mut self, row: u32) -> Option<TrackedRef> {
        self.track(sys::GHOSTTY_POINT_TAG_SCREEN, 0, row)
    }

    /// The cell under (`x`, `y`) pixels from the view's top-left, clamped to the grid.
    pub fn screen_point_at(&self, geometry: MouseGeometry, x: f32, y: f32) -> Option<ScreenPoint> {
        let cell = crate::selection::cell_ref(self, geometry, x, y)?;
        let mut out = sys::GhosttyPointCoordinate { x: 0, y: 0 };
        // SAFETY: the handle is live; `cell` was just taken from it and nothing has changed the
        // terminal since; `out` is a valid out location.
        let code = unsafe {
            sys::ghostty_terminal_point_from_grid_ref(
                self.raw(),
                &raw const cell,
                sys::GHOSTTY_POINT_TAG_SCREEN,
                &raw mut out,
            )
        };
        Error::check(code).ok()?;
        Some(ScreenPoint { x: out.x, y: out.y })
    }

    /// Selects from `start` up to, not including, `end`; `false` if there's nothing between
    /// them. Both are points of the terminal as it is now.
    pub fn select_between(&mut self, start: ScreenPoint, end: ScreenPoint) -> bool {
        let Some(selection) = self.selection_between(start, end) else {
            return false;
        };
        self.set_selection(Some(&selection));
        true
    }

    /// The text from `start` up to, not including, `end`, wrapped lines joined back together.
    pub fn text_between(&self, start: ScreenPoint, end: ScreenPoint) -> Option<String> {
        let selection = self.selection_between(start, end)?;
        self.format_selection(&selection).ok().flatten()
    }

    /// Like [`text_between`](Self::text_between) without the cells the shell marked as prompt
    /// (continuation and right-hand prompts): what was typed, when the shell didn't say.
    pub fn typed_between(&self, start: ScreenPoint, end: ScreenPoint) -> Option<String> {
        let mut text = String::new();
        let mut line = String::new();
        for row in start.y..=end.y {
            line.extend(
                self.row_cells(row)
                    .iter()
                    .filter(|cell| {
                        let at = ScreenPoint {
                            y: row,
                            x: cell.col,
                        };
                        !cell.prompt && at >= start && at < end
                    })
                    .map(|cell| cell.ch),
            );
            if row == end.y || !self.row_flag(row, sys::GHOSTTY_ROW_DATA_WRAP) {
                text.push_str(line.trim_end());
                text.push('\n');
                line.clear();
            }
        }
        let text = text.trim_end_matches('\n');
        (!text.is_empty()).then(|| text.to_owned())
    }

    fn selection_between(
        &self,
        start: ScreenPoint,
        end: ScreenPoint,
    ) -> Option<sys::GhosttySelection> {
        let mut last = end;
        if last.x > 0 {
            last.x -= 1;
        } else {
            last.y = last.y.checked_sub(1)?;
            last.x = self.size().cols.checked_sub(1)?;
        }
        if last < start {
            return None;
        }
        let cell = |point: ScreenPoint| {
            crate::selection::grid_ref(self, sys::GHOSTTY_POINT_TAG_SCREEN, point.x, point.y)
        };
        Some(sys::GhosttySelection {
            start: cell(start)?,
            end: cell(last)?,
            rectangle: false,
        })
    }

    /// Gives the events from `first` on the cursor's place. Called right after the OSC that
    /// reported them, so the cursor is where the step happened.
    pub(crate) fn place_events(&mut self, first: usize) {
        if self.pending_events().len() == first || self.alternate_screen() {
            return;
        }
        let cursor = self.cursor();
        for index in first..self.pending_events().len() {
            if self.pending_events()[index].kind != SemanticKind::Reset {
                let place =
                    self.track(sys::GHOSTTY_POINT_TAG_ACTIVE, cursor.x, u32::from(cursor.y));
                self.pending_events()[index].position = place;
            }
        }
    }

    /// A tracked reference to a cell, in `tag`'s coordinates.
    fn track(&mut self, tag: sys::GhosttyPointTag, x: u16, y: u32) -> Option<TrackedRef> {
        let point = sys::GhosttyPoint {
            tag,
            value: sys::GhosttyPointValue {
                coordinate: sys::GhosttyPointCoordinate { x, y },
            },
        };
        let mut handle: sys::GhosttyTrackedGridRef = std::ptr::null_mut();
        // SAFETY: the handle is live and `&mut self` makes this the only call on it; `point` is
        // passed by value and `handle` is a valid out location.
        let code =
            unsafe { sys::ghostty_terminal_grid_ref_track(self.raw(), point, &raw mut handle) };
        Error::check(code).ok()?;
        Some(TrackedRef {
            raw: NonNull::new(handle)?,
            released: Arc::clone(&self.released),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{MouseGeometry, ScreenPoint, ScrollTo, SemanticEvent, SemanticKind, Terminal};

    const A: &str = "\x1b]133;A\x07";
    const B: &str = "\x1b]133;B\x07";

    /// A command the way a shell with integration shows it.
    fn run(command: &str, output: &str, status: i32) -> String {
        let encoded = command.replace(' ', "%20");
        format!(
            "{A}$ {B}{command}\r\n\x1b]133;C;cmdline_url={encoded}\x07{output}\x1b]133;D;{status}\x07"
        )
    }

    fn terminal(bytes: &str) -> (Terminal, Vec<SemanticEvent>) {
        let mut terminal = Terminal::new(20, 6).expect("terminal");
        terminal.write(bytes.as_bytes());
        let events = terminal.take_semantic_events();
        (terminal, events)
    }

    fn point(terminal: &Terminal, event: &SemanticEvent) -> Option<ScreenPoint> {
        terminal.ref_point(event.position.as_ref().expect("position"))
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "compared with what `ref_point` returns"
    )]
    fn at(x: u16, y: u32) -> Option<ScreenPoint> {
        Some(ScreenPoint { y, x })
    }

    #[test]
    fn each_step_is_reported_with_its_place() {
        let (terminal, events) = terminal(&run("echo hi", "hi\r\n", 3));
        let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                SemanticKind::PromptStart,
                SemanticKind::InputStart,
                SemanticKind::OutputStart,
                SemanticKind::CommandEnd
            ]
        );
        let places: Vec<_> = events.iter().map(|e| point(&terminal, e)).collect();
        assert_eq!(places, [at(0, 0), at(2, 0), at(0, 1), at(0, 2)]);
        assert!(events[0].primary_prompt);
        assert_eq!(events[2].command.as_deref(), Some("echo hi"));
        assert_eq!(events[3].exit_code, Some(3));
        assert_eq!(events[1].exit_code, None);
    }

    #[test]
    fn marks_split_anywhere_and_several_in_one_write_get_the_same_places() {
        let bytes = [run("a", "x\r\n", 0), run("b", "y\r\n", 0)].concat();
        let (whole, events) = terminal(&bytes);
        let places: Vec<_> = events.iter().map(|e| point(&whole, e)).collect();
        let mut split = Terminal::new(20, 6).expect("terminal");
        for byte in bytes.bytes() {
            split.write(&[byte]);
        }
        let events = split.take_semantic_events();
        let split_places: Vec<_> = events.iter().map(|e| point(&split, e)).collect();
        assert_eq!(split_places, places);
        assert_eq!(places.len(), 8);
        assert_eq!(places[4], at(0, 2));
    }

    #[test]
    fn a_continuation_prompt_is_not_primary_and_control_characters_are_dropped() {
        let (_, events) = terminal("\x1b]133;A;k=s\x07> \x1b]133;C;cmdline_url=a%1b%07b%0ac\x07");
        assert!(!events[0].primary_prompt);
        assert_eq!(events[1].command.as_deref(), Some("ab\nc"));
    }

    #[test]
    fn places_follow_their_text_into_scrollback_until_it_is_trimmed() {
        let (mut terminal, events) = terminal(&run("a", "x\r\n", 0));
        terminal.write("more\r\n".repeat(50).as_bytes());
        assert_eq!(point(&terminal, &events[0]), at(0, 0));
        assert!(terminal.scrollback_rows() > 40);
        terminal.set_scrollback_lines(0);
        assert_eq!(point(&terminal, &events[0]), None);
    }

    #[test]
    fn a_reset_is_reported() {
        let (mut terminal, events) = terminal("\x1bc");
        assert_eq!(events[0].kind, SemanticKind::Reset);
        terminal.reset();
        assert_eq!(terminal.take_semantic_events()[0].kind, SemanticKind::Reset);
    }

    #[test]
    fn marks_on_the_alternate_screen_have_no_place() {
        let (_, events) = terminal(&format!("\x1b[?1049h{A}"));
        assert!(events[0].position.is_none());
    }

    #[test]
    fn a_place_belongs_to_its_terminal_and_may_outlive_it() {
        let (first, events) = terminal(A);
        let (second, _) = terminal(A);
        let place = events[0].position.as_ref().expect("position");
        assert_eq!(second.ref_point(place), None);
        drop(first);
        drop(events);
    }

    #[test]
    fn the_text_between_two_places_is_read_and_selected_with_wrapped_lines_joined() {
        let command = "echo 0123456789 0123456789";
        let (mut terminal, events) = terminal(&run(command, "", 0));
        let input = point(&terminal, &events[1]).expect("input");
        let output = point(&terminal, &events[2]).expect("output");
        assert_eq!(
            terminal.text_between(input, output).as_deref(),
            Some(command)
        );
        assert_eq!(terminal.text_between(output, output), None);
        assert!(!terminal.select_between(output, input));
        assert!(terminal.select_between(input, output));
        assert_eq!(
            terminal.selection_text().expect("text").as_deref(),
            Some(command)
        );
    }

    #[test]
    fn typed_text_leaves_out_prompt_cells() {
        // A 20 column terminal: the first line wraps, the second has a continuation prompt,
        // the third a right-hand one.
        let bytes = format!(
            "{A}$ {B}echo '0123456789 abcdefghij\r\n\x1b]133;P;k=s\x07> {B}two > 2\r\n\
             \x1b]133;P;k=s\x07> {B}end'  \x1b]133;P;k=r\x07[right]{B}\r\n\x1b]133;C\x07"
        );
        let (terminal, events) = terminal(&bytes);
        let at = |kind| {
            let event = events.iter().find(|e| e.kind == kind).expect("event");
            point(&terminal, event).expect("place")
        };
        assert_eq!(
            terminal
                .typed_between(at(SemanticKind::InputStart), at(SemanticKind::OutputStart))
                .as_deref(),
            Some("echo '0123456789 abcdefghij\ntwo > 2\nend'")
        );
    }

    #[test]
    fn the_viewport_jumps_between_prompts() {
        let long = "line\r\n".repeat(10);
        let bytes = [run("a", &long, 0), run("b", &long, 0), format!("{A}$ {B}")].concat();
        let (mut terminal, events) = terminal(&bytes);
        let row =
            |terminal: &Terminal, i: usize| u64::from(point(terminal, &events[i]).expect("row").y);
        terminal.scroll_viewport(ScrollTo::Prompt(-1));
        assert_eq!(terminal.scrollbar().offset, row(&terminal, 4));
        terminal.scroll_viewport(ScrollTo::Prompt(-1));
        assert_eq!(terminal.scrollbar().offset, row(&terminal, 0));
        terminal.scroll_viewport(ScrollTo::Prompt(1));
        assert_eq!(terminal.scrollbar().offset, row(&terminal, 4));
    }

    #[test]
    fn a_pixel_is_located_in_the_scrollback() {
        let (mut terminal, _) = terminal(&"line\r\n".repeat(10));
        let geometry = MouseGeometry {
            width: 200,
            height: 120,
            cell_width: 10,
            cell_height: 20,
            padding: 0,
        };
        assert_eq!(terminal.screen_point_at(geometry, 25.0, 30.0), at(2, 6));
        terminal.scroll_viewport(ScrollTo::Top);
        assert_eq!(terminal.screen_point_at(geometry, 25.0, 30.0), at(2, 1));
    }
}
