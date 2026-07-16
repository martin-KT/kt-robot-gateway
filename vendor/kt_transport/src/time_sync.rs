use std::{
    collections::HashMap,
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, Result};

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum ClockKind {
    UnixRealtime,
    Other(String),
}

impl ClockKind {
    pub const fn as_str(&self) -> &str {
        match self {
            Self::UnixRealtime => "unix_realtime",
            Self::Other(value) => value.as_str(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ClockIdentity {
    pub machine_id: String,
    pub boot_id: String,
    pub clock_kind: ClockKind,
}

impl ClockIdentity {
    pub fn new(
        machine_id: impl Into<String>,
        boot_id: impl Into<String>,
        clock_kind: ClockKind,
    ) -> Result<Self> {
        let machine_id = machine_id.into().trim().to_string();
        let boot_id = boot_id.into().trim().to_string();
        if machine_id.is_empty() {
            bail!("clock identity machine_id must not be empty");
        }
        if boot_id.is_empty() {
            bail!("clock identity boot_id must not be empty");
        }
        Ok(Self {
            machine_id,
            boot_id,
            clock_kind,
        })
    }

    pub fn local_unix_realtime() -> Result<Self> {
        Self::new(
            read_trimmed_or("/etc/machine-id", "unknown-machine"),
            read_trimmed_or("/proc/sys/kernel/random/boot_id", "unknown-boot"),
            ClockKind::UnixRealtime,
        )
    }
}

#[derive(Clone, Debug)]
pub struct TimeSyncPing {
    pub sequence: u64,
    pub sender_clock: ClockIdentity,
    pub t0_local_unix_ns: u64,
}

#[derive(Clone, Debug)]
pub struct TimeSyncPong {
    pub sequence: u64,
    pub responder_clock: ClockIdentity,
    pub t0_local_unix_ns: u64,
    pub t1_remote_unix_ns: u64,
    pub t2_remote_unix_ns: u64,
}

#[derive(Clone, Debug)]
pub enum TimeSyncControlFrame {
    Ping(TimeSyncPing),
    Pong(TimeSyncPong),
}

const CONTROL_MAGIC: &[u8; 4] = b"KTSY";
const CONTROL_VERSION: u8 = 1;
const CONTROL_KIND_PING: u8 = 1;
const CONTROL_KIND_PONG: u8 = 2;

pub fn encode_control_frame(frame: &TimeSyncControlFrame) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(CONTROL_MAGIC);
    out.push(CONTROL_VERSION);
    match frame {
        TimeSyncControlFrame::Ping(ping) => {
            out.push(CONTROL_KIND_PING);
            put_u64(&mut out, ping.sequence);
            put_clock_identity(&mut out, &ping.sender_clock)?;
            put_u64(&mut out, ping.t0_local_unix_ns);
        }
        TimeSyncControlFrame::Pong(pong) => {
            out.push(CONTROL_KIND_PONG);
            put_u64(&mut out, pong.sequence);
            put_clock_identity(&mut out, &pong.responder_clock)?;
            put_u64(&mut out, pong.t0_local_unix_ns);
            put_u64(&mut out, pong.t1_remote_unix_ns);
            put_u64(&mut out, pong.t2_remote_unix_ns);
        }
    }
    Ok(out)
}

pub fn decode_control_frame(bytes: &[u8]) -> Result<TimeSyncControlFrame> {
    let mut cursor = DecodeCursor::new(bytes);
    let magic = cursor.read_exact(CONTROL_MAGIC.len())?;
    if magic != CONTROL_MAGIC {
        bail!("invalid time-sync control magic");
    }
    let version = cursor.read_u8()?;
    if version != CONTROL_VERSION {
        bail!("unsupported time-sync control version {version}");
    }
    let kind = cursor.read_u8()?;
    let sequence = cursor.read_u64()?;
    let clock = cursor.read_clock_identity()?;
    let frame = match kind {
        CONTROL_KIND_PING => TimeSyncControlFrame::Ping(TimeSyncPing {
            sequence,
            sender_clock: clock,
            t0_local_unix_ns: cursor.read_u64()?,
        }),
        CONTROL_KIND_PONG => TimeSyncControlFrame::Pong(TimeSyncPong {
            sequence,
            responder_clock: clock,
            t0_local_unix_ns: cursor.read_u64()?,
            t1_remote_unix_ns: cursor.read_u64()?,
            t2_remote_unix_ns: cursor.read_u64()?,
        }),
        _ => bail!("unsupported time-sync control kind {kind}"),
    };
    if !cursor.is_empty() {
        bail!("time-sync control payload had trailing bytes");
    }
    Ok(frame)
}

fn put_clock_identity(out: &mut Vec<u8>, identity: &ClockIdentity) -> Result<()> {
    put_string(out, &identity.machine_id)?;
    put_string(out, &identity.boot_id)?;
    put_string(out, identity.clock_kind.as_str())?;
    Ok(())
}

fn put_string(out: &mut Vec<u8>, value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() > u16::MAX as usize {
        bail!("time-sync string too long");
    }
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

struct DecodeCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> DecodeCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn read_exact(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| anyhow::anyhow!("time-sync control payload offset overflow"))?;
        if end > self.bytes.len() {
            bail!("truncated time-sync control payload");
        }
        let value = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(value)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_exact(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16> {
        let bytes = self.read_exact(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_u64(&mut self) -> Result<u64> {
        let bytes = self.read_exact(8)?;
        Ok(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn read_string(&mut self) -> Result<String> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_exact(len)?;
        Ok(std::str::from_utf8(bytes)?.to_string())
    }

    fn read_clock_identity(&mut self) -> Result<ClockIdentity> {
        let machine_id = self.read_string()?;
        let boot_id = self.read_string()?;
        let clock_kind = match self.read_string()?.as_str() {
            "unix_realtime" => ClockKind::UnixRealtime,
            other => ClockKind::Other(other.to_string()),
        };
        ClockIdentity::new(machine_id, boot_id, clock_kind)
    }

    fn is_empty(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClockSyncSnapshot {
    pub source_clock: ClockIdentity,
    pub source_to_local_offset_ns: i128,
    pub rtt_ns: u64,
    pub skew_ppm: f64,
    pub updated_unix_ns: u64,
}

#[derive(Clone, Debug)]
struct ClockSyncSample {
    offset_ns: i128,
    rtt_ns: u64,
    updated_unix_ns: u64,
}

#[derive(Clone, Debug)]
pub struct ClockSyncEstimator {
    source_clock: ClockIdentity,
    samples: Vec<ClockSyncSample>,
    max_samples: usize,
}

impl ClockSyncEstimator {
    pub fn new(source_clock: ClockIdentity) -> Self {
        Self {
            source_clock,
            samples: Vec::new(),
            max_samples: 16,
        }
    }

    pub fn observe_pong(
        &mut self,
        pong: &TimeSyncPong,
        t3_local_unix_ns: u64,
    ) -> Result<ClockSyncSnapshot> {
        if pong.responder_clock != self.source_clock {
            bail!("pong responder clock does not match estimator source clock");
        }
        self.observe_exchange(
            pong.t0_local_unix_ns,
            pong.t1_remote_unix_ns,
            pong.t2_remote_unix_ns,
            t3_local_unix_ns,
        )
    }

    pub fn observe_exchange(
        &mut self,
        t0_local_unix_ns: u64,
        t1_remote_unix_ns: u64,
        t2_remote_unix_ns: u64,
        t3_local_unix_ns: u64,
    ) -> Result<ClockSyncSnapshot> {
        if t3_local_unix_ns < t0_local_unix_ns {
            bail!("time-sync sample has t3 before t0");
        }
        if t2_remote_unix_ns < t1_remote_unix_ns {
            bail!("time-sync sample has t2 before t1");
        }

        let round_trip_ns = t3_local_unix_ns - t0_local_unix_ns;
        let remote_processing_ns = t2_remote_unix_ns - t1_remote_unix_ns;
        if round_trip_ns < remote_processing_ns {
            bail!("time-sync sample remote processing exceeds round trip");
        }
        let rtt_ns = round_trip_ns - remote_processing_ns;
        let offset_ns = ((t1_remote_unix_ns as i128 - t0_local_unix_ns as i128)
            + (t2_remote_unix_ns as i128 - t3_local_unix_ns as i128))
            / 2;

        self.samples.push(ClockSyncSample {
            offset_ns,
            rtt_ns,
            updated_unix_ns: t3_local_unix_ns,
        });
        self.samples.sort_by_key(|sample| sample.rtt_ns);
        self.samples.truncate(self.max_samples);
        Ok(self.snapshot().expect("sample was just inserted"))
    }

    pub fn snapshot(&self) -> Option<ClockSyncSnapshot> {
        let best = self.samples.iter().min_by_key(|sample| sample.rtt_ns)?;
        Some(ClockSyncSnapshot {
            source_clock: self.source_clock.clone(),
            source_to_local_offset_ns: best.offset_ns,
            rtt_ns: best.rtt_ns,
            skew_ppm: self.skew_ppm(),
            updated_unix_ns: best.updated_unix_ns,
        })
    }

    pub fn snapshot_if_fresh(
        &self,
        now_unix_ns: u64,
        max_age: Duration,
    ) -> Option<ClockSyncSnapshot> {
        let snapshot = self.snapshot()?;
        let max_age_ns = max_age.as_nanos().min(u64::MAX as u128) as u64;
        let age_ns = now_unix_ns.checked_sub(snapshot.updated_unix_ns)?;
        (age_ns <= max_age_ns).then_some(snapshot)
    }

    fn skew_ppm(&self) -> f64 {
        if self.samples.len() < 2 {
            return 0.0;
        }
        let earliest = self
            .samples
            .iter()
            .min_by_key(|sample| sample.updated_unix_ns)
            .expect("len checked");
        let latest = self
            .samples
            .iter()
            .max_by_key(|sample| sample.updated_unix_ns)
            .expect("len checked");
        let elapsed_ns = latest
            .updated_unix_ns
            .saturating_sub(earliest.updated_unix_ns);
        if elapsed_ns == 0 {
            return 0.0;
        }
        let drift_ns = latest.offset_ns - earliest.offset_ns;
        (drift_ns as f64 / elapsed_ns as f64) * 1_000_000.0
    }
}

#[derive(Clone, Debug, Default)]
pub struct ClockSyncRegistry {
    estimators: HashMap<ClockIdentity, ClockSyncEstimator>,
}

impl ClockSyncRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe_pong(
        &mut self,
        pong: &TimeSyncPong,
        t3_local_unix_ns: u64,
    ) -> Result<ClockSyncSnapshot> {
        self.estimators
            .entry(pong.responder_clock.clone())
            .or_insert_with(|| ClockSyncEstimator::new(pong.responder_clock.clone()))
            .observe_pong(pong, t3_local_unix_ns)
    }

    pub fn snapshot(&self, source_clock: &ClockIdentity) -> Option<ClockSyncSnapshot> {
        self.estimators
            .get(source_clock)
            .and_then(ClockSyncEstimator::snapshot)
    }

    pub fn snapshot_if_fresh(
        &self,
        source_clock: &ClockIdentity,
        now_unix_ns: u64,
        max_age: Duration,
    ) -> Option<ClockSyncSnapshot> {
        self.estimators
            .get(source_clock)
            .and_then(|estimator| estimator.snapshot_if_fresh(now_unix_ns, max_age))
    }

    pub fn latest_snapshot_if_fresh(
        &self,
        now_unix_ns: u64,
        max_age: Duration,
    ) -> Option<ClockSyncSnapshot> {
        self.estimators
            .values()
            .filter_map(|estimator| estimator.snapshot_if_fresh(now_unix_ns, max_age))
            .max_by_key(|snapshot| snapshot.updated_unix_ns)
    }
}

pub fn unix_time_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn read_trimmed_or(path: impl AsRef<Path>, fallback: &str) -> String {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(id: &str) -> ClockIdentity {
        ClockIdentity::new(id, "boot", ClockKind::UnixRealtime).unwrap()
    }

    #[test]
    fn control_frame_round_trips_ping_and_pong() {
        let ping = TimeSyncPing {
            sequence: 42,
            sender_clock: clock("sender"),
            t0_local_unix_ns: 1_234,
        };
        let encoded = encode_control_frame(&TimeSyncControlFrame::Ping(ping.clone())).unwrap();
        match decode_control_frame(&encoded).unwrap() {
            TimeSyncControlFrame::Ping(decoded) => {
                assert_eq!(decoded.sequence, ping.sequence);
                assert_eq!(decoded.sender_clock, ping.sender_clock);
                assert_eq!(decoded.t0_local_unix_ns, ping.t0_local_unix_ns);
            }
            TimeSyncControlFrame::Pong(_) => panic!("decoded ping as pong"),
        }

        let pong = TimeSyncPong {
            sequence: 43,
            responder_clock: clock("responder"),
            t0_local_unix_ns: 2_000,
            t1_remote_unix_ns: 2_050,
            t2_remote_unix_ns: 2_060,
        };
        let encoded = encode_control_frame(&TimeSyncControlFrame::Pong(pong.clone())).unwrap();
        match decode_control_frame(&encoded).unwrap() {
            TimeSyncControlFrame::Pong(decoded) => {
                assert_eq!(decoded.sequence, pong.sequence);
                assert_eq!(decoded.responder_clock, pong.responder_clock);
                assert_eq!(decoded.t0_local_unix_ns, pong.t0_local_unix_ns);
                assert_eq!(decoded.t1_remote_unix_ns, pong.t1_remote_unix_ns);
                assert_eq!(decoded.t2_remote_unix_ns, pong.t2_remote_unix_ns);
            }
            TimeSyncControlFrame::Ping(_) => panic!("decoded pong as ping"),
        }
    }

    #[test]
    fn rejects_invalid_control_payload() {
        assert!(decode_control_frame(b"not a valid payload").is_err());
        let mut encoded = encode_control_frame(&TimeSyncControlFrame::Ping(TimeSyncPing {
            sequence: 1,
            sender_clock: clock("sender"),
            t0_local_unix_ns: 1,
        }))
        .unwrap();
        encoded.push(0);
        assert!(decode_control_frame(&encoded).is_err());
    }

    #[test]
    fn computes_zero_offset_for_symmetric_no_offset_exchange() {
        let mut estimator = ClockSyncEstimator::new(clock("source"));
        let snapshot = estimator
            .observe_exchange(1_000, 1_050, 1_050, 1_100)
            .unwrap();
        assert_eq!(snapshot.source_to_local_offset_ns, 0);
        assert_eq!(snapshot.rtt_ns, 100);
        assert_eq!(snapshot.skew_ppm, 0.0);
    }

    #[test]
    fn computes_known_positive_source_to_local_offset() {
        let mut estimator = ClockSyncEstimator::new(clock("source"));
        let snapshot = estimator
            .observe_exchange(1_000, 1_250, 1_250, 1_100)
            .unwrap();
        assert_eq!(snapshot.source_to_local_offset_ns, 200);
        assert_eq!(snapshot.rtt_ns, 100);
    }

    #[test]
    fn computes_known_negative_source_to_local_offset() {
        let mut estimator = ClockSyncEstimator::new(clock("source"));
        let snapshot = estimator.observe_exchange(1_000, 850, 850, 1_100).unwrap();
        assert_eq!(snapshot.source_to_local_offset_ns, -200);
        assert_eq!(snapshot.rtt_ns, 100);
    }

    #[test]
    fn lower_rtt_sample_remains_authoritative_for_offset() {
        let mut estimator = ClockSyncEstimator::new(clock("source"));
        estimator
            .observe_exchange(1_000, 1_300, 1_300, 1_300)
            .unwrap();
        let snapshot = estimator
            .observe_exchange(2_000, 2_050, 2_050, 2_100)
            .unwrap();
        assert_eq!(snapshot.source_to_local_offset_ns, 0);
        assert_eq!(snapshot.rtt_ns, 100);
    }

    #[test]
    fn estimates_positive_skew_from_offset_drift() {
        let mut estimator = ClockSyncEstimator::new(clock("source"));
        estimator
            .observe_exchange(1_000_000_000, 1_000_000_050, 1_000_000_050, 1_000_000_100)
            .unwrap();
        let snapshot = estimator
            .observe_exchange(2_000_000_000, 2_000_001_050, 2_000_001_050, 2_000_000_100)
            .unwrap();
        assert!(
            snapshot.skew_ppm > 0.9 && snapshot.skew_ppm < 1.1,
            "{}",
            snapshot.skew_ppm
        );
    }

    #[test]
    fn rejects_invalid_timestamp_ordering() {
        let mut estimator = ClockSyncEstimator::new(clock("source"));
        assert!(estimator.observe_exchange(100, 150, 150, 90).is_err());
        assert!(estimator.observe_exchange(100, 160, 150, 200).is_err());
        assert!(estimator.observe_exchange(100, 100, 300, 200).is_err());
    }

    #[test]
    fn registry_keeps_clock_identities_independent() {
        let mut registry = ClockSyncRegistry::new();
        let a = clock("a");
        let b = clock("b");
        registry
            .observe_pong(
                &TimeSyncPong {
                    sequence: 1,
                    responder_clock: a.clone(),
                    t0_local_unix_ns: 1_000,
                    t1_remote_unix_ns: 1_050,
                    t2_remote_unix_ns: 1_050,
                },
                1_100,
            )
            .unwrap();
        assert!(registry.snapshot(&a).is_some());
        assert!(registry.snapshot(&b).is_none());
    }

    #[test]
    fn registry_can_require_fresh_snapshots() {
        let mut registry = ClockSyncRegistry::new();
        let source = clock("source");
        registry
            .observe_pong(
                &TimeSyncPong {
                    sequence: 1,
                    responder_clock: source.clone(),
                    t0_local_unix_ns: 1_000,
                    t1_remote_unix_ns: 1_050,
                    t2_remote_unix_ns: 1_050,
                },
                1_100,
            )
            .unwrap();
        assert!(registry
            .snapshot_if_fresh(&source, 1_150, Duration::from_nanos(100))
            .is_some());
        assert!(registry
            .snapshot_if_fresh(&source, 1_250, Duration::from_nanos(100))
            .is_none());
    }

    #[test]
    fn local_clock_identity_has_non_empty_fields() {
        let identity = ClockIdentity::local_unix_realtime().unwrap();
        assert!(!identity.machine_id.trim().is_empty());
        assert!(!identity.boot_id.trim().is_empty());
        assert_eq!(identity.clock_kind.as_str(), "unix_realtime");
    }
}
