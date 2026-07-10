# video_gateway_glob

Transport-neutral multi-source video gateway.

It reads the declared logical `vision` input channel through transport glob capture, validates H.264/vision samples, and publishes aggregated video/status outputs for Teleop or other consumers.

## Inputs/outputs

- input channel: `vision` as `[]kt/vision/image_sample`
- input channel: `metrics_in` as `[]kt/observability/node_metrics`
- input channel: `proprioception_in` as `[]kt/proprioception/proprioception_sample`
- input channel: `locomotion` as `kt/motor/motor_sample`
- HTTP input channel: `recording_start` JSON on `POST /recording/start`
- HTTP input channel: `recording_stop` JSON on `POST /recording/stop`
- HTTP input channel: `recording_delete` JSON on `POST /recording/delete`
- HTTP input channel: `playback_run` JSON on `POST /playback/run`
- HTTP input channel: `playback_stop` JSON on `POST /playback/stop`
- output channel: `video` as `kt/common/element_array`
- output channel: `status` as JSON blob/status records
- HTTP output channel: `recording_status` JSON on `GET /recording`
- HTTP output channel: `recordings` JSON on `GET /recordings`
- HTTP output channel: `playback_status` JSON on `GET /playback`

## Build/check

```bash
cargo check --manifest-path packages/video_gateway_glob/Cargo.toml
```

## Gateway modes

Run in explicit live mode, which is the default:

```bash
./bin/video_gateway_glob --runtime config/gateway/runtime.live.json --mode live
```

Run in hard-separated playback mode:

```bash
./bin/video_gateway_glob --runtime config/gateway/runtime.playback.json --mode playback
```

`KT_GATEWAY_MODE=live|playback` is also accepted; CLI `--mode` wins. Live mode consumes live
robot inputs and may record. Playback mode uses a runtime without live `kt_shm` subscriptions or the
LAN locomotion input route; it selects recordings by HTTP API and rejects recording starts.

## Gateway recording

Recording is disabled by default and is controlled at runtime over the gateway HTTP transport. It
does not change gateway aggregation semantics: raw validated input samples are recorded before
`video`, `metrics`, `proprioception`, or locomotion fanout outputs are rebuilt.

The default recording root is configured with:

```bash
KT_GATEWAY_RECORDING_DIR=/path/to/recording-dir \
./bin/video_gateway_glob --runtime config/gateway/runtime.json
```

If `KT_GATEWAY_RECORDING_DIR` is omitted, the root is `gateway-recordings` relative to the process
working directory. Starting a recording without an explicit `output_dir` creates a subdirectory like
`recording-<start_unix_ns>` or `recording-<start_unix_ns>-<label>` under that root.

Start a recording with an operator-provided label. This is allowed in live mode only:

```bash
curl -X POST http://127.0.0.1:47888/recording/start \
  -H 'content-type: application/json' \
  -d '{"label":"neuracore-test"}'
```

Stop manually:

```bash
curl -X POST http://127.0.0.1:47888/recording/stop
```

Check status:

```bash
curl http://127.0.0.1:47888/recording
```

The status JSON reports whether recording is enabled, the active `output_dir`, `metadata_path`,
`payload_path`, start/auto-stop times, default root, last completed directory, and any last error.

List completed recordings:

```bash
curl http://127.0.0.1:47888/recordings
```

Delete a completed recording by id:

```bash
curl -X POST http://127.0.0.1:47888/recording/delete \
  -H 'content-type: application/json' \
  -d '{"id":"recording-1780000000000000000-neuracore-test"}'
```

Deletion is restricted to recording ids under the configured recording root and refuses the active
recording or active playback recording.

Playback API control surface:

```bash
curl -X POST http://127.0.0.1:47888/playback/run \
  -H 'content-type: application/json' \
  -d '{"id":"recording-1780000000000000000-neuracore-test","speed":1.0,"loop_playback":false,"timing":"realtime","start_offset_seconds":0.0,"channels":["vision","proprioception_in","metrics_in"]}'

curl -X POST http://127.0.0.1:47888/playback/stop

curl http://127.0.0.1:47888/playback
```

The playback API is allowed in playback mode only. It selects/stops a recording by id and stores
playback settings (`speed`, `loop_playback`, `timing`, offsets, and observation channels). Frame
replay/output publishing is implemented separately from this API surface.

Recorder output is append-only and inspectable:

- `payloads.bin` — concatenated raw sample payload bytes.
- `metadata.jsonl` — one JSON object per recorded sample.

Each metadata row includes:

- monotonic `record_id`
- `channel`, `source_id`, and `datatype`
- `payload_path`, `payload_offset`, and `payload_len`
- `source_timestamp_ns` when extractable from the payload
- `aligned_timestamp_ns` when source timestamp and transport sync offset are both present
- `received_unix_ns`
- optional `source_clock_identity`, `source_to_local_offset_ns`, `rtt_ns`, and `skew_ppm`

Timestamp extraction currently supports:

- `kt/vision/image_sample` → `captured_unix_ns`
- `kt/proprioception/proprioception_sample` → `emitted_unix_ns`
- `kt/motor/motor_sample` → `emitted_unix_ns`
- metrics/unknown datatypes → recorded without a source timestamp

Safety notes:

- Recording is local file I/O only; it does not command robot hardware.
- Do not enable on a live robot deployment without explicit operator approval and enough disk space.
- Bad known payloads still fail validation/decoding; the recorder does not mask gateway validation errors.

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
config/gateway/runtime.live.json
config/gateway/runtime.playback.json
logs/
run/
```

Set `KT_GATEWAY_PORT=<port>` during packaging to render a non-default HTTP port. Default: `47888`.

The robot stack deployment package expects this standardized package-root layout under:

```text
/home/robot/KinematicTrees/packages/video_gateway_glob
```
