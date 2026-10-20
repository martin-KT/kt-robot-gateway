#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
workspace="$(dirname "$PWD")"
mapfile -t candidates < <(find "${KTM_ARTIFACT_ROOT:-$workspace/_pack_prod_}" -type f -path '*/linux-x64/ktm-*-linux-x64' | sort)
test "${#candidates[@]}" -eq 1
ktm="${candidates[0]}"
test ! -e work
container=''
trap '[ -z "$container" ] || docker rm -f "$container" >/dev/null 2>&1' EXIT
image=rust:1.90-bookworm@sha256:3914072ca0c3b8aad871db9169a651ccfce30cf58303e5d6f2db16d1d8a7e58f
container="$(docker create --platform linux/amd64 -w /checkout "$image" bash scripts/ci-qualify.sh)"
git archive HEAD | docker cp - "$container:/checkout"
docker cp "$ktm" "$container:/usr/local/bin/ktm"
rc=0
docker start -a "$container" || rc=$?
mkdir work
docker cp "$container:/checkout/work/." work/ || true
test "$rc" -eq 0
printf '%s\n' "$image" > work/qualification-image.txt
python3 -B scripts/publication-inputs.py seal --ktm "$ktm"
