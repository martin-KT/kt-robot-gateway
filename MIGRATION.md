# Migration note

The standalone package uses this reviewed rename map:

| Surface | Legacy identity | Standalone identity |
|---|---|---|
| Cargo crate and executable | `video_gateway_glob` | `robot_driver` |
| KTM package name and runtime id | `video_gateway_glob` | `robot_driver` |
| Package configuration directory | `config/gateway` | `config/robot_driver` |
| Recording environment key | `KT_GATEWAY_RECORDING_DIR` | `KT_ROBOT_DRIVER_RECORDING_DIR` |
| Default recording directory | `gateway-recordings` | `robot-driver-recordings` |
| Human-facing log/documentation prefix | `gateway` | `robot driver` |
| Node/dataflow manifest | `package.ktm.json` | `node.ktm.json` |
| KTM binary package manifest | Not present | `package.ktm.json` with one exact FFmpeg 1.0.5 edge |

Behavioral channel names and transport semantics are preserved. Goal 10 adds only the bounded hardware-safe self-test dispatch before normal runtime initialization and the canonical binary package contract; normal live/playback behavior is unchanged.
