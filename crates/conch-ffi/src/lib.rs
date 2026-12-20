//! The Rust API the Swift app calls (ADR-0007), bridged with [swift-bridge].
//!
//! It's a *control* API: the app asks Rust to do things (start a session, send input, resize) and
//! gets small answers back. Per-frame render data never crosses this boundary; the renderer lives
//! in Rust (ADR-0008).
//!
//! The `ffi` module below declares everything Swift can call. swift-bridge's macro generates the
//! C-compatible Rust side at compile time; `scripts/gen-swift-bindings.sh` generates the matching
//! Swift code and C header into `app/`. The Xcode app links this crate as the static library
//! `libconch_ffi.a` (which also contains libghostty-vt).
//!
//! M0 exports only version information, proving the bridge works end to end. Sessions, input and
//! resizing follow in M1.
//!
//! [swift-bridge]: https://github.com/chinedufn/swift-bridge

// swift-bridge's macro doesn't accept `///` doc comments in here; each function is documented
// at its Rust implementation below.
#[swift_bridge::bridge]
mod ffi {
    extern "Rust" {
        #[swift_bridge(swift_name = "conchVersion")]
        fn conch_version() -> String;

        #[swift_bridge(swift_name = "libghosttyVtVersion")]
        fn libghostty_vt_version() -> String;
    }

    // SPIKE S2/S3 (M1 T0) — throwaway, never merged.
    extern "Rust" {
        type SpikeSurface;

        #[swift_bridge(init)]
        fn new(layer_ptr: usize, width: u32, height: u32) -> SpikeSurface;

        fn frames_drawn(&self) -> u64;
        fn poll_event(&self) -> Option<String>;
    }
}

mod spike;
use spike::SpikeSurface;

/// The Conch core version, for example `"0.0.0"`. Swift: `conchVersion()`.
fn conch_version() -> String {
    conch_core::VERSION.to_owned()
}

/// The libghostty-vt version Conch is built against, for example `"1.1.0"`.
/// Swift: `libghosttyVtVersion()`.
fn libghostty_vt_version() -> String {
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
