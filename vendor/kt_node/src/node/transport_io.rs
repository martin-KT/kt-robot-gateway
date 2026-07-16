use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{bail, Result};
use async_trait::async_trait;
use bytes::Bytes;
use kt_common::{ChannelName, MessageFrame, NamedInput};
use kt_transport::{
    api::{SourceId, SourceMeta, SourceSample},
    http::HttpChannelHandler,
    kt_lan::KtLanChannelHandler,
    kt_shm::KtShmChannelHandler,
};

use crate::buffer::{BufferTreatment, LossySampleBuffer, MultiSourceBuffer};

use kt_codecs::{CodecChannelConfig, CodecDecodeSession, CodecManager, CodecOptions};

use super::{
    pipeline::stale_for_queue, AlgorithmWake, MetricsRegistry, OutputLatch, SourceInputFrame,
    TimedSample,
};

#[derive(Clone)]
pub(super) struct DecodeSessionPool {
    inner: Arc<Mutex<DecodeSessionPoolInner>>,
}

struct DecodeSessionPoolInner {
    codecs: CodecManager,
    channel: ChannelName,
    element_datatype: String,
    codec_id: String,
    sessions: HashMap<SourceId, Box<dyn CodecDecodeSession>>,
}

impl DecodeSessionPool {
    pub(super) fn new(
        codecs: CodecManager,
        channel: ChannelName,
        element_datatype: String,
        codec_id: String,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(DecodeSessionPoolInner {
                codecs,
                channel,
                element_datatype,
                codec_id,
                sessions: HashMap::new(),
            })),
        }
    }

    pub(super) fn decode(
        &self,
        source: SourceId,
        frame: MessageFrame,
    ) -> Result<NamedInput<MessageFrame>> {
        let mut inner = self
            .inner
            .lock()
            .expect("decode session pool mutex poisoned");
        if !inner.sessions.contains_key(&source) {
            let mut session = inner
                .codecs
                .open_decode_channel_with_codec_id(
                    CodecChannelConfig {
                        channel: inner.channel.clone(),
                        datatype: inner.element_datatype.clone(),
                        options: CodecOptions::default(),
                    },
                    &inner.codec_id,
                )?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "no registered decoder '{}' supports datatype '{}'",
                        inner.codec_id,
                        inner.element_datatype
                    )
                })?;
            session.setup()?;
            inner.sessions.insert(source.clone(), session);
        }

        let channel = inner.channel.clone();
        inner
            .sessions
            .get_mut(&source)
            .expect("session was just inserted or already existed")
            .decode(NamedInput {
                channel,
                value: frame,
            })
    }

    pub(super) fn close_source(&self, source: &SourceId) -> Result<bool> {
        let mut inner = self
            .inner
            .lock()
            .expect("decode session pool mutex poisoned");
        if let Some(mut session) = inner.sessions.remove(source) {
            session.close()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub(super) fn close_all(&self) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .expect("decode session pool mutex poisoned");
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

#[derive(Clone)]
pub(super) enum InputIngress {
    Direct {
        buffer: Arc<LossySampleBuffer<TimedSample<NamedInput<MessageFrame>>>>,
        treatment: BufferTreatment,
        freshness: Option<Duration>,
        algorithm_wake: Arc<AlgorithmWake>,
    },
    Codec {
        buffer: Arc<LossySampleBuffer<TimedSample<MessageFrame>>>,
        treatment: BufferTreatment,
        freshness: Option<Duration>,
    },
    Multi {
        decode_pool: Option<DecodeSessionPool>,
        buffer: Arc<MultiSourceBuffer<TimedSample<SourceInputFrame>>>,
        treatment: BufferTreatment,
        freshness: Option<Duration>,
        algorithm_wake: Arc<AlgorithmWake>,
    },
}

#[derive(Clone)]
pub(super) struct NodeTransportHandler {
    pub(super) raw_inputs: Arc<HashMap<ChannelName, InputIngress>>,
    pub(super) latch: OutputLatch,
    pub(super) metrics: MetricsRegistry,
}

#[async_trait]
impl HttpChannelHandler for NodeTransportHandler {
    async fn handle_input(
        &self,
        port: ChannelName,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        let started_at = Instant::now();
        let Some(buffer) = self.raw_inputs.get(&port) else {
            bail!("no raw input buffer configured for channel '{}'", port);
        };
        match buffer {
            InputIngress::Direct {
                buffer,
                treatment,
                freshness,
                algorithm_wake,
            } => {
                let byte_size = frame.bytes.len();
                let sample = TimedSample::now(NamedInput {
                    channel: port.clone(),
                    value: frame,
                });
                let accepted =
                    buffer.enqueue_with_size_after_cleanup(sample, byte_size, |existing| {
                        stale_for_queue(existing, *treatment, *freshness)
                    });
                if accepted {
                    algorithm_wake.trigger();
                }
            }
            InputIngress::Multi { .. } => {
                let byte_size = frame.bytes.len();
                let source = SourceId::new("default").expect("static source id is valid");
                let accepted = self.enqueue_multi(
                    port.clone(),
                    source,
                    frame,
                    byte_size,
                    SourceMeta::default(),
                )?;
                if accepted {
                    if let InputIngress::Multi { algorithm_wake, .. } = buffer {
                        algorithm_wake.trigger();
                    }
                }
            }
            InputIngress::Codec {
                buffer,
                treatment,
                freshness,
            } => {
                let byte_size = frame.bytes.len();
                let sample = TimedSample::now(frame);
                buffer.enqueue_with_size_after_cleanup(sample, byte_size, |existing| {
                    stale_for_queue(existing, *treatment, *freshness)
                });
            }
        }
        self.metrics
            .record_stage_latency("receive", Some(&port), started_at.elapsed());
        Ok(None)
    }

    fn get_output(&self, port: &ChannelName) -> Option<Bytes> {
        self.latch.get(port)
    }
}

#[async_trait]
impl KtLanChannelHandler for NodeTransportHandler {
    async fn handle_lan_input(
        &self,
        port: ChannelName,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        <Self as HttpChannelHandler>::handle_input(self, port, frame).await
    }

    async fn handle_lan_input_from(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        <Self as KtShmChannelHandler>::handle_input_from(self, port, source, frame).await
    }

    async fn handle_lan_input_from_with_meta(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
        meta: SourceMeta,
    ) -> Result<Option<ChannelName>> {
        self.handle_multi_input_from(port, source, frame, meta)
            .await
    }

    fn get_lan_output(&self, port: &ChannelName) -> Option<Bytes> {
        self.latch.get(port)
    }

    fn lan_output_changed(&self) -> Arc<tokio::sync::Notify> {
        self.latch.changed()
    }
}

impl NodeTransportHandler {
    fn enqueue_multi(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
        byte_size: usize,
        meta: SourceMeta,
    ) -> Result<bool> {
        let Some(InputIngress::Multi {
            decode_pool,
            buffer,
            treatment,
            freshness,
            ..
        }) = self.raw_inputs.get(&port)
        else {
            bail!("no multi input buffer configured for channel '{}'", port);
        };

        let decoded = if let Some(pool) = decode_pool {
            pool.decode(source.clone(), frame)?
        } else {
            NamedInput {
                channel: port,
                value: frame,
            }
        };
        let decoded_size = decoded.value.bytes.len().max(byte_size);
        Ok(buffer.enqueue_with_size_after_cleanup(
            source,
            TimedSample {
                value: SourceInputFrame {
                    input: decoded,
                    meta,
                },
                observed_at: Instant::now(),
            },
            decoded_size,
            |existing| stale_for_queue(existing, *treatment, *freshness),
        ))
    }
}

#[async_trait]
impl KtShmChannelHandler for NodeTransportHandler {
    async fn handle_input(
        &self,
        port: ChannelName,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        <Self as HttpChannelHandler>::handle_input(self, port, frame).await
    }

    async fn handle_input_from(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        self.handle_multi_input_from(port, source, frame, SourceMeta::default())
            .await
    }

    async fn handle_input_from_with_meta(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
        meta: SourceMeta,
    ) -> Result<Option<ChannelName>> {
        self.handle_multi_input_from(port, source, frame, meta)
            .await
    }

    async fn handle_source_removed(&self, port: ChannelName, source: SourceId) -> Result<()> {
        if let Some(InputIngress::Multi {
            decode_pool,
            buffer,
            ..
        }) = self.raw_inputs.get(&port)
        {
            buffer.remove_source(&source);
            if let Some(pool) = decode_pool {
                pool.close_source(&source)?;
            }
        }
        Ok(())
    }

    fn get_output(&self, port: &ChannelName) -> Option<Bytes> {
        <Self as HttpChannelHandler>::get_output(self, port)
    }

    fn get_output_from(&self, port: &ChannelName, source: &SourceId) -> Option<Bytes> {
        self.latch.get_from(port, source)
    }

    fn get_outputs(&self, port: &ChannelName) -> Vec<SourceSample<Bytes>> {
        self.latch.get_all(port)
    }
}

impl NodeTransportHandler {
    async fn handle_multi_input_from(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
        meta: SourceMeta,
    ) -> Result<Option<ChannelName>> {
        let started_at = Instant::now();
        let Some(buffer) = self.raw_inputs.get(&port) else {
            bail!("no raw input buffer configured for channel '{}'", port);
        };
        match buffer {
            InputIngress::Multi { algorithm_wake, .. } => {
                let byte_size = frame.bytes.len();
                let accepted = self.enqueue_multi(port.clone(), source, frame, byte_size, meta)?;
                if accepted {
                    algorithm_wake.trigger();
                }
                self.metrics
                    .record_stage_latency("receive", Some(&port), started_at.elapsed());
                Ok(None)
            }
            _ => <Self as HttpChannelHandler>::handle_input(self, port, frame).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::buffer::BufferOptions;
    use anyhow::Result;
    use kt_codecs::{CodecEncodeSession, DatatypeCodec};
    use kt_common::ChannelName;
    use kt_common::NamedOutput;

    #[derive(Default)]
    struct CountingCodec {
        next_id: Arc<AtomicUsize>,
        closes: Arc<AtomicUsize>,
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
            let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Box::new(CountingDecodeSession {
                id,
                closes: self.closes.clone(),
            }))
        }

        fn open_encode_channel(
            &self,
            _config: CodecChannelConfig,
        ) -> Result<Box<dyn CodecEncodeSession>> {
            Ok(Box::new(NoopEncodeSession))
        }
    }

    struct CountingDecodeSession {
        id: usize,
        closes: Arc<AtomicUsize>,
    }

    impl CodecDecodeSession for CountingDecodeSession {
        fn setup(&mut self) -> Result<()> {
            Ok(())
        }

        fn decode(&mut self, input: NamedInput<MessageFrame>) -> Result<NamedInput<MessageFrame>> {
            let mut bytes = format!("session:{}:", self.id).into_bytes();
            bytes.extend_from_slice(&input.value.bytes);
            Ok(NamedInput {
                channel: input.channel,
                value: MessageFrame::new(Bytes::from(bytes)),
            })
        }

        fn close(&mut self) -> Result<()> {
            self.closes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct NoopEncodeSession;

    impl CodecEncodeSession for NoopEncodeSession {
        fn setup(&mut self) -> Result<()> {
            Ok(())
        }

        fn encode(
            &mut self,
            output: NamedOutput<MessageFrame>,
        ) -> Result<NamedOutput<MessageFrame>> {
            Ok(output)
        }

        fn close(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn decode_session_pool_reuses_sessions_per_source_and_splits_sources() {
        let codec = Arc::new(CountingCodec::default()) as Arc<dyn DatatypeCodec>;
        let pool = DecodeSessionPool::new(
            CodecManager::with_codecs([codec]),
            ChannelName::from("vision"),
            "vendor/test_frame".to_string(),
            "test.counting".to_string(),
        );

        let source_a = SourceId::new("front_left").unwrap();
        let source_b = SourceId::new("front_right").unwrap();

        let a1 = pool
            .decode(
                source_a.clone(),
                MessageFrame::new(Bytes::from_static(b"a1")),
            )
            .unwrap();
        let a2 = pool
            .decode(source_a, MessageFrame::new(Bytes::from_static(b"a2")))
            .unwrap();
        let b1 = pool
            .decode(source_b, MessageFrame::new(Bytes::from_static(b"b1")))
            .unwrap();

        assert_eq!(&a1.value.bytes[..], b"session:1:a1");
        assert_eq!(&a2.value.bytes[..], b"session:1:a2");
        assert_eq!(&b1.value.bytes[..], b"session:2:b1");
    }

    #[tokio::test]
    async fn source_removal_drops_multi_buffer_and_closes_decode_session() {
        let codec = CountingCodec::default();
        let closes = codec.closes.clone();
        let codec = Arc::new(codec) as Arc<dyn DatatypeCodec>;
        let pool = DecodeSessionPool::new(
            CodecManager::with_codecs([codec]),
            ChannelName::from("vision"),
            "vendor/test_frame".to_string(),
            "test.counting".to_string(),
        );
        let buffer = Arc::new(MultiSourceBuffer::new(BufferOptions::new(
            4,
            BufferTreatment::DropOld,
        )));
        let source = SourceId::new("front_left").unwrap();
        let handler = NodeTransportHandler {
            raw_inputs: Arc::new(HashMap::from([(
                ChannelName::from("vision"),
                InputIngress::Multi {
                    decode_pool: Some(pool.clone()),
                    buffer: buffer.clone(),
                    treatment: BufferTreatment::DropOld,
                    freshness: None,
                    algorithm_wake: Arc::new(AlgorithmWake::default()),
                },
            )])),
            latch: OutputLatch::default(),
            metrics: MetricsRegistry::for_tests(),
        };

        handler
            .handle_input_from(
                ChannelName::from("vision"),
                source.clone(),
                MessageFrame::new(Bytes::from_static(b"frame")),
            )
            .await
            .unwrap();
        assert_eq!(buffer.source_count(), 1);

        handler
            .handle_source_removed(ChannelName::from("vision"), source)
            .await
            .unwrap();

        assert_eq!(buffer.source_count(), 0);
        assert_eq!(closes.load(Ordering::SeqCst), 1);
    }
}
