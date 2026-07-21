#!/usr/bin/env python3
"""Normalize reproducibility-sensitive Syft SPDX fields for robot-driver."""

from __future__ import annotations

import json
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
PACKAGE_VERSION = json.loads(
    (ROOT / "package.ktm.json").read_text(encoding="utf-8")
)["metadata"]["version"]
SOURCE_NAME = f"robot-driver-{PACKAGE_VERSION}-linux-x64"


def reject_absolute(value: object) -> None:
    if isinstance(value, dict):
        for child in value.values():
            reject_absolute(child)
    elif isinstance(value, list):
        for child in value:
            reject_absolute(child)
    elif isinstance(value, str) and value.startswith("/"):
        raise SystemExit("absolute path remains in normalized SPDX document")


def main() -> int:
    if len(sys.argv) != 2:
        raise SystemExit("usage: normalize-sbom.py SBOM")
    path = Path(sys.argv[1])
    document = json.loads(path.read_text(encoding="utf-8"))
    if (
        document.get("spdxVersion") != "SPDX-2.3"
        or document.get("dataLicense") != "CC0-1.0"
    ):
        raise SystemExit("invalid SPDX document")
    document.setdefault("creationInfo", {})["created"] = "1970-01-01T00:00:00Z"
    document["name"] = SOURCE_NAME
    document["documentNamespace"] = (
        f"https://packages.kinematictrees.com/spdx/robot-driver/{PACKAGE_VERSION}/linux-x64"
    )
    sources = [
        package
        for package in document.get("packages", [])
        if package.get("name") == SOURCE_NAME
    ]
    if len(sources) != 1:
        raise SystemExit("expected one Syft source package")
    sources[0]["versionInfo"] = PACKAGE_VERSION
    sources[0]["supplier"] = "Organization: kinematic-trees"
    reject_absolute(document)
    path.write_text(
        json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
