# robot-driver-gateway

A standalone Rust SDK process that aggregates robot I/O and forwards commands. Package identity is `martin-kt/robot-driver-gateway`. It uses public `kt-rust-sdk` APIs and canonical `kt-messages` types. Transport (SHM, LAN, HTTP, or another SDK provider) is chosen by the runtime document, not by this process.

The route table is generated from [`scripts/gateway_routes.json`](scripts/gateway_routes.json) into [`src/generated_routes.rs`](src/generated_routes.rs) by [`scripts/generate_gateway_routes.py`](scripts/generate_gateway_routes.py). Confirm the generated files and `package.ktm.json` dataflow with [`scripts/check-generated-routes.py`](scripts/check-generated-routes.py).

## Ports

Every data port is named `*_in` or `*_out`. All ports are optional: a declared port that the runtime leaves unrouted is skipped. Payload, shape, permission, and lifecycle errors still fail the step.

A leading `[]` is a multi-source collection. libkt owns collection framing on those channels.

### Inputs

| Port | Datatype | Class | File id |
| --- | --- | --- | --- |
| `vision_in` | `[]kt/vision/image_sample` | stream | `VSM1` |
| `metrics_in` | `[]kt/observability/node_metrics` | collect | `NMET` |
| `proprioception_in` | `[]kt/proprioception/proprioception_sample` | merge | `PROP` |
| `locomotion_in` | `kt/motor/motor_sample` | command | `MOTR` |
| `exteroception_in` | `[]kt/exteroception/exteroception_sample` | stream | `EXTR` |
| `interoception_in` | `[]kt/interoception/interoception_sample` | snapshot | `INTR` |
| `state_estimate_in` | `[]kt/state/robot_state_estimate` | snapshot | `RSTE` |
| `transform_tree_in` | `[]kt/state/transform_tree_sample` | snapshot | `TTRE` |
| `audio_in` | `[]kt/audition/audio_sample` | stream | `ASM1` |
| `aux_command_in` | `kt/command/command` | snapshot | `CMND` |
| `tactile_in` | `[]kt/tactile/tactile_sample` | stream | `TACT` |

### Outputs

| Port | Datatype | Driven by |
| --- | --- | --- |
| `vision_out` | `[]kt/vision/image_sample` | `vision_in` |
| `metrics_out` | `kt/common/element_array` | `metrics_in` |
| `proprioception_out` | `kt/proprioception/proprioception_sample` | `proprioception_in` |
| `locomotion_out` | `kt/motor/motor_sample` | `locomotion_in` |
| `exteroception_out` | `[]kt/exteroception/exteroception_sample` | `exteroception_in` |
| `interoception_out` | `[]kt/interoception/interoception_sample` | `interoception_in` |
| `state_estimate_out` | `[]kt/state/robot_state_estimate` | `state_estimate_in` |
| `transform_tree_out` | `[]kt/state/transform_tree_sample` | `transform_tree_in` |
| `audio_out` | `[]kt/audition/audio_sample` | `audio_in` |
| `aux_command_out` | `kt/command/command` | `aux_command_in` |
| `tactile_out` | `[]kt/tactile/tactile_sample` | `tactile_in` |
| `status` | `kt/common/blob_sample` | internal liveness |

`vision_out` and the other `[]T` outputs declare the logical collection type. On the wire they remain canonical `ElementArray` (`ELAR`) with the inner sample datatype. `metrics_out` is process-built `ElementArray` of `kt/observability/node_metrics`.

### Relay map

```text
vision_in           → vision_out
metrics_in          → metrics_out
proprioception_in   → proprioception_out
locomotion_in       → locomotion_out
exteroception_in    → exteroception_out
interoception_in    → interoception_out
state_estimate_in   → state_estimate_out
transform_tree_in   → transform_tree_out
audio_in            → audio_out
aux_command_in      → aux_command_out
tactile_in          → tactile_out
(none)              → status
```

## Delivery classes

| Class | Behaviour |
| --- | --- |
| **stream** | Forwards every accepted sample from this step, in arrival order. Cached samples are not replayed. Multi-source outputs keep the SDK source id. |
| **snapshot** | Keeps the latest sample per source (or one latest for a single-source port). Publishes when a value changes. |
| **collect** | Keeps the latest `node_metrics` per source and rebuilds one `ElementArray` when a member changes. |
| **merge** | Keeps the latest proprioception sample per source and concatenates `parts`, `effectors`, `objects`, `raw_joints`, and `arm_safety`. `workspace_byte_array` uses the last non-empty value. |
| **command** | `locomotion_in` → `locomotion_out` only. Applies `MotorSample` safety, then forwards the accepted bytes. |

`aux_command_*` is a snapshot of `kt/command/command` (`command` string and `timestamp`). Locomotion safety applies only to `MotorSample` on `locomotion_in`.

Validation levels are `none`, `identifier`, `shallow`, and `full`. Built-in routes use `full` except `state_estimate_*` and `transform_tree_*`, which check the FlatBuffers file identifier.

Malformed stream, collect, merge, or snapshot input fails the SDK callback and is not forwarded. Malformed or policy-rejected locomotion commands are counted and skipped.

## Scheduling and status

The process is fixed-rate. The example [`runtime.json`](runtime.json) runs at 50 Hz. Each step drains every routed input with `ReadMode::AllAvailable`, applies the delivery class, then publishes.

`status` is a `BlobSample` whose `text` is a JSON array of per-lane, per-source liveness records (`lane`, `stream_id`, `label`, `status`, `last_ok_ms_ago`, `last_error`) plus a `gateway_stats` counter record. Heartbeat default is 1000 ms (`KT_STATUS_HEARTBEAT_MS`). Liveness uses `KT_STALE_AFTER_MS` (1200) and `KT_DISCONNECTED_AFTER_MS` (3000).

Collect, merge, snapshot, and status write when dirty, or on the status heartbeat.

## Configuration

Optional instance config lives in `package.ktm.json` / the runtime `config` object.

- `config.routes` may override `validate`, `outputs`, `max_rate_hz`, and `freshness_ms` on catalog inputs. The delivery class for an input stays fixed.
- `config.command` sets locomotion policy: `stale_timeout_ms` (default 250), optional `max_linear_m_s` and `max_angular_rad_s`, and optional `session_id`. After a live command, a stale timeout emits one explicit zero `MotorSample`. Velocity clamps are off unless set.

## Runtime

Pass `--package PATH --runtime PATH`, or set `KT_RUNTIME`. `--mode live` is accepted.

The bundled `runtime.json` is one SHM + LAN + HTTP example. A runtime may bind a process port to a different wire channel name. Unrouted declared ports stay unused. The process handles SIGINT/SIGTERM through the SDK `CloseHandle`.

## Build and test

KTM selects the published Rust SDK, Messages, and libkt graph. This package pins `kt-rust-sdk@0.1.0+build.47717`, `kt-messages@0.1.0+build.44717`, and `libkt@0.1.4+build.47697` so the SDK and libkt builds agree. [`scripts/cargo.py`](scripts/cargo.py) builds or tests from those crate artifacts. Staging stays outside the source tree.

```sh
ktm project build
ktm project test
```

Supported targets are Linux x64 (`linux_20`) and Linux ARM64 (`linux_arm64`). See [PLATFORMS.md](PLATFORMS.md). The native executable name remains `robot_driver`.

## Scope

Recording, playback, and the legacy private runtime are out of scope. See [MIGRATION.md](MIGRATION.md). `--mode playback` is rejected.
