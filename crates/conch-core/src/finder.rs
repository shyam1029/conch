//! Find in the terminal (the find bar), driven on the IO thread: the search reads the terminal
//! a bounded amount at a time between messages, so it never holds up output.

use std::time::{Duration, Instant};

use conch_vt::{Search, SearchMatch, SearchStatus, Terminal};

/// What the find bar shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchState {
    /// A search is open (the find bar is showing).
    pub active: bool,
    /// Matches found so far.
    pub total: usize,
    /// The selected match's place, newest first (0 is the newest), if one is selected.
    pub selected: Option<usize>,
    /// Still looking through the scrollback.
    pub searching: bool,
}

/// Receives the search matches on screen (empty: none), whenever they change.
pub type HighlightSink = Box<dyn FnMut(Vec<SearchMatch>) + Send>;

/// The least time between two reads of a changing terminal.
const FEED_INTERVAL: Duration = Duration::from_millis(16);
/// Search steps per pass of the IO loop (each is bounded work on copied data).
const TICKS_PER_PASS: usize = 64;

/// The open search and what was last published about it.
pub(crate) struct Finder {
    search: Search,
    /// The terminal changed since the last feed.
    dirty: bool,
    last_feed: Option<Instant>,
    published_state: Option<SearchState>,
    published_highlights: Option<Vec<SearchMatch>>,
}

impl Finder {
    pub(crate) fn new(terminal: &mut Terminal) -> Result<Self, conch_vt::Error> {
        Ok(Self {
            search: Search::new(terminal)?,
            dirty: true,
            last_feed: None,
            published_state: None,
            published_highlights: None,
        })
    }

    /// Looks for `needle` (the same needle again keeps the results).
    pub(crate) fn find(&mut self, terminal: &mut Terminal, needle: &str) {
        // Fails only on out-of-memory; the search then finds nothing.
        let _ = self.search.set_needle(terminal, needle);
        self.feed(terminal);
    }

    /// Selects the next (older) match and scrolls to it.
    pub(crate) fn next(&mut self, terminal: &mut Terminal) {
        self.search.select_next(terminal);
        self.feed(terminal);
    }

    /// Selects the previous (newer) match and scrolls to it.
    pub(crate) fn previous(&mut self, terminal: &mut Terminal) {
        self.search.select_prev(terminal);
        self.feed(terminal);
    }

    /// The terminal changed (output, scrolling, resizing): read it again soon.
    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn feed(&mut self, terminal: &mut Terminal) {
        self.search.feed(terminal);
        self.dirty = false;
        self.last_feed = Some(Instant::now());
    }

    /// Does a bounded amount of searching: reads the terminal if it changed (at most every
    /// [`FEED_INTERVAL`]) or the search needs it, then a few steps on what was read.
    pub(crate) fn work(&mut self, terminal: &mut Terminal) {
        let feed_due = self
            .last_feed
            .is_none_or(|at| at.elapsed() >= FEED_INTERVAL);
        if (self.dirty && feed_due) || self.search.status() == SearchStatus::FeedRequired {
            self.feed(terminal);
        }
        for _ in 0..TICKS_PER_PASS {
            match self.search.tick() {
                SearchStatus::Running => {}
                SearchStatus::FeedRequired => {
                    self.feed(terminal);
                }
                SearchStatus::Complete => break,
            }
        }
    }

    /// When the IO loop should come back to this search even without a message: right away
    /// while it's still searching, after the feed interval if the terminal changed.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        if self.search.status() != SearchStatus::Complete {
            return Some(Instant::now());
        }
        self.dirty.then(|| {
            self.last_feed
                .map_or_else(Instant::now, |at| at + FEED_INTERVAL)
        })
    }

    pub(crate) fn state(&self) -> SearchState {
        SearchState {
            active: true,
            total: self.search.total(),
            selected: self.search.selected_index(),
            searching: self.search.status() != SearchStatus::Complete,
        }
    }

    /// The state if it changed since last asked.
    pub(crate) fn changed_state(&mut self) -> Option<SearchState> {
        let state = self.state();
        (self.published_state != Some(state)).then(|| {
            self.published_state = Some(state);
            state
        })
    }

    /// The matches on screen if they changed since last asked.
    pub(crate) fn changed_highlights(&mut self, terminal: &Terminal) -> Option<Vec<SearchMatch>> {
        let matches = self.search.viewport_matches(terminal);
        if self.published_highlights.as_ref() == Some(&matches) {
            return None;
        }
        self.published_highlights = Some(matches.clone());
        Some(matches)
    }
}
