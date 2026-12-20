#!/usr/bin/env bash
# Download, verify and unpack the pinned libghostty-vt release into vendor/ (ADR-0003).
#
# Safe to run any time: if the pinned version is already unpacked and verified, it does nothing.
# Requires: curl, unzip, shasum, lipo (macOS built-ins) and minisign (`brew install minisign`).
set -euo pipefail

VERSION="1.1.0"
# Ghostty's release signing key, as published on https://lib.ghostty.org/vt/installing.html
PUBKEY="RWQlAjJC23149WL2sEpT/l0QKy7hMIFhYdQOFy0Z7z7PbneUgvlsnYcV"
BASE_URL="https://release.files.ghostty.org/libghostty-vt/${VERSION}"
ARCHIVE="ghostty-vt-${VERSION}.xcframework.zip"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="${ROOT}/vendor/libghostty-vt/${VERSION}"
FRAMEWORK="${DEST}/ghostty-vt.xcframework"
LIB="${FRAMEWORK}/macos-arm64_x86_64/libghostty-vt.a"
STAMP="${DEST}/.verified"

die() { echo "error: $*" >&2; exit 1; }

if [[ -f "${STAMP}" && -f "${LIB}" ]]; then
    echo "libghostty-vt ${VERSION} already present: ${FRAMEWORK}"
    exit 0
fi

for tool in curl unzip shasum lipo minisign; do
    command -v "${tool}" >/dev/null || die "'${tool}' not found (minisign: brew install minisign)"
done

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

echo "Downloading libghostty-vt ${VERSION}..."
for file in "${ARCHIVE}" SHA256SUMS SHA256SUMS.minisig; do
    curl --fail --silent --show-error --location --retry 3 \
        --output "${TMP}/${file}" "${BASE_URL}/${file}"
done

echo "Verifying signature of SHA256SUMS..."
minisign -V -q -P "${PUBKEY}" -m "${TMP}/SHA256SUMS" \
    || die "SHA256SUMS signature check failed - do not use these files"

echo "Verifying checksum of ${ARCHIVE}..."
# Lines look like "<sha256>  <file>"; take exactly the line for our archive.
line="$(awk -v f="${ARCHIVE}" '$2 == f || $2 == "*" f' "${TMP}/SHA256SUMS")"
[[ -n "${line}" ]] || die "${ARCHIVE} is not listed in SHA256SUMS"
(cd "${TMP}" && echo "${line}" | shasum -a 256 -c - >/dev/null) \
    || die "checksum mismatch for ${ARCHIVE} - do not use this file"

echo "Unpacking to ${DEST}..."
rm -rf "${DEST}"
mkdir -p "${DEST}"
unzip -q "${TMP}/${ARCHIVE}" -d "${DEST}"
cp "${TMP}/SHA256SUMS" "${TMP}/SHA256SUMS.minisig" "${DEST}/"

[[ -f "${LIB}" ]] || die "expected static library not found: ${LIB}"
lipo "${LIB}" -verify_arch arm64 || die "${LIB} has no arm64 slice"

echo "${line}" > "${STAMP}"
echo "libghostty-vt ${VERSION} ready: ${FRAMEWORK}"
