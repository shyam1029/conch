#!/bin/sh
# Xcode "Build Rust" phase: builds libconch_ffi.a for the current configuration before the Swift
# code is compiled. The app links target/debug/ or target/release/libconch_ffi.a.
set -eu

# Xcode runs build phases with a minimal PATH that doesn't include rustup's cargo.
export PATH="${HOME}/.cargo/bin:${PATH}"
cd "$(dirname "$0")/.."

scripts/fetch-libghostty.sh

if [ "${CONFIGURATION:-Debug}" = "Release" ]; then
    cargo build --locked -p conch-ffi --release
else
    cargo build --locked -p conch-ffi
fi
