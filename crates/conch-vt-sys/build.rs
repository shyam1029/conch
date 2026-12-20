//! Build script: link the prebuilt libghostty-vt static library from `vendor/` (ADR-0003).
//!
//! Cargo runs this before compiling the crate. It doesn't compile anything itself — it tells
//! rustc where the library is and how to link it, by printing `cargo::` instructions.

use std::env;
use std::path::PathBuf;

/// The pinned libghostty-vt version. Keep in sync with `VERSION` in `scripts/fetch-libghostty.sh`.
const LIBGHOSTTY_VT_VERSION: &str = "1.1.0";

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("set by Cargo"));
    // This crate lives at <workspace>/crates/conch-vt-sys.
    let workspace = manifest_dir
        .ancestors()
        .nth(2)
        .expect("conch-vt-sys sits two levels below the workspace root");

    let vendor = workspace
        .join("vendor/libghostty-vt")
        .join(LIBGHOSTTY_VT_VERSION);
    let lib_dir = vendor.join("ghostty-vt.xcframework/macos-arm64_x86_64");
    let stamp = vendor.join(".verified");

    assert!(
        lib_dir.join("libghostty-vt.a").is_file() && stamp.is_file(),
        "libghostty-vt {LIBGHOSTTY_VT_VERSION} is missing or unverified in {}.\n\
         Run scripts/fetch-libghostty.sh from the repository root, then build again.",
        vendor.display()
    );

    println!("cargo::rustc-link-search=native={}", lib_dir.display());
    println!("cargo::rustc-link-lib=static=ghostty-vt");
    // Make the version available to the crate as env!("LIBGHOSTTY_VT_VERSION").
    println!("cargo::rustc-env=LIBGHOSTTY_VT_VERSION={LIBGHOSTTY_VT_VERSION}");
    // Rebuild when the library is re-fetched (the stamp is rewritten), not on every build.
    println!("cargo::rerun-if-changed={}", stamp.display());
    println!("cargo::rerun-if-changed=build.rs");
}
