#!/usr/bin/env bash
# Builds a Conch release from a fresh clone of its tag and, with --publish, publishes it.
#
#   scripts/release.sh 0.2.0             check, tag (locally), build, test, package into dist/
#   scripts/release.sh 0.2.0 --publish   the same (a fresh build: the zip isn't byte-identical to
#                                        an earlier run's), then push the tag and create the
#                                        GitHub release (a pre-release for 0.x), after you confirm
#
# It refuses unless this is a clean `main` equal to `origin/main`, and Cargo.toml, the Xcode
# project and CHANGELOG.md all name the version, and THIRD_PARTY_NOTICES.md is up to date. The
# app is built from a fresh clone of the tag (nothing uncommitted can slip in) with libghostty-vt
# downloaded and verified afresh, after the full checks, and signed ad hoc: 0.x builds aren't
# signed with an Apple Developer ID (see README.md). A failed run removes the tag it created.
# Needs: Xcode, the Rust toolchain, cargo-nextest, cargo-deny, minisign, and gh for --publish.
set -euo pipefail

usage() {
    echo "usage: scripts/release.sh <version> [--publish]   (for example: 0.2.0)" >&2
    exit 2
}
[[ $# -ge 1 && $# -le 2 ]] || usage
VERSION="$1"
PUBLISH="${2:-}"
[[ -z "${PUBLISH}" || "${PUBLISH}" == "--publish" ]] || usage
[[ "${VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || usage

TAG="v${VERSION}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="${ROOT}/dist"
ZIP="Conch-${VERSION}.zip"
NOTES="${DIST}/release-notes-${VERSION}.md"
export PATH="${HOME}/.cargo/bin:${PATH}"

fail() {
    echo "error: $*" >&2
    exit 1
}
step() { printf '\n==> %s\n' "$*"; }

# The tag this run created (removed again if the run fails) and the temporary clone.
CREATED_TAG=""
WORK=""
cleanup() {
    local status=$?
    [[ -n "${WORK}" ]] && rm -rf "${WORK}"
    if [[ ${status} -ne 0 && -n "${CREATED_TAG}" ]]; then
        git -C "${ROOT}" tag -d "${CREATED_TAG}" >/dev/null && echo "removed tag ${CREATED_TAG} (this run failed)" >&2
    fi
}
trap cleanup EXIT

cd "${ROOT}"

step "Checking the tools"
for tool in git cargo cargo-nextest cargo-deny xcodebuild minisign python3 ditto codesign lipo; do
    command -v "${tool}" >/dev/null || fail "${tool} isn't installed"
done
if [[ -n "${PUBLISH}" ]]; then
    command -v gh >/dev/null || fail "gh isn't installed (needed to publish)"
    gh auth status >/dev/null 2>&1 || fail "gh isn't logged in (gh auth login)"
fi

step "Checking the repository"
[[ "$(git branch --show-current)" == "main" ]] || fail "not on main"
[[ -z "$(git status --porcelain)" ]] || fail "there are uncommitted changes"
git fetch --quiet origin main
[[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] ||
    fail "main isn't the same as origin/main (pull or push first)"
grep -qx "version = \"${VERSION}\"" Cargo.toml || fail "Cargo.toml's version isn't ${VERSION}"
if grep 'MARKETING_VERSION = ' app/Conch.xcodeproj/project.pbxproj | grep -vq "= ${VERSION};"; then
    fail "the Xcode project's MARKETING_VERSION isn't ${VERSION}"
fi
heading="$(grep -E "^## \[${VERSION//./\\.}\] - [0-9]{4}-[0-9]{2}-[0-9]{2}$" CHANGELOG.md || true)"
[[ -n "${heading}" ]] || fail "CHANGELOG.md has no '## [${VERSION}] - YYYY-MM-DD' section"
if [[ "${heading##* - }" != "$(date +%F)" ]]; then
    echo "note: CHANGELOG.md dates ${VERSION} ${heading##* - }, not today"
fi
notices="$(mktemp)"
python3 -I scripts/notices/gen_notices.py "${ROOT}" "${notices}" >/dev/null
cmp -s "${notices}" THIRD_PARTY_NOTICES.md ||
    fail "THIRD_PARTY_NOTICES.md is out of date: run scripts/gen-notices.sh and commit it"
rm -f "${notices}"

step "Tagging ${TAG}"
HEAD_COMMIT="$(git rev-parse HEAD)"
if git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null; then
    [[ "$(git rev-parse "${TAG}^{commit}")" == "${HEAD_COMMIT}" ]] ||
        fail "tag ${TAG} already exists on another commit (if it was never pushed: git tag -d ${TAG})"
    echo "tag ${TAG} is already on this commit"
else
    git tag -a "${TAG}" -m "Conch ${VERSION}"
    CREATED_TAG="${TAG}"
    echo "tagged ${TAG} (not pushed)"
fi
# The commit origin's tag points to, if origin has one (peeled for an annotated tag).
remote_commit="$(git ls-remote origin "refs/tags/${TAG}^{}" | cut -f1)"
[[ -n "${remote_commit}" ]] || remote_commit="$(git ls-remote origin "refs/tags/${TAG}" | cut -f1)"
if [[ -n "${remote_commit}" && "${remote_commit}" != "${HEAD_COMMIT}" ]]; then
    fail "origin already has a ${TAG} on another commit"
fi

step "Cloning ${TAG}"
WORK="$(mktemp -d)"
git clone --quiet --no-local --branch "${TAG}" "${ROOT}" "${WORK}/conch"
cd "${WORK}/conch"
# Downloaded and its signature checked again: never the (untracked) copy in this checkout.
scripts/fetch-libghostty.sh

step "Running the checks"
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
CONCH_REQUIRE_METAL=1 cargo nextest run --workspace --locked
cargo test --locked -p conch-ffi --test config --test surface --test surface_config
cargo test --workspace --doc --exclude conch-vt-sys --locked
cargo deny check
scripts/gen-swift-bindings.sh >/dev/null
[[ -z "$(git status --porcelain -- app/Conch/Generated app/ConchFFI)" ]] ||
    fail "the generated Swift bindings in the tag are out of date"
xcodebuild test -quiet -project app/Conch.xcodeproj -scheme Conch -destination 'platform=macOS' \
    -derivedDataPath app/build/DerivedData

step "Building the app (Release)"
xcodebuild -quiet -project app/Conch.xcodeproj -target Conch -configuration Release build
APP="${WORK}/conch/app/build/Release/Conch.app"
built_version="$(defaults read "${APP}/Contents/Info" CFBundleShortVersionString)"
[[ "${built_version}" == "${VERSION}" ]] || fail "the app says it's ${built_version}"
[[ "$(lipo -archs "${APP}/Contents/MacOS/Conch")" == "arm64" ]] || fail "the app isn't arm64 only"
# Signed ad hoc (no Developer ID for 0.x); the signature must be intact.
codesign --force --sign - --timestamp=none "${APP}"
codesign --verify --strict "${APP}"
scripts/smoke-test-app.sh "${APP}"

step "Packaging"
mkdir -p "${DIST}"
rm -f "${DIST}/${ZIP}" "${DIST}/${ZIP}.sha256" "${NOTES}"
ditto -c -k --sequesterRsrc --keepParent "${APP}" "${DIST}/${ZIP}"
(cd "${DIST}" && shasum -a 256 "${ZIP}" >"${ZIP}.sha256")
{
    # The CHANGELOG section's text, without its heading.
    awk -v heading="${heading}" '
        $0 == heading { inside = 1; next }
        inside && /^## \[/ { exit }
        inside { print }
    ' "${ROOT}/CHANGELOG.md" | sed -e '/./,$!d'
    cat <<EOF

### Installing

Requires macOS 14 or later on Apple Silicon. Download \`${ZIP}\`, unzip it and move Conch.app to
Applications. This build isn't signed with an Apple Developer ID, so the first time:

- **macOS 15 or later:** open it once and click **Done** in the dialog, then **System Settings >
  Privacy & Security > Open Anyway**, and confirm with your password.
- **macOS 14:** Control-click Conch.app, choose **Open**, then **Open** again.
- Or: \`xattr -dr com.apple.quarantine /Applications/Conch.app\`

Check the download with \`shasum -a 256 -c ${ZIP}.sha256\`.
EOF
} >"${NOTES}"
cd "${ROOT}"
echo "built from ${TAG} (${HEAD_COMMIT:0:7}):"
ls -l "${DIST}/${ZIP}" "${DIST}/${ZIP}.sha256" "${NOTES}" | awk '{print "  " $5 "  " $NF}'
cat "${DIST}/${ZIP}.sha256"

if [[ -z "${PUBLISH}" ]]; then
    echo
    echo "Not published. To publish (pushes ${TAG}, creates the GitHub release):"
    echo "  scripts/release.sh ${VERSION} --publish"
    exit 0
fi

step "Publishing"
prerelease=()
[[ "${VERSION}" == 0.* ]] && prerelease=(--prerelease)
echo "This pushes tag ${TAG} to origin and creates a public GitHub release with ${ZIP}."
read -r -p "Type ${VERSION} to publish: " answer || fail "not published"
[[ "${answer}" == "${VERSION}" ]] || fail "not published"
git push origin "refs/tags/${TAG}"
# Pushed: the tag stays even if creating the release fails (run again to retry).
CREATED_TAG=""
gh release create "${TAG}" "${DIST}/${ZIP}" "${DIST}/${ZIP}.sha256" --verify-tag \
    --title "Conch ${VERSION}" --notes-file "${NOTES}" ${prerelease[@]+"${prerelease[@]}"}
echo "published: $(gh release view "${TAG}" --json url --jq .url)"
