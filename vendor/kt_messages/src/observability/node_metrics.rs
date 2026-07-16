use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::{FlatBufferBuilder, WIPOffset};

use crate::generated::node_metrics_generated::bow::data::{
    root_as_node_metrics_sample, BufferMetric, BufferMetricArgs, ChannelMetric, ChannelMetricArgs,
    ExecutionMetrics, ExecutionMetricsArgs, NodeMetricsSample, NodeMetricsSampleArgs,
    StageLatencyMetric, StageLatencyMetricArgs,
};

pub const DATATYPE: &str = "kt/observability/node_metrics";
pub const FILE_IDENTIFIER: &str = "NMET";

#[derive(Clone, Debug)]
pub struct ExecutionMetricsMeta<'a> {
    pub mode: &'a str,
    pub frequency_hz: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct ChannelMetricMeta<'a> {
    pub name: &'a str,
    pub direction: &'a str,
    pub datatype: &'a str,
    pub transport: &'a str,
    pub pipeline: &'a str,
    pub buffer_capacity: u64,
    pub buffer_treatment: &'a str,
}

#[derive(Clone, Debug)]
pub struct BufferMetricMeta<'a> {
    pub name: &'a str,
    pub channel: Option<&'a str>,
    pub direction: &'a str,
    pub stage: &'a str,
    pub capacity: u64,
    pub treatment: &'a str,
    pub depth: u64,
    pub accepted: u64,
    pub accepted_bytes: u64,
    pub consumed: u64,
    pub consumed_bytes: u64,
    pub dropped_total: u64,
    pub dropped_bytes_total: u64,
    pub dropped_old: u64,
    pub dropped_new: u64,
    pub dropped_stale: u64,
    pub replaced_latch: u64,
    pub dropped_bytes_old: u64,
    pub dropped_bytes_new: u64,
    pub dropped_bytes_stale: u64,
    pub replaced_latch_bytes: u64,
    pub latency_last_ms: f64,
    pub latency_average_ms: f64,
    pub latency_max_ms: f64,
    pub ingress_samples_per_second_5s: f64,
    pub ingress_mb_per_second_5s: f64,
    pub egress_samples_per_second_5s: f64,
    pub egress_mb_per_second_5s: f64,
}

#[derive(Clone, Debug)]
pub struct StageLatencyMetricMeta<'a> {
    pub stage: &'a str,
    pub channel: Option<&'a str>,
    pub count: u64,
    pub last_ms: f64,
    pub average_ms: f64,
    pub max_ms: f64,
}

#[derive(Clone, Debug)]
pub struct NodeMetricsSampleMeta<'a> {
    pub node_id: &'a str,
    pub uptime_ms: u64,
    pub captured_ns: u64,
    pub execution: ExecutionMetricsMeta<'a>,
    pub algorithm_steps: u64,
    pub outputs_set: u64,
    pub skipped_ticks_total: u64,
    pub skipped_ticks_per_second_5s: f64,
    pub channels: &'a [ChannelMetricMeta<'a>],
    pub buffers: &'a [BufferMetricMeta<'a>],
    pub stage_latencies: &'a [StageLatencyMetricMeta<'a>],
}

pub fn build(meta: &NodeMetricsSampleMeta<'_>) -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let node_id = builder.create_string(meta.node_id);
    let mode = builder.create_string(meta.execution.mode);
    let execution = ExecutionMetrics::create(
        &mut builder,
        &ExecutionMetricsArgs {
            mode: Some(mode),
            frequency_hz: meta.execution.frequency_hz.unwrap_or(-1.0),
        },
    );

    let channels = build_channels(&mut builder, meta.channels);
    let buffers = build_buffers(&mut builder, meta.buffers);
    let stage_latencies = build_stage_latencies(&mut builder, meta.stage_latencies);

    let sample = NodeMetricsSample::create(
        &mut builder,
        &NodeMetricsSampleArgs {
            node_id: Some(node_id),
            uptime_ms: meta.uptime_ms,
            captured_ns: meta.captured_ns,
            execution: Some(execution),
            algorithm_steps: meta.algorithm_steps,
            outputs_set: meta.outputs_set,
            skipped_ticks_total: meta.skipped_ticks_total,
            skipped_ticks_per_second_5s: meta.skipped_ticks_per_second_5s,
            channels: Some(channels),
            buffers: Some(buffers),
            stage_latencies: Some(stage_latencies),
        },
    );
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

fn build_channels<'bldr>(
    builder: &mut FlatBufferBuilder<'bldr>,
    channels: &[ChannelMetricMeta<'_>],
) -> WIPOffset<flatbuffers::Vector<'bldr, flatbuffers::ForwardsUOffset<ChannelMetric<'bldr>>>> {
    let offsets = channels
        .iter()
        .map(|item| {
            let name = builder.create_string(item.name);
            let direction = builder.create_string(item.direction);
            let datatype = builder.create_string(item.datatype);
            let transport = builder.create_string(item.transport);
            let pipeline = builder.create_string(item.pipeline);
            let buffer_treatment = builder.create_string(item.buffer_treatment);
            ChannelMetric::create(
                builder,
                &ChannelMetricArgs {
                    name: Some(name),
                    direction: Some(direction),
                    datatype: Some(datatype),
                    transport: Some(transport),
                    pipeline: Some(pipeline),
                    buffer_capacity: item.buffer_capacity,
                    buffer_treatment: Some(buffer_treatment),
                },
            )
        })
        .collect::<Vec<_>>();
    builder.create_vector(&offsets)
}

fn build_buffers<'bldr>(
    builder: &mut FlatBufferBuilder<'bldr>,
    buffers: &[BufferMetricMeta<'_>],
) -> WIPOffset<flatbuffers::Vector<'bldr, flatbuffers::ForwardsUOffset<BufferMetric<'bldr>>>> {
    let offsets = buffers
        .iter()
        .map(|item| {
            let name = builder.create_string(item.name);
            let channel = builder.create_string(item.channel.unwrap_or(""));
            let direction = builder.create_string(item.direction);
            let stage = builder.create_string(item.stage);
            let treatment = builder.create_string(item.treatment);
            BufferMetric::create(
                builder,
                &BufferMetricArgs {
                    name: Some(name),
                    channel: Some(channel),
                    direction: Some(direction),
                    stage: Some(stage),
                    capacity: item.capacity,
                    treatment: Some(treatment),
                    depth: item.depth,
                    accepted: item.accepted,
                    accepted_bytes: item.accepted_bytes,
                    consumed: item.consumed,
                    consumed_bytes: item.consumed_bytes,
                    dropped_total: item.dropped_total,
                    dropped_bytes_total: item.dropped_bytes_total,
                    dropped_old: item.dropped_old,
                    dropped_new: item.dropped_new,
                    dropped_stale: item.dropped_stale,
                    replaced_latch: item.replaced_latch,
                    dropped_bytes_old: item.dropped_bytes_old,
                    dropped_bytes_new: item.dropped_bytes_new,
                    dropped_bytes_stale: item.dropped_bytes_stale,
                    replaced_latch_bytes: item.replaced_latch_bytes,
                    latency_last_ms: item.latency_last_ms,
                    latency_average_ms: item.latency_average_ms,
                    latency_max_ms: item.latency_max_ms,
                    ingress_samples_per_second_5s: item.ingress_samples_per_second_5s,
                    ingress_mb_per_second_5s: item.ingress_mb_per_second_5s,
                    egress_samples_per_second_5s: item.egress_samples_per_second_5s,
                    egress_mb_per_second_5s: item.egress_mb_per_second_5s,
                },
            )
        })
        .collect::<Vec<_>>();
    builder.create_vector(&offsets)
}

fn build_stage_latencies<'bldr>(
    builder: &mut FlatBufferBuilder<'bldr>,
    stages: &[StageLatencyMetricMeta<'_>],
) -> WIPOffset<flatbuffers::Vector<'bldr, flatbuffers::ForwardsUOffset<StageLatencyMetric<'bldr>>>>
{
    let offsets = stages
        .iter()
        .map(|item| {
            let stage = builder.create_string(item.stage);
            let channel = builder.create_string(item.channel.unwrap_or(""));
            StageLatencyMetric::create(
                builder,
                &StageLatencyMetricArgs {
                    stage: Some(stage),
                    channel: Some(channel),
                    count: item.count,
                    last_ms: item.last_ms,
                    average_ms: item.average_ms,
                    max_ms: item.max_ms,
                },
            )
        })
        .collect::<Vec<_>>();
    builder.create_vector(&offsets)
}

pub fn read(bytes: &[u8]) -> Result<NodeMetricsSample<'_>> {
    root_as_node_metrics_sample(bytes).context("invalid NodeMetricsSample flatbuffer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_metrics_round_trips() {
        let channels = [ChannelMetricMeta {
            name: "video",
            direction: "input",
            datatype: "[]kt/vision/image_sample",
            transport: "kt_lan",
            pipeline: "codec:ffmpeg.image_sample",
            buffer_capacity: 2,
            buffer_treatment: "drop_old",
        }];
        let bytes = build(&NodeMetricsSampleMeta {
            node_id: "kt_teleop_wry",
            uptime_ms: 123,
            captured_ns: 456,
            execution: ExecutionMetricsMeta {
                mode: "event_driven",
                frequency_hz: None,
            },
            algorithm_steps: 7,
            outputs_set: 8,
            skipped_ticks_total: 9,
            skipped_ticks_per_second_5s: 1.5,
            channels: &channels,
            buffers: &[],
            stage_latencies: &[],
        });
        let sample = read(&bytes).unwrap();
        assert_eq!(sample.node_id(), Some("kt_teleop_wry"));
        assert_eq!(sample.algorithm_steps(), 7);
        assert_eq!(sample.channels().unwrap().len(), 1);
    }
}
