# Source provenance

## Primary extraction

`robot_driver` preserves the approved path history from:

- repository: `KinematicTrees/kt_robotics`;
- frozen revision: `5825c1b2e7bc052e60a60964eaf54f2937a8be18`;
- approved source path: `packages/video_gateway_glob`;
- latest source-changing commit: `897bf0fcd83e02b0f55e90501aece77b15494cef`;
- frozen source subtree: `910fa49bdaa0165f6ed4abc0a64cecd19e95ec70`;
- deterministic filtered head before rename: `a1e3468b331c875f382930c78942905e283ef94e`.

Extraction used `git-filter-repo --path packages/video_gateway_glob --path-rename packages/video_gateway_glob/:` against a fresh single-branch clone. It retained ten path-touching commits and the original author metadata. The original `kt_robotics` checkout was not rewritten.

## Exact shared-crate closure

Cargo metadata identified five local crates in the executable's transitive closure. Their source is vendored—without nested Git metadata—because private cross-repository Git dependencies would make a fresh clone depend on undeclared credentials, while copying the whole robotics repository would violate the extraction boundary.

| Destination | Source repository | Exact revision |
|---|---|---|
| `vendor/kt_common` | `KinematicTrees/kt_common` | `f2ba1a3bbc6c7d7c49f045d757d4776c6b3c58a5` |
| `vendor/kt_messages` | `KinematicTrees/kt_messages` | `6aeb36ca32a663658160e8a2be034e9cce1c69e9` |
| `vendor/kt_node` | `KinematicTrees/kt_node` | `59479f2ae7b17b690e6f17246912f06abefa871e` |
| `vendor/kt_transport` | `KinematicTrees/kt_transport` | `1cd76d50dfce7c1e3d486ecfceb214dd2e1f8b5c` |
| `vendor/kt_codecs` | `KinematicTrees/kt_codecs` | `15cbdcce44a0fb003e1a7124c14f4ebaadf206e3` |

`provenance/source-copy-manifest.json` records SHA-256 for the ten primary source files and all 95 vendored-crate files. No robot-control package outside this Cargo-resolved closure was copied.

The standalone dependency audit removed two declarations with no source references: direct `base64` from the extracted crate and `lossyq` from `vendor/kt_node`. Every retained local path edge now includes exact `=0.1.0` version matching. Rust 1.97 clippy also required three behavior-neutral cleanups in `vendor/kt_transport/src/kt_lan.rs`: an explicit allowance for the existing eight-argument internal handler, a test-only tuple alias, and an idiomatic boolean assertion. The manifest records original and current SHA-256 for every reviewed vendored-file patch.

## Goal 10 source-owned extension

Goal 10 adds the bounded `--self-test` branch, package validation tools, and canonical schema-v3 KTM package metadata. These are source-owned extensions after extraction, not representations of additional `kt_robotics` source.

The original extracted node/dataflow manifest moved byte-for-byte from `package.ktm.json` to `node.ktm.json`; the provenance ledger records its original source path. Root `package.ktm.json` now owns the standalone binary package contract. For each modified primary source file, the ledger retains the Goal 9 SHA-256 as `goal9Sha256` and records the current reviewed hash. The frozen origin revision and subtree are unchanged.

## Attribution and license

The filtered history retains its original author and commit messages. The source workspace declares MIT licensing and Kinematic Trees Team authorship; the repository includes the MIT license text. Third-party Cargo dependency licensing and source policy are checked by pinned `cargo-deny` tooling.
