//! Building one frame's GPU instances from the cell grid and the glyph cache.

#![allow(
    clippy::cast_precision_loss,
    reason = "pixel coordinates and sizes are far below 2^24, so they're exact in f32"
)]

use bytemuck::{Pod, Zeroable};
use std::collections::HashMap;

use conch_font::{AtlasFormat, CellMetrics, FontStyle, GlyphCache, GlyphSource};
use conch_vt::{BlockStatus, CellWidth, Colors, CommandBlock, CursorStyle, Rgb, Underline};

use crate::grid::{CellGrid, GridCell};

/// A solid rectangle: a cell background, an underline, a strikethrough or part of the cursor.
/// Pixels from the terminal area's top-left, y down; colour is sRGB with straight alpha.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct RectInstance {
    /// Top-left corner.
    pub origin: [f32; 2],
    /// Width and height.
    pub size: [f32; 2],
    /// Colour.
    pub color: [f32; 4],
}

/// A glyph quad: `atlas_size` pixels at `atlas_origin` in the atlas, drawn as `size` pixels at
/// `origin` (the two sizes differ only for colour glyphs scaled into their cells).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GlyphInstance {
    /// Top-left corner on screen.
    pub origin: [f32; 2],
    /// Size on screen.
    pub size: [f32; 2],
    /// Top-left corner in the atlas, in atlas pixels.
    pub atlas_origin: [f32; 2],
    /// Size in the atlas, in atlas pixels.
    pub atlas_size: [f32; 2],
    /// Text colour (coverage glyphs are tinted with it; colour glyphs use only its alpha).
    pub color: [f32; 4],
    /// [`COVERAGE`](Self::COVERAGE) (gray atlas) or [`COLOR`](Self::COLOR) (BGRA atlas).
    pub kind: u32,
    /// Unused; pads the instance to 64 bytes. Always zero.
    pub reserved: [u32; 3],
}

impl GlyphInstance {
    /// Sampled from the gray coverage atlas and tinted with `color`.
    pub const COVERAGE: u32 = 0;
    /// Sampled from the colour atlas as is.
    pub const COLOR: u32 = 1;
}

/// One frame's drawing: clear to `clear_color`, draw `rects`, then `glyphs`.
#[derive(Debug, Clone, Default)]
pub struct Frame {
    /// The terminal's default background.
    pub clear_color: [f32; 4],
    /// Backgrounds, decorations and the cursor, in drawing order.
    pub rects: Vec<RectInstance>,
    /// Glyph quads.
    pub glyphs: Vec<GlyphInstance>,
    /// Some glyphs were skipped (a full atlas): draw another frame soon even if nothing changes.
    pub needs_redraw: bool,
    /// Where the cursor's cell is (`[x, y, width, height]` in pixels, two cells wide on a wide
    /// character), whether or not the cursor is drawn: the input method places its candidate
    /// window there.
    pub cursor_cell: Option<[f32; 4]>,
}

/// Per-frame drawing options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameOptions {
    /// Blink phase: `false` hides a blinking cursor for this frame (keep `true` for a steady one).
    pub cursor_blink_on: bool,
    /// Whether the window has keyboard focus; unfocused windows show a hollow block cursor.
    pub focused: bool,
    /// Where the terminal area's top-left is in the drawable, in pixels (the padding); rounded to
    /// whole pixels.
    pub origin: [f32; 2],
    /// Pixels per point, for marks sized in points.
    pub scale: f32,
    /// The drawable's width in pixels, for marks across all of it (0: just the text and the
    /// padding on both sides).
    pub width: f32,
}

impl Default for FrameOptions {
    fn default() -> Self {
        Self {
            cursor_blink_on: true,
            focused: true,
            origin: [0.0, 0.0],
            scale: 1.0,
            width: 0.0,
        }
    }
}

/// The most composition text kept (see [`FrameBuilder::set_preedit`]): more than a row of the
/// widest terminal can show, so nothing visible is lost.
pub const MAX_PREEDIT_CHARS: usize = 1024;

/// Builds frames, reusing its buffers between them.
#[derive(Debug)]
pub struct FrameBuilder {
    cell: CellMetrics,
    frame: Frame,
    /// Text being composed with an input method, drawn over the cells at the cursor.
    preedit: String,
    /// The theme's colours the renderer applies itself.
    theme: ThemeOverrides,
    /// Search matches on screen (from the find bar).
    search: Vec<conch_vt::SearchMatch>,
    /// The link under the pointer, underlined.
    link: Option<CellRange>,
    /// The command blocks on screen (from the shell's marks).
    blocks: Vec<CommandBlock>,
    /// Shape runs of cells so ligatures show (`font-ligatures`).
    ligatures: bool,
    /// Shaped runs per font style (indexed like [`style_slot`]): run text → glyph IDs, or
    /// `None` if it didn't shape one glyph per cell. Shaping is slow and runs repeat (and move
    /// when the screen scrolls), so each distinct run is shaped once.
    shaped_runs: [HashMap<String, Option<Vec<u16>>>; 4],
    /// The current row's shaped glyph per cell, reused from row to row.
    row_glyphs: Vec<Option<u16>>,
}

/// The first and last cell (column, row) of a run of text that may wrap over rows.
pub type CellRange = ((u16, u16), (u16, u16));

/// Most shaped runs remembered before the cache starts over.
const MAX_SHAPED_RUNS: usize = 8192;

fn style_slot(style: FontStyle) -> usize {
    match style {
        FontStyle::Regular => 0,
        FontStyle::Bold => 1,
        FontStyle::Italic => 2,
        FontStyle::BoldItalic => 3,
    }
}

/// Behind a search match.
pub const SEARCH_MATCH: Rgb = Rgb {
    r: 0xf0,
    g: 0xc6,
    b: 0x74,
};
/// Behind the selected search match (the one moved to with next / previous).
pub const SEARCH_SELECTED: Rgb = Rgb {
    r: 0xff,
    g: 0x9f,
    b: 0x43,
};
/// Text in a search match.
pub const SEARCH_TEXT: Rgb = Rgb {
    r: 0x1d,
    g: 0x1f,
    b: 0x21,
};

/// Per row, the column ranges (inclusive) of search matches and whether each is the selected
/// match.
type SearchRows = Vec<Vec<(u16, u16, bool)>>;

fn search_rows(matches: &[conch_vt::SearchMatch], cols: u16, rows: u16) -> SearchRows {
    if matches.is_empty() {
        return Vec::new();
    }
    let mut by_row: SearchRows = vec![Vec::new(); usize::from(rows)];
    let last_col = cols.saturating_sub(1);
    for m in matches {
        let (start, end) = (m.start, m.end);
        for y in start.1..=end.1.min(rows.saturating_sub(1)) {
            let x0 = if y == start.1 { start.0 } else { 0 };
            let x1 = if y == end.1 { end.0 } else { last_col };
            if let Some(row) = by_row.get_mut(usize::from(y)) {
                row.push((x0.min(last_col), x1.min(last_col), m.selected));
            }
        }
    }
    by_row
}

/// Whether cell (`x`, `y`) is in a search match, and if so whether that's the selected one.
fn search_at(rows: &SearchRows, x: u16, y: u16) -> Option<bool> {
    rows.get(usize::from(y))?
        .iter()
        .find(|&&(x0, x1, _)| (x0..=x1).contains(&x))
        .map(|&(_, _, selected)| selected)
}

/// A theme's colours that the renderer applies (the terminal's own colours come from the render
/// state). `None` keeps the default behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThemeOverrides {
    /// Behind selected text (without it, a selection is drawn inverted).
    pub selection_background: Option<Rgb>,
    /// Selected text (with a selection background; the text keeps its colour otherwise).
    pub selection_foreground: Option<Rgb>,
    /// Text under a block cursor (without it, black or white, whichever reads better).
    pub cursor_text: Option<Rgb>,
}

/// Where the cursor is drawn this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CursorTarget {
    x: u16,
    y: u16,
    /// On a wide character: the cursor covers both its cells.
    wide: bool,
    style: CursorStyle,
}

impl FrameBuilder {
    /// A builder for cells of `cell`'s size.
    pub fn new(cell: CellMetrics) -> Self {
        Self {
            cell,
            frame: Frame::default(),
            preedit: String::new(),
            theme: ThemeOverrides::default(),
            search: Vec::new(),
            link: None,
            blocks: Vec::new(),
            ligatures: true,
            shaped_runs: Default::default(),
            row_glyphs: Vec::new(),
        }
    }

    fn forget_shaped_runs(&mut self) {
        for runs in &mut self.shaped_runs {
            runs.clear();
        }
    }

    /// Turns ligatures on or off (`font-ligatures`).
    pub fn set_ligatures(&mut self, on: bool) {
        self.ligatures = on;
        self.forget_shaped_runs();
    }

    /// Sets the search matches to highlight (empty: none).
    pub fn set_search_matches(&mut self, matches: Vec<conch_vt::SearchMatch>) {
        self.search = matches;
    }

    /// Underlines the link under the pointer: its first and last cell (column, row), the cells
    /// between wrapping over rows. `None`: none.
    pub fn set_link(&mut self, link: Option<CellRange>) {
        self.link = link;
    }

    /// Sets the command blocks on screen (empty: none).
    pub fn set_command_blocks(&mut self, blocks: Vec<CommandBlock>) {
        self.blocks = blocks;
    }

    /// Sets the theme's selection and cursor-text colours.
    pub fn set_theme(&mut self, theme: ThemeOverrides) {
        self.theme = theme;
    }

    /// Changes the cell metrics (after a font or display-scale change).
    pub fn set_cell_metrics(&mut self, cell: CellMetrics) {
        self.cell = cell;
        // A new font: its glyph IDs differ.
        self.forget_shaped_runs();
    }

    /// The cell metrics in use.
    pub fn cell_metrics(&self) -> CellMetrics {
        self.cell
    }

    /// Sets the input method's composition text (`None` or empty when not composing). It's drawn
    /// at the cursor, underlined, over whatever is there, and the cursor itself is hidden.
    ///
    /// Control characters are dropped, and only the first [`MAX_PREEDIT_CHARS`] characters are
    /// kept (more never fits on a row; the input method's text is unbounded).
    pub fn set_preedit(&mut self, text: Option<String>) {
        self.preedit = text
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_PREEDIT_CHARS)
            .collect();
    }

    /// Builds the frame for `grid`. Starts a new glyph-cache frame (see
    /// [`GlyphCache::begin_frame`]).
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the frame's layers: backgrounds, cursor, then each cell's glyph"
    )]
    pub fn build<S: GlyphSource>(
        &mut self,
        grid: &CellGrid,
        glyphs: &mut GlyphCache<S>,
        options: &FrameOptions,
    ) -> &Frame {
        glyphs.begin_frame();
        let colors = grid.colors();
        let (default_foreground, default_background) = (colors.foreground, colors.background);
        let cursor_color = colors.cursor.unwrap_or(default_foreground);
        let cursor_cell = cursor_cell(grid);
        let preedit = cursor_cell
            .map_or_default(|(x, y, _)| layout_preedit(&self.preedit, x, y, grid.size().cols));
        // While composing, the preedit text shows where typing goes; the cursor would cover it.
        let cursor = if preedit.is_empty() {
            cursor_target(grid, options)
        } else {
            None
        };

        let frame = &mut self.frame;
        frame.rects.clear();
        frame.glyphs.clear();
        frame.clear_color = rgba(default_background, 1.0);
        let (cw, ch) = (self.cell.width as f32, self.cell.height as f32);
        // Whole pixels, so glyphs stay sharp even if the padding × scale is fractional.
        let [ox, oy] = options.origin.map(f32::round);
        let size = grid.size();
        frame.cursor_cell = cursor_cell.map(|(x, y, wide)| {
            let width = if wide { 2.0 * cw } else { cw };
            [ox + f32::from(x) * cw, oy + f32::from(y) * ch, width, ch]
        });

        let search = search_rows(&self.search, size.cols, size.rows);
        let blocks: &[CommandBlock] = &self.blocks;
        // The whole drawable: pixels short of another column are on the right.
        let full_width = options.width.max(2.0 * ox + f32::from(size.cols) * cw);
        // Behind the cells' own backgrounds (and the selection).
        let failed_tint = rgba(tinted(colors.red, default_background, 8), 1.0);
        frame.rects.extend(
            blocks
                .iter()
                .filter(|block| {
                    block.status == Some(BlockStatus::Failed)
                        && block.prompt_visible
                        && block.top < size.rows
                })
                .map(|block| RectInstance {
                    origin: [0.0, oy + f32::from(block.top) * ch],
                    size: [full_width, ch],
                    color: failed_tint,
                }),
        );
        push_backgrounds(
            &mut frame.rects,
            grid,
            [ox, oy],
            [cw, ch],
            default_foreground,
            default_background,
            &self.theme,
            &search,
        );
        push_block_marks(
            &mut frame.rects,
            blocks,
            &colors,
            size.rows,
            [ox, oy],
            ch,
            full_width,
            options.scale,
        );

        if let Some(target) = cursor {
            push_cursor(
                &mut frame.rects,
                target,
                [ox, oy],
                [cw, ch],
                rgba(cursor_color, 1.0),
            );
        }

        // Glyphs and decorations. Ligatures split at the cursor's cell whenever the cursor is
        // shown, whatever its blink phase (or they'd flicker with it).
        let split_at = cursor_cell
            .filter(|_| grid.cursor().visible)
            .map(|(x, y, _)| (x, y));
        let mut shaped = std::mem::take(&mut self.row_glyphs);
        for y in 0..size.rows {
            shaped.clear();
            if self.ligatures {
                let defaults = (default_foreground, default_background);
                self.shape_row(
                    &mut shaped,
                    grid,
                    y,
                    split_at,
                    &preedit,
                    &search,
                    defaults,
                    glyphs,
                );
            }
            for x in 0..size.cols {
                let cell = grid.cell(x, y);
                if cell.width == CellWidth::SpacerTail || cell.width == CellWidth::SpacerHead {
                    continue;
                }
                if preedit.covers(x, y) {
                    continue;
                }
                let (mut fg, bg) = resolve(
                    cell,
                    default_foreground,
                    default_background,
                    &self.theme,
                    search_at(&search, x, y),
                );
                if cell.style.faint() {
                    fg = mix(fg, bg);
                }
                let under_block_cursor =
                    cursor.is_some_and(|c| (c.x, c.y) == (x, y) && c.style == CursorStyle::Block);
                if under_block_cursor {
                    fg = self
                        .theme
                        .cursor_text
                        .unwrap_or_else(|| cursor_text(bg, cursor_color, default_background));
                }
                let color = rgba(fg, 1.0);
                let origin = [ox + f32::from(x) * cw, oy + f32::from(y) * ch];
                let wide = cell.width == CellWidth::Wide;
                let span_width = if wide { 2.0 * cw } else { cw };
                self.push_decorations(origin, span_width, cell, color);
                // In reading order: rows first, so a wrapped link is one range.
                let linked = self
                    .link
                    .is_some_and(|((x0, y0), (x1, y1))| ((y0, x0)..=(y1, x1)).contains(&(y, x)));
                if linked && cell.style.underline() == Underline::None {
                    self.push_underline(origin, span_width, color);
                }
                if cell.text.is_empty() || cell.style.invisible() {
                    continue;
                }
                let glyph = match shaped.get(usize::from(x)).copied().flatten() {
                    Some(id) => glyphs.shaped_glyph(id, font_style(cell)),
                    None => glyphs.glyph(&cell.text, font_style(cell)),
                };
                if let Some(glyph) = glyph {
                    let span = Span {
                        origin,
                        width: span_width,
                        height: ch,
                        wide,
                    };
                    self.frame.glyphs.push(place(glyph, span, color));
                }
            }
        }
        self.row_glyphs = shaped;
        self.draw_durations(grid, glyphs, [ox, oy], &search, &preedit, split_at);
        self.draw_preedit(
            &preedit,
            glyphs,
            [ox, oy],
            default_foreground,
            default_background,
        );
        self.frame.needs_redraw = glyphs.needs_reset();
        &self.frame
    }

    /// How long each finished command took, at the right of its prompt row, only over blank
    /// cells with a blank cell on each side: further left if something is there (a right-hand
    /// prompt), and not at all without room.
    fn draw_durations<S: GlyphSource>(
        &mut self,
        grid: &CellGrid,
        glyphs: &mut GlyphCache<S>,
        [ox, oy]: [f32; 2],
        search: &SearchRows,
        preedit: &PreeditLayout,
        cursor: Option<(u16, u16)>,
    ) {
        let (cw, ch) = (self.cell.width as f32, self.cell.height as f32);
        let size = grid.size();
        let colors = grid.colors();
        let color = rgba(
            tinted(colors.foreground, colors.background, DIM_PERCENT),
            1.0,
        );
        for block in &self.blocks {
            let y = block.top;
            let Some(text) = &block.duration else {
                continue;
            };
            if !block.prompt_visible || y >= size.rows {
                continue;
            }
            let blank = |x: u16| {
                let cell = grid.cell(x, y);
                matches!(cell.text.as_str(), "" | " ")
                    && cell.width == CellWidth::Narrow
                    && cell.bg.is_none()
                    && !cell.selected
                    && !cell.style.inverse()
                    && !cell.style.strikethrough()
                    && cell.style.underline() == Underline::None
                    && search_at(search, x, y).is_none()
                    && !preedit.covers(x, y)
                    && cursor != Some((x, y))
            };
            let length = u16::try_from(text.len()).unwrap_or(u16::MAX);
            let Some(last_start) = size.cols.checked_sub(length) else {
                continue;
            };
            let Some(start) = (0..=last_start).rev().find(|&start| {
                (start.saturating_sub(1)..size.cols.min(start + length + 1)).all(blank)
            }) else {
                continue;
            };
            for (x, c) in (start..).zip(text.chars()) {
                let span = Span {
                    origin: [ox + f32::from(x) * cw, oy + f32::from(y) * ch],
                    width: cw,
                    height: ch,
                    wide: false,
                };
                let mut bytes = [0; 4];
                if c != ' '
                    && let Some(glyph) = glyphs.glyph(c.encode_utf8(&mut bytes), FontStyle::Regular)
                {
                    self.frame.glyphs.push(place(glyph, span, color));
                }
            }
        }
    }

    /// Fills `shaped` with the shaped glyph for each cell of row `y` (`None`: drawn by itself):
    /// runs of plain ASCII cells with the same font style and text colour (which covers
    /// selection and search highlights), broken at `split_at` (the cursor, so a ligature under
    /// it shows its characters), are shaped together.
    #[allow(
        clippy::too_many_arguments,
        reason = "the row and every input to which cells may form a ligature"
    )]
    fn shape_row<S: GlyphSource>(
        &mut self,
        shaped: &mut Vec<Option<u16>>,
        grid: &CellGrid,
        y: u16,
        split_at: Option<(u16, u16)>,
        preedit: &PreeditLayout,
        search: &SearchRows,
        (default_foreground, default_background): (Rgb, Rgb),
        glyphs: &mut GlyphCache<S>,
    ) {
        let cols = grid.size().cols;
        shaped.resize(usize::from(cols), None);
        let theme = self.theme;
        // What can be shaped in each cell, and what it may be grouped with.
        let key = |x: u16| {
            let cell = grid.cell(x, y);
            let plain = cell.width == CellWidth::Narrow
                && cell.text.len() == 1
                && cell.text.as_bytes()[0].is_ascii_graphic()
                && !cell.style.invisible()
                && !preedit.covers(x, y)
                && split_at != Some((x, y));
            plain.then(|| {
                let search = search_at(search, x, y);
                let (mut fg, bg) =
                    resolve(cell, default_foreground, default_background, &theme, search);
                if cell.style.faint() {
                    fg = mix(fg, bg);
                }
                (font_style(cell), fg)
            })
        };
        let mut text = String::new();
        let mut x = 0;
        while x < cols {
            let Some(run_key) = key(x) else {
                x += 1;
                continue;
            };
            let start = x;
            text.clear();
            while x < cols && key(x) == Some(run_key) {
                text.push_str(&grid.cell(x, y).text);
                x += 1;
            }
            if x - start < 2 {
                continue;
            }
            let style = run_key.0;
            // A run shaped before: its glyphs are copied straight from the cache.
            if let Some(cached) = self.shaped_runs[style_slot(style)].get(text.as_str()) {
                for (i, &id) in cached.iter().flatten().enumerate() {
                    shaped[usize::from(start) + i] = Some(id);
                }
                continue;
            }
            let ids = {
                let cells: Vec<&str> = (start..x).map(|i| grid.cell(i, y).text.as_str()).collect();
                let ids = glyphs
                    .shape(&cells, style)
                    .filter(|ids| ids.len() == cells.len());
                if self.shaped_runs.iter().map(HashMap::len).sum::<usize>() >= MAX_SHAPED_RUNS {
                    self.forget_shaped_runs();
                }
                self.shaped_runs[style_slot(style)].insert(text.clone(), ids.clone());
                ids
            };
            if let Some(ids) = ids {
                for (i, id) in ids.into_iter().enumerate() {
                    shaped[usize::from(start) + i] = Some(id);
                }
            }
        }
    }

    /// The composition text: a background over its cells (hiding what's under them), its glyphs,
    /// and an underline along all of it, in the default colours.
    fn draw_preedit<S: GlyphSource>(
        &mut self,
        preedit: &PreeditLayout,
        glyphs: &mut GlyphCache<S>,
        [ox, oy]: [f32; 2],
        foreground: Rgb,
        background: Rgb,
    ) {
        let Some(&(_, first_x, _)) = preedit.clusters.first() else {
            return;
        };
        let (cw, ch) = (self.cell.width as f32, self.cell.height as f32);
        let origin = [ox + f32::from(first_x) * cw, oy + f32::from(preedit.y) * ch];
        let width = f32::from(preedit.cells()) * cw;
        let color = rgba(foreground, 1.0);
        self.frame.rects.push(RectInstance {
            origin,
            size: [width, ch],
            color: rgba(background, 1.0),
        });
        let thickness = self
            .cell
            .underline_thickness
            .clamp(1, self.cell.height.max(1));
        let top = self
            .cell
            .underline_position
            .min(self.cell.height.saturating_sub(thickness));
        self.frame.rects.push(RectInstance {
            origin: [origin[0], origin[1] + top as f32],
            size: [width, thickness as f32],
            color,
        });
        for (text, x, cells) in &preedit.clusters {
            let wide = *cells == 2;
            let span = Span {
                origin: [ox + f32::from(*x) * cw, origin[1]],
                width: f32::from(*cells) * cw,
                height: ch,
                wide,
            };
            if let Some(glyph) = glyphs.glyph(text, FontStyle::Regular) {
                self.frame.glyphs.push(place(glyph, span, color));
            }
        }
    }

    /// A single underline along a cell.
    fn push_underline(&mut self, origin: [f32; 2], width: f32, color: [f32; 4]) {
        let m = self.cell;
        self.frame.rects.push(decoration(
            m,
            origin,
            width,
            color,
            m.underline_position,
            m.underline_thickness,
        ));
    }

    /// Underline(s) and strikethrough for a cell `width` pixels wide at `origin`, kept inside the
    /// cell.
    fn push_decorations(&mut self, origin: [f32; 2], width: f32, cell: &GridCell, color: [f32; 4]) {
        let m = self.cell;
        let line = |top, thickness| decoration(m, origin, width, color, top, thickness);
        match cell.style.underline() {
            Underline::None => {}
            Underline::Double => {
                // The lower line where a single underline goes (kept in the cell), the upper one
                // a line's thickness above it.
                let thickness = m.underline_thickness.clamp(1, m.height.max(1));
                let lower = m.underline_position.min(m.height.saturating_sub(thickness));
                self.frame
                    .rects
                    .push(line(lower.saturating_sub(2 * thickness), thickness));
                self.frame.rects.push(line(lower, thickness));
            }
            // Curly, dotted and dashed are drawn as single lines for now.
            _ => self.push_underline(origin, width, color),
        }
        if cell.style.strikethrough() {
            self.frame
                .rects
                .push(line(m.strikethrough_position, m.strikethrough_thickness));
        }
    }
}

/// A line across a cell `width` wide at `origin`, `top` pixels down, kept inside the cell.
fn decoration(
    m: CellMetrics,
    origin: [f32; 2],
    width: f32,
    color: [f32; 4],
    top: u32,
    thickness: u32,
) -> RectInstance {
    let thickness = thickness.clamp(1, m.height.max(1));
    let top = top.min(m.height.saturating_sub(thickness));
    RectInstance {
        origin: [origin[0], origin[1] + top as f32],
        size: [width, thickness as f32],
        color,
    }
}

/// Cell backgrounds, merged into runs of equal colour per row (the default background is the
/// clear colour, so it needs no rectangles).
#[allow(
    clippy::too_many_arguments,
    reason = "the frame's geometry and every input to a cell's colour"
)]
fn push_backgrounds(
    rects: &mut Vec<RectInstance>,
    grid: &CellGrid,
    [ox, oy]: [f32; 2],
    [cw, ch]: [f32; 2],
    default_foreground: Rgb,
    default_background: Rgb,
    theme: &ThemeOverrides,
    search: &SearchRows,
) {
    let size = grid.size();
    for y in 0..size.rows {
        let mut run_start = 0;
        let mut run_color: Option<Rgb> = None;
        for x in 0..=size.cols {
            let bg = (x < size.cols)
                .then(|| {
                    resolve(
                        grid.cell(x, y),
                        default_foreground,
                        default_background,
                        theme,
                        search_at(search, x, y),
                    )
                    .1
                })
                .filter(|&bg| bg != default_background);
            if bg != run_color {
                if let Some(color) = run_color {
                    rects.push(RectInstance {
                        origin: [ox + f32::from(run_start) * cw, oy + f32::from(y) * ch],
                        size: [f32::from(x - run_start) * cw, ch],
                        color: rgba(color, 1.0),
                    });
                }
                run_start = x;
                run_color = bg;
            }
        }
    }
}

/// Width of a command's status bar, in points.
const BAR_POINTS: f32 = 2.5;
/// How much of the foreground the separator and the dim marks have, in percent.
const SEPARATOR_PERCENT: u16 = 15;
const DIM_PERCENT: u16 = 40;

/// `percent` of `over` on `under`.
fn tinted(over: Rgb, under: Rgb, percent: u16) -> Rgb {
    let channel = |over: u8, under: u8| {
        let mixed = (u16::from(over) * percent + u16::from(under) * (100 - percent) + 50) / 100;
        u8::try_from(mixed).unwrap_or(u8::MAX)
    };
    Rgb {
        r: channel(over.r, under.r),
        g: channel(over.g, under.g),
        b: channel(over.b, under.b),
    }
}

/// Each command block's separator (a one-pixel line above its prompt, except on the first
/// visible row) and status bar (in the padding, or over the first column if that's too narrow).
#[allow(
    clippy::too_many_arguments,
    reason = "the frame's geometry and the blocks to mark"
)]
fn push_block_marks(
    rects: &mut Vec<RectInstance>,
    blocks: &[CommandBlock],
    colors: &Colors,
    rows: u16,
    [ox, oy]: [f32; 2],
    ch: f32,
    full_width: f32,
    scale: f32,
) {
    let (foreground, background) = (colors.foreground, colors.background);
    let separator = rgba(tinted(foreground, background, SEPARATOR_PERCENT), 1.0);
    let dim = tinted(foreground, background, DIM_PERCENT);
    let bar = (BAR_POINTS * scale).round().max(1.0);
    let x = if ox >= bar {
        ((ox - bar) / 2.0).floor()
    } else {
        ox
    };
    for block in blocks.iter().filter(|block| block.top < rows) {
        let top = oy + f32::from(block.top) * ch;
        if block.prompt_visible && block.top > 0 {
            rects.push(RectInstance {
                origin: [0.0, top],
                size: [full_width, 1.0],
                color: separator,
            });
        }
        let Some(status) = block.status else {
            continue;
        };
        let color = match status {
            BlockStatus::Succeeded => colors.green,
            BlockStatus::Failed => colors.red,
            BlockStatus::Running | BlockStatus::Finished => dim,
        };
        let height = f32::from(block.bottom.min(rows - 1).saturating_sub(block.top) + 1) * ch;
        // Under the separator, a gap keeps it apart from the bar above.
        let gap = if block.prompt_visible && block.top > 0 {
            scale.round().max(1.0)
        } else {
            0.0
        };
        rects.push(RectInstance {
            origin: [x, top + gap],
            size: [bar, height - gap],
            color: rgba(color, 1.0),
        });
    }
}

/// The cursor's rectangles. The block cursor is a background; other shapes are drawn below the
/// glyphs too.
fn push_cursor(
    rects: &mut Vec<RectInstance>,
    target: CursorTarget,
    [ox, oy]: [f32; 2],
    [cw, ch]: [f32; 2],
    color: [f32; 4],
) {
    let (x, y) = (ox + f32::from(target.x) * cw, oy + f32::from(target.y) * ch);
    let width = if target.wide { 2.0 * cw } else { cw };
    let thin = 2.0_f32.min(cw).min(ch);
    let shape: &[([f32; 2], [f32; 2])] = match target.style {
        CursorStyle::Block => &[([x, y], [width, ch])],
        CursorStyle::Bar => &[([x, y], [thin, ch])],
        CursorStyle::Underline => &[([x, y + ch - thin], [width, thin])],
        CursorStyle::BlockHollow => &[
            ([x, y], [width, 1.0]),
            ([x, y + ch - 1.0], [width, 1.0]),
            ([x, y], [1.0, ch]),
            ([x + width - 1.0, y], [1.0, ch]),
        ],
    };
    rects.extend(shape.iter().map(|&(origin, size)| RectInstance {
        origin,
        size,
        color,
    }));
}

/// The composition text laid out on one row from the cursor: each grapheme with its column and
/// width in cells. Text that doesn't fit before the right edge is cut off.
#[derive(Debug, Default)]
struct PreeditLayout {
    y: u16,
    clusters: Vec<(String, u16, u16)>,
}

impl PreeditLayout {
    fn is_empty(&self) -> bool {
        self.clusters.is_empty()
    }

    /// Total width in cells.
    fn cells(&self) -> u16 {
        self.clusters.iter().map(|&(_, _, cells)| cells).sum()
    }

    /// Whether the cell at (`x`, `y`) is under the composition text.
    fn covers(&self, x: u16, y: u16) -> bool {
        match (self.clusters.first(), self.clusters.last()) {
            (Some(&(_, start, _)), Some(&(_, last, cells))) => {
                y == self.y && x >= start && x < last + cells
            }
            _ => false,
        }
    }
}

fn layout_preedit(text: &str, x: u16, y: u16, cols: u16) -> PreeditLayout {
    let mut clusters = Vec::new();
    let mut column = x;
    for (grapheme, width) in conch_vt::unicode::graphemes(text) {
        // A zero-width cluster (a lone combining mark) still needs a cell to be seen.
        let cells = u16::from(width.max(1));
        if u32::from(column) + u32::from(cells) > u32::from(cols) {
            break;
        }
        clusters.push((grapheme.to_owned(), column, cells));
        column += cells;
    }
    PreeditLayout { y, clusters }
}

/// The cursor's cell, if the cursor is on screen: column, row and whether it's on a wide
/// character (moved to the character's first cell), whether or not it's visible.
fn cursor_cell(grid: &CellGrid) -> Option<(u16, u16, bool)> {
    let position = grid.cursor().position?;
    let size = grid.size();
    if position.x >= size.cols || position.y >= size.rows {
        return None;
    }
    let mut x = position.x;
    let on_tail = position.wide_tail || grid.cell(x, position.y).width == CellWidth::SpacerTail;
    if on_tail && x > 0 {
        x -= 1;
    }
    Some((
        x,
        position.y,
        grid.cell(x, position.y).width == CellWidth::Wide,
    ))
}

/// The cursor to draw this frame, if any: visible, in the blink-on phase and inside the grid.
/// A cursor on a wide character's second cell moves to its first, and covers both.
fn cursor_target(grid: &CellGrid, options: &FrameOptions) -> Option<CursorTarget> {
    let cursor = grid.cursor();
    if !cursor.visible || !options.cursor_blink_on {
        return None;
    }
    let (x, y, wide) = cursor_cell(grid)?;
    Some(CursorTarget {
        x,
        y,
        wide,
        style: if options.focused {
            cursor.style
        } else {
            CursorStyle::BlockHollow
        },
    })
}

/// The colour of a glyph under a block cursor: the cell's background, unless it's too close to
/// the cursor colour to read; then the default background; then black or white.
fn cursor_text(cell_background: Rgb, cursor: Rgb, default_background: Rgb) -> Rgb {
    const MIN_DISTANCE: u32 = 96;
    let distance = |a: Rgb, b: Rgb| {
        u32::from(a.r.abs_diff(b.r)) + u32::from(a.g.abs_diff(b.g)) + u32::from(a.b.abs_diff(b.b))
    };
    if distance(cell_background, cursor) >= MIN_DISTANCE {
        cell_background
    } else if distance(default_background, cursor) >= MIN_DISTANCE {
        default_background
    } else if u32::from(cursor.r) * 299 + u32::from(cursor.g) * 587 + u32::from(cursor.b) * 114
        > 128_000
    {
        Rgb { r: 0, g: 0, b: 0 }
    } else {
        Rgb {
            r: 255,
            g: 255,
            b: 255,
        }
    }
}

/// Halfway between two colours (faint text: blended toward its background).
fn mix(a: Rgb, b: Rgb) -> Rgb {
    let avg =
        |x: u8, y: u8| u8::try_from(u16::midpoint(u16::from(x), u16::from(y))).unwrap_or(u8::MAX);
    Rgb {
        r: avg(a.r, b.r),
        g: avg(a.g, b.g),
        b: avg(a.b, b.b),
    }
}

/// A cell's foreground and background after defaults, inverse video and selection (the theme's
/// selection colours, or inverted without them).
fn resolve(
    cell: &GridCell,
    default_foreground: Rgb,
    default_background: Rgb,
    theme: &ThemeOverrides,
    search: Option<bool>,
) -> (Rgb, Rgb) {
    // A search match stands out over everything else (the selected one most).
    if let Some(selected) = search {
        return (
            SEARCH_TEXT,
            if selected {
                SEARCH_SELECTED
            } else {
                SEARCH_MATCH
            },
        );
    }
    let fg = cell.fg.unwrap_or(default_foreground);
    let bg = cell.bg.unwrap_or(default_background);
    match (cell.selected, theme.selection_background) {
        // The theme's selection colours; without a selection foreground the text keeps its own
        // (un-inverted) colour, which reads on the selection whether or not the cell is inverse.
        (true, Some(selection)) => (theme.selection_foreground.unwrap_or(fg), selection),
        // No selection colours: a selection is drawn inverted, so selected inverse text shows
        // un-inverted.
        (selected, _) if cell.style.inverse() == selected => (fg, bg),
        _ => (bg, fg),
    }
}

fn font_style(cell: &GridCell) -> FontStyle {
    match (cell.style.bold(), cell.style.italic()) {
        (false, false) => FontStyle::Regular,
        (true, false) => FontStyle::Bold,
        (false, true) => FontStyle::Italic,
        (true, true) => FontStyle::BoldItalic,
    }
}

/// The cells a glyph is drawn into: one cell, or two for a wide character.
#[derive(Debug, Clone, Copy)]
struct Span {
    origin: [f32; 2],
    width: f32,
    height: f32,
    wide: bool,
}

/// Positions a cached glyph in its span. Coverage glyphs of wide characters (CJK) are centred
/// across their two cells; colour glyphs that don't fit are scaled down into the span, centred,
/// keeping their aspect ratio.
fn place(glyph: conch_font::Glyph, span: Span, color: [f32; 4]) -> GlyphInstance {
    let Span {
        origin,
        width: span_width,
        height: cell_height,
        wide,
    } = span;
    let atlas_size = [glyph.rect.width as f32, glyph.rect.height as f32];
    let mut position = [origin[0] + glyph.left as f32, origin[1] + glyph.top as f32];
    let mut size = atlas_size;
    let kind = match glyph.format {
        AtlasFormat::Gray8 => GlyphInstance::COVERAGE,
        AtlasFormat::Bgra8 => GlyphInstance::COLOR,
    };
    if kind == GlyphInstance::COLOR && (size[0] > span_width || size[1] > cell_height) {
        let scale = (span_width / size[0]).min(cell_height / size[1]);
        size = [size[0] * scale, size[1] * scale];
        position = [
            origin[0] + (span_width - size[0]) / 2.0,
            origin[1] + (cell_height - size[1]) / 2.0,
        ];
    } else if wide {
        // Whole pixels, so coverage glyphs stay sharp.
        position[0] = origin[0] + ((span_width - size[0]) / 2.0).floor();
    }
    GlyphInstance {
        origin: position,
        size,
        atlas_origin: [glyph.rect.x as f32, glyph.rect.y as f32],
        atlas_size,
        color: if kind == GlyphInstance::COLOR {
            [1.0, 1.0, 1.0, color[3]]
        } else {
            color
        },
        kind,
        reserved: [0; 3],
    }
}

fn rgba(c: Rgb, alpha: f32) -> [f32; 4] {
    [
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
        alpha,
    ]
}

#[cfg(test)]
mod tests {
    use conch_font::{
        AtlasFormat, CellMetrics, FontStyle, GlyphCache, GlyphSource, RasterGlyph, SyntheticSource,
    };
    use conch_vt::Terminal;

    use super::*;
    use crate::CellGrid;

    const CELL: CellMetrics = CellMetrics {
        width: 8,
        height: 16,
        baseline: 12,
        underline_position: 13,
        underline_thickness: 1,
        strikethrough_position: 8,
        strikethrough_thickness: 1,
    };
    const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
    const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    fn grid(cols: u16, rows: u16, input: &[u8]) -> CellGrid {
        let mut terminal = Terminal::new(cols, rows).expect("terminal");
        terminal.write(input);
        let state = terminal.take_render_state().expect("render state");
        let mut state = state.update(&mut terminal).expect("update");
        let mut grid = CellGrid::new();
        grid.update(&mut state);
        grid
    }

    /// Builds a frame for `input` with the cursor hidden unless the input shows it.
    fn frame_for(input: &[u8]) -> (Frame, GlyphCache<SyntheticSource>) {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let mut input_with_hidden_cursor = b"\x1b[?25l".to_vec();
        input_with_hidden_cursor.extend_from_slice(input);
        let grid = grid(10, 3, &input_with_hidden_cursor);
        let frame = FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        (frame, glyphs)
    }

    fn rect(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) -> RectInstance {
        RectInstance {
            origin: [x, y],
            size: [w, h],
            color,
        }
    }

    #[test]
    fn plain_text_on_the_default_background_needs_no_rects() {
        let (frame, _) = frame_for(b"hello");
        assert!(frame.rects.is_empty(), "{:?}", frame.rects);
        assert_eq!(frame.clear_color, BLACK);
        assert_eq!(frame.glyphs.len(), 5);
    }

    #[test]
    fn coloured_backgrounds_merge_into_one_rect_per_run() {
        // Blue background on three cells, then default.
        let (frame, _) = frame_for(b"\x1b[44mabc\x1b[0m x");
        assert_eq!(frame.rects.len(), 1, "{:?}", frame.rects);
        let r = frame.rects[0];
        assert_eq!((r.origin, r.size), ([0.0, 0.0], [24.0, 16.0]));
    }

    #[test]
    fn glyphs_are_placed_in_their_cells() {
        let (frame, mut glyphs) = frame_for(b"ab");
        // "ab" is shaped as a run, so "b" is drawn by its glyph ID.
        let b = glyphs
            .shaped_glyph(u16::from(b'b'), FontStyle::Regular)
            .expect("b");
        let g = frame.glyphs[1];
        let left = 8.0 + b.left as f32;
        assert_eq!(g.origin, [left, b.top as f32]);
        assert_eq!(g.size, [b.rect.width as f32, b.rect.height as f32]);
        assert_eq!(g.atlas_origin, [b.rect.x as f32, b.rect.y as f32]);
        assert_eq!(g.atlas_size, g.size);
        assert_eq!(g.color, WHITE);
        assert_eq!(g.kind, GlyphInstance::COVERAGE);
    }

    #[test]
    fn inverse_swaps_foreground_and_background() {
        let (frame, _) = frame_for(b"\x1b[7mx");
        assert_eq!(frame.rects, vec![rect(0.0, 0.0, 8.0, 16.0, WHITE)]);
        assert_eq!(frame.glyphs[0].color, BLACK);
    }

    #[test]
    fn invisible_text_draws_no_glyph() {
        let (frame, _) = frame_for(b"\x1b[8mx");
        assert_eq!(frame.glyphs, []);
    }

    #[test]
    fn faint_text_is_blended_toward_the_background() {
        let (frame, _) = frame_for(b"\x1b[2mx");
        let c = frame.glyphs[0].color;
        assert!(
            (c[0] - 0.5).abs() < 0.01 && (c[3] - 1.0).abs() < 1e-6,
            "{c:?}"
        );
    }

    #[test]
    fn bold_uses_the_bold_face() {
        let (frame, _) = frame_for(b"x\x1b[1mx");
        assert_ne!(frame.glyphs[0].atlas_origin, frame.glyphs[1].atlas_origin);
    }

    #[test]
    fn wide_characters_are_centred_across_two_cells() {
        let (frame, _) = frame_for("世".as_bytes());
        assert_eq!(frame.glyphs.len(), 1, "the spacer cell draws nothing");
        let g = frame.glyphs[0];
        let centre = g.origin[0] + g.size[0] / 2.0;
        assert!(
            (centre - 8.0).abs() <= 1.0,
            "centre {centre} of a 16 px span"
        );
    }

    /// A source whose only glyph is a 40x40 colour square.
    struct BigEmoji;

    impl GlyphSource for BigEmoji {
        fn rasterize(&mut self, _grapheme: &str, _style: FontStyle) -> Option<RasterGlyph> {
            Some(RasterGlyph {
                width: 40,
                height: 40,
                left: 0,
                top: -10,
                format: AtlasFormat::Bgra8,
                pixels: vec![255; 40 * 40 * 4],
            })
        }
    }

    #[test]
    fn oversized_colour_glyphs_are_scaled_into_their_cells() {
        let mut glyphs = GlyphCache::new(BigEmoji);
        let grid = grid(10, 3, "\x1b[?25l🙂".as_bytes());
        let frame = FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        let g = frame.glyphs[0];
        assert_eq!(g.kind, GlyphInstance::COLOR);
        assert_eq!(g.atlas_size, [40.0, 40.0], "samples the whole bitmap");
        assert_eq!(
            g.size,
            [16.0, 16.0],
            "fits two cells by one, keeping the aspect ratio"
        );
        assert_eq!(g.origin, [0.0, 0.0]);
        assert_eq!(g.color, WHITE, "colour glyphs aren't tinted");
    }

    #[test]
    fn underline_double_underline_and_strikethrough() {
        let (frame, _) = frame_for(b"\x1b[4ma\x1b[0m\x1b[4:2mb\x1b[0m\x1b[9mc");
        assert!(
            frame.rects.contains(&rect(0.0, 13.0, 8.0, 1.0, WHITE)),
            "underline"
        );
        let double: Vec<_> = frame
            .rects
            .iter()
            .filter(|r| (r.origin[0] - 8.0).abs() < 1e-6)
            .collect();
        assert_eq!(double.len(), 2, "double underline: {double:?}");
        assert!(
            frame.rects.contains(&rect(16.0, 8.0, 8.0, 1.0, WHITE)),
            "strikethrough"
        );
    }

    fn with_cursor(input: &[u8], blink_on: bool) -> Frame {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, input);
        let options = FrameOptions {
            cursor_blink_on: blink_on,
            ..FrameOptions::default()
        };
        FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &options)
            .clone()
    }

    #[test]
    fn block_cursor_inverts_its_cell() {
        let frame = with_cursor(b"ab\r", true); // cursor on "a"
        assert!(
            frame.rects.contains(&rect(0.0, 0.0, 8.0, 16.0, WHITE)),
            "{:?}",
            frame.rects
        );
        assert_eq!(frame.glyphs[0].color, BLACK, "the letter under the cursor");
        assert_eq!(frame.glyphs[1].color, WHITE);
    }

    #[test]
    fn bar_and_underline_cursors() {
        let bar = with_cursor(b"\x1b[5 q", true);
        assert_eq!(bar.rects, vec![rect(0.0, 0.0, 2.0, 16.0, WHITE)]);
        let underline = with_cursor(b"\x1b[3 q", true);
        assert_eq!(underline.rects, vec![rect(0.0, 14.0, 8.0, 2.0, WHITE)]);
    }

    #[test]
    fn a_block_cursor_on_a_wide_character_covers_both_cells() {
        for input in ["世\x1b[1G", "世\x1b[2G"] {
            // On the character itself, and on its second (spacer) cell.
            let frame = with_cursor(input.as_bytes(), true);
            assert_eq!(
                frame.rects,
                vec![rect(0.0, 0.0, 16.0, 16.0, WHITE)],
                "{input:?}"
            );
            assert_eq!(
                frame.glyphs[0].color, BLACK,
                "{input:?}: the character is inverted"
            );
        }
    }

    #[test]
    fn an_unfocused_window_shows_a_hollow_cursor() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, b"");
        let options = FrameOptions {
            focused: false,
            ..FrameOptions::default()
        };
        let frame = FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &options)
            .clone();
        assert_eq!(frame.rects.len(), 4, "an outline: {:?}", frame.rects);
    }

    #[test]
    fn an_explicit_cursor_colour_is_used_and_text_under_it_stays_readable() {
        let red = with_cursor(b"a\r\x1b]12;#ff0000\x07", true);
        assert_eq!(red.rects[0].color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(red.glyphs[0].color, BLACK, "black on red reads fine");
        // A black cursor on a black background: the letter under it turns white, not black.
        let black = with_cursor(b"a\r\x1b]12;#000000\x07", true);
        assert_eq!(black.glyphs[0].color, WHITE);
    }

    /// A grid of "ab" with the first cell selected (a drag over it).
    fn grid_with_a_selected_cell() -> CellGrid {
        selected_first_cell(b"ab")
    }

    /// A grid of `input` (cursor hidden) with the first cell selected.
    fn selected_first_cell(input: &[u8]) -> CellGrid {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        terminal.write(b"\x1b[?25l");
        terminal.write(input);
        let geometry = conch_vt::MouseGeometry {
            width: 80,
            height: 48,
            cell_width: 8,
            cell_height: 16,
            padding: 0,
        };
        terminal.select_press(geometry, 1.0, 8.0, 0);
        terminal.select_drag(geometry, 7.0, 8.0);
        terminal.select_release(geometry, 7.0, 8.0);
        let state = terminal.take_render_state().expect("render state");
        let mut state = state.update(&mut terminal).expect("update");
        let mut grid = CellGrid::new();
        grid.update(&mut state);
        grid
    }

    #[test]
    fn the_themes_selection_colours_are_used() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid_with_a_selected_cell();
        let mut builder = FrameBuilder::new(CELL);
        builder.set_theme(ThemeOverrides {
            selection_background: Some(Rgb { r: 0, g: 0, b: 255 }),
            selection_foreground: Some(Rgb {
                r: 255,
                g: 255,
                b: 0,
            }),
            cursor_text: None,
        });
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert_eq!(
            frame.rects,
            vec![rect(0.0, 0.0, 8.0, 16.0, [0.0, 0.0, 1.0, 1.0])]
        );
        assert_eq!(frame.glyphs[0].color, [1.0, 1.0, 0.0, 1.0], "selected text");
        assert_eq!(frame.glyphs[1].color, WHITE, "unselected text");
    }

    #[test]
    fn without_selection_colours_a_selection_is_inverted() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid_with_a_selected_cell();
        let frame = FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert_eq!(frame.rects, vec![rect(0.0, 0.0, 8.0, 16.0, WHITE)]);
        assert_eq!(frame.glyphs[0].color, BLACK);
    }

    /// The background rect colours and glyph colours of "ab" with "a" selected, `a` red on blue
    /// (`inverse` swaps that), under `theme`.
    fn selected_colours(inverse: bool, theme: ThemeOverrides) -> (Vec<[f32; 4]>, [f32; 4]) {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let input: &[u8] = if inverse {
            b"\x1b[7;31;44ma\x1b[0mb"
        } else {
            b"\x1b[31;44ma\x1b[0mb"
        };
        let grid = selected_first_cell(input);
        let mut builder = FrameBuilder::new(CELL);
        builder.set_theme(theme);
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        (
            frame.rects.iter().map(|r| r.color).collect(),
            frame.glyphs[0].color,
        )
    }

    #[test]
    fn selection_and_inverse_together() {
        // Selected without a theme: inverted, so the text takes the cell's blue background
        // colour and the background takes its red text colour.
        let (bgs, fg) = selected_colours(false, ThemeOverrides::default());
        assert_eq!(bgs.len(), 1);
        assert_ne!(bgs[0], fg);
        // Selected and inverse without a theme: the two swaps cancel (as before themes).
        let (inv_bgs, inv_fg) = selected_colours(true, ThemeOverrides::default());
        assert_eq!((inv_bgs[0], inv_fg), (fg, bgs[0]));

        // With selection colours, both kinds of cell look selected the same way.
        let theme = ThemeOverrides {
            selection_background: Some(Rgb { r: 0, g: 0, b: 255 }),
            selection_foreground: Some(Rgb {
                r: 255,
                g: 255,
                b: 0,
            }),
            cursor_text: None,
        };
        let blue = [0.0, 0.0, 1.0, 1.0];
        let yellow = [1.0, 1.0, 0.0, 1.0];
        assert_eq!(selected_colours(false, theme), (vec![blue], yellow));
        assert_eq!(selected_colours(true, theme), (vec![blue], yellow));
    }

    #[test]
    fn a_selection_background_alone_keeps_the_text_colour_readable() {
        let theme = ThemeOverrides {
            selection_background: Some(Rgb { r: 0, g: 0, b: 255 }),
            ..ThemeOverrides::default()
        };
        // The text keeps its own (un-inverted) colour on the selection, for inverse cells too.
        let (_, plain) = selected_colours(false, theme);
        let (_, inverse) = selected_colours(true, theme);
        assert_eq!(plain, inverse);
        assert_ne!(
            inverse,
            [0.0, 0.0, 1.0, 1.0],
            "not the selection colour itself"
        );
    }

    #[test]
    fn a_ligature_is_drawn_once_across_its_cells() {
        // The synthetic source shapes "->" as an empty spacer then an arrow glyph that reaches
        // back over the first cell, as coding fonts do.
        let (frame, glyphs) = frame_for(b"a->b");
        assert_eq!(frame.glyphs.len(), 3, "a, the arrow, b: {:?}", frame.glyphs);
        let mut glyphs = glyphs;
        let arrow = glyphs
            .shaped_glyph(SyntheticSource::ARROW, FontStyle::Regular)
            .expect("arrow");
        assert_eq!(arrow.left, -8, "drawn from the first cell of the pair");
        assert_eq!(frame.glyphs[1].origin[0], 16.0 + arrow.left as f32);
    }

    #[test]
    fn the_cursor_splits_a_ligature() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        // The cursor on the ">" (column 2): its characters show separately.
        let grid = grid(10, 3, b"a->b\x1b[1;3H");
        let frame = FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert_eq!(frame.glyphs.len(), 4, "{:?}", frame.glyphs);
    }

    #[test]
    fn a_blinking_cursor_keeps_a_ligature_split_while_it_is_hidden() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, b"a->b\x1b[1;3H");
        let mut builder = FrameBuilder::new(CELL);
        let off = FrameOptions {
            cursor_blink_on: false,
            ..FrameOptions::default()
        };
        let frame = builder.build(&grid, &mut glyphs, &off).clone();
        assert_eq!(
            frame.glyphs.len(),
            4,
            "still split in the blink's off phase"
        );
    }

    #[test]
    fn a_colour_change_breaks_a_ligature() {
        let (frame, _) = frame_for(b"a-\x1b[31m>\x1b[0mb");
        assert_eq!(
            frame.glyphs.len(),
            4,
            "- and > in different colours: {:?}",
            frame.glyphs
        );
    }

    #[test]
    fn ligatures_can_be_turned_off() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, b"\x1b[?25la->b");
        let mut builder = FrameBuilder::new(CELL);
        builder.set_ligatures(false);
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert_eq!(frame.glyphs.len(), 4);
    }

    #[test]
    fn search_matches_are_highlighted_and_the_selected_one_stands_out() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, b"\x1b[?25lab cd ab");
        let mut builder = FrameBuilder::new(CELL);
        builder.set_search_matches(vec![
            conch_vt::SearchMatch {
                start: (0, 0),
                end: (1, 0),
                selected: false,
            },
            conch_vt::SearchMatch {
                start: (6, 0),
                end: (7, 0),
                selected: true,
            },
        ]);
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        let match_bg = rgba(SEARCH_MATCH, 1.0);
        let selected_bg = rgba(SEARCH_SELECTED, 1.0);
        assert_eq!(
            frame.rects,
            vec![
                rect(0.0, 0.0, 16.0, 16.0, match_bg),
                rect(48.0, 0.0, 16.0, 16.0, selected_bg)
            ]
        );
        let text = rgba(SEARCH_TEXT, 1.0);
        assert_eq!(frame.glyphs[0].color, text, "a");
        assert_eq!(frame.glyphs[2].color, WHITE, "c: not a match");
        assert_eq!(frame.glyphs[4].color, text, "the selected match's a");
        // Matches cleared: nothing highlighted.
        builder.set_search_matches(Vec::new());
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert_eq!(frame.rects, Vec::new());
    }

    #[test]
    fn a_match_wrapping_onto_the_next_row_is_highlighted_on_both() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(4, 3, b"\x1b[?25labcdefgh");
        let mut builder = FrameBuilder::new(CELL);
        builder.set_search_matches(vec![conch_vt::SearchMatch {
            start: (2, 0),
            end: (1, 1),
            selected: false,
        }]);
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        let bg = rgba(SEARCH_MATCH, 1.0);
        assert_eq!(
            frame.rects,
            vec![
                rect(16.0, 0.0, 16.0, 16.0, bg),
                rect(0.0, 16.0, 16.0, 16.0, bg)
            ]
        );
    }

    #[test]
    fn a_hovered_link_is_underlined_in_the_text_colour() {
        let grid = grid(4, 3, b"\x1b[?25l\x1b[31mabcdefg\x1b[0m \x1b[4mh");
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let mut builder = FrameBuilder::new(CELL);
        let options = FrameOptions::default();
        let plain = builder.build(&grid, &mut glyphs, &options).rects.clone();
        // From the third cell of the first row to the third of the second (wrapped).
        builder.set_link(Some(((2, 0), (2, 1))));
        let linked = builder.build(&grid, &mut glyphs, &options).rects.clone();
        let added: Vec<_> = linked.into_iter().filter(|r| !plain.contains(r)).collect();
        let red = grid.cell(0, 0).fg.map(|fg| rgba(fg, 1.0)).expect("red");
        let under = |x, y| rect(x, y, 8.0, 1.0, red);
        assert_eq!(
            added,
            [
                under(16.0, 13.0),
                under(24.0, 13.0),
                under(0.0, 29.0),
                under(8.0, 29.0),
                under(16.0, 29.0)
            ]
        );
        // Cells already underlined get no second line, and clearing it removes them.
        builder.set_link(Some(((0, 2), (0, 2))));
        assert_eq!(builder.build(&grid, &mut glyphs, &options).rects, plain);
        builder.set_link(None);
        assert_eq!(builder.build(&grid, &mut glyphs, &options).rects, plain);
    }

    #[test]
    fn the_themes_cursor_text_colour_is_used() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, b"a\r");
        let mut builder = FrameBuilder::new(CELL);
        builder.set_theme(ThemeOverrides {
            cursor_text: Some(Rgb { r: 0, g: 255, b: 0 }),
            ..ThemeOverrides::default()
        });
        let options = FrameOptions::default();
        let frame = builder.build(&grid, &mut glyphs, &options).clone();
        assert_eq!(frame.glyphs[0].color, [0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn the_origin_offsets_everything() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, b"\x1b[?25l\x1b[44ma");
        let options = FrameOptions {
            origin: [10.0, 20.0],
            ..FrameOptions::default()
        };
        let frame = FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &options)
            .clone();
        assert_eq!(frame.rects[0].origin, [10.0, 20.0], "background");
        let g = glyphs.glyph("a", FontStyle::Regular).expect("a");
        assert_eq!(
            frame.glyphs[0].origin,
            [10.0 + g.left as f32, 20.0 + g.top as f32]
        );
    }

    #[test]
    fn decorations_stay_inside_their_cells_and_span_wide_characters() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, "\x1b[?25l\x1b[4m世".as_bytes());
        let mut builder = FrameBuilder::new(CELL);
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert_eq!(
            frame.rects,
            vec![rect(0.0, 13.0, 16.0, 1.0, WHITE)],
            "two cells wide"
        );
        // An underline position past the cell bottom is pulled back inside it.
        builder.set_cell_metrics(CellMetrics {
            underline_position: 15,
            underline_thickness: 3,
            ..CELL
        });
        let frame = builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert_eq!(frame.rects, vec![rect(0.0, 13.0, 16.0, 3.0, WHITE)]);
    }

    #[test]
    fn bold_italic_uses_its_own_face() {
        let (frame, _) = frame_for(b"\x1b[1mx\x1b[0;3mx\x1b[0;1;3mx");
        let origins: Vec<_> = frame.glyphs.iter().map(|g| g.atlas_origin).collect();
        assert_ne!(origins[0], origins[2], "bold vs bold-italic");
        assert_ne!(origins[1], origins[2], "italic vs bold-italic");
    }

    #[test]
    fn hidden_or_blinked_off_cursors_draw_nothing() {
        assert_eq!(with_cursor(b"\x1b[?25l", true).rects, []);
        assert_eq!(with_cursor(b"", false).rects, [], "blink phase off");
    }

    #[test]
    fn a_full_glyph_cache_asks_for_another_frame() {
        let mut glyphs = GlyphCache::with_atlas_size(SyntheticSource::new(CELL), 16);
        glyphs.set_max_atlas_size(16);
        let grid = grid(40, 2, b"\x1b[?25labcdefghijklmnopqrstuvwxyz");
        let frame = FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone();
        assert!(frame.needs_redraw);
    }

    #[test]
    fn instances_have_a_stable_gpu_layout() {
        assert_eq!(size_of::<RectInstance>(), 32);
        assert_eq!(size_of::<GlyphInstance>(), 64);
        let (frame, _) = frame_for(b"ab");
        let bytes: &[u8] = bytemuck::cast_slice(&frame.glyphs);
        assert_eq!(bytes.len(), 128);
    }

    /// Builds a frame for `input` with `preedit` composing (cursor visible unless hidden).
    fn with_preedit(input: &[u8], preedit: &str) -> Frame {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, input);
        let mut builder = FrameBuilder::new(CELL);
        builder.set_preedit(Some(preedit.to_owned()));
        builder
            .build(&grid, &mut glyphs, &FrameOptions::default())
            .clone()
    }

    #[test]
    fn preedit_is_drawn_underlined_at_the_cursor_instead_of_the_cursor() {
        let frame = with_preedit(b"", "\u{306b}\u{307b}"); // にほ: two wide characters
        assert_eq!(
            frame.rects,
            vec![
                rect(0.0, 0.0, 32.0, 16.0, BLACK), // background over its 4 cells
                rect(0.0, 13.0, 32.0, 1.0, WHITE), // underline
            ],
            "no cursor rect"
        );
        assert_eq!(frame.glyphs.len(), 2);
        assert!(frame.glyphs.iter().all(|g| g.color == WHITE));
    }

    #[test]
    fn preedit_hides_the_text_under_it() {
        // Cursor on "b": the composition covers it; a, c and d stay.
        let frame = with_preedit(b"abcd\x1b[2G", "x");
        assert_eq!(frame.glyphs.len(), 4, "a, x, c, d");
        assert_eq!(frame.rects[0], rect(8.0, 0.0, 8.0, 16.0, BLACK));
    }

    #[test]
    fn preedit_past_the_right_edge_is_cut_off() {
        // Cursor at column 9 of 10: one narrow character fits, a wide one doesn't.
        let frame = with_preedit(b"\x1b[10G", "a\u{4e16}");
        assert_eq!(frame.glyphs.len(), 1);
        assert_eq!(frame.rects[0], rect(72.0, 0.0, 8.0, 16.0, BLACK));
    }

    #[test]
    fn no_preedit_draws_the_cursor_as_usual() {
        let frame = with_preedit(b"", "");
        assert_eq!(frame.rects, vec![rect(0.0, 0.0, 8.0, 16.0, WHITE)]);
    }

    #[test]
    fn the_cursor_cell_is_reported_even_when_hidden() {
        let (frame, _) = frame_for(b"ab"); // cursor hidden by frame_for
        assert_eq!(frame.cursor_cell, Some([16.0, 0.0, 8.0, 16.0]));
        let wide = with_cursor("\u{4e16}\x1b[1G".as_bytes(), false);
        assert_eq!(
            wide.cursor_cell,
            Some([0.0, 0.0, 16.0, 16.0]),
            "two cells on a wide character"
        );
    }

    #[test]
    fn preedit_is_capped_and_stripped_of_control_characters() {
        let long = "x".repeat(100_000);
        let frame = with_preedit(b"", &long);
        assert_eq!(frame.glyphs.len(), 10, "one row's worth at most");
        // Without stripping, ESC and the newline would take cells of their own.
        let frame = with_preedit(b"", "a\u{1b}b\nc");
        assert_eq!(frame.rects[0].size[0], 24.0, "three cells: a, b, c");
    }

    fn block(top: u16, bottom: u16, status: Option<BlockStatus>) -> CommandBlock {
        CommandBlock {
            top,
            bottom,
            prompt_visible: true,
            status,
            duration: None,
        }
    }

    /// A 10 x 3 frame of `input` (cursor hidden) with `blocks`, padded by `pad` pixels.
    fn with_blocks(input: &str, blocks: Vec<CommandBlock>, pad: f32, scale: f32) -> Frame {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, format!("\x1b[?25l{input}").as_bytes());
        let mut builder = FrameBuilder::new(CELL);
        builder.set_command_blocks(blocks);
        let options = FrameOptions {
            origin: [pad, pad],
            scale,
            ..FrameOptions::default()
        };
        builder.build(&grid, &mut glyphs, &options).clone()
    }

    fn gray(level: u8) -> [f32; 4] {
        rgba(
            Rgb {
                r: level,
                g: level,
                b: level,
            },
            1.0,
        )
    }

    #[test]
    fn blocks_have_a_separator_a_status_bar_and_tint_failures() {
        let colors = grid(10, 3, b"").colors();
        let blocks = vec![
            block(0, 0, Some(BlockStatus::Succeeded)),
            block(1, 2, Some(BlockStatus::Failed)),
        ];
        let frame = with_blocks("", blocks, 8.0, 2.0);
        let tint = rgba(tinted(colors.red, colors.background, 8), 1.0);
        assert_eq!(
            frame.rects,
            vec![
                rect(0.0, 24.0, 96.0, 16.0, tint),
                rect(1.0, 8.0, 5.0, 16.0, rgba(colors.green, 1.0)),
                rect(0.0, 24.0, 96.0, 1.0, gray(38)),
                // Starts below its separator's row edge, apart from the bar above.
                rect(1.0, 26.0, 5.0, 30.0, rgba(colors.red, 1.0)),
            ],
            "no separator on the first visible row"
        );
    }

    #[test]
    fn without_padding_the_bar_covers_the_edge_of_the_first_column() {
        let blocks = vec![
            block(0, 0, Some(BlockStatus::Running)),
            block(1, 1, Some(BlockStatus::Finished)),
            block(2, 2, None),
        ];
        let frame = with_blocks("", blocks, 0.0, 1.0);
        assert_eq!(
            frame.rects,
            vec![
                rect(0.0, 0.0, 3.0, 16.0, gray(102)),
                rect(0.0, 16.0, 80.0, 1.0, gray(38)),
                rect(0.0, 17.0, 3.0, 15.0, gray(102)),
                rect(0.0, 32.0, 80.0, 1.0, gray(38)),
            ],
            "a waiting prompt has no bar"
        );
    }

    #[test]
    fn a_block_cut_off_above_has_only_its_bar() {
        let mut cut = block(0, 1, Some(BlockStatus::Failed));
        cut.prompt_visible = false;
        cut.duration = Some("2.0s".to_owned());
        let frame = with_blocks("", vec![cut], 0.0, 1.0);
        assert_eq!(frame.rects.len(), 1, "{:?}", frame.rects);
        assert!(
            frame.glyphs.is_empty(),
            "the duration belongs to the prompt row"
        );
    }

    /// The columns the duration "1.2s" is drawn in, on a row showing `input`.
    fn duration_columns(input: &str) -> Vec<u16> {
        let mut timed = block(0, 0, None);
        timed.duration = Some("1.2s".to_owned());
        let text = with_blocks(input, Vec::new(), 0.0, 1.0).glyphs.len();
        let frame = with_blocks(input, vec![timed], 0.0, 1.0);
        frame.glyphs[text..]
            .iter()
            .map(|g| {
                assert_eq!(g.color, gray(102));
                (0..10)
                    .rfind(|&x| f32::from(x) * 8.0 <= g.origin[0])
                    .expect("on a cell")
            })
            .collect()
    }

    #[test]
    fn the_duration_is_drawn_only_over_blank_cells() {
        assert_eq!(duration_columns("$ ls"), [6, 7, 8, 9], "right-aligned");
        // A right-hand prompt in the last two columns: left of it, with a space between.
        assert_eq!(duration_columns("$\x1b[9Grp"), [3, 4, 5, 6]);
        // A coloured background counts as taken, as does a wide character's second cell.
        assert_eq!(duration_columns("$\x1b[10G\x1b[41m \x1b[0m"), [4, 5, 6, 7]);
        assert_eq!(duration_columns("$\x1b[9G\u{4e16}"), [3, 4, 5, 6]);
        assert!(duration_columns("$ echo hi").is_empty(), "no room");
    }

    #[test]
    fn separators_and_tints_reach_the_drawables_right_edge() {
        let mut glyphs = GlyphCache::new(SyntheticSource::new(CELL));
        let grid = grid(10, 3, b"\x1b[?25l");
        let mut builder = FrameBuilder::new(CELL);
        builder.set_command_blocks(vec![block(1, 1, Some(BlockStatus::Failed))]);
        let options = FrameOptions {
            width: 87.0, // 7 px more than the 10 columns
            ..FrameOptions::default()
        };
        let frame = builder.build(&grid, &mut glyphs, &options);
        let full = frame
            .rects
            .iter()
            .filter(|r| (r.size[0] - 87.0).abs() < 0.5)
            .count();
        assert_eq!(full, 2, "{:?}", frame.rects);
    }
}
