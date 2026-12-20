//! Generates the Swift side of the swift-bridge FFI from the `#[swift_bridge::bridge]` module in
//! `crates/conch-ffi/src/lib.rs`.
//!
//! Usage: `swift-bridge-gen <output-dir>`. Normally run through `scripts/gen-swift-bindings.sh`,
//! which copies the results into `app/`. Being a workspace binary (instead of a globally installed
//! tool) keeps the generator's version locked to the `swift-bridge` library in `Cargo.lock`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Name for the generated files: `<output-dir>/conch-ffi/conch-ffi.{swift,h}`.
const CRATE_NAME: &str = "conch-ffi";

fn main() -> ExitCode {
    let Some(out_dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: swift-bridge-gen <output-dir>");
        return ExitCode::from(2);
    };

    // Located relative to this crate, so it works from any working directory.
    let bridge_source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../conch-ffi/src/lib.rs");

    swift_bridge_build::parse_bridges([bridge_source]).write_all_concatenated(&out_dir, CRATE_NAME);
    ExitCode::SUCCESS
}
