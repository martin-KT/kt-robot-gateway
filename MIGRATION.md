# Rust SDK process migration

Legacy implementation: `legacy/pre-rust-sdk-20261020` at d046c02f9afc8b5ecdab97dd6eb0685b8d520d3f.

Main uses the published Rust SDK `Process`, `Context::read_raw/write_raw`, `Runtime`, and `CloseHandle`, plus canonical kt-messages data bindings. No vendored kt_node, kt_transport, kt_codecs, kt_common or kt_robotics runtime. Native transport/codec ownership belongs to SDK/libkt.

## Preserved
- Multi-source video delta and metrics snapshot validation/ElementArray aggregation; payload bytes are unchanged.
- Proprioception raw-joint aggregation and live motor-command forwarding.
- Per-source connected/stale/disconnected status and cooperative shutdown.

## Features not translated (explicit omissions)
- Clock-sync identity, offset, RTT, skew, transport endpoint and original transport receive time. The SDK exposes payload, source ID and remote timestamp only; absent capabilities are not invented.
- Legacy clock-aligned recording/playback, recording catalog/deletion and their HTTP control endpoints. They remain on the legacy branch; equivalent fidelity requires SDK metadata support and a separately reviewed recording contract. `--mode playback` is rejected.
- The FFmpeg implementation/version-specific `--self-test` and direct encoder/transport dependencies. Native runtime codecs are SDK-owned; the process does not claim to qualify them independently.
- Legacy private workspace-relative build and packaging paths.

This is a deliberately reduced live process, not a drop-in replacement for archival recording workflows. Webcam acceptance does not exercise physical robot actuation.

## Route alignment
The video subscriber requests a two-sample SHM buffer, matching video-source-node.
The previous four-vs-two mismatch opened the runtime but did not deliver frames.

## Registry identity
The repository and package are now `kt-robot-gateway`. The native executable and default runtime node ID remain `robot_driver` to preserve existing deployments. Historical `robot-driver` and `robot-driver-gateway` releases are unchanged.

## Event-driven route contract

The checked-in runtime example uses the current event-driven transport schema.
The retired `pollIntervalMs` and `publishDuplicates` route keys are removed.
Route buffering/delivery and application scheduling remain distinct controls;
identical writes admitted by the runtime are distinct events, and idle values
are not periodically republished. No installed or live robot runtime is changed
by this source-example migration.
