//! The render thread's own copy of the screen, so the render state can go back to the IO thread
//! as soon as the changed rows are copied (M1 T2's hand-off).

use conch_vt::{CellWidth, Colors, Cursor, Dirty, GridSize, RenderState, Rgb, Style};

/// One cell, as the renderer needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridCell {
    /// The grapheme (empty for a blank cell or a wide character's spacer).
    pub text: String,
    /// Own foreground colour, or `None` for the default.
    pub fg: Option<Rgb>,
    /// Own background colour, or `None` for the default.
    pub bg: Option<Rgb>,
    /// Text attributes.
    pub style: Style,
    /// Wide-character role.
    pub width: CellWidth,
    /// Inside the selection.
    pub selected: bool,
}

impl Default for GridCell {
    fn default() -> Self {
        Self {
            text: String::new(),
            fg: None,
            bg: None,
            style: Style::default(),
            width: CellWidth::Narrow,
            selected: false,
        }
    }
}

/// A copy of the visible screen, updated row by row from the render state.
#[derive(Debug, Clone)]
pub struct CellGrid {
    size: GridSize,
    /// Row-major, `cols × rows`.
    cells: Vec<GridCell>,
    cursor: Cursor,
    colors: Colors,
}

impl CellGrid {
    /// An empty 0 × 0 grid; the first [`update`](Self::update) sizes it.
    pub fn new() -> Self {
        Self {
            size: GridSize { cols: 0, rows: 0 },
            cells: Vec::new(),
            cursor: Cursor {
                visible: false,
                blinking: false,
                style: conch_vt::CursorStyle::Block,
                position: None,
            },
            colors: Colors {
                background: Rgb::default(),
                foreground: Rgb {
                    r: 255,
                    g: 255,
                    b: 255,
                },
                cursor: None,
                red: Rgb::default(),
                green: Rgb::default(),
            },
        }
    }

    /// Copies what changed in `state` (after its `end_update`) and marks it clean. Call it before
    /// handing the state back; it doesn't keep any reference to the state.
    pub fn update(&mut self, state: &mut RenderState) {
        let size = state.size();
        let resized = size != self.size;
        if resized {
            self.size = size;
            let count = usize::from(size.cols) * usize::from(size.rows);
            self.cells.clear();
            self.cells.resize(count, GridCell::default());
        }
        self.cursor = state.cursor();
        self.colors = state.colors();
        if resized || state.dirty() != Dirty::Clean {
            // After a resize every row is copied, whatever the dirty state says.
            self.copy_rows(state, resized);
        }
        state.mark_clean();
    }

    fn copy_rows(&mut self, state: &mut RenderState, all: bool) {
        let cols = usize::from(self.size.cols);
        let mut codepoints = Vec::new();
        let mut rows = state.rows();
        // `next_dirty` visits every row after a full update, otherwise only the changed ones.
        while let Some(mut row) = if all { rows.next() } else { rows.next_dirty() } {
            let y = usize::from(row.y());
            let Some(line) = self.cells.get_mut(y * cols..(y + 1) * cols) else {
                continue;
            };
            let mut cells = row.cells();
            let mut x = 0;
            while let Some(cell) = cells.next() {
                let Some(target) = line.get_mut(x) else {
                    break;
                };
                cell.codepoints(&mut codepoints);
                target.text.clear();
                target
                    .text
                    .extend(codepoints.iter().filter_map(|&cp| char::from_u32(cp)));
                target.fg = cell.fg();
                target.bg = cell.bg();
                target.style = cell.style();
                target.width = cell.width();
                target.selected = cell.selected();
                x += 1;
            }
            // A row reported shorter than the grid leaves no stale cells behind.
            for stale in line.iter_mut().skip(x) {
                *stale = GridCell::default();
            }
        }
    }

    /// Size in cells.
    pub fn size(&self) -> GridSize {
        self.size
    }

    /// The cell at column `x`, row `y`.
    ///
    /// # Panics
    ///
    /// If `x` or `y` is outside the grid.
    pub fn cell(&self, x: u16, y: u16) -> &GridCell {
        assert!(
            x < self.size.cols && y < self.size.rows,
            "({x}, {y}) outside the grid"
        );
        &self.cells[usize::from(y) * usize::from(self.size.cols) + usize::from(x)]
    }

    /// The cursor at the last update.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// The default colours at the last update.
    pub fn colors(&self) -> Colors {
        self.colors
    }
}

impl Default for CellGrid {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use conch_vt::{CellWidth, Dirty, GridSize, Terminal};

    use super::*;

    fn grid_after(
        cols: u16,
        rows: u16,
        input: &[u8],
    ) -> (Terminal, conch_vt::RenderState, CellGrid) {
        let mut terminal = Terminal::new(cols, rows).expect("terminal");
        terminal.write(input);
        let state = terminal.take_render_state().expect("render state");
        let mut state = state.update(&mut terminal).expect("update");
        let mut grid = CellGrid::new();
        grid.update(&mut state);
        (terminal, state, grid)
    }

    #[test]
    fn copies_text_and_attributes() {
        let (_t, _s, grid) = grid_after(10, 3, b"\x1b[1;31mhi\x1b[0m!");
        assert_eq!(grid.size(), GridSize { cols: 10, rows: 3 });
        let h = grid.cell(0, 0);
        assert_eq!(h.text, "h");
        assert!(h.style.bold());
        assert!(h.fg.is_some());
        assert_eq!(grid.cell(2, 0).text, "!");
        assert!(!grid.cell(2, 0).style.bold());
        assert_eq!(grid.cell(5, 1).text, "", "empty cell");
    }

    #[test]
    fn partial_updates_keep_the_rows_that_did_not_change() {
        let (mut terminal, state, mut grid) = grid_after(10, 4, b"top");
        terminal.write(b"\x1b[3;1Hthird");
        let mut state = state.update(&mut terminal).expect("update");
        assert_eq!(state.dirty(), Dirty::Partial);
        grid.update(&mut state);
        assert_eq!(grid.cell(0, 0).text, "t", "untouched row kept");
        assert_eq!(grid.cell(0, 2).text, "t", "changed row copied");
        assert_eq!(grid.cell(4, 2).text, "d");
    }

    #[test]
    fn update_marks_the_state_clean() {
        let (mut terminal, state, _grid) = grid_after(10, 3, b"x");
        let state = state.update(&mut terminal).expect("update");
        assert_eq!(
            state.dirty(),
            Dirty::Clean,
            "nothing changed since the grid copied it"
        );
    }

    #[test]
    fn resizing_reallocates_the_grid() {
        let (mut terminal, state, mut grid) = grid_after(10, 3, b"x");
        terminal
            .resize(GridSize { cols: 20, rows: 5 }, 8, 16)
            .expect("resize");
        let mut state = state.update(&mut terminal).expect("update");
        grid.update(&mut state);
        assert_eq!(grid.size(), GridSize { cols: 20, rows: 5 });
        assert_eq!(grid.cell(19, 4).text, "");
    }

    #[test]
    fn wide_characters_and_their_spacers_are_recorded() {
        let (_t, _s, grid) = grid_after(10, 2, "世".as_bytes());
        assert_eq!(grid.cell(0, 0).width, CellWidth::Wide);
        assert_eq!(grid.cell(0, 0).text, "世");
        assert_eq!(grid.cell(1, 0).width, CellWidth::SpacerTail);
    }

    #[test]
    fn shrinking_copies_every_row_again() {
        let (mut terminal, state, mut grid) = grid_after(10, 4, b"one\r\ntwo\r\nthree");
        terminal
            .resize(GridSize { cols: 6, rows: 3 }, 8, 16)
            .expect("resize");
        let mut state = state.update(&mut terminal).expect("update");
        grid.update(&mut state);
        assert_eq!(grid.size(), GridSize { cols: 6, rows: 3 });
        let row = |y| {
            (0..6)
                .map(|x| grid.cell(x, y).text.clone())
                .collect::<String>()
        };
        assert!(
            row(0).starts_with("one") && row(2).starts_with("three"),
            "{}|{}",
            row(0),
            row(2)
        );
    }

    #[test]
    fn cursor_and_colours_are_copied() {
        let (_t, _s, grid) = grid_after(10, 2, b"ab\x1b]11;#102030\x07");
        assert_eq!(grid.cursor().position.map(|p| (p.x, p.y)), Some((2, 0)));
        assert_eq!(
            grid.colors().background,
            conch_vt::Rgb {
                r: 0x10,
                g: 0x20,
                b: 0x30
            }
        );
    }
}
