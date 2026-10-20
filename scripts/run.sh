#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
if [[ $# == 0 ]]; then
  set -- --package "$ROOT/package.ktm.json" --runtime "${KT_RUNTIME:-$ROOT/runtime.json}"
fi
exec "$ROOT/bin/robot_driver" "$@"
