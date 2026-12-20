#!/usr/bin/env bash
# Launches the built Conch app briefly and checks that it reports the Rust core's versions, which
# proves the Swift <-> Rust bridge works at runtime, not just at link time.
#
# Usage: scripts/smoke-test-app.sh [path/to/Conch.app]   (default: app/build/Debug/Conch.app)
set -euo pipefail

APP="${1:-app/build/Debug/Conch.app}"
BIN="${APP}/Contents/MacOS/Conch"
[[ -x "${BIN}" ]] || { echo "error: ${BIN} not found; build the app first" >&2; exit 1; }

OUT="$(mktemp)"
trap 'rm -f "${OUT}"' EXIT

"${BIN}" >"${OUT}" 2>&1 &
PID=$!

# The app prints one line on launch; wait up to 10 s for it.
for _ in $(seq 1 100); do
    grep -q 'libghostty-vt' "${OUT}" && break
    sleep 0.1
done
kill "${PID}" 2>/dev/null || true
wait "${PID}" 2>/dev/null || true

if line="$(grep -E '^Conch [0-9.]+ \(libghostty-vt [0-9.]+\)$' "${OUT}")"; then
    echo "smoke test passed: ${line}"
else
    echo "smoke test failed; app output:" >&2
    cat "${OUT}" >&2
    exit 1
fi
