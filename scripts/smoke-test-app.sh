#!/usr/bin/env bash
# Launches the built Conch app briefly and checks that it works at runtime:
#   1. it reports the Rust core's versions (the Swift <-> Rust bridge works),
#   2. its terminal window presented a frame drawn by the Rust renderer (login shell, render
#      thread, CoreText, Metal into the window's CAMetalLayer),
#   3. the config file was created on first launch, and saving it reloads it, and
#   4. the first window is sized to the config's columns and rows (80 x 24 by default), and
#      the theme licence notices are in the app.
#
# The app gets its own config folder ($XDG_CONFIG_HOME in a temporary folder), so the test never
# touches the real ~/.config.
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
CONFIG_HOME="$(mktemp -d)"
CONFIG="${CONFIG_HOME}/conch/config.toml"
PID=""
# Also stops the app (and its shell) if the script is interrupted.
trap '[[ -n "${PID}" ]] && kill "${PID}" 2>/dev/null || true; rm -rf "${OUT}" "${CONFIG_HOME}"' EXIT

# Its saved windows go there too ($XDG_STATE_HOME): the user's are never read or replaced.
XDG_CONFIG_HOME="${CONFIG_HOME}" XDG_STATE_HOME="${CONFIG_HOME}" "${BIN}" >"${OUT}" 2>&1 &
PID=$!

# Wait up to 30 s for the first frame (the login shell and fonts start first).
for _ in $(seq 1 300); do
    grep -q 'first frame presented' "${OUT}" && break
    kill -0 "${PID}" 2>/dev/null || break
    sleep 0.1
done

# Saving the config reloads it (a valid change is applied), both for a write in place and for
# an editor-style save (a new file renamed over the old one).
reloads() { grep -c '^Conch: config reloaded (applied)$' "${OUT}" || true; }
wait_for_reloads() {
    for _ in $(seq 1 50); do
        [[ "$(reloads)" -ge "$1" ]] && return 0
        sleep 0.1
    done
}
for _ in $(seq 1 50); do
    grep -q '^Conch: watching config$' "${OUT}" && break
    sleep 0.1
done
if [[ -f "${CONFIG}" ]]; then
    printf 'scrollback-lines = 5000\n' >>"${CONFIG}"
    wait_for_reloads 1
    printf 'scrollback-lines = 6000\n' >"${CONFIG}.new" && mv "${CONFIG}.new" "${CONFIG}"
    wait_for_reloads 2
fi
kill "${PID}" 2>/dev/null || true
wait "${PID}" 2>/dev/null || true

version="$(grep -E '^Conch [0-9.]+ \(libghostty-vt [0-9.]+\)$' "${OUT}" || true)"
# The first window fits the config's window-columns x window-rows (the defaults: 80 x 24).
frame="$(grep -E '^Conch: first frame presented \(80x24\)$' "${OUT}" || true)"
for notices in LICENSE.txt ThirdPartyNotices.md ThirdPartyThemes.md; do
    if [[ ! -s "${APP}/Contents/Resources/${notices}" ]]; then
        echo "smoke test failed: the app has no ${notices} (licence notices)" >&2
        exit 1
    fi
done
if [[ -n "${version}" && -n "${frame}" && -f "${CONFIG}" && "$(reloads)" -ge 2 ]]; then
    echo "smoke test passed: ${version}; ${frame#Conch: }; config created and reloaded"
else
    echo "smoke test failed; app output:" >&2
    cat "${OUT}" >&2
    exit 1
fi
