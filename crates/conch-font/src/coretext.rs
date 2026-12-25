//! The real [`GlyphSource`]: rasterises graphemes with CoreText.
//!
//! Each grapheme is laid out as a `CTLine`, so CoreText does the hard parts: it picks fallback
//! fonts for characters the terminal font lacks (CJK, emoji, symbols), and combines accents and
//! emoji sequences into one image. The line is drawn in white into a premultiplied BGRA bitmap;
//! if every pixel came out gray (all four channels equal) it's ordinary text and only the alpha
//! channel is kept as coverage, otherwise it's a colour glyph (emoji) and kept as is.

use std::ffi::c_void;

use objc2_core_foundation::{
    CFAttributedString, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGFloat,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
    kCGColorSpaceSRGB,
};
use objc2_core_text::{
    CTLine, CTLineBoundsOptions, kCTFontAttributeName, kCTForegroundColorFromContextAttributeName,
};

use crate::atlas::AtlasFormat;
use crate::glyph::{GlyphSource, RasterGlyph};
use crate::{CellMetrics, FontSet, FontStyle};

/// Largest bitmap side drawn, in pixels; anything bigger is skipped (no real glyph is).
const MAX_BITMAP_SIDE: u32 = 2048;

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
}

impl GlyphSource for CoreTextSource {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bitmap bounds are small, checked against MAX_BITMAP_SIDE before converting"
    )]
    fn rasterize(&mut self, grapheme: &str, style: FontStyle) -> Option<RasterGlyph> {
        if grapheme.is_empty() {
            return None;
        }
        let line = make_line(grapheme, &self.fonts, style)?;
        // Tight bounds of the glyph outlines, relative to the line's origin on the baseline
        // (y up).
        // SAFETY: `line` is a valid CTLine; this only reads it.
        let bounds = unsafe { line.bounds_with_options(CTLineBoundsOptions::UseGlyphPathBounds) };
        let (x0, y0) = (bounds.origin.x.floor(), bounds.origin.y.floor());
        let x1 = (bounds.origin.x + bounds.size.width).ceil();
        let y1 = (bounds.origin.y + bounds.size.height).ceil();
        let (width, height) = (x1 - x0, y1 - y0);
        if !(width >= 1.0 && height >= 1.0)
            || width > CGFloat::from(MAX_BITMAP_SIDE)
            || height > CGFloat::from(MAX_BITMAP_SIDE)
        {
            return None; // nothing visible (a space), or absurd
        }
        let (width, height) = (width as u32, height as u32);
        let bgra = draw(&line, width, height, -x0, -y0)?;
        let (format, pixels) = if is_gray(&bgra) {
            (
                AtlasFormat::Gray8,
                bgra.as_chunks::<4>().0.iter().map(|p| p[3]).collect(),
            )
        } else {
            (AtlasFormat::Bgra8, bgra)
        };
        Some(RasterGlyph {
            width,
            height,
            left: x0 as i32,
            // `y1` is the glyph top above the baseline; the cell's y runs down from its top.
            top: i32::try_from(self.metrics.baseline).unwrap_or(i32::MAX) - y1 as i32,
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

/// Draws `line` in white into a new `width` × `height` premultiplied BGRA bitmap, with the line
/// origin at (`origin_x`, `origin_y`) from the bitmap's bottom-left. Rows come out top first.
fn draw(
    line: &CTLine,
    width: u32,
    height: u32,
    origin_x: CGFloat,
    origin_y: CGFloat,
) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    let mut pixels = vec![0_u8; w * h * 4];
    // SAFETY: a CoreGraphics-owned constant string, valid for the process lifetime.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // Premultiplied alpha first, 32-bit little-endian: B, G, R, A in memory.
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: `pixels` holds exactly `h` rows of `w * 4` bytes and outlives `context` (dropped at
    // the end of this function, before `pixels` is returned); 8 bits per component and this
    // layout are a supported combination for the sRGB colour space.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            w,
            h,
            8,
            w * 4,
            Some(&srgb),
            info,
        )
    }?;
    let c = Some(&*context);
    CGContext::set_should_antialias(c, true);
    // Font smoothing makes strokes heavier and isn't used for coverage atlases.
    CGContext::set_allows_font_smoothing(c, false);
    CGContext::set_should_smooth_fonts(c, false);
    CGContext::set_rgb_fill_color(c, 1.0, 1.0, 1.0, 1.0);
    CGContext::set_text_position(c, origin_x, origin_y);
    // SAFETY: valid line and context; drawing writes only into `pixels`.
    unsafe { line.draw(&context) };
    drop(context);
    Some(pixels)
}

/// Whether a premultiplied BGRA bitmap of white drawing is plain coverage: every pixel has
/// B = G = R = A (allowing rounding).
fn is_gray(bgra: &[u8]) -> bool {
    bgra.as_chunks::<4>().0.iter().all(|p| {
        let a = p[3];
        p[0].abs_diff(a) <= 2 && p[1].abs_diff(a) <= 2 && p[2].abs_diff(a) <= 2
    })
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
        assert!(a.width <= cell.width + 2 && a.height < cell.height, "{a:?}");
        assert!(a.left >= -1 && a.top >= 0, "inside the cell: {a:?}");
        let bottom = a.top + i32::try_from(a.height).expect("small");
        assert!(
            bottom <= i32::try_from(cell.baseline).expect("small") + 1,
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

    #[test]
    fn source_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<CoreTextSource>();
    }
}
