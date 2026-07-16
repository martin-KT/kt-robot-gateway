use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use tokio::time;

use crate::config::{runtime::RuntimeAlgorithmMode, ResolvedNodeConfig};

use super::{
    Algorithm, AlgorithmContext, AlgorithmMode, AlgorithmWake, ExecutionMetricsSnapshot, RunOptions,
};

#[derive(Clone, Debug)]
pub(super) enum AlgorithmExecution {
    EventDriven,
    FixedRate { frequency_hz: f64 },
}

impl AlgorithmExecution {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::EventDriven => "event_driven".to_string(),
            Self::FixedRate { frequency_hz } => format!("fixed_rate @ {frequency_hz} Hz"),
        }
    }

    pub(super) fn metrics_snapshot(&self) -> ExecutionMetricsSnapshot {
        match self {
            Self::EventDriven => ExecutionMetricsSnapshot {
                mode: "event_driven".to_string(),
                frequency_hz: None,
            },
            Self::FixedRate { frequency_hz } => ExecutionMetricsSnapshot {
                mode: "fixed_rate".to_string(),
                frequency_hz: Some(*frequency_hz),
            },
        }
    }

    pub(super) fn from_config(config: &ResolvedNodeConfig, options: RunOptions) -> Result<Self> {
        let configured = config
            .execution
            .as_ref()
            .and_then(|execution| execution.algorithm.as_ref());

        let mode = options
            .mode
            .or_else(|| configured.and_then(|algorithm| algorithm.mode.map(AlgorithmMode::from)));

        let mode = mode.unwrap_or(AlgorithmMode::EventDriven);
        let frequency_hz = options
            .frequency_hz
            .or_else(|| configured.and_then(|algorithm| algorithm.frequency_hz));

        match mode {
            AlgorithmMode::EventDriven => Ok(Self::EventDriven),
            AlgorithmMode::FixedRate => {
                let frequency_hz =
                    frequency_hz.context("fixed_rate algorithm execution requires frequencyHz")?;
                if !frequency_hz.is_finite() || frequency_hz <= 0.0 {
                    bail!("algorithm frequencyHz must be positive and finite");
                }
                Ok(Self::FixedRate { frequency_hz })
            }
        }
    }
}

impl From<RuntimeAlgorithmMode> for AlgorithmMode {
    fn from(value: RuntimeAlgorithmMode) -> Self {
        match value {
            RuntimeAlgorithmMode::EventDriven => Self::EventDriven,
            RuntimeAlgorithmMode::FixedRate => Self::FixedRate,
        }
    }
}

pub(super) fn spawn_algorithm_loop<A>(
    mut algorithm: A,
    mut context: AlgorithmContext,
    algorithm_wake: Arc<AlgorithmWake>,
    execution: AlgorithmExecution,
) -> tokio::task::JoinHandle<()>
where
    A: Algorithm,
{
    tokio::spawn(async move {
        match execution {
            AlgorithmExecution::EventDriven => loop {
                algorithm_wake.wait().await;
                context.record_skipped_ticks(algorithm_wake.drain_skipped());
                if context.is_closing() {
                    break;
                }
                context.record_step();
                algorithm_wake.start_step();
                let started_at = Instant::now();
                if let Err(err) = algorithm.step(&mut context).await {
                    tracing::warn!(error = ?err, "algorithm step failed");
                }
                context.record_stage_latency("algorithm", None, started_at.elapsed());
                algorithm_wake.end_step();
                context.record_skipped_ticks(algorithm_wake.drain_skipped());
                if context.is_closing() {
                    break;
                }
            },
            AlgorithmExecution::FixedRate { frequency_hz } => {
                let period = Duration::from_secs_f64(1.0 / frequency_hz);
                let mut next_tick = time::Instant::now() + period;
                loop {
                    time::sleep_until(next_tick).await;
                    let now = time::Instant::now();
                    let missed = fixed_rate_missed_ticks(now, next_tick, period);
                    context.record_skipped_ticks(missed);
                    next_tick += period * (missed as u32 + 1);
                    if context.is_closing() {
                        break;
                    }
                    context.record_step();
                    let started_at = Instant::now();
                    if let Err(err) = algorithm.step(&mut context).await {
                        tracing::warn!(error = ?err, "algorithm step failed");
                    }
                    context.record_stage_latency("algorithm", None, started_at.elapsed());
                    if context.is_closing() {
                        break;
                    }
                }
            }
        }
        if let Err(err) = algorithm.close(&mut context).await {
            tracing::warn!(error = ?err, "algorithm close failed");
        }
    })
}

pub(super) fn fixed_rate_missed_ticks(
    now: time::Instant,
    scheduled_tick: time::Instant,
    period: Duration,
) -> u64 {
    if now > scheduled_tick + period {
        (now.duration_since(scheduled_tick).as_secs_f64() / period.as_secs_f64()).floor() as u64
    } else {
        0
    }
}
