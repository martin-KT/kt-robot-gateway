use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kt_common::{ChannelDirection, ChannelName};
use kt_messages::datatypes;
use serde::Serialize;

use crate::{
    buffer::{BufferOptions, BufferStatsHandle, BufferTreatment},
    config::{ChannelPipeline, ResolvedNodeConfig},
};

use super::AlgorithmExecution;

#[derive(Clone, Debug, Default)]
pub struct NodeStatus {
    pub closing: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct NodeMetrics {
    pub algorithm_steps: u64,
    pub outputs_set: u64,
    pub skipped_ticks_total: u64,
    pub skipped_ticks_per_second_5s: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct NodeMetricsSnapshot {
    pub datatype: &'static str,
    pub node_id: String,
    pub uptime_ms: u64,
    pub observability_addr: Option<String>,
    pub execution: ExecutionMetricsSnapshot,
    pub metrics: NodeMetrics,
    pub channels: Vec<ChannelMetricsSnapshot>,
    pub buffers: Vec<BufferMetricsSnapshot>,
    pub stage_latencies: Vec<StageLatencySnapshot>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExecutionMetricsSnapshot {
    pub mode: String,
    pub frequency_hz: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChannelMetricsSnapshot {
    pub name: String,
    pub direction: String,
    pub datatype: String,
    pub transport: String,
    pub pipeline: String,
    pub buffer_capacity: usize,
    pub buffer_treatment: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct BufferMetricsSnapshot {
    pub name: String,
    pub channel: Option<String>,
    pub direction: String,
    pub stage: String,
    pub capacity: usize,
    pub treatment: String,
    pub depth: usize,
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
struct RegisteredBufferMetrics {
    name: String,
    channel: Option<String>,
    direction: String,
    stage: String,
    capacity: usize,
    treatment: String,
    stats: BufferStatsHandle,
}

#[derive(Clone, Debug, Serialize)]
pub struct StageLatencySnapshot {
    pub stage: String,
    pub channel: Option<String>,
    pub count: u64,
    pub last_ms: f64,
    pub average_ms: f64,
    pub max_ms: f64,
}

#[derive(Clone, Debug)]
struct StageLatencyAccumulator {
    stage: String,
    channel: Option<String>,
    count: u64,
    total: Duration,
    last: Duration,
    max: Duration,
}

#[derive(Debug)]
struct MetricsRegistryInner {
    node_id: String,
    started_at: Instant,
    observability_addr: Option<String>,
    execution: ExecutionMetricsSnapshot,
    metrics: NodeMetrics,
    skipped_tick_window: SkippedTickWindow,
    channels: Vec<ChannelMetricsSnapshot>,
    buffers: Vec<RegisteredBufferMetrics>,
    stage_latencies: HashMap<(String, Option<String>), StageLatencyAccumulator>,
}

#[derive(Clone, Debug)]
pub struct MetricsRegistry {
    inner: Arc<Mutex<MetricsRegistryInner>>,
}

impl MetricsRegistry {
    pub(super) fn new(config: &ResolvedNodeConfig, execution: &AlgorithmExecution) -> Self {
        let mut channels: Vec<_> = config
            .channels
            .iter()
            .map(|(name, port)| ChannelMetricsSnapshot {
                name: name.to_string(),
                direction: match port.direction {
                    ChannelDirection::Input => "input".to_string(),
                    ChannelDirection::Output => "output".to_string(),
                },
                datatype: port.datatype.clone(),
                transport: port.transport.as_str().to_string(),
                pipeline: match &port.pipeline {
                    ChannelPipeline::Direct => "direct".to_string(),
                    ChannelPipeline::Codec { codec_id } => format!("codec:{codec_id}"),
                },
                buffer_capacity: port.buffer.capacity,
                buffer_treatment: port.buffer.treatment.as_str().to_string(),
            })
            .collect();
        channels.push(ChannelMetricsSnapshot {
            name: "__kt_metrics".to_string(),
            direction: "output".to_string(),
            datatype: datatypes::NODE_METRICS.to_string(),
            transport: "http".to_string(),
            pipeline: "direct".to_string(),
            buffer_capacity: 1,
            buffer_treatment: "latch".to_string(),
        });

        Self {
            inner: Arc::new(Mutex::new(MetricsRegistryInner {
                node_id: config.id.clone(),
                started_at: Instant::now(),
                observability_addr: None,
                execution: execution.metrics_snapshot(),
                metrics: NodeMetrics::default(),
                skipped_tick_window: SkippedTickWindow::default(),
                channels,
                buffers: Vec::new(),
                stage_latencies: HashMap::new(),
            })),
        }
    }

    #[cfg(test)]
    pub(super) fn for_tests() -> Self {
        Self {
            inner: Arc::new(Mutex::new(MetricsRegistryInner {
                node_id: "test-node".to_string(),
                started_at: Instant::now(),
                observability_addr: None,
                execution: ExecutionMetricsSnapshot {
                    mode: "event_driven".to_string(),
                    frequency_hz: None,
                },
                metrics: NodeMetrics::default(),
                skipped_tick_window: SkippedTickWindow::default(),
                channels: Vec::new(),
                buffers: Vec::new(),
                stage_latencies: HashMap::new(),
            })),
        }
    }

    pub(super) fn set_observability_addr(&self, addr: SocketAddr) {
        self.inner
            .lock()
            .expect("metrics registry mutex poisoned")
            .observability_addr = Some(addr.to_string());
    }

    pub(super) fn node_id(&self) -> String {
        self.inner
            .lock()
            .expect("metrics registry mutex poisoned")
            .node_id
            .clone()
    }

    pub(super) fn record_step(&self) {
        let mut inner = self.inner.lock().expect("metrics registry mutex poisoned");
        inner.metrics.algorithm_steps = inner.metrics.algorithm_steps.saturating_add(1);
        let mut metrics = std::mem::take(&mut inner.metrics);
        inner.skipped_tick_window.refresh(&mut metrics);
        inner.metrics = metrics;
    }

    pub(super) fn record_output_set(&self) {
        self.inner
            .lock()
            .expect("metrics registry mutex poisoned")
            .metrics
            .outputs_set += 1;
    }

    pub(super) fn record_skipped_ticks(&self, count: u64) {
        let mut inner = self.inner.lock().expect("metrics registry mutex poisoned");
        let mut metrics = std::mem::take(&mut inner.metrics);
        inner.skipped_tick_window.record(&mut metrics, count);
        inner.metrics = metrics;
    }

    pub(super) fn record_stage_latency(
        &self,
        stage: &'static str,
        port: Option<&ChannelName>,
        elapsed: Duration,
    ) {
        let key = (stage.to_string(), port.map(ToString::to_string));
        let mut inner = self.inner.lock().expect("metrics registry mutex poisoned");
        let entry =
            inner
                .stage_latencies
                .entry(key.clone())
                .or_insert_with(|| StageLatencyAccumulator {
                    stage: key.0.clone(),
                    channel: key.1.clone(),
                    count: 0,
                    total: Duration::ZERO,
                    last: Duration::ZERO,
                    max: Duration::ZERO,
                });
        entry.count = entry.count.saturating_add(1);
        entry.total += elapsed;
        entry.last = elapsed;
        entry.max = entry.max.max(elapsed);
    }

    pub(super) fn register_buffer(
        &self,
        name: impl Into<String>,
        port: Option<&ChannelName>,
        direction: &'static str,
        stage: &'static str,
        options: BufferOptions,
        stats: BufferStatsHandle,
    ) {
        self.inner
            .lock()
            .expect("metrics registry mutex poisoned")
            .buffers
            .push(RegisteredBufferMetrics {
                name: name.into(),
                channel: port.map(ToString::to_string),
                direction: direction.to_string(),
                stage: stage.to_string(),
                capacity: options.capacity,
                treatment: match options.treatment {
                    BufferTreatment::DropOld => "drop_old",
                    BufferTreatment::DropNew => "drop_new",
                    BufferTreatment::Latch => "latch",
                }
                .to_string(),
                stats,
            });
    }

    pub fn snapshot(&self) -> NodeMetricsSnapshot {
        let mut inner = self.inner.lock().expect("metrics registry mutex poisoned");
        let mut metrics = std::mem::take(&mut inner.metrics);
        inner.skipped_tick_window.refresh(&mut metrics);
        inner.metrics = metrics.clone();
        let uptime_ms = inner
            .started_at
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        let mut stage_latencies: Vec<_> = inner
            .stage_latencies
            .values()
            .map(|stage| StageLatencySnapshot {
                stage: stage.stage.clone(),
                channel: stage.channel.clone(),
                count: stage.count,
                last_ms: duration_ms(stage.last),
                average_ms: duration_ms(stage.total) / stage.count.max(1) as f64,
                max_ms: duration_ms(stage.max),
            })
            .collect();
        stage_latencies.sort_by(|a, b| {
            stage_rank(&a.stage)
                .cmp(&stage_rank(&b.stage))
                .then_with(|| a.channel.cmp(&b.channel))
                .then_with(|| a.stage.cmp(&b.stage))
        });
        let mut buffers: Vec<_> = inner
            .buffers
            .iter()
            .map(|buffer| {
                let stats = buffer.stats.snapshot();
                BufferMetricsSnapshot {
                    name: buffer.name.clone(),
                    channel: buffer.channel.clone(),
                    direction: buffer.direction.clone(),
                    stage: buffer.stage.clone(),
                    capacity: buffer.capacity,
                    treatment: buffer.treatment.clone(),
                    depth: stats.depth,
                    accepted: stats.accepted,
                    accepted_bytes: stats.accepted_bytes,
                    consumed: stats.consumed,
                    consumed_bytes: stats.consumed_bytes,
                    dropped_total: stats
                        .dropped_old
                        .saturating_add(stats.dropped_new)
                        .saturating_add(stats.dropped_stale)
                        .saturating_add(stats.replaced_latch),
                    dropped_bytes_total: stats
                        .dropped_bytes_old
                        .saturating_add(stats.dropped_bytes_new)
                        .saturating_add(stats.dropped_bytes_stale)
                        .saturating_add(stats.replaced_latch_bytes),
                    dropped_old: stats.dropped_old,
                    dropped_new: stats.dropped_new,
                    dropped_stale: stats.dropped_stale,
                    replaced_latch: stats.replaced_latch,
                    dropped_bytes_old: stats.dropped_bytes_old,
                    dropped_bytes_new: stats.dropped_bytes_new,
                    dropped_bytes_stale: stats.dropped_bytes_stale,
                    replaced_latch_bytes: stats.replaced_latch_bytes,
                    latency_last_ms: stats.latency_last_ms,
                    latency_average_ms: stats.latency_average_ms,
                    latency_max_ms: stats.latency_max_ms,
                    ingress_samples_per_second_5s: stats.ingress_samples_per_second_5s,
                    ingress_mb_per_second_5s: stats.ingress_mb_per_second_5s,
                    egress_samples_per_second_5s: stats.egress_samples_per_second_5s,
                    egress_mb_per_second_5s: stats.egress_mb_per_second_5s,
                }
            })
            .collect();
        buffers.sort_by(|a, b| {
            stage_rank(&a.stage)
                .cmp(&stage_rank(&b.stage))
                .then_with(|| a.channel.cmp(&b.channel))
                .then_with(|| a.name.cmp(&b.name))
        });
        NodeMetricsSnapshot {
            datatype: datatypes::NODE_METRICS,
            node_id: inner.node_id.clone(),
            uptime_ms,
            observability_addr: inner.observability_addr.clone(),
            execution: inner.execution.clone(),
            metrics,
            channels: inner.channels.clone(),
            buffers,
            stage_latencies,
        }
    }
}

fn stage_rank(stage: &str) -> u8 {
    match stage {
        "receive" => 0,
        "decode" => 1,
        "algorithm" => 2,
        "encode" => 3,
        "publish" => 4,
        _ => u8::MAX,
    }
}

fn duration_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[derive(Debug, Default)]
struct SkippedTickWindow {
    events: VecDeque<(Instant, u64)>,
}

impl SkippedTickWindow {
    fn record(&mut self, metrics: &mut NodeMetrics, count: u64) {
        if count == 0 {
            self.refresh(metrics);
            return;
        }
        metrics.skipped_ticks_total = metrics.skipped_ticks_total.saturating_add(count);
        self.events.push_back((Instant::now(), count));
        self.refresh(metrics);
    }

    fn refresh(&mut self, metrics: &mut NodeMetrics) {
        let now = Instant::now();
        let horizon = Duration::from_secs(5);
        while self
            .events
            .front()
            .is_some_and(|(observed_at, _)| now.duration_since(*observed_at) > horizon)
        {
            self.events.pop_front();
        }
        let window_total: u64 = self.events.iter().map(|(_, count)| *count).sum();
        metrics.skipped_ticks_per_second_5s = window_total as f64 / horizon.as_secs_f64();
    }
}
