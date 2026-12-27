#!/bin/sh
# Xcode "Build Rust" phase: builds libconch_ffi.a for the current configuration before the Swift
# code is compiled. The app links target/debug/ or target/release/libconch_ffi.a.
set -eu

# Xcode runs build phases with a minimal PATH that doesn't include rustup's cargo.
export PATH="${HOME}/.cargo/bin:${PATH}"
cd "$(dirname "$0")/.."

scripts/fetch-libghostty.sh

# Conch's licence and the notices for third-party code and content built into the app
# (libghostty-vt, Rust crates, the bundled themes) travel with it, in Contents/Resources.
if [ -n "${TARGET_BUILD_DIR:-}" ] && [ -n "${UNLOCALIZED_RESOURCES_FOLDER_PATH:-}" ]; then
    resources="${TARGET_BUILD_DIR}/${UNLOCALIZED_RESOURCES_FOLDER_PATH}"
    mkdir -p "${resources}"
    cp LICENSE "${resources}/LICENSE.txt"
    cp THIRD_PARTY_NOTICES.md "${resources}/ThirdPartyNotices.md"
    cp crates/conch-config/themes/THIRD_PARTY.md "${resources}/ThirdPartyThemes.md"
    # The shell-integration scripts, which Conch points the login shell at. Removed first so
    # a script that's gone from the repository doesn't stay in the app.
    rm -rf "${resources}/shell-integration"
    cp -R shell-integration "${resources}/shell-integration"
fi

if [ "${CONFIGURATION:-Debug}" = "Release" ]; then
    cargo build --locked -p conch-ffi --release
else
    cargo build --locked -p conch-ffi
fi
