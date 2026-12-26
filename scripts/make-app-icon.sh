#!/usr/bin/env bash
# Fills app/Conch/Assets.xcassets/AppIcon.appiconset from assets/conch.icns (the app icon's
# source), at the sizes it was drawn at: run after replacing the .icns. The PNGs are committed.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ICNS="${1:-${ROOT}/assets/conch.icns}"
SET="${ROOT}/app/Conch/Assets.xcassets/AppIcon.appiconset"
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

iconutil -c iconset "${ICNS}" -o "${WORK}/icon.iconset"
for points in 16 32 128 256 512; do
    for name in "icon_${points}x${points}.png" "icon_${points}x${points}@2x.png"; do
        [[ -f "${WORK}/icon.iconset/${name}" ]] || { echo "error: ${ICNS} has no ${name}" >&2; exit 1; }
        cp "${WORK}/icon.iconset/${name}" "${SET}/${name}"
    done
done
echo "app icon written to ${SET#"${ROOT}/"}"
