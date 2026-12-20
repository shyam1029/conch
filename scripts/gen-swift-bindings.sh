#!/usr/bin/env bash
# Regenerate the Swift side of the UniFFI bridge from crates/conch-ffi (ADR-0007).
#
# Run this after changing what conch-ffi exports, and commit the result. CI runs it too and fails
# if the committed files are out of date. Output:
#   app/Conch/Generated/conch_ffi.swift   Swift API (compiled into the app)
#   app/ConchFFI/conch_ffiFFI.h           C declarations of the Rust functions
#   app/ConchFFI/module.modulemap         makes the header importable from Swift
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

scripts/fetch-libghostty.sh >/dev/null
cargo build --locked -q -p conch-ffi

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

# Library mode: read the exported API straight from the compiled static library.
cargo run --locked -q -p uniffi-bindgen -- generate \
    --library target/debug/libconch_ffi.a \
    --language swift \
    --out-dir "${TMP}"

mkdir -p app/Conch/Generated app/ConchFFI
cp "${TMP}/conch_ffi.swift" app/Conch/Generated/conch_ffi.swift
cp "${TMP}/conch_ffiFFI.h" app/ConchFFI/conch_ffiFFI.h
# Swift looks for a file named exactly `module.modulemap` in its include paths.
cp "${TMP}/conch_ffiFFI.modulemap" app/ConchFFI/module.modulemap

echo "Swift bindings written to app/Conch/Generated and app/ConchFFI"
