//! Searching a terminal's screen and scrollback for text (libghostty-vt's `search.h`).
//!
//! A [`Search`] finds every match of a needle on the active screen, including scrollback.
//! Matching is byte-exact except ASCII letters, which match in any case (there's no regular
//! expression or case-sensitive mode). Big scrollbacks are searched in steps: [`Search::feed`]
//! reads the terminal a bounded amount at a time and [`Search::tick`] works on what it copied,
//! so a find bar never holds up the terminal for long.

use std::ptr::NonNull;

use conch_vt_sys as sys;

use crate::{Error, Terminal};

/// Where a search is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchStatus {
    /// [`Search::tick`] can make progress without reading the terminal.
    Running,
    /// Waiting for [`Search::feed`] (also right after the needle is set).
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

/// A search bound to a terminal (see the module documentation). It can outlive the terminal:
/// it then finds nothing.
pub struct Search {
    raw: NonNull<sys::GhosttySearchImpl>,
}

impl std::fmt::Debug for Search {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Search").finish_non_exhaustive()
    }
}

impl Search {
    /// A search of `terminal`, idle until a needle is set.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] if it can't be allocated.
    pub fn new(terminal: &mut Terminal) -> Result<Self, Error> {
        let mut raw: sys::GhosttySearch = std::ptr::null_mut();
        // SAFETY: `raw` is a valid out-pointer; `terminal.raw()` is a live handle, and `&mut`
        // serializes this with all other access to it, as search.h requires.
        Error::check(unsafe {
            sys::ghostty_search_new(std::ptr::null(), &raw mut raw, terminal.raw())
        })?;
        NonNull::new(raw)
            .map(|raw| Self { raw })
            .ok_or(Error::OutOfMemory)
    }

    /// Searches for `needle` (empty: nothing; the search goes idle). Setting the same needle
    /// again keeps the results found so far.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`], or [`Error::InvalidValue`] if the terminal is gone.
    pub fn set_needle(&mut self, terminal: &mut Terminal, needle: &str) -> Result<(), Error> {
        let _ = terminal;
        let value = sys::GhosttyString {
            ptr: needle.as_ptr(),
            len: needle.len(),
        };
        let pointer = if needle.is_empty() {
            std::ptr::null()
        } else {
            std::ptr::from_ref(&value).cast()
        };
        // SAFETY: NEEDLE takes a `const GhosttyString *` (or NULL to clear); the bytes are
        // copied during the call. It touches the terminal, serialized by `&mut Terminal`.
        Error::check(unsafe {
            sys::ghostty_search_set(self.raw.as_ptr(), sys::GHOSTTY_SEARCH_OPT_NEEDLE, pointer)
        })
    }

    /// Catches the search up with the terminal (a bounded amount of reading). Call it
    /// whenever the terminal changed while the search is in use, and when [`tick`](Self::tick)
    /// asks for it.
    pub fn feed(&mut self, terminal: &mut Terminal) {
        let _ = terminal;
        // SAFETY: a live search; reading the terminal is serialized by `&mut Terminal`. The
        // only failure is a freed terminal, after which there's nothing to find.
        let _ = unsafe { sys::ghostty_search_feed(self.raw.as_ptr()) };
    }

    /// A bounded step of searching what the last feed copied; never reads the terminal.
    pub fn tick(&mut self) -> SearchStatus {
        let mut status: sys::GhosttySearchStatus = sys::GHOSTTY_SEARCH_STATUS_COMPLETE;
        // SAFETY: a live search and a valid out-pointer; tick doesn't read the terminal.
        let code = unsafe { sys::ghostty_search_tick(self.raw.as_ptr(), &raw mut status) };
        if Error::check(code).is_err() {
            return SearchStatus::Complete;
        }
        Self::status_from(status)
    }

    /// Feeds and ticks until caught up with the terminal (blocking; for tests and small
    /// terminals).
    pub fn run(&mut self, terminal: &mut Terminal) {
        let _ = terminal;
        // SAFETY: a live search; reads the terminal for the whole call, serialized by `&mut`.
        let _ = unsafe { sys::ghostty_search_run(self.raw.as_ptr()) };
    }

    /// Where the search is.
    pub fn status(&self) -> SearchStatus {
        let mut status: sys::GhosttySearchStatus = sys::GHOSTTY_SEARCH_STATUS_COMPLETE;
        // SAFETY: STATUS's output type is `GhosttySearchStatus *` (search.h); search-owned.
        let _ = unsafe { self.get(sys::GHOSTTY_SEARCH_DATA_STATUS, &raw mut status) };
        Self::status_from(status)
    }

    fn status_from(status: sys::GhosttySearchStatus) -> SearchStatus {
        match status {
            sys::GHOSTTY_SEARCH_STATUS_RUNNING => SearchStatus::Running,
            sys::GHOSTTY_SEARCH_STATUS_FEED_REQUIRED => SearchStatus::FeedRequired,
            _ => SearchStatus::Complete,
        }
    }

    /// Selects the next match toward older content (up into scrollback), wrapping to the
    /// newest, and scrolls the viewport to it if needed. `false` if there are no matches.
    pub fn select_next(&mut self, terminal: &mut Terminal) -> bool {
        let _ = terminal;
        // SAFETY: a live search; it reads the terminal and scrolls it, serialized by `&mut`.
        Error::check(unsafe { sys::ghostty_search_select_next(self.raw.as_ptr()) }).is_ok()
    }

    /// Selects the previous match toward newer content, wrapping to the oldest.
    pub fn select_prev(&mut self, terminal: &mut Terminal) -> bool {
        let _ = terminal;
        // SAFETY: as in `select_next`.
        Error::check(unsafe { sys::ghostty_search_select_prev(self.raw.as_ptr()) }).is_ok()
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

    /// The matches on screen as of the last feed, in viewport cells.
    pub fn viewport_matches(&self, terminal: &Terminal) -> Vec<SearchMatch> {
        let selected = self.selected_match();
        let mut matches = self.selections(sys::GHOSTTY_SEARCH_DATA_VIEWPORT_MATCHES);
        let mut on_screen = Vec::with_capacity(matches.len());
        for selection in matches.drain(..) {
            let (Some(a), Some(b)) = (
                viewport_point(terminal, &selection.start),
                viewport_point(terminal, &selection.end),
            ) else {
                continue;
            };
            let (start, end) = if (a.1, a.0) <= (b.1, b.0) {
                (a, b)
            } else {
                (b, a)
            };
            let is_selected = selected.is_some_and(|s| {
                viewport_point(terminal, &s.start).zip(viewport_point(terminal, &s.end))
                    == Some((a, b))
            });
            on_screen.push(SearchMatch {
                start,
                end,
                selected: is_selected,
            });
        }
        on_screen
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
        // SAFETY: the output type is `GhosttySelectionBuffer *`; with a NULL ptr and cap 0
        // the library writes the needed capacity to `len` (search.h).
        let code = unsafe { self.get(key, &raw mut buffer) };
        if code != sys::GHOSTTY_OUT_OF_SPACE && code != sys::GHOSTTY_SUCCESS {
            return Vec::new();
        }
        let needed = buffer.len;
        if needed == 0 {
            return Vec::new();
        }
        let mut selections = vec![empty_selection(); needed];
        buffer = sys::GhosttySelectionBuffer {
            ptr: selections.as_mut_ptr(),
            cap: selections.len(),
            len: 0,
        };
        // SAFETY: `ptr` has room for `cap` selections; the library writes at most that many
        // and reports how many in `len`.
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
        unsafe { sys::ghostty_search_get(self.raw.as_ptr(), key, out.cast()) }
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        // SAFETY: a live search, freed once. If its terminal is alive this releases tracked
        // state in it; `Search` isn't `Send`, so this runs on the thread that uses the terminal.
        unsafe { sys::ghostty_search_free(self.raw.as_ptr()) };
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

/// A grid reference's cell in viewport coordinates, if it's on screen.
fn viewport_point(terminal: &Terminal, at: &sys::GhosttyGridRef) -> Option<(u16, u16)> {
    let mut point = sys::GhosttyPointCoordinate { x: 0, y: 0 };
    // SAFETY: `at` came from the search's results as of the last feed and the terminal hasn't
    // changed since (`&Terminal` here, `&mut` for anything that changes it); `point` is a valid
    // out-pointer.
    let code = unsafe {
        sys::ghostty_terminal_point_from_grid_ref(
            terminal.raw(),
            std::ptr::from_ref(at),
            sys::GHOSTTY_POINT_TAG_VIEWPORT,
            &raw mut point,
        )
    };
    Error::check(code).ok()?;
    let row = u16::try_from(point.y).ok()?;
    (row < terminal.size().rows).then_some((point.x, row))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;
    use crate::Terminal;

    fn terminal_with(cols: u16, rows: u16, text: &str) -> Terminal {
        let mut terminal = Terminal::new(cols, rows).expect("terminal");
        terminal.write(text.replace('\n', "\r\n").as_bytes());
        terminal
    }

    #[test]
    fn matches_are_found_and_placed_on_screen() {
        let mut terminal = terminal_with(20, 5, "foo bar\nbaz foo\nnothing");
        let mut search = Search::new(&mut terminal).expect("search");
        search.set_needle(&mut terminal, "foo").expect("needle");
        search.run(&mut terminal);
        assert_eq!(search.total(), 2);
        let mut matches = search.viewport_matches(&terminal);
        matches.sort_by_key(|m| (m.start.1, m.start.0));
        assert_eq!(
            matches.iter().map(|m| (m.start, m.end)).collect::<Vec<_>>(),
            vec![((0, 0), (2, 0)), ((4, 1), (6, 1))]
        );
    }

    #[test]
    fn ascii_letters_match_in_any_case() {
        let mut terminal = terminal_with(20, 3, "Hello HELLO hello");
        let mut search = Search::new(&mut terminal).expect("search");
        search.set_needle(&mut terminal, "hello").expect("needle");
        search.run(&mut terminal);
        assert_eq!(search.total(), 3);
    }

    #[test]
    fn next_goes_from_the_newest_match_back_and_wraps() {
        let mut terminal = terminal_with(20, 5, "one x\ntwo x\nthree x");
        let mut search = Search::new(&mut terminal).expect("search");
        search.set_needle(&mut terminal, "x").expect("needle");
        search.run(&mut terminal);
        assert_eq!(search.selected_index(), None);
        assert!(search.select_next(&mut terminal));
        assert_eq!(
            search.selected_index(),
            Some(0),
            "the newest (lowest) match first"
        );
        assert!(search.select_next(&mut terminal));
        assert!(search.select_next(&mut terminal));
        assert_eq!(search.selected_index(), Some(2));
        assert!(search.select_next(&mut terminal));
        assert_eq!(search.selected_index(), Some(0), "wraps to the newest");
        assert!(search.select_prev(&mut terminal));
        assert_eq!(search.selected_index(), Some(2));
        search.feed(&mut terminal);
        let selected: Vec<_> = search
            .viewport_matches(&terminal)
            .into_iter()
            .filter(|m| m.selected)
            .collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].start, (4, 0), "the oldest match, \"one x\"");
    }

    #[test]
    fn clearing_the_needle_drops_the_results() {
        let mut terminal = terminal_with(20, 3, "abc abc");
        let mut search = Search::new(&mut terminal).expect("search");
        search.set_needle(&mut terminal, "abc").expect("needle");
        search.run(&mut terminal);
        assert_eq!(search.total(), 2);
        search.set_needle(&mut terminal, "").expect("clear");
        search.run(&mut terminal);
        assert_eq!(search.total(), 0);
        assert!(!search.select_next(&mut terminal), "nothing to select");
    }

    #[test]
    fn matches_in_scrollback_are_found_and_scrolled_to() {
        let mut text = "needle here\n".to_owned();
        for line in 0..50 {
            let _ = writeln!(text, "line {line}");
        }
        let mut terminal = terminal_with(20, 5, &text);
        let mut search = Search::new(&mut terminal).expect("search");
        search.set_needle(&mut terminal, "needle").expect("needle");
        // Driven the way the IO thread does it: feed, then tick until caught up.
        search.feed(&mut terminal);
        let mut rounds = 0;
        while search.status() != SearchStatus::Complete && rounds < 10_000 {
            if search.tick() == SearchStatus::FeedRequired {
                search.feed(&mut terminal);
            }
            rounds += 1;
        }
        assert_eq!(search.total(), 1);
        assert!(
            search.viewport_matches(&terminal).is_empty(),
            "not on screen"
        );
        assert!(search.select_next(&mut terminal), "scrolls to it");
        search.feed(&mut terminal);
        let on_screen = search.viewport_matches(&terminal);
        assert_eq!(on_screen.len(), 1);
        assert!(on_screen[0].selected);
    }

    #[test]
    fn a_search_outlives_its_terminal_safely() {
        let mut terminal = terminal_with(20, 3, "abc");
        let mut search = Search::new(&mut terminal).expect("search");
        search.set_needle(&mut terminal, "abc").expect("needle");
        drop(terminal);
        assert_eq!(search.tick(), SearchStatus::Complete);
        drop(search);
    }
}
