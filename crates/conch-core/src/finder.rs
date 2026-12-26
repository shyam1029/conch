//! Find in the terminal (the find bar), driven on the IO thread: the search reads the terminal
//! a bounded amount at a time between messages, so it never holds up output.

use std::time::{Duration, Instant};

use conch_vt::{SearchMatch, SearchStatus, Terminal};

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

/// The terminal's open search ([`Terminal::start_search`]) and what was last published about
/// it. Every call takes the terminal, which owns the search.
pub(crate) struct Finder {
    /// The terminal changed since the last feed.
    dirty: bool,
    last_feed: Option<Instant>,
    /// Fed since the highlights were last published (they're read only then).
    fed_since_publish: bool,
    /// Feeding failed (out of memory): the search stops where it is.
    broken: bool,
    published_state: Option<SearchState>,
    published_highlights: Option<Vec<SearchMatch>>,
}

impl Finder {
    /// Opens the terminal's search.
    pub(crate) fn new(terminal: &mut Terminal) -> Result<Self, conch_vt::Error> {
        terminal.start_search()?;
        Ok(Self {
            dirty: true,
            last_feed: None,
            fed_since_publish: true,
            broken: false,
            published_state: None,
            published_highlights: None,
        })
    }

    /// Looks for `needle` (the same needle again keeps the results).
    pub(crate) fn find(&mut self, terminal: &mut Terminal, needle: &str) {
        if let Some(mut search) = terminal.search() {
            // Fails only on out-of-memory; the previous results then stay.
            let _ = search.set_needle(needle);
        }
        self.broken = false;
        self.feed(terminal);
    }

    /// Selects the next (older) match and scrolls to it.
    pub(crate) fn next(&mut self, terminal: &mut Terminal) {
        if let Some(mut search) = terminal.search() {
            search.select_next();
        }
        self.fed_since_publish = true;
    }

    /// Selects the previous (newer) match and scrolls to it.
    pub(crate) fn previous(&mut self, terminal: &mut Terminal) {
        if let Some(mut search) = terminal.search() {
            search.select_prev();
        }
        self.fed_since_publish = true;
    }

    /// The terminal changed (output, scrolling, resizing): read it again soon.
    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn feed(&mut self, terminal: &mut Terminal) {
        let Some(mut search) = terminal.search() else {
            return;
        };
        self.broken = search.feed().is_err();
        self.dirty = false;
        self.last_feed = Some(Instant::now());
        self.fed_since_publish = true;
    }

    fn status(terminal: &mut Terminal) -> SearchStatus {
        terminal
            .search()
            .map_or(SearchStatus::Complete, |search| search.status())
    }

    /// Does a bounded amount of searching: reads the terminal at most once (if it changed and
    /// the feed interval passed, or the search needs it), then a few steps on what was read.
    /// (Publishing highlights afterwards reads it once more, so they match the screen as it is.)
    pub(crate) fn work(&mut self, terminal: &mut Terminal) {
        if self.broken {
            return;
        }
        let feed_due = self
            .last_feed
            .is_none_or(|at| at.elapsed() >= FEED_INTERVAL);
        if (self.dirty && feed_due) || Self::status(terminal) == SearchStatus::FeedRequired {
            self.feed(terminal);
        }
        let Some(mut search) = terminal.search() else {
            return;
        };
        for _ in 0..TICKS_PER_PASS {
            // A feed it needs waits for the next pass.
            if search.tick() != SearchStatus::Running {
                break;
            }
        }
    }

    /// When the IO loop should come back to this search even without a message: right away
    /// while it's still searching, after the feed interval if the terminal changed.
    pub(crate) fn deadline(&self, terminal: &mut Terminal) -> Option<Instant> {
        if self.broken {
            return None;
        }
        if Self::status(terminal) != SearchStatus::Complete {
            return Some(Instant::now());
        }
        self.dirty.then(|| {
            self.last_feed
                .map_or_else(Instant::now, |at| at + FEED_INTERVAL)
        })
    }

    pub(crate) fn state(terminal: &mut Terminal) -> SearchState {
        let Some(search) = terminal.search() else {
            return SearchState::default();
        };
        SearchState {
            active: true,
            total: search.total(),
            selected: search.selected_index(),
            searching: search.status() != SearchStatus::Complete,
        }
    }

    /// The state if it changed since last asked.
    pub(crate) fn changed_state(&mut self, terminal: &mut Terminal) -> Option<SearchState> {
        let state = Self::state(terminal);
        (self.published_state != Some(state)).then(|| {
            self.published_state = Some(state);
            state
        })
    }

    /// The matches on screen, if the search read the terminal since they were last published
    /// and they changed. (Reading them reads the terminal as it is now.)
    pub(crate) fn changed_highlights(
        &mut self,
        terminal: &mut Terminal,
    ) -> Option<Vec<SearchMatch>> {
        if !self.fed_since_publish {
            return None;
        }
        self.fed_since_publish = false;
        let matches = terminal.search()?.viewport_matches();
        if self.published_highlights.as_ref() == Some(&matches) {
            return None;
        }
        self.published_highlights = Some(matches.clone());
        Some(matches)
    }
}
