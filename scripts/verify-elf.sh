#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY="${1:-${ROBOT_DRIVER_PACKAGE_ROOT:-$ROOT/work/package-root}/bin/robot_driver}"
REPORT="${2:-$ROOT/work/elf-report.json}"
mkdir -p "$ROOT/work/bin" "$(dirname "$REPORT")"
go build -o "$ROOT/work/bin/elfinspect" "$ROOT/tools/elfinspect/main.go"
"$ROOT/work/bin/elfinspect" "$BINARY" > "$REPORT"

python3 - "$REPORT" <<'PY'
import json
import sys
report = json.load(open(sys.argv[1], encoding="utf-8"))
expected = [
    "ld-linux-x86-64.so.2",
    "libavcodec.so.58",
    "libavutil.so.56",
    "libc.so.6",
    "libgcc_s.so.1",
    "libm.so.6",
    "libswscale.so.5",
]
if report != {
    "class": "ELFCLASS64",
    "machine": "EM_X86_64",
    "type": "ET_DYN",
    "needed": expected,
    "rpath": [],
    "runpath": [],
    "glibcVersions": report["glibcVersions"],
    "minimumGlibc": "2.34",
}:
    raise SystemExit(f"unexpected robot_driver ELF contract: {report}")
PY

readelf -d "$BINARY" | sed -n 's/.*Shared library: \[\(.*\)\]/\1/p' | sort > "$ROOT/work/readelf-needed.txt"
jq -r '.needed[]' "$REPORT" > "$ROOT/work/go-needed.txt"
diff -u "$ROOT/work/readelf-needed.txt" "$ROOT/work/go-needed.txt"
readelf --version-info "$BINARY" | grep -o 'GLIBC_[0-9][0-9.]*' | sort -Vu > "$ROOT/work/readelf-glibc.txt"
test "$(tail -n 1 "$ROOT/work/readelf-glibc.txt")" = "GLIBC_2.34"
printf 'elf_contract=PASS direct_ffmpeg=libavcodec.so.58,libavutil.so.56,libswscale.so.5 glibc=2.34\n'
