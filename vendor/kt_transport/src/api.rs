use std::{fmt, time::Instant};

use anyhow::{bail, Result};
use async_trait::async_trait;
use kt_common::{ChannelName, MessageFrame};

use crate::time_sync::ClockSyncSnapshot;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TransportKind {
    Http,
    KtShm,
    Webrtc,
    Ros1,
    Ros2,
    Dds,
    KtLan,
    KtWan,
}

impl TransportKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::KtShm => "kt_shm",
            Self::Webrtc => "webrtc",
            Self::Ros1 => "ros1",
            Self::Ros2 => "ros2",
            Self::Dds => "dds",
            Self::KtLan => "kt_lan",
            Self::KtWan => "kt_wan",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct DataTypeName(String);

impl DataTypeName {
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            bail!("datatype name must not be empty");
        }
        if trimmed.starts_with("[]") || trimmed.contains("[]") {
            bail!("DataTypeName must be a scalar datatype without [] multiplicity prefix");
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DataTypeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChannelShape {
    Single { datatype: DataTypeName },
    Multi { element_datatype: DataTypeName },
}

impl ChannelShape {
    pub fn from_datatype(datatype: &str) -> Result<Self> {
        let datatype = datatype.trim();
        if datatype.is_empty() {
            bail!("datatype must not be empty");
        }
        if let Some(element) = datatype.strip_prefix("[]") {
            if element.trim().is_empty() {
                bail!("array datatype missing element datatype after [] prefix");
            }
            if element.trim_start().starts_with("[]") || element.contains("[]") {
                bail!("nested or embedded datatype arrays are not supported");
            }
            return Ok(Self::Multi {
                element_datatype: DataTypeName::new(element)?,
            });
        }
        if datatype.starts_with('[') || datatype.contains("[]") {
            bail!("datatype arrays must use exactly one leading [] prefix");
        }
        Ok(Self::Single {
            datatype: DataTypeName::new(datatype)?,
        })
    }

    pub fn is_multi(&self) -> bool {
        matches!(self, Self::Multi { .. })
    }

    pub fn element_datatype(&self) -> &DataTypeName {
        match self {
            Self::Single { datatype } => datatype,
            Self::Multi { element_datatype } => element_datatype,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum WireShape {
    Element,
    Collection,
}

impl WireShape {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Element => "element",
            Self::Collection => "collection",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum SourceMapping {
    Default,
    Fixed(SourceId),
    GlobCapture,
    Payload,
}

impl SourceMapping {
    pub fn fixed(value: impl Into<String>) -> Result<Self> {
        Ok(Self::Fixed(SourceId::new(value)?))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct SourceId(String);

impl SourceId {
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            bail!("source id must not be empty");
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl TryFrom<&str> for SourceId {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self> {
        Self::new(value)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ServicePattern {
    Exact(String),
    Glob { prefix: String, suffix: String },
}

impl ServicePattern {
    pub fn parse(service: &str) -> Result<Self> {
        let service = service.trim();
        if service.is_empty() {
            bail!("service must not be empty");
        }
        let wildcard_count = service.matches('*').count();
        match wildcard_count {
            0 => Ok(Self::Exact(service.to_string())),
            1 => {
                let (prefix, suffix_with_star) = service
                    .split_once('*')
                    .expect("wildcard count already checked");
                Ok(Self::Glob {
                    prefix: prefix.to_string(),
                    suffix: suffix_with_star.to_string(),
                })
            }
            _ => bail!("service glob must contain at most one '*': {service}"),
        }
    }

    pub fn matches(&self, service: &str) -> bool {
        match self {
            Self::Exact(exact) => exact == service,
            Self::Glob { prefix, suffix } => {
                service.starts_with(prefix)
                    && service.ends_with(suffix)
                    && service.len() >= prefix.len() + suffix.len()
            }
        }
    }

    pub fn source_id_for(&self, service: &str) -> Result<SourceId> {
        match self {
            Self::Exact(_) => SourceId::new("default"),
            Self::Glob { prefix, suffix } => {
                if !self.matches(service) {
                    bail!("service '{service}' does not match glob pattern");
                }
                let capture_end = service.len() - suffix.len();
                SourceId::new(&service[prefix.len()..capture_end])
            }
        }
    }

    pub fn service_for_source(&self, source: &SourceId) -> Result<String> {
        match self {
            Self::Exact(service) => Ok(service.clone()),
            Self::Glob { prefix, suffix } => {
                if source.as_str().contains('*') {
                    bail!("source id must not contain '*' for service templating");
                }
                Ok(format!("{prefix}{}{suffix}", source.as_str()))
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceMeta {
    pub label: Option<String>,
    pub endpoint: Option<String>,
    pub clock: Option<ClockSyncSnapshot>,
    pub received_unix_ns: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct SourceSample<T> {
    pub source: SourceId,
    pub value: T,
    pub observed_at: Instant,
    pub meta: SourceMeta,
}

impl<T> SourceSample<T> {
    pub fn new(source: SourceId, value: T) -> Self {
        Self {
            source,
            value,
            observed_at: Instant::now(),
            meta: SourceMeta::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ElementFrame {
    pub channel: ChannelName,
    pub source: SourceId,
    pub element_datatype: DataTypeName,
    pub frame: MessageFrame,
    pub observed_at: Instant,
}

impl ElementFrame {
    pub fn new(
        channel: ChannelName,
        source: SourceId,
        element_datatype: DataTypeName,
        frame: MessageFrame,
    ) -> Self {
        Self {
            channel,
            source,
            element_datatype,
            frame,
            observed_at: Instant::now(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum TransportSamples {
    Single(MessageFrame),
    Multi(Vec<SourceSample<MessageFrame>>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransportHealth {
    Connected,
    Disconnected { reason: Option<String> },
    Degraded { reason: String },
}

#[derive(Clone, Debug)]
pub enum TransportEvent {
    Sample {
        channel: ChannelName,
        source: SourceId,
        frame: MessageFrame,
        observed_at: Instant,
    },
    SourceDiscovered {
        channel: ChannelName,
        source: SourceId,
        meta: SourceMeta,
    },
    SourceRemoved {
        channel: ChannelName,
        source: SourceId,
    },
    Health {
        channel: ChannelName,
        source: Option<SourceId>,
        status: TransportHealth,
    },
}

#[derive(Clone)]
pub struct TransportEventSink {
    sender: tokio::sync::mpsc::UnboundedSender<TransportEvent>,
}

impl TransportEventSink {
    pub fn new(sender: tokio::sync::mpsc::UnboundedSender<TransportEvent>) -> Self {
        Self { sender }
    }

    pub fn emit(&self, event: TransportEvent) -> Result<()> {
        self.sender
            .send(event)
            .map_err(|_| anyhow::anyhow!("transport event receiver dropped"))
    }
}

#[derive(Clone, Debug)]
pub struct TransportBinding {
    pub channel: ChannelName,
    pub shape: ChannelShape,
    pub wire_shape: WireShape,
    pub source_mapping: SourceMapping,
    pub service: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct TransportBindingSet {
    pub bindings: Vec<TransportBinding>,
}

#[async_trait]
pub trait TransportAdapter: Send {
    fn kind(&self) -> TransportKind;

    async fn start(
        &mut self,
        bindings: TransportBindingSet,
        events: TransportEventSink,
    ) -> Result<()>;

    async fn publish(&self, channel: &ChannelName, samples: TransportSamples) -> Result<()>;

    async fn stop(&mut self) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_shape_is_derived_from_datatype_prefix() {
        assert_eq!(
            ChannelShape::from_datatype("kt/vision/image_sample").unwrap(),
            ChannelShape::Single {
                datatype: DataTypeName::new("kt/vision/image_sample").unwrap()
            }
        );
        assert_eq!(
            ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap(),
            ChannelShape::Multi {
                element_datatype: DataTypeName::new("kt/vision/image_sample").unwrap()
            }
        );
        assert!(ChannelShape::from_datatype("").is_err());
        assert!(ChannelShape::from_datatype("[]").is_err());
        assert!(ChannelShape::from_datatype("[][]kt/vision/image_sample").is_err());
        assert!(ChannelShape::from_datatype("kt/vision/[]image_sample").is_err());
    }

    #[test]
    fn source_id_rejects_empty_values() {
        assert_eq!(SourceId::new("front_left").unwrap().as_str(), "front_left");
        assert!(SourceId::new(" ").is_err());
    }

    #[test]
    fn event_sink_emits_events() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = TransportEventSink::new(tx);
        sink.emit(TransportEvent::SourceRemoved {
            channel: ChannelName::from("vision"),
            source: SourceId::new("front_left").unwrap(),
        })
        .unwrap();
        let event = rx.try_recv().unwrap();
        assert!(matches!(event, TransportEvent::SourceRemoved { .. }));
    }

    #[test]
    fn service_pattern_parses_globs_and_extracts_source_id() {
        assert!(ServicePattern::parse("kt/video/front_left").is_ok());
        assert!(ServicePattern::parse("kt/video/*").is_ok());
        assert!(ServicePattern::parse("kt/*/camera/*").is_err());

        let pattern = ServicePattern::parse("kt/video/*/image").unwrap();
        assert!(pattern.matches("kt/video/front_left/image"));
        assert!(!pattern.matches("kt/audio/front_left/image"));
        assert_eq!(
            pattern
                .source_id_for("kt/video/front_left/image")
                .unwrap()
                .as_str(),
            "front_left"
        );
        assert_eq!(
            pattern
                .service_for_source(&SourceId::new("front_left").unwrap())
                .unwrap(),
            "kt/video/front_left/image"
        );
        assert!(pattern.source_id_for("kt/video//image").is_err());
    }
}
