#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KTM_BIN="${KTM_BIN:-ktm}"
SYFT_BIN="${SYFT_BIN:-syft}"
PACKAGE_ROOT="${ROBOT_DRIVER_PACKAGE_ROOT:-$ROOT/work/package-root}"
PACK_ROOT="${ROBOT_DRIVER_PACK_ROOT:-$ROOT/_pack}"
export ROBOT_DRIVER_PACKAGE_ROOT="$PACKAGE_ROOT"
export ROBOT_DRIVER_PACK_ROOT="$PACK_ROOT"
cd "$ROOT"

command -v "$KTM_BIN" >/dev/null || { echo "KTM_BIN is unavailable: $KTM_BIN" >&2; exit 2; }
command -v "$SYFT_BIN" >/dev/null || { echo "SYFT_BIN is unavailable: $SYFT_BIN" >&2; exit 2; }

VERSION="$(python3 - <<'PY'
import json
print(json.load(open("package.ktm.json"))["metadata"]["version"])
PY
)"
rm -rf "$PACKAGE_ROOT" "$PACK_ROOT"
scripts/package.sh "$PACKAGE_ROOT"
"$KTM_BIN" validate --strict "$PACKAGE_ROOT/package.ktm.json"
"$KTM_BIN" pack --manifest "$PACKAGE_ROOT/package.ktm.json" --output "$PACK_ROOT"

platform="$PACK_ROOT/$VERSION/linux-x64"
archive="$platform/robot-driver-$VERSION-linux-x64.tar.gz"
SYFT_CHECK_FOR_APP_UPDATE=false "$SYFT_BIN" scan "dir:$PACKAGE_ROOT" \
  --source-name "robot-driver-$VERSION-linux-x64" --source-version "$VERSION" \
  --source-supplier kinematic-trees --quiet -o "spdx-json=$platform/sbom.spdx.json"
python3 scripts/normalize-sbom.py "$platform/sbom.spdx.json"
python3 scripts/write-provenance.py "$archive" "$platform/provenance.json"
python3 scripts/verify-package.py
printf 'robot_driver_pack=PASS\n'
