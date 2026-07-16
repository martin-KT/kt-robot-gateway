#!/usr/bin/env python3
"""Verify exact vendored source hashes and the bounded primary-source inventory."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "provenance" / "source-copy-manifest.json"


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main() -> None:
    document = json.loads(MANIFEST.read_text(encoding="utf-8"))
    primary = document["primarySource"]
    if len(primary["files"]) != 10:
        raise SystemExit("primary source inventory must contain exactly 10 files")
    if primary["subtree"] != "910fa49bdaa0165f6ed4abc0a64cecd19e95ec70":
        raise SystemExit("unexpected primary source subtree")
    expected_primary_sources = {
        "Cargo.lock",
        "Cargo.toml",
        "README.md",
        "package.ktm.json",
        "runtime.live.template.json",
        "runtime.playback.template.json",
        "runtime.template.json",
        "scripts/package.sh",
        "src/main.rs",
        "src/recording.rs",
    }
    actual_primary_sources = {
        item.get("sourcePath", item["path"]) for item in primary["files"]
    }
    if actual_primary_sources != expected_primary_sources:
        raise SystemExit("primary source path inventory changed")
    for item in primary["files"]:
        path = ROOT / item["path"]
        if not path.is_file() or sha256(path) != item["sha256"]:
            raise SystemExit(f"{item['path']}: primary-source SHA-256 mismatch")

    expected_destinations: set[str] = set()
    for crate in document["vendoredCrates"]:
        destination = crate["destination"]
        expected_destinations.add(destination)
        root = ROOT / destination
        expected = {item["path"]: item["sha256"] for item in crate["files"]}
        actual_paths = {
            path.relative_to(root).as_posix()
            for path in root.rglob("*")
            if path.is_file() and ".git" not in path.parts
        }
        if actual_paths != set(expected):
            missing = sorted(set(expected) - actual_paths)
            unexpected = sorted(actual_paths - set(expected))
            raise SystemExit(
                f"{destination}: inventory mismatch missing={missing} unexpected={unexpected}"
            )
        for relative, digest in expected.items():
            if sha256(root / relative) != digest:
                raise SystemExit(f"{destination}/{relative}: SHA-256 mismatch")

    if expected_destinations != {
        "vendor/kt_codecs",
        "vendor/kt_common",
        "vendor/kt_messages",
        "vendor/kt_node",
        "vendor/kt_transport",
    }:
        raise SystemExit("vendored source closure is not the approved five-crate set")

    print("source_provenance=PASS primary_files=10 vendored_crates=5")


if __name__ == "__main__":
    main()
