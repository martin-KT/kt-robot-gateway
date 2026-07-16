#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY="${1:-${ROBOT_DRIVER_PACKAGE_ROOT:-$ROOT/work/package-root}/bin/robot_driver}"
LIBRARY_PATH_VALUE="${ROBOT_DRIVER_LIBRARY_PATH:-}"
[[ -x "$BINARY" ]] || { echo "self-test binary is unavailable: $BINARY" >&2; exit 2; }
BINARY="$(realpath "$BINARY")"
[[ -n "$LIBRARY_PATH_VALUE" ]] || { echo "ROBOT_DRIVER_LIBRARY_PATH is required" >&2; exit 2; }
command -v strace >/dev/null || { echo "strace is required" >&2; exit 2; }

work="$ROOT/work/self-test"
rm -rf "$work"
mkdir -p "$work/cwd"
trace="$work/strace.log"

run_self_test() {
  (
    cd "$work/cwd"
    env -i PATH=/usr/bin:/bin LD_LIBRARY_PATH="$LIBRARY_PATH_VALUE" \
      timeout 30s "$BINARY" --self-test --json
  )
}

run_self_test > "$work/output-1.json"
run_self_test > "$work/output-2.json"
cmp "$work/output-1.json" "$work/output-2.json"
python3 - "$work/output-1.json" <<'PY'
import json
import sys
report = json.load(open(sys.argv[1], encoding="utf-8"))
expected = {
    "status": "ok",
    "component": "robot_driver",
    "avcodec": {"major": 58, "minor": 134, "micro": 100},
    "avutil": {"major": 56, "minor": 70, "micro": 100},
    "swscale": {"major": 5, "minor": 9, "micro": 100},
    "configuration_features": [
        "--enable-gpl",
        "--enable-nonfree",
        "--enable-libx264",
        "--enable-libvpx",
        "--enable-zlib",
    ],
    "h264_decoder_available": True,
}
if report != expected:
    raise SystemExit(f"unexpected self-test report: {report}")
PY

(
  cd "$work/cwd"
  env -i PATH=/usr/bin:/bin LD_LIBRARY_PATH="$LIBRARY_PATH_VALUE" \
    timeout 30s strace -f -qq -s 256 -o "$trace" "$BINARY" --self-test --json \
    > "$work/strace-output.json"
)
cmp "$work/output-1.json" "$work/strace-output.json"

if grep -Eq '(^|[[:space:]])(socket|socketpair|connect|bind|listen|accept|accept4|sendto|recvfrom|sendmsg|recvmsg)\(' "$trace"; then
  echo "self-test attempted a network syscall" >&2
  exit 1
fi
if grep -Eq '(^|[[:space:]])(creat|fallocate|ftruncate|link|linkat|mkdir|mkdirat|mknod|mknodat|rename|renameat|renameat2|rmdir|symlink|symlinkat|truncate|unlink|unlinkat|utime|utimes|utimensat|chmod|fchmod|fchmodat|chown|fchown|fchownat)\(' "$trace"; then
  echo "self-test attempted a filesystem mutation syscall" >&2
  exit 1
fi
if grep -E '(^|[[:space:]])(open|openat|openat2)\(' "$trace" | grep -Eq 'O_(WRONLY|RDWR|CREAT|TRUNC|APPEND|TMPFILE)'; then
  echo "self-test attempted a write-capable file open" >&2
  exit 1
fi
if grep -E '(^|[[:space:]])(open|openat|openat2)\(' "$trace" | grep -Eq '"/(dev|sys|run/udev|proc/device-tree|proc/driver|proc/bus)/'; then
  echo "self-test accessed a device or hardware-discovery path" >&2
  exit 1
fi
if grep -Eq '(^|[[:space:]])(bpf|clone|clone3|execveat|fork|init_module|io_uring_enter|io_uring_register|io_uring_setup|keyctl|mount|open_by_handle_at|ptrace|reboot|setns|swapon|umount2|unshare|vfork)\(' "$trace"; then
  echo "self-test used a prohibited process or privileged syscall" >&2
  exit 1
fi
execve_count="$(grep -Ec '(^|[[:space:]])execve\(' "$trace")"
if [[ "$execve_count" != 1 ]] || ! grep -Fq "execve(\"$BINARY\"" "$trace"; then
  echo "self-test performed unexpected process execution" >&2
  exit 1
fi
if find "$work/cwd" -mindepth 1 -print -quit | grep -q .; then
  echo "self-test created filesystem content" >&2
  exit 1
fi

set +e
env -i PATH=/usr/bin:/bin LD_LIBRARY_PATH="$LIBRARY_PATH_VALUE" \
  timeout 30s "$BINARY" --self-test --runtime forbidden.json \
  >"$work/invalid.out" 2>"$work/invalid.err"
invalid_status=$?
set -e
test "$invalid_status" -ne 0
grep -q -- '--self-test cannot be combined' "$work/invalid.err"

strace -qq -e trace=network -o "$work/network-negative.log" \
  python3 -c 'import socket; socket.socket()'
if ! grep -Eq '(^|[[:space:]])socket\(' "$work/network-negative.log"; then
  echo "negative fixture did not prove network-syscall detection" >&2
  exit 1
fi

python3 - "$trace" "$work/syscall-summary.json" <<'PY'
import json
import re
import sys
from collections import Counter
counter = Counter()
for line in open(sys.argv[1], encoding="utf-8", errors="replace"):
    match = re.match(r"(?:[0-9]+\s+)?([a-zA-Z0-9_]+)\(", line)
    if match:
        counter[match.group(1)] += 1
json.dump(dict(sorted(counter.items())), open(sys.argv[2], "w", encoding="utf-8"), indent=2)
open(sys.argv[2], "a", encoding="utf-8").write("\n")
PY
printf 'self_test_safety=PASS timeout_seconds=30 network=none device_mutation=none filesystem_mutation=none process_execution=initial_only privileged_syscalls=none\n'
