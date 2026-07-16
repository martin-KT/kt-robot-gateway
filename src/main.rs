pub mod recording;
mod self_test;

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, Context, Result};
use kt_common::MessageFrame;
use kt_messages::{
    common::element_array::{self, ElementArrayItem},
    motor::motor_sample,
    observability::node_metrics,
    proprioception::proprioception_sample,
    vision::vision_sample,
};
use kt_node::RunOptions;
use kt_transport::api::{SourceMeta, SourceSample};
use recording::{Recorder, RecorderConfig};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

const VISION: &str = "vision";
const METRICS_IN: &str = "metrics_in";
const PROPRIOCEPTION_IN: &str = "proprioception_in";
const LOCOMOTION_IN: &str = "locomotion";
const VIDEO: &str = "video";
const VIDEO_LAN: &str = "video_lan";
const METRICS: &str = "metrics";
const METRICS_LAN: &str = "metrics_lan";
const LOCOMOTION_COMMAND: &str = "locomotion_command";
const MOTOR_COMMAND: &str = "motor_command";
const PROPRIOCEPTION: &str = "proprioception";
const STATUS: &str = "status";
const RECORDING_CONTROL: &str = "recording_control";
const RECORDING_START: &str = "recording_start";
const RECORDING_STOP: &str = "recording_stop";
const RECORDING_DELETE: &str = "recording_delete";
const RECORDING_STATUS: &str = "recording_status";
const RECORDINGS: &str = "recordings";
const PLAYBACK_CONTROL: &str = "playback_control";
const PLAYBACK_RUN: &str = "playback_run";
const PLAYBACK_STOP: &str = "playback_stop";
const PLAYBACK_STATUS: &str = "playback_status";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum GatewayMode {
    Live,
    Playback,
}

impl GatewayMode {
    fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "live" => Ok(Self::Live),
            "playback" => Ok(Self::Playback),
            other => bail!("unsupported robot driver mode '{other}'; expected live or playback"),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Playback => "playback",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct RecordingControlRequest {
    enabled: Option<bool>,
    action: Option<String>,
    duration_seconds: Option<f64>,
    duration_secs: Option<f64>,
    output_dir: Option<PathBuf>,
    label: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct RecordingDeleteRequest {
    id: String,
}

#[derive(Clone, Debug, Serialize)]
struct RecordingCatalogRecord {
    default_output_root: String,
    recordings: Vec<RecordingSummary>,
}

#[derive(Clone, Debug, Serialize)]
struct RecordingSummary {
    id: String,
    path: String,
    metadata_path: String,
    payload_path: String,
    sample_count: usize,
    payload_bytes: u64,
    modified_unix_ns: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct PlaybackControlRequest {
    action: Option<String>,
    id: Option<String>,
    speed: Option<f64>,
    loop_playback: Option<bool>,
    timing: Option<String>,
    start_offset_seconds: Option<f64>,
    end_offset_seconds: Option<f64>,
    channels: Option<Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PlaybackTiming {
    Realtime,
    Fast,
}

impl PlaybackTiming {
    fn parse(value: Option<&str>) -> Result<Self> {
        match value
            .unwrap_or("realtime")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "realtime" => Ok(Self::Realtime),
            "fast" => Ok(Self::Fast),
            other => bail!("unsupported playback timing '{other}'; expected realtime or fast"),
        }
    }
}

#[derive(Clone, Debug)]
struct PlaybackSettings {
    speed: f64,
    loop_playback: bool,
    timing: PlaybackTiming,
    start_offset_seconds: f64,
    end_offset_seconds: Option<f64>,
    channels: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
struct PlaybackStatusRecord {
    mode: GatewayMode,
    running: bool,
    recording_id: Option<String>,
    recording_path: Option<String>,
    speed: Option<f64>,
    loop_playback: bool,
    timing: Option<PlaybackTiming>,
    start_offset_seconds: Option<f64>,
    end_offset_seconds: Option<f64>,
    channels: Vec<String>,
    started_unix_ns: Option<u64>,
    last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct RecordingStatusRecord {
    mode: GatewayMode,
    enabled: bool,
    output_dir: Option<String>,
    metadata_path: Option<String>,
    payload_path: Option<String>,
    started_unix_ns: Option<u64>,
    stop_after_unix_ns: Option<u64>,
    default_output_root: String,
    last_completed_dir: Option<String>,
    last_error: Option<String>,
}

#[derive(Clone, Debug)]
struct RecordingSession {
    output_dir: PathBuf,
    metadata_path: PathBuf,
    payload_path: PathBuf,
    started_unix_ns: u64,
    stop_after: Option<Instant>,
    stop_after_unix_ns: Option<u64>,
}

#[derive(Clone, Debug)]
struct PlaybackSession {
    recording_id: String,
    recording_path: PathBuf,
    settings: PlaybackSettings,
    started_unix_ns: u64,
}

#[derive(Clone, Debug, Serialize)]
struct StatusRecord {
    stream_id: String,
    label: String,
    url: Option<String>,
    status: String,
    last_ok_ms_ago: Option<u128>,
    last_error: Option<String>,
}

#[derive(Clone, Debug)]
struct SourceState {
    label: String,
    url: Option<String>,
    last_ok: Option<Instant>,
    last_error: Option<String>,
}

struct Gateway {
    mode: GatewayMode,
    states: BTreeMap<String, SourceState>,
    vision_samples: BTreeMap<String, Vec<u8>>,
    metric_samples: BTreeMap<String, Vec<u8>>,
    proprioception_samples: BTreeMap<String, Vec<u8>>,
    stale_after: Duration,
    disconnected_after: Duration,
    recording_root: PathBuf,
    recorder: Option<Recorder>,
    recording_session: Option<RecordingSession>,
    last_completed_recording_dir: Option<PathBuf>,
    last_recording_error: Option<String>,
    playback_session: Option<PlaybackSession>,
    last_playback_error: Option<String>,
}

impl Gateway {
    fn new(mode: GatewayMode) -> Result<Self> {
        let recorder_config = RecorderConfig::from_env();
        Self::new_with_recorder(mode, recorder_config.output_dir, None)
    }

    fn new_with_recorder(
        mode: GatewayMode,
        recording_root: PathBuf,
        recorder: Option<Recorder>,
    ) -> Result<Self> {
        Ok(Self {
            mode,
            states: BTreeMap::new(),
            vision_samples: BTreeMap::new(),
            metric_samples: BTreeMap::new(),
            proprioception_samples: BTreeMap::new(),
            stale_after: Duration::from_millis(env_u64("KT_STALE_AFTER_MS", 1200)),
            disconnected_after: Duration::from_millis(env_u64("KT_DISCONNECTED_AFTER_MS", 3000)),
            recording_root,
            recorder,
            recording_session: None,
            last_completed_recording_dir: None,
            last_recording_error: None,
            playback_session: None,
            last_playback_error: None,
        })
    }

    fn step(&mut self, ctx: &mut kt_node::AlgorithmContext) -> Result<()> {
        let now = Instant::now();

        for command in ctx
            .get(RECORDING_CONTROL, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            self.handle_recording_control(command.value.bytes.as_ref())?;
        }
        for command in ctx
            .get(RECORDING_START, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            self.handle_recording_start(command.value.bytes.as_ref())?;
        }
        for command in ctx
            .get(RECORDING_STOP, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            self.handle_recording_stop(command.value.bytes.as_ref())?;
        }
        for command in ctx
            .get(RECORDING_DELETE, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            self.handle_recording_delete(command.value.bytes.as_ref())?;
        }
        for command in ctx
            .get(PLAYBACK_CONTROL, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            self.handle_playback_control(command.value.bytes.as_ref())?;
        }
        for command in ctx
            .get(PLAYBACK_RUN, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            self.handle_playback_run(command.value.bytes.as_ref())?;
        }
        for command in ctx
            .get(PLAYBACK_STOP, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            self.handle_playback_stop(command.value.bytes.as_ref())?;
        }

        if self
            .recording_session
            .as_ref()
            .and_then(|session| session.stop_after)
            .map(|deadline| now >= deadline)
            .unwrap_or(false)
        {
            self.stop_recording("duration elapsed");
        }

        let mut vision_updates = BTreeMap::new();
        let mut saw_metrics_update = false;
        let mut saw_proprioception_update = false;
        let mut latest_locomotion = None;

        if self.mode == GatewayMode::Live {
            for sample in ctx.get(VISION, kt_node::GetMode::AllAvailable)?.samples()? {
                self.handle_vision_sample(now, sample, &mut vision_updates)?;
            }

            for sample in ctx
                .get(METRICS_IN, kt_node::GetMode::AllAvailable)?
                .samples()?
            {
                self.handle_metrics_sample(sample)?;
                saw_metrics_update = true;
            }

            for sample in ctx
                .get(PROPRIOCEPTION_IN, kt_node::GetMode::AllAvailable)?
                .samples()?
            {
                self.handle_proprioception_sample(sample)?;
                saw_proprioception_update = true;
            }

            for sample in ctx
                .get(LOCOMOTION_IN, kt_node::GetMode::AllAvailable)?
                .singles()?
            {
                latest_locomotion = Some(self.handle_locomotion_sample(sample)?);
            }
        }

        let statuses: Vec<_> = self
            .states
            .iter()
            .map(|(stream_id, state)| {
                status_for(
                    stream_id,
                    state,
                    now,
                    self.stale_after,
                    self.disconnected_after,
                )
            })
            .collect();
        if !vision_updates.is_empty() {
            let items = vision_updates
                .iter()
                .map(|(source_id, payload)| ElementArrayItem::new(source_id, payload.clone()))
                .collect::<Result<Vec<_>>>()?;
            let video = element_array::build(vision_sample::DATATYPE, items)?;
            ctx.set(VIDEO, MessageFrame::new(video.clone()))?;
            ctx.set(VIDEO_LAN, MessageFrame::new(video))?;
        }
        if saw_metrics_update && !self.metric_samples.is_empty() {
            let metric_items = self
                .metric_samples
                .iter()
                .map(|(source_id, payload)| ElementArrayItem::new(source_id, payload.clone()))
                .collect::<Result<Vec<_>>>()?;
            let metrics = element_array::build(node_metrics::DATATYPE, metric_items)?;
            ctx.set(METRICS, MessageFrame::new(metrics.clone()))?;
            ctx.set(METRICS_LAN, MessageFrame::new(metrics))?;
        }
        if saw_proprioception_update && !self.proprioception_samples.is_empty() {
            let mut raw_joints = Vec::new();
            for payload in self.proprioception_samples.values() {
                collect_raw_joints(payload, &mut raw_joints)?;
            }
            if !raw_joints.is_empty() {
                let proprioception =
                    proprioception_sample::build_raw_joints(&raw_joints, unix_time_ns());
                ctx.set(PROPRIOCEPTION, MessageFrame::new(proprioception))?;
            }
        }
        if let Some(locomotion) = latest_locomotion {
            ctx.set(LOCOMOTION_COMMAND, MessageFrame::new(locomotion.clone()))?;
            ctx.set(MOTOR_COMMAND, MessageFrame::new(locomotion))?;
        }
        if !vision_updates.is_empty() {
            ctx.set(STATUS, MessageFrame::new(serde_json::to_vec(&statuses)?))?;
        }
        ctx.set(
            RECORDING_STATUS,
            MessageFrame::new(serde_json::to_vec(&self.recording_status())?),
        )?;
        ctx.set(
            RECORDINGS,
            MessageFrame::new(serde_json::to_vec(&self.recording_catalog())?),
        )?;
        ctx.set(
            PLAYBACK_STATUS,
            MessageFrame::new(serde_json::to_vec(&self.playback_status())?),
        )?;
        Ok(())
    }

    fn handle_recording_control(&mut self, payload: &[u8]) -> Result<()> {
        let request: RecordingControlRequest =
            parse_json_or_default(payload).context("recording control payload must be JSON")?;
        let action = request.action.as_deref().map(str::to_ascii_lowercase);
        let wants_enabled = match (request.enabled, action.as_deref()) {
            (Some(value), _) => Some(value),
            (None, Some("start" | "enable" | "on")) => Some(true),
            (None, Some("stop" | "disable" | "off")) => Some(false),
            (None, Some("status")) => None,
            (None, None) => None,
            (_, Some(other)) => bail!("unsupported recording action '{other}'"),
        };

        match wants_enabled {
            Some(true) => self.start_recording(request),
            Some(false) => {
                self.stop_recording("manual stop");
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn handle_recording_start(&mut self, payload: &[u8]) -> Result<()> {
        let mut request: RecordingControlRequest =
            parse_json_or_default(payload).context("recording start payload must be JSON")?;
        request.enabled = Some(true);
        self.start_recording(request)
    }

    fn handle_recording_stop(&mut self, payload: &[u8]) -> Result<()> {
        if !payload_is_empty(payload) {
            let request: RecordingControlRequest = serde_json::from_slice(payload)
                .context("recording stop payload must be JSON when provided")?;
            if matches!(request.action.as_deref(), Some("start" | "enable" | "on"))
                || request.enabled == Some(true)
            {
                bail!("recording stop endpoint cannot start recording");
            }
        }
        self.stop_recording("manual stop");
        Ok(())
    }

    fn handle_recording_delete(&mut self, payload: &[u8]) -> Result<()> {
        let request: RecordingDeleteRequest = serde_json::from_slice(payload)
            .context("recording delete payload must be JSON with an id")?;
        let recording_path = self.recording_path_for_id(&request.id)?;
        if self
            .recording_session
            .as_ref()
            .map(|session| session.output_dir == recording_path)
            .unwrap_or(false)
        {
            bail!("cannot delete the active recording");
        }
        if self
            .playback_session
            .as_ref()
            .map(|session| session.recording_path == recording_path)
            .unwrap_or(false)
        {
            bail!("cannot delete the active playback recording");
        }
        fs::remove_dir_all(&recording_path)
            .with_context(|| format!("delete recording '{}'", recording_path.display()))?;
        if self.last_completed_recording_dir.as_ref() == Some(&recording_path) {
            self.last_completed_recording_dir = None;
        }
        Ok(())
    }

    fn handle_playback_control(&mut self, payload: &[u8]) -> Result<()> {
        let request: PlaybackControlRequest =
            parse_json_or_default(payload).context("playback control payload must be JSON")?;
        let action = request
            .action
            .as_deref()
            .unwrap_or("run")
            .to_ascii_lowercase();
        match action.as_str() {
            "run" | "start" | "play" => self.start_playback(request),
            "stop" | "pause" => {
                self.stop_playback("manual stop");
                Ok(())
            }
            other => bail!("unsupported playback action '{other}'"),
        }
    }

    fn handle_playback_run(&mut self, payload: &[u8]) -> Result<()> {
        let mut request: PlaybackControlRequest =
            serde_json::from_slice(payload).context("playback run payload must be JSON")?;
        request.action = Some("run".to_string());
        self.start_playback(request)
    }

    fn handle_playback_stop(&mut self, payload: &[u8]) -> Result<()> {
        if !payload_is_empty(payload) {
            let request: PlaybackControlRequest = serde_json::from_slice(payload)
                .context("playback stop payload must be JSON when provided")?;
            if matches!(request.action.as_deref(), Some("run" | "start" | "play")) {
                bail!("playback stop endpoint cannot start playback");
            }
        }
        self.stop_playback("manual stop");
        Ok(())
    }

    fn start_recording(&mut self, request: RecordingControlRequest) -> Result<()> {
        self.ensure_live_mode("start recording")?;
        if self.recorder.is_some() {
            bail!("robot driver recording is already enabled");
        }
        let started_unix_ns = unix_time_ns();
        let duration_seconds = request.duration_seconds.or(request.duration_secs);
        let duration = match duration_seconds {
            Some(seconds) if seconds.is_finite() && seconds > 0.0 => {
                Some(Duration::from_secs_f64(seconds))
            }
            Some(_) => bail!("duration_seconds must be a positive finite number"),
            None => None,
        };
        let RecordingControlRequest {
            duration_seconds: _,
            duration_secs: _,
            enabled: _,
            action: _,
            output_dir,
            label,
        } = request;
        let output_dir = output_dir.unwrap_or_else(|| {
            self.recording_root.join(default_recording_dir_name(
                label.as_deref(),
                started_unix_ns,
            ))
        });
        let recorder = Recorder::open(&output_dir)?;
        let metadata_path = recorder.metadata_path().to_path_buf();
        let payload_path = recorder.payload_path().to_path_buf();
        let stop_after = duration.map(|duration| Instant::now() + duration);
        let stop_after_unix_ns = duration.map(|duration| {
            started_unix_ns.saturating_add(duration.as_nanos().min(u64::MAX as u128) as u64)
        });

        tracing::info!(
            dir = %output_dir.display(),
            metadata = %metadata_path.display(),
            payloads = %payload_path.display(),
            duration_seconds,
            "robot driver recording enabled"
        );
        self.last_recording_error = None;
        self.recording_session = Some(RecordingSession {
            output_dir,
            metadata_path,
            payload_path,
            started_unix_ns,
            stop_after,
            stop_after_unix_ns,
        });
        self.recorder = Some(recorder);
        Ok(())
    }

    fn stop_recording(&mut self, reason: &str) {
        if let Some(session) = self.recording_session.take() {
            tracing::info!(
                dir = %session.output_dir.display(),
                reason,
                "robot driver recording disabled"
            );
            self.last_completed_recording_dir = Some(session.output_dir);
        }
        self.recorder = None;
    }

    fn recording_status(&self) -> RecordingStatusRecord {
        RecordingStatusRecord {
            mode: self.mode,
            enabled: self.recorder.is_some(),
            output_dir: self
                .recording_session
                .as_ref()
                .map(|session| session.output_dir.display().to_string()),
            metadata_path: self
                .recording_session
                .as_ref()
                .map(|session| session.metadata_path.display().to_string()),
            payload_path: self
                .recording_session
                .as_ref()
                .map(|session| session.payload_path.display().to_string()),
            started_unix_ns: self
                .recording_session
                .as_ref()
                .map(|session| session.started_unix_ns),
            stop_after_unix_ns: self
                .recording_session
                .as_ref()
                .and_then(|session| session.stop_after_unix_ns),
            default_output_root: self.recording_root.display().to_string(),
            last_completed_dir: self
                .last_completed_recording_dir
                .as_ref()
                .map(|dir| dir.display().to_string()),
            last_error: self.last_recording_error.clone(),
        }
    }

    fn recording_catalog(&self) -> RecordingCatalogRecord {
        let recordings = list_recordings(&self.recording_root).unwrap_or_else(|err| {
            tracing::warn!(
                root = %self.recording_root.display(),
                error = ?err,
                "failed to list robot driver recordings"
            );
            Vec::new()
        });
        RecordingCatalogRecord {
            default_output_root: self.recording_root.display().to_string(),
            recordings,
        }
    }

    fn start_playback(&mut self, request: PlaybackControlRequest) -> Result<()> {
        self.ensure_playback_mode("start playback")?;
        let settings = playback_settings_from_request(&request)?;
        let id = request.id.context("playback run requires recording id")?;
        let recording_path = self.recording_path_for_id(&id)?;
        ensure_recording_dir(&recording_path)?;
        self.playback_session = Some(PlaybackSession {
            recording_id: id,
            recording_path,
            settings,
            started_unix_ns: unix_time_ns(),
        });
        self.last_playback_error = None;
        Ok(())
    }

    fn stop_playback(&mut self, reason: &str) {
        if let Some(session) = self.playback_session.take() {
            tracing::info!(recording_id = %session.recording_id, reason, "robot driver playback stopped");
        }
    }

    fn playback_status(&self) -> PlaybackStatusRecord {
        let settings = self
            .playback_session
            .as_ref()
            .map(|session| &session.settings);
        PlaybackStatusRecord {
            mode: self.mode,
            running: self.playback_session.is_some(),
            recording_id: self
                .playback_session
                .as_ref()
                .map(|session| session.recording_id.clone()),
            recording_path: self
                .playback_session
                .as_ref()
                .map(|session| session.recording_path.display().to_string()),
            speed: settings.map(|settings| settings.speed),
            loop_playback: settings
                .map(|settings| settings.loop_playback)
                .unwrap_or(false),
            timing: settings.map(|settings| settings.timing.clone()),
            start_offset_seconds: settings.map(|settings| settings.start_offset_seconds),
            end_offset_seconds: settings.and_then(|settings| settings.end_offset_seconds),
            channels: settings
                .map(|settings| settings.channels.clone())
                .unwrap_or_default(),
            started_unix_ns: self
                .playback_session
                .as_ref()
                .map(|session| session.started_unix_ns),
            last_error: self.last_playback_error.clone(),
        }
    }

    fn recording_path_for_id(&self, id: &str) -> Result<PathBuf> {
        validate_recording_id(id)?;
        Ok(self.recording_root.join(id))
    }

    fn ensure_live_mode(&self, action: &str) -> Result<()> {
        if self.mode != GatewayMode::Live {
            bail!(
                "cannot {action} while robot driver mode is '{}'",
                self.mode.as_str()
            );
        }
        Ok(())
    }

    fn ensure_playback_mode(&self, action: &str) -> Result<()> {
        if self.mode != GatewayMode::Playback {
            bail!(
                "cannot {action} while robot driver mode is '{}'",
                self.mode.as_str()
            );
        }
        Ok(())
    }

    fn handle_vision_sample(
        &mut self,
        now: Instant,
        sample: SourceSample<MessageFrame>,
        vision_updates: &mut BTreeMap<String, Vec<u8>>,
    ) -> Result<()> {
        let stream_id = sample.source.as_str().to_string();
        validate_image_sample(&stream_id, sample.value.bytes.as_ref())?;
        self.record_source_sample(VISION, vision_sample::DATATYPE, &sample)?;
        let state = self
            .states
            .entry(stream_id.clone())
            .or_insert_with(|| SourceState {
                label: stream_id.clone(),
                url: sample.meta.endpoint.clone(),
                last_ok: None,
                last_error: None,
            });
        if state.url.is_none() {
            state.url = sample.meta.endpoint.clone();
        }
        state.last_ok = Some(now);
        state.last_error = None;
        let payload = sample.value.bytes.to_vec();
        self.vision_samples
            .insert(stream_id.clone(), payload.clone());
        vision_updates.insert(stream_id, payload);
        Ok(())
    }

    fn handle_metrics_sample(&mut self, sample: SourceSample<MessageFrame>) -> Result<()> {
        let node_id = sample.source.as_str().to_string();
        validate_node_metrics_sample(&node_id, sample.value.bytes.as_ref())?;
        self.record_source_sample(METRICS_IN, node_metrics::DATATYPE, &sample)?;
        self.metric_samples
            .insert(node_id, sample.value.bytes.to_vec());
        Ok(())
    }

    fn handle_proprioception_sample(&mut self, sample: SourceSample<MessageFrame>) -> Result<()> {
        let source_id = sample.source.as_str().to_string();
        validate_proprioception_sample(&source_id, sample.value.bytes.as_ref())?;
        self.record_source_sample(PROPRIOCEPTION_IN, proprioception_sample::DATATYPE, &sample)?;
        self.proprioception_samples
            .insert(source_id, sample.value.bytes.to_vec());
        Ok(())
    }

    fn handle_locomotion_sample(
        &mut self,
        sample: kt_common::NamedInput<MessageFrame>,
    ) -> Result<bytes::Bytes> {
        validate_motor_sample(sample.value.bytes.as_ref())?;
        self.record_single_sample(
            LOCOMOTION_IN,
            motor_sample::DATATYPE,
            "default",
            sample.value.bytes.as_ref(),
        )?;
        Ok(sample.value.bytes)
    }

    fn record_source_sample(
        &mut self,
        channel: &str,
        datatype: &str,
        sample: &SourceSample<MessageFrame>,
    ) -> Result<()> {
        if let Some(recorder) = self.recorder.as_mut() {
            if let Err(err) = recorder.record_sample(channel, datatype, sample) {
                tracing::error!(
                    channel,
                    datatype,
                    source = %sample.source,
                    error = ?err,
                    "robot driver recording failed"
                );
                return Err(err).with_context(|| {
                    format!(
                        "record robot driver sample channel='{channel}' source='{}' datatype='{datatype}'",
                        sample.source
                    )
                });
            }
        }
        Ok(())
    }

    fn record_single_sample(
        &mut self,
        channel: &str,
        datatype: &str,
        source_id: &str,
        payload: &[u8],
    ) -> Result<()> {
        if let Some(recorder) = self.recorder.as_mut() {
            if let Err(err) = recorder.record_bytes(
                channel,
                source_id,
                datatype,
                payload,
                &SourceMeta::default(),
            ) {
                tracing::error!(
                    channel,
                    datatype,
                    source = source_id,
                    error = ?err,
                    "robot driver recording failed"
                );
                return Err(err).with_context(|| {
                    format!(
                        "record robot driver sample channel='{channel}' source='{source_id}' datatype='{datatype}'"
                    )
                });
            }
        }
        Ok(())
    }
}

fn default_recording_dir_name(label: Option<&str>, started_unix_ns: u64) -> String {
    match label.and_then(sanitize_recording_label) {
        Some(label) => format!("recording-{started_unix_ns}-{label}"),
        None => format!("recording-{started_unix_ns}"),
    }
}

fn sanitize_recording_label(label: &str) -> Option<String> {
    let sanitized: String = label
        .chars()
        .filter_map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                Some(ch)
            } else if ch.is_whitespace() {
                Some('-')
            } else {
                None
            }
        })
        .take(64)
        .collect();
    (!sanitized.is_empty()).then_some(sanitized)
}

fn parse_json_or_default<T>(payload: &[u8]) -> Result<T>
where
    T: DeserializeOwned + Default,
{
    if payload_is_empty(payload) {
        return Ok(T::default());
    }
    Ok(serde_json::from_slice(payload)?)
}

fn payload_is_empty(payload: &[u8]) -> bool {
    payload.iter().all(u8::is_ascii_whitespace)
}

fn list_recordings(root: &Path) -> Result<Vec<RecordingSummary>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut recordings = Vec::new();
    for entry in fs::read_dir(root).with_context(|| format!("list '{}'", root.display()))? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        let id = entry.file_name().to_string_lossy().to_string();
        let metadata_path = path.join("metadata.jsonl");
        let payload_path = path.join("payloads.bin");
        if !metadata_path.is_file() || !payload_path.is_file() {
            continue;
        }
        let sample_count = fs::read_to_string(&metadata_path)
            .map(|contents| {
                contents
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .count()
            })
            .unwrap_or(0);
        let payload_bytes = fs::metadata(&payload_path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let modified_unix_ns = fs::metadata(&metadata_path)
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(system_time_to_unix_ns);
        recordings.push(RecordingSummary {
            id,
            path: path.display().to_string(),
            metadata_path: metadata_path.display().to_string(),
            payload_path: payload_path.display().to_string(),
            sample_count,
            payload_bytes,
            modified_unix_ns,
        });
    }
    recordings.sort_by(|left, right| {
        right
            .modified_unix_ns
            .cmp(&left.modified_unix_ns)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(recordings)
}

fn ensure_recording_dir(path: &Path) -> Result<()> {
    let metadata_path = path.join("metadata.jsonl");
    let payload_path = path.join("payloads.bin");
    if !metadata_path.is_file() || !payload_path.is_file() {
        bail!(
            "recording '{}' must contain metadata.jsonl and payloads.bin",
            path.display()
        );
    }
    Ok(())
}

fn validate_recording_id(id: &str) -> Result<()> {
    if id.is_empty() || id == "." || id == ".." {
        bail!("invalid recording id");
    }
    if !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
    {
        bail!("recording id may only contain ASCII letters, digits, '.', '-', and '_'");
    }
    Ok(())
}

fn playback_settings_from_request(request: &PlaybackControlRequest) -> Result<PlaybackSettings> {
    let speed = request.speed.unwrap_or(1.0);
    if !speed.is_finite() || speed <= 0.0 {
        bail!("playback speed must be a positive finite number");
    }
    let start_offset_seconds = request.start_offset_seconds.unwrap_or(0.0);
    if !start_offset_seconds.is_finite() || start_offset_seconds < 0.0 {
        bail!("playback start_offset_seconds must be a finite non-negative number");
    }
    if let Some(end_offset_seconds) = request.end_offset_seconds {
        if !end_offset_seconds.is_finite() || end_offset_seconds < 0.0 {
            bail!("playback end_offset_seconds must be a finite non-negative number");
        }
        if end_offset_seconds < start_offset_seconds {
            bail!("playback end_offset_seconds must be >= start_offset_seconds");
        }
    }
    let channels = match request.channels.as_ref() {
        Some(channels) if !channels.is_empty() => channels.clone(),
        Some(_) => bail!("playback channels must not be empty"),
        None => vec![
            VISION.to_string(),
            PROPRIOCEPTION_IN.to_string(),
            METRICS_IN.to_string(),
        ],
    };
    for channel in &channels {
        match channel.as_str() {
            VISION | PROPRIOCEPTION_IN | METRICS_IN => {}
            LOCOMOTION_IN | LOCOMOTION_COMMAND | MOTOR_COMMAND => {
                bail!("playback channel '{channel}' is command-like and is not allowed")
            }
            _ => bail!("unsupported playback channel '{channel}'"),
        }
    }

    Ok(PlaybackSettings {
        speed,
        loop_playback: request.loop_playback.unwrap_or(false),
        timing: PlaybackTiming::parse(request.timing.as_deref())?,
        start_offset_seconds,
        end_offset_seconds: request.end_offset_seconds,
        channels,
    })
}

fn system_time_to_unix_ns(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_nanos()).ok())
}

fn validate_image_sample(stream_id: &str, bytes: &[u8]) -> Result<()> {
    let sample = vision_sample::read(bytes)
        .with_context(|| format!("source '{stream_id}' did not provide a valid ImageSample"))?;
    let _ = vision_sample::compressed_data(&sample)
        .with_context(|| format!("source '{stream_id}' ImageSample had no payload"))?;
    Ok(())
}

fn validate_node_metrics_sample(node_id: &str, bytes: &[u8]) -> Result<()> {
    let sample = node_metrics::read(bytes)
        .with_context(|| format!("node '{node_id}' did not provide a valid NodeMetricsSample"))?;
    if sample.node_id().is_none() {
        anyhow::bail!("node '{node_id}' NodeMetricsSample had no node_id");
    }
    Ok(())
}

fn validate_proprioception_sample(source_id: &str, bytes: &[u8]) -> Result<()> {
    let sample = proprioception_sample::read(bytes).with_context(|| {
        format!("source '{source_id}' did not provide a valid ProprioceptionSample")
    })?;
    if sample
        .raw_joints()
        .map(|joints| !joints.is_empty())
        .unwrap_or(false)
    {
        return Ok(());
    }
    if sample
        .effectors()
        .map(|effectors| {
            effectors.iter().any(|effector| {
                effector
                    .joint_array()
                    .map(|joints| !joints.is_empty())
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
    {
        return Ok(());
    }
    anyhow::bail!("source '{source_id}' ProprioceptionSample had no joints")
}

fn collect_raw_joints(bytes: &[u8], out: &mut Vec<proprioception_sample::RawJoint>) -> Result<()> {
    let sample = proprioception_sample::read(bytes)?;
    if let Some(joints) = sample.raw_joints() {
        for joint in joints {
            out.push(proprioception_sample::RawJoint::from_joint(&joint));
        }
    }
    if let Some(effectors) = sample.effectors() {
        for effector in effectors {
            if let Some(joints) = effector.joint_array() {
                for joint in joints {
                    out.push(proprioception_sample::RawJoint::from_joint(&joint));
                }
            }
        }
    }
    Ok(())
}

fn validate_motor_sample(bytes: &[u8]) -> Result<()> {
    motor_sample::read(bytes)
        .context("robot driver locomotion command was not a valid MotorSample")?;
    Ok(())
}

fn status_for(
    stream_id: &str,
    state: &SourceState,
    now: Instant,
    stale_after: Duration,
    disconnected_after: Duration,
) -> StatusRecord {
    let (status, last_ok_ms_ago) = match state.last_ok {
        Some(t) => {
            let age = now.saturating_duration_since(t);
            let status = if age >= disconnected_after {
                "disconnected"
            } else if age >= stale_after {
                "stale"
            } else {
                "connected"
            };
            (status.to_string(), Some(age.as_millis()))
        }
        None => ("disconnected".to_string(), None),
    };
    StatusRecord {
        stream_id: stream_id.to_string(),
        label: state.label.clone(),
        url: state.url.clone(),
        status,
        last_ok_ms_ago,
        last_error: state.last_error.clone(),
    }
}

fn main() -> Result<()> {
    dispatch_with(parse_args()?, self_test::run, run_gateway)
}

fn dispatch_with<SelfTest, RunGateway>(
    command: RobotDriverCommand,
    run_self_test: SelfTest,
    run_gateway: RunGateway,
) -> Result<()>
where
    SelfTest: FnOnce(bool) -> Result<()>,
    RunGateway: FnOnce(GatewayCli) -> Result<()>,
{
    match command {
        RobotDriverCommand::SelfTest { json } => run_self_test(json),
        RobotDriverCommand::Run(cli) => run_gateway(cli),
    }
}

fn run_gateway(cli: GatewayCli) -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to create robot driver runtime")?;
    runtime.block_on(async move {
        let package_path = cli
            .runtime_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("node.ktm.json");
        let app = kt_node::setup(&package_path, &cli.runtime_path)?;
        let mode = cli.mode;
        app.run_with_options(
            move |_| Gateway::new(mode),
            |gateway, ctx| gateway.step(ctx),
            |_, _| Ok(()),
            RunOptions::default(),
        )
        .await
    })
}

fn env_u64(name: &str, default: u64) -> u64 {
    env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn unix_time_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct GatewayCli {
    runtime_path: PathBuf,
    mode: GatewayMode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RobotDriverCommand {
    Run(GatewayCli),
    SelfTest { json: bool },
}

fn parse_args() -> Result<RobotDriverCommand> {
    parse_args_from(
        env::args().skip(1),
        env::var_os("KT_RUNTIME"),
        env::var("KT_GATEWAY_MODE").ok(),
    )
}

fn parse_args_from<I, S>(
    args: I,
    runtime_env: Option<std::ffi::OsString>,
    mode_env: Option<String>,
) -> Result<RobotDriverCommand>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = args.into_iter().map(Into::into);
    let mut runtime = None;
    let mut mode = None;
    let mut self_test = false;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--runtime" | "--config" => {
                runtime = Some(PathBuf::from(
                    args.next().context("--runtime requires a path")?,
                ))
            }
            "--mode" => {
                mode = Some(GatewayMode::parse(
                    &args.next().context("--mode requires live or playback")?,
                )?)
            }
            "--self-test" => self_test = true,
            "--json" => json = true,
            other => bail!("unknown argument: {other}"),
        }
    }
    if self_test {
        if runtime.is_some() || mode.is_some() {
            bail!("--self-test cannot be combined with --runtime, --config, or --mode");
        }
        return Ok(RobotDriverCommand::SelfTest { json });
    }
    if json {
        bail!("--json requires --self-test");
    }
    let runtime_path = runtime
        .or_else(|| runtime_env.map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("runtime.json"));
    let mode = match mode {
        Some(mode) => mode,
        None => mode_env
            .as_deref()
            .map(GatewayMode::parse)
            .transpose()?
            .unwrap_or(GatewayMode::Live),
    };
    Ok(RobotDriverCommand::Run(GatewayCli { runtime_path, mode }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, ffi::OsString, fs, time::UNIX_EPOCH};

    use bytes::Bytes;
    use kt_messages::{
        generated::motor_sample_generated::bow::data::{MotorSample, MotorSampleArgs},
        observability::node_metrics::{ExecutionMetricsMeta, NodeMetricsSampleMeta},
        proprioception::proprioception_sample::RawJoint,
        vision::vision_sample::VisionSampleMeta,
    };
    use kt_transport::api::{SourceId, SourceMeta};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!("robot-driver-test-{name}-{nonce}"))
    }

    #[test]
    fn self_test_cli_ignores_normal_runtime_environment() {
        let command = parse_args_from(
            ["--self-test", "--json"],
            Some(OsString::from("robot-runtime.json")),
            Some("not-a-runtime-mode".to_string()),
        )
        .unwrap();
        assert_eq!(command, RobotDriverCommand::SelfTest { json: true });
    }

    #[test]
    fn self_test_cli_rejects_runtime_options_and_json_requires_self_test() {
        for args in [
            vec!["--self-test", "--runtime", "runtime.json"],
            vec!["--self-test", "--mode", "live"],
            vec!["--json"],
        ] {
            assert!(parse_args_from(args, None, None).is_err());
        }
    }

    #[test]
    fn normal_cli_retains_runtime_and_mode_selection() {
        let command = parse_args_from(
            ["--runtime", "custom.json", "--mode", "playback"],
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            command,
            RobotDriverCommand::Run(GatewayCli {
                runtime_path: PathBuf::from("custom.json"),
                mode: GatewayMode::Playback,
            })
        );
    }

    #[test]
    fn self_test_dispatch_bypasses_gateway_startup() {
        let self_test_called = Cell::new(false);
        let gateway_called = Cell::new(false);
        dispatch_with(
            RobotDriverCommand::SelfTest { json: true },
            |json| {
                assert!(json);
                self_test_called.set(true);
                Ok(())
            },
            |_| {
                gateway_called.set(true);
                Ok(())
            },
        )
        .unwrap();
        assert!(self_test_called.get());
        assert!(!gateway_called.get());
    }

    fn source_sample(source: &str, payload: Bytes, meta: SourceMeta) -> SourceSample<MessageFrame> {
        SourceSample {
            source: SourceId::new(source).unwrap(),
            value: MessageFrame::new(payload),
            observed_at: Instant::now(),
            meta,
        }
    }

    fn motor_with_timestamp(emitted_unix_ns: u64) -> Bytes {
        let mut builder = flatbuffers::FlatBufferBuilder::new();
        let sample = MotorSample::create(
            &mut builder,
            &MotorSampleArgs {
                emitted_unix_ns,
                ..Default::default()
            },
        );
        builder.finish(sample, Some(motor_sample::FILE_IDENTIFIER));
        Bytes::copy_from_slice(builder.finished_data())
    }

    fn one_joint() -> RawJoint {
        RawJoint {
            name: "joint".to_string(),
            joint_type: kt_messages::generated::proprioception_sample_generated::bow::data::JointType::REVOLUTE,
            position: 1.0,
            velocity: 0.0,
            acceleration: 0.0,
            torque: 0.0,
            min: -1.0,
            max: 1.0,
            default_value: 0.0,
            temperature: 20.0,
            healthy: true,
            mimic: false,
            max_velocity: 1.0,
            max_acceleration: 1.0,
            max_torque: 1.0,
        }
    }

    fn metrics_sample() -> Bytes {
        node_metrics::build(&NodeMetricsSampleMeta {
            node_id: "node-a",
            uptime_ms: 1,
            captured_ns: 444,
            execution: ExecutionMetricsMeta {
                mode: "fixed_rate",
                frequency_hz: Some(50.0),
            },
            algorithm_steps: 1,
            outputs_set: 0,
            skipped_ticks_total: 0,
            skipped_ticks_per_second_5s: 0.0,
            channels: &[],
            buffers: &[],
            stage_latencies: &[],
        })
    }

    fn read_metadata_rows(dir: &Path) -> Vec<serde_json::Value> {
        let jsonl = fs::read_to_string(dir.join("metadata.jsonl")).unwrap();
        jsonl
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect()
    }

    fn create_fake_recording(root: &Path, id: &str) -> PathBuf {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("metadata.jsonl"),
            br#"{"record_id":0,"channel":"vision"}
{"record_id":1,"channel":"proprioception_in"}
"#,
        )
        .unwrap();
        fs::write(dir.join("payloads.bin"), b"payload").unwrap();
        dir
    }

    #[test]
    fn disabled_recording_leaves_gateway_handlers_without_file_writes() {
        let dir = temp_dir("disabled");
        let mut gateway = Gateway::new_with_recorder(GatewayMode::Live, dir.clone(), None).unwrap();
        let mut vision_updates = BTreeMap::new();
        gateway
            .handle_vision_sample(
                Instant::now(),
                source_sample(
                    "camera",
                    vision_sample::build(
                        b"jpeg",
                        &VisionSampleMeta {
                            captured_unix_ns: 111,
                            ..Default::default()
                        },
                    ),
                    SourceMeta::default(),
                ),
                &mut vision_updates,
            )
            .unwrap();
        gateway
            .handle_locomotion_sample(kt_common::NamedInput {
                channel: LOCOMOTION_IN.into(),
                value: MessageFrame::new(motor_with_timestamp(333)),
            })
            .unwrap();

        assert!(!dir.exists());
        assert_eq!(gateway.vision_samples.len(), 1);
        assert_eq!(vision_updates.len(), 1);
    }

    #[test]
    fn enabled_recording_captures_all_raw_pre_aggregation_inputs() {
        let dir = temp_dir("enabled");
        let recorder = Recorder::open(&dir).unwrap();
        let mut gateway =
            Gateway::new_with_recorder(GatewayMode::Live, dir.clone(), Some(recorder)).unwrap();
        let mut vision_updates = BTreeMap::new();

        gateway
            .handle_vision_sample(
                Instant::now(),
                source_sample(
                    "camera",
                    vision_sample::build(
                        b"jpeg",
                        &VisionSampleMeta {
                            captured_unix_ns: 111,
                            ..Default::default()
                        },
                    ),
                    SourceMeta {
                        endpoint: Some("kt_shm:camera".to_string()),
                        received_unix_ns: Some(1_111),
                        ..Default::default()
                    },
                ),
                &mut vision_updates,
            )
            .unwrap();
        gateway
            .handle_metrics_sample(source_sample(
                "node-a",
                metrics_sample(),
                SourceMeta {
                    received_unix_ns: Some(2_222),
                    ..Default::default()
                },
            ))
            .unwrap();
        gateway
            .handle_proprioception_sample(source_sample(
                "piper_arms",
                proprioception_sample::build_raw_joints(&[one_joint()], 222),
                SourceMeta {
                    received_unix_ns: Some(3_333),
                    ..Default::default()
                },
            ))
            .unwrap();
        let locomotion = motor_with_timestamp(333);
        let returned_locomotion = gateway
            .handle_locomotion_sample(kt_common::NamedInput {
                channel: LOCOMOTION_IN.into(),
                value: MessageFrame::new(locomotion.clone()),
            })
            .unwrap();

        assert_eq!(returned_locomotion, locomotion);
        let rows = read_metadata_rows(&dir);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["record_id"], 0);
        assert_eq!(rows[0]["channel"], VISION);
        assert_eq!(rows[0]["source_id"], "camera");
        assert_eq!(rows[0]["source_timestamp_ns"], 111);
        assert_eq!(rows[1]["channel"], METRICS_IN);
        assert!(rows[1]["source_timestamp_ns"].is_null());
        assert_eq!(rows[2]["channel"], PROPRIOCEPTION_IN);
        assert_eq!(rows[2]["source_id"], "piper_arms");
        assert_eq!(rows[2]["source_timestamp_ns"], 222);
        assert_eq!(rows[3]["channel"], LOCOMOTION_IN);
        assert_eq!(rows[3]["source_id"], "default");
        assert_eq!(rows[3]["source_timestamp_ns"], 333);

        let payloads = fs::read(dir.join("payloads.bin")).unwrap();
        let locomotion_offset = rows[3]["payload_offset"].as_u64().unwrap() as usize;
        let locomotion_len = rows[3]["payload_len"].as_u64().unwrap() as usize;
        assert_eq!(
            &payloads[locomotion_offset..locomotion_offset + locomotion_len],
            locomotion.as_ref()
        );
    }

    #[test]
    fn recording_control_starts_and_stops_runtime_recorder() {
        let root = temp_dir("control-root");
        let mut gateway =
            Gateway::new_with_recorder(GatewayMode::Live, root.clone(), None).unwrap();

        gateway
            .handle_recording_start(br#"{"label":"neuracore test"}"#)
            .unwrap();

        let status = gateway.recording_status();
        assert!(status.enabled);
        let output_dir = PathBuf::from(status.output_dir.unwrap());
        assert!(output_dir.starts_with(&root));
        assert!(output_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("neuracore-test"));
        assert!(PathBuf::from(status.metadata_path.unwrap()).exists());
        assert!(PathBuf::from(status.payload_path.unwrap()).exists());
        assert!(status.stop_after_unix_ns.is_none());

        gateway.handle_recording_stop(b"").unwrap();
        let status = gateway.recording_status();
        assert!(!status.enabled);
        assert_eq!(
            PathBuf::from(status.last_completed_dir.unwrap()),
            output_dir
        );
    }

    #[test]
    fn recording_catalog_lists_and_delete_removes_completed_recordings() {
        let root = temp_dir("catalog-root");
        let dir = create_fake_recording(&root, "recording-test");
        let mut gateway =
            Gateway::new_with_recorder(GatewayMode::Live, root.clone(), None).unwrap();

        let catalog = gateway.recording_catalog();
        assert_eq!(catalog.recordings.len(), 1);
        assert_eq!(catalog.recordings[0].id, "recording-test");
        assert_eq!(catalog.recordings[0].sample_count, 2);
        assert_eq!(catalog.recordings[0].payload_bytes, 7);

        gateway
            .handle_recording_delete(br#"{"id":"recording-test"}"#)
            .unwrap();
        assert!(!dir.exists());
        assert!(gateway.recording_catalog().recordings.is_empty());
    }

    #[test]
    fn playback_api_selects_recording_by_id_and_stops() {
        let root = temp_dir("playback-root");
        let dir = create_fake_recording(&root, "recording-playback");
        let mut gateway =
            Gateway::new_with_recorder(GatewayMode::Playback, root.clone(), None).unwrap();

        gateway
            .handle_playback_run(
                br#"{"id":"recording-playback","speed":2.0,"loop_playback":true,"timing":"fast","start_offset_seconds":1.5,"channels":["vision","proprioception_in"]}"#,
            )
            .unwrap();

        let status = gateway.playback_status();
        assert!(status.running);
        assert_eq!(status.recording_id.as_deref(), Some("recording-playback"));
        assert_eq!(PathBuf::from(status.recording_path.unwrap()), dir);
        assert_eq!(status.speed, Some(2.0));
        assert!(status.loop_playback);
        assert_eq!(status.timing, Some(PlaybackTiming::Fast));
        assert_eq!(status.start_offset_seconds, Some(1.5));
        assert_eq!(status.channels, vec![VISION, PROPRIOCEPTION_IN]);

        let err = gateway
            .handle_recording_delete(br#"{"id":"recording-playback"}"#)
            .unwrap_err();
        assert!(err.to_string().contains("active playback"));

        gateway.handle_playback_stop(b"").unwrap();
        assert!(!gateway.playback_status().running);
    }

    #[test]
    fn mode_gates_recording_and_playback_mutations() {
        let live_root = temp_dir("live-mode-gates");
        create_fake_recording(&live_root, "recording-live");
        let mut live_gateway =
            Gateway::new_with_recorder(GatewayMode::Live, live_root.clone(), None).unwrap();
        let err = live_gateway
            .handle_playback_run(br#"{"id":"recording-live"}"#)
            .unwrap_err();
        assert!(err.to_string().contains("mode is 'live'"));

        let playback_root = temp_dir("playback-mode-gates");
        let mut playback_gateway =
            Gateway::new_with_recorder(GatewayMode::Playback, playback_root, None).unwrap();
        let err = playback_gateway
            .handle_recording_start(br#"{"label":"blocked"}"#)
            .unwrap_err();
        assert!(err.to_string().contains("mode is 'playback'"));
    }

    #[test]
    fn bad_sample_validation_is_not_masked_by_recorder() {
        let dir = temp_dir("bad-validation");
        let recorder = Recorder::open(&dir).unwrap();
        let mut gateway =
            Gateway::new_with_recorder(GatewayMode::Live, dir.clone(), Some(recorder)).unwrap();
        let mut vision_updates = BTreeMap::new();

        let err = gateway
            .handle_vision_sample(
                Instant::now(),
                source_sample(
                    "camera",
                    Bytes::from_static(b"not-a-vision-flatbuffer"),
                    SourceMeta::default(),
                ),
                &mut vision_updates,
            )
            .unwrap_err();

        assert!(err
            .to_string()
            .contains("did not provide a valid ImageSample"));
        let jsonl = fs::read_to_string(dir.join("metadata.jsonl")).unwrap();
        assert!(jsonl.trim().is_empty());
        assert!(vision_updates.is_empty());
    }
}
