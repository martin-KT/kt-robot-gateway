# Platform matrix and runtime configuration

The approved release targets are Linux x64 (`linux_20`) and Linux ARM64 (`linux_arm64`) only; compiler images use the corresponding published libkt targets; the source repository’s `scripts/targets.json` records the compiler mapping, and the installed package manifest lists its run environments. Compilation, Pack, and native runtime execution are separate qualification gates.

The processes use only named Rust SDK channels. They do not choose SHM or any other transport. Supply `--runtime PATH` (or KTM's runtime selection) to use the transports in that document; the bundled `runtime.json` is an SHM-based example, not a platform requirement. Provider availability is defined by the selected libkt, not by these processes. No transport fallback is synthesized.

Provider availability is checked against the exact selected libkt. Historical non-Linux and board-specific releases are unchanged but are outside this release’s supported matrix.

Camera acquisition requires an installed FFmpeg executable with the platform input device enabled: V4L2 on Linux, DirectShow on Windows, AVFoundation on macOS, android_camera on Android. `KT_DEVICE` is passed as the backend's input identifier (e.g. `/dev/video0`, `video=Camera Name`, or `0:none`). Optional capture format/rate use `KT_CAPTURE_INPUT_FORMAT` and `KT_CAPTURE_FRAMERATE`; Linux's older `KT_V4L2_*` names remain aliases. Native webcam evidence exists for Linux x64 only. File, synthetic, and SDK input-channel modes do not depend on a webcam backend.

Published archives run the native executable directly and do not require Bash or Python. The source checkout’s convenience build/test/run commands require the documented developer tools; the Linux example launcher is not the published run recipe. CI produces cross-target binaries using `scripts/compile-matrix.py`, and `scripts/pack-matrix.py` writes the native per-target run recipes.

## Target list

| Environment | OS | Architecture |
|---|---|---|
| linux_20 | linux | x64 |
| linux_arm64 | linux | arm64 |

KTM audits native ELF link dependencies for both targets. Cross-compilation and archive verification are not evidence of physical-device execution. The approved two-target scope supersedes the former 15-target requirement for this package only.

## Reproduce the cross-build and Pack

Run from the source repository with Docker, Python 3.11+, and a current KTM.
Use a fresh work directory under your Projects volume (do not change HOME):

```sh
python3 scripts/matrix-inputs.py --output "$PROJECTS/process-matrix/inputs" --cache "$PROJECTS/tmp/cache/registry"
python3 scripts/compile-matrix.py --inputs "$PROJECTS/process-matrix/inputs" --state "$PROJECTS" --output "$PROJECTS/process-matrix/builds" --jobs 2
python3 scripts/pack-matrix.py --builds "$PROJECTS/process-matrix/builds" --output "$PROJECTS/process-matrix/pack-input"
ktm pack --manifest "$PROJECTS/process-matrix/pack-input/package.ktm.json" --output "$PROJECTS/process-matrix/pack"
```

Use a distinct `process-matrix` directory for each package/run. Failed outputs
are retained rather than overwritten. Compilation records each actual image ID,
compiler version, dependency release/digest, source digest, and binary hash.
Production publication remains TeamCity-only and private.
