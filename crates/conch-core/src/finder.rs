//! Find in the terminal (the find bar), driven on the IO thread: the search reads the terminal
//! a bounded amount at a time between messages, so it never holds up output.

use std::sync::Arc;
use std::time::{Duration, Instant};

use conch_vt::{SearchMatch, SearchStatus, Terminal};

use crate::regex_search::{MAX_MATCHES, RegexSearch};

/// What the find bar shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags, not states"
)]
pub struct SearchState {
    /// A search is open (the find bar is showing).
    pub active: bool,
    /// Matches found so far.
    pub total: usize,
    /// The selected match's place, newest first (0 is the newest), if one is selected.
    pub selected: Option<usize>,
    /// Still looking through the scrollback.
    pub searching: bool,
    /// The pattern isn't a regular expression Conch can use (regex mode only).
    pub invalid: bool,
    /// The regular expression would take too much memory to run.
    pub too_large: bool,
}

/// The most distinct rows marked; more are thinned out (the first of each stretch is kept).
pub const MAX_MARK_ROWS: usize = 4096;

/// Where all the matches are, for marking them on a scrollbar. Empty for a literal search with
/// more than 10,000 of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchMarks {
    /// Bumped on every change, so a reader can skip the ones it has.
    pub generation: u64,
    /// Rows in the scrollback and screen when the marks were worked out.
    pub total_rows: u64,
    /// The rows with a match, ascending, counted from the oldest (at most [`MAX_MARK_ROWS`]).
    pub rows: Arc<Vec<u32>>,
    /// The selected match's row.
    pub selected: Option<u32>,
}

/// Receives the search matches on screen (empty: none), whenever they change.
pub type HighlightSink = Box<dyn FnMut(Vec<SearchMatch>) + Send>;

/// The least time between two reads of a changing terminal.
const FEED_INTERVAL: Duration = Duration::from_millis(16);
/// The least time between two rounds of working out the scrollbar marks.
const MARK_INTERVAL: Duration = Duration::from_millis(100);
/// Search steps per pass of the IO loop (each is bounded work on copied data).
const TICKS_PER_PASS: usize = 64;

/// The terminal's open search and what was last published about it: libghostty-vt's
/// ([`Terminal::start_search`]) for literal text, Conch's own ([`RegexSearch`]) for a regular
/// expression. Every call takes the terminal, which owns the literal search.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags, not states"
)]
pub(crate) struct Finder {
    /// The regular-expression search, while that's the mode (the literal one is then idle).
    regex: Option<RegexSearch>,
    /// The terminal changed since the last feed.
    dirty: bool,
    last_feed: Option<Instant>,
    /// Fed since the highlights were last published (they're read only then).
    fed_since_publish: bool,
    /// Feeding failed (out of memory): the search stops where it is.
    broken: bool,
    published_state: Option<SearchState>,
    published_highlights: Option<Vec<SearchMatch>>,
    /// The matches changed since the marks were worked out.
    marks_stale: bool,
    /// When the marks may be worked out again.
    marks_due: Instant,
    published_marks: SearchMarks,
}

impl Finder {
    /// Opens the terminal's search. `marks_generation` is where the marks' count goes on from.
    pub(crate) fn new(
        terminal: &mut Terminal,
        marks_generation: u64,
    ) -> Result<Self, conch_vt::Error> {
        terminal.start_search()?;
        Ok(Self {
            regex: None,
            dirty: true,
            last_feed: None,
            fed_since_publish: true,
            broken: false,
            published_state: None,
            published_highlights: None,
            marks_stale: false,
            marks_due: Instant::now(),
            published_marks: SearchMarks {
                generation: marks_generation,
                ..SearchMarks::default()
            },
        })
    }

    /// Looks for `needle`, as text or a regular expression (the same one again keeps the
    /// results).
    pub(crate) fn find(&mut self, terminal: &mut Terminal, needle: &str, regex: bool) {
        self.broken = false;
        if regex && self.regex.as_ref().is_some_and(|r| r.pattern() == needle) {
            return;
        }
        if let Some(mut search) = terminal.search() {
            // Fails only on out-of-memory; the previous results then stay.
            let _ = search.set_needle(if regex { "" } else { needle });
        }
        self.regex = regex.then(|| RegexSearch::new(needle));
        self.changed_results();
        if let Some(search) = self.regex.as_mut() {
            search.work(terminal, FEED_INTERVAL);
        } else {
            self.feed(terminal);
        }
    }

    fn changed_results(&mut self) {
        self.fed_since_publish = true;
        self.marks_stale = true;
    }

    /// Selects the next (older) match and scrolls to it.
    pub(crate) fn next(&mut self, terminal: &mut Terminal) {
        self.select(terminal, true);
    }

    /// Selects the previous (newer) match and scrolls to it.
    pub(crate) fn previous(&mut self, terminal: &mut Terminal) {
        self.select(terminal, false);
    }

    fn select(&mut self, terminal: &mut Terminal, older: bool) {
        if let Some(search) = self.regex.as_mut() {
            search.select(terminal, older);
        } else if let Some(mut search) = terminal.search() {
            if older {
                search.select_next();
            } else {
                search.select_prev();
            }
        }
        self.changed_results();
    }

    /// The terminal changed (output, scrolling, resizing): read it again soon.
    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
        if let Some(search) = self.regex.as_mut() {
            search.mark_dirty();
        }
    }

    fn feed(&mut self, terminal: &mut Terminal) {
        let Some(mut search) = terminal.search() else {
            return;
        };
        self.broken = search.feed().is_err();
        self.dirty = false;
        self.last_feed = Some(Instant::now());
        self.changed_results();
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
        if let Some(search) = self.regex.as_mut() {
            if search.work(terminal, FEED_INTERVAL) {
                self.changed_results();
            }
            return;
        }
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
    /// while it's still searching, after the feed interval if the terminal changed, and when
    /// changed matches may be marked again.
    pub(crate) fn deadline(&self, terminal: &mut Terminal) -> Option<Instant> {
        let search = if let Some(search) = &self.regex {
            search.deadline(FEED_INTERVAL)
        } else if self.broken {
            None
        } else if Self::status(terminal) != SearchStatus::Complete {
            Some(Instant::now())
        } else {
            self.dirty.then(|| {
                self.last_feed
                    .map_or_else(Instant::now, |at| at + FEED_INTERVAL)
            })
        };
        search
            .into_iter()
            .chain(self.marks_stale.then_some(self.marks_due))
            .min()
    }

    pub(crate) fn state(&self, terminal: &mut Terminal) -> SearchState {
        if let Some(search) = &self.regex {
            return SearchState {
                active: true,
                total: search.total(),
                selected: search.selected_index(),
                searching: search.searching(),
                invalid: search.invalid(),
                too_large: search.too_large(),
            };
        }
        let Some(search) = terminal.search() else {
            return SearchState::default();
        };
        SearchState {
            active: true,
            total: search.total(),
            selected: search.selected_index(),
            searching: search.status() != SearchStatus::Complete,
            invalid: false,
            too_large: false,
        }
    }

    /// The state if it changed since last asked.
    pub(crate) fn changed_state(&mut self, terminal: &mut Terminal) -> Option<SearchState> {
        let state = self.state(terminal);
        (self.published_state != Some(state)).then(|| {
            self.published_state = Some(state);
            // A literal search also finds more between feeds.
            self.marks_stale = true;
            state
        })
    }

    /// The matches on screen.
    pub(crate) fn highlights(&mut self, terminal: &mut Terminal) -> Vec<SearchMatch> {
        if let Some(search) = self.regex.as_mut() {
            return search.viewport_matches(terminal);
        }
        terminal
            .search()
            .map_or_else(Vec::new, |mut search| search.viewport_matches())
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
        let matches = self.highlights(terminal);
        if self.published_highlights.as_ref() == Some(&matches) {
            return None;
        }
        self.published_highlights = Some(matches.clone());
        Some(matches)
    }

    /// The rows to mark, ascending, and the selected match's.
    pub(crate) fn marks(&mut self, terminal: &mut Terminal) -> (Vec<u32>, Option<u32>) {
        let (rows, selected) = if let Some(search) = self.regex.as_mut() {
            search.match_rows(terminal)
        } else {
            terminal
                .search()
                .map_or_else(Default::default, |mut search| {
                    // Each match read costs time and memory: past the cap, no marks
                    // (the count still shows).
                    let found = search.match_rows(MAX_MATCHES);
                    (found.rows, found.selected)
                })
        };
        (thinned(rows, terminal.scrollbar().total), selected)
    }

    /// The marks, if the matches changed and they differ from those last published. Not more
    /// often than every [`MARK_INTERVAL`], and less the longer they take (every match is
    /// looked at).
    pub(crate) fn changed_marks(&mut self, terminal: &mut Terminal) -> Option<SearchMarks> {
        let started = Instant::now();
        if !self.marks_stale || started < self.marks_due {
            return None;
        }
        self.marks_stale = false;
        let (rows, selected) = self.marks(terminal);
        self.marks_due = started + MARK_INTERVAL.max(started.elapsed() * 10);
        let total_rows = terminal.scrollbar().total;
        let last = &self.published_marks;
        if (&*last.rows, last.selected, last.total_rows) == (&rows, selected, total_rows) {
            return None;
        }
        self.published_marks = SearchMarks {
            generation: last.generation + 1,
            total_rows,
            rows: Arc::new(rows),
            selected,
        };
        Some(self.published_marks.clone())
    }
}

/// `rows` ascending, without repeats and at most [`MAX_MARK_ROWS`] of them: of each equal
/// stretch of the `total` rows, the first with a match.
fn thinned(mut rows: Vec<u32>, total: u64) -> Vec<u32> {
    rows.sort_unstable();
    rows.dedup();
    if rows.len() > MAX_MARK_ROWS {
        let cap = u64::try_from(MAX_MARK_ROWS).unwrap_or(u64::MAX);
        let stretch = u32::try_from(total.div_ceil(cap))
            .unwrap_or(u32::MAX)
            .max(1);
        rows.dedup_by_key(|row| *row / stretch);
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use conch_vt::{GridSize, ScrollTo};

    use super::*;

    fn terminal(cols: u16, rows: u16, text: &str) -> Terminal {
        let mut terminal = Terminal::new(cols, rows).expect("terminal");
        terminal.enable_grapheme_clustering();
        terminal.set_scrollback_lines(100_000);
        terminal.write(text.replace('\n', "\r\n").as_bytes());
        terminal
    }

    /// Works until the search is done; returns the passes it took.
    fn finish(finder: &mut Finder, terminal: &mut Terminal) -> usize {
        for pass in 1..100_000 {
            finder.work(terminal);
            if finder.deadline(terminal).is_none() || !finder.state(terminal).searching {
                return pass;
            }
        }
        panic!("the search never finished");
    }

    fn searched(terminal: &mut Terminal, needle: &str, regex: bool) -> Finder {
        let mut finder = Finder::new(terminal, 0).expect("finder");
        finder.find(terminal, needle, regex);
        finish(&mut finder, terminal);
        finder
    }

    fn places(finder: &mut Finder, terminal: &mut Terminal) -> Vec<((u16, u16), (u16, u16))> {
        let mut places: Vec<_> = finder
            .highlights(terminal)
            .into_iter()
            .map(|m| (m.start, m.end))
            .collect();
        places.sort_by_key(|&(start, _)| (start.1, start.0));
        places
    }

    #[test]
    fn a_regex_matches_across_soft_wrapped_rows() {
        let mut terminal = terminal(10, 4, "abcdefgh error 1234 x\nnext");
        let mut finder = searched(&mut terminal, r"err(or)?\s+\d+", true);
        assert_eq!(finder.state(&mut terminal).total, 1);
        assert_eq!(places(&mut finder, &mut terminal), vec![((9, 0), (8, 1))]);
    }

    #[test]
    fn a_regex_match_covers_the_cells_of_wide_characters() {
        let mut terminal = terminal(20, 3, "ab世界x 🙂 end");
        let mut finder = searched(&mut terminal, "界x|🙂", true);
        assert_eq!(
            places(&mut finder, &mut terminal),
            vec![((4, 0), (6, 0)), ((8, 0), (9, 0))]
        );
    }

    #[test]
    fn a_regex_ignores_case_unless_told_not_to() {
        let mut terminal = terminal(30, 3, "Hello HELLO hello");
        let mut finder = searched(&mut terminal, "hel+o", true);
        assert_eq!(finder.state(&mut terminal).total, 3);
        finder.find(&mut terminal, "(?-i)hello", true);
        finish(&mut finder, &mut terminal);
        assert_eq!(finder.state(&mut terminal).total, 1);
    }

    #[test]
    fn an_invalid_pattern_is_reported_and_finds_nothing() {
        let mut terminal = terminal(30, 3, "a(b");
        for pattern in ["a(", "[", "*"] {
            let mut finder = searched(&mut terminal, pattern, true);
            let state = finder.state(&mut terminal);
            assert!(state.invalid && !state.searching, "{pattern}: {state:?}");
            assert_eq!(state.total, 0);
            finder.next(&mut terminal);
            assert_eq!(places(&mut finder, &mut terminal), Vec::new());
            // A good one (or the same text taken literally) clears it.
            finder.find(&mut terminal, "a", true);
            finish(&mut finder, &mut terminal);
            assert!(!finder.state(&mut terminal).invalid);
            assert_eq!(finder.state(&mut terminal).total, 1);
            finder.find(&mut terminal, "a(", false);
            finish(&mut finder, &mut terminal);
            let state = finder.state(&mut terminal);
            assert!(!state.invalid && state.total == 1, "{state:?}");
            terminal.end_search();
        }
    }

    #[test]
    fn empty_matches_are_skipped() {
        let mut terminal = terminal(20, 3, "aaa bbb");
        for (pattern, total) in [("^", 0), (r"\b", 0), ("x*", 0), ("a*", 1), ("$", 0)] {
            let finder = searched(&mut terminal, pattern, true);
            assert_eq!(finder.state(&mut terminal).total, total, "{pattern}");
            terminal.end_search();
        }
    }

    #[test]
    fn matches_are_capped_keeping_the_newest() {
        let mut text = String::new();
        for line in 0..1500 {
            let _ = writeln!(text, "{line:05} xxxxxxxxxx");
        }
        let mut terminal = terminal(20, 5, &text);
        let mut finder = searched(&mut terminal, "x", true);
        assert_eq!(finder.state(&mut terminal).total, MAX_MATCHES);
        // The newest 10,000 are 1,000 lines of ten.
        let marks = finder.marks(&mut terminal);
        assert_eq!(marks.0.len(), 1000);
    }

    #[test]
    fn a_long_history_is_searched_over_several_passes() {
        let mut text = "needle oldest\n".to_owned();
        for line in 0..5000 {
            let _ = writeln!(text, "line {line}");
        }
        text.push_str("needle newest");
        let mut terminal = terminal(40, 5, &text);
        let mut finder = Finder::new(&mut terminal, 0).expect("finder");
        finder.find(&mut terminal, "needle", true);
        finder.work(&mut terminal);
        let first = finder.state(&mut terminal);
        assert!(first.searching, "{first:?}");
        assert_eq!(first.total, 1, "the newest first");
        // Output keeps arriving between passes: the search still gets to the end.
        let mut passes = 1;
        while finder.state(&mut terminal).searching {
            terminal.write(b"\r\nmore needle");
            finder.mark_dirty();
            std::thread::sleep(FEED_INTERVAL);
            finder.work(&mut terminal);
            passes += 1;
            assert!(passes < 200, "{:?}", finder.state(&mut terminal));
        }
        assert!(passes > 10, "{passes} passes");
        finish(&mut finder, &mut terminal);
        assert_eq!(finder.state(&mut terminal).total, 2 + passes - 1);
    }

    #[test]
    fn history_trimmed_or_cleared_takes_its_matches_with_it() {
        let mut terminal = terminal(20, 3, "hit\nhit\n1\n2\n3\nhit");
        let mut finder = searched(&mut terminal, "hit", true);
        assert_eq!(finder.state(&mut terminal).total, 3);
        terminal.write(b"\x1b[3J");
        finder.mark_dirty();
        std::thread::sleep(FEED_INTERVAL);
        finish(&mut finder, &mut terminal);
        assert_eq!(finder.state(&mut terminal).total, 1);
        // Scrolled-off matches stay, resizes start over.
        terminal.write(b"\r\na\r\nb\r\nc\r\nd");
        terminal
            .resize(GridSize { cols: 10, rows: 4 }, 8, 16)
            .expect("resize");
        finder.mark_dirty();
        std::thread::sleep(FEED_INTERVAL);
        finish(&mut finder, &mut terminal);
        assert_eq!(finder.state(&mut terminal).total, 1);
        assert_eq!(finder.marks(&mut terminal).0.len(), 1);
    }

    #[test]
    fn next_and_previous_work_as_in_a_literal_search() {
        let mut text = "one x\ntwo x\n".to_owned();
        for line in 0..30 {
            let _ = writeln!(text, "{line}");
        }
        text.push_str("three x");
        let run = |regex: bool| {
            let mut terminal = terminal(20, 5, &text);
            let mut finder = searched(&mut terminal, "x", regex);
            let mut seen = Vec::new();
            for older in [true, true, true, true, false, false] {
                if older {
                    finder.next(&mut terminal);
                } else {
                    finder.previous(&mut terminal);
                }
                finish(&mut finder, &mut terminal);
                let selected: Vec<_> = finder
                    .highlights(&mut terminal)
                    .into_iter()
                    .filter(|m| m.selected)
                    .collect();
                assert_eq!(selected.len(), 1, "regex {regex}: on screen and marked");
                seen.push(finder.state(&mut terminal).selected);
            }
            seen
        };
        assert_eq!(run(true), run(false));
        assert_eq!(run(true)[..4], [Some(0), Some(1), Some(2), Some(0)]);
    }

    #[test]
    fn matches_move_up_as_old_history_is_trimmed() {
        let mut text = String::new();
        for line in 0..3000 {
            let _ = writeln!(text, "{}", if line % 100 == 0 { "hit" } else { "." });
        }
        let mut terminal = terminal(40, 5, "");
        terminal.set_scrollback_lines(2000);
        terminal.write(text.replace('\n', "\r\n").as_bytes());
        let mut finder = searched(&mut terminal, "hit", true);
        let before = terminal.scrollbar().total;
        terminal.write(text.replace('\n', "\r\n").as_bytes());
        assert!(
            terminal.scrollbar().total < before + 3000,
            "history was trimmed"
        );
        finder.mark_dirty();
        std::thread::sleep(FEED_INTERVAL);
        finish(&mut finder, &mut terminal);
        let kept = finder.marks(&mut terminal);
        terminal.end_search();
        let mut fresh = searched(&mut terminal, "hit", true);
        assert_eq!(kept, fresh.marks(&mut terminal));
    }

    /// What Use Selection for Find does: regex mode off, the selection searched as it is.
    #[test]
    fn selected_text_full_of_regex_syntax_is_found_after_regex_mode() {
        let mut terminal = terminal(40, 3, "call f(a[0]) + x.y$ | xzy");
        let mut finder = searched(&mut terminal, "c.ll", true);
        for selected in ["f(a[0])", "x.y$", "+ x.y$ |", "(", "a[0]) + x"] {
            finder.find(&mut terminal, selected, false);
            finish(&mut finder, &mut terminal);
            let state = finder.state(&mut terminal);
            assert!(!state.invalid && state.total == 1, "{selected}: {state:?}");
        }
    }

    #[test]
    fn ordinary_large_patterns_work_and_huge_ones_say_so() {
        let mut terminal = terminal(60, 3, &"a".repeat(55));
        let finder = searched(&mut terminal, r"\w{50}", true);
        let state = finder.state(&mut terminal);
        assert!(
            !state.invalid && !state.too_large && state.total == 1,
            "{state:?}"
        );
        terminal.end_search();
        let finder = searched(&mut terminal, r"\w{1000}{1000}", true);
        let state = finder.state(&mut terminal);
        assert!(
            state.too_large && !state.invalid && !state.searching,
            "{state:?}"
        );
    }

    #[test]
    fn a_literal_search_with_too_many_matches_marks_none() {
        for (lines, marked) in [(1000, 1000), (1001, 0)] {
            let text = vec!["eeeeeeeeee"; lines].join("\n");
            let mut terminal = terminal(20, 5, &text);
            let mut finder = searched(&mut terminal, "e", false);
            finder.next(&mut terminal);
            finish(&mut finder, &mut terminal);
            assert_eq!(finder.state(&mut terminal).total, lines * 10);
            let (rows, selected) = finder.marks(&mut terminal);
            assert_eq!((rows.len(), selected.is_some()), (marked, marked > 0));
        }
    }

    #[test]
    fn every_match_has_a_mark_in_both_modes() {
        // Enough rows for the history to span several of libghostty-vt's pages.
        let mut text = String::new();
        for line in 0..3000 {
            let _ = writeln!(text, "{}", if line % 500 == 7 { "mark" } else { "." });
        }
        text.push_str("mark");
        for regex in [false, true] {
            let mut terminal = terminal(200, 5, &text);
            terminal.set_scrollback_lines(100_000);
            let mut finder = searched(&mut terminal, "mark", regex);
            let (rows, selected) = finder.marks(&mut terminal);
            assert_eq!(
                rows,
                [7, 507, 1007, 1507, 2007, 2507, 3000],
                "regex {regex}"
            );
            assert_eq!(selected, None);
            finder.next(&mut terminal);
            finder.next(&mut terminal);
            finish(&mut finder, &mut terminal);
            assert_eq!(finder.marks(&mut terminal).1, Some(2507), "regex {regex}");
            // The marks don't depend on where the view is.
            terminal.scroll_viewport(ScrollTo::Top);
            assert_eq!(finder.marks(&mut terminal).0.len(), 7);
        }
    }

    #[test]
    fn too_many_marked_rows_are_thinned_to_the_cap() {
        let rows: Vec<u32> = (0..20_000).rev().collect();
        let thinned = thinned(rows, 20_000);
        assert!(thinned.len() <= MAX_MARK_ROWS && thinned.len() > MAX_MARK_ROWS / 2);
        assert_eq!(thinned[0], 0);
        assert!(thinned.is_sorted());
        assert_eq!(super::thinned(vec![5, 1, 5, 3], 10), [1, 3, 5]);
    }
}
