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

Behavioral channel names and transport semantics are preserved. Goal 10 adds the bounded hardware-safe self-test and final KTM dependency metadata; this extraction goal does not change runtime behavior.
