# Bounded robot_driver self-test design

## Decision

The existing CLI has no suitable bounded mode. Every accepted invocation currently calls `kt_node::setup` and enters the asynchronous node runtime. `--help` and `--version` are not implemented, and merely parsing arguments does not prove FFmpeg loading.

Goal 10 therefore adds one narrowly scoped mode:

```text
robot_driver --self-test [--json]
```

Expected result is exit code 0 within 30 seconds when the exact FFmpeg 4.4.4 package graph is composed. Any version, configuration, loader, or argument mismatch exits nonzero.

## Allowed behavior

The self-test may only:

1. read its process arguments and already-composed dynamic libraries;
2. call the existing `ffmpeg-sys-next` functions for libavcodec, libavutil, and libswscale version/configuration interrogation;
3. validate the reviewed FFmpeg major/minor/micro versions and required build features;
4. write one deterministic status record to standard output and exit.

The report emits version numbers and reviewed feature names, not FFmpeg's raw configuration string or build paths.

## Prohibited behavior

The self-test must not:

- initialize tracing or a Tokio runtime;
- call `kt_node::setup` or start node scheduling;
- initialize KTM shared-memory, LAN, HTTP, metrics, signal, or time-sync transports;
- create a `Gateway`, recorder, playback session, or runtime configuration;
- enumerate, open, ioctl, read, or write camera/robot/device nodes;
- read credentials or runtime configuration;
- bind/listen on a socket or attempt local/remote network connection;
- create files or directories;
- spawn children or enter an indefinite loop.

Self-test dispatch occurs before all normal-runtime initialization. Unit tests inject both branches and prove that the self-test branch never invokes the gateway-start closure. A bounded `strace` acceptance run independently checks syscall behavior.

## Package contract

The Linux x64 package exports only relative `bin`, executes `bin/robot_driver --self-test --json`, and declares one exact direct KTM runtime dependency: `kinematic-trees/ffmpeg-4-4-4@1.0.5`. zlib, x264, and libvpx remain transitive FFmpeg dependencies and must not be repeated.

The executable's direct glibc floor and FFmpeg SONAMEs are derived from the staged ELF with Go `debug/elf` and independently checked with GNU `readelf`. The package must remain private and install must not execute the self-test implicitly.
