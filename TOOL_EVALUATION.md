# Goal 9 functionality evaluation

All candidates were pinned and exercised against positive, negative, determinism, and compatibility fixtures before repository-specific verification was finalized.

| Candidate | Decision | Version / revision | License | Maintenance and security review | Fixture result and rationale |
|---|---|---|---|---|---|
| `git-filter-repo` | adopted | Debian `2.38.0-1` (`ae71fad1d03f`) | Expat | Maintained upstream by Newren and packaged by Debian; runs locally and rewrites only disposable fresh clones. | Two extractions produced identical filtered head `a1e3468b331c875f382930c78942905e283ef94e`; the current tree matched the frozen 10-file source; a nonexistent-path fixture produced no HEAD; ten commits and original author metadata were retained. |
| Cargo metadata | reused internal | Cargo `1.97.0` | Apache-2.0 OR MIT | Rust toolchain-native, locked, no added parser or execution of package code. | Baseline ran twice byte-identically; the unconverted filtered crate failed on missing path dependencies; final metadata has exactly the expected six local packages and no escaping paths. Its 143-package registry closure equals baseline minus two explained unused packages. |
| FlatBuffers compiler | reused upstream | official `flatc 24.12.23` release | Apache-2.0 | Matches the locked Rust FlatBuffers crate and frozen source build; the official static Linux archive is accepted only after SHA-256 `9e3b46402076388e61ceeb07344e95a71b2c67fa54b861eaaef905bbe9311b86` verification. | Positive generation/build passed; checksum mutation is rejected by `sha256sum`; repeated generation is deterministic under Cargo; distro `flatc 2.0.8` was rejected after producing 688 compile errors against the locked runtime. No compiler binary is tracked. |
| `cargo-machete` | adopted | `0.9.2` | MIT | Active upstream release, installed with `cargo install --locked`; operates locally after fetch. | Positive and repeated runs were clean and identical. An injected unused `regex` dependency failed as expected. Findings removed unused direct `base64` and vendored `lossyq` declarations and agreed with source search/Cargo metadata. |
| `cargo-deny` | adopted | `0.20.2` | MIT OR Apache-2.0 | Active Embark project, Rust 1.88 minimum satisfied, installed locked. Advisory database access is explicit; license/source checks operate from locked metadata. | Repeated JSON runs were byte-identical and clean. Removing MIT from a fixture policy failed. Policy rejects unknown registries/Git sources and wildcard path edges; the one WTFPL allowance is scoped to pinned `ffmpeg-sys-next@8.1.0`. |
| `cargo-nextest` | deferred | `0.9.140` | Apache-2.0 OR MIT | Active upstream release and Rust 1.91 minimum satisfied; installed locked for evaluation only. | Positive, intentional-failure, deterministic-list, and Cargo test-count fixtures all passed (12 tests). Three cached Cargo runs averaged 2.631 s; nextest averaged 3.167 s, 20.4% slower. The suite is small and diagnostics did not justify another CI dependency, so standard `cargo test` remains authoritative. |

## Custom remainder

No custom history rewriter, dependency resolver, test runner, advisory scanner, or license parser was written.

Two narrow repository checks remain custom because the adopted tools do not express the ticket-specific contract:

- `scripts/verify-source-provenance.py` uses Python standard-library JSON and SHA-256 to enforce the exact five-crate copied-source ledger and reviewed patches.
- `scripts/verify-repository.sh` composes Git, `find`, `file`, and Python's JSON parser to enforce rename, secret/path, generated-output, native-binary, and template gates.

Both are deterministic, local, read-only verification. Their negative fixtures alter disposable copies or temporary files, never the frozen source checkout.
