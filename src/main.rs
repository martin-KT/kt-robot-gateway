use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use kt_common::MessageFrame;
use kt_messages::vision::vision_sample;
use kt_node::{AlgorithmMode, RunOptions};
use serde::Serialize;

const VISION: &str = "vision";
const MUX: &str = "mux";
const STATUS: &str = "status";

#[derive(Clone, Debug, Serialize)]
struct GatewayOutput {
    generated_at_ms: u128,
    frames: Vec<FrameRecord>,
    statuses: Vec<StatusRecord>,
}

#[derive(Clone, Debug, Serialize)]
struct FrameRecord {
    stream_id: String,
    label: String,
    content_type: String,
    payload_base64: String,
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
    states: BTreeMap<String, SourceState>,
    stale_after: Duration,
    disconnected_after: Duration,
}

impl Gateway {
    fn new() -> Result<Self> {
        Ok(Self {
            states: BTreeMap::new(),
            stale_after: Duration::from_millis(env_u64("KT_STALE_AFTER_MS", 1200)),
            disconnected_after: Duration::from_millis(env_u64("KT_DISCONNECTED_AFTER_MS", 3000)),
        })
    }

    fn step(&mut self, ctx: &mut kt_node::AlgorithmContext) -> Result<()> {
        let now = Instant::now();
        let mut frames = Vec::new();

        for sample in ctx.get(VISION, kt_node::GetMode::AllAvailable)?.samples()? {
            let stream_id = sample.source.as_str().to_string();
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
            let (content_type, payload) = frame_payload(sample.value.bytes.as_ref());
            frames.push(FrameRecord {
                stream_id,
                label: state.label.clone(),
                content_type,
                payload_base64: B64.encode(payload),
            });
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
        let output = GatewayOutput {
            generated_at_ms: unix_ms(),
            frames,
            statuses: statuses.clone(),
        };
        ctx.set(MUX, MessageFrame::new(serde_json::to_vec(&output)?))?;
        ctx.set(STATUS, MessageFrame::new(serde_json::to_vec(&statuses)?))?;
        Ok(())
    }
}

fn frame_payload(bytes: &[u8]) -> (String, Vec<u8>) {
    match vision_sample::read(bytes)
        .and_then(|sample| Ok(vision_sample::compressed_data(&sample)?.to_vec()))
    {
        Ok(data) => ("image/jpeg".to_string(), data),
        Err(_) => ("image/jpeg".to_string(), bytes.to_vec()),
    }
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
    let hz = env_f64("KT_GATEWAY_HZ", 2.0);
    app.run_with_options(
        |_| Gateway::new(),
        |gateway, ctx| gateway.step(ctx),
        |_, _| Ok(()),
        RunOptions {
            mode: Some(AlgorithmMode::FixedRate),
            frequency_hz: Some(hz),
        },
    )
    .await
}

fn env_u64(name: &str, default: u64) -> u64 {
    env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
fn env_f64(name: &str, default: f64) -> f64 {
    env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis()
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
