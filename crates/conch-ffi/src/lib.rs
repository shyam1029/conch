//! The Rust API the Swift app calls (ADR-0007).
//!
//! It's a *control* API: the app asks Rust to do things (start a session, send input, resize) and
//! gets small answers back. Per-frame render data never crosses this boundary; the renderer lives
//! in Rust (ADR-0008).
//!
//! Functions marked `#[uniffi::export]` become callable from Swift. `scripts/gen-swift-bindings.sh`
//! generates the matching Swift code into `app/`, and the Xcode app links this crate as the static
//! library `libconch_ffi.a` (which also contains libghostty-vt).
//!
//! M0 exports only version information, proving the bridge works end to end. Sessions, input and
//! resizing follow in M1.

uniffi::setup_scaffolding!();

/// The Conch core version, for example `"0.0.0"`.
#[uniffi::export]
pub fn conch_version() -> String {
    conch_core::VERSION.to_owned()
}

/// The libghostty-vt version Conch is built against, for example `"1.1.0"`.
#[uniffi::export]
pub fn libghostty_vt_version() -> String {
    conch_vt::LIBGHOSTTY_VT_VERSION.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_come_from_the_underlying_crates() {
        assert_eq!(conch_version(), conch_core::VERSION);
        assert_eq!(libghostty_vt_version(), "1.1.0");
    }
}
