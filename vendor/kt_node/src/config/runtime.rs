use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

pub const RUNTIME_SCHEMA_VERSION: &str = "4";

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeConfig {
    #[serde(rename = "schemaVersion")]
    pub schema_version: String,
    pub id: String,
    pub package: String,
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub execution: Option<RuntimeNodeExecution>,
    #[serde(default)]
    pub transport: BTreeMap<String, RuntimeTransportRuntime>,
    #[serde(default, rename = "channelDefaults")]
    pub channel_defaults: Vec<RuntimeChannelPolicyRule>,
    #[serde(default, rename = "channelOverrides")]
    pub channel_overrides: BTreeMap<String, RuntimeChannelPolicy>,
}

impl RuntimeConfig {
    pub fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path)?;
        let runtime: Self = serde_json::from_str(&text)?;
        runtime.validate()?;
        Ok(runtime)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.schema_version != RUNTIME_SCHEMA_VERSION {
            anyhow::bail!(
                "unsupported runtime schemaVersion '{}'; expected '{}'",
                self.schema_version,
                RUNTIME_SCHEMA_VERSION
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeTransportRuntime {
    #[serde(default)]
    pub bind: Option<RuntimeTransportBind>,
    #[serde(default)]
    pub routes: BTreeMap<String, RuntimeTransportRoute>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeTransportBind {
    #[serde(default = "default_interface")]
    pub interface: String,
    pub port: u16,
    #[serde(default)]
    pub tls: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeTransportRoute {
    #[serde(default)]
    pub mode: Option<RuntimeCommunicationMode>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub addr: Option<String>,
    #[serde(default, rename = "subscriberBufferSize")]
    pub subscriber_buffer_size: Option<usize>,
    #[serde(default, rename = "maxSampleSize")]
    pub max_sample_size: Option<usize>,
    #[serde(default, rename = "publishDuplicates")]
    pub publish_duplicates: bool,
    #[serde(default, rename = "pollIntervalMs")]
    pub poll_interval_ms: Option<u64>,
    #[serde(default, rename = "discoveryIntervalMs")]
    pub discovery_interval_ms: Option<u64>,
    #[serde(default)]
    pub wire: Option<RuntimeRouteWire>,
    #[serde(default)]
    pub source: Option<RuntimeRouteSource>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeRouteWire {
    #[serde(default)]
    pub shape: Option<RuntimeWireShape>,
    #[serde(default)]
    pub channel: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeWireShape {
    Element,
    Collection,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeRouteSource {
    #[serde(default)]
    pub from: Option<RuntimeSourceFrom>,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSourceFrom {
    Default,
    Fixed,
    GlobCapture,
    Payload,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RuntimeChannelPolicyRule {
    #[serde(default)]
    pub r#match: RuntimeChannelSelector,
    #[serde(default)]
    pub timing: Option<RuntimeTiming>,
    #[serde(default)]
    pub buffer: Option<RuntimeBuffer>,
    #[serde(default)]
    pub codec: Option<RuntimeCodecPolicy>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RuntimeChannelSelector {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub transport: Option<RuntimeTransportKind>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RuntimeChannelPolicy {
    #[serde(default)]
    pub timing: Option<RuntimeTiming>,
    #[serde(default)]
    pub buffer: Option<RuntimeBuffer>,
    #[serde(default)]
    pub codec: Option<RuntimeCodecPolicy>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RuntimeCodecPolicy {
    #[serde(default)]
    pub decode: Option<RuntimeCodecMode>,
    #[serde(default)]
    pub encode: Option<RuntimeCodecMode>,
    #[serde(default)]
    pub options: Option<RuntimeCodecOptions>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RuntimeCodecOptions {
    #[serde(default, rename = "h264BitrateBps")]
    pub h264_bitrate_bps: Option<i64>,
    #[serde(default, rename = "h264KeyframeIntervalFrames")]
    pub h264_keyframe_interval_frames: Option<i32>,
    #[serde(default, rename = "h264Fps")]
    pub h264_fps: Option<u32>,
    #[serde(default, rename = "h264Preset")]
    pub h264_preset: Option<String>,
    #[serde(default, rename = "h264Tune")]
    pub h264_tune: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeCodecMode {
    Auto,
    Passthrough,
    Required,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeTransportKind {
    Http,
    Webrtc,
    Ros1,
    Ros2,
    Dds,
    KtShm,
    KtLan,
    KtWan,
}

impl RuntimeTransportKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Webrtc => "webrtc",
            Self::Ros1 => "ros1",
            Self::Ros2 => "ros2",
            Self::Dds => "dds",
            Self::KtShm => "kt_shm",
            Self::KtLan => "kt_lan",
            Self::KtWan => "kt_wan",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeCommunicationMode {
    Server,
    Client,
    Publisher,
    Subscriber,
    Requester,
    Responder,
    Publish,
    Subscribe,
}

impl RuntimeCommunicationMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Client => "client",
            Self::Publisher => "publisher",
            Self::Subscriber => "subscriber",
            Self::Requester => "requester",
            Self::Responder => "responder",
            Self::Publish => "publish",
            Self::Subscribe => "subscribe",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeTiming {
    #[serde(default, rename = "frequencyHz")]
    pub frequency_hz: Option<f64>,
    #[serde(default, rename = "maxLatencyMs")]
    pub max_latency_ms: Option<u64>,
    #[serde(default, rename = "timeoutMs")]
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeNodeExecution {
    #[serde(default)]
    pub algorithm: Option<RuntimeAlgorithmExecution>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeAlgorithmExecution {
    #[serde(default)]
    pub mode: Option<RuntimeAlgorithmMode>,
    #[serde(default, rename = "frequencyHz")]
    pub frequency_hz: Option<f64>,
    #[serde(default, rename = "missedTickPolicy")]
    pub missed_tick_policy: Option<RuntimeMissedTickPolicy>,
    #[serde(default, rename = "overrunPolicy")]
    pub overrun_policy: Option<RuntimeOverrunPolicy>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeAlgorithmMode {
    EventDriven,
    FixedRate,
}

impl RuntimeAlgorithmMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EventDriven => "event_driven",
            Self::FixedRate => "fixed_rate",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMissedTickPolicy {
    Skip,
}

impl RuntimeMissedTickPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeOverrunPolicy {
    Skip,
}

impl RuntimeOverrunPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeBuffer {
    #[serde(default = "default_capacity")]
    pub capacity: usize,
    #[serde(default = "default_treatment")]
    pub treatment: RuntimeBufferTreatment,
    #[serde(default, rename = "freshnessMs")]
    pub freshness_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeBufferTreatment {
    DropOld,
    DropNew,
    Latch,
}

impl RuntimeBufferTreatment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DropOld => "drop_old",
            Self::DropNew => "drop_new",
            Self::Latch => "latch",
        }
    }
}

impl Default for RuntimeBuffer {
    fn default() -> Self {
        Self {
            capacity: default_capacity(),
            treatment: default_treatment(),
            freshness_ms: None,
        }
    }
}

fn default_interface() -> String {
    "127.0.0.1".to_string()
}

fn default_capacity() -> usize {
    1
}

fn default_treatment() -> RuntimeBufferTreatment {
    RuntimeBufferTreatment::DropOld
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn runtime_config_from_path_parses_grouped_http_transport_and_defaults() {
        let path = std::env::temp_dir().join(format!(
            "kt-runtime-test-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &path,
            r#"{
              "schemaVersion": "4",
              "id": "node",
              "package": "package.ktm.json",
              "transport": {
                "http": {
                  "bind": { "port": 8080 },
                  "routes": {
                    "in": { "path": "/in", "method": "POST" }
                  }
                }
              }
            }"#,
        )
        .unwrap();

        let runtime = RuntimeConfig::from_path(&path).unwrap();
        fs::remove_file(path).unwrap();

        assert_eq!(runtime.id, "node");
        let http = runtime.transport.get("http").unwrap();
        assert_eq!(http.bind.as_ref().unwrap().interface, "127.0.0.1");
        assert_eq!(http.bind.as_ref().unwrap().port, 8080);
        assert_eq!(http.routes.get("in").unwrap().path.as_deref(), Some("/in"));
        assert_eq!(
            http.routes.get("in").unwrap().method.as_deref(),
            Some("POST")
        );
    }

    #[test]
    fn runtime_config_from_path_rejects_missing_or_unsupported_schema_version() {
        let missing_path = std::env::temp_dir().join(format!(
            "kt-runtime-missing-schema-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &missing_path,
            r#"{
              "id": "node",
              "package": "package.ktm.json",
              "transport": {}
            }"#,
        )
        .unwrap();
        let missing_err = RuntimeConfig::from_path(&missing_path).unwrap_err();
        fs::remove_file(missing_path).unwrap();
        assert!(missing_err.to_string().contains("schemaVersion"));

        let unsupported_path = std::env::temp_dir().join(format!(
            "kt-runtime-unsupported-schema-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &unsupported_path,
            r#"{
              "schemaVersion": "3",
              "id": "node",
              "package": "package.ktm.json",
              "transport": {}
            }"#,
        )
        .unwrap();
        let unsupported_err = RuntimeConfig::from_path(&unsupported_path).unwrap_err();
        fs::remove_file(unsupported_path).unwrap();
        assert!(unsupported_err
            .to_string()
            .contains("unsupported runtime schemaVersion"));
    }

    #[test]
    fn runtime_buffer_defaults_to_drop_old_capacity_one() {
        let buffer: RuntimeBuffer = serde_json::from_value(json!({})).unwrap();

        assert_eq!(buffer.capacity, 1);
        assert_eq!(buffer.treatment, RuntimeBufferTreatment::DropOld);
        assert_eq!(buffer.freshness_ms, None);
    }

    #[test]
    fn latch_buffer_deserializes_with_freshness_but_runtime_later_ignores_it() {
        let buffer: RuntimeBuffer = serde_json::from_value(json!({
            "capacity": 99,
            "treatment": "latch",
            "freshnessMs": 123
        }))
        .unwrap();

        assert_eq!(buffer.capacity, 99);
        assert_eq!(buffer.treatment, RuntimeBufferTreatment::Latch);
        assert_eq!(buffer.freshness_ms, Some(123));
    }

    #[test]
    fn missed_tick_and_overrun_policies_are_skip_only() {
        let execution: RuntimeAlgorithmExecution = serde_json::from_value(json!({
            "mode": "fixed_rate",
            "frequencyHz": 30.0,
            "missedTickPolicy": "skip",
            "overrunPolicy": "skip"
        }))
        .unwrap();

        assert_eq!(execution.mode, Some(RuntimeAlgorithmMode::FixedRate));
        assert_eq!(execution.frequency_hz, Some(30.0));
        assert_eq!(
            execution.missed_tick_policy,
            Some(RuntimeMissedTickPolicy::Skip)
        );
        assert_eq!(execution.overrun_policy, Some(RuntimeOverrunPolicy::Skip));

        assert!(serde_json::from_value::<RuntimeAlgorithmExecution>(json!({
            "missedTickPolicy": "coalesce_latest"
        }))
        .is_err());
        assert!(serde_json::from_value::<RuntimeAlgorithmExecution>(json!({
            "overrunPolicy": "queue"
        }))
        .is_err());
    }

    #[test]
    fn runtime_transport_and_algorithm_modes_reject_unknown_values() {
        assert!(serde_json::from_value::<RuntimeTransportKind>(json!("space_magic")).is_err());
        assert!(serde_json::from_value::<RuntimeAlgorithmMode>(json!("cronish")).is_err());
        assert!(
            serde_json::from_value::<RuntimeBufferTreatment>(json!("overwrite_random")).is_err()
        );
    }

    #[test]
    fn enum_as_str_values_match_schema_strings() {
        assert_eq!(RuntimeTransportKind::Http.as_str(), "http");
        assert_eq!(RuntimeTransportKind::KtShm.as_str(), "kt_shm");
        assert_eq!(RuntimeCommunicationMode::Server.as_str(), "server");
        assert_eq!(RuntimeAlgorithmMode::EventDriven.as_str(), "event_driven");
        assert_eq!(RuntimeMissedTickPolicy::Skip.as_str(), "skip");
        assert_eq!(RuntimeOverrunPolicy::Skip.as_str(), "skip");
        assert_eq!(RuntimeBufferTreatment::DropOld.as_str(), "drop_old");
        assert_eq!(RuntimeBufferTreatment::DropNew.as_str(), "drop_new");
        assert_eq!(RuntimeBufferTreatment::Latch.as_str(), "latch");
    }
}
