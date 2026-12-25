#!/usr/bin/env bash
# Launches the built Conch app briefly and checks that it works at runtime:
#   1. it reports the Rust core's versions (the Swift <-> Rust bridge works), and
#   2. its terminal window presented a frame drawn by the Rust renderer (login shell, render
#      thread, CoreText, Metal into the window's CAMetalLayer).
#
# Needs a logged-in GUI session (a window server): without one no window appears, so no frame is
# presented and the test fails. CI's macOS runners have one.
#
# Usage: scripts/smoke-test-app.sh [path/to/Conch.app]   (default: app/build/Debug/Conch.app)
set -euo pipefail

APP="${1:-app/build/Debug/Conch.app}"
BIN="${APP}/Contents/MacOS/Conch"
[[ -x "${BIN}" ]] || { echo "error: ${BIN} not found; build the app first" >&2; exit 1; }

OUT="$(mktemp)"
PID=""
# Also stops the app (and its shell) if the script is interrupted.
trap '[[ -n "${PID}" ]] && kill "${PID}" 2>/dev/null || true; rm -f "${OUT}"' EXIT

"${BIN}" >"${OUT}" 2>&1 &
PID=$!

# Wait up to 30 s for the first frame (the login shell and fonts start first).
for _ in $(seq 1 300); do
    grep -q 'first frame presented' "${OUT}" && break
    kill -0 "${PID}" 2>/dev/null || break
    sleep 0.1
done
kill "${PID}" 2>/dev/null || true
wait "${PID}" 2>/dev/null || true

version="$(grep -E '^Conch [0-9.]+ \(libghostty-vt [0-9.]+\)$' "${OUT}" || true)"
frame="$(grep -E '^Conch: first frame presented \([0-9]+x[0-9]+\)$' "${OUT}" || true)"
if [[ -n "${version}" && -n "${frame}" ]]; then
    echo "smoke test passed: ${version}; ${frame#Conch: }"
else
    echo "smoke test failed; app output:" >&2
    cat "${OUT}" >&2
    exit 1
fi
