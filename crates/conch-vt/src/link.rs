//! Links on screen: OSC 8 hyperlinks, and URLs written as plain text.

use std::ops::Range;
use std::ptr;

use conch_vt_sys as sys;

use crate::selection::grid_ref;
use crate::{Error, MouseGeometry, Terminal};

/// The most rows of one wrapped line read on each side of the pointer.
// shortcut: a URL longer than this (8,000 characters at 80 columns) isn't a link; raise it if
// real ones are. A line of megabytes must not be read on every mouse move.
const MAX_LINK_ROWS: u32 = 100;
/// The longest hyperlink URI read; longer ones aren't links.
const MAX_URI_BYTES: usize = 64 * 1024;
/// The schemes recognised in plain text.
const SCHEMES: [&str; 4] = ["https://", "http://", "mailto:", "file://"];

/// A link on the visible screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Where it points: the hyperlink's URI (OSC 8), or the URL as written.
    pub url: String,
    /// A hyperlink's visible text, which needn't have anything to do with where it points;
    /// `None` for a URL written as text.
    pub shown: Option<String>,
    /// Its first cell on screen (column, row).
    pub start: (u16, u16),
    /// Its last cell on screen, inclusive; the cells between may wrap over several rows.
    pub end: (u16, u16),
}

/// One codepoint of a row's text and the cell it's in (rows count from the oldest scrollback).
#[derive(Debug, Clone, Copy)]
pub struct Placed {
    pub ch: char,
    pub col: u16,
    /// The row, counted from the oldest scrollback line.
    pub row: u32,
    /// The character takes this cell and the next.
    pub wide: bool,
    /// Part of a prompt (from the shell's OSC 133 marks), not typed or printed by a command.
    pub(crate) prompt: bool,
}

impl Terminal {
    /// The link under (`x`, `y`) pixels from the view's top-left: a hyperlink the program made
    /// (OSC 8), otherwise a URL in the text, followed over soft-wrapped rows.
    pub fn link_at(&self, geometry: MouseGeometry, x: f32, y: f32) -> Option<Link> {
        let point = self.screen_point_at(geometry, x, y)?;
        let mut first = point.y;
        while first > 0
            && point.y - first < MAX_LINK_ROWS
            && self.row_flag(first, sys::GHOSTTY_ROW_DATA_WRAP_CONTINUATION)
        {
            first -= 1;
        }
        let mut last = point.y;
        while last - point.y < MAX_LINK_ROWS && self.row_flag(last, sys::GHOSTTY_ROW_DATA_WRAP) {
            last += 1;
        }
        let cells: Vec<Placed> = (first..=last).flat_map(|row| self.row_cells(row)).collect();
        let at = cells.iter().position(|cell| {
            cell.row == point.y && (cell.col..=cell.col + u16::from(cell.wide)).contains(&point.x)
        })?;
        let (url, shown, range) = if let Some(uri) = self.hyperlink(cells[at].col, cells[at].row) {
            let same = |cell: &&Placed| self.hyperlink(cell.col, cell.row).as_ref() == Some(&uri);
            let start = at - cells[..at].iter().rev().take_while(same).count();
            let end = at + cells[at..].iter().take_while(same).count();
            let shown = cells[start..end].iter().map(|cell| cell.ch).collect();
            (uri, Some(shown), start..end)
        } else {
            let chars: Vec<char> = cells.iter().map(|cell| cell.ch).collect();
            let range = find_url(&chars, at)?;
            // Cut off by the row limit: opening part of a URL would go somewhere else.
            let cut_before =
                range.start == 0 && self.row_flag(first, sys::GHOSTTY_ROW_DATA_WRAP_CONTINUATION);
            let cut_after =
                range.end == chars.len() && self.row_flag(last, sys::GHOSTTY_ROW_DATA_WRAP);
            if cut_before || cut_after {
                return None;
            }
            (chars[range.clone()].iter().collect(), None, range)
        };
        self.on_screen(url, shown, &cells[range])
    }

    /// The link over `cells`, clipped to the rows on screen.
    fn on_screen(&self, url: String, shown: Option<String>, cells: &[Placed]) -> Option<Link> {
        let size = self.size();
        let top = u32::try_from(self.scrollbar().offset).ok()?;
        let clip = |col: u16, row: u32| match u16::try_from(row.checked_sub(top)?) {
            Ok(row) if row < size.rows => Some((col, row)),
            _ => None,
        };
        let (first, last) = (cells.first()?, cells.last()?);
        let bottom_right = (size.cols.checked_sub(1)?, size.rows.checked_sub(1)?);
        Some(Link {
            url,
            shown,
            start: clip(first.col, first.row).unwrap_or((0, 0)),
            end: clip(last.col + u16::from(last.wide), last.row).unwrap_or(bottom_right),
        })
    }

    /// Whether `row` (counted from the oldest scrollback line) carries on the line above it,
    /// which wrapped.
    pub fn row_continues(&self, row: u32) -> bool {
        self.row_flag(row, sys::GHOSTTY_ROW_DATA_WRAP_CONTINUATION)
    }

    /// A row's soft-wrap flag (`data` is `WRAP` or `WRAP_CONTINUATION`).
    pub(crate) fn row_flag(&self, row: u32, data: sys::GhosttyRowData) -> bool {
        let Some(cell) = grid_ref(self, sys::GHOSTTY_POINT_TAG_SCREEN, 0, row) else {
            return false;
        };
        let mut raw: sys::GhosttyRow = 0;
        // SAFETY: `cell` was just resolved and nothing has changed the terminal since (`&self`);
        // `raw` is a valid out location.
        if unsafe { sys::ghostty_grid_ref_row(&raw const cell, &raw mut raw) }
            != sys::GHOSTTY_SUCCESS
        {
            return false;
        }
        let mut flag = false;
        // SAFETY: WRAP and WRAP_CONTINUATION are documented with output type `bool *`.
        let code = unsafe { sys::ghostty_row_get(raw, data, (&raw mut flag).cast()) };
        Error::check(code).is_ok() && flag
    }

    /// The text of `row` (counted from the oldest scrollback line), a space for each empty
    /// cell; a wide character appears once, in its first cell. Empty past the last row.
    pub fn row_cells(&self, row: u32) -> Vec<Placed> {
        let mut cells = Vec::new();
        // Resolved once for the row: finding a row in a long history means walking it.
        let Some(mut cell) = grid_ref(self, sys::GHOSTTY_POINT_TAG_SCREEN, 0, row) else {
            return cells;
        };
        for col in 0..self.size().cols {
            // The same row's other cells differ only in the column.
            cell.x = col;
            let mut raw: sys::GhosttyCell = 0;
            let mut wide: sys::GhosttyCellWide = sys::GHOSTTY_CELL_WIDE_NARROW;
            let mut content: sys::GhosttyCellSemanticContent = sys::GHOSTTY_CELL_SEMANTIC_OUTPUT;
            let mut codepoints = [0_u32; 16];
            let mut len = 0;
            // SAFETY: `cell` was just resolved (`&self`: unchanged since); each out pointer is a
            // live value of the documented type, and `codepoints` holds the length given.
            unsafe {
                if sys::ghostty_grid_ref_cell(&raw const cell, &raw mut raw) == sys::GHOSTTY_SUCCESS
                {
                    sys::ghostty_cell_get(raw, sys::GHOSTTY_CELL_DATA_WIDE, (&raw mut wide).cast());
                    sys::ghostty_cell_get(
                        raw,
                        sys::GHOSTTY_CELL_DATA_SEMANTIC_CONTENT,
                        (&raw mut content).cast(),
                    );
                }
                if sys::ghostty_grid_ref_graphemes(
                    &raw const cell,
                    codepoints.as_mut_ptr(),
                    codepoints.len(),
                    &raw mut len,
                ) != sys::GHOSTTY_SUCCESS
                {
                    len = 0;
                }
            }
            if wide == sys::GHOSTTY_CELL_WIDE_SPACER_TAIL
                || wide == sys::GHOSTTY_CELL_WIDE_SPACER_HEAD
            {
                continue;
            }
            let placed = |ch| Placed {
                ch,
                col,
                row,
                wide: wide == sys::GHOSTTY_CELL_WIDE_WIDE,
                prompt: content == sys::GHOSTTY_CELL_SEMANTIC_PROMPT,
            };
            if len == 0 {
                cells.push(placed(' '));
            }
            cells.extend(
                codepoints[..len.min(codepoints.len())]
                    .iter()
                    .map(|&c| placed(char::from_u32(c).unwrap_or(' '))),
            );
        }
        cells
    }

    /// The URI of the hyperlink (OSC 8) a cell is part of.
    fn hyperlink(&self, col: u16, row: u32) -> Option<String> {
        let cell = grid_ref(self, sys::GHOSTTY_POINT_TAG_SCREEN, col, row)?;
        let mut len = 0;
        // SAFETY: `cell` was just resolved (`&self`: unchanged since); a NULL buffer of length 0
        // asks for the size, written to `len`.
        let code = unsafe {
            sys::ghostty_grid_ref_hyperlink_uri(&raw const cell, ptr::null_mut(), 0, &raw mut len)
        };
        if code != sys::GHOSTTY_OUT_OF_SPACE || len > MAX_URI_BYTES {
            return None;
        }
        let mut uri = vec![0_u8; len];
        // SAFETY: as above; `uri` is writable for `uri.len()` bytes.
        let code = unsafe {
            sys::ghostty_grid_ref_hyperlink_uri(
                &raw const cell,
                uri.as_mut_ptr(),
                uri.len(),
                &raw mut len,
            )
        };
        Error::check(code).ok()?;
        uri.truncate(len);
        String::from_utf8(uri).ok()
    }
}

/// Characters that end a URL: space, controls, those a URL can't contain, and box drawing
/// (the frames full-screen programs draw right against text).
fn ends_url(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || "\"<>\\^`{|}".contains(c)
        || ('\u{2500}'..='\u{259f}').contains(&c)
}

/// The length of the scheme `chars` starts with, in any case.
fn scheme_len(chars: &[char]) -> Option<usize> {
    SCHEMES
        .iter()
        .find(|scheme| {
            chars.len() >= scheme.len()
                && chars
                    .iter()
                    .zip(scheme.chars())
                    .all(|(c, wanted)| c.to_ascii_lowercase() == wanted)
        })
        .map(|scheme| scheme.len())
}

/// `url` without the punctuation of the sentence around it: trailing marks, and closing
/// brackets that nothing inside it opened (so a Wikipedia link keeps its parentheses).
fn trimmed(mut url: &[char]) -> &[char] {
    while let Some((&last, rest)) = url.split_last() {
        let count = |wanted| url.iter().filter(|&&c| c == wanted).count();
        let unbalanced = match last {
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => false,
        };
        if !unbalanced && !".,;:!?'".contains(last) {
            break;
        }
        url = rest;
    }
    url
}

/// The URL in `chars` that covers position `at`, as a range of positions.
fn find_url(chars: &[char], at: usize) -> Option<Range<usize>> {
    let mut start = 0;
    while start <= at && start < chars.len() {
        // Not in the middle of a word (`xhttp://`).
        let boundary = start == 0 || !chars[start - 1].is_ascii_alphanumeric();
        if let Some(scheme) = scheme_len(&chars[start..]).filter(|_| boundary) {
            let length = chars[start..].iter().take_while(|&&c| !ends_url(c)).count();
            let url = trimmed(&chars[start..start + length]);
            if url.len() > scheme {
                let end = start + url.len();
                if at < end {
                    return Some(start..end);
                }
                start = end;
                continue;
            }
        }
        start += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The URL found under the first character of `point` in `text`.
    fn under(text: &str, point: &str) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        let at = text[..text.find(point).expect("point in text")]
            .chars()
            .count();
        find_url(&chars, at).map(|range| chars[range].iter().collect())
    }

    /// The URL found under the scheme's colon.
    fn url(text: &str) -> Option<String> {
        under(text, ":")
    }

    fn is(text: &str, wanted: &str) {
        assert_eq!(url(text).as_deref(), Some(wanted), "in {text:?}");
    }

    const GEOMETRY: MouseGeometry = MouseGeometry {
        width: 200,
        height: 80,
        cell_width: 10,
        cell_height: 20,
        padding: 0,
    };

    /// The link under cell (`col`, `row`) of a 20 x 4 terminal that was written `bytes`.
    fn at(bytes: &str, col: u16, row: u16) -> Option<Link> {
        let mut terminal = Terminal::new(20, 4).expect("terminal");
        terminal.write(bytes.as_bytes());
        terminal.link_at(
            GEOMETRY,
            f32::from(col) * 10.0 + 5.0,
            f32::from(row) * 20.0 + 10.0,
        )
    }

    fn link(url: &str, start: (u16, u16), end: (u16, u16)) -> Link {
        Link {
            url: url.to_owned(),
            shown: None,
            start,
            end,
        }
    }

    #[test]
    fn a_hyperlink_is_found_with_all_its_cells() {
        let bytes = "go \x1b]8;;https://a.example/x\x1b\\the docs\x1b]8;;\x1b\\ now";
        let found = Some(Link {
            shown: Some("the docs".to_owned()),
            ..link("https://a.example/x", (3, 0), (10, 0))
        });
        assert_eq!(at(bytes, 3, 0), found);
        assert_eq!(at(bytes, 6, 0), found, "a space inside it");
        assert_eq!(at(bytes, 2, 0), None);
        assert_eq!(at(bytes, 11, 0), None);
    }

    #[test]
    fn a_hyperlink_wraps_and_wins_over_the_text_it_covers() {
        let bytes = "\x1b]8;;file:///t\x07http://shown.example/abcdef\x1b]8;;\x07";
        let found = Some(Link {
            shown: Some("http://shown.example/abcdef".to_owned()),
            ..link("file:///t", (0, 0), (6, 1))
        });
        assert_eq!(at(bytes, 2, 0), found);
        assert_eq!(at(bytes, 2, 1), found);
    }

    #[test]
    fn a_url_wrapped_over_rows_is_one_link() {
        let bytes = "see http://a.example/abcdefghij ok";
        let found = Some(link("http://a.example/abcdefghij", (4, 0), (10, 1)));
        assert_eq!(at(bytes, 6, 0), found);
        assert_eq!(at(bytes, 0, 1), found);
        assert_eq!(at(bytes, 12, 1), None);
        // Rows that only happen to follow each other are not joined.
        assert_eq!(
            at("http://a.example/abc\r\ndef", 0, 0),
            Some(link("http://a.example/abc", (0, 0), (19, 0)))
        );
        assert_eq!(at("http://a.example/abc\r\ndef", 0, 1), None);
    }

    #[test]
    fn wide_characters_count_both_their_cells() {
        let found = Some(link("http://a.example/日本", (3, 0), (3, 1)));
        let bytes = "日 http://a.example/日本";
        assert_eq!(at(bytes, 19, 0), found);
        assert_eq!(
            at(bytes, 1, 1),
            found,
            "the second half of a wide character"
        );
        assert_eq!(at(bytes, 0, 0), None);
    }

    #[test]
    fn a_link_partly_scrolled_off_is_read_whole() {
        let bytes = "http://a.example/abcdefghij\r\n1\r\n2\r\n3";
        assert_eq!(
            at(bytes, 1, 0),
            Some(link("http://a.example/abcdefghij", (0, 0), (6, 0)))
        );
    }

    #[test]
    fn each_scheme_is_found_in_any_case() {
        is("see http://a.example now", "http://a.example");
        is("https://a.example", "https://a.example");
        is("write mailto:me@a.example!", "mailto:me@a.example");
        is("open file:///tmp/a.txt", "file:///tmp/a.txt");
        is("HTTPS://A.EXAMPLE/X", "HTTPS://A.EXAMPLE/X");
    }

    #[test]
    fn other_text_is_not_a_link() {
        for text in [
            "ftp://a.example",
            "http:/a.example",
            "https:// then",
            "mailto: then",
            "xhttp://a.example",
            "note: see",
        ] {
            assert_eq!(url(text), None, "{text:?}");
        }
        assert_eq!(under("go http://a.example now", "go"), None);
        assert_eq!(under("go http://a.example now", "now"), None);
        assert_eq!(
            under("http://a.example, b", ","),
            None,
            "stripped punctuation"
        );
    }

    #[test]
    fn trailing_punctuation_is_not_part_of_it() {
        for end in [
            ".", ",", ";", ":", "!", "?", "'", "\"", "...", ").", "]", "}", ">", "',",
        ] {
            is(
                &format!("http://a.example/x{end} next"),
                "http://a.example/x",
            );
        }
    }

    #[test]
    fn brackets_stay_when_they_are_balanced() {
        is(
            "(https://en.wikipedia.org/wiki/Rust_(language))",
            "https://en.wikipedia.org/wiki/Rust_(language)",
        );
        is("https://a.example/(x)/[y]", "https://a.example/(x)/[y]");
        is("[https://a.example/x]", "https://a.example/x");
        is("<https://a.example/x>", "https://a.example/x");
        is("\"https://a.example/x\"", "https://a.example/x");
    }

    #[test]
    fn hosts_ports_queries_and_non_ascii() {
        is("http://[::1]:8080/a", "http://[::1]:8080/a");
        is("http://[2001:db8::1]", "http://[2001:db8::1]");
        is(
            "http://localhost:3000/s?q=a+b&x=%20#top",
            "http://localhost:3000/s?q=a+b&x=%20#top",
        );
        is(
            "https://ex.example/café/日本",
            "https://ex.example/café/日本",
        );
        is("見てhttps://a.example", "https://a.example");
    }

    #[test]
    fn characters_that_cannot_be_in_a_url_end_it() {
        for end in [
            " ", "\t", "<", ">", "\"", "`", "|", "\\", "^", "{", "}", "│", "\u{7}",
        ] {
            is(&format!("http://a.example/x{end}y"), "http://a.example/x");
        }
    }

    #[test]
    fn the_url_under_the_pointer_is_the_one_found() {
        let text = "http://one.example http://two.example/?u=http://three.example";
        assert_eq!(under(text, "one").as_deref(), Some("http://one.example"));
        assert_eq!(
            under(text, "three").as_deref(),
            Some("http://two.example/?u=http://three.example"),
            "a URL inside another's query belongs to it"
        );
    }
}
