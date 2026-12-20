//! UniFFI's binding generator, built from this workspace (see `scripts/gen-swift-bindings.sh`).
//!
//! UniFFI recommends this over a globally installed `uniffi-bindgen`: the generator and the
//! `uniffi` library in `conch-ffi` always come from the same `Cargo.lock`, so their versions
//! can't drift apart.

fn main() {
    uniffi::uniffi_bindgen_main();
}
