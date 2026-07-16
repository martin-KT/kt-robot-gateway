//! Append-only robot driver recording core.
//!
//! Recording is runtime-controlled by the robot driver HTTP recording endpoint. The default recording
//! root is `robot-driver-recordings` and can be overridden with `KT_ROBOT_DRIVER_RECORDING_DIR`. A recorder
//! appends raw payload bytes to `payloads.bin` and writes one inspectable JSON object per sample to
//! `metadata.jsonl`. Each metadata row points at a byte offset/length inside the payload store and
//! carries source/local timing metadata for later alignment.

use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{BufWriter, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use kt_common::MessageFrame;
use kt_messages::{
    motor::motor_sample, observability::node_metrics, proprioception::proprioception_sample,
    vision::vision_sample,
};
use kt_transport::{
    api::{SourceMeta, SourceSample},
    time_sync::{ClockKind, ClockSyncSnapshot},
};
use serde::Serialize;

const DEFAULT_PAYLOAD_FILE: &str = "payloads.bin";
const DEFAULT_METADATA_FILE: &str = "metadata.jsonl";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderConfig {
    pub output_dir: PathBuf,
}

impl RecorderConfig {
    pub fn from_env() -> Self {
        Self {
            output_dir: env::var_os("KT_ROBOT_DRIVER_RECORDING_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("robot-driver-recordings")),
        }
    }
}

#[derive(Debug)]
pub struct Recorder {
    payload_path: PathBuf,
    metadata_path: PathBuf,
    payload_file: File,
    metadata_file: BufWriter<File>,
    next_record_id: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ClockIdentityRecord {
    pub machine_id: String,
    pub boot_id: String,
    pub clock_kind: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RecordMetadataRow {
    pub record_id: u64,
    pub channel: String,
    pub source_id: String,
    pub datatype: String,
    pub payload_path: String,
    pub payload_offset: u64,
    pub payload_len: u64,
    pub source_timestamp_ns: Option<u64>,
    pub aligned_timestamp_ns: Option<i128>,
    pub received_unix_ns: Option<u64>,
    pub source_clock_identity: Option<ClockIdentityRecord>,
    pub source_to_local_offset_ns: Option<i128>,
    pub rtt_ns: Option<u64>,
    pub skew_ppm: Option<f64>,
}

impl Recorder {
    pub fn open(output_dir: impl AsRef<Path>) -> Result<Self> {
        let output_dir = output_dir.as_ref();
        fs::create_dir_all(output_dir)
            .with_context(|| format!("create recording directory '{}'", output_dir.display()))?;
        let payload_path = output_dir.join(DEFAULT_PAYLOAD_FILE);
        let metadata_path = output_dir.join(DEFAULT_METADATA_FILE);
        let mut payload_file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&payload_path)
            .with_context(|| format!("open payload store '{}'", payload_path.display()))?;
        let next_record_id = next_record_id(&metadata_path)?;
        payload_file
            .seek(SeekFrom::End(0))
            .with_context(|| format!("seek payload store '{}'", payload_path.display()))?;
        let metadata_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&metadata_path)
            .with_context(|| format!("open metadata index '{}'", metadata_path.display()))?;

        Ok(Self {
            payload_path,
            metadata_path,
            payload_file,
            metadata_file: BufWriter::new(metadata_file),
            next_record_id,
        })
    }

    pub fn payload_path(&self) -> &Path {
        &self.payload_path
    }

    pub fn metadata_path(&self) -> &Path {
        &self.metadata_path
    }

    pub fn record_sample(
        &mut self,
        channel: impl AsRef<str>,
        datatype: impl AsRef<str>,
        sample: &SourceSample<MessageFrame>,
    ) -> Result<RecordMetadataRow> {
        self.record_bytes(
            channel.as_ref(),
            sample.source.as_str(),
            datatype.as_ref(),
            sample.value.bytes.as_ref(),
            &sample.meta,
        )
    }

    pub fn record_bytes(
        &mut self,
        channel: &str,
        source_id: &str,
        datatype: &str,
        payload: &[u8],
        meta: &SourceMeta,
    ) -> Result<RecordMetadataRow> {
        let source_timestamp_ns = extract_source_timestamp_ns(datatype, payload)
            .with_context(|| format!("extract timestamp for datatype '{datatype}'"))?;
        let payload_offset = self
            .payload_file
            .seek(SeekFrom::End(0))
            .context("seek payload store before append")?;
        self.payload_file
            .write_all(payload)
            .context("append payload bytes")?;
        self.payload_file.flush().context("flush payload bytes")?;

        let clock = meta.clock.as_ref();
        let row = RecordMetadataRow {
            record_id: self.next_record_id,
            channel: channel.to_string(),
            source_id: source_id.to_string(),
            datatype: datatype.to_string(),
            payload_path: DEFAULT_PAYLOAD_FILE.to_string(),
            payload_offset,
            payload_len: payload.len() as u64,
            source_timestamp_ns,
            aligned_timestamp_ns: aligned_timestamp_ns(source_timestamp_ns, clock),
            received_unix_ns: meta.received_unix_ns,
            source_clock_identity: clock.map(clock_identity_record),
            source_to_local_offset_ns: clock.map(|snapshot| snapshot.source_to_local_offset_ns),
            rtt_ns: clock.map(|snapshot| snapshot.rtt_ns),
            skew_ppm: clock.map(|snapshot| snapshot.skew_ppm),
        };

        serde_json::to_writer(&mut self.metadata_file, &row).context("write metadata JSON row")?;
        self.metadata_file
            .write_all(b"\n")
            .context("terminate metadata JSONL row")?;
        self.metadata_file.flush().context("flush metadata JSONL")?;
        self.next_record_id = self.next_record_id.saturating_add(1);
        Ok(row)
    }
}

pub fn extract_source_timestamp_ns(datatype: &str, payload: &[u8]) -> Result<Option<u64>> {
    match datatype {
        vision_sample::DATATYPE => Ok(nonzero(vision_sample::read(payload)?.captured_unix_ns())),
        proprioception_sample::DATATYPE => Ok(nonzero(
            proprioception_sample::read(payload)?.emitted_unix_ns(),
        )),
        motor_sample::DATATYPE => Ok(nonzero(motor_sample::read(payload)?.emitted_unix_ns())),
        node_metrics::DATATYPE => Ok(None),
        _ => Ok(None),
    }
}

fn aligned_timestamp_ns(
    source_timestamp_ns: Option<u64>,
    clock: Option<&ClockSyncSnapshot>,
) -> Option<i128> {
    Some(source_timestamp_ns? as i128 + clock?.source_to_local_offset_ns)
}

fn clock_identity_record(snapshot: &ClockSyncSnapshot) -> ClockIdentityRecord {
    ClockIdentityRecord {
        machine_id: snapshot.source_clock.machine_id.clone(),
        boot_id: snapshot.source_clock.boot_id.clone(),
        clock_kind: clock_kind_name(&snapshot.source_clock.clock_kind).to_string(),
    }
}

fn clock_kind_name(kind: &ClockKind) -> &str {
    match kind {
        ClockKind::UnixRealtime => "unix_realtime",
        ClockKind::Other(value) => value.as_str(),
    }
}

fn nonzero(value: u64) -> Option<u64> {
    (value != 0).then_some(value)
}

fn next_record_id(metadata_path: &Path) -> Result<u64> {
    let Ok(contents) = fs::read_to_string(metadata_path) else {
        return Ok(0);
    };
    let count = contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    Ok(count.min(u64::MAX as usize) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    use bytes::Bytes;
    use kt_messages::{
        generated::motor_sample_generated::bow::data::{MotorSample, MotorSampleArgs},
        proprioception::proprioception_sample::{self, RawJoint},
        vision::vision_sample::VisionSampleMeta,
    };
    use kt_transport::{
        api::SourceId,
        time_sync::{ClockIdentity, ClockKind},
    };

    fn temp_recording_dir(test_name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!("robot-driver-recording-{test_name}-{nonce}"))
    }

    fn source_sample(source: &str, payload: Bytes, meta: SourceMeta) -> SourceSample<MessageFrame> {
        SourceSample {
            source: SourceId::new(source).unwrap(),
            value: MessageFrame::new(payload),
            observed_at: std::time::Instant::now(),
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

    #[test]
    fn recording_extracts_known_payload_timestamps_to_jsonl() {
        let dir = temp_recording_dir("timestamps");
        let mut recorder = Recorder::open(&dir).unwrap();
        let meta = SourceMeta {
            received_unix_ns: Some(999),
            ..Default::default()
        };
        let vision = vision_sample::build(
            b"jpeg",
            &VisionSampleMeta {
                captured_unix_ns: 111,
                ..Default::default()
            },
        );
        let proprioception = proprioception_sample::build_raw_joints(&[one_joint()], 222);
        let motor = motor_with_timestamp(333);

        let rows = [
            recorder
                .record_sample(
                    "vision",
                    vision_sample::DATATYPE,
                    &source_sample("camera", vision, meta.clone()),
                )
                .unwrap(),
            recorder
                .record_sample(
                    "proprioception_in",
                    proprioception_sample::DATATYPE,
                    &source_sample("arms", proprioception, meta.clone()),
                )
                .unwrap(),
            recorder
                .record_sample(
                    "locomotion",
                    motor_sample::DATATYPE,
                    &source_sample("teleop", motor, meta),
                )
                .unwrap(),
        ];

        assert_eq!(rows[0].record_id, 0);
        assert_eq!(rows[1].record_id, 1);
        assert_eq!(rows[2].record_id, 2);
        assert_eq!(rows[0].source_timestamp_ns, Some(111));
        assert_eq!(rows[1].source_timestamp_ns, Some(222));
        assert_eq!(rows[2].source_timestamp_ns, Some(333));

        let jsonl = fs::read_to_string(dir.join(DEFAULT_METADATA_FILE)).unwrap();
        let parsed = jsonl
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0]["source_timestamp_ns"], 111);
        assert_eq!(parsed[1]["datatype"], proprioception_sample::DATATYPE);
        assert_eq!(parsed[2]["channel"], "locomotion");
    }

    #[test]
    fn unknown_and_metrics_payloads_record_without_source_timestamp() {
        let dir = temp_recording_dir("unknown");
        let mut recorder = Recorder::open(&dir).unwrap();
        let sample = source_sample(
            "node",
            Bytes::from_static(b"not-flatbuffer"),
            SourceMeta {
                received_unix_ns: Some(444),
                ..Default::default()
            },
        );

        let metrics = recorder
            .record_sample("metrics_in", node_metrics::DATATYPE, &sample)
            .unwrap();
        let unknown = recorder
            .record_sample("other", "vendor/unknown", &sample)
            .unwrap();

        assert_eq!(metrics.source_timestamp_ns, None);
        assert_eq!(unknown.source_timestamp_ns, None);
        assert_eq!(metrics.received_unix_ns, Some(444));
        assert_eq!(unknown.received_unix_ns, Some(444));
    }

    #[test]
    fn aligned_timestamp_uses_signed_source_to_local_offset() {
        let dir = temp_recording_dir("aligned");
        let mut recorder = Recorder::open(&dir).unwrap();
        let clock = ClockSyncSnapshot {
            source_clock: ClockIdentity::new("machine", "boot", ClockKind::UnixRealtime).unwrap(),
            source_to_local_offset_ns: -25,
            rtt_ns: 1_000,
            skew_ppm: 1.5,
            updated_unix_ns: 777,
        };
        let sample = source_sample(
            "camera",
            vision_sample::build(
                b"jpeg",
                &VisionSampleMeta {
                    captured_unix_ns: 1_000,
                    ..Default::default()
                },
            ),
            SourceMeta {
                clock: Some(clock),
                received_unix_ns: Some(1_111),
                ..Default::default()
            },
        );

        let row = recorder
            .record_sample("vision", vision_sample::DATATYPE, &sample)
            .unwrap();

        assert_eq!(row.source_timestamp_ns, Some(1_000));
        assert_eq!(row.aligned_timestamp_ns, Some(975));
        assert_eq!(row.source_to_local_offset_ns, Some(-25));
        assert_eq!(row.rtt_ns, Some(1_000));
        assert_eq!(row.skew_ppm, Some(1.5));
        assert_eq!(
            row.source_clock_identity.as_ref().unwrap().clock_kind,
            "unix_realtime"
        );
    }

    #[test]
    fn payload_offsets_and_lengths_match_written_bytes() {
        let dir = temp_recording_dir("payloads");
        let mut recorder = Recorder::open(&dir).unwrap();
        let first = Bytes::from_static(b"abc");
        let second = Bytes::from_static(b"defgh");

        let row_a = recorder
            .record_sample(
                "unknown",
                "vendor/blob",
                &source_sample("a", first.clone(), SourceMeta::default()),
            )
            .unwrap();
        let row_b = recorder
            .record_sample(
                "unknown",
                "vendor/blob",
                &source_sample("b", second.clone(), SourceMeta::default()),
            )
            .unwrap();

        assert_eq!(row_a.payload_offset, 0);
        assert_eq!(row_a.payload_len, 3);
        assert_eq!(row_b.payload_offset, 3);
        assert_eq!(row_b.payload_len, 5);
        let payloads = fs::read(dir.join(DEFAULT_PAYLOAD_FILE)).unwrap();
        assert_eq!(
            &payloads[row_a.payload_offset as usize..][..row_a.payload_len as usize],
            b"abc"
        );
        assert_eq!(
            &payloads[row_b.payload_offset as usize..][..row_b.payload_len as usize],
            b"defgh"
        );
    }

    #[test]
    fn bad_known_payload_returns_explicit_decode_error() {
        let dir = temp_recording_dir("bad-known");
        let mut recorder = Recorder::open(&dir).unwrap();
        let err = recorder
            .record_sample(
                "vision",
                vision_sample::DATATYPE,
                &source_sample("camera", Bytes::from_static(b"bad"), SourceMeta::default()),
            )
            .unwrap_err();

        assert!(err.to_string().contains("extract timestamp"));
    }
}
