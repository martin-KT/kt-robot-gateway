#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT/dist/robot_driver}"
export PORT="${PORT:-8080}"
cd "$ROOT"

cargo build --release --locked
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps --locked | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
rm -rf "$OUT"
mkdir -p "$OUT/bin" "$OUT/shared/config/robot_driver"
install -m 0755 "$TARGET_DIR/release/robot_driver" "$OUT/bin/robot_driver"
install -m 0644 package.ktm.json "$OUT/package.ktm.json"
install -m 0644 node.ktm.json "$OUT/shared/config/robot_driver/node.ktm.json"
for mode in runtime runtime.live runtime.playback; do
  INPUT="$mode.template.json" OUTPUT="$OUT/shared/config/robot_driver/$mode.json" python3 - <<'PY'
import json
import os
from pathlib import Path

source = Path(os.environ["INPUT"]).read_text(encoding="utf-8")
document = json.loads(source.replace("${PORT}", os.environ["PORT"]))
Path(os.environ["OUTPUT"]).write_text(
    json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8"
)
PY
done
printf 'packaged_robot_driver=complete\n'
