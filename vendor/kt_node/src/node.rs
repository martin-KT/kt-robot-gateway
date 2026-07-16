use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use anyhow::{bail, Result};
use bytes::Bytes;
use kt_codecs::{CodecDecodeSession, CodecManager, CodecOptions};
use kt_common::{ChannelDirection, ChannelName, MessageFrame, NamedInput};
use kt_transport::api::{ChannelShape, SourceId, SourceSample};
use tokio::{sync::Notify, task::JoinHandle};

use crate::{
    buffer::{
        lossy_sample_buffer, BufferOptions, BufferTreatment, LossySampleBuffer,
        LossySampleReceiver, MultiSourceBuffer,
    },
    config::{ChannelPipeline, ResolvedChannelConfig, ResolvedNodeConfig},
    transport_manager::TransportManager,
};

mod algorithm;
mod metrics;
mod observability;
mod pipeline;
mod scheduler;
mod transport_io;
pub use algorithm::{Algorithm, AlgorithmContext, AlgorithmMode, ChannelRead, GetMode, RunOptions};
use algorithm::{AlgorithmWake, CallbackAlgorithm, InputChannel};
pub use metrics::{
    BufferMetricsSnapshot, ChannelMetricsSnapshot, ExecutionMetricsSnapshot, MetricsRegistry,
    NodeMetrics, NodeMetricsSnapshot, NodeStatus, StageLatencySnapshot,
};
use observability::{print_startup_banner, spawn_metrics_channel};
use pipeline::{
    buffer_options, freshness_duration, open_decode_codec_session, spawn_decode_loop,
    spawn_encode_loop, spawn_output_publish_loop, DecodeLoop, EncodeLoop,
};
use scheduler::{spawn_algorithm_loop, AlgorithmExecution};
use transport_io::{DecodeSessionPool, InputIngress, NodeTransportHandler};

#[derive(Clone, Debug)]
struct OutputFrame {
    channel: ChannelName,
    source: SourceId,
    value: MessageFrame,
}

impl OutputFrame {
    fn default_source(channel: ChannelName, value: MessageFrame) -> Self {
        Self {
            channel,
            source: SourceId::new("default").expect("static source id is valid"),
            value,
        }
    }
}

#[derive(Clone, Debug)]
pub struct OutputLatch {
    inner: Arc<Mutex<HashMap<(ChannelName, SourceId), Bytes>>>,
    changed: Arc<Notify>,
}

impl Default for OutputLatch {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            changed: Arc::new(Notify::new()),
        }
    }
}

impl OutputLatch {
    fn publish(&self, frame: OutputFrame) {
        self.inner
            .lock()
            .expect("output latch mutex poisoned")
            .insert((frame.channel, frame.source), frame.value.bytes);
        self.changed.notify_waiters();
    }

    pub fn changed(&self) -> Arc<Notify> {
        self.changed.clone()
    }

    pub fn get(&self, port: &ChannelName) -> Option<Bytes> {
        self.get_from(
            port,
            &SourceId::new("default").expect("static source id is valid"),
        )
    }

    pub fn get_from(&self, port: &ChannelName, source: &SourceId) -> Option<Bytes> {
        self.inner
            .lock()
            .expect("output latch mutex poisoned")
            .get(&(port.clone(), source.clone()))
            .cloned()
    }

    pub fn get_all(&self, port: &ChannelName) -> Vec<SourceSample<Bytes>> {
        self.inner
            .lock()
            .expect("output latch mutex poisoned")
            .iter()
            .filter(|((channel, _), _)| channel == port)
            .map(|((_, source), bytes)| SourceSample::new(source.clone(), bytes.clone()))
            .collect()
    }
}

pub struct UNodeApplication {
    config: ResolvedNodeConfig,
    transport_manager: TransportManager,
    codecs: CodecManager,
}

pub fn setup(
    package_path: impl AsRef<Path>,
    runtime_path: impl AsRef<Path>,
) -> Result<UNodeApplication> {
    let codecs = CodecManager::setup();
    let config =
        ResolvedNodeConfig::from_package_and_runtime_path(package_path, runtime_path, &codecs)?;
    let transport_manager = TransportManager::setup(&config)?;
    Ok(UNodeApplication {
        config,
        transport_manager,
        codecs,
    })
}

pub fn setup_from_runtime(runtime_path: impl AsRef<Path>) -> Result<UNodeApplication> {
    let codecs = CodecManager::setup();
    let config = ResolvedNodeConfig::from_runtime_path(runtime_path, &codecs)?;
    let transport_manager = TransportManager::setup(&config)?;
    Ok(UNodeApplication {
        config,
        transport_manager,
        codecs,
    })
}

impl UNodeApplication {
    pub async fn run<Setup, Step, Close, State>(
        self,
        setup: Setup,
        step: Step,
        close: Close,
    ) -> Result<()>
    where
        Setup: FnOnce(&mut AlgorithmContext) -> Result<State> + Send + 'static,
        Step: FnMut(&mut State, &mut AlgorithmContext) -> Result<()> + Send + 'static,
        Close: FnOnce(State, &mut AlgorithmContext) -> Result<()> + Send + 'static,
        State: Send + 'static,
    {
        self.run_with_options(setup, step, close, RunOptions::default())
            .await
    }

    pub async fn run_with_options<Setup, Step, Close, State>(
        self,
        setup: Setup,
        step: Step,
        close: Close,
        options: RunOptions,
    ) -> Result<()>
    where
        Setup: FnOnce(&mut AlgorithmContext) -> Result<State> + Send + 'static,
        Step: FnMut(&mut State, &mut AlgorithmContext) -> Result<()> + Send + 'static,
        Close: FnOnce(State, &mut AlgorithmContext) -> Result<()> + Send + 'static,
        State: Send + 'static,
    {
        UNode::new(
            self.config,
            self.transport_manager,
            CallbackAlgorithm::new(setup, step, close),
            self.codecs,
        )
        .run_with_options(options)
        .await
    }
}
pub struct UNode<A> {
    config: ResolvedNodeConfig,
    transport_manager: TransportManager,
    algorithm: A,
    codecs: CodecManager,
    latch: OutputLatch,
}

fn spawn_shutdown_signal_task(
    node_id: String,
    close_notify: Arc<Notify>,
    close_requested: Arc<AtomicBool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let signal = wait_for_shutdown_signal().await;
        if !close_requested.swap(true, Ordering::SeqCst) {
            tracing::info!(node_id = %node_id, signal, "shutdown signal received; requesting graceful node close");
            close_notify.notify_waiters();
        }

        let signal = wait_for_shutdown_signal().await;
        tracing::warn!(node_id = %node_id, signal, "second shutdown signal received; forcing process exit");
        std::process::exit(match signal {
            "SIGINT" => 130,
            "SIGTERM" => 143,
            _ => 1,
        });
    })
}

#[cfg(unix)]
async fn wait_for_shutdown_signal() -> &'static str {
    use tokio::signal::unix::{signal, SignalKind};

    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(sigterm) => Some(sigterm),
        Err(err) => {
            tracing::warn!(error = ?err, "failed to install SIGTERM handler; falling back to SIGINT only");
            None
        }
    };

    match sigterm.as_mut() {
        Some(sigterm) => {
            tokio::select! {
                result = tokio::signal::ctrl_c() => {
                    if let Err(err) = result {
                        tracing::warn!(error = ?err, "failed while waiting for SIGINT");
                    }
                    "SIGINT"
                }
                _ = sigterm.recv() => "SIGTERM",
            }
        }
        None => {
            if let Err(err) = tokio::signal::ctrl_c().await {
                tracing::warn!(error = ?err, "failed while waiting for SIGINT");
            }
            "SIGINT"
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() -> &'static str {
    if let Err(err) = tokio::signal::ctrl_c().await {
        tracing::warn!(error = ?err, "failed while waiting for interrupt signal");
    }
    "interrupt"
}

#[derive(Clone, Debug)]
struct TimedSample<T> {
    value: T,
    observed_at: Instant,
}

#[derive(Clone, Debug)]
struct SourceInputFrame {
    input: NamedInput<MessageFrame>,
    meta: kt_transport::api::SourceMeta,
}

type DecodeLoopParts = (
    ChannelName,
    Arc<LossySampleBuffer<TimedSample<MessageFrame>>>,
    LossySampleReceiver<TimedSample<MessageFrame>>,
    Arc<LossySampleBuffer<TimedSample<NamedInput<MessageFrame>>>>,
    Arc<AlgorithmWake>,
    BufferTreatment,
    Option<Duration>,
    Box<dyn CodecDecodeSession>,
);

type EncodeLoopParts = (
    ChannelName,
    Arc<LossySampleBuffer<TimedSample<OutputFrame>>>,
    LossySampleReceiver<TimedSample<OutputFrame>>,
    Arc<LossySampleBuffer<TimedSample<OutputFrame>>>,
    pipeline::EncodeSessionPool,
);

type OutputPublishLoopParts = (
    ChannelName,
    Arc<LossySampleBuffer<TimedSample<OutputFrame>>>,
    LossySampleReceiver<TimedSample<OutputFrame>>,
);

struct InputAssemblyTargets<'a> {
    raw_input_buffers: &'a mut HashMap<ChannelName, InputIngress>,
    decoded_input_receivers: &'a mut HashMap<ChannelName, InputChannel>,
    decode_loops: &'a mut Vec<DecodeLoopParts>,
    shared_codec_sessions: &'a mut Vec<(ChannelName, DecodeSessionPool)>,
}

impl<T> TimedSample<T> {
    fn now(value: T) -> Self {
        Self {
            value,
            observed_at: Instant::now(),
        }
    }
}

fn registered_lossy_buffer<T: Send>(
    metrics: &MetricsRegistry,
    name: impl Into<String>,
    port: Option<&ChannelName>,
    direction: &'static str,
    stage: &'static str,
    options: BufferOptions,
) -> (
    Arc<LossySampleBuffer<TimedSample<T>>>,
    LossySampleReceiver<TimedSample<T>>,
) {
    let (sender, receiver) = lossy_sample_buffer::<TimedSample<T>>(options);
    metrics.register_buffer(name, port, direction, stage, options, sender.stats_handle());
    (sender, receiver)
}

fn assemble_output_channel(
    channel: &ChannelName,
    channel_config: &ResolvedChannelConfig,
    codecs: &CodecManager,
    metrics: &MetricsRegistry,
    output_senders: &mut HashMap<ChannelName, Arc<LossySampleBuffer<TimedSample<OutputFrame>>>>,
    encode_loops: &mut Vec<EncodeLoopParts>,
    output_publish_loops: &mut Vec<OutputPublishLoopParts>,
) -> Result<()> {
    let options = buffer_options(channel, &channel_config.buffer)?;
    let (algorithm_output_tx, algorithm_output_rx) = registered_lossy_buffer(
        metrics,
        format!("{channel}:algorithm_output"),
        Some(channel),
        "output",
        match &channel_config.pipeline {
            ChannelPipeline::Direct => "publish",
            ChannelPipeline::Codec { .. } => "encode",
        },
        options,
    );

    output_senders.insert(channel.clone(), algorithm_output_tx.clone());
    match &channel_config.pipeline {
        ChannelPipeline::Direct => {
            output_publish_loops.push((channel.clone(), algorithm_output_tx, algorithm_output_rx));
        }
        ChannelPipeline::Codec { codec_id } => {
            let (encoded_output_tx, encoded_output_rx) = registered_lossy_buffer(
                metrics,
                format!("{channel}:encoded_output"),
                Some(channel),
                "output",
                "publish",
                options,
            );
            let pool = pipeline::EncodeSessionPool::new(
                codecs.clone(),
                channel.clone(),
                channel_config.element_datatype.clone(),
                codec_id.clone(),
                channel_config.codec_options.clone(),
            );
            encode_loops.push((
                channel.clone(),
                algorithm_output_tx,
                algorithm_output_rx,
                encoded_output_tx.clone(),
                pool,
            ));
            output_publish_loops.push((channel.clone(), encoded_output_tx, encoded_output_rx));
        }
    }
    Ok(())
}

fn assemble_input_channel(
    channel: &ChannelName,
    channel_config: &ResolvedChannelConfig,
    codecs: &CodecManager,
    metrics: &MetricsRegistry,
    algorithm_wake: &Arc<AlgorithmWake>,
    targets: &mut InputAssemblyTargets<'_>,
) -> Result<()> {
    let options = buffer_options(channel, &channel_config.buffer)?;
    let freshness = freshness_duration(&channel_config.buffer)?;
    match &channel_config.pipeline {
        ChannelPipeline::Direct => match &channel_config.shape {
            ChannelShape::Single { .. } => {
                let (input_tx, input_rx) = registered_lossy_buffer(
                    metrics,
                    format!("{channel}:input"),
                    Some(channel),
                    "input",
                    "receive",
                    options,
                );
                targets.raw_input_buffers.insert(
                    channel.clone(),
                    InputIngress::Direct {
                        buffer: input_tx,
                        treatment: options.treatment,
                        freshness,
                        algorithm_wake: algorithm_wake.clone(),
                    },
                );
                targets.decoded_input_receivers.insert(
                    channel.clone(),
                    InputChannel::new(input_rx, options.treatment, freshness),
                );
            }
            ChannelShape::Multi { .. } => {
                let input_tx = Arc::new(MultiSourceBuffer::new(options));
                targets.raw_input_buffers.insert(
                    channel.clone(),
                    InputIngress::Multi {
                        decode_pool: None,
                        buffer: input_tx.clone(),
                        treatment: options.treatment,
                        freshness,
                        algorithm_wake: algorithm_wake.clone(),
                    },
                );
                targets.decoded_input_receivers.insert(
                    channel.clone(),
                    InputChannel::new_multi(input_tx, options.treatment, freshness),
                );
            }
        },
        ChannelPipeline::Codec { codec_id } => match &channel_config.shape {
            ChannelShape::Single { .. } => {
                let mut session = open_decode_codec_session(
                    codecs,
                    channel,
                    &channel_config.element_datatype,
                    codec_id,
                    CodecOptions::default(),
                )?;
                session.setup()?;
                let (raw_input_tx, raw_input_rx) = registered_lossy_buffer(
                    metrics,
                    format!("{channel}:raw_input"),
                    Some(channel),
                    "input",
                    "receive",
                    options,
                );
                let (decoded_input_tx, decoded_input_rx) = registered_lossy_buffer(
                    metrics,
                    format!("{channel}:decoded_input"),
                    Some(channel),
                    "input",
                    "decode",
                    options,
                );

                targets.raw_input_buffers.insert(
                    channel.clone(),
                    InputIngress::Codec {
                        buffer: raw_input_tx.clone(),
                        treatment: options.treatment,
                        freshness,
                    },
                );
                targets.decoded_input_receivers.insert(
                    channel.clone(),
                    InputChannel::new(decoded_input_rx, options.treatment, freshness),
                );
                targets.decode_loops.push((
                    channel.clone(),
                    raw_input_tx,
                    raw_input_rx,
                    decoded_input_tx,
                    algorithm_wake.clone(),
                    options.treatment,
                    freshness,
                    session,
                ));
            }
            ChannelShape::Multi { .. } => {
                let decoded_input_tx = Arc::new(MultiSourceBuffer::new(options));
                let pool = DecodeSessionPool::new(
                    codecs.clone(),
                    channel.clone(),
                    channel_config.element_datatype.clone(),
                    codec_id.clone(),
                );
                targets
                    .shared_codec_sessions
                    .push((channel.clone(), pool.clone()));
                targets.raw_input_buffers.insert(
                    channel.clone(),
                    InputIngress::Multi {
                        decode_pool: Some(pool),
                        buffer: decoded_input_tx.clone(),
                        treatment: options.treatment,
                        freshness,
                        algorithm_wake: algorithm_wake.clone(),
                    },
                );
                targets.decoded_input_receivers.insert(
                    channel.clone(),
                    InputChannel::new_multi(decoded_input_tx, options.treatment, freshness),
                );
            }
        },
    }
    Ok(())
}

impl<A> UNode<A>
where
    A: Algorithm,
{
    pub fn new(
        config: ResolvedNodeConfig,
        transport_manager: TransportManager,
        algorithm: A,
        codecs: CodecManager,
    ) -> Self {
        Self {
            config,
            transport_manager,
            algorithm,
            codecs,
            latch: OutputLatch::default(),
        }
    }

    pub async fn run(self) -> Result<()> {
        self.run_with_options(RunOptions::default()).await
    }

    pub async fn run_with_options(self, options: RunOptions) -> Result<()> {
        if self.transport_manager.plan().channels().is_empty() {
            bail!(
                "resolved node '{}' has no implemented transport configuration",
                self.config.id
            );
        }

        let algorithm_execution = AlgorithmExecution::from_config(&self.config, options)?;
        let algorithm_wake = Arc::new(AlgorithmWake::default());
        let algorithm_close_notify = Arc::new(Notify::new());
        let transport_close_notify = Arc::new(Notify::new());
        let node_close_requested = Arc::new(AtomicBool::new(false));
        let codec_close_requested = Arc::new(AtomicBool::new(false));
        let metrics = MetricsRegistry::new(&self.config, &algorithm_execution);
        let shutdown_signal_task = spawn_shutdown_signal_task(
            self.config.id.clone(),
            algorithm_close_notify.clone(),
            node_close_requested.clone(),
        );

        let mut raw_input_buffers = HashMap::new();
        let mut decoded_input_receivers = HashMap::new();
        let mut output_senders = HashMap::new();
        let mut decode_loops = Vec::new();
        let mut encode_loops = Vec::new();
        let mut output_publish_loops = Vec::new();
        let mut codec_tasks = Vec::new();
        let mut shared_codec_sessions = Vec::new();

        for (channel, channel_config) in self
            .config
            .channels
            .iter()
            .filter(|(_, channel_config)| channel_config.direction == ChannelDirection::Output)
        {
            assemble_output_channel(
                channel,
                channel_config,
                &self.codecs,
                &metrics,
                &mut output_senders,
                &mut encode_loops,
                &mut output_publish_loops,
            )?;
        }

        for (channel, channel_config) in self
            .config
            .channels
            .iter()
            .filter(|(_, channel_config)| channel_config.direction == ChannelDirection::Input)
        {
            assemble_input_channel(
                channel,
                channel_config,
                &self.codecs,
                &metrics,
                &algorithm_wake,
                &mut InputAssemblyTargets {
                    raw_input_buffers: &mut raw_input_buffers,
                    decoded_input_receivers: &mut decoded_input_receivers,
                    decode_loops: &mut decode_loops,
                    shared_codec_sessions: &mut shared_codec_sessions,
                },
            )?;
        }

        for (port, source, receiver, target, algorithm_wake, treatment, freshness, session) in
            decode_loops
        {
            codec_tasks.push(spawn_decode_loop(DecodeLoop {
                port,
                source,
                receiver,
                target,
                session,
                algorithm_wake,
                metrics: metrics.clone(),
                treatment,
                freshness,
                close_notify: transport_close_notify.clone(),
                close_requested: codec_close_requested.clone(),
            }));
        }

        for (port, source, receiver, target, session) in encode_loops {
            codec_tasks.push(spawn_encode_loop(EncodeLoop {
                port,
                source,
                receiver,
                target,
                pool: session,
                metrics: metrics.clone(),
                close_notify: transport_close_notify.clone(),
                close_requested: codec_close_requested.clone(),
            }));
        }

        for (port, source, receiver) in output_publish_loops {
            spawn_output_publish_loop(
                port,
                source,
                receiver,
                self.latch.clone(),
                metrics.clone(),
                transport_close_notify.clone(),
            );
        }

        let input_shapes = self
            .config
            .channels
            .iter()
            .filter(|(_, channel_config)| channel_config.direction == ChannelDirection::Input)
            .map(|(port, channel_config)| (port.clone(), channel_config.shape.clone()))
            .collect();
        let output_shapes = self
            .config
            .channels
            .iter()
            .filter(|(_, channel_config)| channel_config.direction == ChannelDirection::Output)
            .map(|(port, channel_config)| (port.clone(), channel_config.shape.clone()))
            .collect();

        let mut algorithm = self.algorithm;
        let mut context = AlgorithmContext::new(
            decoded_input_receivers,
            output_senders,
            input_shapes,
            output_shapes,
            algorithm_close_notify.clone(),
            node_close_requested.clone(),
            metrics.clone(),
        );
        algorithm.setup(&mut context).await?;
        print_startup_banner(&self.config, &algorithm_execution);
        let algorithm_handle = spawn_algorithm_loop(
            algorithm,
            context,
            algorithm_wake.clone(),
            algorithm_execution,
        );
        spawn_metrics_channel(metrics.clone(), transport_close_notify.clone());

        let handler = NodeTransportHandler {
            raw_inputs: Arc::new(raw_input_buffers),
            latch: self.latch,
            metrics,
        };

        tracing::info!(node_id = %self.config.id, package_path = %self.config.package_path.display(), "starting kt node");
        let mut transport_tasks = self
            .transport_manager
            .spawn(handler, transport_close_notify.clone());
        let transport_result = tokio::select! {
            _ = algorithm_close_notify.notified() => Ok(()),
            result = transport_tasks.wait_until_shutdown_or_error(transport_close_notify.clone()) => result,
        };
        node_close_requested.store(true, Ordering::SeqCst);
        algorithm_wake.trigger();
        if let Err(err) = algorithm_handle.await {
            tracing::warn!(error = ?err, "algorithm task join failed");
        }
        codec_close_requested.store(true, Ordering::SeqCst);
        transport_close_notify.notify_waiters();
        shutdown_signal_task.abort();
        transport_result?;
        let drain_result = transport_tasks.drain().await;
        for (channel, pool) in shared_codec_sessions {
            if let Err(err) = pool.close_all() {
                tracing::warn!(channel = %channel, error = ?err, "decode session pool close failed");
            }
        }
        for task in codec_tasks {
            if let Err(err) = task.await {
                tracing::warn!(error = ?err, "codec task join failed");
            }
        }
        drain_result
    }
}

#[cfg(test)]
mod tests;
