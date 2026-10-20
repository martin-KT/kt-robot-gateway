# Platform matrix and runtime configuration

The target names and compiler images follow the published libkt matrix; the source repository’s `scripts/targets.json` records the compiler mapping, and the installed package manifest lists its run environments. Compilation, Pack, and native runtime execution are separate qualification gates.

The processes use only named Rust SDK channels. They do not choose SHM or any other transport. Supply `--runtime PATH` (or KTM's runtime selection) to use the transports in that document; the bundled `runtime.json` is an SHM-based example, not a platform requirement. Provider availability is defined by the selected libkt, not by these processes. No transport fallback is synthesized.

Current libkt builds omit SHM on linux_16, linux_rpi3, linux_miro, linux_softbank, android_arm and android_386. On these targets supply a runtime configuration using a supported provider. Changes while running are subject to the existing SDK/libkt capabilities; this package adds no separate watcher or hot-reload layer.

Camera acquisition requires an installed FFmpeg executable with the platform input device enabled: V4L2 on Linux, DirectShow on Windows, AVFoundation on macOS, android_camera on Android. `KT_DEVICE` is passed as the backend's input identifier (e.g. `/dev/video0`, `video=Camera Name`, or `0:none`). Optional capture format/rate use `KT_CAPTURE_INPUT_FORMAT` and `KT_CAPTURE_FRAMERATE`; Linux's older `KT_V4L2_*` names remain aliases. Native webcam evidence exists for Linux x64 only. File, synthetic, and SDK input-channel modes do not depend on a webcam backend.

Published archives run the native executable directly and do not require Bash or Python. The source checkout’s convenience build/test/run commands require the documented developer tools; the Linux example launcher is not the published run recipe. CI produces cross-target binaries using `scripts/compile-matrix.py`, and `scripts/pack-matrix.py` writes the native per-target run recipes.

## Target list

| Environment | OS | Architecture |
|---|---|---|
| linux_16 | linux | x64 |
| linux_18 | linux | x64 |
| linux_20 | linux | x64 |
| linux_lite3 | linux | arm64 |
| linux_arm64 | linux | arm64 |
| linux_rpi3 | linux | arm |
| linux_miro | linux | arm |
| linux_softbank | linux | 386 |
| windows | windows | x64 |
| apple_intel | darwin | x64 |
| apple_silicon | darwin | arm64 |
| android_arm64 | android | arm64 |
| android_arm | android | arm |
| android_386 | android | 386 |
| android_amd64 | android | x64 |

KTM audits native ELF link dependencies for the Linux/Android targets. Its current PE/Mach-O gate checks format/target only, not full link closure, signatures, execution, or ABI. Cross-compilation and archive verification do not establish native Windows/macOS/Android device qualification.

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
