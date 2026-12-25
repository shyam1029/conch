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
}

/// Where a cached glyph is, and how to place it in a cell.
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
/// When an atlas reaches its size limit it's cleared and refilled on demand, which changes its
/// [`generation`](Atlas::generation): a renderer that sees the generation change while building a
/// frame should look its glyphs up again.
#[derive(Debug)]
pub struct GlyphCache<S> {
    source: S,
    gray: Atlas,
    color: Atlas,
    /// Per style (indexed by [`style_index`]): grapheme → glyph, or `None` for empty glyphs.
    glyphs: [HashMap<String, Option<Glyph>>; 4],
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
        Self {
            source,
            gray: Atlas::new(AtlasFormat::Gray8, size),
            color: Atlas::new(AtlasFormat::Bgra8, size),
            glyphs: Default::default(),
        }
    }

    /// Limits how large the atlases may grow (to bound memory).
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
        let glyph = self.rasterize_and_store(grapheme, style);
        self.glyphs[style_index(style)].insert(grapheme.to_owned(), glyph);
        glyph
    }

    fn rasterize_and_store(&mut self, grapheme: &str, style: FontStyle) -> Option<Glyph> {
        let raster = self.source.rasterize(grapheme, style)?;
        if raster.width == 0 || raster.height == 0 {
            return None;
        }
        let rect = self.allocate(raster.format, raster.width, raster.height)?;
        self.atlas_mut(raster.format).write(rect, &raster.pixels);
        Some(Glyph {
            format: raster.format,
            rect,
            left: raster.left,
            top: raster.top,
        })
    }

    /// Finds room in the atlas for `format`: as is, after growing, or after clearing it.
    fn allocate(&mut self, format: AtlasFormat, width: u32, height: u32) -> Option<AtlasRect> {
        loop {
            let atlas = self.atlas_mut(format);
            if let Some(rect) = atlas.allocate(width, height) {
                return Some(rect);
            }
            if !atlas.grow() {
                break;
            }
        }
        // At the size limit: start over. Glyphs in this atlas are forgotten and come back on
        // demand.
        self.atlas_mut(format).clear();
        for glyphs in &mut self.glyphs {
            glyphs.retain(|_, glyph| glyph.is_none_or(|g| g.format != format));
        }
        self.atlas_mut(format).allocate(width, height)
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
/// becomes a simple shape derived from its codepoint and style, so images don't depend on
/// installed fonts or OS versions.
///
/// - A space (or empty text) has no pixels.
/// - Emoji (U+1F000–U+1FAFF) are solid colour squares two cells wide.
/// - East Asian wide characters are gray boxes two cells wide.
/// - Everything else is a gray box inside one cell, standing on the baseline, whose height and
///   shade depend on the codepoint and style.
#[derive(Debug, Clone)]
pub struct SyntheticSource {
    cell: CellMetrics,
}

impl SyntheticSource {
    /// A source drawing for cells of `cell`'s size.
    pub fn new(cell: CellMetrics) -> Self {
        Self { cell }
    }
}

impl GlyphSource for SyntheticSource {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "cell sizes and codepoint-derived values are small"
    )]
    fn rasterize(&mut self, grapheme: &str, style: FontStyle) -> Option<RasterGlyph> {
        let first = grapheme.chars().next()?;
        if first == ' ' {
            return None;
        }
        let cp = u32::from(first);
        let cell = self.cell;
        let shade = (64 + (cp * 37 + style_index(style) as u32 * 50) % 192) as u8;
        if (0x1F000..=0x1FAFF).contains(&cp) {
            let (width, height) = (cell.width * 2, cell.height);
            let bgra = [
                (cp % 251) as u8,
                (cp * 7 % 251) as u8,
                (cp * 13 % 251) as u8,
                255,
            ];
            let pixels = bgra.repeat((width * height) as usize);
            return Some(RasterGlyph {
                width,
                height,
                left: 0,
                top: 0,
                format: AtlasFormat::Bgra8,
                pixels,
            });
        }
        let wide = matches!(cp, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFF00..=0xFF60);
        let cells = if wide { 2 } else { 1 };
        let width = (cell.width * cells).saturating_sub(2).max(1);
        let tallest = cell.baseline.saturating_sub(1).max(1);
        let height = (2 + cp % tallest).min(tallest);
        Some(RasterGlyph {
            width,
            height,
            left: 1,
            top: (cell.baseline - height) as i32,
            format: AtlasFormat::Gray8,
            pixels: vec![shade; (width * height) as usize],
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
        let row0 = glyph.rect.y as usize * size + glyph.rect.x as usize;
        assert_eq!(
            &atlas.data()[row0..row0 + glyph.rect.width as usize],
            &raster.pixels[..raster.width as usize]
        );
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

    #[test]
    fn at_the_size_limit_the_atlas_is_cleared_and_glyphs_rasterized_again() {
        let (mut cache, calls) = counting_cache(16);
        cache.set_max_atlas_size(32);
        let first = cache.glyph("a", FontStyle::Regular).expect("a");
        let generation = cache.atlas(AtlasFormat::Gray8).generation();
        // Far more glyphs than a 32x32 atlas holds.
        for c in ('A'..='Z').chain('0'..='9') {
            cache.glyph(&c.to_string(), FontStyle::Regular);
        }
        assert_eq!(
            cache.atlas(AtlasFormat::Gray8).size(),
            32,
            "never above the limit"
        );
        assert_ne!(
            cache.atlas(AtlasFormat::Gray8).generation(),
            generation,
            "cleared"
        );
        // "a" was dropped by the clear, so asking again rasterises it again.
        let before = calls.borrow().len();
        let again = cache.glyph("a", FontStyle::Regular).expect("a");
        assert_eq!(calls.borrow().len(), before + 1);
        assert_eq!((again.left, again.top), (first.left, first.top));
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
    }
}
