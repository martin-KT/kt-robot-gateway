# robot-driver-gateway

A clean Rust SDK process for live aggregation and command forwarding. Uses only
`kt-rust-sdk` public APIs and canonical `kt-messages` types; no private runtime.

- `vision` → `video` / `video_lan`: new source-tagged image samples per tick in ElementArray.
- `metrics_in` → `metrics` / `metrics_lan`: latest metrics per source in ElementArray.
- `proprioception_in` → `proprioception`: combined raw joint list.
- `locomotion` → `locomotion_command` / `motor_command`: unmodified motor payload.
- `status`: source liveness JSON. No fabricated endpoint or clock-sync metadata.

Malformed input fails the SDK callback; it is not forwarded or silently accepted.
No command is synthesized on startup. Webcam testing does not actuate a robot.

## Build and test

Daniel approved the current camera testing/release scope on 2026-12-10 as
Linux x64 (`linux_20`) and Linux ARM64 (`linux_arm64`) only. This replaces the
previous 15-target requirement for this package, without changing libkt or SDK
release matrices or historical archives. Both required targets must be supplied
by the exact selected dependencies; foreign artifacts are never substituted.
The private publisher uses the normal current-KTM lifecycle described below;
publication and installed acceptance remain separate checks.

The recipe follows `kt-rust-template`: KTM selects and verifies the published
Rust SDK, Messages and libkt graph; Cargo uses those exact crate artifacts. Both
SDK and Messages inventories are checked before extraction. Cargo.lock fixes
registry resolution; a cold cache needs crates.io metadata. This is a library
consumer, not a claim that the unfinished Rust adapter/codegen path is qualified.
No private workspace paths or copied runtime crates are required. Build staging
must be outside source. Caches/output should be configured under Projects.

`package.ktm.json` and `runtime.json` are the only active primary documents.
The runtime routes are deployment choices; bind to loopback for local testing.
The process handles SIGINT/SIGTERM through the SDK CloseHandle.

## Migration boundary

[Features not translated](MIGRATION.md) records the explicit reduced scope.
The complete old implementation is preserved on
[`legacy/pre-rust-sdk-20261020`](https://github.com/Kinematic-Trees-Packages/robot-driver-gateway/tree/legacy/pre-rust-sdk-20261020).
Recording/playback modes and their routes are deliberately absent on main.
Use `--package PATH --runtime PATH`; `--mode live` is accepted, playback is rejected.

`KT_STALE_AFTER_MS` (1200) and `KT_DISCONNECTED_AFTER_MS` (3000) retain the legacy liveness thresholds. Video sends only updated cameras per tick; metrics/proprioception remain latest-state aggregates.

## Private package publication
The repository and registry package are private. TeamCity builds/tests/packs the current source in the same target-specific compiler images as libkt, seals the candidate, then publishes those unchanged bytes with `--visibility private`. The publisher does not rebuild. Successful KTM artifacts are selected automatically and recorded for each run.

## Multi-platform builds

The build/Pack matrix contains Linux x64 (`linux_20`) and Linux ARM64 (`linux_arm64`) only. See [PLATFORMS.md](PLATFORMS.md) for runtime-provider and capture-device limits. Use your own runtime document to choose transport; no process code forces SHM. The published release manifest is authoritative for available platforms.

Transport is selected exclusively by the runtime document passed through `--runtime`
(or `KT_RUNTIME`). The bundled `runtime.json` is an SHM example, not a constraint.
A different supported runtime may use HTTP/LAN/other SDK transports without recompiling.
The process queries declared ports through the SDK on every tick. A declared but
currently unrouted port is optional; every other runtime or payload error remains
a failure. A supervising runtime may apply a supported route delta without
restarting this process. The process adds no file watcher, route cache or transport
fallback, and does not bypass SDK validation.

## CI artifact inputs and publication

The existing private TeamCity publisher consumes exact successful `libkt`,
`kt-rust-sdk` and `kt-messages` artifacts, including their transitive closure.
Source commits and successful declared dependency publications trigger it.
`matrix-inputs.py` requires `KT_CI_PACKAGE_INPUTS` and `KT_CI_ARTIFACT_HELPER`;
there is no registry or installed-store fallback for compilation.

The four source-owned `scripts/delivery/*.sh` gates compile both approved Linux
targets, create a normal prebuilt KTM project, Pack it offline against the exact
original dependency releases, check it and compare every released binary to its
compiler receipt. Linux x64 unit tests run in its compiler image; ARM64 is
cross-compiled and audited, not claimed native-executed. No physical camera runs.

Pack state stays in `work/pack-input` under the same service user and checkout.
The shared CI publisher seals that project and its exact candidate, publishes
once with private visibility, and reconciles the immutable release. Publication
never recreates Pack state, rebuilds, copies credentials or uses manifest-only
upload. The central current KTM is selected afresh for each job and recorded,
not pinned to an ongoing fixed build. Both Linux x64 and ARM64 are required.

`test-published-dependencies.py` and `test-ci-delivery.py` check exact artifact
admission and failure handling. These fixtures do not establish release or
installed acceptance. Registry-backed consumer verification remains a separate
read-only delivery gate after publication.

## Native deployment capability evidence

Native-host matrix builds query the **selected libkt** through its frozen,
inert capability ABI and bind the resulting transport claims to the exact camera
executable. Pack carries that descriptor in the root package's selected inventory;
KTM admission never runs the query or starts the application to inspect it.
The archive audit compares descriptor, executable and build-receipt hashes.
Cross-target builds remain in the platform matrix but do not borrow host runtime
claims. A descriptor is build evidence, not a synthetic-video, hardware or Stop
qualification result; those lifecycle gates remain separate.

Prebuilt Pack artifacts declare the native runtime and retain libkt/Messages as runtime inputs. Rust SDK crates remain compile-input provenance in the matrix receipt; the installed executable does not invoke a Rust adapter or install a compiler. `pack-matrix.py --target linux_20` is a bounded local qualifier; automatic CI still defaults to all targets.

Only ports routed by the supplied runtime are read/written. A receive-only vision deployment needs no fabricated video/status/motor routes; configured-port payload and SDK failures still propagate.

The `video` and `video_lan` ports declare the logical collection type
`[]kt/vision/image_sample`. Their wire representation remains canonical
`ElementArray` (`ELAR`) with `kt/vision/image_sample` inner payloads; this binds
the generated gateway and viewer to the actual element type. No codec, SDK
callback or transport selection changes with this declaration.
