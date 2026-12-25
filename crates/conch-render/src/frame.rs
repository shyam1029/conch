//! Building one frame's GPU instances from the cell grid and the glyph cache.

#![allow(
    clippy::cast_precision_loss,
    reason = "pixel coordinates and sizes are far below 2^24, so they're exact in f32"
)]

use bytemuck::{Pod, Zeroable};
use conch_font::{AtlasFormat, CellMetrics, FontStyle, GlyphCache, GlyphSource};
use conch_vt::{CellWidth, CursorStyle, Rgb, Underline};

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
}

/// Builds frames, reusing its buffers between them.
#[derive(Debug)]
pub struct FrameBuilder {
    cell: CellMetrics,
    frame: Frame,
}

impl FrameBuilder {
    /// A builder for cells of `cell`'s size.
    pub fn new(cell: CellMetrics) -> Self {
        Self {
            cell,
            frame: Frame::default(),
        }
    }

    /// Builds the frame for `grid`. `cursor_blink_on` is the blink phase (pass `true` for a
    /// steady cursor). Starts a new glyph-cache frame (see [`GlyphCache::begin_frame`]).
    pub fn build<S: GlyphSource>(
        &mut self,
        grid: &CellGrid,
        glyphs: &mut GlyphCache<S>,
        cursor_blink_on: bool,
    ) -> &Frame {
        glyphs.begin_frame();
        let colors = grid.colors();
        let (default_foreground, default_background) = (colors.foreground, colors.background);
        let cursor = grid.cursor();
        let cursor_cell = cursor
            .position
            .filter(|_| cursor.visible && cursor_blink_on)
            .map(|p| (p.x, p.y));
        let cursor_color = colors.cursor.unwrap_or(default_foreground);

        let frame = &mut self.frame;
        frame.rects.clear();
        frame.glyphs.clear();
        frame.clear_color = rgba(default_background, 1.0);
        let (cw, ch) = (self.cell.width as f32, self.cell.height as f32);
        let size = grid.size();

        // Backgrounds, merged into runs of equal colour per row.
        for y in 0..size.rows {
            let mut run: Option<(u16, Rgb)> = None;
            for x in 0..=size.cols {
                let bg = (x < size.cols)
                    .then(|| resolve(grid.cell(x, y), default_foreground, default_background).1)
                    .filter(|&bg| bg != default_background);
                if run.map(|(_, c)| Some(c)) != Some(bg) {
                    if let Some((start, color)) = run.take() {
                        frame.rects.push(RectInstance {
                            origin: [f32::from(start) * cw, f32::from(y) * ch],
                            size: [f32::from(x - start) * cw, ch],
                            color: rgba(color, 1.0),
                        });
                    }
                    run = bg.map(|c| (x, c));
                }
            }
        }

        // The block cursor is a background; other shapes are drawn below.
        if let Some((cx, cy)) = cursor_cell {
            let (x, y) = (f32::from(cx) * cw, f32::from(cy) * ch);
            let color = rgba(cursor_color, 1.0);
            let thin = 2.0_f32.min(cw).min(ch);
            let rects: &[([f32; 2], [f32; 2])] = match cursor.style {
                CursorStyle::Block => &[([x, y], [cw, ch])],
                CursorStyle::Bar => &[([x, y], [thin, ch])],
                CursorStyle::Underline => &[([x, y + ch - thin], [cw, thin])],
                CursorStyle::BlockHollow => &[
                    ([x, y], [cw, 1.0]),
                    ([x, y + ch - 1.0], [cw, 1.0]),
                    ([x, y], [1.0, ch]),
                    ([x + cw - 1.0, y], [1.0, ch]),
                ],
            };
            frame
                .rects
                .extend(rects.iter().map(|&(origin, size)| RectInstance {
                    origin,
                    size,
                    color,
                }));
        }

        // Glyphs and decorations.
        for y in 0..size.rows {
            for x in 0..size.cols {
                let cell = grid.cell(x, y);
                if cell.width == CellWidth::SpacerTail || cell.width == CellWidth::SpacerHead {
                    continue;
                }
                let (mut fg, _) = resolve(cell, default_foreground, default_background);
                let under_block_cursor =
                    cursor_cell == Some((x, y)) && cursor.style == CursorStyle::Block;
                if under_block_cursor {
                    fg = resolve(cell, default_foreground, default_background).1;
                }
                let alpha = if cell.style.faint() { 0.5 } else { 1.0 };
                let color = rgba(fg, alpha);
                let origin = [f32::from(x) * cw, f32::from(y) * ch];
                let span = if cell.width == CellWidth::Wide {
                    2.0
                } else {
                    1.0
                };
                self.push_decorations(origin, span * cw, cell, color);
                if cell.text.is_empty() || cell.style.invisible() {
                    continue;
                }
                if let Some(glyph) = glyphs.glyph(&cell.text, font_style(cell)) {
                    let wide = cell.width == CellWidth::Wide;
                    let span = Span {
                        origin,
                        width: span * cw,
                        height: ch,
                        wide,
                    };
                    self.frame.glyphs.push(place(glyph, span, color));
                }
            }
        }
        self.frame.needs_redraw = glyphs.needs_reset();
        &self.frame
    }

    /// Underline(s) and strikethrough for a cell `width` pixels wide at `origin`.
    fn push_decorations(&mut self, origin: [f32; 2], width: f32, cell: &GridCell, color: [f32; 4]) {
        let m = self.cell;
        let line = |top: u32, thickness: u32| RectInstance {
            origin: [origin[0], origin[1] + top as f32],
            size: [width, thickness as f32],
            color,
        };
        match cell.style.underline() {
            Underline::None => {}
            Underline::Double => {
                let second = m
                    .underline_position
                    .saturating_sub(2 * m.underline_thickness);
                self.frame.rects.push(line(second, m.underline_thickness));
                self.frame
                    .rects
                    .push(line(m.underline_position, m.underline_thickness));
            }
            // Curly, dotted and dashed are drawn as single lines for now.
            _ => self
                .frame
                .rects
                .push(line(m.underline_position, m.underline_thickness)),
        }
        if cell.style.strikethrough() {
            self.frame
                .rects
                .push(line(m.strikethrough_position, m.strikethrough_thickness));
        }
    }
}

/// A cell's foreground and background after defaults and inverse video (and selection, drawn as
/// inverse until selection colours arrive).
fn resolve(cell: &GridCell, default_foreground: Rgb, default_background: Rgb) -> (Rgb, Rgb) {
    let fg = cell.fg.unwrap_or(default_foreground);
    let bg = cell.bg.unwrap_or(default_background);
    if cell.style.inverse() == cell.selected {
        (fg, bg)
    } else {
        (bg, fg)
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
        position[0] = origin[0] + (span_width - size[0]) / 2.0;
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
            .build(&grid, &mut glyphs, true)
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
        let b = glyphs.glyph("b", FontStyle::Regular).expect("b");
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
    fn faint_text_is_half_transparent() {
        let (frame, _) = frame_for(b"\x1b[2mx");
        assert!((frame.glyphs[0].color[3] - 0.5).abs() < 1e-6);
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
            .build(&grid, &mut glyphs, true)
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
        FrameBuilder::new(CELL)
            .build(&grid, &mut glyphs, blink_on)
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
            .build(&grid, &mut glyphs, true)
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
}
