#!/usr/bin/env bash
set -euo pipefail

PACKAGE_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
REPO_ROOT=$(cd "$PACKAGE_ROOT/../.." && pwd)
OUT=${1:-"$PACKAGE_ROOT/dist/video_gateway_glob"}
BIN="$PACKAGE_ROOT/target/release/video_gateway_glob"
RPATH='$ORIGIN/../lib'
PORT=${KT_GATEWAY_PORT:-47888}

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing required tool: $1" >&2; exit 1; }; }
need ldd
need readelf
need patchelf
source "$REPO_ROOT/scripts/env_womble_ffmpeg.sh"
source "$REPO_ROOT/scripts/package_vendored_libs.sh"
need python3

action=(build --release --manifest-path "$PACKAGE_ROOT/Cargo.toml")
if [[ -n "${KT_BUILD_JOBS:-${CARGO_BUILD_JOBS:-}}" ]]; then
  action+=(--jobs "${KT_BUILD_JOBS:-${CARGO_BUILD_JOBS:-}}")
fi
cargo "${action[@]}"

rm -rf "$OUT"
mkdir -p "$OUT/bin" "$OUT/lib" "$OUT/config/gateway" "$OUT/logs" "$OUT/run"
cp "$BIN" "$OUT/bin/"
cp "$PACKAGE_ROOT/package.ktm.json" "$OUT/config/gateway/package.ktm.json"
sed "s/\${PORT}/$PORT/g" "$PACKAGE_ROOT/runtime.template.json" > "$OUT/config/gateway/runtime.json"
sed "s/\${PORT}/$PORT/g" "$PACKAGE_ROOT/runtime.live.template.json" > "$OUT/config/gateway/runtime.live.json"
sed "s/\${PORT}/$PORT/g" "$PACKAGE_ROOT/runtime.playback.template.json" > "$OUT/config/gateway/runtime.playback.json"
python3 -m json.tool "$OUT/config/gateway/runtime.json" >/dev/null
python3 -m json.tool "$OUT/config/gateway/runtime.live.json" >/dev/null
python3 -m json.tool "$OUT/config/gateway/runtime.playback.json" >/dev/null

is_core_system_lib() {
  case "$1" in
    linux-vdso.so.*|ld-linux*.so.*|ld-musl-*.so.*) return 0 ;;
    libc.so.*|libm.so.*|libmvec.so.*|libpthread.so.*|libdl.so.*|librt.so.*|libresolv.so.*|libutil.so.*|libnsl.so.*|libanl.so.*) return 0 ;;
    *) return 1 ;;
  esac
}

copy_host_lib() {
  local src=$1
  [[ -e "$src" ]] || return 0
  local name
  name=$(basename "$src")
  is_core_system_lib "$name" && return 0
  if [[ ! -e "$OUT/lib/$name" ]]; then
    cp -L "$src" "$OUT/lib/$name" 2>/dev/null || true
  fi
}

for _ in {1..8}; do
  before=$(find "$OUT/lib" -maxdepth 1 -type f | wc -l)
  while IFS= read -r dep; do
    [[ -n "$dep" ]] || continue
    copy_host_lib "$dep"
  done < <(
    LD_LIBRARY_PATH="$OUT/lib:$WOMBLE/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
      ldd "$OUT/bin/video_gateway_glob" "$OUT/lib"/* 2>/dev/null \
      | awk '$2 == "=>" && $3 ~ /^\// { print $3 }' \
      | sort -u
  )
  kt_copy_coherent_glib_family "$OUT" copy_host_lib
  after=$(find "$OUT/lib" -maxdepth 1 -type f | wc -l)
  [[ "$after" == "$before" ]] && break
done

kt_assert_vendored_ffmpeg_in_package "$OUT"

patchelf --set-rpath "$RPATH" "$OUT/bin/video_gateway_glob"
for lib in "$OUT"/lib/*; do
  [[ -f "$lib" && ! -L "$lib" ]] || continue
  patchelf --set-rpath '$ORIGIN' "$lib" 2>/dev/null || true
done

LD_LIBRARY_PATH="$OUT/lib" ldd "$OUT/bin/video_gateway_glob" | tee "$OUT/ldd-with-vendored-libs.txt"
if grep -q "not found" "$OUT/ldd-with-vendored-libs.txt"; then
  echo "unresolved dependencies in packaged gateway binary" >&2
  exit 1
fi
readelf -d "$OUT/bin/video_gateway_glob" > "$OUT/readelf-dynamic.txt"
grep -E 'RPATH|RUNPATH' "$OUT/readelf-dynamic.txt" >/dev/null

tar -C "$(dirname "$OUT")" -czf "$OUT.tar.gz" "$(basename "$OUT")"
(
  cd "$(dirname "$OUT")"
  sha256sum "$(basename "$OUT").tar.gz" >"$(basename "$OUT").tar.gz.sha256"
)
echo "Built $OUT.tar.gz"
