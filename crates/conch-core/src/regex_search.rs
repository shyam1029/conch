//! Regular-expression find. libghostty-vt's search is literal only, so this one reads the
//! terminal itself: soft-wrapped rows are joined into lines, matched, and placed back on cells.
//!
//! It works a few rows at a time on the IO thread, newest first. History rows don't change, so
//! each is read once (a tracked place says how far they've moved when old ones are trimmed);
//! the rows from the screen's top line down are read again whenever the terminal changed. A
//! resize, a switch of screen or an erased history starts over.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use conch_vt::{GridSize, ScrollTo, SearchMatch, Terminal, TrackedRef};
use regex::{Regex, RegexBuilder};

/// The most matches kept: the newest ones. Older ones are neither counted nor marked.
pub(crate) const MAX_MATCHES: usize = 10_000;
/// The most rows joined into one line.
// shortcut: a wrapped line longer than this (8,000 characters at 80 columns) is matched in
// pieces, so a match can't span two; raise it if real ones do.
const MAX_LINE_ROWS: u32 = 100;
/// History rows read in one pass.
const ROWS_PER_PASS: u32 = 256;
/// The most memory a compiled pattern, and its matching cache, may take (the first is the
/// `regex` crate's default). A pattern that needs more (such as `\w{1000}{1000}`) is refused.
const SIZE_LIMIT: usize = 10 << 20;
const DFA_SIZE_LIMIT: usize = 10 << 20;

/// A cell, as (row from the oldest scrollback line, column): ordered as text reads.
type Cell = (u32, u16);

#[derive(Debug, Clone, Copy)]
struct Found {
    start: Cell,
    /// The last cell, inclusive.
    end: Cell,
}

pub(crate) struct RegexSearch {
    pattern: String,
    /// `None`: nothing to search for, or a pattern that can't be used.
    regex: Option<Regex>,
    /// Why it can't.
    error: Option<regex::Error>,
    /// Matches in the history rows `scanned_from..scanned_to`, oldest first.
    history: VecDeque<Found>,
    scanned_from: u32,
    scanned_to: u32,
    /// Matches from `screen_line` down, oldest first.
    screen: Vec<Found>,
    /// The first row of the line at the top of the screen.
    screen_line: u32,
    /// Follows row `scanned_to - 1`, which was `anchor_row` when last looked.
    anchor: Option<TrackedRef>,
    anchor_row: u32,
    shape: Option<(GridSize, bool)>,
    /// The selected match's first cell.
    selected: Option<Cell>,
    /// The terminal changed since the screen was read.
    dirty: bool,
    last_read: Option<Instant>,
}

impl RegexSearch {
    pub(crate) fn new(pattern: &str) -> Self {
        let built = (!pattern.is_empty()).then(|| {
            RegexBuilder::new(pattern)
                .case_insensitive(true)
                .size_limit(SIZE_LIMIT)
                .dfa_size_limit(DFA_SIZE_LIMIT)
                .build()
        });
        let (regex, error) = match built {
            Some(Ok(regex)) => (Some(regex), None),
            Some(Err(error)) => (None, Some(error)),
            None => (None, None),
        };
        Self {
            pattern: pattern.to_owned(),
            regex,
            error,
            history: VecDeque::new(),
            scanned_from: 0,
            scanned_to: 0,
            screen: Vec::new(),
            screen_line: 0,
            anchor: None,
            anchor_row: 0,
            shape: None,
            selected: None,
            dirty: true,
            last_read: None,
        }
    }

    pub(crate) fn pattern(&self) -> &str {
        &self.pattern
    }

    /// The pattern isn't a regular expression.
    pub(crate) fn invalid(&self) -> bool {
        self.error.is_some() && !self.too_large()
    }

    /// Running the pattern would take more than [`SIZE_LIMIT`].
    pub(crate) fn too_large(&self) -> bool {
        matches!(self.error, Some(regex::Error::CompiledTooBig(_)))
    }

    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn full(&self) -> bool {
        self.history.len() + self.screen.len() >= MAX_MATCHES
    }

    /// There are rows left to read.
    pub(crate) fn searching(&self) -> bool {
        self.regex.is_some()
            && (self.last_read.is_none()
                || self.scanned_to < self.screen_line
                || (self.scanned_from > 0 && !self.full()))
    }

    /// When [`work`](Self::work) has something to do next.
    pub(crate) fn deadline(&self, interval: Duration) -> Option<Instant> {
        self.regex.as_ref()?;
        if self.dirty {
            Some(self.last_read.map_or_else(Instant::now, |at| at + interval))
        } else {
            self.searching().then(Instant::now)
        }
    }

    /// One bounded pass, unless the terminal changed less than `interval` ago (so a flood of
    /// output is read once per interval, not once per chunk). Returns whether it read.
    pub(crate) fn work(&mut self, terminal: &mut Terminal, interval: Duration) -> bool {
        let due = self.last_read.is_none_or(|at| at.elapsed() >= interval);
        if self.regex.is_none() || (self.dirty && !due) || !(self.dirty || self.searching()) {
            return false;
        }
        self.pass(terminal);
        true
    }

    fn pass(&mut self, terminal: &mut Terminal) {
        self.sync(terminal);
        let total = u32::try_from(terminal.scrollbar().total).unwrap_or(u32::MAX);
        if self.dirty {
            self.screen = self.scan(terminal, self.screen_line, total);
            keep_newest(&mut self.screen, MAX_MATCHES);
            self.dirty = false;
            self.last_read = Some(Instant::now());
        }
        if self.scanned_to < self.screen_line {
            // Rows that scrolled into the history since.
            let mut end = self
                .screen_line
                .min(self.scanned_to.saturating_add(ROWS_PER_PASS));
            // To the end of its line, but no further than where a long one is split anyway.
            let limit = self.screen_line.min(end.saturating_add(MAX_LINE_ROWS));
            while end < limit && terminal.row_continues(end) {
                end += 1;
            }
            let found = self.scan(terminal, self.scanned_to, end);
            self.history.extend(found);
            self.scanned_to = end;
        }
        // Older rows too, however fast new ones arrive.
        if self.scanned_from > 0 && !self.full() {
            let start = line_start(terminal, self.scanned_from.saturating_sub(ROWS_PER_PASS));
            for found in self
                .scan(terminal, start, self.scanned_from)
                .into_iter()
                .rev()
            {
                self.history.push_front(found);
            }
            self.scanned_from = start;
        }
        let room = MAX_MATCHES - self.screen.len();
        if self.history.len() > room {
            self.history.drain(..self.history.len() - room);
            // Nothing older is wanted any more: reading on would leave a gap.
            self.scanned_from = 0;
        }
        self.anchor = None;
        if self.scanned_to > self.scanned_from {
            self.anchor_row = self.scanned_to - 1;
            self.anchor = terminal.track_row(self.anchor_row);
        }
    }

    /// Catches what's been read up with the terminal: rows trimmed off the top move everything
    /// up; anything else that moves rows starts over.
    fn sync(&mut self, terminal: &Terminal) {
        let shape = Some((terminal.size(), terminal.alternate_screen()));
        let moved = self.anchor.as_ref().map(|anchor| {
            terminal
                .ref_point(anchor)
                .and_then(|at| self.anchor_row.checked_sub(at.y))
        });
        if self.shape != shape || moved == Some(None) {
            self.shape = shape;
            self.history.clear();
            self.screen.clear();
            self.anchor = None;
            self.scanned_from = 0;
            self.scanned_to = 0;
            self.selected = None;
            self.dirty = true;
        } else if let Some(Some(trimmed)) = moved
            && trimmed > 0
        {
            while self.history.front().is_some_and(|f| f.start.0 < trimmed) {
                self.history.pop_front();
            }
            for found in self.history.iter_mut().chain(&mut self.screen) {
                found.start.0 = found.start.0.saturating_sub(trimmed);
                found.end.0 = found.end.0.saturating_sub(trimmed);
            }
            self.selected = self
                .selected
                .and_then(|(row, col)| Some((row.checked_sub(trimmed)?, col)));
            self.scanned_from = self.scanned_from.saturating_sub(trimmed);
            self.scanned_to = self.scanned_to.saturating_sub(trimmed);
        }
        let rows = u32::try_from(terminal.scrollback_rows()).unwrap_or(u32::MAX);
        self.screen_line = line_start(terminal, rows);
        if self.scanned_to > self.screen_line {
            // A line in the history now carries on into the screen: read with the screen.
            while self
                .history
                .back()
                .is_some_and(|f| f.start.0 >= self.screen_line)
            {
                self.history.pop_back();
            }
            self.scanned_to = self.screen_line;
            self.scanned_from = self.scanned_from.min(self.screen_line);
        }
        if self.scanned_from == self.scanned_to {
            // Nothing kept: the newest history is read first.
            self.scanned_from = self.screen_line;
            self.scanned_to = self.screen_line;
        }
    }

    /// The matches in rows `start..end`, which begin and end lines.
    fn scan(&self, terminal: &Terminal, start: u32, end: u32) -> Vec<Found> {
        let Some(regex) = &self.regex else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut text = String::new();
        // Each character's byte offset in `text`, and its cells.
        let mut cells: Vec<(usize, Cell, bool)> = Vec::new();
        let mut row = start;
        while row < end {
            text.clear();
            cells.clear();
            let first = row;
            loop {
                for cell in terminal.row_cells(row) {
                    cells.push((text.len(), (row, cell.col), cell.wide));
                    text.push(cell.ch);
                }
                row += 1;
                if row >= end || row - first >= MAX_LINE_ROWS || !terminal.row_continues(row) {
                    break;
                }
            }
            // Blank cells after the text aren't part of the line (`$` means after the text).
            let line = text.trim_end_matches(' ');
            for found_at in regex.find_iter(line).filter(|m| !m.is_empty()) {
                let at = |byte: usize| cells[cells.partition_point(|c| c.0 <= byte) - 1];
                let (_, start, _) = at(found_at.start());
                let (_, (row, col), wide) = at(found_at.end() - 1);
                found.push(Found {
                    start,
                    end: (row, col + u16::from(wide)),
                });
            }
        }
        found
    }

    pub(crate) fn total(&self) -> usize {
        self.history.len() + self.screen.len()
    }

    fn all(&self) -> impl DoubleEndedIterator<Item = &Found> {
        self.history.iter().chain(&self.screen)
    }

    /// The selected match's place, oldest first.
    fn position(&self) -> Option<usize> {
        let selected = self.selected?;
        self.all().position(|f| f.start == selected)
    }

    /// The selected match's place, newest first.
    pub(crate) fn selected_index(&self) -> Option<usize> {
        self.position().map(|at| self.total() - 1 - at)
    }

    /// Selects the next older (or newer) match, wrapping, and scrolls to it.
    pub(crate) fn select(&mut self, terminal: &mut Terminal, older: bool) {
        if self.regex.is_none() {
            return;
        }
        if self.dirty {
            self.pass(terminal);
        }
        let total = self.total();
        if total == 0 {
            return;
        }
        let at = match (self.position(), older) {
            (Some(0) | None, true) => total - 1,
            (Some(at), true) => at - 1,
            (Some(at), false) => (at + 1) % total,
            (None, false) => 0,
        };
        let Some(found) = self.all().nth(at).copied() else {
            return;
        };
        self.selected = Some(found.start);
        let bar = terminal.scrollbar();
        let row = u64::from(found.start.0);
        if row < bar.offset || row >= bar.offset + bar.len {
            // To the middle of the screen.
            let delta = i128::from(row) - i128::from(bar.len / 2) - i128::from(bar.offset);
            terminal.scroll_viewport(ScrollTo::Delta(isize::try_from(delta).unwrap_or(0)));
        }
    }

    /// The matches on screen, in viewport cells.
    pub(crate) fn viewport_matches(&mut self, terminal: &Terminal) -> Vec<SearchMatch> {
        // Trimmed rows since the last pass would put the highlights on the wrong ones.
        self.sync(terminal);
        let bar = terminal.scrollbar();
        let size = terminal.size();
        let top = u32::try_from(bar.offset).unwrap_or(u32::MAX);
        let bottom = top.saturating_add(u32::from(size.rows));
        let place = |(row, col): Cell| u16::try_from(row - top).ok().map(|row| (col, row));
        let first = self.history.partition_point(|f| f.end.0 < top);
        self.history
            .range(first..)
            .chain(&self.screen)
            .filter(|f| f.end.0 >= top && f.start.0 < bottom)
            .filter_map(|f| {
                // A match that runs off the screen is cut to what shows.
                let start = if f.start.0 < top {
                    (0, 0)
                } else {
                    place(f.start)?
                };
                let end = if f.end.0 >= bottom {
                    (size.cols.saturating_sub(1), size.rows.saturating_sub(1))
                } else {
                    place(f.end)?
                };
                Some(SearchMatch {
                    start,
                    end,
                    selected: self.selected == Some(f.start),
                })
            })
            .collect()
    }

    /// The row of every match, and of the selected one.
    pub(crate) fn match_rows(&mut self, terminal: &Terminal) -> (Vec<u32>, Option<u32>) {
        self.sync(terminal);
        (
            self.all().map(|f| f.start.0).collect(),
            self.position().and(self.selected).map(|(row, _)| row),
        )
    }
}

fn keep_newest(found: &mut Vec<Found>, most: usize) {
    found.drain(..found.len().saturating_sub(most));
}

/// The first row of the line `row` is part of (within [`MAX_LINE_ROWS`]).
fn line_start(terminal: &Terminal, mut row: u32) -> u32 {
    let from = row;
    while row > 0 && from - row < MAX_LINE_ROWS && terminal.row_continues(row) {
        row -= 1;
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_giant_wrapped_line_is_read_in_bounded_passes() {
        let mut terminal = Terminal::new(80, 5).expect("terminal");
        terminal.set_scrollback_lines(100_000);
        terminal.write(b"start\r\n1\r\n2\r\n3\r\n4\r\n5\r\n");
        let mut search = RegexSearch::new("needle");
        while search.searching() {
            search.work(&mut terminal, Duration::ZERO);
        }
        // One line of 4,000 rows scrolls into the history between two passes.
        terminal.write("x".repeat(80 * 4000).as_bytes());
        terminal.write(b"needle\r\n1\r\n2\r\n3\r\n4\r\n5\r\n");
        search.mark_dirty();
        let mut passes = 0;
        loop {
            let before = search.scanned_to;
            search.work(&mut terminal, Duration::ZERO);
            let read = search.scanned_to.saturating_sub(before);
            assert!(
                read <= ROWS_PER_PASS + MAX_LINE_ROWS,
                "{read} rows in one pass"
            );
            passes += 1;
            if !search.searching() {
                break;
            }
        }
        assert!(passes >= 4000 / (ROWS_PER_PASS + MAX_LINE_ROWS), "{passes}");
        assert_eq!(search.total(), 1);
    }
}
