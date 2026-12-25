//! Fonts for Conch: the CoreText font set the terminal draws with, and the cell size it implies.
//!
//! Everything is in **pixels** (points × the display's backing scale), because the renderer works
//! in pixels: a 13 pt font on a Retina display is `FontSet::new("Menlo", 26.0)`.
//!
//! ```
//! use conch_font::{FontSet, grid_size};
//!
//! let fonts = FontSet::new("Menlo", 26.0);
//! let cell = fonts.metrics();
//! let (cols, rows) = grid_size(1600, 1000, &cell);
//! assert!(cols > 0 && rows > 0);
//! ```

use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFRetained, CFString, CGFloat, CGSize};
use objc2_core_text::{CTFont, CTFontOrientation, CTFontSymbolicTraits, CTFontUIFontType};

/// One of the four faces a terminal uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontStyle {
    /// Upright, normal weight.
    Regular,
    /// Bold weight.
    Bold,
    /// Italic.
    Italic,
    /// Bold and italic.
    BoldItalic,
}

/// The size of one terminal cell, and where lines go inside it. All values are whole pixels,
/// measured from the top of the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellMetrics {
    /// Cell width: the widest printable ASCII character, rounded up.
    pub width: u32,
    /// Cell height: ascent + descent + line gap, rounded up.
    pub height: u32,
    /// Distance from the cell top to the text baseline.
    pub baseline: u32,
    /// Top of the underline.
    pub underline_position: u32,
    /// Underline thickness (at least 1).
    pub underline_thickness: u32,
    /// Top of the strikethrough line.
    pub strikethrough_position: u32,
    /// Strikethrough thickness (at least 1).
    pub strikethrough_thickness: u32,
}

/// The terminal's fonts: a monospaced family in four styles at one pixel size.
///
/// `Send`, so it can live on the render thread.
#[derive(Debug)]
pub struct FontSet {
    regular: CFRetained<CTFont>,
    bold: Option<CFRetained<CTFont>>,
    italic: Option<CFRetained<CTFont>>,
    bold_italic: Option<CFRetained<CTFont>>,
    fell_back: bool,
    metrics: CellMetrics,
}

// SAFETY: a `FontSet` only holds immutable CoreText font objects. Apple documents Core Text as
// thread-safe: "font objects (CTFont, CTFontDescriptor, and associated objects) can be used
// simultaneously by multiple operations, work queues, or threads" (Core Text Programming Guide,
// "Common Operations"). objc2 just doesn't mark `CTFont` as `Send`. `FontSet` isn't `Sync`
// (conservatively), so it's used from one thread at a time anyway.
unsafe impl Send for FontSet {}

impl FontSet {
    /// Loads `family` at `size_px` pixels. If the family isn't installed, or isn't monospaced
    /// (a terminal grid needs equal widths), the system's monospaced font is used instead; see
    /// [`fell_back`](Self::fell_back). Styles the family doesn't have fall back to regular.
    ///
    /// # Panics
    ///
    /// If CoreText can't create even the system monospaced font (only on a broken system).
    pub fn new(family: &str, size_px: f64) -> Self {
        let name = CFString::from_str(family);
        // SAFETY: `name` is a valid CFString; a NULL matrix means the identity transform.
        // CTFontCreateWithName never returns NULL: for an unknown name it returns a substitute.
        let font = unsafe { CTFont::with_name(&name, size_px, ptr::null()) };
        if is_requested_monospace(&font, family) {
            Self::from_regular(font)
        } else {
            let mut fonts = Self::system_monospaced(size_px);
            fonts.fell_back = true;
            fonts
        }
    }

    /// The system's monospaced font (the user's fixed-pitch font, Menlo by default) at `size_px`.
    ///
    /// # Panics
    ///
    /// If CoreText can't create it (only on a broken system).
    pub fn system_monospaced(size_px: f64) -> Self {
        // SAFETY: a valid UI font type and size; `None` uses the user's language.
        let font = unsafe {
            CTFont::new_ui_font_for_language(CTFontUIFontType::UserFixedPitch, size_px, None)
        }
        .expect("CoreText has no fixed-pitch system font");
        Self::from_regular(font)
    }

    fn from_regular(regular: CFRetained<CTFont>) -> Self {
        let styled = |traits: CTFontSymbolicTraits| {
            let mask = CTFontSymbolicTraits::BoldTrait | CTFontSymbolicTraits::ItalicTrait;
            // SAFETY: `regular` is a valid font; size 0.0 keeps its size; NULL matrix = identity.
            // Returns `None` if the family has no face with these traits.
            unsafe { regular.copy_with_symbolic_traits(0.0, ptr::null(), traits, mask) }
        };
        let bold = styled(CTFontSymbolicTraits::BoldTrait);
        let italic = styled(CTFontSymbolicTraits::ItalicTrait);
        let bold_italic =
            styled(CTFontSymbolicTraits::BoldTrait | CTFontSymbolicTraits::ItalicTrait);
        let metrics = measure(&regular);
        Self {
            regular,
            bold,
            italic,
            bold_italic,
            fell_back: false,
            metrics,
        }
    }

    /// The font for `style` (regular if the family lacks that style).
    pub fn font(&self, style: FontStyle) -> &CTFont {
        let styled = match style {
            FontStyle::Regular => None,
            FontStyle::Bold => self.bold.as_deref(),
            FontStyle::Italic => self.italic.as_deref(),
            FontStyle::BoldItalic => self.bold_italic.as_deref(),
        };
        styled.unwrap_or(&self.regular)
    }

    /// Whether the family has a real face for `style` (otherwise the renderer may synthesize it).
    pub fn has_style(&self, style: FontStyle) -> bool {
        match style {
            FontStyle::Regular => true,
            FontStyle::Bold => self.bold.is_some(),
            FontStyle::Italic => self.italic.is_some(),
            FontStyle::BoldItalic => self.bold_italic.is_some(),
        }
    }

    /// The family name actually in use, for example `"Menlo"`.
    pub fn family(&self) -> String {
        // SAFETY: `regular` is a valid font.
        unsafe { self.regular.family_name() }.to_string()
    }

    /// The PostScript name of the face used for `style`, for example `"Menlo-Bold"`.
    pub fn postscript_name(&self, style: FontStyle) -> String {
        // SAFETY: the font is valid.
        unsafe { self.font(style).post_script_name() }.to_string()
    }

    /// Whether the requested family couldn't be used and the system monospaced font was loaded
    /// instead (worth telling the user).
    pub fn fell_back(&self) -> bool {
        self.fell_back
    }

    /// The cell size and line positions for this font.
    pub fn metrics(&self) -> CellMetrics {
        self.metrics
    }
}

/// Whether CoreText gave us the family that was asked for (it substitutes silently) and it's
/// monospaced.
fn is_requested_monospace(font: &CTFont, requested: &str) -> bool {
    // SAFETY: `font` is a valid font.
    let (family, postscript, traits) = unsafe {
        (
            font.family_name().to_string(),
            font.post_script_name().to_string(),
            font.symbolic_traits(),
        )
    };
    let named =
        family.eq_ignore_ascii_case(requested) || postscript.eq_ignore_ascii_case(requested);
    named && traits.contains(CTFontSymbolicTraits::TraitMonoSpace)
}

/// Computes the cell metrics of `font`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "font metrics are small positive pixel values, clamped before converting"
)]
fn measure(font: &CTFont) -> CellMetrics {
    let px = |value: CGFloat| value.max(0.0).round() as u32;
    // SAFETY: `font` is a valid font; these getters only read it.
    let (ascent, descent, leading, underline_pos, underline_thick, x_height) = unsafe {
        (
            font.ascent(),
            font.descent(),
            font.leading(),
            font.underline_position(),
            font.underline_thickness(),
            font.x_height(),
        )
    };
    let width = max_ascii_advance(font).ceil().max(1.0) as u32;
    let height = (ascent + descent + leading).ceil().max(1.0) as u32;
    let baseline = px(leading / 2.0 + ascent).clamp(1, height.saturating_sub(1).max(1));
    let thickness = px(underline_thick).max(1);
    // CoreText's underline position is the line's centre, relative to the baseline (negative =
    // below). Keep the whole line inside the cell.
    let underline_centre = CGFloat::from(baseline) - underline_pos;
    let underline_position = px(underline_centre - CGFloat::from(thickness) / 2.0)
        .max(baseline + 1)
        .min(height.saturating_sub(thickness));
    let strike_centre = CGFloat::from(baseline) - x_height / 2.0;
    let strikethrough_position =
        px(strike_centre - CGFloat::from(thickness) / 2.0).min(baseline.saturating_sub(1));
    CellMetrics {
        width,
        height,
        baseline,
        underline_position,
        underline_thickness: thickness,
        strikethrough_position,
        strikethrough_thickness: thickness,
    }
}

/// The widest advance among printable ASCII characters (they're all equal in a monospaced font).
fn max_ascii_advance(font: &CTFont) -> CGFloat {
    const COUNT: usize = 0x7F - 0x20;
    let mut chars = [0_u16; COUNT];
    for (i, c) in chars.iter_mut().enumerate() {
        *c = 0x20 + u16::try_from(i).unwrap_or(0);
    }
    let mut glyphs = [0_u16; COUNT];
    let mut advances = [CGSize {
        width: 0.0,
        height: 0.0,
    }; COUNT];
    #[allow(clippy::cast_possible_wrap, reason = "COUNT is 95")]
    let count = COUNT as isize;
    // SAFETY: `chars`, `glyphs` and `advances` each hold `COUNT` elements and outlive the calls;
    // CoreText writes exactly `count` glyphs and advances. Characters without a glyph get glyph 0,
    // whose advance is skipped below.
    unsafe {
        font.glyphs_for_characters(
            NonNull::from(&mut chars[0]),
            NonNull::from(&mut glyphs[0]),
            count,
        );
        font.advances_for_glyphs(
            CTFontOrientation::Horizontal,
            NonNull::from(&mut glyphs[0]),
            advances.as_mut_ptr(),
            count,
        );
    }
    glyphs
        .iter()
        .zip(&advances)
        .filter(|(glyph, _)| **glyph != 0)
        .map(|(_, advance)| advance.width)
        .fold(0.0, CGFloat::max)
}

/// How many whole cells fit in a view of `width_px` × `height_px` pixels: `(cols, rows)`, each at
/// least 1.
pub fn grid_size(width_px: u32, height_px: u32, cell: &CellMetrics) -> (u16, u16) {
    let fit = |space: u32, cell: u32| {
        let n = space.checked_div(cell).unwrap_or(1).max(1);
        u16::try_from(n).unwrap_or(u16::MAX)
    };
    (fit(width_px, cell.width), fit(height_px, cell.height))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 13 pt on a Retina display.
    const SIZE_PX: f64 = 26.0;

    #[test]
    fn menlo_loads_with_all_four_styles() {
        let fonts = FontSet::new("Menlo", SIZE_PX);
        assert_eq!(fonts.family(), "Menlo");
        assert!(!fonts.fell_back());
        assert_eq!(fonts.postscript_name(FontStyle::Regular), "Menlo-Regular");
        assert_eq!(fonts.postscript_name(FontStyle::Bold), "Menlo-Bold");
        assert_eq!(fonts.postscript_name(FontStyle::Italic), "Menlo-Italic");
        assert_eq!(
            fonts.postscript_name(FontStyle::BoldItalic),
            "Menlo-BoldItalic"
        );
        for style in [FontStyle::Bold, FontStyle::Italic, FontStyle::BoldItalic] {
            assert!(fonts.has_style(style), "{style:?}");
        }
    }

    #[test]
    fn family_names_match_case_insensitively() {
        assert!(!FontSet::new("menlo", SIZE_PX).fell_back());
    }

    #[test]
    fn a_missing_family_falls_back_to_the_system_monospaced_font() {
        let fonts = FontSet::new("No Such Font Family 1234", SIZE_PX);
        assert!(fonts.fell_back());
        assert_eq!(fonts.family(), FontSet::system_monospaced(SIZE_PX).family());
    }

    #[test]
    fn a_proportional_family_falls_back_too() {
        // A terminal grid needs every character the same width.
        let fonts = FontSet::new("Helvetica", SIZE_PX);
        assert!(fonts.fell_back());
        assert_ne!(fonts.family(), "Helvetica");
    }

    #[test]
    fn menlo_cell_metrics_at_26px() {
        // CoreText rasterises identically on the dev Mac and CI (spike S4), so exact values are
        // stable across machines.
        let m = FontSet::new("Menlo", SIZE_PX).metrics();
        assert_eq!((m.width, m.height), (16, 31), "{m:?}");
    }

    #[test]
    fn metrics_are_consistent() {
        let m = FontSet::new("Menlo", SIZE_PX).metrics();
        assert!(m.width > 0 && m.height > m.width);
        assert!(m.baseline > 0 && m.baseline < m.height, "{m:?}");
        assert!(m.underline_thickness >= 1);
        assert!(
            m.underline_position > m.baseline,
            "underline below the baseline: {m:?}"
        );
        assert!(
            m.underline_position + m.underline_thickness <= m.height,
            "{m:?}"
        );
        assert!(
            m.strikethrough_position < m.baseline,
            "strike above the baseline: {m:?}"
        );
        assert!(m.strikethrough_position + m.strikethrough_thickness <= m.height);
    }

    #[test]
    fn metrics_scale_with_size() {
        let small = FontSet::new("Menlo", 13.0).metrics();
        let large = FontSet::new("Menlo", 26.0).metrics();
        assert!(
            large.width.abs_diff(small.width * 2) <= 1,
            "{small:?} {large:?}"
        );
        assert!(
            large.height.abs_diff(small.height * 2) <= 2,
            "{small:?} {large:?}"
        );
    }

    #[test]
    fn grid_size_from_view_size() {
        let m = CellMetrics {
            width: 10,
            height: 20,
            ..CellMetrics::default()
        };
        assert_eq!(grid_size(800, 600, &m), (80, 30));
        assert_eq!(
            grid_size(805, 619, &m),
            (80, 30),
            "partial cells don't count"
        );
        assert_eq!(grid_size(3, 3, &m), (1, 1), "never zero");
        assert_eq!(grid_size(u32::MAX, u32::MAX, &m), (u16::MAX, u16::MAX));
        let zero = CellMetrics::default();
        assert_eq!(
            grid_size(800, 600, &zero),
            (1, 1),
            "zero-sized cells don't divide by zero"
        );
    }

    #[test]
    fn font_set_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<FontSet>();
    }

    #[test]
    #[ignore = "prints metrics for documentation; run with --ignored"]
    fn print_metrics() {
        for size in [13.0, 26.0, 28.0] {
            let fonts = FontSet::new("Menlo", size);
            println!("METRICS Menlo {size}px: {:?}", fonts.metrics());
        }
    }
}
