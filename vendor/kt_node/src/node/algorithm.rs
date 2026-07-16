use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use kt_common::{ChannelName, MessageFrame, NamedInput};
use kt_transport::api::{ChannelShape, SourceId, SourceSample};
use tokio::sync::Notify;

use crate::buffer::{BufferTreatment, LossySampleBuffer, LossySampleReceiver, MultiSourceBuffer};

use super::{
    MetricsRegistry, NodeMetrics, NodeMetricsSnapshot, NodeStatus, OutputFrame, SourceInputFrame,
    TimedSample,
};

#[async_trait]
pub trait Algorithm: Send + 'static {
    async fn setup(&mut self, _ctx: &mut AlgorithmContext) -> Result<()> {
        Ok(())
    }

    async fn step(&mut self, ctx: &mut AlgorithmContext) -> Result<()>;

    async fn close(&mut self, _ctx: &mut AlgorithmContext) -> Result<()> {
        Ok(())
    }
}

pub(super) struct CallbackAlgorithm<Setup, Step, Close, State> {
    setup: Option<Setup>,
    step: Step,
    close: Option<Close>,
    state: Option<State>,
}

impl<Setup, Step, Close, State> CallbackAlgorithm<Setup, Step, Close, State> {
    pub(super) fn new(setup: Setup, step: Step, close: Close) -> Self {
        Self {
            setup: Some(setup),
            step,
            close: Some(close),
            state: None,
        }
    }
}

#[async_trait]
impl<Setup, Step, Close, State> Algorithm for CallbackAlgorithm<Setup, Step, Close, State>
where
    Setup: FnOnce(&mut AlgorithmContext) -> Result<State> + Send + 'static,
    Step: FnMut(&mut State, &mut AlgorithmContext) -> Result<()> + Send + 'static,
    Close: FnOnce(State, &mut AlgorithmContext) -> Result<()> + Send + 'static,
    State: Send + 'static,
{
    async fn setup(&mut self, ctx: &mut AlgorithmContext) -> Result<()> {
        let setup = self
            .setup
            .take()
            .context("algorithm setup already consumed")?;
        self.state = Some(setup(ctx)?);
        Ok(())
    }

    async fn step(&mut self, ctx: &mut AlgorithmContext) -> Result<()> {
        let state = self
            .state
            .as_mut()
            .context("algorithm step called before setup completed")?;
        (self.step)(state, ctx)
    }

    async fn close(&mut self, ctx: &mut AlgorithmContext) -> Result<()> {
        let Some(state) = self.state.take() else {
            return Ok(());
        };
        let close = self
            .close
            .take()
            .context("algorithm close already consumed")?;
        close(state, ctx)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GetMode {
    #[default]
    One,
    AllAvailable,
    Count(usize),
}

#[derive(Clone, Debug)]
pub enum ChannelRead {
    Single(Vec<NamedInput<MessageFrame>>),
    Multi(Vec<SourceSample<MessageFrame>>),
}

impl ChannelRead {
    pub fn one(self) -> Result<Option<NamedInput<MessageFrame>>> {
        match self {
            Self::Single(mut samples) => {
                if samples.len() > 1 {
                    bail!(
                        "get(mode=one) expected at most one sample but read {} samples",
                        samples.len()
                    );
                }
                Ok(samples.pop())
            }
            Self::Multi(_) => bail!(
                "get(mode=one) cannot return one sample from a multi-source channel; use samples()"
            ),
        }
    }

    pub fn singles(self) -> Result<Vec<NamedInput<MessageFrame>>> {
        match self {
            Self::Single(samples) => Ok(samples),
            Self::Multi(_) => bail!("get() returned multi-source samples; use samples()"),
        }
    }

    pub fn samples(self) -> Result<Vec<SourceSample<MessageFrame>>> {
        match self {
            Self::Multi(samples) => Ok(samples),
            Self::Single(_) => {
                bail!("get() returned single-source channel samples; use singles() or one()")
            }
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct AlgorithmWake {
    notify: Notify,
    pending: AtomicBool,
    running: AtomicBool,
    skipped: AtomicU64,
}

impl AlgorithmWake {
    pub(super) fn trigger(&self) {
        if self.running.load(Ordering::SeqCst) || self.pending.swap(true, Ordering::SeqCst) {
            self.skipped.fetch_add(1, Ordering::SeqCst);
            return;
        }
        self.notify.notify_one();
    }

    pub(super) async fn wait(&self) {
        self.notify.notified().await;
        self.pending.store(false, Ordering::SeqCst);
    }

    pub(super) fn start_step(&self) {
        self.running.store(true, Ordering::SeqCst);
    }

    pub(super) fn end_step(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    pub(super) fn drain_skipped(&self) -> u64 {
        self.skipped.swap(0, Ordering::SeqCst)
    }
}

pub struct InputChannel {
    kind: InputChannelKind,
    treatment: BufferTreatment,
    freshness: Option<Duration>,
}

enum InputChannelKind {
    Single {
        receiver: LossySampleReceiver<TimedSample<NamedInput<MessageFrame>>>,
        latched: Option<TimedSample<NamedInput<MessageFrame>>>,
    },
    Multi {
        buffer: Arc<MultiSourceBuffer<TimedSample<SourceInputFrame>>>,
    },
}

pub struct AlgorithmContext {
    decoded_inputs: HashMap<ChannelName, InputChannel>,
    outputs: HashMap<ChannelName, Arc<LossySampleBuffer<TimedSample<OutputFrame>>>>,
    input_shapes: HashMap<ChannelName, ChannelShape>,
    output_shapes: HashMap<ChannelName, ChannelShape>,
    close_notify: Arc<Notify>,
    close_requested: Arc<AtomicBool>,
    status: NodeStatus,
    metrics: MetricsRegistry,
}

impl InputChannel {
    pub(super) fn new(
        receiver: LossySampleReceiver<TimedSample<NamedInput<MessageFrame>>>,
        treatment: BufferTreatment,
        freshness: Option<Duration>,
    ) -> Self {
        Self {
            kind: InputChannelKind::Single {
                receiver,
                latched: None,
            },
            treatment,
            freshness: match treatment {
                BufferTreatment::Latch => None,
                BufferTreatment::DropOld | BufferTreatment::DropNew => freshness,
            },
        }
    }

    pub(super) fn new_multi(
        buffer: Arc<MultiSourceBuffer<TimedSample<SourceInputFrame>>>,
        treatment: BufferTreatment,
        freshness: Option<Duration>,
    ) -> Self {
        Self {
            kind: InputChannelKind::Multi { buffer },
            treatment,
            freshness: match treatment {
                BufferTreatment::Latch => None,
                BufferTreatment::DropOld | BufferTreatment::DropNew => freshness,
            },
        }
    }

    pub(super) fn pop_next_fresh(&mut self) -> Option<TimedSample<NamedInput<MessageFrame>>> {
        let InputChannelKind::Single { .. } = &self.kind else {
            return None;
        };
        if self.treatment == BufferTreatment::Latch {
            self.refresh_latch();
            let InputChannelKind::Single { latched, .. } = &self.kind else {
                return None;
            };
            return latched.clone();
        }

        self.discard_stale_before_read();
        let InputChannelKind::Single { receiver, .. } = &mut self.kind else {
            return None;
        };
        receiver.pop_next()
    }

    fn pop_with_mode(&mut self, mode: GetMode) -> Vec<TimedSample<NamedInput<MessageFrame>>> {
        let InputChannelKind::Single { .. } = &self.kind else {
            return Vec::new();
        };
        if self.treatment == BufferTreatment::Latch {
            self.refresh_latch();
            let InputChannelKind::Single { latched, .. } = &self.kind else {
                return Vec::new();
            };
            return latched.clone().into_iter().collect();
        }

        self.discard_stale_before_read();
        let InputChannelKind::Single { receiver, .. } = &mut self.kind else {
            return Vec::new();
        };
        match mode {
            GetMode::One => receiver.pop_next().into_iter().collect(),
            GetMode::AllAvailable => receiver.drain_available(),
            GetMode::Count(count) => receiver.pop_count(count),
        }
    }

    fn drain_sources(&mut self) -> Vec<SourceSample<MessageFrame>> {
        let InputChannelKind::Multi { buffer } = &self.kind else {
            return Vec::new();
        };
        buffer
            .drain_available()
            .into_iter()
            .map(|(source, sample)| SourceSample {
                source,
                value: sample.value.input.value,
                observed_at: sample.observed_at,
                meta: sample.value.meta,
            })
            .collect()
    }

    fn refresh_latch(&mut self) {
        let InputChannelKind::Single { receiver, latched } = &mut self.kind else {
            return;
        };
        for sample in receiver.drain_available() {
            *latched = Some(sample);
        }
    }

    fn discard_stale_before_read(&mut self) {
        let Some(freshness) = self.freshness else {
            return;
        };
        let now = Instant::now();
        if let InputChannelKind::Single { receiver, .. } = &mut self.kind {
            receiver.discard_stale(|sample| now.duration_since(sample.observed_at) > freshness);
        }
    }
}

impl AlgorithmContext {
    pub(super) fn new(
        decoded_inputs: HashMap<ChannelName, InputChannel>,
        outputs: HashMap<ChannelName, Arc<LossySampleBuffer<TimedSample<OutputFrame>>>>,
        input_shapes: HashMap<ChannelName, ChannelShape>,
        output_shapes: HashMap<ChannelName, ChannelShape>,
        close_notify: Arc<Notify>,
        close_requested: Arc<AtomicBool>,
        metrics: MetricsRegistry,
    ) -> Self {
        Self {
            decoded_inputs,
            outputs,
            input_shapes,
            output_shapes,
            close_notify,
            close_requested,
            status: NodeStatus::default(),
            metrics,
        }
    }

    pub fn get(&mut self, channel: impl Into<ChannelName>, mode: GetMode) -> Result<ChannelRead> {
        let channel = channel.into();
        match self.input_shape(channel.clone())? {
            ChannelShape::Single { .. } => {
                let input = self.decoded_inputs.get_mut(&channel).with_context(|| {
                    format!("algorithm requested unknown input channel '{channel}'")
                })?;
                let samples = match mode {
                    GetMode::One => input.pop_next_fresh().into_iter().collect(),
                    GetMode::AllAvailable | GetMode::Count(_) => input.pop_with_mode(mode),
                };
                Ok(ChannelRead::Single(
                    samples.into_iter().map(|sample| sample.value).collect(),
                ))
            }
            ChannelShape::Multi { .. } => {
                if mode != GetMode::AllAvailable {
                    bail!(
                        "multi-source input channel '{channel}' only supports get(mode=all_available)"
                    );
                }
                let input = self.decoded_inputs.get_mut(&channel).with_context(|| {
                    format!("algorithm requested unknown input channel '{channel}'")
                })?;
                Ok(ChannelRead::Multi(input.drain_sources()))
            }
        }
    }

    pub fn input_shape(&self, channel: impl Into<ChannelName>) -> Result<&ChannelShape> {
        let channel = channel.into();
        self.input_shapes
            .get(&channel)
            .with_context(|| format!("algorithm requested unknown input channel '{channel}'"))
    }

    pub fn output_shape(&self, channel: impl Into<ChannelName>) -> Result<&ChannelShape> {
        let channel = channel.into();
        self.output_shapes
            .get(&channel)
            .with_context(|| format!("algorithm requested unknown output channel '{channel}'"))
    }

    pub fn set(&mut self, channel: impl Into<ChannelName>, value: MessageFrame) -> Result<()> {
        let channel = channel.into();
        match self.output_shape(channel.clone())? {
            ChannelShape::Single { .. } => {}
            ChannelShape::Multi { .. } => bail!(
                "set() cannot write multi-source output channel '{channel}'; use set_source() or set_samples()"
            ),
        }
        let buffer = self
            .outputs
            .get(&channel)
            .with_context(|| format!("algorithm wrote unknown output channel '{channel}'"))?;
        let byte_size = value.bytes.len();
        buffer.enqueue_with_size(
            TimedSample::now(OutputFrame::default_source(channel, value)),
            byte_size,
        );
        self.metrics.record_output_set();
        Ok(())
    }

    pub fn set_source(
        &mut self,
        channel: impl Into<ChannelName>,
        source: impl Into<String>,
        value: MessageFrame,
    ) -> Result<()> {
        let channel = channel.into();
        match self.output_shape(channel.clone())? {
            ChannelShape::Multi { .. } => {}
            ChannelShape::Single { .. } => bail!(
                "set_source() cannot write single-source output channel '{channel}'; use set()"
            ),
        }
        let source = SourceId::new(source.into())?;
        self.enqueue_output_source(channel, source, value)
    }

    pub fn set_samples(
        &mut self,
        channel: impl Into<ChannelName>,
        samples: Vec<SourceSample<MessageFrame>>,
    ) -> Result<()> {
        let channel = channel.into();
        match self.output_shape(channel.clone())? {
            ChannelShape::Multi { .. } => {}
            ChannelShape::Single { .. } => bail!(
                "set_samples() cannot write single-source output channel '{channel}'; use set()"
            ),
        }
        for sample in samples {
            self.enqueue_output_source(channel.clone(), sample.source, sample.value)?;
        }
        Ok(())
    }

    fn enqueue_output_source(
        &mut self,
        channel: ChannelName,
        source: SourceId,
        value: MessageFrame,
    ) -> Result<()> {
        let buffer = self
            .outputs
            .get(&channel)
            .with_context(|| format!("algorithm wrote unknown output channel '{channel}'"))?;
        let byte_size = value.bytes.len();
        buffer.enqueue_with_size(
            TimedSample::now(OutputFrame {
                channel,
                source,
                value,
            }),
            byte_size,
        );
        self.metrics.record_output_set();
        Ok(())
    }

    pub fn status(&self) -> NodeStatus {
        let mut status = self.status.clone();
        status.closing = self.is_closing();
        status
    }

    pub fn metrics(&self) -> NodeMetrics {
        self.metrics.snapshot().metrics
    }

    pub fn metrics_snapshot(&self) -> NodeMetricsSnapshot {
        self.metrics.snapshot()
    }

    pub fn is_closing(&self) -> bool {
        self.status.closing || self.close_requested.load(Ordering::SeqCst)
    }

    pub fn close(&mut self) {
        self.status.closing = true;
        self.close_requested.store(true, Ordering::SeqCst);
        self.close_notify.notify_waiters();
    }

    pub(super) fn record_step(&mut self) {
        self.metrics.record_step();
    }

    pub(super) fn record_skipped_ticks(&mut self, count: u64) {
        self.metrics.record_skipped_ticks(count);
    }

    pub(super) fn record_stage_latency(
        &mut self,
        stage: &'static str,
        port: Option<&ChannelName>,
        elapsed: Duration,
    ) {
        self.metrics.record_stage_latency(stage, port, elapsed);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlgorithmMode {
    EventDriven,
    FixedRate,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RunOptions {
    pub mode: Option<AlgorithmMode>,
    pub frequency_hz: Option<f64>,
}
