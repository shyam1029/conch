#!/usr/bin/env bash
# Writes THIRD_PARTY_NOTICES.md (the licences of everything built into Conch.app) from the
# Rust dependency graph and licenses/. Run after changing dependencies; the file is committed, and
# scripts/release.sh refuses to release if it's out of date.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 -I "${ROOT}/scripts/notices/gen_notices.py" "${ROOT}" "${ROOT}/THIRD_PARTY_NOTICES.md"
