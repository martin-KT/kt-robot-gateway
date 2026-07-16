use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use kt_codecs::{
    CodecChannelConfig, CodecDecodeSession, CodecEncodeSession, CodecManager, CodecOptions,
};
use kt_common::{ChannelName, MessageFrame, NamedInput, NamedOutput};
use kt_transport::api::SourceId;
use tokio::sync::Notify;

use crate::{
    buffer::{BufferOptions, BufferTreatment, LossySampleBuffer, LossySampleReceiver},
    config::runtime::{RuntimeBuffer, RuntimeBufferTreatment},
};

use super::{AlgorithmWake, MetricsRegistry, OutputFrame, OutputLatch, TimedSample};

pub(super) fn buffer_options(port: &ChannelName, buffer: &RuntimeBuffer) -> Result<BufferOptions> {
    let treatment = match buffer.treatment {
        RuntimeBufferTreatment::DropOld => BufferTreatment::DropOld,
        RuntimeBufferTreatment::DropNew => BufferTreatment::DropNew,
        RuntimeBufferTreatment::Latch => {
            if buffer.capacity != 1 {
                tracing::warn!(
                    channel = %port,
                    capacity = buffer.capacity,
                    "buffer.treatment='latch' ignores configured capacity and uses capacity=1"
                );
            }
            BufferTreatment::Latch
        }
    };

    Ok(BufferOptions::new(buffer.capacity, treatment))
}

pub(super) fn freshness_duration(buffer: &RuntimeBuffer) -> Result<Option<Duration>> {
    Ok(buffer.freshness_ms.map(Duration::from_millis))
}

pub(super) fn stale_for_queue<T>(
    sample: &TimedSample<T>,
    treatment: BufferTreatment,
    freshness: Option<Duration>,
) -> bool {
    if treatment == BufferTreatment::Latch {
        return false;
    }
    freshness.is_some_and(|freshness| sample.observed_at.elapsed() > freshness)
}

pub(super) fn open_decode_codec_session(
    codecs: &CodecManager,
    channel: &ChannelName,
    datatype: &str,
    codec_id: &str,
    options: CodecOptions,
) -> Result<Box<dyn CodecDecodeSession>> {
    codecs
        .open_decode_channel_with_codec_id(
            CodecChannelConfig {
                channel: channel.clone(),
                datatype: datatype.to_string(),
                options,
            },
            codec_id,
        )?
        .with_context(|| {
            format!("no registered decoder '{codec_id}' supports datatype '{datatype}'")
        })
}

pub(super) fn open_encode_codec_session(
    codecs: &CodecManager,
    channel: &ChannelName,
    datatype: &str,
    codec_id: &str,
    options: CodecOptions,
) -> Result<Box<dyn CodecEncodeSession>> {
    codecs
        .open_encode_channel_with_codec_id(
            CodecChannelConfig {
                channel: channel.clone(),
                datatype: datatype.to_string(),
                options,
            },
            codec_id,
        )?
        .with_context(|| {
            format!("no registered encoder '{codec_id}' supports datatype '{datatype}'")
        })
}

#[derive(Clone)]
pub(super) struct EncodeSessionPool {
    inner: Arc<Mutex<EncodeSessionPoolInner>>,
}

struct EncodeSessionPoolInner {
    codecs: CodecManager,
    channel: ChannelName,
    element_datatype: String,
    codec_id: String,
    options: CodecOptions,
    sessions: HashMap<SourceId, Box<dyn CodecEncodeSession>>,
}

impl EncodeSessionPool {
    pub(super) fn new(
        codecs: CodecManager,
        channel: ChannelName,
        element_datatype: String,
        codec_id: String,
        options: CodecOptions,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(EncodeSessionPoolInner {
                codecs,
                channel,
                element_datatype,
                codec_id,
                options,
                sessions: HashMap::new(),
            })),
        }
    }

    pub(super) fn encode(&self, output: OutputFrame) -> Result<OutputFrame> {
        let mut inner = self
            .inner
            .lock()
            .expect("encode session pool mutex poisoned");
        if !inner.sessions.contains_key(&output.source) {
            let mut session = open_encode_codec_session(
                &inner.codecs,
                &inner.channel,
                &inner.element_datatype,
                &inner.codec_id,
                inner.options.clone(),
            )?;
            session.setup()?;
            inner.sessions.insert(output.source.clone(), session);
        }

        let named = NamedOutput {
            channel: output.channel.clone(),
            value: output.value,
        };
        let encoded = inner
            .sessions
            .get_mut(&output.source)
            .expect("session was just inserted or already existed")
            .encode(named)?;

        Ok(OutputFrame {
            channel: encoded.channel,
            source: output.source,
            value: encoded.value,
        })
    }

    pub(super) fn close_all(&self) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .expect("encode session pool mutex poisoned");
        let mut first_error = None;
        for (_, mut session) in std::mem::take(&mut inner.sessions) {
            if let Err(err) = session.close() {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
        if let Some(err) = first_error {
            Err(err)
        } else {
            Ok(())
        }
    }
}

pub(super) struct DecodeLoop {
    pub(super) port: ChannelName,
    pub(super) source: Arc<LossySampleBuffer<TimedSample<MessageFrame>>>,
    pub(super) receiver: LossySampleReceiver<TimedSample<MessageFrame>>,
    pub(super) target: Arc<LossySampleBuffer<TimedSample<NamedInput<MessageFrame>>>>,
    pub(super) session: Box<dyn CodecDecodeSession>,
    pub(super) algorithm_wake: Arc<AlgorithmWake>,
    pub(super) metrics: MetricsRegistry,
    pub(super) treatment: BufferTreatment,
    pub(super) freshness: Option<Duration>,
    pub(super) close_notify: Arc<Notify>,
    pub(super) close_requested: Arc<AtomicBool>,
}

pub(super) fn spawn_decode_loop(params: DecodeLoop) -> tokio::task::JoinHandle<()> {
    let DecodeLoop {
        port,
        source,
        mut receiver,
        target,
        mut session,
        algorithm_wake,
        metrics,
        treatment,
        freshness,
        close_notify,
        close_requested,
    } = params;

    tokio::spawn(async move {
        loop {
            if close_requested.load(Ordering::SeqCst) {
                break;
            }
            let mut processed = false;
            for sample in receiver.drain_available() {
                processed = true;
                let TimedSample {
                    value: frame,
                    observed_at,
                } = sample;
                let input = NamedInput {
                    channel: port.clone(),
                    value: frame,
                };
                let started_at = Instant::now();
                match session.decode(input) {
                    Ok(decoded) => {
                        metrics.record_stage_latency("decode", Some(&port), started_at.elapsed());
                        let byte_size = decoded.value.bytes.len();
                        let accepted = target.enqueue_with_size_after_cleanup(
                            TimedSample {
                                value: decoded,
                                observed_at,
                            },
                            byte_size,
                            |existing| stale_for_queue(existing, treatment, freshness),
                        );
                        if accepted {
                            algorithm_wake.trigger();
                        }
                    }
                    Err(err) => {
                        metrics.record_stage_latency("decode", Some(&port), started_at.elapsed());
                        tracing::warn!(channel = %port, error = ?err, "decode stage dropped invalid sample");
                    }
                }
            }
            if !processed {
                if close_requested.load(Ordering::SeqCst) {
                    break;
                }
                tokio::select! {
                    _ = source.notified() => {}
                    _ = close_notify.notified() => break,
                }
            }
        }
        if let Err(err) = session.close() {
            tracing::warn!(channel = %port, error = ?err, "decode codec session close failed");
        }
    })
}

pub(super) struct EncodeLoop {
    pub(super) port: ChannelName,
    pub(super) source: Arc<LossySampleBuffer<TimedSample<OutputFrame>>>,
    pub(super) receiver: LossySampleReceiver<TimedSample<OutputFrame>>,
    pub(super) target: Arc<LossySampleBuffer<TimedSample<OutputFrame>>>,
    pub(super) pool: EncodeSessionPool,
    pub(super) metrics: MetricsRegistry,
    pub(super) close_notify: Arc<Notify>,
    pub(super) close_requested: Arc<AtomicBool>,
}

pub(super) fn spawn_encode_loop(params: EncodeLoop) -> tokio::task::JoinHandle<()> {
    let EncodeLoop {
        port,
        source,
        mut receiver,
        target,
        pool,
        metrics,
        close_notify,
        close_requested,
    } = params;

    tokio::spawn(async move {
        loop {
            if close_requested.load(Ordering::SeqCst) {
                break;
            }
            let mut processed = false;
            let samples = receiver.drain_available();
            if let Some(sample) = samples.into_iter().last() {
                // Low-latency rule: encoding is the expensive boundary. If raw
                // frames have queued up, skip redundant older raw frames and
                // encode only the newest frame currently available. H.264 access
                // units produced after this point must remain ordered.
                processed = true;
                let TimedSample {
                    value: output,
                    observed_at,
                } = sample;
                let started_at = Instant::now();
                match pool.encode(output) {
                    Ok(encoded) => {
                        metrics.record_stage_latency("encode", Some(&port), started_at.elapsed());
                        let byte_size = encoded.value.bytes.len();
                        target.enqueue_with_size(
                            TimedSample {
                                value: encoded,
                                observed_at,
                            },
                            byte_size,
                        );
                    }
                    Err(err) => {
                        metrics.record_stage_latency("encode", Some(&port), started_at.elapsed());
                        tracing::warn!(channel = %port, error = ?err, "encode stage dropped invalid sample");
                    }
                }
            }
            if !processed {
                if close_requested.load(Ordering::SeqCst) {
                    break;
                }
                tokio::select! {
                    _ = source.notified() => {}
                    _ = close_notify.notified() => break,
                }
            }
        }
        if let Err(err) = pool.close_all() {
            tracing::warn!(channel = %port, error = ?err, "encode session pool close failed");
        }
    })
}

pub(super) fn spawn_output_publish_loop(
    port: ChannelName,
    source: Arc<LossySampleBuffer<TimedSample<OutputFrame>>>,
    mut receiver: LossySampleReceiver<TimedSample<OutputFrame>>,
    latch: OutputLatch,
    metrics: MetricsRegistry,
    close_notify: Arc<Notify>,
) {
    tokio::spawn(async move {
        loop {
            let mut processed = false;
            for sample in receiver.drain_available() {
                processed = true;
                let output = sample.value;
                let started_at = Instant::now();
                latch.publish(output);
                metrics.record_stage_latency("publish", Some(&port), started_at.elapsed());
                tracing::trace!(channel = %port, "published encoded sample to communication output latch");
            }
            if !processed {
                tokio::select! {
                    _ = source.notified() => {}
                    _ = close_notify.notified() => break,
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::Result;
    use bytes::Bytes;
    use kt_codecs::DatatypeCodec;

    #[derive(Default)]
    struct CountingCodec {
        next_id: Arc<AtomicUsize>,
    }

    impl DatatypeCodec for CountingCodec {
        fn codec_id(&self) -> &'static str {
            "test.counting"
        }

        fn datatype(&self) -> &'static str {
            "vendor/test_frame"
        }

        fn open_decode_channel(
            &self,
            _config: CodecChannelConfig,
        ) -> Result<Box<dyn CodecDecodeSession>> {
            Ok(Box::new(NoopDecodeSession))
        }

        fn open_encode_channel(
            &self,
            _config: CodecChannelConfig,
        ) -> Result<Box<dyn CodecEncodeSession>> {
            let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Box::new(CountingEncodeSession { id }))
        }
    }

    struct NoopDecodeSession;

    impl CodecDecodeSession for NoopDecodeSession {
        fn setup(&mut self) -> Result<()> {
            Ok(())
        }

        fn decode(&mut self, input: NamedInput<MessageFrame>) -> Result<NamedInput<MessageFrame>> {
            Ok(input)
        }

        fn close(&mut self) -> Result<()> {
            Ok(())
        }
    }

    struct CountingEncodeSession {
        id: usize,
    }

    impl CodecEncodeSession for CountingEncodeSession {
        fn setup(&mut self) -> Result<()> {
            Ok(())
        }

        fn encode(
            &mut self,
            output: NamedOutput<MessageFrame>,
        ) -> Result<NamedOutput<MessageFrame>> {
            let mut bytes = format!("session:{}:", self.id).into_bytes();
            bytes.extend_from_slice(&output.value.bytes);
            Ok(NamedOutput {
                channel: output.channel,
                value: MessageFrame::new(Bytes::from(bytes)),
            })
        }

        fn close(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn encode_session_pool_reuses_sessions_per_source_and_splits_sources() {
        let codec = Arc::new(CountingCodec::default()) as Arc<dyn DatatypeCodec>;
        let pool = EncodeSessionPool::new(
            CodecManager::with_codecs([codec]),
            ChannelName::from("vision"),
            "vendor/test_frame".to_string(),
            "test.counting".to_string(),
            CodecOptions::default(),
        );

        let source_a = SourceId::new("front_left").unwrap();
        let source_b = SourceId::new("front_right").unwrap();

        let a1 = pool
            .encode(OutputFrame {
                channel: ChannelName::from("vision"),
                source: source_a.clone(),
                value: MessageFrame::new(Bytes::from_static(b"a1")),
            })
            .unwrap();
        let a2 = pool
            .encode(OutputFrame {
                channel: ChannelName::from("vision"),
                source: source_a,
                value: MessageFrame::new(Bytes::from_static(b"a2")),
            })
            .unwrap();
        let b1 = pool
            .encode(OutputFrame {
                channel: ChannelName::from("vision"),
                source: source_b,
                value: MessageFrame::new(Bytes::from_static(b"b1")),
            })
            .unwrap();

        assert_eq!(a1.value.bytes, Bytes::from_static(b"session:1:a1"));
        assert_eq!(a2.value.bytes, Bytes::from_static(b"session:1:a2"));
        assert_eq!(b1.value.bytes, Bytes::from_static(b"session:2:b1"));
    }
}
