use std::{
    collections::BTreeMap,
    env,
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
use serde::Serialize;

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
    states: BTreeMap<String, SourceState>,
    vision_samples: BTreeMap<String, Vec<u8>>,
    metric_samples: BTreeMap<String, Vec<u8>>,
    proprioception_samples: BTreeMap<String, Vec<u8>>,
    stale_after: Duration,
    disconnected_after: Duration,
}

impl Gateway {
    fn new() -> Result<Self> {
        Ok(Self {
            states: BTreeMap::new(),
            vision_samples: BTreeMap::new(),
            metric_samples: BTreeMap::new(),
            proprioception_samples: BTreeMap::new(),
            stale_after: Duration::from_millis(env_u64("KT_STALE_AFTER_MS", 1200)),
            disconnected_after: Duration::from_millis(env_u64("KT_DISCONNECTED_AFTER_MS", 3000)),
        })
    }

    fn step(&mut self, ctx: &mut kt_node::AlgorithmContext) -> Result<()> {
        let now = Instant::now();

        let mut vision_updates = BTreeMap::new();
        for sample in ctx.get(VISION, kt_node::GetMode::AllAvailable)?.samples()? {
            let stream_id = sample.source.as_str().to_string();
            validate_image_sample(&stream_id, sample.value.bytes.as_ref())?;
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
        }

        let mut saw_metrics_update = false;
        for sample in ctx
            .get(METRICS_IN, kt_node::GetMode::AllAvailable)?
            .samples()?
        {
            let node_id = sample.source.as_str().to_string();
            validate_node_metrics_sample(&node_id, sample.value.bytes.as_ref())?;
            self.metric_samples
                .insert(node_id, sample.value.bytes.to_vec());
            saw_metrics_update = true;
        }

        let mut saw_proprioception_update = false;
        for sample in ctx
            .get(PROPRIOCEPTION_IN, kt_node::GetMode::AllAvailable)?
            .samples()?
        {
            let source_id = sample.source.as_str().to_string();
            validate_proprioception_sample(&source_id, sample.value.bytes.as_ref())?;
            self.proprioception_samples
                .insert(source_id, sample.value.bytes.to_vec());
            saw_proprioception_update = true;
        }

        let mut latest_locomotion = None;
        for sample in ctx
            .get(LOCOMOTION_IN, kt_node::GetMode::AllAvailable)?
            .singles()?
        {
            validate_motor_sample(sample.value.bytes.as_ref())?;
            latest_locomotion = Some(sample.value.bytes.clone());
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
        Ok(())
    }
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
    motor_sample::read(bytes).context("gateway locomotion command was not a valid MotorSample")?;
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

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let runtime_path = parse_runtime_arg()?;
    let package_path = runtime_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("package.ktm.json");
    let app = kt_node::setup(&package_path, &runtime_path)?;
    app.run_with_options(
        |_| Gateway::new(),
        |gateway, ctx| gateway.step(ctx),
        |_, _| Ok(()),
        RunOptions::default(),
    )
    .await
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
fn parse_runtime_arg() -> Result<PathBuf> {
    let mut args = env::args().skip(1);
    let mut runtime = env::var_os("KT_RUNTIME").map(PathBuf::from);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--runtime" | "--config" => {
                runtime = Some(PathBuf::from(
                    args.next().context("--runtime requires a path")?,
                ))
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok(runtime.unwrap_or_else(|| PathBuf::from("runtime.json")))
}
