# Standalone dependency inventory

Cargo metadata was captured before extraction at the frozen source revision and after standalone conversion with `--format-version 1 --all-features --locked`.

## Local source closure

| Legacy workspace edge | Standalone edge | Exact source revision |
|---|---|---|
| `../../crates/kt_common` | `vendor/kt_common`, `=0.1.0` | `f2ba1a3bbc6c7d7c49f045d757d4776c6b3c58a5` |
| `../../crates/kt_messages` | `vendor/kt_messages`, `=0.1.0` | `6aeb36ca32a663658160e8a2be034e9cce1c69e9` |
| `../../crates/kt_node` | `vendor/kt_node`, `=0.1.0` | `59479f2ae7b17b690e6f17246912f06abefa871e` |
| `../../crates/kt_transport` | `vendor/kt_transport`, `=0.1.0` | `1cd76d50dfce7c1e3d486ecfceb214dd2e1f8b5c` |
| transitive `kt_codecs` | `vendor/kt_codecs`, `=0.1.0` | `15cbdcce44a0fb003e1a7124c14f4ebaadf206e3` |

These are the only six source-less Cargo packages in final metadata: the five reviewed shared crates plus `robot_driver@0.1.0`. There are no Git dependencies and no path dependency escapes the repository.

## External closure

The final locked graph has 143 registry packages. It is identical to the frozen graph except for removal of `base64@0.22.1` and `lossyq@0.1.19`, both of which had no source references. `cargo-machete 0.9.2` and direct source search independently established that they were unused. No external package was added.

`Cargo.lock` remains the version-resolution authority. `cargo-deny 0.20.2` enforces advisory, approved-license, no-unknown-registry, no-Git-source, and no-wildcard path-edge policy.

## Build scripts and generated files

- `vendor/kt_messages/build.rs` is the sole copied build script. It invokes operator/CI-provided `flatc` and writes generated FlatBuffer bindings only to Cargo `OUT_DIR`.
- `ffmpeg-sys-next@8.1.0` and iceoryx2 transitive crates run registry-supplied native build scripts.
- No generated FlatBuffer bindings, Cargo target output, native library, executable, recording, credential, or nested `.git` directory is tracked.
- The release build expects FFmpeg headers/libraries from the build environment. The package-level immutable FFmpeg edge is added in Goal 10.

## Tracked configuration

The executable owns `runtime.template.json`, `runtime.live.template.json`, `runtime.playback.template.json`, and `package.ktm.json`. Packaging renders `${PORT}` into ignored `dist/robot_driver/config/robot_driver/` without mutating tracked templates.
