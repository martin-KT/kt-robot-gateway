#!/usr/bin/env python3
"""Verify the exact robot-driver source manifest, staged payload, and packed candidate."""

from __future__ import annotations

import base64
import hashlib
import json
import os
import stat
import sys
import tarfile
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
PACKAGE_ROOT = Path(
    os.environ.get("ROBOT_DRIVER_PACKAGE_ROOT", ROOT / "work/package-root")
)
PACK_ROOT = Path(os.environ.get("ROBOT_DRIVER_PACK_ROOT", ROOT / "_pack"))
SOURCE_MANIFEST = json.loads((ROOT / "package.ktm.json").read_text(encoding="utf-8"))
PACKAGE_VERSION = SOURCE_MANIFEST["metadata"]["version"]
VERSION_ROOT = PACK_ROOT / PACKAGE_VERSION
PLATFORM_ROOT = VERSION_ROOT / "linux-x64"
ARCHIVE = PLATFORM_ROOT / f"robot-driver-{PACKAGE_VERSION}-linux-x64.tar.gz"
PACKED_MANIFEST = VERSION_ROOT / "package.ktm.json"
EXPECTED_FILES = [
    "bin/robot_driver",
    "shared/config/robot_driver/node.ktm.json",
    "shared/config/robot_driver/runtime.json",
    "shared/config/robot_driver/runtime.live.json",
    "shared/config/robot_driver/runtime.playback.json",
]
EXPECTED_NEEDED = [
    "ld-linux-x86-64.so.2",
    "libavcodec.so.58",
    "libavutil.so.56",
    "libc.so.6",
    "libgcc_s.so.1",
    "libm.so.6",
    "libswscale.so.5",
]


def sha512_integrity(path: Path) -> str:
    return (
        "sha512-"
        + base64.b64encode(hashlib.sha512(path.read_bytes()).digest()).decode()
    )


def assert_safe_relative(value: str, label: str) -> None:
    path = PurePosixPath(value)
    if (
        not value
        or path.is_absolute()
        or "\\" in value
        or any(part in {"", ".", ".."} for part in path.parts)
    ):
        raise SystemExit(f"{label} is not a containment-safe relative path: {value!r}")


def verify_manifest(manifest: dict) -> None:
    if manifest.get("schemaVersion") != "3":
        raise SystemExit("package schema must be v3")
    metadata = manifest.get("metadata", {})
    expected_metadata = {
        "name": "robot-driver",
        "namespace": "kinematic-trees",
        "version": PACKAGE_VERSION,
        "language": "binary",
        "license": "MIT",
        "packageType": "local",
    }
    for key, expected in expected_metadata.items():
        if metadata.get(key) != expected:
            raise SystemExit(f"metadata.{key} must be {expected!r}")
    if manifest.get("files") != EXPECTED_FILES:
        raise SystemExit("package files must be the exact reviewed payload list")

    environments = manifest.get("runEnvironments", [])
    if len(environments) != 1:
        raise SystemExit("exactly one run environment is required")
    environment = environments[0]
    if {key: environment.get(key) for key in ("name", "type", "os", "arch")} != {
        "name": "linux-x64",
        "type": "native",
        "os": "linux",
        "arch": "x64",
    }:
        raise SystemExit("unexpected linux-x64 environment identity")
    if environment.get("hostRequirements") != {
        "libc": {"implementation": "glibc", "minimumVersion": "2.34"}
    }:
        raise SystemExit(
            "host requirement must be the artifact-derived glibc 2.34 floor"
        )
    exports = environment.get("runtimeExports")
    if exports != {"binPaths": ["bin"]}:
        raise SystemExit("runtime exports must contain only relative bin")
    assert_safe_relative(exports["binPaths"][0], "runtimeExports.binPaths[0]")
    recipes = environment.get("recipes", [])
    if recipes != [
        {
            "action": "run",
            "description": "Run the bounded hardware-safe FFmpeg acceptance self-test.",
            "commands": ["bin/robot_driver --self-test --json"],
        }
    ]:
        raise SystemExit("run recipe must be the bounded self-test")

    dependencies = manifest.get("dependencies", {})
    if dependencies.get("system") != [] or dependencies.get("optional") != []:
        raise SystemExit("system and optional dependencies must be empty")
    if dependencies.get("packages") != [
        {
            "owner": "kinematic-trees",
            "name": "ffmpeg-4-4-4",
            "version": "1.0.5",
            "classification": "runtime",
            "environments": {"linux-x64": "linux-x64"},
        }
    ]:
        raise SystemExit("exactly one direct FFmpeg 1.0.5 dependency is required")


def verify_stage() -> None:
    actual = sorted(
        path.relative_to(PACKAGE_ROOT).as_posix()
        for path in PACKAGE_ROOT.rglob("*")
        if path.is_file()
    )
    if actual != sorted(["package.ktm.json", *EXPECTED_FILES]):
        raise SystemExit(f"unexpected staged payload: {actual}")
    executable = PACKAGE_ROOT / "bin/robot_driver"
    if not stat.S_IMODE(executable.stat().st_mode) & stat.S_IXUSR:
        raise SystemExit("staged robot_driver is not executable")
    for path in PACKAGE_ROOT.rglob("*"):
        if path.is_symlink():
            raise SystemExit(f"staged payload contains symlink: {path}")
    for suffix in (".so", ".a", ".o", ".rlib", ".rmeta"):
        if any(path.name.endswith(suffix) for path in PACKAGE_ROOT.rglob("*")):
            raise SystemExit(
                f"staged package bundles native dependency payload {suffix}"
            )


def verify_archive() -> None:
    packed = json.loads(PACKED_MANIFEST.read_text(encoding="utf-8"))
    verify_manifest(packed)
    distribution = packed.get("distribution", {})
    packages = distribution.get("packages", [])
    if distribution.get("urlStrategy") != "local-relative" or len(packages) != 1:
        raise SystemExit("packed distribution must have one local-relative artifact")
    descriptor = packages[0]
    if (
        descriptor.get("environment") != "linux-x64"
        or descriptor.get("format") != "tar.gz"
    ):
        raise SystemExit("unexpected packed artifact identity")
    if descriptor.get("url") != f"linux-x64/robot-driver-{PACKAGE_VERSION}-linux-x64.tar.gz":
        raise SystemExit("unexpected packed artifact URL")
    if descriptor.get("size") != ARCHIVE.stat().st_size:
        raise SystemExit("packed artifact size mismatch")
    if descriptor.get("integrity") != sha512_integrity(ARCHIVE):
        raise SystemExit("packed artifact integrity mismatch")
    if descriptor.get("sidecars") != {
        "sbom": "sbom.spdx.json",
        "provenance": "provenance.json",
    }:
        raise SystemExit("unexpected packed sidecar contract")

    with tarfile.open(ARCHIVE, "r:gz") as archive:
        members = archive.getmembers()
        files = sorted(member.name for member in members if member.isfile())
        if files != sorted(EXPECTED_FILES):
            raise SystemExit(f"archive file inventory mismatch: {files}")
        for member in members:
            assert_safe_relative(member.name.rstrip("/"), "archive entry")
            if member.issym() or member.islnk() or member.isdev():
                raise SystemExit(
                    f"archive contains forbidden entry type: {member.name}"
                )
            if member.uid != 0 or member.gid != 0 or member.mtime != 0:
                raise SystemExit(f"archive metadata is not normalized: {member.name}")

    sbom = json.loads((PLATFORM_ROOT / "sbom.spdx.json").read_text(encoding="utf-8"))
    if (
        sbom.get("spdxVersion") != "SPDX-2.3"
        or sbom.get("name") != f"robot-driver-{PACKAGE_VERSION}-linux-x64"
    ):
        raise SystemExit("invalid normalized SPDX sidecar")
    provenance = json.loads(
        (PLATFORM_ROOT / "provenance.json").read_text(encoding="utf-8")
    )
    if provenance.get("archive", {}).get("sha512") != sha512_integrity(ARCHIVE):
        raise SystemExit("provenance archive integrity mismatch")
    if provenance.get("dependencies") != [
        {
            "classification": "runtime",
            "name": "ffmpeg-4-4-4",
            "owner": "kinematic-trees",
            "version": "1.0.5",
        }
    ]:
        raise SystemExit("provenance dependency mismatch")


def main() -> int:
    source_manifest = SOURCE_MANIFEST
    verify_manifest(source_manifest)
    if sys.argv[1:] == ["--source-only"]:
        print("package_manifest=PASS direct_dependencies=1 environment=linux-x64")
        return 0
    if sys.argv[1:]:
        raise SystemExit("usage: verify-package.py [--source-only]")
    staged_manifest = json.loads(
        (PACKAGE_ROOT / "package.ktm.json").read_text(encoding="utf-8")
    )
    if staged_manifest != source_manifest:
        raise SystemExit("staged manifest differs from source manifest")
    verify_stage()
    verify_archive()
    print(
        "package_candidate=PASS files=5 direct_dependencies=1 "
        f"archive_sha256={hashlib.sha256(ARCHIVE.read_bytes()).hexdigest()}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
