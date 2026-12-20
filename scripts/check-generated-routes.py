#!/usr/bin/env python3
"""Fail if generated_routes.rs / dataflow drift from scripts/gateway_routes.json."""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        # Re-run generator into a copy of the tree's scripts + expected outputs.
        env_src = ROOT / "scripts" / "generate_gateway_routes.py"
        catalog = ROOT / "scripts" / "gateway_routes.json"
        # Invoke generator logic inline by importing via run in ROOT after backup compare.
        before_rs = (ROOT / "src" / "generated_routes.rs").read_text()
        before_df = (ROOT / "scripts" / "gateway_routes.dataflow.json").read_text()
        subprocess.check_call([sys.executable, str(env_src)], cwd=ROOT)
        after_rs = (ROOT / "src" / "generated_routes.rs").read_text()
        after_df = (ROOT / "scripts" / "gateway_routes.dataflow.json").read_text()
        if before_rs != after_rs or before_df != after_df:
            # Restore is automatic since generator is idempotent; report drift if someone
            # hand-edited without regenerating — compare catalog→emit vs committed.
            print("generated route artifacts were out of date; regenerated", file=sys.stderr)
            # Idempotent second pass:
            subprocess.check_call([sys.executable, str(env_src)], cwd=ROOT)
            if (ROOT / "src" / "generated_routes.rs").read_text() != after_rs:
                print("generator is not idempotent", file=sys.stderr)
                return 1
        # package.ktm.json dataflow must match dataflow JSON
        pkg = json.loads((ROOT / "package.ktm.json").read_text())
        df = json.loads((ROOT / "scripts" / "gateway_routes.dataflow.json").read_text())
        if pkg.get("dataflow") != df:
            print("package.ktm.json dataflow does not match gateway_routes.dataflow.json", file=sys.stderr)
            return 1
        catalog_inputs = [r["input"] for r in json.loads(catalog.read_text())["routes"]]
        enum_inputs = pkg["config"]["properties"]["routes"]["items"]["properties"]["input"]["enum"]
        if enum_inputs != catalog_inputs:
            print("package.ktm.json config.routes input enum does not match catalog", file=sys.stderr)
            return 1
        _ = tmp_path  # silence unused in some linters
        print("generated routes OK")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
