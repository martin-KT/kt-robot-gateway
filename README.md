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
```

`KT_RUNTIME` may provide the runtime path. Recording output defaults to `robot-driver-recordings` and can be overridden with `KT_ROBOT_DRIVER_RECORDING_DIR`.

Live and playback templates are tracked at the repository root. They use `${PORT}` as the packaging-time HTTP port placeholder.

## Package staging

```bash
scripts/package.sh
```

This creates ignored `dist/robot_driver/` containing the release executable and renamed runtime/package configuration. It does not vendor FFmpeg or host libraries; native runtime dependencies are supplied through KTM graph metadata in the following package goal.

## Provenance and migration

See `SOURCE_PROVENANCE.md` for exact source and vendored-crate revisions, and `MIGRATION.md` for the intentionally retained legacy-name mapping. This repository remains private.
