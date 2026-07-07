# video_gateway_glob

Transport-neutral multi-source video gateway.

It reads the declared logical `vision` input channel through transport glob capture, validates H.264/vision samples, and publishes aggregated video/status outputs for Teleop or other consumers.

## Inputs/outputs

- input channel: `vision` as `[]kt/vision/image_sample`
- input channel: `metrics_in` as `[]kt/observability/node_metrics`
- output channel: `video` as `kt/common/element_array`
- output channel: `status` as JSON blob/status records

## Build/check

```bash
cargo check --manifest-path packages/video_gateway_glob/Cargo.toml
```

## Packaging

```bash
packages/video_gateway_glob/scripts/package.sh
```

The package output contains:

```text
bin/video_gateway_glob
lib/
config/gateway/package.ktm.json
config/gateway/runtime.json
logs/
run/
```

Set `KT_GATEWAY_PORT=<port>` during packaging to render a non-default HTTP port. Default: `47888`.

The robot stack deployment package expects this standardized package-root layout under:

```text
/home/robot/KinematicTrees/packages/video_gateway_glob
```
