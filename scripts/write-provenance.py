#!/usr/bin/env python3
"""Write redacted deterministic provenance for robot-driver."""

from __future__ import annotations

import base64
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGE_VERSION = json.loads(
    (ROOT / "package.ktm.json").read_text(encoding="utf-8")
)["metadata"]["version"]


def main() -> int:
    if len(sys.argv) != 3:
        raise SystemExit("usage: write-provenance.py ARCHIVE OUTPUT")
    archive = Path(sys.argv[1])
    output = Path(sys.argv[2])
    revision = (
        os.environ.get("ROBOT_DRIVER_SOURCE_REVISION")
        or subprocess.check_output(
            ["git", "-C", ROOT, "rev-parse", "HEAD"], text=True
        ).strip()
    )
    if not revision or any(
        character not in "0123456789abcdef" for character in revision
    ):
        raise SystemExit(
            "ROBOT_DRIVER_SOURCE_REVISION must be a lowercase Git object id"
        )
    rustc_version = (
        os.environ.get("ROBOT_DRIVER_RUSTC_VERSION")
        or subprocess.check_output(["rustc", "--version"], text=True).strip()
    )
    if not rustc_version.startswith("rustc "):
        raise SystemExit("unexpected rustc version output")
    source_ledger = json.loads(
        (ROOT / "provenance/source-copy-manifest.json").read_text(encoding="utf-8")
    )["primarySource"]
    digest = hashlib.sha512(archive.read_bytes()).digest()
    document = {
        "schemaVersion": 1,
        "package": {
            "owner": "kinematic-trees",
            "name": "robot-driver",
            "version": PACKAGE_VERSION,
            "environment": "linux-x64",
        },
        "source": {
            "repository": "Kinematic-Trees-Packages/robot_driver",
            "revision": revision,
            "frozenOrigin": {
                "repository": source_ledger["repository"],
                "revision": source_ledger["revision"],
                "path": source_ledger["path"],
            },
        },
        "build": {
            "rustToolchain": rustc_version,
            "profile": "release",
            "locked": True,
        },
        "payload": {
            "executable": "bin/robot_driver",
            "configurationRoot": "shared/config/robot_driver",
            "bundledSharedLibraries": False,
        },
        "dependencies": [
            {
                "owner": "kinematic-trees",
                "name": "ffmpeg-4-4-4",
                "version": "1.0.5",
                "classification": "runtime",
            }
        ],
        "archive": {
            "name": archive.name,
            "size": archive.stat().st_size,
            "sha512": "sha512-" + base64.b64encode(digest).decode(),
        },
    }
    output.write_text(
        json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
