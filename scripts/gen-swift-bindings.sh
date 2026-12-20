#!/usr/bin/env bash
# Regenerate the Swift side of the swift-bridge FFI from crates/conch-ffi (ADR-0007).
#
# Run this after changing the `#[swift_bridge::bridge]` module in crates/conch-ffi/src/lib.rs, and
# commit the result. CI runs it too and fails if the committed files are out of date. Output:
#   app/Conch/Generated/conch-ffi.swift        Swift API (compiled into the app)
#   app/Conch/Generated/SwiftBridgeCore.swift  swift-bridge's shared Swift types (RustString, …)
#   app/ConchFFI/conch-ffi.h                   C declarations of the Rust functions
#   app/ConchFFI/SwiftBridgeCore.h             swift-bridge's shared C declarations
# app/ConchFFI/bridging-header.h (hand-written) includes the two headers for the app target.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

# swift-bridge generates from the Rust source; no need to compile conch-ffi first.
cargo run --locked -q -p swift-bridge-gen -- "${TMP}"

mkdir -p app/Conch/Generated app/ConchFFI
cp "${TMP}/conch-ffi/conch-ffi.swift" app/Conch/Generated/conch-ffi.swift
cp "${TMP}/SwiftBridgeCore.swift" app/Conch/Generated/SwiftBridgeCore.swift
cp "${TMP}/conch-ffi/conch-ffi.h" app/ConchFFI/conch-ffi.h
cp "${TMP}/SwiftBridgeCore.h" app/ConchFFI/SwiftBridgeCore.h

echo "Swift bindings written to app/Conch/Generated and app/ConchFFI"
