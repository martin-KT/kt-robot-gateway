# Goal 10 functionality evaluation

Evaluation preceded Goal 10 implementation. Every candidate was exercised against positive, negative, determinism, and compatibility fixtures where applicable.

| Candidate | Decision | Exact version / revision | License | Maintenance and security review | Fixture result and rationale |
|---|---|---|---|---|---|
| Existing `ffmpeg-sys-next` binding | reused internal dependency | `8.1.0`, already locked transitively by `kt_codecs` | WTFPL (existing narrow `cargo-deny` allowance) | Maintained Rust FFmpeg FFI already used by the frozen codec path; no new registry package or loader mechanism. | A disposable exact-lock fixture called `avcodec_version`, `avutil_version`, `swscale_version`, and `avcodec_configuration` against the reviewed FFmpeg package graph. Two runs were identical; removing the composed library path failed at the dynamic loader before `main`; configuration feature assertions passed. |
| Manual `dlopen`/`dlsym` or `libloading` | rejected | not added | N/A | A second dynamic-loading path would duplicate typed bindings and weaken compile/link-time evidence. | Existing typed FFI covers all required version/configuration interrogation and produces direct ELF imports, so a manual loader has no compatibility or safety advantage. |
| Cargo test runner | reused internal/toolchain-native | Cargo `1.97.0` | Apache-2.0 OR MIT | Compatibility baseline for the pinned Rust toolchain. | The expanded 18-test suite passed under both runners with identical discovered counts; intentional failures remain ordinary nonzero Cargo test results. The direct binding disables default component features and enables only `avcodec` and `swscale` (`avutil` is unconditional), so a build host does not need unrelated `libavformat` development metadata. |
| `cargo-nextest` | deferred | `0.9.140` (`a9fef2964`) | Apache-2.0 OR MIT | Active upstream release; installed locked. | Goal 9 deterministic-list and intentional-failure fixtures passed. On the expanded 18-test Goal 10 suite, three cached Cargo runs averaged 2.906 seconds and nextest averaged 3.351 seconds, so nextest remained 15.3% slower. Standard Cargo remains authoritative. |
| Go `debug/elf` | adopted | Go `1.24.6` | BSD-3-Clause | Standard library, pinned workspace toolchain, nonexecuting ELF parser with dynamic-version support. | A disposable executable fixture parsed the Goal 9 release twice byte-identically, rejected a text file, and produced the same sorted `DT_NEEDED` set as GNU `readelf`. The Goal 8 library-only inspector requires a SONAME, so a narrow executable inspector is necessary. |
| GNU `readelf` | adopted as independent oracle | binutils `2.40` | GPL-3.0-or-later | Mature distro tool; used only for acceptance evidence, not artifact mutation. | Direct dependencies agreed exactly with Go `debug/elf`; GNU version output independently established the maximum required glibc version. |
| `strace` | adopted for bounded side-effect evidence | `6.1` | LGPL-2.1-or-later | Mature distro tool; trace is local, bounded by `timeout`, and sanitized before durable evidence. | The exact staged self-test completed under `timeout 30s`; its trace contained no network, device-open, file-mutation, process/thread creation, or credential/config reads. A local socket-creation negative fixture was detected, and repeated self-test output was byte-identical. |
| KTM package schema and CLI | reused internal | `kt_package@67021bc25b7537728348f9a767c2ab75b5c11687`; `kt_cli@63d2cec60895dba1109312f4db34c0411c85966a` | repository MIT | Goal 2 canonical typed graph contract and Goal 4 pack/preflight implementation; clean worktrees and exact revisions. | The canonical robot-driver example supplied the one exact FFmpeg edge, relative bin export, and native environment. Positive validation/pack, four malformed-edge/path/recipe negatives, byte-identical archive/manifest/sidecars, and isolated private publish preflight passed. |
| Syft SPDX | adopted/reused from Goal 8 | `1.46.0` (`b15c5db`) | Apache-2.0 | Official checksum-verified workspace tool; scans staged payload without execution. | The staged payload scan produced valid normalized SPDX 2.3; a missing-source-package negative failed normalization; two normalized scans were byte-identical and compatible with the packed archive. KTM's placeholder SBOM is replaced before preflight. |

## Custom remainder

No custom dynamic loader, test runner, package graph parser, archive writer, syscall tracer, or general ELF parser is introduced.

Two narrow repository components remain necessary:

- the Rust self-test converts existing typed FFmpeg FFI results into a fixed contract and exits before any normal runtime initialization;
- a small Go command over `debug/elf` emits the executable-specific linkage/ABI report needed by package verification, because the reused Goal 8 inspector intentionally rejects ELF files without a SONAME.

Repository scripts compose the adopted tools and enforce the ticket-specific exact values. They do not replace those tools.
