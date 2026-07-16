# robot_driver

Private standalone Rust source for the KTM robot-facing video, telemetry, recording, and playback gateway.

`robot_driver` consumes declared logical vision, metrics, proprioception, and locomotion channels through KTM transports. It aggregates and republishes validated samples, supports bounded recording/playback control, and does not directly control robot hardware.

## Build and test

Requirements:

- Rust toolchain compatible with the pinned `rust-toolchain.toml`;
- `flatc 24.12.23` available on `PATH` or through `KT_FLATC`;
- Linux system build tools required by the pinned crates.

CI obtains `flatc` through `scripts/install-flatc.sh`, which verifies the official release archive SHA-256 before use.

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo build --release --locked
```

The repository is a self-contained Cargo workspace. The five reviewed KTM crates required by this executable are source-vendored under `vendor/`; there are no dependencies on a parent checkout or untracked local paths.

## Run

```bash
./target/release/robot_driver --runtime runtime.json --mode live
./target/release/robot_driver --runtime runtime.playback.json --mode playback
./target/release/robot_driver --self-test --json
```

`KT_RUNTIME` may provide the runtime path. Recording output defaults to `robot-driver-recordings` and can be overridden with `KT_ROBOT_DRIVER_RECORDING_DIR`.

`--self-test` is the package acceptance path. It exits before tracing, Tokio, KTM node setup, transports, recording, or playback startup; validates the exact FFmpeg 4.4.4 library versions and reviewed build features; writes no files; and makes no network or device requests. It cannot be combined with normal runtime options. See `SELF_TEST_DESIGN.md`.

Live and playback templates are tracked at the repository root. They use `${PORT}` as the packaging-time HTTP port placeholder.

## Package staging

```bash
scripts/package.sh
```

This creates ignored `dist/robot_driver/` containing the release executable, the canonical KTM package manifest, and renamed runtime/node configuration. It does not vendor FFmpeg or host libraries. `package.ktm.json` declares exactly one direct KTM dependency, `kinematic-trees/ffmpeg-4-4-4@1.0.5`; FFmpeg's zlib, x264, and libvpx edges remain transitive.

The normal KTM node/dataflow manifest is `node.ktm.json`. Packaged runtime configuration is under `shared/config/robot_driver/`; the package exports only the relative `bin` directory.

The gated candidate flow uses reviewed external KTM and Syft binaries:

```bash
KTM_BIN=/path/to/ktm SYFT_BIN=/path/to/syft scripts/pack.sh
KTM_CLI_SOURCE=/path/to/reviewed/kt_cli scripts/preflight.sh
```

`scripts/pack.sh` validates the canonical schema, creates a deterministic Linux x64 archive, replaces placeholder sidecars with normalized Syft SPDX and source-bound provenance, and verifies the exact five-file payload. `scripts/preflight.sh` checks local size, SHA-512, and sidecars against an isolated loopback registry endpoint; it must stop at that transport boundary and never publish.

## Provenance and migration

See `SOURCE_PROVENANCE.md` for exact source and vendored-crate revisions, and `MIGRATION.md` for the intentionally retained legacy-name mapping. This repository remains private.
