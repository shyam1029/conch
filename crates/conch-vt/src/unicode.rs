//! Measuring text the way the terminal does, for text that isn't in the terminal yet (the input
//! method's preedit overlay): grapheme clusters and their widths in cells, from libghostty-vt's
//! own tables (with grapheme clustering, mode 2027, enabled, as Conch's sessions have it).

use conch_vt_sys as sys;

/// The grapheme clusters of `text` with their widths in cells (0, 1 or 2), as the terminal
/// would lay them out.
pub fn graphemes(text: &str) -> Vec<(&str, u8)> {
    // Byte offset of each char, plus the end, to turn codepoint counts back into slices.
    let offsets: Vec<usize> = text
        .char_indices()
        .map(|(offset, _)| offset)
        .chain(std::iter::once(text.len()))
        .collect();
    let codepoints: Vec<u32> = text.chars().map(u32::from).collect();
    let mut clusters = Vec::new();
    let mut start = 0;
    while start < codepoints.len() {
        let rest = &codepoints[start..];
        let mut width = 0_u8;
        // SAFETY: `rest` is a valid slice of `rest.len()` codepoints for the whole call, and
        // `width` is a valid place for the one byte the function writes; the function is pure
        // and keeps no pointers (unicode.h).
        let consumed = unsafe {
            sys::ghostty_unicode_grapheme_width(rest.as_ptr(), rest.len(), &raw mut width)
        };
        // Always at least 1 for a non-empty input (unicode.h); clamp anyway, so a misbehaving
        // library can't make this loop forever or index past the end.
        let end = start + consumed.clamp(1, rest.len());
        clusters.push((&text[offsets[start]..offsets[end]], width.min(2)));
        start = end;
    }
    clusters
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_wide_and_empty() {
        assert_eq!(graphemes("ab"), vec![("a", 1), ("b", 1)]);
        assert_eq!(graphemes("世界"), vec![("世", 2), ("界", 2)]);
        assert_eq!(graphemes(""), vec![]);
    }

    #[test]
    fn clusters_stay_together() {
        assert_eq!(
            graphemes("e\u{301}x"),
            vec![("e\u{301}", 1), ("x", 1)],
            "combining accent"
        );
        assert_eq!(graphemes("👩‍💻"), vec![("👩‍💻", 2)], "ZWJ sequence");
        assert_eq!(graphemes("☝🏻"), vec![("☝🏻", 2)], "skin tone widens");
        assert_eq!(
            graphemes("❤\u{fe0f}"),
            vec![("❤\u{fe0f}", 2)],
            "VS16 widens"
        );
    }

    #[test]
    fn japanese_composition_text() {
        // What Kotoeri shows while composing.
        let clusters = graphemes("にほんご");
        assert_eq!(clusters.len(), 4);
        assert!(clusters.iter().all(|&(_, width)| width == 2));
    }
}
