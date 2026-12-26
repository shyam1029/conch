//! The glyph cache: rasterises each (grapheme, style) once through a [`GlyphSource`] and keeps
//! the bitmap in an [`Atlas`] for the GPU.
//!
//! Two atlases: coverage (gray) for ordinary text, which the renderer tints with the cell's
//! colour, and colour (BGRA) for emoji and other colour glyphs, drawn as they are.

use std::collections::HashMap;

use crate::atlas::{Atlas, AtlasFormat, AtlasRect};
use crate::{CellMetrics, FontStyle};

/// Atlas side length to start with; atlases grow on demand.
const INITIAL_ATLAS_SIZE: u32 = 512;
/// Most graphemes remembered (including empty ones) before the cache starts over at the next
/// frame: bounds memory when a program prints endless distinct junk.
const MAX_ENTRIES: usize = 65_536;
/// Default limit for the colour atlas: 4096² BGRA is 64 MiB (the gray atlas may reach
/// [`MAX_ATLAS_SIZE`](crate::MAX_ATLAS_SIZE), 64 MiB at one byte per pixel).
const MAX_COLOR_ATLAS_SIZE: u32 = 4096;

/// A rasterised glyph, as produced by a [`GlyphSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterGlyph {
    /// Bitmap width in pixels.
    pub width: u32,
    /// Bitmap height in pixels.
    pub height: u32,
    /// Bitmap left edge relative to the cell's left edge (can be negative).
    pub left: i32,
    /// Bitmap top edge relative to the cell's top edge (can be negative).
    pub top: i32,
    /// [`AtlasFormat::Gray8`] coverage, or [`AtlasFormat::Bgra8`] premultiplied colour.
    pub format: AtlasFormat,
    /// Rows of pixels, `width × height × bytes_per_pixel` bytes.
    pub pixels: Vec<u8>,
}

/// Something that turns graphemes into bitmaps: CoreText in the app, [`SyntheticSource`] in
/// tests.
pub trait GlyphSource {
    /// Rasterises `grapheme` (one terminal cell's text: a character plus any combining marks) in
    /// `style`. `None` for graphemes with no visible pixels, like a space.
    fn rasterize(&mut self, grapheme: &str, style: FontStyle) -> Option<RasterGlyph>;

    /// Shapes a run of cells (one ASCII character each) in `style`, for ligatures: one glyph ID
    /// per cell, in order, from `style`'s font. `None` if the run doesn't shape that way (then
    /// each cell is drawn by itself). Sources without shaping return `None`.
    fn shape(&mut self, cells: &[&str], style: FontStyle) -> Option<Vec<u16>> {
        let _ = (cells, style);
        None
    }

    /// Rasterises glyph `id` of `style`'s font (from [`shape`](Self::shape)), placed relative to
    /// its own cell (a ligature's last glyph reaches back over the cells before it).
    fn rasterize_glyph(&mut self, id: u16, style: FontStyle) -> Option<RasterGlyph> {
        let _ = (id, style);
        None
    }
}

/// Where a cached glyph is, and how to place it in a cell. Positions are device pixels, y down;
/// `rect` stays valid until the next [`GlyphCache::begin_frame`] that resets its atlas (growing
/// doesn't move it, so divide by the atlas size at draw time rather than storing UVs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyph {
    /// Which atlas holds it.
    pub format: AtlasFormat,
    /// Its rectangle in that atlas.
    pub rect: AtlasRect,
    /// Bitmap left edge relative to the cell's left edge.
    pub left: i32,
    /// Bitmap top edge relative to the cell's top edge.
    pub top: i32,
}

/// Rasterises glyphs on first use and keeps them in two atlases.
///
/// Call [`begin_frame`](Self::begin_frame) before looking up a frame's glyphs. Every glyph
/// returned until the next `begin_frame` stays valid. When an atlas is full at its size limit,
/// glyphs that don't fit are skipped (`None`) for the rest of that frame, and the next
/// `begin_frame` clears the atlas so they're rasterised again on demand. Only then do earlier
/// positions become stale; the atlas's [`generation`](Atlas::generation) changes, as it also does
/// when an atlas grows (which keeps positions valid but needs a new GPU texture).
#[derive(Debug)]
pub struct GlyphCache<S> {
    source: S,
    gray: Atlas,
    color: Atlas,
    /// Per style (indexed by [`style_index`]): grapheme → glyph, or `None` for empty glyphs.
    glyphs: [HashMap<String, Option<Glyph>>; 4],
    /// Per style: shaped glyph ID → glyph, or `None` for empty glyphs.
    shaped: [HashMap<u16, Option<Glyph>>; 4],
    /// Atlases (gray, colour) that filled up at their limit and are cleared at the next
    /// `begin_frame`.
    reset_pending: [bool; 2],
    /// Too many remembered graphemes: forget everything at the next `begin_frame`.
    forget_all_pending: bool,
    /// Entry limit (normally [`MAX_ENTRIES`]; lowered in tests).
    max_entries: usize,
}

/// What happened to one glyph request.
enum Stored {
    Glyph(Glyph),
    /// No pixels (or unusable): remembered as `None`.
    Empty,
    /// No room until the atlas is reset: not remembered, asked again later.
    Full,
}

impl<S: GlyphSource> GlyphCache<S> {
    /// Creates an empty cache.
    pub fn new(source: S) -> Self {
        Self::with_atlas_size(source, INITIAL_ATLAS_SIZE)
    }

    /// Creates an empty cache whose atlases start at `size` × `size` pixels.
    ///
    /// # Panics
    ///
    /// If `size` is zero or larger than [`MAX_ATLAS_SIZE`](crate::MAX_ATLAS_SIZE).
    pub fn with_atlas_size(source: S, size: u32) -> Self {
        let mut color = Atlas::new(AtlasFormat::Bgra8, size);
        color.set_max_size(MAX_COLOR_ATLAS_SIZE);
        Self {
            source,
            gray: Atlas::new(AtlasFormat::Gray8, size),
            color,
            glyphs: Default::default(),
            shaped: Default::default(),
            reset_pending: [false; 2],
            forget_all_pending: false,
            max_entries: MAX_ENTRIES,
        }
    }

    /// Starts a frame: clears any atlas that filled up during the previous one, and returns
    /// whether it did. Glyphs returned before this call may be stale afterwards; glyphs returned
    /// after it stay valid until the next call.
    pub fn begin_frame(&mut self) -> bool {
        if self.forget_all_pending {
            self.clear();
            return true;
        }
        let mut cleared = false;
        for format in [AtlasFormat::Gray8, AtlasFormat::Bgra8] {
            if std::mem::take(&mut self.reset_pending[format_index(format)]) {
                self.atlas_mut(format).clear();
                for glyphs in &mut self.glyphs {
                    glyphs.retain(|_, glyph| glyph.is_none_or(|g| g.format != format));
                }
                for glyphs in &mut self.shaped {
                    glyphs.retain(|_, glyph| glyph.is_none_or(|g| g.format != format));
                }
                cleared = true;
            }
        }
        cleared
    }

    /// Whether some glyphs were skipped this frame because an atlas was full: draw another frame
    /// soon (after [`begin_frame`](Self::begin_frame) makes room), even if nothing else changed.
    pub fn needs_reset(&self) -> bool {
        self.forget_all_pending || self.reset_pending.iter().any(|&pending| pending)
    }

    /// Forgets every glyph and empties both atlases (after a font or size change).
    pub fn clear(&mut self) {
        self.gray.clear();
        self.color.clear();
        for glyphs in &mut self.glyphs {
            glyphs.clear();
        }
        for glyphs in &mut self.shaped {
            glyphs.clear();
        }
        self.reset_pending = [false; 2];
        self.forget_all_pending = false;
    }

    /// Limits how large the atlases may grow (to bound memory). Glyphs already skipped as too
    /// large stay skipped until [`clear`](Self::clear).
    pub fn set_max_atlas_size(&mut self, max_size: u32) {
        self.gray.set_max_size(max_size);
        self.color.set_max_size(max_size);
    }

    /// The cached glyph for `grapheme` in `style`, rasterising it on first use. `None` if it has
    /// no visible pixels or is too large for an atlas.
    pub fn glyph(&mut self, grapheme: &str, style: FontStyle) -> Option<Glyph> {
        if let Some(cached) = self.glyphs[style_index(style)].get(grapheme) {
            return *cached;
        }
        let raster = self.source.rasterize(grapheme, style);
        let glyph = match self.store(raster) {
            Stored::Glyph(glyph) => Some(glyph),
            Stored::Empty => None,
            Stored::Full => return None,
        };
        self.glyphs[style_index(style)].insert(grapheme.to_owned(), glyph);
        self.count_entries();
        glyph
    }

    /// Shapes a run of cells for ligatures (see [`GlyphSource::shape`]).
    pub fn shape(&mut self, cells: &[&str], style: FontStyle) -> Option<Vec<u16>> {
        self.source.shape(cells, style)
    }

    /// The cached glyph for shaped glyph `id` in `style`, rasterising it on first use.
    pub fn shaped_glyph(&mut self, id: u16, style: FontStyle) -> Option<Glyph> {
        if let Some(cached) = self.shaped[style_index(style)].get(&id) {
            return *cached;
        }
        let raster = self.source.rasterize_glyph(id, style);
        let glyph = match self.store(raster) {
            Stored::Glyph(glyph) => Some(glyph),
            Stored::Empty => None,
            Stored::Full => return None,
        };
        self.shaped[style_index(style)].insert(id, glyph);
        self.count_entries();
        glyph
    }

    /// Too many remembered glyphs: forget them all at the next frame.
    fn count_entries(&mut self) {
        let entries = self.glyphs.iter().map(HashMap::len).sum::<usize>()
            + self.shaped.iter().map(HashMap::len).sum::<usize>();
        if entries >= self.max_entries {
            self.forget_all_pending = true;
        }
    }

    fn store(&mut self, raster: Option<RasterGlyph>) -> Stored {
        let Some(raster) = raster else {
            return Stored::Empty;
        };
        let max = self.atlas(raster.format).max_size();
        if raster.width > max || raster.height > max {
            return Stored::Empty;
        }
        let expected = raster.width as usize
            * raster.height as usize
            * raster.format.bytes_per_pixel() as usize;
        // Empty, inconsistent (a source bug), or larger than the atlas can ever be: skip it
        // rather than panic or wipe the atlas trying to make room.
        if expected == 0
            || raster.pixels.len() != expected
            || raster.width > max
            || raster.height > max
        {
            return Stored::Empty;
        }
        let Some(rect) = self.allocate(raster.format, raster.width, raster.height) else {
            return Stored::Full;
        };
        self.atlas_mut(raster.format).write(rect, &raster.pixels);
        Stored::Glyph(Glyph {
            format: raster.format,
            rect,
            left: raster.left,
            top: raster.top,
        })
    }

    /// Finds room in the atlas for `format`, growing it if needed. At the size limit, schedules a
    /// reset for the next `begin_frame` and returns `None`.
    fn allocate(&mut self, format: AtlasFormat, width: u32, height: u32) -> Option<AtlasRect> {
        loop {
            let atlas = self.atlas_mut(format);
            if let Some(rect) = atlas.allocate(width, height) {
                return Some(rect);
            }
            if !atlas.grow() {
                self.reset_pending[format_index(format)] = true;
                return None;
            }
        }
    }

    /// The atlas for `format` (read its data; take its dirty region with
    /// [`atlas_mut`](Self::atlas_mut)).
    pub fn atlas(&self, format: AtlasFormat) -> &Atlas {
        match format {
            AtlasFormat::Gray8 => &self.gray,
            AtlasFormat::Bgra8 => &self.color,
        }
    }

    /// Mutable access to an atlas, for [`Atlas::take_dirty`].
    pub fn atlas_mut(&mut self, format: AtlasFormat) -> &mut Atlas {
        match format {
            AtlasFormat::Gray8 => &mut self.gray,
            AtlasFormat::Bgra8 => &mut self.color,
        }
    }

    /// The glyph source.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Mutable access to the glyph source (for example to change its font); call
    /// [`clear`](Self::clear) afterwards so old glyphs aren't reused.
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }
}

fn format_index(format: AtlasFormat) -> usize {
    match format {
        AtlasFormat::Gray8 => 0,
        AtlasFormat::Bgra8 => 1,
    }
}

fn style_index(style: FontStyle) -> usize {
    match style {
        FontStyle::Regular => 0,
        FontStyle::Bold => 1,
        FontStyle::Italic => 2,
        FontStyle::BoldItalic => 3,
    }
}

/// A deterministic, font-free [`GlyphSource`] for tests and reference images: every grapheme
/// becomes a simple shape derived from all its codepoints and its style, so images don't depend
/// on installed fonts or OS versions.
///
/// - A space, a control character or empty text has no pixels.
/// - Emoji (U+1F000–U+1FAFF) are colour squares two cells wide, with a half-transparent border
///   (premultiplied) so blending is exercised.
/// - East Asian wide characters are gray boxes two cells wide.
/// - Everything else is a gray box inside one cell, standing on the baseline, whose height and
///   shade depend on the grapheme and style.
/// - Every bitmap's top-left pixel is brighter than the rest, so flipped or offset drawing shows.
#[derive(Debug, Clone)]
pub struct SyntheticSource {
    cell: CellMetrics,
}

impl SyntheticSource {
    /// The glyph ID a "->" pair's first cell shapes to: an empty spacer.
    pub const SPACER: u16 = 0xF000;
    /// The glyph ID a "->" pair's second cell shapes to: an arrow two cells wide, reaching back
    /// over the first cell (as coding fonts draw ligatures).
    pub const ARROW: u16 = 0xF001;

    /// A source drawing for cells of `cell`'s size.
    pub fn new(cell: CellMetrics) -> Self {
        Self { cell }
    }
}

impl GlyphSource for SyntheticSource {
    /// Shapes ASCII runs one glyph per character (the character's code), except "->", which
    /// becomes [`SPACER`](Self::SPACER) then [`ARROW`](Self::ARROW).
    fn shape(&mut self, cells: &[&str], _style: FontStyle) -> Option<Vec<u16>> {
        if cells.is_empty() || !cells.iter().all(|c| c.len() == 1 && c.is_ascii()) {
            return None;
        }
        let mut glyphs: Vec<u16> = cells.iter().map(|c| u16::from(c.as_bytes()[0])).collect();
        for i in 1..glyphs.len() {
            if glyphs[i - 1] == u16::from(b'-') && glyphs[i] == u16::from(b'>') {
                glyphs[i - 1] = Self::SPACER;
                glyphs[i] = Self::ARROW;
            }
        }
        Some(glyphs)
    }

    #[allow(clippy::cast_possible_wrap, reason = "cell sizes are small")]
    fn rasterize_glyph(&mut self, id: u16, style: FontStyle) -> Option<RasterGlyph> {
        match id {
            Self::SPACER => None,
            Self::ARROW => {
                let (width, height) = (self.cell.width * 2, 2);
                Some(RasterGlyph {
                    width,
                    height,
                    left: -(self.cell.width as i32),
                    top: (self.cell.height / 2) as i32,
                    format: AtlasFormat::Gray8,
                    pixels: vec![255; (width * height) as usize],
                })
            }
            _ => {
                let c = char::from(u8::try_from(id).ok()?);
                self.rasterize(&c.to_string(), style)
            }
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "cell sizes and codepoint-derived values are small"
    )]
    fn rasterize(&mut self, grapheme: &str, style: FontStyle) -> Option<RasterGlyph> {
        let first = grapheme.chars().next()?;
        if first == ' ' || first.is_control() {
            return None;
        }
        // Every codepoint counts, so "e" and "e\u{301}" (or emoji sequences) differ.
        let key = grapheme.chars().fold(0_u32, |hash, c| {
            hash.wrapping_mul(31).wrapping_add(u32::from(c))
        });
        let cp = u32::from(first);
        let cell = self.cell;
        if (0x1F000..=0x1FAFF).contains(&cp) {
            let (width, height) = (cell.width * 2, cell.height);
            let colour = [
                (key % 251) as u8,
                (key / 7 % 251) as u8,
                (key / 13 % 251) as u8,
            ];
            let mut pixels = Vec::with_capacity((width * height * 4) as usize);
            for y in 0..height {
                for x in 0..width {
                    let border = x == 0 || y == 0 || x + 1 == width || y + 1 == height;
                    let marker = x == 0 && y == 0;
                    let alpha: u16 = if marker || !border { 255 } else { 128 };
                    let premultiply = |c: u8| (u16::from(c) * alpha / 255) as u8;
                    let [b, g, r] = if marker { [255; 3] } else { colour };
                    pixels.extend([premultiply(b), premultiply(g), premultiply(r), alpha as u8]);
                }
            }
            return Some(RasterGlyph {
                width,
                height,
                left: 0,
                top: 0,
                format: AtlasFormat::Bgra8,
                pixels,
            });
        }
        let wide = matches!(
            cp,
            0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFF00..=0xFF60
        );
        let cells = if wide { 2 } else { 1 };
        let width = (cell.width * cells).saturating_sub(2).max(1);
        let tallest = cell.baseline.saturating_sub(1).max(1);
        let height = (2 + key % tallest).min(tallest);
        let shade = (64 + (key.wrapping_mul(37) + style_index(style) as u32 * 50) % 160) as u8;
        let mut pixels = vec![shade; (width * height) as usize];
        pixels[0] = 255; // orientation marker
        Some(RasterGlyph {
            width,
            height,
            left: 1,
            top: cell.baseline.saturating_sub(height) as i32,
            format: AtlasFormat::Gray8,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn cell() -> CellMetrics {
        CellMetrics {
            width: 8,
            height: 16,
            baseline: 12,
            underline_position: 13,
            underline_thickness: 1,
            strikethrough_position: 8,
            strikethrough_thickness: 1,
        }
    }

    /// Every rasterisation request, in order.
    type Calls = Rc<RefCell<Vec<(String, FontStyle)>>>;

    /// Wraps a source and records every rasterisation request.
    struct Counting {
        inner: SyntheticSource,
        calls: Calls,
    }

    impl GlyphSource for Counting {
        fn rasterize(&mut self, grapheme: &str, style: FontStyle) -> Option<RasterGlyph> {
            self.calls.borrow_mut().push((grapheme.to_owned(), style));
            self.inner.rasterize(grapheme, style)
        }
    }

    fn counting_cache(atlas_size: u32) -> (GlyphCache<Counting>, Calls) {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let source = Counting {
            inner: SyntheticSource::new(cell()),
            calls: Rc::clone(&calls),
        };
        (GlyphCache::with_atlas_size(source, atlas_size), calls)
    }

    #[test]
    fn glyphs_are_rasterized_once_then_cached() {
        let (mut cache, calls) = counting_cache(64);
        let first = cache.glyph("a", FontStyle::Regular).expect("a has pixels");
        let again = cache.glyph("a", FontStyle::Regular).expect("cached");
        assert_eq!(first, again);
        assert_eq!(calls.borrow().len(), 1);
    }

    #[test]
    fn styles_are_cached_separately() {
        let (mut cache, calls) = counting_cache(64);
        cache.glyph("a", FontStyle::Regular);
        cache.glyph("a", FontStyle::Bold);
        assert_eq!(calls.borrow().len(), 2);
    }

    #[test]
    fn empty_glyphs_are_cached_as_none() {
        let (mut cache, calls) = counting_cache(64);
        assert_eq!(cache.glyph(" ", FontStyle::Regular), None);
        assert_eq!(cache.glyph(" ", FontStyle::Regular), None);
        assert_eq!(calls.borrow().len(), 1, "a space is asked for once");
    }

    #[test]
    fn colour_glyphs_go_to_the_colour_atlas() {
        let mut cache = GlyphCache::new(SyntheticSource::new(cell()));
        let text = cache.glyph("a", FontStyle::Regular).expect("a");
        let emoji = cache.glyph("🙂", FontStyle::Regular).expect("emoji");
        assert_eq!(text.format, AtlasFormat::Gray8);
        assert_eq!(emoji.format, AtlasFormat::Bgra8);
        assert!(
            cache
                .atlas(AtlasFormat::Bgra8)
                .data()
                .iter()
                .any(|&b| b != 0)
        );
    }

    #[test]
    fn glyph_pixels_land_in_the_atlas() {
        let mut cache = GlyphCache::new(SyntheticSource::new(cell()));
        let raster = SyntheticSource::new(cell())
            .rasterize("x", FontStyle::Regular)
            .expect("x");
        let glyph = cache.glyph("x", FontStyle::Regular).expect("x");
        let atlas = cache.atlas(AtlasFormat::Gray8);
        let size = atlas.size() as usize;
        let width = glyph.rect.width as usize;
        for row in 0..glyph.rect.height as usize {
            let start = (glyph.rect.y as usize + row) * size + glyph.rect.x as usize;
            assert_eq!(
                &atlas.data()[start..start + width],
                &raster.pixels[row * width..(row + 1) * width],
                "row {row}"
            );
        }
        assert_eq!((glyph.left, glyph.top), (raster.left, raster.top));
    }

    #[test]
    fn a_full_atlas_grows() {
        let (mut cache, _) = counting_cache(16);
        for c in 'a'..='z' {
            cache.glyph(&c.to_string(), FontStyle::Regular);
        }
        assert!(cache.atlas(AtlasFormat::Gray8).size() > 16);
    }

    /// A source whose glyphs are 4 px tall boxes, 4 px wide per character: "aaaaaaaaaa" is 40 px.
    /// Colour if the text starts with '#'. A `!` makes it return a broken bitmap.
    struct Boxes;

    impl GlyphSource for Boxes {
        fn rasterize(&mut self, grapheme: &str, _style: FontStyle) -> Option<RasterGlyph> {
            let width = 4 * u32::try_from(grapheme.chars().count()).ok()?;
            let format = if grapheme.starts_with('#') {
                AtlasFormat::Bgra8
            } else {
                AtlasFormat::Gray8
            };
            let mut len = (width * 4 * format.bytes_per_pixel()) as usize;
            if grapheme.contains('!') {
                len -= 1;
            }
            Some(RasterGlyph {
                width,
                height: 4,
                left: 0,
                top: 0,
                format,
                pixels: vec![200; len],
            })
        }
    }

    #[test]
    fn a_full_atlas_is_only_cleared_at_the_next_frame() {
        let mut cache = GlyphCache::with_atlas_size(Boxes, 16);
        cache.set_max_atlas_size(32);
        cache.begin_frame();
        let first = cache.glyph("ab", FontStyle::Regular).expect("first");
        // Fill the atlas until a glyph doesn't fit.
        let mut n = 0_u32;
        while cache
            .glyph(&format!("{n:03}"), FontStyle::Regular)
            .is_some()
        {
            n += 1;
            assert!(n < 1000, "never filled");
        }
        let generation = cache.atlas(AtlasFormat::Gray8).generation();
        assert!(cache.needs_reset(), "a redraw is needed");
        // Within the frame, earlier glyphs are untouched.
        let atlas = cache.atlas(AtlasFormat::Gray8);
        let size = atlas.size() as usize;
        assert_eq!(
            atlas.data()[first.rect.y as usize * size + first.rect.x as usize],
            200
        );
        assert_eq!(
            cache.glyph("ab", FontStyle::Regular),
            Some(first),
            "still cached"
        );
        // The next frame starts with a cleared atlas, and glyphs come back on demand.
        assert!(cache.begin_frame(), "cleared");
        assert!(!cache.needs_reset());
        assert_ne!(cache.atlas(AtlasFormat::Gray8).generation(), generation);
        assert!(
            cache
                .glyph(&format!("{n:03}"), FontStyle::Regular)
                .is_some(),
            "fits now"
        );
    }

    #[test]
    fn an_oversized_glyph_is_skipped_without_touching_the_atlas() {
        let mut cache = GlyphCache::with_atlas_size(Boxes, 16);
        cache.set_max_atlas_size(32);
        let small = cache.glyph("ab", FontStyle::Regular).expect("small");
        let (size, generation) = {
            let atlas = cache.atlas(AtlasFormat::Gray8);
            (atlas.size(), atlas.generation())
        };
        assert_eq!(
            cache.glyph("aaaaaaaaaa", FontStyle::Regular),
            None,
            "40 px > 32 px limit"
        );
        cache.begin_frame();
        let atlas = cache.atlas(AtlasFormat::Gray8);
        assert_eq!(
            (atlas.size(), atlas.generation()),
            (size, generation),
            "not grown or cleared"
        );
        assert_eq!(cache.glyph("ab", FontStyle::Regular), Some(small));
    }

    #[test]
    fn a_broken_bitmap_is_skipped_instead_of_panicking() {
        let mut cache = GlyphCache::new(Boxes);
        assert_eq!(cache.glyph("a!", FontStyle::Regular), None);
    }

    #[test]
    fn storing_a_glyph_marks_its_atlas_dirty() {
        let mut cache = GlyphCache::new(Boxes);
        let glyph = cache.glyph("ab", FontStyle::Regular).expect("glyph");
        let dirty = cache
            .atlas_mut(AtlasFormat::Gray8)
            .take_dirty()
            .expect("dirty");
        assert!(
            dirty.x <= glyph.rect.x && dirty.x + dirty.width >= glyph.rect.x + glyph.rect.width
        );
        assert_eq!(cache.atlas_mut(AtlasFormat::Bgra8).take_dirty(), None);
    }

    #[test]
    fn resetting_one_atlas_keeps_the_other_and_empty_glyphs() {
        let (mut cache, calls) = counting_cache(16);
        cache.set_max_atlas_size(32);
        cache.glyph("a", FontStyle::Regular).expect("gray");
        cache.glyph(" ", FontStyle::Regular);
        // Fill the colour atlas (emoji are 16x16 here).
        let mut emoji = 0x1F600_u32;
        while cache
            .glyph(
                &char::from_u32(emoji).expect("emoji").to_string(),
                FontStyle::Regular,
            )
            .is_some()
        {
            emoji += 1;
        }
        cache.begin_frame();
        let before = calls.borrow().len();
        cache.glyph("a", FontStyle::Regular);
        cache.glyph(" ", FontStyle::Regular);
        assert_eq!(
            calls.borrow().len(),
            before,
            "gray glyphs and empty glyphs survive"
        );
    }

    #[test]
    fn clear_forgets_everything() {
        let (mut cache, calls) = counting_cache(64);
        cache.glyph("a", FontStyle::Regular);
        cache.clear();
        cache.glyph("a", FontStyle::Regular);
        assert_eq!(calls.borrow().len(), 2);
    }

    #[test]
    fn too_many_remembered_graphemes_start_over_at_the_next_frame() {
        let (mut cache, calls) = counting_cache(64);
        cache.max_entries = 4;
        for text in [" ", "\u{200b}", "a", "b"] {
            cache.glyph(text, FontStyle::Regular);
        }
        assert!(cache.needs_reset(), "limit reached");
        cache.glyph("a", FontStyle::Regular);
        assert_eq!(calls.borrow().len(), 4, "still cached within the frame");
        assert!(cache.begin_frame());
        cache.glyph("a", FontStyle::Regular);
        assert_eq!(calls.borrow().len(), 5, "forgotten after the frame");
    }

    #[test]
    fn the_colour_atlas_is_limited_to_4096() {
        let cache = GlyphCache::new(Boxes);
        assert_eq!(cache.atlas(AtlasFormat::Bgra8).max_size(), 4096);
        assert_eq!(
            cache.atlas(AtlasFormat::Gray8).max_size(),
            crate::MAX_ATLAS_SIZE
        );
    }

    #[test]
    fn a_glyph_larger_than_the_atlas_limit_is_skipped() {
        let mut cache = GlyphCache::with_atlas_size(SyntheticSource::new(cell()), 4);
        cache.set_max_atlas_size(4);
        assert_eq!(cache.glyph("a", FontStyle::Regular), None);
    }

    #[test]
    fn synthetic_source_is_deterministic_and_cell_shaped() {
        let mut a = SyntheticSource::new(cell());
        let mut b = SyntheticSource::new(cell());
        let ga = a.rasterize("g", FontStyle::Regular).expect("g");
        assert_eq!(Some(&ga), b.rasterize("g", FontStyle::Regular).as_ref());
        assert_eq!(ga.format, AtlasFormat::Gray8);
        assert!(ga.width < cell().width && ga.height <= cell().baseline);
        assert_eq!(ga.pixels.len(), (ga.width * ga.height) as usize);
        // Styles look different, so style bugs show up in images.
        let bold = a.rasterize("g", FontStyle::Bold).expect("g");
        assert_ne!(ga.pixels, bold.pixels);
    }

    #[test]
    fn synthetic_glyphs_depend_on_every_codepoint() {
        let mut source = SyntheticSource::new(cell());
        let plain = source.rasterize("e", FontStyle::Regular);
        let accented = source.rasterize("e\u{301}", FontStyle::Regular);
        assert_ne!(plain, accented);
        assert_eq!(
            source.rasterize("\t", FontStyle::Regular),
            None,
            "control characters"
        );
        let glyph = plain.expect("e");
        assert_eq!(glyph.pixels[0], 255, "top-left marker");
        assert!(glyph.pixels[1..].iter().all(|&p| p < 255));
    }

    #[test]
    fn synthetic_wide_characters_span_two_cells() {
        let mut source = SyntheticSource::new(cell());
        let wide = source.rasterize("世", FontStyle::Regular).expect("wide");
        assert!(wide.width > cell().width);
        let emoji = source.rasterize("🙂", FontStyle::Regular).expect("emoji");
        assert_eq!(emoji.format, AtlasFormat::Bgra8);
        assert_eq!(
            emoji.pixels.len(),
            (emoji.width * emoji.height * 4) as usize
        );
        // The border (after the marker pixel) is half transparent and premultiplied.
        let border = &emoji.pixels[4..8];
        assert_eq!(border[3], 128);
        assert!(border[..3].iter().all(|&c| c <= 128));
    }
}
