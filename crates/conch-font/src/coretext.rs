//! The real [`GlyphSource`]: rasterises graphemes with CoreText.
//!
//! Each grapheme is laid out as a `CTLine`, so CoreText does the hard parts: it picks fallback
//! fonts for characters the terminal font lacks (CJK, emoji, symbols), and combines accents and
//! emoji sequences into one image. The line is drawn in white into a premultiplied BGRA bitmap.
//! If any font CoreText used is a colour font (Apple Color Emoji), the bitmap is kept as colour;
//! otherwise only its alpha channel is kept, as coverage the renderer tints with the text colour.
//!
//! Bitmaps are drawn at their natural size. Fitting wide or oversized glyphs (CJK centred across
//! two cells, emoji scaled into their cells) is the renderer's job: only it knows how many cells
//! a grapheme occupies. Glyphs aren't clipped to their cell (italic overhang is normal).
//!
//! Text is drawn antialiased without font smoothing (stem darkening); whether it needs a
//! contrast boost to match Terminal.app's weight is judged on screen when text is first drawn
//! in the window (M1 T9).

use std::ptr::NonNull;

use objc2_core_foundation::{
    CFArray, CFAttributedString, CFBoolean, CFDictionary, CFRange, CFRetained, CFString, CFType,
    CGFloat, CGPoint, CGRect,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData, CGColorSpace,
    CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_core_text::{
    CTFont, CTFontOrientation, CTFontSymbolicTraits, CTLine, CTLineBoundsOptions, CTRun,
    kCTFontAttributeName, kCTForegroundColorFromContextAttributeName,
};

use crate::atlas::AtlasFormat;
use crate::glyph::{GlyphSource, RasterGlyph};
use crate::{CellMetrics, FontSet, FontStyle};

/// Empty pixels added around every bitmap, so antialiased edges just outside the outline's
/// bounding box are never cut off.
const MARGIN: CGFloat = 1.0;
/// Longest grapheme drawn, in characters. libghostty-vt keeps far fewer per cell; anything longer
/// is junk from a program and isn't worth shaping.
const MAX_GRAPHEME_CHARS: usize = 128;

/// The longest run shaped at once, in cells (a row; longer runs are drawn cell by cell).
const MAX_SHAPED_CELLS: usize = 1024;

/// A [`GlyphSource`] that draws with a [`FontSet`] through CoreText, falling back to other
/// installed fonts for characters the font set lacks.
///
/// `Send` (like [`FontSet`]), so it can live on the render thread.
#[derive(Debug)]
pub struct CoreTextSource {
    fonts: FontSet,
    metrics: CellMetrics,
}

impl CoreTextSource {
    /// A source drawing with `fonts`.
    pub fn new(fonts: FontSet) -> Self {
        let metrics = fonts.metrics();
        Self { fonts, metrics }
    }

    /// The cell metrics glyphs are positioned against.
    pub fn metrics(&self) -> CellMetrics {
        self.metrics
    }

    /// The font set.
    pub fn fonts(&self) -> &FontSet {
        &self.fonts
    }

    /// Largest bitmap side drawn: about four cells, generous for any real glyph (wide CJK, emoji,
    /// italic overhang) but small enough that hostile text can't force huge bitmaps.
    fn max_side(&self) -> CGFloat {
        CGFloat::from(4 * self.metrics.width.max(self.metrics.height) + 2).max(64.0)
    }
}

impl GlyphSource for CoreTextSource {
    fn rasterize(&mut self, grapheme: &str, style: FontStyle) -> Option<RasterGlyph> {
        if grapheme.is_empty() || grapheme.chars().nth(MAX_GRAPHEME_CHARS).is_some() {
            return None;
        }
        let line = make_line(grapheme, &self.fonts, style)?;
        // Tight bounds of the glyph outlines, relative to the line's origin on the baseline
        // (y up), plus a margin.
        // SAFETY: `line` is a valid CTLine; this only reads it.
        let bounds = unsafe { line.bounds_with_options(CTLineBoundsOptions::UseGlyphPathBounds) };
        if !(bounds.size.width > 0.0 && bounds.size.height > 0.0) {
            return None; // nothing visible (a space), or NaN
        }
        let colour = uses_colour_font(&line);
        self.bitmap(bounds, colour, |context, x, y| {
            CGContext::set_text_position(Some(context), x, y);
            // SAFETY: valid line and context; drawing writes only into the context's own bitmap.
            unsafe { line.draw(context) };
        })
    }

    /// Shapes an ASCII run as one CoreText line and keeps the result only if it's one glyph
    /// per cell, in order, from `style`'s own font (no fallback font, no reordering): then a
    /// ligature is a spacer glyph followed by a glyph reaching back over it.
    fn shape(&mut self, cells: &[&str], style: FontStyle) -> Option<Vec<u16>> {
        let printable = |c: &&str| c.len() == 1 && c.as_bytes()[0].is_ascii_graphic();
        if cells.is_empty() || cells.len() > MAX_SHAPED_CELLS || !cells.iter().all(printable) {
            return None;
        }
        let font = self.fonts.font(style);
        // SAFETY: a valid font; read-only getter.
        if unsafe { font.symbolic_traits() }.contains(CTFontSymbolicTraits::TraitColorGlyphs) {
            return None;
        }
        let line = make_line(&cells.concat(), &self.fonts, style)?;
        // SAFETY: CTLineGetGlyphRuns returns an array of CTRun objects (documented).
        let runs: CFRetained<CFArray<CTRun>> =
            unsafe { CFRetained::cast_unchecked(line.glyph_runs()) };
        let mut runs = runs.iter();
        let (Some(run), None) = (runs.next(), runs.next()) else {
            return None; // several runs: a fallback font or a style change
        };
        if !run_uses_font(&run, font) {
            return None;
        }
        // SAFETY: a valid run; read-only getter.
        let count = usize::try_from(unsafe { run.glyph_count() }).ok()?;
        if count != cells.len() {
            return None;
        }
        let mut glyphs = vec![0_u16; count];
        let mut indices: Vec<isize> = vec![0; count];
        let all = CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: both buffers hold `count` entries, the run's glyph count; a zero-length range
        // asks for all of them (CTRun.h).
        unsafe {
            run.glyphs(all, NonNull::new(glyphs.as_mut_ptr())?);
            run.string_indices(all, NonNull::new(indices.as_mut_ptr())?);
        }
        let in_order = indices
            .iter()
            .enumerate()
            .all(|(i, &index)| usize::try_from(index).is_ok_and(|index| index == i));
        in_order.then_some(glyphs)
    }

    fn rasterize_glyph(&mut self, id: u16, style: FontStyle) -> Option<RasterGlyph> {
        let font = self.fonts.font(style);
        let mut glyph = id;
        // SAFETY: one glyph and NULL for the per-glyph rects; returns the overall bounds.
        let bounds = unsafe {
            font.bounding_rects_for_glyphs(
                CTFontOrientation::Default,
                NonNull::from(&mut glyph),
                std::ptr::null_mut(),
                1,
            )
        };
        if !(bounds.size.width > 0.0 && bounds.size.height > 0.0) {
            return None; // nothing visible (a ligature's spacer), or NaN
        }
        self.bitmap(bounds, false, |context, x, y| {
            let mut position = CGPoint { x, y };
            // SAFETY: one glyph at one position, drawn into the context's own bitmap.
            unsafe {
                font.draw_glyphs(
                    NonNull::from(&mut glyph),
                    NonNull::from(&mut position),
                    1,
                    context,
                );
            }
        })
    }
}

impl CoreTextSource {
    /// Draws something with outline `bounds` (relative to its origin on the baseline, y up)
    /// into a bitmap with a margin, `draw` getting the origin's place in the bitmap. Coverage
    /// unless `colour`.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bitmap bounds are small, checked against max_side before converting"
    )]
    fn bitmap(
        &self,
        bounds: CGRect,
        colour: bool,
        draw: impl FnOnce(&CGContext, CGFloat, CGFloat),
    ) -> Option<RasterGlyph> {
        let x0 = (bounds.origin.x - MARGIN).floor();
        let y0 = (bounds.origin.y - MARGIN).floor();
        let x1 = (bounds.origin.x + bounds.size.width + MARGIN).ceil();
        let y1 = (bounds.origin.y + bounds.size.height + MARGIN).ceil();
        let (width, height) = (x1 - x0, y1 - y0);
        let max = self.max_side();
        let sane = |v: CGFloat| v.is_finite() && v.abs() <= max;
        if !(width <= max && height <= max && sane(x0) && sane(y1)) {
            return None; // absurd (hostile or broken) bounds
        }
        let (width, height) = (width as u32, height as u32);
        let mut pixels = render(width, height, |context| draw(context, -x0, -y0))?;
        let format = if colour {
            AtlasFormat::Bgra8
        } else {
            // Keep only the alpha (coverage), compacting in place.
            for i in 0..pixels.len() / 4 {
                pixels[i] = pixels[i * 4 + 3];
            }
            pixels.truncate(pixels.len() / 4);
            AtlasFormat::Gray8
        };
        // `y1` is the bitmap top above the baseline; the cell's y runs down from its top.
        let baseline = i32::try_from(self.metrics.baseline).unwrap_or(i32::MAX);
        Some(RasterGlyph {
            width,
            height,
            left: x0 as i32,
            top: baseline.saturating_sub(y1 as i32),
            format,
            pixels,
        })
    }
}

/// Lays out `grapheme` in `style` as a CoreText line, coloured from the drawing context (white).
fn make_line(grapheme: &str, fonts: &FontSet, style: FontStyle) -> Option<CFRetained<CTLine>> {
    let text = CFString::from_str(grapheme);
    // SAFETY: reading two CoreText-owned constant strings, valid for the process lifetime.
    let (font_key, colour_key) = unsafe {
        (
            kCTFontAttributeName,
            kCTForegroundColorFromContextAttributeName,
        )
    };
    // SAFETY: a CoreFoundation-owned constant, valid for the process lifetime.
    let yes: &CFBoolean = unsafe { objc2_core_foundation::kCFBooleanTrue }?;
    let font: &CFType = fonts.font(style).as_ref();
    let attributes = CFDictionary::<CFString, CFType>::from_slices(
        &[font_key, colour_key],
        &[font, yes.as_ref()],
    );
    // SAFETY: valid string and dictionary (keys are CFStrings, values CF objects, as CoreText
    // expects for these attributes); NULL allocator = default.
    let string = unsafe { CFAttributedString::new(None, Some(&text), Some(attributes.as_ref())) }?;
    // SAFETY: `string` is a valid attributed string.
    Some(unsafe { CTLine::with_attributed_string(&string) })
}

/// Whether any run of `line` uses a colour font (CoreText's choice, including fallbacks).
fn uses_colour_font(line: &CTLine) -> bool {
    // SAFETY: a CoreText-owned constant string, valid for the process lifetime.
    let font_key = unsafe { kCTFontAttributeName };
    // SAFETY: CTLineGetGlyphRuns returns an array of CTRun objects (documented).
    let runs: CFRetained<CFArray<CTRun>> = unsafe { CFRetained::cast_unchecked(line.glyph_runs()) };
    runs.iter().any(|run| {
        // SAFETY: a run's attributes map CFString keys to CF objects (documented).
        let attributes: CFRetained<CFDictionary<CFString, CFType>> =
            unsafe { CFRetained::cast_unchecked(run.attributes()) };
        attributes
            .get(font_key)
            .and_then(|value| value.downcast::<CTFont>().ok())
            .is_some_and(|font| {
                // SAFETY: a valid font; read-only getter.
                let traits = unsafe { font.symbolic_traits() };
                traits.contains(CTFontSymbolicTraits::TraitColorGlyphs)
            })
    })
}

/// Whether `run` is drawn with `font` (not a fallback font CoreText substituted).
fn run_uses_font(run: &CTRun, font: &CTFont) -> bool {
    // SAFETY: a CoreText-owned constant string, valid for the process lifetime.
    let font_key = unsafe { kCTFontAttributeName };
    // SAFETY: a run's attributes map CFString keys to CF objects (documented).
    let attributes: CFRetained<CFDictionary<CFString, CFType>> =
        unsafe { CFRetained::cast_unchecked(run.attributes()) };
    attributes
        .get(font_key)
        .and_then(|value| value.downcast::<CTFont>().ok())
        .is_some_and(|used| {
            // SAFETY: valid fonts; read-only getters.
            let (a, b) = unsafe { (used.post_script_name(), font.post_script_name()) };
            a.to_string() == b.to_string()
        })
}

/// Draws in white (with `draw`) into a new `width` × `height` premultiplied BGRA bitmap whose
/// origin is its bottom-left. Rows come out top first.
fn render(width: u32, height: u32, draw: impl FnOnce(&CGContext)) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    // SAFETY: a CoreGraphics-owned constant string, valid for the process lifetime.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // Premultiplied alpha first, 32-bit little-endian: B, G, R, A in memory.
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: NULL data asks CoreGraphics to allocate (and zero) the bitmap itself, owned by the
    // context, so no Rust buffer has to outlive it. 8 bits per component, 0 = choose the row
    // stride, and this layout are a supported combination for the sRGB colour space.
    let context =
        unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, 0, Some(&srgb), info) }?;
    let c = Some(&*context);
    CGContext::set_should_antialias(c, true);
    // Font smoothing makes strokes heavier and isn't used for coverage atlases.
    CGContext::set_allows_font_smoothing(c, false);
    CGContext::set_should_smooth_fonts(c, false);
    CGContext::set_rgb_fill_color(c, 1.0, 1.0, 1.0, 1.0);
    draw(&context);
    let data = CGBitmapContextGetData(c).cast::<u8>().cast_const();
    let stride = CGBitmapContextGetBytesPerRow(c);
    if data.is_null() || stride < w * 4 {
        return None;
    }
    let mut pixels = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        // SAFETY: the context's bitmap is `h` rows of `stride` bytes, alive until `context` is
        // dropped at the end of this function; each row's first `w * 4` bytes are pixels.
        let src = unsafe { std::slice::from_raw_parts(data.add(row * stride), w * 4) };
        pixels.extend_from_slice(src);
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AtlasFormat, FontSet, FontStyle, GlyphCache};

    fn source() -> CoreTextSource {
        CoreTextSource::new(FontSet::new("Menlo", 26.0))
    }

    fn coverage(glyph: &RasterGlyph) -> u64 {
        glyph.pixels.iter().map(|&p| u64::from(p)).sum()
    }

    #[test]
    fn a_letter_is_a_gray_coverage_bitmap_inside_the_cell() {
        let mut source = source();
        let cell = source.metrics();
        let a = source.rasterize("a", FontStyle::Regular).expect("a");
        assert_eq!(a.format, AtlasFormat::Gray8);
        assert_eq!(a.pixels.len(), (a.width * a.height) as usize);
        // Bitmaps include a 1 px margin on every side.
        assert!(a.width <= cell.width + 4 && a.height < cell.height, "{a:?}");
        assert!(a.left >= -2 && a.top >= 0, "inside the cell: {a:?}");
        let bottom = a.top + i32::try_from(a.height).expect("small");
        assert!(
            bottom <= i32::try_from(cell.baseline).expect("small") + 2,
            "sits on the baseline"
        );
        assert!(a.pixels.iter().any(|&p| p > 200), "solid strokes");
    }

    #[test]
    fn descenders_go_below_the_baseline() {
        let mut source = source();
        let baseline = i32::try_from(source.metrics().baseline).expect("small");
        let g = source.rasterize("g", FontStyle::Regular).expect("g");
        assert!(
            g.top + i32::try_from(g.height).expect("small") > baseline + 2,
            "{g:?}"
        );
    }

    #[test]
    fn spaces_and_empty_text_have_no_bitmap() {
        let mut source = source();
        assert_eq!(source.rasterize(" ", FontStyle::Regular), None);
        assert_eq!(source.rasterize("", FontStyle::Regular), None);
    }

    #[test]
    fn bold_is_heavier_than_regular() {
        let mut source = source();
        let regular = source.rasterize("H", FontStyle::Regular).expect("H");
        let bold = source.rasterize("H", FontStyle::Bold).expect("H");
        assert!(coverage(&bold) > coverage(&regular) * 11 / 10);
    }

    #[test]
    fn emoji_are_colour_bitmaps() {
        let mut source = source();
        let smile = source.rasterize("🙂", FontStyle::Regular).expect("emoji");
        assert_eq!(smile.format, AtlasFormat::Bgra8);
        assert_eq!(
            smile.pixels.len(),
            (smile.width * smile.height * 4) as usize
        );
        let coloured = smile
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0].abs_diff(p[2]) > 30);
        assert!(coloured, "real colours, not gray");
    }

    #[test]
    fn characters_missing_from_the_font_use_a_fallback_font() {
        let mut source = source();
        let cell = source.metrics();
        // Menlo has no CJK; CoreText falls back (PingFang on macOS).
        let wide = source.rasterize("世", FontStyle::Regular).expect("CJK");
        assert_eq!(wide.format, AtlasFormat::Gray8);
        assert!(wide.width > cell.width, "about two cells wide: {wide:?}");
        assert!(coverage(&wide) > 0);
    }

    #[test]
    fn combining_marks_are_drawn_with_their_base() {
        let mut source = source();
        let e = source.rasterize("e", FontStyle::Regular).expect("e");
        let accented = source.rasterize("e\u{301}", FontStyle::Regular).expect("é");
        assert!(
            accented.top < e.top,
            "the accent sits above: {e:?} vs {accented:?}"
        );
    }

    #[test]
    fn emoji_sequences_are_one_bitmap() {
        let mut source = source();
        let single = source.rasterize("👩", FontStyle::Regular).expect("woman");
        let sequence = source
            .rasterize("👩\u{200d}💻", FontStyle::Regular)
            .expect("technologist");
        assert_eq!(sequence.format, AtlasFormat::Bgra8);
        assert_ne!(
            single.pixels, sequence.pixels,
            "drawn as one combined emoji"
        );
        assert!(
            sequence.width < single.width * 2,
            "not two emoji side by side"
        );
    }

    #[test]
    fn rasterizing_is_deterministic() {
        let a = source().rasterize("Q", FontStyle::Italic);
        let b = source().rasterize("Q", FontStyle::Italic);
        assert_eq!(a, b);
    }

    #[test]
    fn works_with_the_glyph_cache() {
        let mut cache = GlyphCache::new(source());
        let a = cache.glyph("a", FontStyle::Regular).expect("a");
        let emoji = cache.glyph("🙂", FontStyle::Regular).expect("emoji");
        assert_eq!(
            (a.format, emoji.format),
            (AtlasFormat::Gray8, AtlasFormat::Bgra8)
        );
    }

    /// Total coverage of one row / column of a Gray8 bitmap.
    fn row_sum(g: &RasterGlyph, y: u32) -> u32 {
        (0..g.width)
            .map(|x| u32::from(g.pixels[(y * g.width + x) as usize]))
            .sum()
    }

    fn col_sum(g: &RasterGlyph, x: u32) -> u32 {
        (0..g.height)
            .map(|y| u32::from(g.pixels[(y * g.width + x) as usize]))
            .sum()
    }

    #[test]
    fn bitmaps_are_upright() {
        let mut source = source();
        let t = source.rasterize("T", FontStyle::Regular).expect("T");
        let ink: Vec<u32> = (0..t.height)
            .map(|y| row_sum(&t, y))
            .filter(|&s| s > 0)
            .collect();
        assert!(
            ink[0] > ink[ink.len() - 1] * 2,
            "the bar of a T is at the top: {ink:?}"
        );
        let dot = source.rasterize(".", FontStyle::Regular).expect(".");
        let baseline = i32::try_from(source.metrics().baseline).expect("small");
        assert!(dot.top > baseline - 8, "a full stop sits low: {dot:?}");
    }

    #[test]
    fn edges_are_never_clipped() {
        let mut source = source();
        for (text, style) in [
            ("f", FontStyle::Regular),
            ("j", FontStyle::Regular),
            ("W", FontStyle::Regular),
            ("@", FontStyle::Regular),
            ("\u{c9}", FontStyle::Regular),
            ("f", FontStyle::Italic),
            ("j", FontStyle::BoldItalic),
        ] {
            let g = source.rasterize(text, style).expect("glyph");
            let (w, h) = (g.width, g.height);
            let borders = row_sum(&g, 0) + row_sum(&g, h - 1) + col_sum(&g, 0) + col_sum(&g, w - 1);
            assert_eq!(borders, 0, "{text:?} {style:?} touches its bitmap edge");
        }
    }

    #[test]
    fn emoji_presentation_is_colour_and_text_symbols_are_coverage() {
        let mut source = source();
        let heart = source
            .rasterize("\u{2764}\u{fe0f}", FontStyle::Regular)
            .expect("heart");
        assert_eq!(heart.format, AtlasFormat::Bgra8);
        let copyright = source
            .rasterize("\u{a9}\u{fe0f}", FontStyle::Regular)
            .expect("(c)");
        assert_eq!(
            copyright.format,
            AtlasFormat::Bgra8,
            "emoji presentation, even if mostly white"
        );
        let plain = source.rasterize("\u{a9}", FontStyle::Regular).expect("(c)");
        assert_eq!(plain.format, AtlasFormat::Gray8, "Menlo's own (c) is text");
    }

    #[test]
    fn overlong_clusters_are_skipped() {
        let mut source = source();
        let mut junk = String::from("e");
        junk.extend(std::iter::repeat_n('\u{301}', 200));
        assert_eq!(source.rasterize(&junk, FontStyle::Regular), None);
    }

    #[test]
    fn ascii_runs_shape_to_one_glyph_per_cell() {
        let mut s = source();
        let glyphs = s
            .shape(&["a", "b", "a"], FontStyle::Regular)
            .expect("shaped");
        assert_eq!(glyphs.len(), 3);
        assert_eq!(glyphs[0], glyphs[2], "the same letter, the same glyph");
        assert_ne!(glyphs[0], glyphs[1]);
        assert_eq!(
            s.shape(&["\u{e9}", "x"], FontStyle::Regular),
            None,
            "ASCII only"
        );
        assert_eq!(s.shape(&[], FontStyle::Regular), None);
    }

    #[test]
    fn a_shaped_glyph_draws_like_its_character() {
        let mut s = source();
        let id = s.shape(&["g", "x"], FontStyle::Regular).expect("shaped")[0];
        let by_id = s.rasterize_glyph(id, FontStyle::Regular).expect("bitmap");
        let by_char = s.rasterize("g", FontStyle::Regular).expect("bitmap");
        assert_eq!(
            (
                by_id.width,
                by_id.height,
                by_id.left,
                by_id.top,
                by_id.format
            ),
            (
                by_char.width,
                by_char.height,
                by_char.left,
                by_char.top,
                by_char.format
            )
        );
        assert_eq!(by_id.pixels, by_char.pixels);
    }

    #[test]
    fn source_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<CoreTextSource>();
    }
}
