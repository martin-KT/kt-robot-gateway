#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLI_SOURCE="${KTM_CLI_SOURCE:-}"
PACK_ROOT="${ROBOT_DRIVER_PACK_ROOT:-$ROOT/_pack}"
[[ -n "$CLI_SOURCE" && -f "$CLI_SOURCE/go.mod" ]] || {
  echo "KTM_CLI_SOURCE must name the reviewed kt_cli checkout" >&2
  exit 2
}
mkdir -p "$ROOT/work/bin"
(
  cd "$CLI_SOURCE"
  go build -ldflags \
    '-X kt-cli/internal/config.RegistryAPIBaseURL=http://127.0.0.1:1/api/v2/registry -X kt-cli/internal/config.AuthAPIBaseURL=http://127.0.0.1:1/api/v2/auth -X kt-cli/internal/config.PKIAPIBaseURL=http://127.0.0.1:1/api/v1/pki' \
    -o "$ROOT/work/bin/ktm-preflight" .
)
set +e
output=$("$ROOT/work/bin/ktm-preflight" publish \
  --owner kinematic-trees --visibility private \
  "$PACK_ROOT/0.1.0/package.ktm.json" 2>&1)
status=$?
set -e
printf '%s\n' "$output" > "$ROOT/work/preflight-output.txt"
if [[ $status -eq 0 ]]; then
  echo "isolated preflight unexpectedly published" >&2
  exit 1
fi
if grep -qi 'preflight failed\|integrity mismatch\|size mismatch\|sidecar.*missing' <<<"$output"; then
  echo "candidate failed local preflight" >&2
  exit 1
fi
if ! grep -q 'Publishing kinematic-trees/robot-driver@0.1.0 visibility=private files=3' <<<"$output"; then
  echo "isolated publish did not pass local artifact preflight" >&2
  exit 1
fi
if ! grep -q 'stream publish upload' <<<"$output"; then
  echo "isolated publish did not stop at the expected local transport boundary" >&2
  exit 1
fi
printf 'ktm_local_preflight=PASS publication=BLOCKED_AT_ISOLATED_LOOPBACK\n'
