//! Searching a terminal's screen and scrollback for text (libghostty-vt's `search.h`).
//!
//! A terminal has at most one search, owned by the terminal ([`Terminal::start_search`]) and
//! used through [`Terminal::search`], which borrows the terminal exclusively: every search call
//! is serialized with all other access to the terminal, as search.h requires, and the search is
//! always the bound terminal's. Matching is byte-exact except ASCII letters, which match in any
//! case (no regular expressions, no case-sensitive mode). Big scrollbacks are searched in steps:
//! [`SearchMut::feed`] reads the terminal a bounded amount at a time and [`SearchMut::tick`]
//! works on what it copied, so a find bar never holds up the terminal for long.

use std::collections::HashMap;
use std::ptr::NonNull;

use conch_vt_sys as sys;

use crate::{Error, Terminal};

/// Where a search is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchStatus {
    /// [`SearchMut::tick`] can make progress without reading the terminal.
    Running,
    /// Waiting for [`SearchMut::feed`] (also right after the needle is set).
    FeedRequired,
    /// Caught up with the terminal as of the last feed (or no needle).
    Complete,
}

/// A match on screen: its first and last cells as `(column, row)` in the viewport (the last
/// cell is included; a match can wrap onto later rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    pub start: (u16, u16),
    pub end: (u16, u16),
    /// Whether this is the selected match (moved to with next / previous).
    pub selected: bool,
}

/// The rows of every match (not only those on screen), counted from the oldest scrollback line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchRows {
    /// The row each match starts on, newest match first.
    pub rows: Vec<u32>,
    /// The selected match's row.
    pub selected: Option<u32>,
}

/// The libghostty-vt search handle, owned by its [`Terminal`] and freed by it (before the
/// terminal itself, while the tracked state the search holds in it is still valid).
pub(crate) struct SearchHandle {
    raw: NonNull<sys::GhosttySearchImpl>,
}

impl SearchHandle {
    /// A search of `terminal`.
    pub(crate) fn new(terminal: sys::GhosttyTerminal) -> Result<Self, Error> {
        let mut raw: sys::GhosttySearch = std::ptr::null_mut();
        // SAFETY: `raw` is a valid out-pointer and `terminal` a live handle; the caller holds
        // the terminal exclusively (`&mut Terminal`), serializing this as search.h requires.
        Error::check(unsafe { sys::ghostty_search_new(std::ptr::null(), &raw mut raw, terminal) })?;
        NonNull::new(raw)
            .map(|raw| Self { raw })
            .ok_or(Error::OutOfMemory)
    }

    /// Frees the search. Called once, by its terminal, while that terminal is alive and held
    /// exclusively.
    pub(crate) fn free(self) {
        // SAFETY: a live search, freed exactly once (this consumes it); its terminal is alive and
        // exclusively held, so releasing the tracked state in it is serialized.
        unsafe { sys::ghostty_search_free(self.raw.as_ptr()) };
    }
}

/// The terminal's search, borrowed together with the terminal (see the module documentation).
pub struct SearchMut<'a> {
    pub(crate) terminal: &'a mut Terminal,
}

impl std::fmt::Debug for SearchMut<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchMut").finish_non_exhaustive()
    }
}

impl SearchMut<'_> {
    fn raw(&self) -> *mut sys::GhosttySearchImpl {
        self.terminal
            .search
            .as_ref()
            .map_or(std::ptr::null_mut(), |search| search.raw.as_ptr())
    }

    /// Searches for `needle` (empty: nothing; the search goes idle). Setting the same needle
    /// again keeps the results found so far.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] (the previous needle's results stay).
    pub fn set_needle(&mut self, needle: &str) -> Result<(), Error> {
        let value = sys::GhosttyString {
            ptr: needle.as_ptr(),
            len: needle.len(),
        };
        let pointer = if needle.is_empty() {
            std::ptr::null()
        } else {
            std::ptr::from_ref(&value).cast()
        };
        // SAFETY: NEEDLE takes a `const GhosttyString *` (or NULL to clear); the bytes are copied
        // during the call. It touches the terminal, held exclusively through `self`.
        Error::check(unsafe {
            sys::ghostty_search_set(self.raw(), sys::GHOSTTY_SEARCH_OPT_NEEDLE, pointer)
        })
    }

    /// Catches the search up with the terminal (a bounded amount of reading). Call it whenever
    /// the terminal changed while the search is in use, and when [`tick`](Self::tick) asks.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] if the search couldn't take what it read.
    pub fn feed(&mut self) -> Result<(), Error> {
        // SAFETY: a live search of this terminal, which is held exclusively through `self`.
        Error::check(unsafe { sys::ghostty_search_feed(self.raw()) })
    }

    /// A bounded step of searching what the last feed copied; never reads the terminal.
    pub fn tick(&mut self) -> SearchStatus {
        let mut status: sys::GhosttySearchStatus = sys::GHOSTTY_SEARCH_STATUS_COMPLETE;
        // SAFETY: a live search and a valid out-pointer; tick doesn't read the terminal.
        let code = unsafe { sys::ghostty_search_tick(self.raw(), &raw mut status) };
        if Error::check(code).is_err() {
            return SearchStatus::Complete;
        }
        status_from(status)
    }

    /// Feeds and ticks until caught up with the terminal (blocking; for tests and small
    /// terminals).
    pub fn run(&mut self) {
        // SAFETY: a live search; it reads the terminal (held exclusively) for the whole call.
        // The only failure is out-of-memory, after which there are fewer results.
        let _ = unsafe { sys::ghostty_search_run(self.raw()) };
    }

    /// Where the search is.
    pub fn status(&self) -> SearchStatus {
        let mut status: sys::GhosttySearchStatus = sys::GHOSTTY_SEARCH_STATUS_COMPLETE;
        // SAFETY: STATUS's output type is `GhosttySearchStatus *` (search.h); search-owned.
        let _ = unsafe { self.get(sys::GHOSTTY_SEARCH_DATA_STATUS, &raw mut status) };
        status_from(status)
    }

    /// Selects the next match toward older content (up into scrollback), wrapping to the
    /// newest, and scrolls the viewport to it if needed. `false` if there are no matches.
    pub fn select_next(&mut self) -> bool {
        // SAFETY: a live search; it reads and scrolls the terminal, held exclusively.
        Error::check(unsafe { sys::ghostty_search_select_next(self.raw()) }).is_ok()
    }

    /// Selects the previous match toward newer content, wrapping to the oldest.
    pub fn select_prev(&mut self) -> bool {
        // SAFETY: as in `select_next`.
        Error::check(unsafe { sys::ghostty_search_select_prev(self.raw()) }).is_ok()
    }

    /// How many matches have been found on the active screen so far.
    pub fn total(&self) -> usize {
        let mut total: usize = 0;
        // SAFETY: TOTAL_MATCHES's output type is `size_t *` (search.h).
        let _ = unsafe { self.get(sys::GHOSTTY_SEARCH_DATA_TOTAL_MATCHES, &raw mut total) };
        total
    }

    /// The selected match's place among all matches, newest first (0 is the newest), if one
    /// is selected: a find bar shows `index + 1` of [`total`](Self::total).
    pub fn selected_index(&self) -> Option<usize> {
        let mut index: usize = 0;
        // SAFETY: SELECTED_INDEX's output type is `size_t *` (search.h).
        let code = unsafe { self.get(sys::GHOSTTY_SEARCH_DATA_SELECTED_INDEX, &raw mut index) };
        Error::check(code).is_ok().then_some(index)
    }

    /// The matches on screen, in viewport cells. Feeds first, so the matches' places are read
    /// from the terminal as it is now (they are snapshots, valid only until it changes).
    pub fn viewport_matches(&mut self) -> Vec<SearchMatch> {
        if self.feed().is_err() {
            return Vec::new();
        }
        // From here to the end nothing changes the terminal (it's held exclusively), so the
        // references the search hands out stay valid while they're converted.
        let selected = self.selected_match().and_then(|s| self.points(&s));
        let matches = self.selections(sys::GHOSTTY_SEARCH_DATA_VIEWPORT_MATCHES);
        matches
            .iter()
            .filter_map(|selection| self.points(selection))
            .map(|(start, end)| SearchMatch {
                start,
                end,
                selected: selected == Some((start, end)),
            })
            .collect()
    }

    /// Where all the matches are, or nothing if there are more than `most`: the library hands
    /// out all of them or none, and each costs time and memory. Feeds first, as
    /// [`viewport_matches`](Self::viewport_matches) does.
    pub fn match_rows(&mut self, most: usize) -> MatchRows {
        if self.total() > most || self.feed().is_err() || self.total() > most {
            return MatchRows::default();
        }
        // The rows of a page are consecutive, so only one match per page has to ask the
        // terminal where it is (which means walking the history).
        let mut pages = HashMap::new();
        let mut row = |at: &sys::GhosttyGridRef| {
            if let Some(&top) = pages.get(&at.node) {
                return Some(top + u32::from(at.y));
            }
            let y = self.point(at, sys::GHOSTTY_POINT_TAG_SCREEN)?.y;
            pages.insert(at.node, y.checked_sub(u32::from(at.y))?);
            Some(y)
        };
        // A selection's ends may be in either order.
        let mut start = |s: &sys::GhosttySelection| Some(row(&s.start)?.min(row(&s.end)?));
        MatchRows {
            selected: self.selected_match().and_then(|s| start(&s)),
            rows: self
                .selections(sys::GHOSTTY_SEARCH_DATA_MATCHES)
                .iter()
                .filter_map(start)
                .collect(),
        }
    }

    /// A selection's first and last cells on screen, in order; `None` if either is off screen.
    fn points(&self, selection: &sys::GhosttySelection) -> Option<((u16, u16), (u16, u16))> {
        let a = self.viewport_point(&selection.start)?;
        let b = self.viewport_point(&selection.end)?;
        Some(if (a.1, a.0) <= (b.1, b.0) {
            (a, b)
        } else {
            (b, a)
        })
    }

    /// A grid reference's cell in viewport coordinates, if it's on screen.
    fn viewport_point(&self, at: &sys::GhosttyGridRef) -> Option<(u16, u16)> {
        let point = self.point(at, sys::GHOSTTY_POINT_TAG_VIEWPORT)?;
        let row = u16::try_from(point.y).ok()?;
        (row < self.terminal.size().rows).then_some((point.x, row))
    }

    /// Where a grid reference of this search is, in `tag`'s coordinates.
    fn point(
        &self,
        at: &sys::GhosttyGridRef,
        tag: sys::GhosttyPointTag,
    ) -> Option<sys::GhosttyPointCoordinate> {
        let mut point = sys::GhosttyPointCoordinate { x: 0, y: 0 };
        // SAFETY: `at` came from this search just after a feed (`viewport_matches`,
        // `match_rows`), and the terminal, held exclusively through `self`, hasn't changed
        // since; `point` is a valid out-pointer.
        let code = unsafe {
            sys::ghostty_terminal_point_from_grid_ref(
                self.terminal.raw(),
                std::ptr::from_ref(at),
                tag,
                &raw mut point,
            )
        };
        Error::check(code).ok()?;
        Some(point)
    }

    fn selected_match(&self) -> Option<sys::GhosttySelection> {
        let mut selection = empty_selection();
        // SAFETY: SELECTED_MATCH's output type is `GhosttySelection *` (search.h).
        let code = unsafe { self.get(sys::GHOSTTY_SEARCH_DATA_SELECTED_MATCH, &raw mut selection) };
        Error::check(code).is_ok().then_some(selection)
    }

    /// A list of selections (`MATCHES` or `VIEWPORT_MATCHES`).
    fn selections(&self, key: sys::GhosttySearchData) -> Vec<sys::GhosttySelection> {
        let mut buffer = sys::GhosttySelectionBuffer {
            ptr: std::ptr::null_mut(),
            cap: 0,
            len: 0,
        };
        // SAFETY: the output type is `GhosttySelectionBuffer *`; with a NULL ptr and cap 0 the
        // library writes the needed capacity to `len` (search.h).
        let code = unsafe { self.get(key, &raw mut buffer) };
        if code != sys::GHOSTTY_OUT_OF_SPACE && code != sys::GHOSTTY_SUCCESS {
            return Vec::new();
        }
        if buffer.len == 0 {
            return Vec::new();
        }
        let mut selections = vec![empty_selection(); buffer.len];
        buffer = sys::GhosttySelectionBuffer {
            ptr: selections.as_mut_ptr(),
            cap: selections.len(),
            len: 0,
        };
        // SAFETY: `ptr` has room for `cap` selections; the library writes at most that many and
        // reports how many in `len`.
        let code = unsafe { self.get(key, &raw mut buffer) };
        if code != sys::GHOSTTY_SUCCESS {
            return Vec::new();
        }
        selections.truncate(buffer.len.min(selections.len()));
        selections
    }

    /// Reads a search data field.
    ///
    /// # Safety
    ///
    /// `T` must be the output type search.h documents for `key`.
    unsafe fn get<T>(&self, key: sys::GhosttySearchData, out: *mut T) -> sys::GhosttyResult {
        // SAFETY: the caller guarantees the type; reads only search-owned state.
        unsafe { sys::ghostty_search_get(self.raw(), key, out.cast()) }
    }
}

fn status_from(status: sys::GhosttySearchStatus) -> SearchStatus {
    match status {
        sys::GHOSTTY_SEARCH_STATUS_RUNNING => SearchStatus::Running,
        sys::GHOSTTY_SEARCH_STATUS_FEED_REQUIRED => SearchStatus::FeedRequired,
        _ => SearchStatus::Complete,
    }
}

fn empty_selection() -> sys::GhosttySelection {
    let empty = sys::GhosttyGridRef {
        node: std::ptr::null_mut(),
        x: 0,
        y: 0,
    };
    sys::GhosttySelection {
        start: empty,
        end: empty,
        rectangle: false,
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn terminal_with(cols: u16, rows: u16, text: &str) -> Terminal {
        let mut terminal = Terminal::new(cols, rows).expect("terminal");
        terminal.write(text.replace('\n', "\r\n").as_bytes());
        terminal
    }

    /// A terminal with a search for `needle`, run to completion.
    fn searched(cols: u16, rows: u16, text: &str, needle: &str) -> Terminal {
        let mut terminal = terminal_with(cols, rows, text);
        terminal.start_search().expect("search");
        let mut search = terminal.search().expect("started");
        search.set_needle(needle).expect("needle");
        search.run();
        terminal
    }

    fn places(matches: &[SearchMatch]) -> Vec<((u16, u16), (u16, u16))> {
        let mut places: Vec<_> = matches.iter().map(|m| (m.start, m.end)).collect();
        places.sort_by_key(|&(start, _)| (start.1, start.0));
        places
    }

    #[test]
    fn matches_are_found_and_placed_on_screen() {
        let mut terminal = searched(20, 5, "foo bar\nbaz foo\nnothing", "foo");
        let mut search = terminal.search().expect("started");
        assert_eq!(search.total(), 2);
        assert_eq!(
            places(&search.viewport_matches()),
            vec![((0, 0), (2, 0)), ((4, 1), (6, 1))]
        );
    }

    #[test]
    fn ascii_letters_match_in_any_case() {
        let mut terminal = searched(20, 3, "Hello HELLO hello", "hello");
        assert_eq!(terminal.search().expect("started").total(), 3);
    }

    #[test]
    fn next_goes_from_the_newest_match_back_and_wraps() {
        let mut terminal = searched(20, 5, "one x\ntwo x\nthree x", "x");
        let mut search = terminal.search().expect("started");
        assert_eq!(search.selected_index(), None);
        assert!(search.select_next());
        assert_eq!(
            search.selected_index(),
            Some(0),
            "the newest (lowest) match first"
        );
        assert!(search.select_next());
        assert!(search.select_next());
        assert_eq!(search.selected_index(), Some(2));
        assert!(search.select_next());
        assert_eq!(search.selected_index(), Some(0), "wraps to the newest");
        assert!(search.select_prev());
        assert_eq!(search.selected_index(), Some(2));
        let selected: Vec<_> = search
            .viewport_matches()
            .into_iter()
            .filter(|m| m.selected)
            .collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].start, (4, 0), "the oldest match, \"one x\"");
    }

    #[test]
    fn clearing_the_needle_drops_the_results() {
        let mut terminal = searched(20, 3, "abc abc", "abc");
        let mut search = terminal.search().expect("started");
        assert_eq!(search.total(), 2);
        search.set_needle("").expect("clear");
        search.run();
        assert_eq!(search.total(), 0);
        assert!(!search.select_next(), "nothing to select");
    }

    #[test]
    fn matches_in_scrollback_are_found_and_scrolled_to() {
        let mut text = "needle here\n".to_owned();
        for line in 0..50 {
            let _ = writeln!(text, "line {line}");
        }
        let mut terminal = terminal_with(20, 5, &text);
        terminal.start_search().expect("search");
        let mut search = terminal.search().expect("started");
        search.set_needle("needle").expect("needle");
        // Driven the way the IO thread does it: feed, then tick until caught up.
        search.feed().expect("feed");
        let mut rounds = 0;
        while search.status() != SearchStatus::Complete && rounds < 10_000 {
            if search.tick() == SearchStatus::FeedRequired {
                search.feed().expect("feed");
            }
            rounds += 1;
        }
        assert_eq!(search.total(), 1);
        assert_eq!(search.viewport_matches(), Vec::new(), "not on screen");
        assert!(search.select_next(), "scrolls to it");
        let on_screen = search.viewport_matches();
        assert_eq!(on_screen.len(), 1);
        assert!(on_screen[0].selected);
    }

    #[test]
    fn matches_are_placed_as_the_screen_is_now_after_it_changed() {
        let mut terminal = searched(20, 4, "aaa\nbbb\naaa", "aaa");
        // Output, a resize and a reset after the search last read the terminal: reading the
        // matches catches up first instead of using what the last feed saw.
        terminal.write(b"\r\nccc\r\nddd");
        assert_eq!(
            places(&terminal.search().expect("started").viewport_matches()),
            vec![((0, 1), (2, 1))],
            "the first aaa scrolled off the top; the second moved up from row 2 to row 1"
        );
        terminal
            .resize(crate::GridSize { cols: 10, rows: 2 }, 8, 16)
            .expect("resize");
        let matches = terminal.search().expect("started").viewport_matches();
        assert!(matches.iter().all(|m| m.end.1 < 2), "{matches:?}");
        terminal.write(b"\x1bc");
        assert_eq!(
            terminal.search().expect("started").viewport_matches(),
            Vec::new()
        );
    }

    #[test]
    fn a_terminal_has_one_search_until_it_ends() {
        let mut terminal = terminal_with(20, 3, "abc");
        assert!(terminal.search().is_none());
        terminal.start_search().expect("search");
        terminal.start_search().expect("still the same search");
        terminal
            .search()
            .expect("started")
            .set_needle("abc")
            .expect("needle");
        terminal.end_search();
        assert!(terminal.search().is_none());
        // A terminal with a search is freed with it (the search first).
        terminal.start_search().expect("search");
        drop(terminal);
    }
}
