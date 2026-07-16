#!/usr/bin/env bash
set -euo pipefail

VERSION="24.12.23"
ARCHIVE_SHA256="9e3b46402076388e61ceeb07344e95a71b2c67fa54b861eaaef905bbe9311b86"
URL="https://github.com/google/flatbuffers/releases/download/v${VERSION}/Linux.flatc.binary.g%2B%2B-13.zip"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="${1:-$ROOT/.tools/flatc}"
ARCHIVE="$(mktemp)"
trap 'rm -f "$ARCHIVE"' EXIT

curl --fail --location --silent --show-error --retry 3 --output "$ARCHIVE" "$URL"
printf '%s  %s\n' "$ARCHIVE_SHA256" "$ARCHIVE" | sha256sum --check --status
rm -rf "$DEST"
mkdir -p "$DEST"
unzip -q "$ARCHIVE" -d "$DEST"
test "$("$DEST/flatc" --version)" = "flatc version $VERSION"
printf 'flatc_install=PASS version=%s\n' "$VERSION"
