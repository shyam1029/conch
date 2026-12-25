//! Pasting text into a program, and reporting focus changes, the way libghostty-vt encodes them.

use std::ptr;

use conch_vt_sys as sys;

use crate::Error;

/// The bytes to write for pasting `text`: control bytes (ESC, NUL, DEL…) become spaces so the
/// paste can't carry escape sequences; with `bracketed` (the program turned on mode 2004) it's
/// framed as a paste (`ESC[200~ … ESC[201~`) and newlines stay; otherwise newlines become Return.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    // The encoder modifies its input in place, so it gets a copy.
    let mut data = text.as_bytes().to_vec();
    let mut needed = 0;
    // SAFETY: `data` is valid for reads and writes of `data.len()` bytes; a NULL buffer with
    // length 0 asks for the size needed, written to `needed` (paste.h).
    unsafe {
        sys::ghostty_paste_encode(
            data.as_mut_ptr().cast(),
            data.len(),
            bracketed,
            ptr::null_mut(),
            0,
            &raw mut needed,
        );
    }
    let mut out = vec![0_u8; needed];
    let mut written = 0;
    // SAFETY: as above; `out` is valid for `needed` writes. Encoding the already-modified
    // input again gives the same result (paste.h), so the size asked for above is right.
    let code = unsafe {
        sys::ghostty_paste_encode(
            data.as_mut_ptr().cast(),
            data.len(),
            bracketed,
            out.as_mut_ptr(),
            out.len(),
            &raw mut written,
        )
    };
    if Error::check(code).is_err() {
        return Vec::new();
    }
    out.truncate(written);
    out
}

/// Whether `text` is safe to paste without asking: no line breaks (each would run a command in
/// a program that doesn't use bracketed paste) and no bracketed-paste end marker.
pub fn paste_is_safe(text: &str) -> bool {
    // SAFETY: `text` is valid for reads of `text.len()` bytes for the whole call; the function
    // only reads it.
    unsafe { sys::ghostty_paste_is_safe(text.as_ptr().cast(), text.len()) }
}

/// The report for a focus change (`ESC[I` gained, `ESC[O` lost), for programs that turned on
/// focus reporting (mode 1004).
pub fn encode_focus(gained: bool) -> Vec<u8> {
    let event = if gained {
        sys::GHOSTTY_FOCUS_GAINED
    } else {
        sys::GHOSTTY_FOCUS_LOST
    };
    let mut buf = [0_u8; 8];
    let mut written = 0;
    // SAFETY: `buf` is valid for `buf.len()` writes and `written` is a valid out location; the
    // event is a known value.
    let code =
        unsafe { sys::ghostty_focus_encode(event, buf.as_mut_ptr(), buf.len(), &raw mut written) };
    if Error::check(code).is_err() {
        return Vec::new();
    }
    buf[..written.min(buf.len())].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_paste_turns_newlines_into_returns() {
        assert_eq!(encode_paste("ls\nwc -l\n", false), b"ls\rwc -l\r");
    }

    #[test]
    fn a_bracketed_paste_is_framed_and_keeps_newlines() {
        assert_eq!(
            encode_paste("a\nb", true),
            b"\x1b[200~a\nb\x1b[201~",
            "programs that asked (mode 2004) get the text marked as a paste"
        );
    }

    #[test]
    fn control_bytes_cannot_escape_the_paste() {
        // A pasted end marker would end the paste early and run what follows.
        let encoded = encode_paste("x\x1b[201~rm -rf ~\n", true);
        assert!(encoded.starts_with(b"\x1b[200~") && encoded.ends_with(b"\x1b[201~"));
        let inner = &encoded[6..encoded.len() - 6];
        assert!(!inner.contains(&0x1b), "ESC stripped: {inner:?}");
    }

    #[test]
    fn line_breaks_make_a_paste_unsafe() {
        assert!(paste_is_safe("echo hi"));
        assert!(!paste_is_safe("echo hi\n"));
        assert!(!paste_is_safe("a\rb"));
        assert!(!paste_is_safe("a\x1b[201~b"));
    }

    #[test]
    fn focus_reports() {
        assert_eq!(encode_focus(true), b"\x1b[I");
        assert_eq!(encode_focus(false), b"\x1b[O");
    }
}
