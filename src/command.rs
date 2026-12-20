//! Command-lane safety for `MotorSample` (locomotion).
//!
//! Bad samples are rejected with counters; they must not fail `Process::step`.
//! Auxiliary `kt/command/command` is a snapshot relay, not this policy.

use anyhow::Result;
use kt_messages::raw::motor_sample_generated::kt::messages::motor_sample as motor;
use serde_json::Value;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Tunables (package/instance `config.command`, optional).
#[derive(Debug, Clone)]
pub struct CommandPolicy {
    /// Emit an explicit zero once when no command was accepted for this long.
    pub stale_timeout_ms: u64,
    /// Optional |linear.x| clamp (m/s). `None` = do not enforce.
    pub max_linear_m_s: Option<f64>,
    /// Optional |angular.z| clamp (rad/s). `None` = do not enforce.
    pub max_angular_rad_s: Option<f64>,
    /// Gateway session id stamped on explicit zeros; also used when sample omits session_id.
    pub session_id: String,
}

impl Default for CommandPolicy {
    fn default() -> Self {
        Self {
            stale_timeout_ms: 250,
            max_linear_m_s: None,
            max_angular_rad_s: None,
            session_id: format!("gw-{}", unix_time_ns()),
        }
    }
}

impl CommandPolicy {
    pub fn from_config(config: &Value) -> Result<Self> {
        let mut policy = Self::default();
        let Some(obj) = config.get("command") else {
            return Ok(policy);
        };
        if let Some(ms) = obj.get("stale_timeout_ms") {
            policy.stale_timeout_ms = ms
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("command.stale_timeout_ms must be an integer"))?;
        }
        if let Some(v) = obj.get("max_linear_m_s") {
            if v.is_null() {
                policy.max_linear_m_s = None;
            } else {
                policy.max_linear_m_s = Some(
                    v.as_f64()
                        .ok_or_else(|| anyhow::anyhow!("command.max_linear_m_s must be a number"))?,
                );
            }
        }
        if let Some(v) = obj.get("max_angular_rad_s") {
            if v.is_null() {
                policy.max_angular_rad_s = None;
            } else {
                policy.max_angular_rad_s = Some(
                    v.as_f64()
                        .ok_or_else(|| anyhow::anyhow!("command.max_angular_rad_s must be a number"))?,
                );
            }
        }
        if let Some(id) = obj.get("session_id").and_then(|v| v.as_str()) {
            if !id.is_empty() {
                policy.session_id = id.to_owned();
            }
        }
        Ok(policy)
    }
}

#[derive(Debug, Default, Clone)]
pub struct CommandCounters {
    pub accepted: u64,
    pub invalid: u64,
    pub expired: u64,
    pub out_of_order: u64,
    pub duplicate: u64,
    pub stale_owner: u64,
    pub out_of_range: u64,
    pub stale_zero: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    Invalid,
    Expired,
    OutOfOrder,
    Duplicate,
    StaleOwner,
    OutOfRange,
}

impl RejectReason {
    /// Stable counter / status label (Phase 4 status may surface these).
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Expired => "expired",
            Self::OutOfOrder => "out_of_order",
            Self::Duplicate => "duplicate",
            Self::StaleOwner => "stale_owner",
            Self::OutOfRange => "out_of_range",
        }
    }
}

/// Per command-input lane state (one for locomotion today).
#[derive(Debug)]
pub struct CommandLane {
    pub policy: CommandPolicy,
    pub counters: CommandCounters,
    payload: Vec<u8>,
    /// Session id of the last *accepted* upstream command.
    upstream_session: String,
    last_sequence: Option<u64>,
    ownership_revision: u64,
    pub(crate) last_accept: Option<Instant>,
    /// True after we have accepted at least one live command.
    armed: bool,
    /// True after emitting a stale zero until a new command is accepted.
    published_stale_zero: bool,
}

impl CommandLane {
    pub fn new(policy: CommandPolicy) -> Self {
        Self {
            policy,
            counters: CommandCounters::default(),
            payload: Vec::new(),
            upstream_session: String::new(),
            last_sequence: None,
            ownership_revision: 0,
            last_accept: None,
            armed: false,
            published_stale_zero: false,
        }
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    pub fn has_payload(&self) -> bool {
        !self.payload.is_empty()
    }

    /// Apply one MotorSample. On reject, counters update and payload is unchanged.
    pub fn accept_motor(&mut self, payload: &[u8], now_unix_ns: u64) -> Result<(), RejectReason> {
        let sample = match motor::root_as_motor_sample(payload) {
            Ok(s) => s,
            Err(_) => {
                self.counters.invalid += 1;
                return Err(RejectReason::Invalid);
            }
        };

        let expires = sample.expires_unix_ns();
        if expires != 0 && expires <= now_unix_ns {
            self.counters.expired += 1;
            return Err(RejectReason::Expired);
        }

        if let Err(reason) = self.check_limits(&sample) {
            self.bump(reason);
            return Err(reason);
        }

        let session = sample.session_id().unwrap_or("").to_owned();
        let sequence = sample.sequence();
        let ownership = sample.ownership_revision();

        if self.armed && session == self.upstream_session {
            if ownership < self.ownership_revision {
                self.counters.stale_owner += 1;
                return Err(RejectReason::StaleOwner);
            }
            if ownership > self.ownership_revision {
                // New owner in the same session string: reset sequence tracking.
                self.ownership_revision = ownership;
                self.last_sequence = None;
            }
            if let Some(last) = self.last_sequence {
                if sequence == last {
                    self.counters.duplicate += 1;
                    return Err(RejectReason::Duplicate);
                }
                if sequence < last {
                    self.counters.out_of_order += 1;
                    return Err(RejectReason::OutOfOrder);
                }
            }
        } else if self.armed && session != self.upstream_session {
            // New upstream session: accept and reset sequence / ownership baseline.
            self.last_sequence = None;
            self.ownership_revision = ownership;
        } else {
            self.ownership_revision = ownership;
        }

        self.upstream_session = session;
        self.last_sequence = Some(sequence);
        self.ownership_revision = self.ownership_revision.max(ownership);
        self.payload = payload.to_vec();
        self.last_accept = Some(Instant::now());
        self.armed = true;
        self.published_stale_zero = false;
        self.counters.accepted += 1;
        Ok(())
    }

    fn check_limits(&self, sample: &motor::MotorSample<'_>) -> Result<(), RejectReason> {
        let Some(loco) = sample.locomotion() else {
            return Ok(());
        };
        if let Some(max) = self.policy.max_linear_m_s {
            let x = loco
                .translational_velocity()
                .map(|v| v.x() as f64)
                .unwrap_or(0.0);
            if x.abs() > max {
                return Err(RejectReason::OutOfRange);
            }
        }
        if let Some(max) = self.policy.max_angular_rad_s {
            let z = loco
                .rotational_velocity()
                .map(|v| v.z() as f64)
                .unwrap_or(0.0);
            if z.abs() > max {
                return Err(RejectReason::OutOfRange);
            }
        }
        Ok(())
    }

    fn bump(&mut self, reason: RejectReason) {
        match reason {
            RejectReason::Invalid => self.counters.invalid += 1,
            RejectReason::Expired => self.counters.expired += 1,
            RejectReason::OutOfOrder => self.counters.out_of_order += 1,
            RejectReason::Duplicate => self.counters.duplicate += 1,
            RejectReason::StaleOwner => self.counters.stale_owner += 1,
            RejectReason::OutOfRange => self.counters.out_of_range += 1,
        }
    }

    /// If armed and stale, replace payload with an explicit zero (new sequence) once.
    /// Returns true when a stale zero was produced this call.
    pub fn maybe_stale_zero(&mut self, now_unix_ns: u64) -> bool {
        if !self.armed || self.published_stale_zero || self.policy.stale_timeout_ms == 0 {
            return false;
        }
        let Some(last) = self.last_accept else {
            return false;
        };
        if last.elapsed().as_millis() < u128::from(self.policy.stale_timeout_ms) {
            return false;
        }
        let next_seq = self.last_sequence.map(|s| s.saturating_add(1)).unwrap_or(1);
        self.payload = zero_motor_sample(
            &self.policy.session_id,
            next_seq,
            self.ownership_revision,
            now_unix_ns,
        );
        self.last_sequence = Some(next_seq);
        self.published_stale_zero = true;
        self.counters.stale_zero += 1;
        // Keep armed so another timeout can fire after a future live command.
        // last_accept left as-is so we do not immediately re-fire; published_stale_zero gates that.
        true
    }
}

/// Zero locomotion MotorSample. Uses a *new* sequence (stale release), never a replay.
pub fn zero_motor_sample(
    session_id: &str,
    sequence: u64,
    ownership_revision: u64,
    emitted_unix_ns: u64,
) -> Vec<u8> {
    let mut builder = flatbuffers::FlatBufferBuilder::new();
    let session = builder.create_string(session_id);
    let translational = motor::Vector3::create(
        &mut builder,
        &motor::Vector3Args {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
    );
    let rotational = motor::Vector3::create(
        &mut builder,
        &motor::Vector3Args {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
    );
    let locomotion = motor::VelocityTarget::create(
        &mut builder,
        &motor::VelocityTargetArgs {
            translational_velocity: Some(translational),
            rotational_velocity: Some(rotational),
        },
    );
    let root = motor::MotorSample::create(
        &mut builder,
        &motor::MotorSampleArgs {
            locomotion: Some(locomotion),
            emitted_unix_ns,
            session_id: Some(session),
            sequence,
            ownership_revision,
            expires_unix_ns: 0,
            ..Default::default()
        },
    );
    motor::finish_motor_sample_buffer(&mut builder, root);
    builder.finished_data().to_vec()
}

fn unix_time_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

/// Build a MotorSample for tests / helpers.
pub fn motor_command(
    linear_x: f32,
    angular_z: f32,
    sequence: u64,
    session_id: &str,
    ownership_revision: u64,
    expires_unix_ns: u64,
    emitted_unix_ns: u64,
) -> Vec<u8> {
    let mut builder = flatbuffers::FlatBufferBuilder::new();
    let session = builder.create_string(session_id);
    let translational = motor::Vector3::create(
        &mut builder,
        &motor::Vector3Args {
            x: linear_x,
            y: 0.0,
            z: 0.0,
        },
    );
    let rotational = motor::Vector3::create(
        &mut builder,
        &motor::Vector3Args {
            x: 0.0,
            y: 0.0,
            z: angular_z,
        },
    );
    let locomotion = motor::VelocityTarget::create(
        &mut builder,
        &motor::VelocityTargetArgs {
            translational_velocity: Some(translational),
            rotational_velocity: Some(rotational),
        },
    );
    let root = motor::MotorSample::create(
        &mut builder,
        &motor::MotorSampleArgs {
            locomotion: Some(locomotion),
            emitted_unix_ns,
            session_id: Some(session),
            sequence,
            ownership_revision,
            expires_unix_ns,
            ..Default::default()
        },
    );
    motor::finish_motor_sample_buffer(&mut builder, root);
    builder.finished_data().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy_limits() -> CommandPolicy {
        CommandPolicy {
            stale_timeout_ms: 50,
            max_linear_m_s: Some(0.26),
            max_angular_rad_s: Some(1.82),
            session_id: "gw-test".into(),
        }
    }

    #[test]
    fn accepts_new_sequence_and_rejects_duplicate_and_out_of_order() {
        let mut lane = CommandLane::new(policy_limits());
        let now = unix_time_ns();
        let a = motor_command(0.1, 0.0, 1, "host", 1, 0, now);
        assert!(lane.accept_motor(&a, now).is_ok());
        assert!(matches!(
            lane.accept_motor(&a, now),
            Err(RejectReason::Duplicate)
        ));
        let older = motor_command(0.1, 0.0, 0, "host", 1, 0, now);
        assert!(matches!(
            lane.accept_motor(&older, now),
            Err(RejectReason::OutOfOrder)
        ));
        assert_eq!(lane.counters.accepted, 1);
        assert_eq!(lane.counters.duplicate, 1);
        assert_eq!(lane.counters.out_of_order, 1);
    }

    #[test]
    fn rejects_expired_and_out_of_range() {
        let mut lane = CommandLane::new(policy_limits());
        let now = 1_000_000u64;
        let expired = motor_command(0.1, 0.0, 1, "host", 0, now - 1, now);
        assert!(matches!(
            lane.accept_motor(&expired, now),
            Err(RejectReason::Expired)
        ));
        let fast = motor_command(1.0, 0.0, 2, "host", 0, 0, now);
        assert!(matches!(
            lane.accept_motor(&fast, now),
            Err(RejectReason::OutOfRange)
        ));
    }

    #[test]
    fn stale_owner_and_session_reset() {
        let mut lane = CommandLane::new(policy_limits());
        let now = unix_time_ns();
        let first = motor_command(0.1, 0.0, 5, "host", 2, 0, now);
        assert!(lane.accept_motor(&first, now).is_ok());
        let stale = motor_command(0.1, 0.0, 6, "host", 1, 0, now);
        assert!(matches!(
            lane.accept_motor(&stale, now),
            Err(RejectReason::StaleOwner)
        ));
        // New session may reuse a low sequence.
        let other = motor_command(0.05, 0.0, 1, "host-b", 0, 0, now);
        assert!(lane.accept_motor(&other, now).is_ok());
    }

    #[test]
    fn stale_timeout_emits_zero_once_with_new_sequence() {
        let mut lane = CommandLane::new(policy_limits());
        let now = unix_time_ns();
        let live = motor_command(0.1, 0.2, 3, "host", 1, 0, now);
        assert!(lane.accept_motor(&live, now).is_ok());
        lane.last_accept = Some(Instant::now() - std::time::Duration::from_millis(100));
        assert!(lane.maybe_stale_zero(now));
        let sample = motor::root_as_motor_sample(lane.payload()).unwrap();
        assert_eq!(sample.sequence(), 4);
        assert_eq!(sample.session_id(), Some("gw-test"));
        let loco = sample.locomotion().unwrap();
        assert_eq!(loco.translational_velocity().unwrap().x(), 0.0);
        assert_eq!(loco.rotational_velocity().unwrap().z(), 0.0);
        assert!(!lane.maybe_stale_zero(now));
        assert_eq!(lane.counters.stale_zero, 1);
    }

    #[test]
    fn invalid_bytes_do_not_bail() {
        let mut lane = CommandLane::new(CommandPolicy::default());
        assert!(matches!(
            lane.accept_motor(b"not-a-motor", 0),
            Err(RejectReason::Invalid)
        ));
        assert_eq!(lane.counters.invalid, 1);
    }
}
