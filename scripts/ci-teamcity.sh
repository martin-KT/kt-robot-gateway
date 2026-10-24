#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
workspace="$(dirname "$PWD")"
# CI supplies a captured central executable; do not select a package artifact.
: "${KTM_BIN:?job-local central KTM capture required}"
[[ "$KTM_BIN" = /* ]] && [ -f "$KTM_BIN" ] && [ -x "$KTM_BIN" ] && [ ! -L "$KTM_BIN" ] || exit 2
ktm="$KTM_BIN"
test ! -e work
state="${KTM_PROJECT_STATE_ROOT:-$workspace/Projects}"
mkdir -p "$state/tmp/cache" "$state/tmp/compile" work
export TMPDIR="$state/tmp/compile" PYTHONPYCACHEPREFIX="$state/tmp/compile/pycache"
mkdir -p "$state/inputs/$(git rev-parse HEAD)"
inputs="$(mktemp -d "$state/inputs/$(git rev-parse HEAD)/run.XXXXXX")"
python3 -B scripts/matrix-inputs.py --output "$inputs" --cache "$state/tmp/cache/registry"
python3 -B scripts/compile-matrix.py --inputs "$inputs" --state "$state" --output work/matrix --jobs "${MATRIX_JOBS:-2}"
python3 -B scripts/pack-matrix.py --builds work/matrix --output work/pack-input
cp "$inputs/selection.json" work/input-selection.json
prefetch="$state/tmp/cache/ktm-prefetch/$(git rev-parse HEAD)"
python3 -B scripts/seed-archive-cache.py --inputs "$inputs" --cache "$state/tmp/cache/registry" --output "$prefetch"
container=''
trap '[ -z "$container" ] || docker rm -f "$container" >/dev/null 2>&1' EXIT
image=rust:1.90-bookworm@sha256:3914072ca0c3b8aad871db9169a651ccfce30cf58303e5d6f2db16d1d8a7e58f
container="$(docker create -e KTM_BIN=/usr/local/bin/ktm --platform linux/amd64 -w /checkout "$image" bash scripts/ci-qualify.sh)"
git archive HEAD | docker cp - "$container:/checkout"
docker cp work "$container:/checkout/work"
docker cp "$prefetch/v4/archives" "$container:/prefetched-archives"
docker cp "$ktm" "$container:/usr/local/bin/ktm"
rc=0
docker start -a "$container" || rc=$?
docker cp "$container:/checkout/work/." work/ || true
test "$rc" -eq 0
printf '%s\n' "$image" > work/qualification-image.txt
python3 -B scripts/publication-inputs.py seal --ktm "$ktm"
