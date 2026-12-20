use anyhow::{bail, Context, Result};
use kt_messages::raw::{
    audio_sample_generated::kt::messages::audio_sample as audio,
    blob_sample_generated::kt::messages::blob_sample as blob,
    command_generated::kt::messages::command as aux,
    element_array_generated::kt::messages::element_array as elements,
    exteroception_sample_generated::kt::messages::exteroception_sample as extero,
    interoception_sample_generated::kt::messages::interoception_sample as intero,
    motor_sample_generated::kt::messages::motor_sample as motor,
    node_metrics_generated::kt::messages::node_metrics as metrics,
    proprioception_sample_generated::kt::messages::proprioception_sample as proprio,
    tactile_sample_generated::kt::messages::tactile_sample as tactile,
    vision_sample_generated::kt::messages::vision_sample as vision,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use crate::command::{CommandLane, CommandPolicy};
use crate::route::{
    default_routes, has_file_identifier, routes_from_config, DeliveryClass, Route, ValidateLevel,
};
use crate::stats::StepStats;

type SourceMap = BTreeMap<String, Box<[u8]>>;
/// Ordered `(source_id, payload)` frames for one stream step (no per-source collapse).
type StreamBatch = Vec<(String, Box<[u8]>)>;

pub struct Relay {
    pub(crate) routes: Vec<Route>,
    streams: BTreeMap<String, StreamBatch>,
    snapshots: BTreeMap<String, SourceMap>,
    snapshot_dirty: BTreeMap<String, BTreeSet<String>>,
    collects: BTreeMap<String, SourceMap>,
    collect_dirty: BTreeSet<String>,
    merges: BTreeMap<String, SourceMap>,
    merge_dirty: BTreeSet<String>,
    /// Locomotion command lane (Phase 3 safety).
    pub(crate) locomotion: CommandLane,
    /// `(lane_input, source_id)` → last successful accept.
    last_ok: BTreeMap<(String, String), Instant>,
    /// Rate-limit clock per `(lane, source)`.
    last_rate: BTreeMap<(String, String), Instant>,
    stale_after_ms: u128,
    disconnected_after_ms: u128,
    status_heartbeat_ms: u128,
    status_dirty: bool,
    last_status_write: Option<Instant>,
    pub(crate) stats: StepStats,
}

impl Default for Relay {
    fn default() -> Self {
        Self::with_routes(default_routes())
    }
}

impl Relay {
    pub fn with_routes(routes: Vec<Route>) -> Self {
        Self::with_routes_and_policy(routes, CommandPolicy::default())
    }

    pub fn with_routes_and_policy(routes: Vec<Route>, policy: CommandPolicy) -> Self {
        let setting = |key, default| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse::<u128>().ok())
                .unwrap_or(default)
        };
        Self {
            routes,
            streams: BTreeMap::new(),
            snapshots: BTreeMap::new(),
            snapshot_dirty: BTreeMap::new(),
            collects: BTreeMap::new(),
            collect_dirty: BTreeSet::new(),
            merges: BTreeMap::new(),
            merge_dirty: BTreeSet::new(),
            locomotion: CommandLane::new(policy),
            last_ok: BTreeMap::new(),
            last_rate: BTreeMap::new(),
            stale_after_ms: setting("KT_STALE_AFTER_MS", 1200),
            disconnected_after_ms: setting("KT_DISCONNECTED_AFTER_MS", 3000),
            status_heartbeat_ms: setting("KT_STATUS_HEARTBEAT_MS", 1000),
            status_dirty: true,
            last_status_write: None,
            stats: StepStats::default(),
        }
    }

    pub fn from_config(config: &Value) -> Result<Self> {
        Ok(Self::with_routes_and_policy(
            routes_from_config(config)?,
            CommandPolicy::from_config(config)?,
        ))
    }

    /// Ordered stream frames for `input` this step (test helper).
    pub(crate) fn stream_frames(&self, input: &str) -> &[(String, Box<[u8]>)] {
        static EMPTY: std::sync::OnceLock<StreamBatch> = std::sync::OnceLock::new();
        self.streams
            .get(input)
            .map(Vec::as_slice)
            .unwrap_or_else(|| EMPTY.get_or_init(Vec::new).as_slice())
    }

    /// Move stream frames out for publishing (avoids an extra payload copy).
    pub fn take_stream_frames(&mut self, input: &str) -> StreamBatch {
        self.streams.remove(input).unwrap_or_default()
    }

    pub fn begin_batch(&mut self, route: &Route) {
        match route.class {
            DeliveryClass::Stream => {
                self.streams.insert(route.input.clone(), StreamBatch::new());
            }
            DeliveryClass::Snapshot => {
                self.snapshot_dirty
                    .insert(route.input.clone(), BTreeSet::new());
            }
            _ => {}
        }
    }

    /// Accept an owned payload (from `RawMessage::into_payload`). Rate-limit and
    /// freshness drops are counted and return `Ok` without failing the step.
    pub fn accept(
        &mut self,
        route: &Route,
        source: &str,
        payload: Box<[u8]>,
        remote_time_ns: Option<i64>,
    ) -> Result<()> {
        if source.trim().is_empty() {
            bail!("empty SDK source identifier");
        }
        if self.rate_limited(route, source) {
            self.stats.rate_limited = self.stats.rate_limited.saturating_add(1);
            return Ok(());
        }
        if self.freshness_stale(route, remote_time_ns) {
            self.stats.freshness_dropped = self.stats.freshness_dropped.saturating_add(1);
            return Ok(());
        }
        self.validate(route, &payload)?;
        let bytes = payload.len();
        match route.class {
            DeliveryClass::Stream => {
                self.streams
                    .entry(route.input.clone())
                    .or_default()
                    .push((source.to_owned(), payload));
                self.stats.stream_frames = self.stats.stream_frames.saturating_add(1);
                self.touch_ok(&route.input, source);
            }
            DeliveryClass::Snapshot => {
                let lane = self.snapshots.entry(route.input.clone()).or_default();
                let changed = lane
                    .get(source)
                    .map(|prev| prev.as_ref() != payload.as_ref())
                    .unwrap_or(true);
                lane.insert(source.to_owned(), payload);
                if changed {
                    self.snapshot_dirty
                        .entry(route.input.clone())
                        .or_default()
                        .insert(source.to_owned());
                }
                self.touch_ok(&route.input, source);
            }
            DeliveryClass::Collect => {
                let lane = self.collects.entry(route.input.clone()).or_default();
                let changed = lane
                    .get(source)
                    .map(|prev| prev.as_ref() != payload.as_ref())
                    .unwrap_or(true);
                lane.insert(source.to_owned(), payload);
                if changed {
                    self.collect_dirty.insert(route.input.clone());
                }
                self.touch_ok(&route.input, source);
            }
            DeliveryClass::Merge => {
                let lane = self.merges.entry(route.input.clone()).or_default();
                let changed = lane
                    .get(source)
                    .map(|prev| prev.as_ref() != payload.as_ref())
                    .unwrap_or(true);
                lane.insert(source.to_owned(), payload);
                if changed {
                    self.merge_dirty.insert(route.input.clone());
                }
                self.touch_ok(&route.input, source);
            }
            DeliveryClass::Command => {
                bail!("command routes must use accept_command()");
            }
        }
        self.stats.record_accept(bytes);
        self.note_rate(route, source);
        Ok(())
    }

    fn rate_limited(&self, route: &Route, source: &str) -> bool {
        let Some(hz) = route.max_rate_hz.filter(|h| *h > 0.0) else {
            return false;
        };
        let min = std::time::Duration::from_secs_f64(1.0 / hz);
        self.last_rate
            .get(&(route.input.clone(), source.to_owned()))
            .is_some_and(|last| last.elapsed() < min)
    }

    fn note_rate(&mut self, route: &Route, source: &str) {
        if route.max_rate_hz.is_some() {
            self.last_rate
                .insert((route.input.clone(), source.to_owned()), Instant::now());
        }
    }

    fn freshness_stale(&self, route: &Route, remote_time_ns: Option<i64>) -> bool {
        let Some(ms) = route.freshness_ms.filter(|m| *m > 0) else {
            return false;
        };
        let Some(remote) = remote_time_ns.filter(|t| *t > 0) else {
            return false;
        };
        let now = unix_time_ns() as i64;
        now.saturating_sub(remote) > (ms as i64).saturating_mul(1_000_000)
    }

    pub fn collect_is_dirty(&self, input: &str) -> bool {
        self.collect_dirty.contains(input)
    }

    pub fn clear_collect_dirty(&mut self, input: &str) {
        self.collect_dirty.remove(input);
    }

    pub fn merge_is_dirty(&self, input: &str) -> bool {
        self.merge_dirty.contains(input)
    }

    pub fn clear_merge_dirty(&mut self, input: &str) {
        self.merge_dirty.remove(input);
    }

    /// Whether status should be rewritten (liveness change or heartbeat).
    pub fn status_should_write(&self) -> bool {
        if self.status_dirty {
            return true;
        }
        match self.last_status_write {
            None => true,
            Some(t) => t.elapsed().as_millis() >= self.status_heartbeat_ms,
        }
    }

    pub fn mark_status_written(&mut self) {
        self.status_dirty = false;
        self.last_status_write = Some(Instant::now());
        self.stats.status_writes = self.stats.status_writes.saturating_add(1);
    }

    pub fn begin_step(&mut self) -> Instant {
        Instant::now()
    }

    pub fn end_step(&mut self, started: Instant) {
        let ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        self.stats.steps = self.stats.steps.saturating_add(1);
        self.stats.step_ns_last = ns;
        self.stats.step_ns_total = self.stats.step_ns_total.saturating_add(ns);
    }

    /// Command-class accept: validation + safety policy. Rejects return `Ok(false)`.
    pub fn accept_command(
        &mut self,
        route: &Route,
        source: &str,
        payload: &[u8],
    ) -> Result<bool> {
        if source.trim().is_empty() {
            bail!("empty SDK source identifier");
        }
        if route.class != DeliveryClass::Command {
            bail!("accept_command requires a command route");
        }
        if self.validate(route, payload).is_err() {
            self.locomotion.counters.invalid += 1;
            return Ok(false);
        }
        match self.locomotion.accept_motor(payload, unix_time_ns()) {
            Ok(()) => {
                self.touch_ok(&route.input, source);
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    /// After draining inputs: emit stale zero if needed.
    pub fn finish_command_step(&mut self, accepted_any: bool) -> bool {
        let stale = self.locomotion.maybe_stale_zero(unix_time_ns());
        if stale {
            self.touch_ok("locomotion_in", "stale_zero");
        }
        (accepted_any || stale) && self.locomotion.has_payload()
    }

    /// Snapshot sources that changed this step (after `begin_batch` / accepts).
    pub fn snapshot_changed(&self, route: &Route) -> Vec<(String, Box<[u8]>)> {
        let dirty = match self.snapshot_dirty.get(&route.input) {
            Some(set) => set,
            None => return Vec::new(),
        };
        let lane = match self.snapshots.get(&route.input) {
            Some(map) => map,
            None => return Vec::new(),
        };
        dirty
            .iter()
            .filter_map(|source| {
                lane.get(source)
                    .map(|payload| (source.clone(), payload.clone()))
            })
            .collect()
    }

    fn touch_ok(&mut self, lane: &str, source: &str) {
        self.last_ok
            .insert((lane.to_owned(), source.to_owned()), Instant::now());
        self.status_dirty = true;
    }

    fn validate(&self, route: &Route, payload: &[u8]) -> Result<()> {
        match route.validate {
            ValidateLevel::None => Ok(()),
            ValidateLevel::Identifier => {
                let id = route
                    .file_identifier
                    .context("identifier validation requires file_identifier")?;
                if !has_file_identifier(payload, id) {
                    bail!("payload missing file_identifier {id}");
                }
                Ok(())
            }
            ValidateLevel::Shallow | ValidateLevel::Full => {
                let key = route.validator.unwrap_or(route.input.as_str());
                match key {
                    "image_sample" => {
                        let sample =
                            vision::root_as_image_sample(payload).context("invalid ImageSample")?;
                        if sample.data().is_none() {
                            bail!("ImageSample has no data");
                        }
                        Ok(())
                    }
                    "node_metrics" => {
                        let sample = metrics::root_as_node_metrics_sample(payload)
                            .context("invalid NodeMetricsSample")?;
                        if sample.node_id().is_none() {
                            bail!("NodeMetricsSample has no node_id");
                        }
                        Ok(())
                    }
                    "proprioception" => {
                        let sample = proprio::root_as_proprioception_sample(payload)
                            .context("invalid ProprioceptionSample")?;
                        if !proprio_has_content(&sample) {
                            bail!("ProprioceptionSample has no content");
                        }
                        Ok(())
                    }
                    "motor_sample" => {
                        motor::root_as_motor_sample(payload).context("invalid MotorSample")?;
                        Ok(())
                    }
                    "exteroception" => {
                        extero::root_as_exteroception_sample(payload)
                            .context("invalid ExteroceptionSample")?;
                        Ok(())
                    }
                    "interoception" => {
                        intero::root_as_interoception_sample(payload)
                            .context("invalid InteroceptionSample")?;
                        Ok(())
                    }
                    "element_array" => {
                        elements::root_as_element_array(payload)
                            .context("invalid ElementArray")?;
                        Ok(())
                    }
                    "audio_sample" => {
                        audio::root_as_audio_sample(payload).context("invalid AudioSample")?;
                        Ok(())
                    }
                    "tactile_sample" => {
                        tactile::root_as_tactile_sample(payload)
                            .context("invalid TactileSample")?;
                        Ok(())
                    }
                    "command" => {
                        aux::root_as_command(payload).context("invalid Command")?;
                        Ok(())
                    }
                    "state_estimate" | "transform_tree" => {
                        let id = route
                            .file_identifier
                            .context("identifier required for validator")?;
                        if !has_file_identifier(payload, id) {
                            bail!("payload missing file_identifier {id}");
                        }
                        Ok(())
                    }
                    other => bail!("no validator for '{other}'"),
                }
            }
        }
    }

    /// Build the payload for a non-multi-source route after accepts in this step.
    pub fn output(&self, route: &Route) -> Result<Vec<u8>> {
        match route.class {
            DeliveryClass::Collect => {
                let datatype = route
                    .element_datatype
                    .context("collect route requires element_datatype")?;
                let samples = self.collects.get(&route.input).context("no collect state")?;
                collection(datatype, samples)
            }
            DeliveryClass::Command => Ok(self.locomotion.payload().to_vec()),
            DeliveryClass::Snapshot => {
                let lane = self
                    .snapshots
                    .get(&route.input)
                    .context("no snapshot state")?;
                if route.multi_source {
                    bail!("multi-source snapshot publishes via write_raw_from, not output()");
                }
                // Single-shape: last accepted source wins; prefer "default" if present.
                if let Some(payload) = lane.get("default") {
                    return Ok(payload.to_vec());
                }
                lane.values()
                    .next()
                    .map(|p| p.to_vec())
                    .context("snapshot lane is empty")
            }
            DeliveryClass::Merge => match route.merge {
                Some("proprioception") => self.merge_proprioception(&route.input),
                Some(other) => bail!("unknown merge '{other}'"),
                None => bail!("merge route requires merge name"),
            },
            DeliveryClass::Stream => {
                bail!("stream routes publish via write_raw_from, not output()")
            }
        }
    }

    /// Lossless proprioception merge: concatenate parts, effectors, objects,
    /// raw_joints, and arm_safety across sources. `workspace_byte_array` keeps
    /// the last non-empty value. SDK source ids are not preserved on the merged
    /// sample (nested name fields remain).
    fn merge_proprioception(&self, input: &str) -> Result<Vec<u8>> {
        let sources = self.merges.get(input).context("no proprioception sources")?;
        let mut parts = Vec::new();
        let mut effectors = Vec::new();
        let mut objects = Vec::new();
        let mut raw_joints = Vec::new();
        let mut arm_safety = Vec::new();
        let mut workspace_byte_array: Option<Vec<u8>> = None;
        for payload in sources.values() {
            let sample = proprio::root_as_proprioception_sample(payload)?;
            if let Some(v) = sample.parts() {
                parts.extend(v.iter().map(|p| p.unpack()));
            }
            if let Some(v) = sample.effectors() {
                effectors.extend(v.iter().map(|e| e.unpack()));
            }
            if let Some(v) = sample.objects() {
                objects.extend(v.iter().map(|o| o.unpack()));
            }
            if let Some(v) = sample.raw_joints() {
                raw_joints.extend(v.iter().map(|j| j.unpack()));
            }
            if let Some(v) = sample.arm_safety() {
                arm_safety.extend(v.iter().map(|a| a.unpack()));
            }
            if let Some(w) = sample.workspace_byte_array() {
                if !w.is_empty() {
                    workspace_byte_array = Some(w.iter().collect());
                }
            }
        }
        let mut value = proprio::ProprioceptionSampleT::default();
        if !parts.is_empty() {
            value.parts = Some(parts);
        }
        if !effectors.is_empty() {
            value.effectors = Some(effectors);
        }
        if !objects.is_empty() {
            value.objects = Some(objects);
        }
        if !raw_joints.is_empty() {
            value.raw_joints = Some(raw_joints);
        }
        if !arm_safety.is_empty() {
            value.arm_safety = Some(arm_safety);
        }
        value.workspace_byte_array = workspace_byte_array;
        value.emitted_unix_ns = unix_time_ns();
        let mut builder = flatbuffers::FlatBufferBuilder::new();
        let root = value.pack(&mut builder);
        proprio::finish_proprioception_sample_buffer(&mut builder, root);
        Ok(builder.finished_data().to_vec())
    }

    /// Per-lane per-source liveness as a canonical `BlobSample` (`text` = JSON array).
    /// Appends a `gateway_stats` record with Phase 5 counters.
    pub fn status(&self) -> Result<Vec<u8>> {
        let mut records: Vec<_> = self
            .last_ok
            .iter()
            .map(|((lane, source), last)| {
                let age = last.elapsed().as_millis();
                serde_json::json!({
                    "lane": lane,
                    "stream_id": source,
                    "label": format!("{lane}/{source}"),
                    "status": if age >= self.disconnected_after_ms {
                        "disconnected"
                    } else if age >= self.stale_after_ms {
                        "stale"
                    } else {
                        "connected"
                    },
                    "last_ok_ms_ago": age,
                    "last_error": null
                })
            })
            .collect();
        records.push(self.stats.to_json());
        let text = serde_json::to_string(&records)?;
        let mut builder = flatbuffers::FlatBufferBuilder::new();
        let text = builder.create_string(&text);
        let root = blob::BlobSample::create(
            &mut builder,
            &blob::BlobSampleArgs {
                text: Some(text),
                ..Default::default()
            },
        );
        blob::finish_blob_sample_buffer(&mut builder, root);
        Ok(builder.finished_data().to_vec())
    }
}

fn proprio_has_content(sample: &proprio::ProprioceptionSample<'_>) -> bool {
    sample.parts().map(|v| !v.is_empty()).unwrap_or(false)
        || sample.effectors().map(|v| !v.is_empty()).unwrap_or(false)
        || sample.objects().map(|v| !v.is_empty()).unwrap_or(false)
        || sample.raw_joints().map(|v| !v.is_empty()).unwrap_or(false)
        || sample.arm_safety().map(|v| !v.is_empty()).unwrap_or(false)
        || sample
            .workspace_byte_array()
            .map(|w| !w.is_empty())
            .unwrap_or(false)
        || sample
            .effectors()
            .map(|v| {
                v.iter()
                    .any(|e| e.joint_array().map(|j| !j.is_empty()).unwrap_or(false))
            })
            .unwrap_or(false)
}

fn unix_time_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

fn collection(datatype: &str, samples: &SourceMap) -> Result<Vec<u8>> {
    let mut builder = flatbuffers::FlatBufferBuilder::new();
    let datatype = builder.create_string(datatype);
    let mut items = Vec::new();
    for (source, payload) in samples {
        let source = builder.create_string(source);
        let payload = builder.create_vector(payload.as_ref());
        items.push(elements::Element::create(
            &mut builder,
            &elements::ElementArgs {
                source_id: Some(source),
                payload: Some(payload),
            },
        ));
    }
    let items = builder.create_vector(&items);
    let root = elements::ElementArray::create(
        &mut builder,
        &elements::ElementArrayArgs {
            element_datatype: Some(datatype),
            elements: Some(items),
        },
    );
    elements::finish_element_array_buffer(&mut builder, root);
    Ok(builder.finished_data().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::default_routes;

    fn route(input: &str) -> Route {
        default_routes()
            .into_iter()
            .find(|r| r.input == input)
            .unwrap()
    }

    fn owned(bytes: Vec<u8>) -> Box<[u8]> {
        bytes.into_boxed_slice()
    }

    fn image(data: &[u8]) -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let data = b.create_vector(data);
        let s = vision::ImageSample::create(
            &mut b,
            &vision::ImageSampleArgs {
                data: Some(data),
                ..Default::default()
            },
        );
        vision::finish_image_sample_buffer(&mut b, s);
        b.finished_data().to_vec()
    }

    fn node_metrics(node_id: &str) -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let node_id = b.create_string(node_id);
        let s = metrics::NodeMetricsSample::create(
            &mut b,
            &metrics::NodeMetricsSampleArgs {
                node_id: Some(node_id),
                ..Default::default()
            },
        );
        metrics::finish_node_metrics_sample_buffer(&mut b, s);
        b.finished_data().to_vec()
    }

    fn interoception_bytes() -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let device = b.create_string("battery");
        let s = intero::InteroceptionSample::create(
            &mut b,
            &intero::InteroceptionSampleArgs {
                device: Some(device),
                ..Default::default()
            },
        );
        intero::finish_interoception_sample_buffer(&mut b, s);
        b.finished_data().to_vec()
    }

    fn exteroception_bytes() -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let s = extero::ExteroceptionSample::create(&mut b, &Default::default());
        extero::finish_exteroception_sample_buffer(&mut b, s);
        b.finished_data().to_vec()
    }

    fn command_bytes(text: &str) -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let command = b.create_string(text);
        let root = aux::Command::create(
            &mut b,
            &aux::CommandArgs {
                command: Some(command),
                timestamp: 1,
            },
        );
        b.finish(root, Some("CMND"));
        b.finished_data().to_vec()
    }

    fn audio_bytes(data: &[u8]) -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let payload = b.create_vector(data);
        let root = audio::AudioSample::create(
            &mut b,
            &audio::AudioSampleArgs {
                data: Some(payload),
                channels: 1,
                sample_rate: 16000,
                num_samples: data.len() as u64,
                ..Default::default()
            },
        );
        b.finish(root, Some("ASM1"));
        b.finished_data().to_vec()
    }

    fn tactile_bytes() -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let root = tactile::TactileSample::create(&mut b, &tactile::TactileSampleArgs::default());
        b.finish(root, Some("TACT"));
        b.finished_data().to_vec()
    }

    #[test]
    fn aggregates_sources_preserving_exact_payload_bytes() {
        let mut r = Relay::default();
        let vision = route("vision_in");
        let a = image(b"a\0\xff");
        let b = image(b"camera-b");
        r.accept(&vision, "cam-b", owned(b.clone()), None).unwrap();
        r.accept(&vision, "cam-a", owned(a.clone()), None).unwrap();
        let video = r.stream_frames("vision_in");
        assert_eq!(video.len(), 2);
        assert_eq!(video[0].0, "cam-b");
        assert_eq!(video[0].1.as_ref(), b.as_slice());
        assert_eq!(video[1].0, "cam-a");
        assert_eq!(video[1].1.as_ref(), a.as_slice());
    }

    #[test]
    fn stream_keeps_every_frame_in_order_same_source() {
        let mut r = Relay::default();
        let vision = route("vision_in");
        r.begin_batch(&vision);
        r.accept(&vision, "cam", owned(image(b"f1")), None).unwrap();
        r.accept(&vision, "cam", owned(image(b"f2")), None).unwrap();
        r.accept(&vision, "other", owned(image(b"o")), None).unwrap();
        let frames = r.stream_frames("vision_in");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].1.as_ref(), image(b"f1").as_slice());
        assert_eq!(frames[1].1.as_ref(), image(b"f2").as_slice());
        assert_eq!(frames[2].0, "other");
        assert_eq!(r.stats.stream_frames, 3);
    }

    #[test]
    fn video_batch_does_not_replay_other_cameras() {
        let mut r = Relay::default();
        let vision = route("vision_in");
        r.accept(&vision, "a", owned(image(b"first-a")), None).unwrap();
        r.accept(&vision, "b", owned(image(b"first-b")), None).unwrap();
        r.begin_batch(&vision);
        r.accept(&vision, "a", owned(image(b"next-a")), None).unwrap();
        assert_eq!(r.stream_frames("vision_in").len(), 1);
        assert_eq!(r.stream_frames("vision_in")[0].1.as_ref(), image(b"next-a").as_slice());
        assert_eq!(r.last_ok.len(), 2);
    }

    #[test]
    fn rejected_samples_do_not_replace_valid_state() {
        let mut r = Relay::default();
        let vision = route("vision_in");
        r.accept(&vision, "cam", owned(image(b"valid")), None).unwrap();
        let before: Vec<_> = r
            .stream_frames("vision_in")
            .iter()
            .map(|(s, p)| (s.clone(), p.clone()))
            .collect();
        assert!(r
            .accept(&vision, "cam", owned(b"bad".to_vec()), None)
            .is_err());
        assert!(r
            .accept(&route("metrics_in"), "cam", owned(b"bad".to_vec()), None)
            .is_err());
        assert!(!r
            .accept_command(&route("locomotion_in"), "cam", b"bad")
            .unwrap());
        assert!(r
            .accept(
                &route("proprioception_in"),
                "cam",
                owned(b"bad".to_vec()),
                None
            )
            .is_err());
        assert!(r
            .accept(&vision, "", owned(image(b"x")), None)
            .is_err());
        let after: Vec<_> = r
            .stream_frames("vision_in")
            .iter()
            .map(|(s, p)| (s.clone(), p.clone()))
            .collect();
        assert_eq!(after, before);
    }

    #[test]
    fn motor_relay_does_not_reencode_commands() {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let s = motor::MotorSample::create(&mut b, &Default::default());
        motor::finish_motor_sample_buffer(&mut b, s);
        let bytes = b.finished_data();
        let mut r = Relay::default();
        let locomotion = route("locomotion_in");
        assert!(r.accept_command(&locomotion, "default", bytes).unwrap());
        assert_eq!(r.output(&locomotion).unwrap(), bytes);
    }

    #[test]
    fn proprioception_merge_keeps_parts_and_arm_safety() {
        let mut r = Relay::default();
        let proprio_route = route("proprioception_in");

        let mut part = proprio::BodyPartT::default();
        part.name = Some("base".into());
        let mut joint = proprio::JointT::default();
        joint.name = Some("wheel".into());
        let mut arm = proprio::ArmSafetyStatusT::default();
        arm.side = Some("left".into());
        arm.connected = true;

        let mut a = proprio::ProprioceptionSampleT::default();
        a.parts = Some(vec![part]);
        a.raw_joints = Some(vec![joint]);
        a.workspace_byte_array = Some(vec![1, 2, 3]);
        let mut ba = flatbuffers::FlatBufferBuilder::new();
        let root = a.pack(&mut ba);
        proprio::finish_proprioception_sample_buffer(&mut ba, root);
        r.accept(&proprio_route, "a", owned(ba.finished_data().to_vec()), None)
            .unwrap();

        let mut b = proprio::ProprioceptionSampleT::default();
        b.arm_safety = Some(vec![arm]);
        let mut bb = flatbuffers::FlatBufferBuilder::new();
        let root = b.pack(&mut bb);
        proprio::finish_proprioception_sample_buffer(&mut bb, root);
        r.accept(&proprio_route, "b", owned(bb.finished_data().to_vec()), None)
            .unwrap();

        let bytes = r.output(&proprio_route).unwrap();
        let merged = proprio::root_as_proprioception_sample(&bytes).unwrap();
        assert_eq!(merged.parts().unwrap().len(), 1);
        assert_eq!(merged.raw_joints().unwrap().len(), 1);
        assert_eq!(merged.arm_safety().unwrap().len(), 1);
        assert_eq!(
            merged.workspace_byte_array().unwrap().bytes(),
            &[1, 2, 3]
        );
    }

    #[test]
    fn metrics_collection_preserves_exact_payload_bytes() {
        let mut r = Relay::default();
        let metrics_route = route("metrics_in");
        let a = node_metrics("node-a");
        let b = node_metrics("node-b");
        r.accept(&metrics_route, "src-b", owned(b.clone()), None).unwrap();
        r.accept(&metrics_route, "src-a", owned(a.clone()), None).unwrap();
        let bytes = r.output(&metrics_route).unwrap();
        let array = elements::root_as_element_array(&bytes).unwrap();
        assert_eq!(
            array.element_datatype(),
            Some("kt/observability/node_metrics")
        );
        let items = array.elements().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items.get(0).source_id(), Some("src-a"));
        assert_eq!(items.get(0).payload().unwrap().bytes(), a.as_slice());
        assert_eq!(items.get(1).source_id(), Some("src-b"));
        assert_eq!(items.get(1).payload().unwrap().bytes(), b.as_slice());
    }

    #[test]
    fn status_covers_all_lanes_not_only_vision() {
        let mut r = Relay::default();
        r.accept(&route("vision_in"), "cam-1", owned(image(b"frame")), None)
            .unwrap();
        r.accept(
            &route("exteroception_in"),
            "lidar",
            owned(exteroception_bytes()),
            None,
        )
        .unwrap();
        r.accept(
            &route("aux_command_in"),
            "default",
            owned(command_bytes("stop")),
            None,
        )
        .unwrap();
        let bytes = r.status().unwrap();
        let sample = blob::root_as_blob_sample(&bytes).expect("status must be BlobSample");
        let text = sample.text().expect("status BlobSample.text");
        let records: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(records.is_array());
        let lanes: BTreeSet<_> = records
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r.get("lane").and_then(|v| v.as_str()).map(str::to_owned))
            .collect();
        assert!(lanes.contains("vision_in"));
        assert!(lanes.contains("exteroception_in"));
        assert!(lanes.contains("aux_command_in"));
        assert!(lanes.contains("_gateway"));
    }

    #[test]
    fn four_relays_pin_current_accept_and_output_contracts() {
        let mut r = Relay::default();
        let frame = image(b"pin-frame");
        let metric = node_metrics("pin-node");
        let mut joint = proprio::JointT::default();
        joint.name = Some("wheel".into());
        let mut proprio_value = proprio::ProprioceptionSampleT::default();
        proprio_value.raw_joints = Some(vec![joint]);
        let mut pb = flatbuffers::FlatBufferBuilder::new();
        let proprio_root = proprio_value.pack(&mut pb);
        proprio::finish_proprioception_sample_buffer(&mut pb, proprio_root);
        let proprio_bytes = pb.finished_data().to_vec();
        let mut mb = flatbuffers::FlatBufferBuilder::new();
        let motor_root = motor::MotorSample::create(&mut mb, &Default::default());
        motor::finish_motor_sample_buffer(&mut mb, motor_root);
        let motor_bytes = mb.finished_data().to_vec();

        let vision = route("vision_in");
        let metrics_route = route("metrics_in");
        let proprio_route = route("proprioception_in");
        let locomotion = route("locomotion_in");

        r.accept(&vision, "cam", owned(frame.clone()), None).unwrap();
        r.accept(&metrics_route, "node", owned(metric.clone()), None)
            .unwrap();
        r.accept(&proprio_route, "base", owned(proprio_bytes), None)
            .unwrap();
        assert!(r
            .accept_command(&locomotion, "teleop", &motor_bytes)
            .unwrap());

        assert_eq!(r.stream_frames("vision_in")[0].1.as_ref(), frame.as_slice());
        assert_eq!(
            elements::root_as_element_array(&r.output(&metrics_route).unwrap())
                .unwrap()
                .elements()
                .unwrap()
                .get(0)
                .payload()
                .unwrap()
                .bytes(),
            metric.as_slice()
        );
        assert_eq!(
            proprio::root_as_proprioception_sample(&r.output(&proprio_route).unwrap())
                .unwrap()
                .raw_joints()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(r.output(&locomotion).unwrap(), motor_bytes);
        assert!(blob::root_as_blob_sample(&r.status().unwrap()).is_ok());
    }

    #[test]
    fn identifier_validation_rejects_wrong_magic() {
        let mut r = Relay::default();
        let mut vision = route("vision_in");
        vision.validate = ValidateLevel::Identifier;
        let mut bad = image(b"x");
        bad[4..8].copy_from_slice(b"XXXX");
        assert!(r.accept(&vision, "cam", owned(bad), None).is_err());
        assert!(r
            .accept(&vision, "cam", owned(image(b"ok")), None)
            .is_ok());
    }

    #[test]
    fn snapshot_publishes_only_on_change() {
        let mut r = Relay::default();
        let lane = route("aux_command_in");
        let a = command_bytes("hold");
        r.begin_batch(&lane);
        r.accept(&lane, "default", owned(a.clone()), None).unwrap();
        assert_eq!(r.snapshot_changed(&lane).len(), 1);
        r.begin_batch(&lane);
        r.accept(&lane, "default", owned(a.clone()), None).unwrap();
        assert!(r.snapshot_changed(&lane).is_empty());
        assert_eq!(r.output(&lane).unwrap(), a);
    }

    #[test]
    fn interoception_and_exteroception_accept() {
        let mut r = Relay::default();
        let exter = route("exteroception_in");
        let inter = route("interoception_in");
        let e = exteroception_bytes();
        let i = interoception_bytes();
        r.accept(&exter, "scan", owned(e.clone()), None).unwrap();
        r.begin_batch(&inter);
        r.accept(&inter, "battery", owned(i), None).unwrap();
        assert_eq!(r.stream_frames("exteroception_in")[0].1.as_ref(), e.as_slice());
        assert_eq!(r.snapshot_changed(&inter)[0].0, "battery");
    }

    #[test]
    fn audio_and_tactile_streams_accept() {
        let mut r = Relay::default();
        let audio_route = route("audio_in");
        let tactile_route = route("tactile_in");
        let a = audio_bytes(b"pcm");
        let t = tactile_bytes();
        r.accept(&audio_route, "mic", owned(a.clone()), None).unwrap();
        r.accept(&tactile_route, "bumper", owned(t.clone()), None)
            .unwrap();
        assert_eq!(r.stream_frames("audio_in")[0].1.as_ref(), a.as_slice());
        assert_eq!(r.stream_frames("tactile_in")[0].1.as_ref(), t.as_slice());
    }

    #[test]
    fn rate_limit_drops_without_failing() {
        let mut vision = route("vision_in");
        vision.max_rate_hz = Some(1.0);
        let mut r = Relay::default();
        r.begin_batch(&vision);
        r.accept(&vision, "cam", owned(image(b"a")), None).unwrap();
        r.accept(&vision, "cam", owned(image(b"b")), None).unwrap();
        assert_eq!(r.stream_frames("vision_in").len(), 1);
        assert_eq!(r.stats.rate_limited, 1);
    }

    #[test]
    fn freshness_drops_stale_remote_timestamps() {
        let mut vision = route("vision_in");
        vision.freshness_ms = Some(10);
        let mut r = Relay::default();
        let now = unix_time_ns() as i64;
        r.begin_batch(&vision);
        r.accept(
            &vision,
            "cam",
            owned(image(b"old")),
            Some(now - 50_000_000),
        )
        .unwrap();
        assert!(r.stream_frames("vision_in").is_empty());
        assert_eq!(r.stats.freshness_dropped, 1);
        r.accept(&vision, "cam", owned(image(b"new")), Some(now))
            .unwrap();
        assert_eq!(r.stream_frames("vision_in").len(), 1);
    }

    #[test]
    fn collect_dirty_only_when_member_changes() {
        let mut r = Relay::default();
        let metrics_route = route("metrics_in");
        let a = node_metrics("node-a");
        r.accept(&metrics_route, "src", owned(a.clone()), None).unwrap();
        assert!(r.collect_is_dirty("metrics_in"));
        r.clear_collect_dirty("metrics_in");
        r.accept(&metrics_route, "src", owned(a), None).unwrap();
        assert!(!r.collect_is_dirty("metrics_in"));
    }

    #[test]
    fn status_heartbeat_gate() {
        let mut r = Relay::default();
        assert!(r.status_should_write());
        r.mark_status_written();
        assert!(!r.status_should_write());
        r.status_dirty = true;
        assert!(r.status_should_write());
    }

    #[test]
    fn command_rejects_do_not_fail_and_later_sample_still_accepted() {
        use crate::command::motor_command;
        let policy = CommandPolicy {
            stale_timeout_ms: 250,
            max_linear_m_s: Some(0.26),
            max_angular_rad_s: Some(1.82),
            session_id: "gw-test".into(),
        };
        let mut r = Relay::with_routes_and_policy(default_routes(), policy);
        let locomotion = route("locomotion_in");
        let now = unix_time_ns();
        assert!(!r
            .accept_command(&locomotion, "teleop", b"not-motor")
            .unwrap());
        let over = motor_command(1.0, 0.0, 1, "host", 0, 0, now);
        assert!(!r.accept_command(&locomotion, "teleop", &over).unwrap());
        let ok = motor_command(0.1, 0.0, 2, "host", 0, 0, now);
        assert!(r.accept_command(&locomotion, "teleop", &ok).unwrap());
        assert_eq!(r.output(&locomotion).unwrap(), ok);
        assert_eq!(r.locomotion.counters.invalid, 1);
        assert_eq!(r.locomotion.counters.out_of_range, 1);
        assert_eq!(r.locomotion.counters.accepted, 1);
    }

    #[test]
    fn command_finish_step_emits_stale_zero_without_new_input() {
        use crate::command::motor_command;
        let policy = CommandPolicy {
            stale_timeout_ms: 50,
            max_linear_m_s: None,
            max_angular_rad_s: None,
            session_id: "gw-test".into(),
        };
        let mut r = Relay::with_routes_and_policy(default_routes(), policy);
        let locomotion = route("locomotion_in");
        let now = unix_time_ns();
        let live = motor_command(0.1, 0.2, 7, "host", 1, 0, now);
        assert!(r.accept_command(&locomotion, "teleop", &live).unwrap());
        r.locomotion.last_accept =
            Some(Instant::now() - std::time::Duration::from_millis(100));
        assert!(r.finish_command_step(false));
        let out = r.output(&locomotion).unwrap();
        let sample = motor::root_as_motor_sample(&out).unwrap();
        assert_eq!(sample.sequence(), 8);
        assert_eq!(sample.session_id(), Some("gw-test"));
        assert!(!r.finish_command_step(false));
    }

    #[test]
    fn command_policy_from_config() {
        let cfg = serde_json::json!({
            "command": {
                "stale_timeout_ms": 200,
                "max_linear_m_s": 0.26,
                "max_angular_rad_s": 1.82,
                "session_id": "gw-fixed"
            }
        });
        let r = Relay::from_config(&cfg).unwrap();
        assert_eq!(r.locomotion.policy.stale_timeout_ms, 200);
        assert_eq!(r.locomotion.policy.max_linear_m_s, Some(0.26));
        assert_eq!(r.locomotion.policy.max_angular_rad_s, Some(1.82));
        assert_eq!(r.locomotion.policy.session_id, "gw-fixed");
    }
}
